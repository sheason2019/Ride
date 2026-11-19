# Lint gate：提交前代码质量的强制门禁

这份文档回答三件事：**门禁拦什么、为什么拦这些、它从哪里来**。
改规则的人（含 agent）先读这里，再改 `Cargo.toml` / `clippy.toml` /
`.githooks/pre-commit` / `crates/ride-flutter/analysis_options.yaml`。

## 一句话

用户的要求是：重复代码、大文件、圈复杂度这类**不利于复用和可维护性**的
问题，**从一开始就不该被允许 commit**，不靠人肉 review。所以规则必须是
机器判定，且必须在 commit 之前。**门禁不能只是配置好看**——每一条都在
本仓库上实测过拦得住，见「实测证据」。

## 五道门，跑在 `.githooks/pre-commit`

| # | 拦什么 | 用什么 | 失败时 |
|---|---|---|---|
| 1 | Rust 存量与新增的一切 clippy 违规 | `cargo clippy --tests -- -D warnings` | 打印违规行，拒 commit |
| 2 | 同上，但目标是 wasm 的 `ride-std` | `cargo clippy -p ride-std --target wasm32-wasip2 --tests -- -D warnings` | 同上 |
| 3 | 新增的**逐字重复代码**（Rust + Dart） | `jscpd --baseline .jscpd-baseline.json --fail-on-new-clones 0` | 打印新 clone 的位置，拒 commit |
| 4 | 超过 1000 生产行的文件 | pre-commit 内的行数检查 + 冻结清单 | 列出超限文件与上限，拒 commit |
| 5 | Dart 的 lint | `flutter analyze --fatal-infos --fatal-warnings` | 打印诊断，拒 commit |

只读文档、脚本的提交可以 `git commit --no-verify`。代码改动不许跳过。

跳过门禁相当于没有门禁：所以每一道都在本仓库实测过**零误拦**，正常提交
（改字符串、加测试、移动文件）都能过，见下文实测记录。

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
已用 `jscpd --reporters json` 核对本树**当前 11 个 clone 没有一个是这样**
（每个 clone 的 `end` 与文件总行数至少差 8 行）。所以本树容差取 **0**。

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

刷新命令：

```sh
jscpd --min-tokens 100 --format rust,dart \
  --ignore '**/frb_generated.rs,**/l10n/generated/**,**/lib/src/rust/**,**/build/**,**/.dart_tool/**,**/ephemeral/**,**/rust_builder/**' \
  --baseline .jscpd-baseline.json --update-baseline \
  crates/ride-kernel/src crates/ride-std/src crates/ride-ratatui/src \
  crates/ride-cli/src crates/ride-flutter/lib crates/ride-flutter/rust/src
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

超标文件（当前 7 个）进 `.githooks/pre-commit` 的 `frozen` 清单，冻结在
**当前**生产行数 + `slack=25`：可以缩、可以做小改动，但**一个功能不许落进来**。
清单一目了然，也是**待拆分债务台账**：拆开一个就把它的数字降下来，
拆到 1000 以下就删掉这一行。

| 文件 | 生产行数 | 说明 |
|---|---|---|
| `crates/ride-kernel/src/wasm.rs` | 2983 | wasmtime 宿主 + 组件绑定接线（actor 已拆 `wasm/host/actor.rs`，生命周期在 `lifecycle.rs`） |
| `crates/ride-std/src/workspace/conversation/conversation.rs` | 1948 | 单个 Loro 文档的全部读写 |
| `crates/ride-kernel/src/host.rs` | 1297 | daemon 启动、路径（连接管理已拆 `hub.rs`） |
| `crates/ride-kernel/src/client.rs` | 1511 | 客户端代理（`KernelClient`/`DaemonClient`） |
| `crates/ride-ratatui/src/app.rs` | 1378 | TUI 事件循环与状态机 |
| `crates/ride-flutter/rust/src/api.rs` | 1101 | FFI 桥接的全部导出（接口面，拆分会打散 funcId） |
| `crates/ride-flutter/lib/settings/settings_page.dart` | 1090 | 设置页 |

其余全部 ≤ 1000。新文件一落地超 1000 直接拦。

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
  - `too_many_arguments` → 引入 `TestProbe` 结构体，把 9 个参数收成 1 个。
  - `excessive_nesting` → 提取 `HostState::onion_target`，一段 30 行的
    嵌套闭包变成一次调用，两个分支共用（**这是本次唯一的净减抽象，且它去掉
    的是重复**，不是新增包装）。
  - `undocumented_unsafe_blocks` ×4 → 写 SAFETY 注释。
  - 其余：`len_without_is_empty`、`field_reassign_with_default`、
    `needless_range_loop`、`manual_checked_ops`、`let_underscore_future`、
    `single_match`、`empty_line_after_doc_comments`、`format_in_format_args`、
    `items_after_test_module`。

剩余 **7 处 `#[allow]`**，全部带 `reason`（由 `allow_attributes_without_reason`
强制），全部是**判定为不该用代码改掉的**：

| 位置 | lint | reason 大意 |
|---|---|---|
| `ride-std/src/platform/rt.rs` | `result_unit_err` | 超时的唯一失败形态就是超时，`()` 已说清 |
| `ride-std/src/workspace/conversation/mod.rs` | `module_inception` | 模块与父模块都叫 conversation |
| `ride-ratatui/src/bus.rs`（×2） | `large_enum_variant` | 事件每次只移动一次、随即丢弃，装箱无收益 |
| `ride-ratatui/src/app.rs` | `large_enum_variant` | 同上，Wake 是栈上 token |
| `ride-ratatui/src/app.rs` | `too_many_lines` | **DEBT**：一个循环串七个唤醒源 |
| `ride-ratatui/src/chat/history_list.rs` | `too_many_lines` | **DEBT**：尾部/锚点/滚动三步共享槽位状态 |
| `ride-ratatui/src/composer/mod.rs` | `too_many_lines` | **DEBT**：键位表，绑定有多少条就有多长 |
| `ride-ratatui/src/markdown/renderer.rs` | `too_many_lines` | **DEBT**：markdown 事件表 |
| `ride-kernel/tests/*.rs`（×3） | `too_many_lines` | 端到端场景，每一步就是测试本身 |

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

### 不误拦（直接跑脚本）

| 场景 | exit | 说明 |
|---|---|---|
| 干净树 | **0** | 全程墙钟 **5.2–10.6s**（缓存热 5.2s，冷一次 10.6s） |
| 冻结文件 `wasm.rs` 末尾加一个测试 | **0** | 测试不计入生产行数 |
| 普通文件加一个不重复的小函数 | **0** | |
| `git mv` 含已知 clone 的文件（并改 mod 路径） | **0** | 指纹与路径无关 |
| 在 clone 前面插空行 / 插无关函数 / 改空白 | **0** | 见指纹表 |

### 已知边界

`jscpd` 的指纹有一条误报路径：**当 clone 恰好结束在文件末尾**，再往后追加
内容会得到新指纹。本树 11 个 clone 都不在这个位置（用 `--reporters json`
逐个核对过），所以容差取 0 不会误拦。若将来新增的 clone 恰好落在文件末尾，
表现为「加了个无关函数却被 jscpd 拦」，此时合理的处理是**把那个 clone 改成
不重复**，而不是给门禁加容差——容差会把逐字复制放走。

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
cargo clippy -p ride-std --target wasm32-wasip2 --tests -- -D warnings
jscpd --min-tokens 100 --format rust,dart --baseline .jscpd-baseline.json \
      --fail-on-new-clones 0 crates/*/src crates/ride-flutter/lib
(cd crates/ride-flutter && flutter analyze --fatal-infos --fatal-warnings)

# 格式化（门禁不查，但提交前顺手跑）
cargo fmt
```

依赖：`cargo`（clippy 随 rustup 安装）、`jscpd`（`npm install -g jscpd`，
缺失时该道跳过并提示，其余照常）、`flutter`（默认 `$HOME/flutter/bin/flutter`，
可用 `FLUTTER_BIN` 覆盖）。

构建 `ride-kernel` 需要 `ride_std.wasm`，与门禁无关但会让 clippy 报编译错误：

```sh
cargo build --release -p ride-std --target wasm32-wasip2
# 或 RIDE_STD_WASM=/path/to/ride_std.wasm
```

## 改规则的流程

1. 先在本树上**实测这条规则会产生多少告警**（`cargo clippy -- -W clippy::<lint>`）。
2. 告警数少 → 修干净，加进配置。告警数多且是化妆 → 不加，在本文档记一句为什么。
3. 必须能过：配置加上去之后 `sh .githooks/pre-commit` 要 exit 0。
4. 把「加了什么、为什么、实测多少、怎么处理的」补进本文档对应小节。

**禁止**的三种让门禁变绿的方式：
- 大面积 `#![allow(...)]`（必须先有 `reason`，单点，且理由要经得起 review）。
- 把阈值调到刚好放过当前代码（例如 `too-many-lines-threshold = 400`）。
- 顺手 `--update-baseline` 把新增重复收进基线。
