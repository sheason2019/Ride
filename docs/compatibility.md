# Ride 版本兼容性声明与演进约定 (`docs/compatibility.md`)

> **核心原则：声明式约定优于重型程序化门禁。**
> Ride 不在内核里堆叠复杂的运行时能力矩阵或强制断连拦截器；兼容性依赖 **极简、一眼可读的描述文件声明** + **维护者/Agent 自觉遵守的前向/后向演进纪律** + **PR 提审期 AI Review (`D8`) 主动暴露风险并由用户自行确认**。

---

## 一、为什么需要这套约定？

Ride 的各端通过 **4 条独立异步通道**分发：
1. **Desktop / Android GUI Shell**（`ride-tauri`，通过应用内更新器 `stable.json` / `beta.json` 与 GitHub Releases 发版）；
2. **CLI 与 TUI Shell**（`ride-cli` + `ride-ratatui`，通过 crates.io / `cargo-binstall` 独立发版）；
3. **官方标准模块**（`ride-std` / `ride-std-ext`，通过 GHCR OCI 独立发版）；
4. **第三方 / Foundry 模块**（独立仓库或本地打包）。

因此，**旧壳连新 Central、新壳连旧 Central、旧壳载新模块、新壳载旧模块** 是常态。仅靠单仓发版锁步（`scripts/version.mjs`）只能防止单次提交内部漂移，无法解决多端版本错位。

---

## 二、极简声明式描述字段（仅看描述文件即可判别）

### 1. 模块侧：`module.json`（及 `candidates.json` 镜像）

```json
{
  "id": "ghcr.io/sheason2019/ride-std-chat",
  "version": "0.1.2-rc.2",
  "protocol": "0.1.2",
  "shells": {
    "tauri": "^0.1.0",
    "ratatui": "^0.1.0"
  },
  "wasm": "ride_std_chat.wasm",
  "assets": "ui/chat",
  "asyncapi": { "..." : "..." }
}
```

- **`protocol`（必填，Cargo-style SemVer 要求）**：
  - 声明模块所需的 `ride:kernel` 协议版本范围（由现有 `version_satisfies(PROTOCOL_VERSION, &manifest.protocol)` 求值）。
  - 写 `"0.1.2"` 等价于 `"^0.1.2"`（`>=0.1.2, <0.2.0`）；进入 `1.0` 后 `"^1.0.0"` 表示 `>=1.0.0, <2.0.0`。也可以写显式区间（如 `">=0.1.2, <0.2.0"`）。
  - 必须为纯 `MAJOR.MINOR.PATCH` 语义约束，**严禁把产品 `-dev.x` / `-rc.x` 后缀写进 `protocol`**。
- **`shells`（可选，按需声明）**：
  - 仅当模块对特定 Shell 的 UI 能力 / 桥接契约有最低版本要求时填写，格式为 `{ "<shell-id>": "<semver-req>" }`（当前标准 shell ID：`tauri`、`ratatui`、`cli`）。
  - 遵循 Cargo SemVer 语义：预发布壳版本（如 `0.1.2-rc.2`）满足 `^0.1.0` 或 `>=0.1.2-rc.0, <0.2.0`，但小于正式版 `0.1.2`（不满足 `^0.1.2`）。
  - 纯后台模块（如 `ride-std-agent`、`ride-std-provider`）**无需填写 `shells`**。
  - **温和提醒、绝不硬锁死**：当运行中的 Shell 版本不满足 `shells[shell_id]` 时，Peer / UI / `ride doctor` 给出明确的版本提醒警告，由用户自行决定升级或继续使用，**不武断拦截模块运行或断开 Central**。
- **描述文件自身的前向兼容（忽略未知顶层字段与两步滚动发布）**：
  - 从本约定落地后的宿主版本起，运行期 `ModuleManifest` 解析**不使用**顶层 `#[serde(deny_unknown_fields)]`，确保未来新增顶层元数据时旧宿主不会崩溃。
  - **两步滚动发布原则**：早期已发布版本（`<= v0.1.2-rc.2`）仍开启了顶层 `deny_unknown_fields`；因此核心模块在所有目标宿主尚未升级前保持省略 `shells`（序列化时因 `skip_serializing_if = "BTreeMap::is_empty"` 不输出该字段），待宿主版本普及支持后再按真实最低壳版本按需填写 `shells`。
  - 本地开发与打包检查时，`ride module check` 会对 `module.json` 中不在已知顶层字段表里的键给出非阻塞 `warning`（帮助及时发现拼写错误，如误写 `shell` 而非 `shells`）。

### 2. 宿主与壳侧：Central / Peer / Shell

- **Central** 在 `ride/v1/info`（`ProbeReply`）与 `kernel/modules` `Version` 响应中声明自身 `{ version, protocol }`。
- **Peer / Shell** 持有自身 `shell_id`（`tauri` / `ratatui` / `cli`）、产品版本 `BUILD_INFO.version` 与内核 `PROTOCOL_VERSION`。
- **GUI Web Bridge**（`postMessage`）：`ride:env` 可选携带 `shell: { id, version }`，`ride:ready` 可选携带 `sdkVersion`；均为增量可选字段，旧壳与旧模块完全无感兼容。

---

## 三、前向 / 后向兼容判定准则（维护者与 AI Reviewer 统一尺子）

任何触及跨边界契约的变更，动笔前与提审时必须同时核对 **后向兼容**（新端对旧端）与 **前向兼容**（旧端对新端）：

| 契约边界 | ✅ 兼容变更（无需 bump 破坏版本） | ⚠️ 需显式处理 / 风险提示（降级或更新 `shells`） | ❌ 破坏性变更（必须 bump 契约版本或经用户确认） |
| --- | --- | --- | --- |
| **`module.json` 清单** | 新增可选顶层字段（运行期已忽略未知字段） | 新增可选 `shells` 约束或收紧最低版本 | 删除/重命名必填字段、改变字段语义或类型 |
| **`wit/*.wit` (`ride:kernel` / `ride:ratatui`)** | 文档注释调整、内部实现重构 | 新增独立可选扩展接口（Guest 经 `ctx.has_extension` 探测且缺省可降级） | 删除/重命名接口或函数（如移除 `ride:kernel/sqlite`）、修改 record/enum/variant 签名、升级 WIT `@x.y.z`（Wasmtime 精确链接，旧壳无法加载新 `@` 导入） |
| **AsyncAPI 3.0 总线通道** | 响应/事件新增可选字段、在标有 `"x-open": true` 的订阅者枚举新增变体、新增 `"x-optional": true` 外部调用 | 新增可选扩展通道（缺失时模块可降级） | 删除/重命名通道、改 `x-mode`/`x-locality`、请求新增必填字段、给封闭枚举（无 `x-open`）新增变体、修改已有字段类型 |
| **Control Plane (`ModuleOp` / `ProbeReply` / `ModuleView`)** | 响应结构新增可选字段（消费方忽略未知字段）、新增可选 `ModuleOp`（调用方对旧 Central 返回错误做降级处理） | 新壳调用新 `ModuleOp` 导致旧 Central 报未知 op | 修改/删除已有 `ModuleOp` 参数或响应必填字段、改变 `ride/v1/*` Zenoh key 表达式 |
| **GUI Web Bridge (`postMessage` / `@ride/sdk`)** | `ride:env` / `ride:ready` 新增可选字段；新增可选 `ride:rpc` 且模块 UI 对“Unsupported host bridge request”做优雅降级 | 模块 UI 依赖新 Shell 行为（需在 `module.json` 更新 `shells.tauri` 范围） | 修改/删除已有消息类型、改变现有 `ride:rpc` 参数或返回结构 |
| **本地持久化（`state.json` / `config.json` / `Conversation`）** | 新增带安全默认值的可选字段 | 升级 `STATE_FORMAT` 且旧格式可自动迁移或重装清理（参考 `ModuleState::load_for_reinstall`） | 旧版程序读新版文件未做 `format > current` fail-closed，或破坏存量用户数据 |

---

## 四、维护者操作指南（何时改声明？）

1. **常规 Bugfix / 内部重构 / 纯 UI 美化**：
   - 不改 `protocol`，不改 `shells`；按 `node scripts/version.mjs status` 保持锁步发版节奏即可。
2. **模块开始依赖某新版 Shell 才有的能力（如新增的 Web Bridge RPC 或 TUI 能力）**：
   - 若前端/Guest 已做降级处理：可不收紧 `shells`，保留前向兼容旧壳；
   - 若该能力为核心体验、旧壳下无法正常工作：在对应 `module.json` 中更新 `"shells": { "tauri": "^x.y.z" }`（或 `"ratatui"`），让旧壳用户仅凭描述文件就能看到温和升级提示。
3. **宿主 `ride:kernel` 或 `ride:ratatui` WIT 发生破坏性变更**：
   - 必须评估并向用户明确提出是否递增 `PROTOCOL_VERSION` / `wit` `@x.y.z`；
   - 若在 `0.x` 阶段经用户拍板保持 `PROTOCOL_VERSION` 不变（例如移除 `ride:kernel/sqlite`），必须在 PR 中显式说明破坏范围与迁移方式，绝不允许静默合入。
4. **验证与自查**：
   - `ride doctor` 会核对本地 Peer 与 Central 的 `protocol` 一致性，并报告模块声明的 `shells` 提醒与 AsyncAPI 契约警告；
   - 第三方模块使用 `ride module check` 校验 `module.json` 合法性（`protocol` 与 `shells` 均为合法 SemVer 要求）。

---

## 五、AI Review 门禁与用户确认闭环

在 `.agents/skills/ride-agent-review/SKILL.md` 中，兼容性审查作为独立强制维度 **`D8`**：
- 每次 PR 只要触及上述 6 类契约边界，独立只读 Reviewer Subagent 必须逐项核对**前向兼容**与**后向兼容**，检查描述文件声明（`protocol` / `shells` / `x-open` / `format`）是否诚实反映真实改动；
- 凡存在未声明或未处理的跨版本破坏，Reviewer 直接 `REJECT`；
- 凡属于有意识的 Breaking Change 或需要双端协同升级的改动，必须在《Agent 评审裁决单》中单列**「兼容性影响与风险披露」**，由**用户本人确认接受风险**后再合入 PR。
