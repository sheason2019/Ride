# 用 channel 统一 module 间通信，取代 typed onion

日期：2026-11-18
状态：设计待 review（尚未实现）

## 1. 目标

把 ride-kernel 内部「module 间调用 + 事件通道」统一到 **channel（KOA 洋葱）模型**，作为唯一的底层通信机制。typed onion（call_onion/onion_steps/OnionSchema/invoke_onion）作为入口机制被**完全删除，不留双轨**。

保留：ride-std 提供给 TUI/GUI 的**强类型 Rust API**（`DaemonClient::run_slash/chat/agents/session/...` 的方法签名与返回类型不变）。调用方代码不改。

代价（已确认接受）：Context 数据从 WIT 编译期类型变为 channel ctx 里的运行时 JSON；失去这部分编译期类型检查，换取底层机制单一 + host 大幅瘦身 + wasm 热替换友好。

## 2. 现状（事实）

### 2.1 两条底层通道并存
- **typed onion**：`call_slice → call_onion → onion_steps → invoke_onion`。按 WIT 接口名+函数名路由，参数/返回值是强类型 `Val`。`wasm.rs:1789-1877, 1710-1742`。
- **channel**：`emit(channel, ctx) → network_steps → invoke_listener → handle(channel, ctx)`。按字符串 channel 路由，ctx 是 `get_value/set_value` 字节袋，自带 `next()` 洋葱。`kernel.wit:66-83`、`wasm.rs:1656-1682, 1743-1776`。

两者**都是 KOA 洋葱**（channel 的 ctx.next 与 onion 的 continue_onion 共用 `onion_hops`）。差别只在入口形状（单 handle vs 多具名函数）与类型（字节袋 vs Val）。

### 2.2 当前 export slice 全貌
`std-guest` world export 12 个 slice（`std.wit:124-136`）：

| 类别 | slice | Ctx 形状 | 调用者 |
|---|---|---|---|
| 上层 API | session / slash / chat / agents / settings | `Ctx → Ctx` | `client.rs` 的 DaemonClient 方法 |
| 上层 API（流） | session-stream | `→ stream` | `client.rs` 的 watch/watch_row |
| 内部 module | workspace-open / prompt-ingest / turn-prepare / provider-request / tool-catalog / tool-execute | `Ctx → Ctx` | guest 内部 onion 调用 |

**关键事实**：9 个 slice 是 `Ctx → Ctx` 同构形状，便于 channel 化；`session-stream` 返回 WIT `stream`，需单独处理。

### 2.3 扩展点现状
第三方 module 通过两种机制扩展：
- typed onion：export 同名 WIT 接口，被 `onion_steps` 串进链（当前无 fixture 实际使用）
- channel：`module.json` 的 `listens` + `ctx.next()`（hello-module 已在用，`hello-module/src/lib.rs`、`module.json`）

## 3. 设计

### 3.1 统一原语：channel + ctx 字节袋

唯一的底层通信原语：

```wit
// ride-network-host（保持不变）
context { next(); get-value(key) -> bytes; set-value(key, value) }
emit(channel: string, ctx) -> result<_, string>
```

一个 module 导出唯一入口 `handle(channel, ctx)`（`ride-network-guest`），所有消息经此进入。

### 3.2 请求-响应：emit/deliver 的 ctx 写回语义（现有能力）

**关键事实**：`emit` 不是 fire-and-forget。它是 `async func(channel, ctx) -> result<_, string>`，host 实现（`wasm.rs:2406-2417`）在返回前 **await 整条洋葱链**（`run_network(chain, 0)` 走到链尾），listener 通过 `ctx.set_value` 写的值就在同一个 ctx/chain 里。所以"发消息 + 等处理完 + 读回响应"是 emit 的**现有语义**。

ctx resource 的 `rep()` 就是 chain id（`HostContext::new`，`wasm.rs:2305`），guest 的 ctx 与 listener 的 ctx 是同一份 kv。

两个入口，同一语义：
- **host native**（上层 API 所在）：`bus.deliver(channel, peer, frame) -> HashMap<String, Vec<u8>>`（`wasm.rs:1656`），直接拿到 listener 写回的 kv
- **guest wasm**（内部 slice 所在）：`ride_network_host::emit(channel, &ctx).await` 后 `ctx.get_value("response")`

**验证（已做）**：`module_lifecycle.rs:153` 的 `bus.deliver("work", ...)` 返回 kv 含 listener 写回的 `who`/`done:new`；`wasm.rs:1672-1679` 是它的实现；hello-module 的 handle 已在用 `ctx.set_value` 写回（`hello-module/src/lib.rs:75-87`）。

注意区分两层 emit：
- `ride_network_host::emit(channel, ctx)`（WIT 原语）—— 带 ctx，await 链，可读回响应，本设计用这个
- `network::emit(channel, to, frame) -> bool`（`network.rs:47`）—— guest 的**封装**，专门发跨 peer 帧到 egress，返回 bool；本设计不把它当请求-响应用

**结论**：不需要发明 `channel_call`。host 用 `bus.deliver` + JSON 编解码，guest 用 WIT emit + ctx get/set，都是现有能力的薄封装。

### 3.3 Slice → channel 映射

每个原 slice 变成一个 channel，名字沿用 slice 名：

| 原 slice | channel | 请求/响应 |
|---|---|---|
| session | `session` | SessionContext JSON ↔ 写回 SessionContext |
| slash | `slash` | SlashContext JSON ↔ 写回 |
| chat | `chat` | ChatContext JSON ↔ 写回 |
| agents | `agents` | AgentsContext JSON ↔ 写回 |
| settings | `settings` | SettingsContext JSON ↔ 写回 |
| workspace-open | `workspace-open` | WorkspaceOpenContext JSON ↔ 写回 |
| prompt-ingest 等 6 个内部 slice | 同名 channel | 各自的 Ctx JSON ↔ 写回 |

### 3.4 guest 侧

1. **合并入口**：`lib.rs` 的 `StdComponent` 只保留 `ride-network-guest::handle`（+ 生命周期 `ride-module-guest`）。删除 12 个 typed slice export 的 impl。
2. **channel 分发器**：`handle(channel, ctx)` 读 `request` JSON，按 channel 名分发到对应的 `core_*` 函数：
   ```
   match channel {
     "slash" => core_slash(serde_json::from_slice(ctx.get_value("request"))),
     "chat" => core_chat(...),
     ...
   }
   ```
   core 函数返回的 Ctx 序列化写回 `ctx.set_value("response", ...)`。
3. **core 函数保持**：`core_slash`/`core_chat`/`core_session` 等逻辑函数**不重写**，只改调用入口。
4. **内部 slice**：`onion.rs` 的 `core_*` 同样从 channel 分发。`imported_slice!` 宏（现在根据 target_arch 选 typed import 或 core 直调）改成统一走 guest 内部的 channel 分发函数——即序列化 Ctx → 交给 channel 分发器 → 读回响应。注意这是 **guest 内部**的分发，不是 host 的 `slice_call`。

### 3.5 上层 API（ride-kernel/src/client.rs）

方法签名不变：

```rust
pub async fn run_slash(&self, agent_id, line) -> Result<()> { ... }
```

内部从 `client_slice!(..., "ride:std/slash", call_slash, SlashContext{...})` 改为：

```rust
let ctx = self.inner.bus.slice_call("slash", json!({...})).await?;
// 从 ctx["response"] 取回 SlashContext
```

删除 `block_slice` / `client_slice!` / `direct_slice!` / `call_*` 那一整套 typed slice 桥接（`std_bindings.rs` 大半、`client.rs` 的宏与 block_on 包装）。

### 3.6 host 侧（ride-kernel）

**删除** typed onion 整套：
- `call_onion` / `continue_onion` / `onion_steps` / `ActiveOnionChain` / `OnionStep` / `OnionSchema` / `OnionFunction` / `OnionInterface` / `OnionInvocation`（`wasm.rs` 多处）
- `BusModule::invoke_onion` / `onion_schema`（trait，`wasm.rs:677`）
- `call_slice`（`wasm.rs:1859`）、Val↔JSON 的那些转换（若只服务 onion）
- `std_bindings.rs` 的 bindgen（world std-host 那套 typed export）

**保留并复用** channel 机制：
- `emit` / `deliver` / `network_steps` / `run_network` / ctx 的 get/set/next
- `SocketTransport` / `ConnectionHub`

**host 的 `slice_call`**：放在 `Bus` 上，对 `deliver` + JSON 编解码的薄封装。它是 host 侧"调用 guest 能力"的统一入口，替代原 call_slice。

### 3.7 session-stream（订阅模式）

`session-stream` 返回 WIT `stream`，不是 Ctx→Ctx，slice_call 的一次性请求-响应不覆盖它。

**采用 S2**：它和现有事件推送 channel 同构，保持单一机制。代价是要在 guest 侧实现订阅 id → reader 的关联（类似现在 HEARD map + rpc waiters 的组合）。S1（保留 typed 例外）被否决，因为它破坏心智单一性——这是本次重构的核心目标。

### 3.8 扩展点

typed onion 的多 module 拦截由 channel 的 `ctx.next()` 承担。第三方 module 用 `listens` + `ctx.next()` 即可拦截任意 channel（hello-module 现有模式）。**扩展点不丢失，只是从 typed export-chain 变成 channel listener-chain。**

## 4. 测试策略

1. 每个原 slice 的 channel 化端到端：上层 API 调用 → slice_call（deliver）→ guest core → 写回 → 上层拿到正确结果
2. 洋葱拦截：装一个 module listens 某 channel + ctx.next() 改写，验证拦截生效
3. session-stream：订阅 → 推送 → 退订
4. 现有测试迁移：onion 相关测试改为 channel 测试
5. guest/host 集成：完整 agent loop（provider-request / tool-execute 等内部 slice 全走 channel）

## 5. 规模与风险

- **删除**：typed onion 机制（wasm.rs 估计 400-700 行）+ typed slice 桥接（std_bindings.rs + client.rs 宏，估计 200-400 行）
- **新增**：channel 分发器（guest，~150 行）+ slice_call 薄封装（host，~50 行）+ stream 订阅（~200 行）
- **净**：可能净减，但改动面广（WIT + host + guest + 测试）
- **风险**：
  - session-stream 的订阅关联（id → reader）要在 guest 侧正确实现，避免多订阅串扰
  - 请求-响应的 ctx 写回语义要确保并发/关联正确（多 client 同时 slice_call 不串扰）
  - 编译期类型丢失后，JSON key 拼错变成运行时错误，需靠测试覆盖

## 6. 明确不做

- 不动 auth / module 安装 / client.rs 的视图展示（B 及以后阶段）
- 不改上层 TUI/GUI 代码
- 不合并 models/agents/agent-events/rpc 这些已经在 channel 上的机制（它们已经是目标形态）

---

## 附录 A：实现期修正（2026-11-18，Task 3 review 后）

Task 3 实现前核对发现 plan 初稿与实际代码有 4 处硬性出入，修正如下。**这些修正覆盖正文里的对应描述**：

### A1. 请求/响应 key：用 `frame`（请求）+ `response`（响应）
host `slice_call`（Task 2 已落地）→ `deliver` 把请求 JSON 写进 ctx 的 `"frame"` key（`CHAIN_FRAME`，`wasm.rs:899/1666`），并从 `"response"` 键读回。所以：
- dispatcher 读请求用 `ctx.get_value("frame")`（**不是** plan 初稿写的 `"request"`）
- dispatcher 写响应用 `ctx.set_value("response", ...)`
- guest 内部调用（`imported_slice!`）构造 Context 时也写 `"frame"` key
全仓没有 `"request"` key，正文 3.2/3.4 里的 `"request"` 一律改为 `"frame"`。

### A2. Slice channel 命名：`ride-std::<module>::<channel>`
用户定的规则，避免和现有 P2P channel（`models`/`agents`/`dispatch`/... 都是简单名）撞名。module 用两个逻辑分组：`client`（客户端会话类）和 `core`（daemon 核心类）。完整映射：

| slice | channel |
|---|---|
| session | `ride-std::client::session` |
| slash | `ride-std::client::slash` |
| chat | `ride-std::client::chat` |
| agents | `ride-std::client::agents` |
| settings | `ride-std::client::settings` |
| workspace-open | `ride-std::core::workspace-open` |
| prompt-ingest | `ride-std::core::prompt-ingest` |
| turn-prepare | `ride-std::core::turn-prepare` |
| provider-request | `ride-std::core::provider-request` |
| tool-catalog | `ride-std::core::tool-catalog` |
| tool-execute | `ride-std::core::tool-execute` |

`is_slice(name)` 判据：以 `"ride-std::client::"` 或 `"ride-std::core::"` 开头。这些名字**不在** module.json 的 `listens` 里（它们是 module 内部调用，由 `channel_dispatch` 处理，不经过 network 的 listens 路由）——但 host `slice_call` 用 `deliver` 会走 `network_steps`，所以这些 channel **需要**在 module.json 的 listens 里声明，否则 `open_network` 找不到 listener。实现时确认这一点。

（注：正文 3.3 的"channel 名沿用 slice 名"被本附录覆盖。）

### A3. 6 个 typed export impl 在 `server/mod.rs` 不在 `onion.rs`
`workspace-open` / `prompt-ingest` / `turn-prepare` / `provider-request` / `tool-catalog` / `tool-execute` 的 `impl ...::Guest` 在 `crates/ride-std/src/server/mod.rs:428-466`（`workspace_open::Guest` + `server_handle!` 宏），**不在** `onion.rs`。Task 3 授权改 `server/mod.rs` 删除这 6 个 impl。`onion.rs` 只有 `core_*` 函数和 `imported_slice!` 宏，保留。

### A4. guest 内部调用直接调 `channel_dispatch::dispatch`，不走 WIT emit
`imported_slice!` 改写时，guest 内部构造 `Context`、写 `"frame"`、直接调 crate 内的 `dispatch`、读 `"response"`。不经过 `ride_network_host::emit`（那是跨 module/network 的，会绕经 host network_steps，而 slice 是 module 内部的直接分发）。Context 类型仍来自 `ride_network_host`（wit_bindgen 生成的 resource）。

（注：这是"guest 内部同步调用"与"host 跨 module 调用 slice_call"两条路径——前者直接调 dispatch，后者走 deliver→handle→dispatch。）

### A5. module.json 的 listens 必须加入 11 个 slice channel
`host.slice_call → deliver → open_network(channel) → network_steps` 按 `module.json` 的 `listens` 精确匹配 listener（`wasm.rs:1749`、`open_network` 在找不到时报错 `:1781`）。所以 A2 表里那 11 个 `ride-std::*` channel 必须加进 `crates/ride-std/module.json` 两个 module（kernel 侧 :43 和 client 侧 :53 的 `listens` 数组）的声明，否则 `slice_call` 因"no listener declares channel"失败。guest 只有一个 `handle`，由 `channel_dispatch` 按 channel 名分发到具体 core——所以加 listens 声明即可，无需新增 handle。

### A6. client/mod.rs 的 3 个 guest 内部 helper 也按 A4 改写
`crates/ride-std/src/client/mod.rs:799-830` 的 `slash_slice` / `chat_slice` / `agents_slice` 与 `onion.rs` 的 `imported_slice!` 同构：wasm32 分支调 `crate::ride::std::{slash,chat,agents}::handle`（WIT import，已被 Task 1 删除），native 分支直调 core。它们是 `core_slash`/`core_agents`/`core_settings` 之间的内部调用，Task 7 首次 wasm 编译必然因找不到 import 而失败。

裁决：**抽一个 guest 内部调用助手** `guest_call<C>(channel: &str, ctx: C) -> Result<C, BusError>`，逻辑 = serialize ctx → `Context::new()` → `set_value("frame", ...)` → `channel_dispatch::dispatch(channel, &c).await` → `get_value("response")` → deserialize。`channel` 用 `ride-std::client::{slash,chat,agents}`（core 类 slice 用 `ride-std::core::*`）。

- `slash_slice`/`chat_slice`/`agents_slice` 改为调 `guest_call("ride-std::client::slash", ctx)` 等，公开签名不变。
- `onion.rs` 的 `imported_slice!` 也共用 `guest_call`，channel 用 `ride-std::core::*`。
- 这样所有 guest 内部 slice 调用（5 处 helper + 5 处 imported_slice）走同一个助手，core 函数逻辑一行不改。
- 放在 `channel_dispatch.rs` 里，导出 `pub(crate)`。

### A7. Task 4 的完整调用点清单（补充 plan 漏列的）

plan Task 4 只列了 client.rs 的 5 处 `client_slice!`，实际还有：

**client.rs 的 4 处 `block_slice` 调用**（Task 4 范围，一并改写）：
- `:408` chat（`has_middlewares` 双路径，else 走 `call_chat`）
- `:630` session（双路径，else 走 `call_session`）
- `:753` settings（`active()` 双路径，None 走 block_slice）
- `:843` settings（同上）

改写时把双路径塌缩成单一 `slice_call`（channel 用 A2 的全名）。408/630 的 else 分支直接调 `call_chat`/`call_session`（删除对象），必须一起改。-D 掉 `block_slice` 函数后这 4 处若漏改必挂。

**host.rs:657 的 `workspace_open` 调用**（授权 Task 4 改 host.rs 一处，超出"只改两文件"的初始约束）：
- 改成 `orchestrator.bus().slice_call("ride-std::core::workspace-open", &init).await.map(drop).map_err(|e| e.to_string())?`
- `std_bindings.rs` 里的 `workspace_open` 函数删掉。

**client.rs 改写后**，`client_slice!` 宏、`block_slice` 函数、`std_bindings.rs` 的 `direct_slice!` + 5 个 `call_*` + `workspace_open` + `bindgen!(std-host)` 全部删除。保留 `client_watch`/`client_watch_row`（Task 6 重写）。

### A8. 保留 `bindgen!(world std-host)`（纠正 A7 的"全删"）

A7 说"删除 std_bindings.rs 的 `bindgen!(std-host)`"是**错误的**，作废。真相：

- `crates/ride-kernel/src/lib.rs:35` `pub use crate::std_bindings::ride::std::view::*;` 和 `std_bindings.rs:26` `pub use self::ride::std::context::*;` 依赖该 bindgen 生成的模块路径。
- Task 1 **没有**删除 `std-host` world（它仍在 std.wit，`import view/context`）。全仓无手写 view/context 类型，也没有共享类型 crate（ride-kernel 不依赖 wasm-only 的 ride-std）。
- 29 个文件用 `ride_kernel::view::*`——删 bindgen 会让整个 workspace 编译失败。

裁决：
- **保留 `bindgen!(world std-host)` 块**，它现在退化为纯 view/context 类型生成器（std-host 已无 typed export）。保留 `additional_derives`（Serialize/Deserialize 正是 channel 化需要的）。
- **保留** `pub use self::ride::std::context::*;` 和 lib.rs 的 view 导出——这些强类型 API 正是"保留上层强类型"要保的东西。
- **删除**：`direct_slice!` 宏、5 个 `call_*` 函数、`workspace_open` 函数、以及 `pub use self::exports::ride::std::session_stream::WatchEvent;`（session-stream 接口已被 Task 1 删除，这个 use 引用不存在的类型——它归 Task 6 处理，但既然接口已删，本处可直接删。若 client_watch 还需要，Task 6 会重新引入）。
- plan Task 4 Step 3 的"if std-host world is gone; otherwise keep"条件判断是对的，A7 覆盖了它——现在纠正回来：std-host 保留，bindgen 保留。

### A9. Task 4 的 slice_call 泛型需要 turbofish（类型推断）

`slice_call<Req, Resp>` 的 `Resp` 是独立泛型，在返回值被丢弃或仅字段访问时无法推断（Rust E0282/E0283）。Task 4c 用最小例子验证。裁决：

- **host.rs:657**：`slice_call::<_, crate::std_bindings::WorkspaceOpenContext>("ride-std::core::workspace-open", &init)`（`.map(drop)` 丢弃值，必须 turbofish）。
- **client.rs:408**（chat）：`slice_call::<_, ChatContext>("ride-std::client::chat", &ctx)`（塌缩后仅 `.output` 字段访问）。
- **client.rs:630**（session）：`slice_call::<_, SessionContext>("ride-std::client::session", &session_ctx)`。
- **5 处 client_slice! 改写**：函数返回类型 `Result<XContext, BusError>` 已约束 Resp，无需 turbofish。
- **753/843**：match 的 Some 分支已给定 SettingsContext，Resp 可推断，无需 turbofish（加了也无害）。
- 仓库先例：wasm.rs:3480 已用 `.slice_call::<_, String>(...)`。

**WatchEvent 边界**：Task 4 只删 `std_bindings.rs:25` 的 `pub use ...session_stream::WatchEvent;`；`client.rs:13` 的对应 import 留到 Task 6 随 session-stream 重写一起解决。big-bang 期间该悬空引用不编译，可接受。

（这是纯类型推断的技术细节，不涉及设计决策，由 top-level 直接裁决，无需用户确认。）

### A10. Task 5 的精确删除边界（typed 入口 vs 共享洋葱内核）

Task 5 前亲自追踪 `onion_hops`（wasm.rs 10 处 + actor.rs 多处）发现：**typed onion 和 network channel 的 ctx.next 共用同一套 host 洋葱内核**。plan Task 5 的"onion_hops 若 typed 不用就删"是错的。精确边界：

**删除（typed onion 入口 + 其专属结构）：**
- `onion_schema()` 自由函数（:377）——从 wasm 组件推导 typed 接口 schema；network 不需要
- `OnionFunction`(:613) / `OnionInterface`(:624) / `OnionSchema`(:631) / `OnionInvocation`(:668)
- `OnionStep`(:841) / `ActiveOnionChain`(:852) / `unhandled_onion()`(:1626)
- `BusModule` trait 的 `onion_schema()`(:684) 和 `invoke_onion()`(:688) 方法 + 所有 impl（WasmModule :3072/:3078，native test modules 等）
- `Bus::onion_steps()`(:1729) / `call_onion()`(:1808) / `continue_onion()`(:1846) / `call_slice()`(:1878)
- `HostState` 里只服务 typed onion 的字段（若有）
- `lib.rs` 的 `OnionInvocation`/`OnionSchema`/`OnionFunction`/`OnionInterface` 导出
- wasm.rs `#[cfg(test)]` 的 typed onion 测试（TEST_IFACE/compute，~2995-3241）

**保留（network channel 的洋葱内核，绝对不能删）：**
- `ActiveOnionHop`(:2019) —— network listener 的 hop 记录
- `onion_hops` 字段（HostState :1991/2032/2192 等）+ `group_tracker`（TaskGroupTracker）
- `ctx.next()`（`HostContextWithStore::next`，:2329）—— 它从 onion_hops 读 chain_id 续接 network 链
- `invoke_listener` 里写 hop 的逻辑（`actor.rs:393` + `:492-513` 的 wraps_next insert/remove）
- `NETWORK_LISTENER_IFACE` 常量
- `emit`/`deliver`/`network_steps`/`run_network`/`chain_value`

**验证依据**：`actor.rs:385-400` 的 invoke_listener 会写 `ActiveOnionHop{iface: NETWORK_LISTENER_IFACE, func:"handle", chain_id, ...}` 到 onion_hops；`wasm.rs:2345-2365` 的 ctx.next 读它并 `bus.network.cursor(hop.chain_id)` 续接。**删掉这套 = channel 洋葱失效 = 整个重构目标崩溃。**

**host 瘦身的真实规模**：删的是 typed 入口（call_onion/onion_steps/OnionSchema/OnionFunction/OnionSchema 推导/Val 转换中只服务 onion 的部分），保留的是 network 洋葱内核。82 处 onion 引用里，大部分是 typed 入口（删），少部分是共享内核（保）。逐个判断，不要按"名字含 onion 就删"。

### A11. 删干净：连同 schema 挂载校验数据流一起删除（用户裁决"删干净"）

Task 5 发现 A10 把 `OnionSchema`/`onion_schema()` 归入删除，但它们是挂载/校验/boot 数据流输入，被 network 挂载路径消费。用户裁决：**删干净**——把整套 schema 挂载校验数据流一并删除，扩大改动范围。

**删除范围扩大到**（超出原 plan Task 5 的 wasm.rs/lib.rs）：
- `crates/ride-kernel/src/module/bus_view.rs`：`place()` 的 schema 参数、`fits`、`mount_local`、`mounted_schema`、`check_table_fit` 调用
- `crates/ride-kernel/src/lifecycle.rs`：`mount`/`swap` 的 schema 获取与 `validate_onion_declarations` 调用
- `crates/ride-kernel/src/module/install.rs`、`crates/ride-kernel/src/host.rs`：schema 相关调用
- `crates/ride-kernel/src/wasm.rs`：`check_onion_compatibility`、`check_single_core`、`check_table_fit`、`validate_onion_declarations`、`ModuleEntry.schema` 字段、`onion_interface`/`onion_schema`/`interface_has_handle`/`contains_handle_type`、`prepare_module` 的 schema 参数、`instantiate`、`TestProbe`、`plain_json_to_val`/`json_to_val` 中只服务 onion 的部分
- `crates/ride-kernel/src/wasm/host/actor.rs:61` 的 `onion_schema` 字段及传递链；**删 `invoke_exported_onion` 里 typed 的 wraps_next（:492-513），保 `invoke_exported_listener` 里 network 的 hop 写入（:391-400）**（A10 行号漂移，以此为准）
- 测试：`tests/module_lifecycle.rs`、`tests/wit_typed_events.rs`、`tests/module_install.rs` 里 typed 相关测试

**保留**：
- `check_table_fit` 里"module name 不能重复"的校验——它独立于 schema，用 `manifest.name`，network 挂载仍需要。**做法**：不要整个删 `check_table_fit`，而是去掉它的 `schema` 参数与内部两个 schema 校验调用，只留 name 唯一性检查（或把 name 检查内联到 place）。
- network 洋葱内核（A10 的保留清单不变）：`ActiveOnionHop`/`onion_hops`/`group_tracker`/`ctx.next`/`invoke_listener 写 hop`/`NETWORK_LISTENER_IFACE`/`emit`/`deliver`/`network_steps`/`run_network`。

**关键**：A10 的"保留 network 内核"和 A11 的"删 schema 校验"边界——前者是 ctx.next 的运行时 hop 机制，后者是挂载期的 iface/func 签名校验。前者留，后者删。`check_single_core` 的"禁止两个 core 导出同一 iface/func"是 typed 概念（network channel 唯一性由 `listens` + module name 唯一性保证），删除无需替代。

（这是用户裁决的方向，top-level 记录。）

### A12. 改写 `load_ride_std_wasm.rs` e2e（用户裁决选项 1）

Task 5b 发现这个 701 行 e2e（真实 wasm 加载 + agent/tool 循环）的 PolicyPatch 用 typed onion 拦截 3 个 slice。用户裁决：**改写为 channel 化，保住 e2e**（它正好验证 channel 能替代 typed onion 做插件拦截——重构核心卖点），不删。

改写要点：
- `PolicyPatch` 从实现 `BusModule::onion_schema`/`invoke_onion` 改为实现 `invoke_listener`（native listener），`manifest().with_listen()` 声明它监听 3 个 channel：`ride-std::core::turn-prepare`、`ride-std::core::provider-request`、`ride-std::core::tool-catalog`（A2 全名）。
- 每个拦截逻辑：从 chain 的 `frame` key 读请求 JSON → `ctx.next()` 让下游 core 处理 → 从 `response` key 读回 JSON → 改对应字段（system-prompt 追加 `[PATCHED_BY_WIT_MODULE]` / headers 加 `x-onion` / specs 改动）→ 写回 `response`。用 serde_json 改，不再操作 `Val::Record`。
- `OnionSchema`/`OnionInterface`/`OnionFunction`/`OnionInvocation` 的 import/构造全部删除（PolicyPatch 不再需要 schema）。
- 3 处 `bus.call_onion(...)`（:488/:523/:557）改为 `bus.deliver(channel, "peer", frame)` 或从 kv 读 response（相当于 slice_call 的效果）；具体看每个测试在验证什么，保持断言语义不变。
- 保留这个 e2e 验证的核心：真实 wasm 加载、workspace open、auth、Loro WS、SSE、tool 执行链路——typed onion 只是 plugin 注入手段，换成 channel listener 后这些都要继续跑通。

（用户裁决，top-level 记录。）

### A13. session-stream 保留为 WIT stream 例外（用户裁决 B；覆盖 3.7 的 S2）

Task 6 追踪发现：session-stream 是唯一的"真流"（guest RunningState watch channels → 常驻 task → 持续推事件），不是 Ctx→Ctx 请求-响应。WIT stream 是为它设计的；channel 化需要新增 listener+registry+轮询（≥200 行、偏离"简化"）。用户裁决 **B：保留 session-stream 为 WIT stream 例外**，其余 11 个 Ctx→Ctx slice 保持 channel 化。3.7 节的 S2（订阅模式）作废。

**恢复量（已核实，约 +35 行）——核心实现一直在，只删了接口壳：**
- guest `watch()`/`watch_row()` 函数体（client/mod.rs:197-360，含 write_agents/write_models/current_conversation）**未删**，不动。
- host `client.rs` 的 WatchEvent 消费（:624-680）+ watch_row（:1107）**未删**，不动。
- host `std_bindings.rs` 的 `client_watch`/`client_watch_row` 实现（:27-80）**未删**，不动。
- bindgen 块（std-host world）**未变**，WIT 恢复后 `exports::ride::std::session_stream` 自动重新生成。

**需要恢复的：**
1. `crates/ride-std/wit/std.wit`：恢复 `interface session-stream` 定义（24 行，从 `git show c367f7f:crates/ride-std/wit/std.wit` 原样取），并在 `std-guest`/`std-host` world 恢复 `import session-stream` + `export session-stream` 两行。（恢复后这两个 world 除 network/module guest 外多一个 session-stream export——这是唯一的 stream 例外。）
2. `crates/ride-std/src/client/mod.rs`：恢复 `use crate::exports::ride::std::session_stream::{self as stream_exports, ConversationSnapshot, WatchEvent};`（Task 3 删的）+ `impl stream_exports::Guest for StdComponent { watch/watch_row }`（Task 3 删的 6 行转发壳）。
3. `crates/ride-kernel/src/std_bindings.rs`：恢复 `pub use self::exports::ride::std::session_stream::WatchEvent;`（Task 4 按 A9 删的那一行）。

**不恢复**：其他 11 个 typed slice 的 WIT/impl/桥接（保持 channel 化）。

**恢复后整体增减**：约 +35 行，重构总计仍净减约 1950 行。

这是个明确的"承认 stream 和 channel 是不同抽象"的设计收敛，不是双轨残留——11 个请求-响应走 channel，1 个流走 stream，各按其性。
