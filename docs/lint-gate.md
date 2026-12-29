# Lint gate：提交前代码质量的强制门禁

这份文档回答三件事：**门禁拦什么、为什么拦这些、它从哪里来**。
改规则的人（含 agent）先读这里，再改 `Cargo.toml` / `clippy.toml` /
`.githooks/pre-commit` / `crates/ride-tauri/ui/apps/shell/tsconfig.json`。

## 一句话

用户的要求是：重复代码、大文件、圈复杂度这类**不利于复用和可维护性**的
问题，**从一开始就不该被允许 commit**，不靠人肉 review。所以规则必须是
机器判定，且必须在 commit 之前。**门禁不能只是配置好看**——每一条都在
本仓库上实测过拦得住，见「实测证据」。

## 七道门，跑在 `.githooks/pre-commit`（缺失工具一律 fail closed）

| # | 拦什么 | 用什么 | 失败时 |
|---|---|---|---|
| 0 | Rust 格式漂移 | `cargo fmt --check` | 打印 diff，拒 commit |
| 1 | Rust 存量与新增的一切 clippy 违规（native crates） | `cargo clippy --tests -- -D warnings` | 打印违规行，拒 commit |
| 2 | 同上，但目标是 wasm 的十二个 `ride-std` / `ride-std-ext` / `ride-js-runtime` 同构模块 | 单条统一 `cargo clippy -p ... --target wasm32-wasip3 --tests -- -D warnings`（12 个 crate 并行） | 同上 |
| 3 | 新增的**逐字重复代码**（Rust + `ride-std/ui` + `ride-tauri/ui` TypeScript/TSX） | `jscpd --baseline .jscpd-baseline.json --fail-on-new-clones 0` | 打印新 clone 的位置，拒 commit |
| 4 | 超过 1000 生产行的文件（`.rs` / `.ts` / `.tsx`；已移除空 `frozen` 清单，排除 `__tests__/`、`tests/`、`*.test.*`、`*.spec.*`、`**/contract.rs`、`*.gen.rs`） | pre-commit 内的行数检查 | 列出超限文件与上限，拒 commit |
| 5 | 全仓清单 `version` 漂移、误改 `protocol`、或新前端 workspace 包漏登记 | `node scripts/version.mjs check`（含 `pnpm-workspace.yaml` 覆盖校验；`PROTOCOL_VERSION` 唯一源在 `crates/ride-kernel/src/foundation.rs`） | 列出漂移清单路径与期望值，拒 commit |
| 6 | 前端全工作区 TypeScript 类型与双端单测 | `pnpm --dir crates/ride-tauri/ui -r typecheck` + `@ride/shell test` + `@ride/std-ui test` | 打印错误，拒 commit |

第 2 道覆盖**十二个**目标 `wasm32-wasip3` 的 crate：4 个纯安全 `ride-std` 核心模块（`ride-std-agent`、
`ride-std-provider`、`ride-std-peer`、`ride-std-chat`）、7 个 `ride-std-ext` 可选扩展模块（`ride-std-ext-dispatch`、`ride-std-ext-subagents`、`ride-std-ext-mcp`、`ride-std-ext-time`、`ride-std-ext-counter`、`ride-std-ext-novel`、`ride-std-ext-foundry`）与通用 JS 运行时 `ride-js-runtime`。
核心 4 个 wasm crate 由 `crates/ride-std/module.json` 聚合依赖声明，扩展 7 个 wasm crate 由 `crates/ride-std-ext/module.json` 聚合依赖声明（TUI 与 GUI 视图已收敛到对应同构模块自身的 Peer 入口中，不再拆分独立 `*-tui` 或 `ride-std-workspace` 模块）。
`ride-std-*` 被 `default-members` 排除（只对 `wasm32-wasip3` 编译）；`ride-ratatui` 则回归纯原生 Host（`default-members` 之一），TUI Guest 侧不再有 Rust SDK Cargo 依赖，而是直接 vendor `wit/deps/ratatui.wit` 调用 WIT `ride:ratatui@0.1.2`。

只读文档、脚本的提交可以 `git commit --no-verify`。代码改动不许跳过。

跳过门禁相当于没有门禁：所以每一道都在本仓库实测过**零误拦**，正常提交
（改字符串、加测试、移动文件）都能过，见下文实测记录。

## WIT：一个接口一个源，bindgen 用相对路径（不再有第 3 道拷贝门）

过去每个 wasm crate 都自带一份 `wit/deps/kernel.wit`（还有 provider 的
六份 WASI、`std-types.wit` 的两份），靠门禁逐字节比对才不至于漂移。
现在这些副本**全部删除**：7 个 `ride-std-*` crate 收拢到 `crates/ride-std/`，
契约按层归属，每个模块自带它需要的那几份，**拷贝允许，漂移不允许**——

- 每个 wasm crate 的 `wit/` 长成它作为 module 发行时的样子：自己的契约
  `<name>.wit`（只写类型和接口，不提 kernel、不提 wasi）、自己的 world
  `guest.wit`、以及 `deps/` 下**恰好是它需要的**那几份拷贝。
  `path: "wit"` 一个条目，依赖清单就是这个目录本身。
- 契约的源在 owner 自己的 `wit/`：`kernel.wit` 在 `ride-kernel`，
  `provider.wit` / `agent.wit` / `persist.wit` / `workspace.wit` / `peer.wit` 各在
  `ride-std-<name>`，`ratatui.wit` 在 `crates/ride-ratatui/wit/ratatui.wit`（需要声明式 Ratatui TUI 的模块在 `wit/deps/ratatui.wit` vendor 并受第 5 道 `cmp` 门禁守卫）。WASI 0.3 两份的源在 `ride-std-provider/wit/deps/`——
  它按需保留 `clocks.wit` 与 `http.wit`（已裁去未用的 `service`/`middleware` world
  及 `cli`/`filesystem`/`random`/`sockets`），其余需要时钟的模块只保留 `clocks.wit`。
- 契约与 world 分文件，是为了消费方 vendor 契约时不被 owner 的 world 拖进
  自己不用的 wasi：instructions 与扩展模块需要 `workspace.wit` 的 `ext`
  接口，不需要 workspace 自己 world 里的 `wasi:clocks`。
- host shell（`ride-ratatui` / `ride-tauri`）不是 module，不拷贝：`ride-kernel` 自身同构提供 Central 与 Peer 运行时，各端直接依赖 `ride-kernel`。
- 所有 `crates/ride-std/ride-std-*` 都是独立 wasm `cdylib` 模块，不再保留任何
  跨模块共享的原生 rlib（原 `ride-std-core`、`ride-std-conversation` 均已删除）。

为什么允许拷贝：第三方 module 要发行就只能 vendor 自己的依赖，in-tree 的
模块和它同形，内核加载 module 的那条路径才被引擎自己每天证明一遍。为什么
必须有第 5 道门：frame 是 JSON 过总线，一个用旧契约编出来的模块在链接期
不会报错，运行时才炸；逐字节比对是唯一能在 commit 时抓住漂移的办法。

`crates/ride-kernel/tests/fixtures/*/wit/` 下各夹具自己的最小接口是手写的，
不是任何文件的拷贝，不在比对范围内。

于是不再有"副本不一致"这一类错误可以犯——编译本身就是校验：一份源改了，
所有引用它的 bindgen 点下一次编译就一起变。门禁里原先比对
`kernel.wit` / `std-types.wit` 副本的那两段因此删除。

## 重复代码扫描覆盖哪些目录（第 3 道）

`crates/ride-kernel/src`、`crates/ride-license-build/src`、十二个 `ride-std` / `ride-std-ext` / `ride-js-runtime` wasm crate 的 `src`（排除各独立模块自包含的 `**/contract.rs` 与 `**/*.gen.rs` 契约类型镜像文件），加上 `crates/ride-ratatui/src`、
`crates/ride-cli/src`、`crates/ride-tauri/src`、`crates/ride-std/ui/src`、`crates/ride-tauri/ui/{apps/shell,packages/tokens,packages/sdk,packages/ui}/src`。
原 `ride-contract`、`ride-asyncapi-bundle`（已并入 `ride-kernel::asyncapi::bundle`）、`ride-std-core`、`ride-std-conversation`、`ride-std-peer-adapter` 与已下线的 `crates/ride-flutter` 均已删除，不再扫描。

历史上把共享 rlib 补进扫描范围时抓到过一处真实重复，说明「只扫 wasm crate 的 src」在存在共享 rlib 时是漏的：

**`impl BusError` 有四份。** `ride-std-core/src/types.rs` 里那份纯数据孪生，与
`ride-std-peer/src/lib.rs`、`ride-std-workspace/src/lib.rs`（各自是 WIT 生成
类型的本地 `impl`）逐字节相同，各 58 行；`ride-kernel/src/wasm.rs` 的 host 侧
也是同一份。拆之前只有 kernel ↔ `ride-std/src/lib.rs` 一对（`main` 上实测：两边
各 58 行、`identical: True`），已经进过基线；拆开后一个 crate 变成三个，于是
「新」的那一对出现了。

处理方式是**删掉不是复制**：`ride-std-core` 那份只被用到 `new` 与 `internal`
两个构造器，其余 `invalid` / `unauthorized` / `not_found` / `trapped` /
`with_status` / `with_detail` 全是**从未被调用的死代码**——正是这六段死代码与
WIT 那份重叠成了 clone。删到只留两个构造器后，`crates/ride-std/ride-std-core/src`
进扫描范围 **0 new**（30 clones，与不含 core 时同数）。后来整个 crate 被删除，
这一项随之退出扫描目录清单。kernel 侧保留自己的 `impl`：`ride-kernel` 从不依赖
guest 词汇，那一对是基线的既有条目，也是「两种拼写天然一样」的合理重复。

## Rust：启用了哪些 lint，为什么

`Cargo.toml` 的 `[workspace.lints.clippy]`，各 crate 用 `[lints] workspace = true`
继承。基础是 **`clippy::all`**（correctness / suspicious / style / complexity /
perf），`-D warnings` 把它整体变成门禁。在此之上只加了**有依据**的几条：

| lint | 组 / 默认 | 为什么加 |
|---|---|---|
| `too_many_lines` | pedantic / allow | 函数长到装不进一屏就难以复用。阈值 150（见 `clippy.toml`） |
| `match_same_arms` | pedantic / allow | 两个 arm 体相同，通常是复制粘贴，也可能是该用 `\|` 合并 |
| `excessive_nesting` | complexity / warn | clippy 官方点名的「认知复杂度」替代品 |
| `allow_attributes_without_reason` | restriction / allow | 每个 `allow` 必须写理由，否则豁免是黑洞 |
| `undocumented_unsafe_blocks` | restriction / allow | 每个 `unsafe` 块必须写 SAFETY 注释 |
| `unsafe_op_in_unsafe_fn`（rust） | rustc | 2015 风格之外必须显式 unsafe |

### 为什么不启 `cognitive_complexity`（重要）

clippy 官方文档原文（`rust-lang.github.io/rust-clippy/master/index.html`）：

> The true Cognitive Complexity of a method is not something we can calculate
> using modern technology. This lint has been left in restriction so as to not
> mislead users into using this lint as a measurement tool.
> **Lints to consider instead of this: `excessive_nesting`, `too_many_lines`**

所以**不**把圈复杂度当指标。同理 clippy 没有可靠的圈复杂度实现，本仓库
不设「复杂度分数」门禁，只设**可判定的形状**（函数多长、嵌套多深、arm 是否重复）。

### 为什么不启 `clippy::pedantic` 全集

实测：`pedantic` 全集在本树产生 **175 处**告警，其中
`redundant_closure_for_method_calls` 一项就 **79 处**（`|x| x.foo()` 写成
`Type::foo` 的纯化妆改动）。为了 79 处化妆改动去改 44 个文件，然后让门禁
一开始就是红的——结果是人人 `--no-verify`。**只挑有可维护性价值的**，
并把存量修干净到 0，门禁才有意义。

### 阈值（`clippy.toml`）

```toml
too-many-lines-threshold = 150      # 默认 100 太紧：一个大 match 就超
excessive-nesting-threshold = 8     # 不设这个值 excessive_nesting 根本不触发
```

`excessive_nesting` 实测阈值扫描（本树）：4→132 处、5→32、6→14、7→9、8→1、9→0。
取 8：一次修掉那一处，之后任何新代码嵌套超过 8 层必拦。阈值 8 的实测拦截见下文。

### 生成文件豁免

`std_bindings.rs` / `wit_bindgen::generate!` 的产物由宏展开在 `OUT_DIR`，
源码里没有可 lint 的展开体，不需要额外豁免。各独立 WASM 模块的 `src/contract.rs`（以及 `*.gen.rs`）是与自身 `module.json` 镜像对齐的自包含协议 DTO 与 channel 常量清单（原 `ride-contract` 过程宏删除后各模块保持零共享 rlib、零宏依赖），跨模块共享同一上游 wire 协议（如 `AgentEvent`、`ApiRequest`、`ContentBlock`）属于有意边界镜像，因此在 `.githooks/pre-commit` 的 `jscpd` 与 1000 生产行门禁中跳过 `**/contract.rs` 与 `**/*.gen.rs`（`cargo fmt` 与 `cargo clippy --tests -- -D warnings` 仍照常检查）。`crates/ride-tauri/gen/schemas/`
与前端 `dist/` 不入版本库，由 `.gitignore` 忽略。

## 重复代码：为什么是 jscpd + baseline，不是自己写

调研过的方案与结论：
- `cargo-duplicates`：查**依赖**重复，不是代码重复。排除。
- `rust-code-analysis`（Mozilla）：给复杂度指标，无跨文件重复检测。排除。
- `pmd-cpd`：不支持 Rust/Dart。排除。
- **`jscpd`**：token-based、原生支持 rust + typescript + tsx、单遍全树 **~0.1 秒**。选它。

### baseline 而不是「重复率上限」

先试过「全树重复率上限」（`jscpd -t 1`，现状 0.49%），放弃了：**比率会被新增
代码稀释**——往 5 万行里加几百行重复，比率仍可能在阈值内，门禁失效。

`--baseline .jscpd-baseline.json` 用官方实现的 **content-hash 指纹**（同一个
SARIF 里的 `partialFingerprints["jscpdCloneHash/v1"]`）：文件里已接受的重复
写在基线里，任何**不在**基线里的 clone 就是新增重复。精确、不被稀释。

实测指纹的稳定性（`/tmp/lab3`，两个相同函数 + 各种改动）：

| 改动 | 指纹 | 判定 |
|---|---|---|
| 基线 | 不变 | — |
| 顶部加注释 / 空行（clone 下移） | **不变** | 不误报 ✅ |
| 两 clone 之间插无关函数 | **不变** | 不误报 ✅ |
| 文件顶部插无关函数 | **不变** | 不误报 ✅ |
| 改文件名 / 换目录（`git mv`） | **不变** | 不误报 ✅ |
| 纯空白改动 | **不变** | 不误报 ✅ |
| **clone 恰是文件最后一段**，再在后面追加 | **变** | 误报 ⚠️ |
| clone 内部改一个变量名 | 变 | 真拦截（内容确实不同了） |

**那条误报**是真实存在的，但只在「clone 结束位置之后紧跟 EOF」时发生。
拆分后本树有 15 个 clone 侧落在 EOF（`end` 与文件总行数相差 0–3 行，用
`--reporters json` 逐个核对），所以在 `jscpd 5.4.3` 上重新实测了这条路径：

| 场景 | 结果 |
|---|---|
| 在 `ride-std-peer/src/channel_dispatch.rs` 末尾追加注释 | 30 clones，**0 new** ✅ |
| 在 `platform/paths.rs`、`workspace/view.rs`、`conversation/status.rs` 末尾各追加一行 | 30 clones，**0 new** ✅ |
| 从 `ride-ratatui/src/text.rs` 逐字复制 35 行到新文件 | **1 new → 拦下，exit 1** ✅ |

也就是说：在当前版本上，EOF 紧邻**不产生误报**，而真正的逐字复制照样拦得住。
容差取 **0** 因此仍然成立，且比拆分前更有底气——旧文档里「本树没有 clone 落在
EOF」这个前提已经不成立，结论却仍然成立，因为前提本身在这个版本上不再是误报的
充分条件。

如果将来某个 jscpd 版本又让这条误报复活，处理方式是**把那个 clone 改成不重复**，
不是给门禁加容差：容差会把逐字复制放走。

**容差 0 是刻意的，也是这次评审改掉的一处**：最初写的 `--fail-on-new-clones 3`
是洞——一次**逐字**复制只产生 **1** 个新指纹（两份相同内容 = 1 个 clone 对），
容差 3 会把最典型的违规放走。实测：复制 15 行到新文件 → 1 new → 容差 3 放行、
容差 0 拦截。现在用 0。

### baseline 刷新纪律（必须遵守）

`.jscpd-baseline.json` 是**已评审通过的重复清单**，不是「当前重复快照」。

- **只允许**在 review 明确认可「这段重复是合理的」（例如两种 wire format
  天然长得一样）时刷新，**且必须在添加重复的那个 commit 里一起提交**，
  commit message 说明为什么接受。
- **禁止**顺手 `--update-baseline` 让门禁变绿。那等于删掉门禁。
- 修掉一处重复后，规范做法是**降低**基线（重跑 `--update-baseline`，count 变少）
  或什么都不做——旧指纹留着不会误报，只是账上有条死记录。

**引擎Peer 端已纯化并收拢进 `ride-kernel`。** 原先的 `crates/ride-peer` 已合并进 `crates/ride-kernel`（`runtime` 与 `storage`），TUI（`ride-ratatui`）与 GUI（`ride-tauri`）均直接依赖 `ride_kernel`。

**独立 wasm 模块之间的协议边界收敛在 `agent` ↔ `peer` ↔ `provider`。** 共用的 `ride-std-conversation` rlib 取消之后，每个 `ride-std-*` crate 都是零内部 Rust 依赖的独立 wasm 模块：`ride-std-agent` 统一持有权威会话 SQLite 存储、状态机与事件流，`ride-std-provider` 独立持有模型配置（`config.json` `"providers"`）、流式网关与 `/models` 设置页，`ride-std-ext-dispatch`（归入 `ride-std-ext` 可选扩展）持有节点执行机清单、工具派发与 `/machines` 设置页，`ride-std-peer` 持有Peer 端只读副本缓存与 RPC 门面，`ride-std-chat` 持有纯 Peer 对话与会话/模型切页 UI/TUI（原 `ride-std-workspace` 已消解）。它们通过 `ride:std-provider/types`、`ride:std-agent/{events,api,ext}` 等 WIT 记录与 RPC/WS 线协议协作。这是取消共享 rlib 后的有意边界重复，已接受进基线；`ride-std-peer/src/peer/` 内部自己的重复**不**接受，必须复用一个函数。

移除 `crates/ride-flutter` 并切到 `rust,typescript,tsx` 扫描时，`.jscpd-baseline.json` 同步移除了 21 条已废弃条目，同时收齐了 `main` 上既有独立 wasm 模块与 `ride-peer` 测试夹具的 8 条边界指纹（`crates/ride-tauri` 自身 Rust 与 TypeScript/TSX 均保持 **0 clone**）。在后续微服务拆分中（撤销 `ride-std-persist` 并将服务端收敛进 `ride-std-agent`、`ride-std-provider` 与 `ride-std-peer`），基线同步刷新为 **10 条**跨独立 wasm crate 的协议/投影/HTTP 辅助边界指纹（`agent` ↔ `peer`、`agent` ↔ `provider`、`ext-persona` ↔ `ext-sources`、`ext-sources` ↔ `ext-subagents`；单 crate 内及 TS/TSX 均为 **0 clone**）。

刷新命令（目录清单必须与 `.githooks/pre-commit` 里的一致，否则基线与门禁各说各话）：

```sh
jscpd --min-tokens 100 --format rust,typescript,tsx \
  --ignore '**/__tests__/**,**/dist/**,**/node_modules/**,**/target/**,**/gen/**,**/contract.rs,**/*.gen.rs' \
  --baseline .jscpd-baseline.json --update-baseline \
  crates/ride-license-build/src \
  crates/ride-kernel/src \
  crates/ride-std/ride-std-provider/src crates/ride-std/ride-std-agent/src \
  crates/ride-std/ride-std-peer/src \
  crates/ride-std/ride-std-chat/src \
  crates/ride-std/ui/src \
  crates/ride-std-ext/ride-std-ext-dispatch/src \
  crates/ride-std-ext/ride-std-ext-subagents/src \
  crates/ride-std-ext/ride-std-ext-mcp/src crates/ride-std-ext/ride-std-ext-time/src \
  crates/ride-std-ext/ride-std-ext-counter/src \
  crates/ride-std-ext/ride-std-ext-novel/src \
  crates/ride-std-ext/ride-std-ext-foundry/src \
  crates/ride-std-ext/ride-js-runtime/src \
  crates/ride-ratatui/src \
  crates/ride-cli/src crates/ride-tauri/src \
  crates/ride-tauri/ui/apps/shell/src \
  crates/ride-tauri/ui/packages/tokens/src \
  crates/ride-tauri/ui/packages/sdk/src \
  crates/ride-tauri/ui/packages/ui/src
```

参数 `--min-tokens 100` 的由来：低于 100 token 的「重复」大量是
`#[derive(...)]`、`match` 的样板臂、测试夹具的相同前奏，噪音远大于价值。
100 token ≈ 10-15 行实义代码。

## 大文件：阈值与存量处理

**阈值 = 1000 生产行/文件**（Rust 与 TypeScript/TSX 同）。

关键：**只算生产行**。一个 Rust 文件的生产行截至第一个 `#[cfg(test)]`
（那行之前的一行不算）；前端的测试放在 `__tests__/` 目录，天然分开。
**约束真实在跑代码的测试写得多是资产，不是毒害**（前提是单测服务于真实工作的生产行为；重构时单测绝不能成为保留冗余代码或历史重复测试的理由，见 `AGENTS.md`）——按总行数设限会把「测试写得好」误判成
「文件太大」，与这个门禁的目的相反。`wasm.rs` 4232 总行里有 1039 行是测试，
按总行数会误伤。

当前**0 个**超标文件（全部 ≤ 1000 生产行）。原存量文件 `crates/ride-ratatui/src/app.rs` 已随旧 TUI 退场删除。新文件一落地超 1000 直接拦。
`crates/ride-std/ride-std-workspace/src/doc/conversation/` 与 `crates/ride-std/ride-std-peer/src/peer/doc.rs` 均 <1000，不在名单里。

`slack=25` 的理由：真实的小改动（补一段 SAFETY 注释、修一行逻辑）会让行数
动几下，零容忍会把正当提交也拦下；25 行足够小改，不足以塞进一个功能或一层抽象。

## 前端 TypeScript 与 Vitest 门禁（第 6 道）

`crates/ride-tauri/ui` 下所有 workspace 包均启用 TypeScript 严格模式（`strict: true`），
由 `pnpm --dir crates/ride-tauri/ui -r typecheck` 校验全部 5 个前端包（`@ride/tokens` / `@ride/sdk` / `@ride/ui` / `@ride/shell` / `@ride/std-ui`）跨包类型契约，
再运行 `pnpm --dir crates/ride-tauri/ui --filter @ride/shell test` 与 `pnpm --dir crates/ride-tauri/ui --filter @ride/std-ui test`（Vitest + Testing Library）
验证壳层布局、虚拟列表、Microfrontend SDK 能力网关、模块配置表单与移动端适配逻辑。

## 全仓版本号锁步门禁（第 5 道）

`Cargo.toml`（`[workspace.package].version`）、`crates/ride-tauri/tauri.conf.json`、
6 个前端 `package.json` 与 11 个 `ride-std` / `ride-std-ext` `module.json`（含元包 `packages[].version`）共用同一个发版 SemVer，
由 `node scripts/version.mjs check` 统一守卫：

1. 全部 20 个清单的 `version` 必须严格等于 `Cargo.toml` `[workspace.package].version` 且为合法 SemVer 2.0，且 `crates/ride-tauri/ui/pnpm-workspace.yaml` 匹配的每个前端包都必须登记在 `JSON_PACKAGE_PATHS` 中。
2. 全部 11 个 `module.json` 的 `"protocol"` 必须保持等于 `crates/ride-kernel/src/foundation.rs` 中的 `PROTOCOL_VERSION`——发版号升级或切换 `-dev.x` 预发布后缀时绝不允许误改协议号。
3. 本门禁只校验“多处清单一致”，不阻止合法开发提交；是否递增版本号由 `AGENTS.md` 中的远端锚定检查（`node scripts/version.mjs status`）与用户确认控制。

## 存量：从 54 处到 0

初始实测：default-members **28** 处 + ride-std（wasm 目标）**26** 处 = **54**。

处理方式（**没有**用大面积 `#![allow]` 压制）：

- `cargo clippy --fix` 自动修：约 30 处纯机械（`needless_borrow`、`op_ref`、
  `collapsible_if`、`clone_on_copy`、`useless_conversion` 等）。
- 手工真修：
  - `match_same_arms` ×10 → 合并成一个 arm（`Some([10, ..] | [192, 168, ..])`、
    `Event::Code(s) | Event::InlineMath(s)` 等）。
  - `type_complexity` ×5 → 提取 `type` 别名（`KeptMediaMap`、`TrailerPair`、
    `TaskQueue`、`Read`、`Unpacked`、`ChainStep`）。
  - `too_many_arguments` → 引入 `TestProbe` 结构体，把 9 个参数收成 1 个。该结构
    体后来随 `run_command_component` / `invoke_test_export` 这套 test-probe 执行
    器一起删除了：那条路径没有调用者。
  - `excessive_nesting` → 提取 `HostState::onion_target`，一段 30 行的
    嵌套闭包变成一次调用，两个分支共用（**这是本次唯一的净减抽象，且它去掉
    的是重复**，不是新增包装）。
  - `undocumented_unsafe_blocks` ×4 → 写 SAFETY 注释。
  - 其余：`len_without_is_empty`、`field_reassign_with_default`、
    `needless_range_loop`、`manual_checked_ops`、`let_underscore_future`、
    `single_match`、`empty_line_after_doc_comments`、`format_in_format_args`、
    `items_after_test_module`。

剩余 **11 处 `#[allow]`**（不含三个测试夹具的 `#![allow(warnings)]`，那是夹具
自己的最小模块，不参与本仓库的 lint 纪律），全部带 `reason`（由
`allow_attributes_without_reason` 强制），全部是**判定为不该用代码改掉的**：

| 位置 | lint | reason 大意 |
|---|---|---|
| `ride-std-agent/src/runner.rs` | `too_many_lines` | 一轮对话的推进就是一个顺序过程，拆开反而要传十几个局部状态 |
| `ride-std-workspace/src/doc/engine.rs`（`Busy`） | `dead_code` | 每个变体都携带、暂未用到的字段 |
| ~~`ride-std-conversation/src/engine.rs`（`Busy`）~~ | ~~`dead_code`~~ | 随 crate 删除，迁入 `ride-std-workspace` |
| ~~`ride-std-core/src/engine.rs`（`Busy`）~~ | ~~`dead_code`~~ | 随 crate 删除，此豁免已不存在 |
| `ride-std-workspace/src/workspace/conversation/drive.rs`（×2） | `too_many_arguments` | 推进一轮需要的上下文就是这些，收成 struct 只是给同样这些字段起名字 |
| `crates/ride-ratatui/src/engine/widgets/markdown/renderer.rs` | `too_many_lines` | **DEBT**：markdown 事件表 |
| `ride-kernel/tests/*.rs`（×3） | `too_many_lines` | 端到端场景，每一步就是测试本身 |

拆分把 `ride-std/src/platform/rt.rs` 一条变成了三份（machine、workspace、
peer 各一），这不是重复而是刻意的：一个 wasm 模块只把自己用到的那几行
平台胶水编进去，不跨模块共享平台层——`jscpd` 的基线里为此保留着
`platform/rt.rs ↔ platform/rt.rs` 那几对。

标 **DEBT** 的是真正该拆但不在本次范围内的，`grep -rn DEBT crates/` 可列出。

## 实测证据（门禁真的拦得住）

以下每一项都在本 worktree 实跑，命令与退出码如下。

### 拦得住（真实 `git commit`，非只跑脚本）

下面每条都用 `git -c core.hooksPath=$PWD/.githooks commit` 实跑
（原因见上节「`core.hooksPath` 是绝对路径」），并确认 **HEAD 没有被推进**：

| 场景 | 实际输出 | commit |
|---|---|---|
| 逐字复制 15 行到新文件 | `Clone found (rust) [NEW]` / `- text.rs [24:1 - 53:2] (30 lines, 218 tokens)` / `Found 12 clones (1 new).` / `ERROR: jscpd found 1 new clones not in the baseline (allowed: 0)` | **拒绝**，HEAD 仍为 `3401bbd` |
| 9 层嵌套函数 | `crates/ride-kernel/src/auth.rs:611:38: error: this block is too nested` | **拒绝**，HEAD 仍为 `3401bbd` |

### 不误拦（真实 `git commit`）

| 场景 | 结果 |
|---|---|
| 普通文件加一个不重复的小函数 | **通过**，`[lint-gate b3a9456] probe: an ordinary small change`，**墙钟 6 秒** |

### 拦得住（直接跑脚本，逐道隔离）

| 场景 | 命令 | 实际输出 | exit |
|---|---|---|---|
| 逐字复制 15 行到新文件 | `sh .githooks/pre-commit` | `Clone found (rust) [NEW]` / `- text.rs [24:1 - 53:2] (30 lines, 218 tokens)` / `Found 12 clones (1 new).` / `ERROR: jscpd found 1 new clones not in the baseline (allowed: 0)` | **1** |
| 9 层嵌套函数 | 同上 | `crates/ride-kernel/src/auth.rs:611:38: error: this block is too nested` | **1** |
| 161 行函数 | 同上 | `crates/ride-ratatui/src/text.rs:328:1: error: this function has too many lines (161/150)` | **1** |
| 新文件 1012 生产行（已 `git add`） | 同上 | `crates/ride-ratatui/src/zz_long.rs: 1012 production lines (ceiling 1000)` | **1** |
| 冻结文件 `wasm.rs` 加 40 行生产代码 | 同上 | `crates/ride-kernel/src/wasm.rs: 3214 production lines (ceiling 3195)` | **1** |
| Dart 违规（`avoid_dynamic_calls`） | 同上 | `info • Method invocation or property access on a 'dynamic' target • lib/ui/effort.dart:15:12` | **1** |
| 从 `ride-ratatui/src/text.rs` 逐字复制 35 行到新文件 | 同上 | `Clone found (rust) [NEW]` / `Found 31 clones (1 new).` / `ERROR: jscpd found 1 new clones not in the baseline (allowed: 0)` | **1** |
| 将 `crates/ride-std/module.json` 的 `version` 改为 `0.1.9-drift` | 同上 | `crates/ride-std/module.json: expected version 0.1.2-dev.1, found 0.1.9-drift` / `Run: node scripts/version.mjs set 0.1.2-dev.1` | **1** |

### 不误拦（直接跑脚本）

| 场景 | exit | 说明 |
|---|---|---|
| 干净树 | **0** | 全程墙钟 **5.2–10.6s**（缓存热 5.2s，冷一次 10.6s） |
| 冻结文件 `wasm.rs` 末尾加一个测试 | **0** | 测试不计入生产行数 |
| 普通文件加一个不重复的小函数 | **0** | |
| `git mv` 含已知 clone 的文件（并改 mod 路径） | **0** | 指纹与路径无关 |
| 在 clone 前面插空行 / 插无关函数 / 改空白 | **0** | 见指纹表 |
| 在三个 clone 结束于 EOF 的文件末尾各追加一行 | **0** | 30 clones，0 new（`jscpd 5.4.3`） |

### 已知边界

`jscpd` 的指纹**曾经**有一条误报路径：clone 恰好结束在文件末尾时，再往后追加
内容会得到新指纹。拆分后本树有 **15 个 clone 侧**落在 EOF（`end` 与文件总行数
相差 0–3 行），所以在 `jscpd 5.4.3` 上按这条路径重测了一次：追加注释到
`channel_dispatch.rs`、`platform/paths.rs`、`workspace/view.rs`、
`conversation/status.rs` 的末尾，全部仍是 **0 new**；同一次运行里逐字复制 35 行
照样被拦。也就是说结论没变、前提变了：容差保持 0，误报在当前版本上不出现。

若某个 `jscpd` 版本让它复活，表现为「加了个无关函数却被 jscpd 拦」，此时合理
的处理是**把那个 clone 改成不重复**，而不是给门禁加容差——容差会把逐字复制放走。

## 一处必须先知道的事实：`core.hooksPath` 是绝对路径

本仓库的 `core.hooksPath` 设为 **`/path/to/ride/.githooks`**（绝对路径），
不是相对路径 `.githooks`。这个设置存在**共享的** `.git/config` 里，所有 worktree
读的是同一份。后果：

**在 `.worktrees/<task>` 里改 `.githooks/pre-commit`，`git commit` 跑的还是
`/path/to/ride/.githooks/pre-commit`（主工作区那份）。** 改 worktree 里
的钩子不生效，直到改动合入 main。

所以验证本分支的门禁要用显式覆盖：

```sh
# 在 worktree 里，用这个分支自己的钩子提交
git -c core.hooksPath=$PWD/.githooks commit -m "..."
```

或者，若要让 worktree 的提交一直用分支自己的钩子，只给该 worktree 设
（`--worktree` 写进 `.git/worktrees/<name>/config.worktree`，不污染主配置）：

```sh
git config --worktree core.hooksPath "$PWD/.githooks"
```

这解释了为什么实测拦截必须**同时**记录「直接跑 `sh .githooks/pre-commit`」和
「`git -c core.hooksPath=... commit`」两种结果——前者证明脚本对，后者证明
git 真的会调它。

## 本地怎么跑

```sh
# 只跑门禁（不改任何文件）
sh .githooks/pre-commit

# 单独跑某一道
cargo clippy --tests -- -D warnings
for c in ride-std-agent ride-std-provider \
         ride-std-peer ride-std-chat \
         ride-std-ext-dispatch ride-std-ext-subagents ride-std-ext-mcp ride-std-ext-time ride-std-ext-counter ride-std-ext-novel ride-std-ext-foundry ride-js-runtime; do
  cargo clippy -p "$c" --target wasm32-wasip3 --tests -- -D warnings
done
jscpd --min-tokens 100 --format rust,typescript,tsx \
      --ignore '**/__tests__/**,**/dist/**,**/node_modules/**,**/target/**,**/gen/**,**/contract.rs,**/*.gen.rs' \
      --baseline .jscpd-baseline.json --fail-on-new-clones 0 \
      crates/ride-license-build/src crates/ride-kernel/src \
      crates/ride-std/ride-std-provider/src crates/ride-std/ride-std-agent/src \
      crates/ride-std/ride-std-peer/src crates/ride-std/ride-std-chat/src \
      crates/ride-std/ui/src \
      crates/ride-std-ext/ride-std-ext-dispatch/src crates/ride-std-ext/ride-std-ext-subagents/src \
      crates/ride-std-ext/ride-std-ext-mcp/src crates/ride-std-ext/ride-std-ext-time/src \
      crates/ride-std-ext/ride-std-ext-counter/src crates/ride-std-ext/ride-std-ext-novel/src \
      crates/ride-std-ext/ride-std-ext-foundry/src crates/ride-std-ext/ride-js-runtime/src \
      crates/ride-ratatui/src crates/ride-cli/src crates/ride-tauri/src \
      crates/ride-tauri/ui/apps/shell/src crates/ride-tauri/ui/packages/tokens/src \
      crates/ride-tauri/ui/packages/sdk/src crates/ride-tauri/ui/packages/ui/src
pnpm --dir crates/ride-tauri/ui --filter @ride/shell typecheck
pnpm --dir crates/ride-tauri/ui --filter @ride/shell test
node scripts/version.mjs check
node scripts/version.mjs status

# 格式化（门禁不查，但提交前顺手跑）
cargo fmt
```

依赖：`cargo`（clippy 随 rustup 安装）、`jscpd`（`npm install -g jscpd`，
缺失时门禁 fail closed 直接阻断）、`pnpm` + Node.js（运行 `crates/ride-tauri/ui` 的 `typecheck` 与 `test`）。

`crates/ride-kernel/build.rs` 仅注入 `RIDE_GIT_SHA` / `RIDE_BUILD_TIME`，运行时零内嵌 wasm：它只从 `<home>/modules/<name>/code/`
扫描并挂载已安装且启用的 module，所以 `cargo check -p ride-kernel --tests` 不依赖任何 wasm
产物。构建 11 个 `ride-std` / `ride-std-ext` wasm 并暂存清单（或按需 `--stage-only`）：

```sh
cargo build --release -p ride-std-agent -p ride-std-provider \
    -p ride-std-peer -p ride-std-chat \
    -p ride-std-ext-dispatch -p ride-std-ext-subagents \
    -p ride-std-ext-mcp -p ride-std-ext-time -p ride-std-ext-counter -p ride-std-ext-novel -p ride-std-ext-foundry -p ride-js-runtime \
    --target wasm32-wasip3
node scripts/package-ride-std.mjs --module all --stage-only
```

生产与本地开发均通过 OCI module 安装到目标 home 后从磁盘加载；端到端测试从上述暂存目录 seed 进各测试临时 home。

## 改规则的流程

1. 先在本树上**实测这条规则会产生多少告警**（`cargo clippy -- -W clippy::<lint>`）。
2. 告警数少 → 修干净，加进配置。告警数多且是化妆 → 不加，在本文档记一句为什么。
3. 必须能过：配置加上去之后 `sh .githooks/pre-commit` 要 exit 0。
4. 把「加了什么、为什么、实测多少、怎么处理的」补进本文档对应小节。

**禁止**的三种让门禁变绿的方式：
- 大面积 `#![allow(...)]`（必须先有 `reason`，单点，且理由要经得起 review）。
- 把阈值调到刚好放过当前代码（例如 `too-many-lines-threshold = 400`）。
- 顺手 `--update-baseline` 把新增重复收进基线。

## UI 视觉一致性反模式门禁（`docs/ui-guidelines.md`）

为防止 Agent 在编写或修改 React 页面时退回通用 Tailwind 塑料感写法（虚线空状态、裸 `<hr>`、外挂灰按钮、语义失配的 `border-border` 等），仓库由 `crates/ride-tauri/ui/apps/shell/src/__tests__/glass-shadcn.test.tsx` 扫描 `crates/ride-std/ui/src` 与 `crates/ride-tauri/ui/apps/shell/src` 下全部生产 `.tsx`（跳过 `__tests__`），并由独立 Reviewer Subagent 在 `D7` 维度审查：

| 拦截模式（Regex） | 为什么拦 | 替代方案 |
| --- | --- | --- |
| `\bborder-(?:dashed\|dotted)\b` | 虚线占位框与 *Cathedral Stained Glass* 实心铅线玻璃风格冲突 | `<GlassSectionEmpty>`（唯一豁免：文件拖拽浮层行标注 `// ui-guideline-allow: dropzone`） |
| `<hr[\s/>]` | 裸横线割裂背景画布 | `GlassSection` 卡片间距或 `divide-glass-lead-line-subtle` |
| `\b(?:border\|divide)-border(?:\b\|\/)` | 通用灰边在透明/vibrancy 玻璃层上显得生硬 | `border-glass-lead-line-subtle` / `divide-glass-lead-line-subtle` |
| `(?<![:\-])bg-foreground\/\[0\.0[1-9]\]` | 静止态手搓低透明灰块破坏嵌套容器一致性（`hover:`/`active:` 等交互态放行） | `<GlassSection variant="inset">` |
| `\bvariant=["']outline(?:d)?["']` | 描边按钮不符合主站视觉语言（仅 `@ride/ui` 内部定义兼容键，业务 `.tsx` 禁传） | `variant="cobalt"` / `variant="tonal"` / `variant="ghost"` |

`crates/ride-tauri/ui/packages/ui/` 下的基础原语定义本身豁免上述扫描（例如 `button.tsx` 仍保留 CVA 的 `outline` 兼容变体键），但业务与模块 UI 一律严格受检。
