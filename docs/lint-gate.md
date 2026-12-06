# Lint gate：提交前代码质量的强制门禁

这份文档回答三件事：**门禁拦什么、为什么拦这些、它从哪里来**。
改规则的人（含 agent）先读这里，再改 `Cargo.toml` / `clippy.toml` /
`.githooks/pre-commit` / `crates/ride-flutter/analysis_options.yaml`。

## 一句话

用户的要求是：重复代码、大文件、圈复杂度这类**不利于复用和可维护性**的
问题，**从一开始就不该被允许 commit**，不靠人肉 review。所以规则必须是
机器判定，且必须在 commit 之前。**门禁不能只是配置好看**——每一条都在
本仓库上实测过拦得住，见「实测证据」。

## 六道门，跑在 `.githooks/pre-commit`

| # | 拦什么 | 用什么 | 失败时 |
|---|---|---|---|
| 1 | Rust 存量与新增的一切 clippy 违规 | `cargo clippy --tests -- -D warnings` | 打印违规行，拒 commit |
| 2 | 同上，但目标是 wasm 的十一个模块 | 每个 `cargo clippy -p <crate> --target wasm32-wasip2 --tests -- -D warnings` | 同上 |
| 3 | 新增的**逐字重复代码**（Rust + Dart） | `jscpd --baseline .jscpd-baseline.json --fail-on-new-clones 0` | 打印新 clone 的位置，拒 commit |
| 4 | 超过 1000 生产行的文件 | pre-commit 内的行数检查 + 冻结清单 | 列出超限文件与上限，拒 commit |
| 5 | 漂移的 `wit/deps/*.wit` 拷贝 | pre-commit 内对每个拷贝 `cmp` 它的唯一源 | 列出漂移的拷贝与源，拒 commit |
| 6 | Dart 的 lint | `flutter analyze --fatal-infos --fatal-warnings` | 打印诊断，拒 commit |

第 2 道覆盖的是**十一个** wasm crate，不是一个：`ride-std-agent`、
`ride-std-instructions`、`ride-std-provider`、`ride-std-workspace`、`ride-std-client`、
`ride-std-dispatch`、`ride-std-persist`、`ride-std-subagents`、`ride-std-persona`、`ride-std-sources`、`ride-std-time`。
全部十一个 crate 均由 `crates/ride-std/bundle.json` 声明为十三个模块（派发与持久化的 server 与 client 各自是两个独立模块，共用一个 wasm）。
它们都被 `default-members` 排除（只对 wasm32-wasip2 编译），所以 workspace 级的
`cargo clippy` 看不到它们。

只读文档、脚本的提交可以 `git commit --no-verify`。代码改动不许跳过。

跳过门禁相当于没有门禁：所以每一道都在本仓库实测过**零误拦**，正常提交
（改字符串、加测试、移动文件）都能过，见下文实测记录。

## WIT：一个接口一个源，bindgen 用相对路径（不再有第 3 道拷贝门）

过去每个 wasm crate 都自带一份 `wit/deps/kernel.wit`（还有 provider 的
六份 WASI、`std-types.wit` 的两份），靠门禁逐字节比对才不至于漂移。
现在这些副本**全部删除**：7 个 `ride-std-*` crate 收拢到 `crates/ride-std/`，
契约按层归属，每个模块自带它需要的那几份，**拷贝允许，漂移不允许**——

- 每个 wasm crate 的 `wit/` 长成它作为 bundle 发行时的样子：自己的契约
  `<name>.wit`（只写类型和接口，不提 kernel、不提 wasi）、自己的 world
  `guest.wit`、以及 `deps/` 下**恰好是它需要的**那几份拷贝。
  `path: "wit"` 一个条目，依赖清单就是这个目录本身。
- 契约的源在 owner 自己的 `wit/`：`kernel.wit` 在 `ride-kernel`，
  `provider.wit` / `agent.wit` / `persist.wit` / `workspace.wit` / `client.wit` 各在
  `ride-std-<name>`。WASI 0.3 两份的源在 `ride-std-provider/wit/deps/`——
  它按需保留 `clocks.wit` 与 `http.wit`（已裁去未用的 `service`/`middleware` world
  及 `cli`/`filesystem`/`random`/`sockets`），其余需要时钟的模块只保留 `clocks.wit`。
- 契约与 world 分文件，是为了消费方 vendor 契约时不被 owner 的 world 拖进
  自己不用的 wasi：instructions 与扩展模块需要 `workspace.wit` 的 `ext`
  接口，不需要 workspace 自己 world 里的 `wasi:clocks`。
- host shell（ratatui / flutter）不是 bundle，不拷贝：`path` 指向 client 自己
  的 `wit/` 目录，加载的是 client 声明的依赖，一个不多一个不少。
- 所有 `crates/ride-std/ride-std-*` 都是独立 wasm `cdylib` 模块，不再保留任何
  跨模块共享的原生 rlib（原 `ride-std-core`、`ride-std-conversation` 均已删除）。

为什么允许拷贝：第三方 bundle 要发行就只能 vendor 自己的依赖，in-tree 的
模块和它同形，内核加载 bundle 的那条路径才被引擎自己每天证明一遍。为什么
必须有第 5 道门：frame 是 JSON 过总线，一个用旧契约编出来的模块在链接期
不会报错，运行时才炸；逐字节比对是唯一能在 commit 时抓住漂移的办法。

`crates/ride-kernel/tests/fixtures/*/wit/` 下各夹具自己的最小接口是手写的，
不是任何文件的拷贝，不在比对范围内。

于是不再有"副本不一致"这一类错误可以犯——编译本身就是校验：一份源改了，
所有引用它的 bindgen 点下一次编译就一起变。门禁里原先比对
`kernel.wit` / `std-types.wit` 副本的那两段因此删除。

## 重复代码扫描覆盖哪些目录（第 3 道）

`crates/ride-kernel/src`、`crates/ride-client/src`、十一个 wasm crate 的 `src`（含 `ride-std-dispatch`、`ride-std-subagents`、`ride-std-persona`、`ride-std-sources`、`ride-std-time`），加上 `crates/ride-ratatui/src`、
`crates/ride-cli/src`、`crates/ride-flutter/{lib,rust/src}`。
`ride-std-core` 与 `ride-std-conversation` 均已删除，不再扫描。

历史上把共享 rlib 补进扫描范围时抓到过一处真实重复，说明「只扫 wasm crate 的 src」在存在共享 rlib 时是漏的：

**`impl BusError` 有四份。** `ride-std-core/src/types.rs` 里那份纯数据孪生，与
`ride-std-client/src/lib.rs`、`ride-std-workspace/src/lib.rs`（各自是 WIT 生成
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

`crates/ride-flutter/rust/src/frb_generated.rs` 由 `flutter_rust_bridge`
生成，手改会被下次生成覆盖。它自己的 `#![allow(..)]` 列表是生成器的，
所以「每个 allow 都要理由」「每个 unsafe 都要 SAFETY」这两条对它不适用。
豁免写在**手写的** `lib.rs` 上（不在生成文件里，因为会丢）：

```rust
#[allow(clippy::undocumented_unsafe_blocks, clippy::allow_attributes_without_reason,
        reason = "flutter_rust_bridge generates this file; regenerating overwrites edits")]
mod frb_generated;
```

`std_bindings.rs` / `wit_bindgen::generate!` 的产物由宏展开在 `OUT_DIR`，
源码里没有可 lint 的展开体，不需要额外豁免。

## 重复代码：为什么是 jscpd + baseline，不是自己写

调研过的方案与结论：
- `cargo-duplicates`：查**依赖**重复，不是代码重复。排除。
- `rust-code-analysis`（Mozilla）：给复杂度指标，无跨文件重复检测。排除。
- `pmd-cpd`：不支持 Rust/Dart。排除。
- **`jscpd`**：token-based、原生支持 rust + dart、单遍全树 **0.15 秒**。选它。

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
| 在 `ride-std-client/src/channel_dispatch.rs` 末尾追加注释 | 30 clones，**0 new** ✅ |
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

**引擎客户端已收拢到共享 crate。** 原先 `crates/ride-ratatui/src/engine/` 和 `crates/ride-flutter/rust/src/engine/` 的重复客户端宿主绑定已提取到 `crates/ride-client`，两壳直接 `pub use ride_client as engine;`。

**独立 wasm 模块之间的协议边界有两份（`workspace` ↔ `persist` ↔ `client` / `agent`）。** 共用的 `ride-std-conversation` rlib 取消之后，每个 `ride-std-*` crate 都是零内部 Rust 依赖的独立 wasm 模块：`ride-std-persist` 持有 Loro 文档与 schema，`ride-std-workspace`（`src/doc/`）持有服务端会话读写与状态机，`ride-std-client`（`src/protocol/`）只保留客户端请求/回复镜像与 wire 类型，`ride-std-agent`（`src/types_ext.rs`）只保留 turn 所需的最小 WIT 辅助。它们通过同一份 Loro 文档 schema、同一套 RPC/HTTP wire DTO 与同一份 `ride:std-provider/types` WIT 记录协作，天然存在协议/wire 边界拼写重复（`PromptRecord` / `Record` 字段、`Status` / `InboxEntry`、`config` / `time_at` 文档读取、`RideConfig` / `Provider` / `Model`、`Effort` / `ApiType` 名称映射、RPC/Frame wire 编解码）。这是取消共享 rlib 后的有意重复，已接受进基线；`ride-std-client/src/client/` 内部自己的重复**不**接受，必须复用一个函数。

`ride-std-persist` 抽出时，`.jscpd-baseline.json` 一并刷新：`ride-std-client` 的 `PromptRecord`、`InboxEntry`、`Prompt` / `Notice` / `Compaction` 与 `Status` 的 serde 形状，现在与 `ride-std-persist/src/types.rs` 的 `Record` / `InboxEntry` / `Prompt` / `Status` 逐字相同——镜像一份 JSON 契约是跨 wasm 模块边界的必然代价，不是可以在 crate 内复用的东西。同一次刷新删掉了 `ride-std-client/src/client/doc.rs`、`replica.rs` 删除后留下的 5 个过期指纹，新增 11 个（`protocol/persist.rs` ↔ `types.rs`、`client/media.rs` ↔ `doc/media.rs` 等镜像对），指纹数 32 → 38。**同一次核对已确认 `crates/ride-std/ride-std-client/src` 单独跑 jscpd 是 0 clone**：client 内部的重复没有一条进基线。

刷新命令（目录清单必须与 `.githooks/pre-commit` 里的一致，否则基线与门禁各说各话）：

```sh
jscpd --min-tokens 100 --format rust,dart \
  --ignore '**/frb_generated.rs,**/l10n/generated/**,**/lib/src/rust/**,**/build/**,**/.dart_tool/**,**/ephemeral/**,**/rust_builder/**' \
  --baseline .jscpd-baseline.json --update-baseline \
  crates/ride-kernel/src crates/ride-client/src \
  crates/ride-std/ride-std-provider/src crates/ride-std/ride-std-agent/src \
  crates/ride-std/ride-std-instructions/src crates/ride-std/ride-std-dispatch/src \
  crates/ride-std/ride-std-workspace/src \
  crates/ride-std/ride-std-client/src crates/ride-std/ride-std-persist/src \
  crates/ride-std/ride-std-subagents/src crates/ride-std/ride-std-persona/src \
  crates/ride-std/ride-std-sources/src crates/ride-std/ride-std-time/src \
  crates/ride-ratatui/src crates/ride-cli/src crates/ride-flutter/lib \
  crates/ride-flutter/rust/src
```

参数 `--min-tokens 100` 的由来：低于 100 token 的「重复」大量是
`#[derive(...)]`、`match` 的样板臂、测试夹具的相同前奏，噪音远大于价值。
100 token ≈ 10-15 行实义代码。

## 大文件：阈值与存量处理

**阈值 = 1000 生产行/文件**（Rust 与 Dart 同）。

关键：**只算生产行**。一个 Rust 文件的生产行截至第一个 `#[cfg(test)]`
（那行之前的一行不算）；Dart 的测试本来就在 `test/` 目录，天然分开。
**测试写得多是资产，不是毒害**——按总行数设限会把「测试写得好」误判成
「文件太大」，与这个门禁的目的相反。`wasm.rs` 4232 总行里有 1039 行是测试，
按总行数会误伤。

超标文件（当前 3 个）进 `.githooks/pre-commit` 的 `frozen` 清单，冻结在
**当前**生产行数 + `slack=25`：可以缩、可以做小改动，但**一个功能不许落进来**。
清单一目了然，也是**待拆分债务台账**：拆开一个就把它的数字降下来，
拆到 1000 以下就删掉这一行。

`ride-kernel` 的三个大文件已经全部拆完并出表：`wasm.rs`（2118）→ `src/wasm/`
十三个文件，`host.rs`（1182）+ `engine.rs` → `src/host/` 九个文件，`client.rs`
（1435）→ `src/client/` 十个文件，最大的一个 530 行。随拆分一起消失的还有七处
畸形 `#[path]` 拼装——模块现在都靠目录结构自然挂载，`ride-kernel/src` 里
`grep '#\[path'` 是零命中。清单里这三行因此删除，不是放松门禁：门禁原样在，
只是没有文件再压线。**新文件一落地超 1000 直接拦**这条对它们同样生效。

| 文件 | 生产行数 | 说明 |
|---|---|---|
| `crates/ride-ratatui/src/app.rs` | 1341 | TUI 事件循环与状态机 |
| `crates/ride-flutter/rust/src/api.rs` | 1145 | FFI 桥接的全部导出（接口面，拆分会打散 funcId）；e18b4dbf 重新生成绑定后账本据实更新，不是放松 |
| `crates/ride-flutter/lib/settings/settings_page.dart` | 1025 | 设置页 |

其余全部 ≤ 1000。新文件一落地超 1000 直接拦。
`crates/ride-std/ride-std-workspace/src/doc/conversation/` 与 `crates/ride-std/ride-std-client/src/client/doc.rs` 均 <1000，不在名单里。

`slack=25` 的理由：真实的小改动（补一段 SAFETY 注释、修一行逻辑）会让行数
动几下，零容忍会把正当提交也拦下；25 行足够小改，不足以塞进一个功能或一层抽象。

## Dart：启用了哪些规则

`crates/ride-flutter/analysis_options.yaml`，基础是 `flutter_lints`。在它之上
按**实测**挑的规则（每条都先在树上跑，把引发的 issue 修干净才留下）：

- 结构：`always_declare_return_types`、`directives_ordering`、
  `prefer_const_*`、`prefer_final_*`、`prefer_single_quotes`、
  `sort_constructors_first`、`use_super_parameters`、`type_annotate_public_apis`、
  `require_trailing_commas`
- 资源生命周期：`cancel_subscriptions`、`close_sinks`、`unawaited_futures`
- 静态可见的正确性陷阱：`avoid_empty_else`、`avoid_shadowing_type_parameters`、
  `test_types_in_equals`、`throw_in_finally`、`collection_methods_unrelated_type`、
  `literal_only_boolean_expressions`、`no_adjacent_strings_in_list`、
  `unnecessary_statements`、`only_throw_errors`
- 难读/难复用的形状：`avoid_dynamic_calls`、`avoid_positional_boolean_parameters`、
  `avoid_redundant_argument_values`、`unnecessary_lambdas`、
  `unnecessary_parenthesis`、`prefer_int_literals`、`avoid_print`

`avoid_positional_boolean_parameters` 特别值得一提：`setChatAtEnd(true)` 这种
调用点读不出含义，规则强制改成 `setChatAtEnd(atEnd: true)`。

Dart 没有与 Rust `too_many_lines` 对等的成熟 lint（`cyclomatic_complexity`
在当前 SDK 已不识别，实测报 `undefined_lint`），所以 Dart 侧的「大」由第 4 道
门禁的文件行数兜底，函数级不做要求。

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
| `ride-ratatui/src/bus.rs`（×2） | `large_enum_variant` | 事件每次只移动一次、随即丢弃，装箱无收益 |
| `ride-ratatui/src/app.rs`（`Wake`） | `large_enum_variant` | 同上，Wake 是栈上 token |
| `ride-ratatui/src/app.rs`（`run_terminal`） | `too_many_lines` | **DEBT**：一个循环串八个唤醒源 |
| `ride-ratatui/src/chat/history_list.rs` | `too_many_lines` | **DEBT**：尾部/锚点/滚动三步共享槽位状态 |
| `ride-ratatui/src/composer/mod.rs` | `too_many_lines` | **DEBT**：键位表，绑定有多少条就有多长 |
| `ride-ratatui/src/markdown/renderer.rs` | `too_many_lines` | **DEBT**：markdown 事件表 |
| `ride-kernel/tests/*.rs`（×3） | `too_many_lines` | 端到端场景，每一步就是测试本身 |

拆分把 `ride-std/src/platform/rt.rs` 一条变成了三份（machine、workspace、
client 各一），这不是重复而是刻意的：一个 wasm 模块只把自己用到的那几行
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
for c in ride-std-agent ride-std-instructions ride-std-provider ride-std-workspace \
         ride-std-dispatch ride-std-client ride-std-persist ride-std-subagents \
         ride-std-persona ride-std-sources ride-std-time; do
  cargo clippy -p "$c" --target wasm32-wasip2 --tests -- -D warnings
done
jscpd --min-tokens 100 --format rust,dart --baseline .jscpd-baseline.json \
      --fail-on-new-clones 0 crates/ride-kernel/src crates/ride-std/ride-std-*/src crates/ride-ratatui/src crates/ride-cli/src crates/ride-flutter/lib crates/ride-flutter/rust/src
(cd crates/ride-flutter && flutter analyze --fatal-infos --fatal-warnings)

# 格式化（门禁不查，但提交前顺手跑）
cargo fmt
```

依赖：`cargo`（clippy 随 rustup 安装）、`jscpd`（`npm install -g jscpd`，
缺失时该道跳过并提示，其余照常）、`flutter`（默认 `$HOME/flutter/bin/flutter`，
可用 `FLUTTER_BIN` 覆盖）。

`ride-kernel` 没有 `build.rs`（仓库里哪个 crate 都没有），运行时零内嵌 wasm：它从 `<home>/bundles/<name>/code/`
扫描并挂载已启用的 bundle，所以 `cargo check -p ride-kernel --tests` 不依赖任何 wasm
产物。构建 11 个 `ride-std` wasm 供集成测试或磁盘安装：

```sh
cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \
    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \
    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time --target wasm32-wasip2
cp crates/ride-std/bundle.json target/wasm32-wasip2/release/
export RIDE_BUNDLE_DIR=$PWD/target/wasm32-wasip2/release
```

`RIDE_BUNDLE_DIR` 是一个**目录**，装着 `bundle.json` 和它声明的每一个 wasm；需要引擎的测试从它加载，
没有它就只加载 home 里安装的 bundle。生产由各 shell 把 bundle 安装到目标 home 后从磁盘加载。

## 改规则的流程

1. 先在本树上**实测这条规则会产生多少告警**（`cargo clippy -- -W clippy::<lint>`）。
2. 告警数少 → 修干净，加进配置。告警数多且是化妆 → 不加，在本文档记一句为什么。
3. 必须能过：配置加上去之后 `sh .githooks/pre-commit` 要 exit 0。
4. 把「加了什么、为什么、实测多少、怎么处理的」补进本文档对应小节。

**禁止**的三种让门禁变绿的方式：
- 大面积 `#![allow(...)]`（必须先有 `reason`，单点，且理由要经得起 review）。
- 把阈值调到刚好放过当前代码（例如 `too-many-lines-threshold = 400`）。
- 顺手 `--update-baseline` 把新增重复收进基线。
