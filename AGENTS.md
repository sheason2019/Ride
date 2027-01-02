# Ride 维护准则与 Agent 标准工作流 (AGENTS.md)

本仓库由多个 Agent 协同维护。无论你执行的是几行的小修补还是跨模块重构，**必须严格按本文档的 SOP 和防劣化规则执行，不得跳步**。

---

## 一、五步标准工作流 (Mandatory 5-Step SOP)

拿到任何任务后，**必须严格按以下 1 → 5 顺序执行**：

### Step 1：无条件创建 Worktree（无论改动大小！）
- **铁律**：**任何改动（哪怕只改 1 行代码、修 1 个 typo、或改 1 个文档）都严禁直接在主工作区（repo root）修改！** 主工作区的 index、working tree 和 stash 不属于你，严禁在主工作区执行 `git add`、`git stash`、`git reset` 或直接编辑文件。
- **固定目录**：所有 worktree 必须建在仓库内的 `.worktrees/<task>` 目录下（已被 `.gitignore` 忽略），**严禁**建在仓库外的同级目录。
- **严禁本地合入或直推 `main`（一律走 GitHub PR）**：无论改动大小，你都只能在自己的 `.worktrees/<task>` 特性分支上 commit。**严禁在本地执行 `git merge`、`git update-ref refs/heads/main` 改写本地 `main`，也严禁 `git push origin main` 绕过 PR！** 所有改动必须在通过本地门禁与独立只读 Reviewer Subagent `VERDICT: APPROVE` 后，推送远端分支并创建 GitHub PR（`gh pr create --base main --head <task>`），由用户在 GitHub PR 页面（或在明确指令下经 `gh pr merge --squash`）完成合入。
- **标准启动命令**：
  ```bash
  # 1. 从最新远端 main 创建并进入独立 worktree（将 <task> 替换为简短的任务英文名）
  git fetch origin main
  git worktree add -b <task> .worktrees/<task> origin/main
  cd .worktrees/<task>
  ```
  > 注意：后续所有的文件读写（`Read` / `StrReplace` / `Write`）和 `cargo` 命令，路径都必须指向 `.worktrees/<task>/...`！

### Step 2：动手前做“全链路追踪”（Trace End-to-End Before Editing）
**严禁看到第一个搜索结果就直接加 `if` 或加标志位打补丁！** 动笔前必须用 `Grep` 查清完整闭环：
1. **追源头（Who writes?）**：这个状态/事件是谁写入的？是在什么条件下触发的？
2. **追通道（How does it travel?）**：它走的是 `Conversation` 文档、`agent-events` WebSocket 还是内存 Channel？
3. **追消费（Who reads/subscribes?）**：谁订阅了这个变化？
   - **警惕自激/重放风暴**：不要把状态回写动作再触发成新的 `AgentEvent` 广播，否则订阅端会无限循环。
4. **追上下游展示（How is it viewed?）**：`crates/ride-std/ride-std-peer/src/view/row.rs` 的 `row` 是如何把记录转换成 `PromptView` / `ChatPart` 的？TUI（`ride-ratatui` + `ride-std-chat`）和 GUI（`ride-tauri`）是否都只经各自引擎通道读这些类型？

### Step 3：减法优先编码（Subtraction Over Addition）
写代码前先问自己：**“能不能通过删除冗余代码、合并状态、复用现有函数解决这个问题？”**
- 能复用现有字段算出来的，**绝不新增 struct 字段或 `bool` 标记**。
- 能直接调用的，**绝不写一层一模一样的转发包装函数**。
- 替换旧逻辑时，**必须在同一个 commit 里把旧函数、旧枚举变体、旧参数彻底删干净**。
- **架构简化 / 纯化任务先交《概念增删账本》，强制“先炸编译再收敛（Break-First）”**：动手前先列出“要删除 vs 要新增”的文件、类型、`trait`、转换函数与终态调用跳数（纯简化任务原则上要求净减代码且删概念 > 增概念）；**严禁为维持中间态可编译而先插一层兼容垫片**，直接改源头契约（WIT / 核心数据结构 / 协议 enum）让编译器把所有调用点炸红，再一次性改直连。
- **反垫片四条硬红线（杜绝复杂度转嫁）**：
  1. **禁单实现内部 `trait` / `Facade`**：生产代码只有 1 个实现（另一个仅作测试 mock）的内部抽象，直接删除并依赖具体类型（隔离 OS / I/O / 物理边界的极薄 seam 除外）；
  2. **禁同边界 Mirror DTO**：同一 crate 或同一运行边界内字段基本 1:1 对应的镜像结构体 + `From`/`TryFrom` 转换层，直接共用同一类型；
  3. **禁直通转发壳**：仅做参数透传、字段重命名或简单 `.map_err()` 包装的 `Adapter` / `Bridge` / `Wrapper` / `Shim`，直接内联或直调目标；
  4. **禁无需求双轨兜底**：未经用户明确要求迁移兼容，严禁写 `#[serde(default)]` 旧字段兜底、`if legacy` 分支或旧 RPC op 转发新 op。
- **物理边界薄胶水，边界内强制扁平**：跨 Host ↔ WIT ↔ Guest、Central ↔ Zenoh ↔ Peer、Rust ↔ Tauri IPC ↔ TS 允许极薄编解码胶水；**单个边界内部禁止模仿跨进程架构再分层**；若某处物理边界胶水本身已严重膨胀，优先收敛跨边界协议动词或撤销多余边界，而非把厚胶水拆成多层小 adapter。
- **单测是用于约束真实工作的代码的行为，在重构时，它不应该成为冗余代码的存在理由**：当某个函数、兼容分支、状态字段或中间类型在真实生产路径中已被简化或替代、只剩旧单测还在调用时，必须连同这些过时单测一起删掉或迁移到新契约，严禁为了“不改旧单测”而保留死代码或堆叠已被新架构覆盖的历史重复测试。

### Step 4：迭代期轻量验证（Fast Local Verification）
- **迭代期快反馈（禁止每轮空转全量测试与审查）**：在 `.worktrees/<task>` 内与用户多轮交互迭代、真机联调或快速修补时，**只运行与当前改动直接相关的最小验证**（例如改 Rust 跑对应 crate 的 `cargo check` / `cargo build`，改 UI 跑对应包构建或真机安装验证），**不要每改一轮就自动跑全仓单测、全量 `.githooks/pre-commit` 或拉起 Reviewer Subagent**。全量测试、`.githooks/pre-commit` 与独立对抗评审统一延后到 Step 5「准备提审 / 发 PR 前由用户手动确认触发」时一次性执行。
- **WASM 不做端到端（E2E）测试**：鉴于当前 WASIp3 运行时与工具链支持尚不完善，**严禁为 `ride-std` 等真实 WASM module 编写、保留或默认补写全链路端到端（E2E）测试**（例如在测试里启动 central/peer 并向临时测试 `home` seed 全量 `ride-std` WASM 与 UI 资源）。WASM 相关改动统一通过**基于业务逻辑的单元测试**（Rust 单元测试、前端 Vitest）以及使用极小夹具 WASM 的轻量宿主契约测试（如 `ride-kernel/tests/`、`hot_swap_sync`、`runtime_module_hotload`、`e2e_headless`）进行验证。
- **零警告要求**：提审前 `cargo check --tests` / `cargo clippy --tests` 必须 **0 error、0 warning**。出现 unused 警告时，**直接删掉未使用的代码/参数/字段**，严禁加 `#[allow(dead_code)]` 或给参数加 `_` 前缀糊弄编译器！

### Step 5：发 PR 前的全量门禁、独立对抗评审与 GitHub PR 交付（Pre-PR Gate, Adversarial Review & PR Delivery）
- **触发时机（关键铁律）**：**全量单测、`.githooks/pre-commit` 与独立 Reviewer Subagent 对抗评审仅在「代码准备提审 / 发 PR 之前，由用户手动确认触发」后执行**（例如用户明确说“提审”、“发 PR”、“准备合入”，或在指令/`/goal` 中明确要求直接审完发 PR）。迭代过程中如需在 worktree 内暂存节点，可直接保持改动或用 `--no-verify` 做临时 WIP commit（发 PR 前统一整理/过门禁），**严禁在迭代中途未经用户要求反复自动进入测试 + Review Loop**。
- **Commit Message 规范**：发 PR 前整理好的 commit 使用**全小写、英文祈使句**，一句话说明用户可见的变化或代码简化的事实（例如：`fold waiting state into conversation doc`、`lazily decode and render chat rows by viewport index`）。
- **Pre-commit 钩子**：仓库启用了 `.githooks/pre-commit`，它跑的不是「能不能编译」，而是「这份代码配不配进入 `main`」（缺 `node`/`pnpm`/`jscpd`/`node_modules` 直接 fail closed）：
  0. `cargo fmt --check`（Rust 格式化校验）
  1. `cargo clippy --tests -- -D warnings`（native crates，含 `ride-tauri`）
  2. 4 个纯安全 `ride-std` + 6 个 `ride-std-ext` + `ride-js-runtime` wasm crate 单条统一 `cargo clippy -p ... --target wasm32-wasip3 --tests -- -D warnings`（合并依赖 features 并行检查）
     （纯安全核心 `ride-std`：`ride-std-agent` / `ride-std-provider` / `ride-std-peer` / `ride-std-chat`；可选扩展 `ride-std-ext`：`ride-std-ext-dispatch` / `ride-std-ext-subagents` / `ride-std-ext-mcp` / `ride-std-ext-time` / `ride-std-ext-novel` / `ride-std-ext-foundry`；TUI guest 仅通过 `wit/deps/ratatui.wit` 与纯原生 Host `ride-ratatui` 解耦，不依赖 `ride-ratatui` Cargo 包）
  3. `jscpd --baseline .jscpd-baseline.json --fail-on-new-clones 0`（新增逐字重复；覆盖 Rust（忽略各模块自包含的 `**/contract.rs` / `**/*.gen.rs` 契约镜像文件）、`crates/ride-std/ui/src` 与 `crates/ride-tauri/ui/{apps/shell,packages/tokens,packages/sdk,packages/ui}/src`）
  4. 文件生产行数 ≤ 1000（存量 0 超标，已移除空 `frozen` 清单）
  5. 全仓版本号锁步校验（`node scripts/version.mjs check`，校验 `Cargo.toml`、`tauri.conf.json`、前端 `package.json`（含 `pnpm-workspace.yaml` 全量覆盖校验）与 10 个 `module.json`（共 18 份清单）的 `version` 一致，且 `"protocol"` 未漂移）
  6. 前端全工作区 TypeScript 类型检查与双端 Vitest 测试（`pnpm --dir crates/ride-tauri/ui -r typecheck` + `@ride/shell test` + `@ride/std-ui test`）

  规则从哪来、为什么选这些、阈值多少、豁免了什么，全部写在 **`docs/lint-gate.md`**——改 lint 规则前先读它。
  发 PR 前的代码改动严禁跳过门禁（纯文档/脚本改动允许 `--no-verify`）。在 `.worktrees/<task>` 内执行正式提交或跑门禁时必须显式指定 `git -c core.hooksPath="$PWD/.githooks"`（或直接运行 `sh .githooks/pre-commit`），确保跑的是当前分支自己的钩子。
- **内核不含引擎，module 全走磁盘**：`crates/ride-kernel/build.rs` 仅注入 `RIDE_GIT_SHA` / `RIDE_BUILD_TIME`，`ride-kernel` 零内嵌 wasm；它启动时只从
  `<home>/modules/<name>/code/` 扫描并挂载已安装且启用的 module（没有任何环境变量覆盖路径）。构建 `ride-std` / `ride-std-ext` wasm 后运行 `node scripts/package-ride-std.mjs --module all` 生成各独立模块的 OCI 制品（`dist/<module>.oci` 与供 GUI「选择本地包…」直接导入的 `dist/<module>-<version>.oci.tar.gz`），再通过 `ride module install` 或 GUI 扩展管理页热安装到运行中的 Central 并同步到Peer 端；
  本仓库**不做**挂载全量 `ride-std` 的 WASM 端到端集成测试；宿主契约测试只使用极小测试夹具 WASM（如 `hello-module`、`lifecycle-module`），严禁在测试中默认补写或恢复 seed 完整 `ride-std` 的重型 E2E 测试。
  发布时先把各独立 OCI module 安装到目标 home 的 `modules/<storage_key>/`，再分发原生程序。
- **阶段 A — 提审前完整验证与提交（用户确认提审 / 发 PR 后执行）**：
  ```bash
  cargo fmt && cargo check --tests && cargo clippy --tests
  git add -A && git -c core.hooksPath="$PWD/.githooks" commit -m "<all-lowercase imperative sentence>"
  # 若此前已做过 WIP commit 且无新改动，则直接显式跑 sh .githooks/pre-commit（或 amend 触发钩子）
  node scripts/version.mjs status
  ```
  涉及 Rust crate 改动时同步运行变更 crate 的 `cargo test`，涉及 UI 改动时同步构建 `@ride/shell` 与 `ride-std/ui`。
- **阶段 B — 独立只读 Subagent 对抗评审（仅在阶段 A 后、发 PR 前执行一次，详见 `.agents/skills/ride-agent-review/SKILL.md`）**：
  - **严禁写代码的 Agent 自己审自己放行！** 仅当用户确认提审 / 发 PR 并完成阶段 A 后，拉起**零上下文包袱的独立只读 Reviewer Subagent**（`EnableWriteTools: false`），**只传入**用户原始需求（及确认选项）、worktree 路径、`origin/main..HEAD`、本地验证结果与 `version.mjs status` 原始输出（严禁传入作者自辩摘要），由其直接审查 `git diff origin/main..HEAD` 与源码文件，按 **D1–D8 八维红线**给出二元裁决 `VERDICT: APPROVE | REJECT`（触及 UI 文件必审 `D7` 视觉一致性；触及 WIT / `module.json` / AsyncAPI / Web Bridge / Control Plane / 持久化格式必审 `D8` 前向与后向兼容性并向用户披露风险）。
  - 若裁决为 `REJECT`：在当前 worktree 内一次性修完所有 Blocker → 原子提交（可 amend 保持单提交整洁）并重跑受影响测试 → 交同一 Reviewer Subagent 复核（最多 3 轮；超限或遇设计分歧立即停下请示用户）。
- **阶段 C — 远端版本锚定、`《Agent 评审裁决单》`与 GitHub PR 交付（严禁本地合入 `main`）**：
  - 核对 `node scripts/version.mjs status`（本地 `version`、`protocol`、远端 Tag 锚定结论）；若用户要求改版，必须在当前 worktree 分支内执行 `node scripts/version.mjs set <semver>` 并重新过评审，严禁手改清单或修改 `"protocol"`。
  - **唯一合入路径 = GitHub Pull Request（严禁本地改写或直推 `main`）**：
    - 严禁在本地执行 `git merge`、`git update-ref refs/heads/main` 或 `git push origin main`！
    - 当本地门禁与独立 Reviewer Subagent 给出 `VERDICT: APPROVE` 后：将特性分支整理为清晰提交（多个 WIP/返工提交建议合并为单个干净提交），推送远端分支并通过 `gh pr create --base main --head <task>` 创建 GitHub PR（PR 正文附精简《Agent 评审裁决单》、验证结果与版本锚定结论），再向用户汇报 PR 链接与《Agent 评审裁决单》。
    - 若用户明确要求“先看裁决单再发 PR”或存在版本/协议待拍板项，先展示《Agent 评审裁决单》等待确认后再推送并创建 PR。
    - **严禁未经指令自行合并 PR**：由用户在 GitHub PR 页面（推荐 Squash and merge）或在明确指令下经 `gh pr merge --squash` 完成合入。
  - **真机待验证清单入列与批量回收（`ride-qa-inbox`，详见 `.agents/skills/ride-qa-inbox/SKILL.md`）**：
    - 凡触及运行时、UI、TUI、CLI、Android 或 WASM 行为变更的 PR，在 `gh pr create` 后立即通过 `gh issue create -R sheason2019/Ride --label "qa:pending"` 创建一条独立 `[QA]` Issue（区分原生重构建与 `.oci` 模块构件、附 2–6 条真实用户路径 `- [ ]` 验收项），并在 PR 汇报中附带 Issue 链接；纯文档 / 注释 / CI / 技能 / 纯测试 PR 标记 `QA Inbox: N/A (non-runtime)`。
    - 后续真机验收时通过 `ride-qa-inbox` 触发「**汇总验收单**」（跨 Issue 合并去重待构建构件并按端分组）与「**批量回收**」（通过项关单移除 `qa:pending`，失败项切为 `qa:regression` 保留追踪）。
  ```bash
  # 1. 评审 VERDICT: APPROVE 后推送特性分支、创建 GitHub PR 并入列 QA Issue（不触碰本地 main）：
  git push -u origin <task>
  gh pr create --base main --head <task> --title "<pr title>" --body "<summary + review verdict>"
  # 行为变更 PR 紧接创建待真机验证 Issue（纯文档/CI/技能 PR 跳过）：
  gh issue create -R sheason2019/Ride --label "qa:pending" \
    --title "[QA] <concise summary> (PR #<pr_number>)" --body "<ride-qa-inbox template>"

  # 2. 待 PR 在 GitHub 合入后再同步主仓并清理 worktree（PR 审阅迭代期间可保留 worktree）：
  git -C <repo-root> fetch origin main
  git -C <repo-root> reset --hard origin/main
  git -C <repo-root> worktree remove .worktrees/<task>
  git -C <repo-root> branch -D <task>
  ```

---

## 二、仓库铁律与架构边界 (Architecture & Single Source of Truth)

### 1. 唯一代码源 (One source of truth)
- `origin/main` 是唯一主干：所有开发均在 `.worktrees/<task>` 特性分支上进行，通过 GitHub PR 经评审后合入 `main`（严禁本地直接改写或直推 `main`）。其他构建机只 pull 和 build，绝不编辑或 commit。
- 要在任何平台上打出一个能跑的二进制或手机包，**先读仓库根目录的 `BUILD.md`**：三段构建顺序（wasm → host → 平台产物）、各平台命令、产物自检都在那里。它不是 `cargo build` 的替代品，是「为什么这么建、怎么证明建对了」的唯一权威说法。

### 2. 生成文件绝不手改 (Generated files are generated)
`crates/ride-tauri` 下的构建产物与部分平台生成目录不手改，由工具链或脚本管理：

| 生成产物 | 唯一源文件 | 生成/构建方式 |
| --- | --- | --- |
| Android JNI `.so` / Gradle 构建缓存 / `gen/schemas/` | `crates/ride-tauri/src/`、`tauri.conf.json`、`crates/ride-tauri/gen/android/` | `tauri android build` / `cargo check` 自动生成（`gen/schemas/` 与构建缓存已忽略） |
| 前端静态包 `crates/ride-tauri/ui/apps/shell/dist/` | `crates/ride-tauri/ui/` | `pnpm --dir crates/ride-tauri/ui --filter @ride/shell build`（不提交到 git） |
| `crates/ride-tauri/gen/android/` 源码骨架（`MainActivity.kt` 等） | 同目录源码 | 直接维护源码，构建产物与 `.so` 已在 `.gitignore` 中忽略 |

### 3. 单一事实源与单一端口通信架构 (One truth, one port)
- **会话的所有状态都保存在唯一的一个 `Conversation` 文档中，由服务端单写者通过 `AgentEvent` 投影维护，并通过唯一的一条 Zenoh `request_stream`（`agent/events/stream` / `peer/stream`）增量同步给Peer 端副本**：
  - 聊天记录与流式增量（`records`）、待处理收件箱（`inbox`）、运行状态（`state`）、模型与推理强度（`config`）、Token 消耗累计（`spent`）、扩展命名空间（`extensions`）**全部在这个 `Conversation` 文档里**。
  - **严禁**新建旁路日志文件（如 `updates.log`）、**严禁**引入 `EphemeralStore` / `LiveState` 旁路状态、**严禁**用 HTTP 轮询或 SSE 旁路同步会话业务状态。
- **单端口 HTTP(S) 承载静态分发 + `/zenoh` WebSocket 承载纯 Zenoh 消息总线（`http(s)://<host>:17433`）**：
  - Central 对外只暴露单个 HTTP(S) 端口，统一路由：
    - `GET /zenoh`（WebSocket 升级）：桥接回环 Zenoh 路由器，承载所有跨节点调用、事件流（`WireQueryMode::{Unary, Stream, Gather}`）与原生 Zenoh Session liveliness 活跃探测；
    - `GET /blobs/{sha256}`（Bearer Token 鉴权）：下发 `.wasm` CAS 构件；
    - `GET/HEAD /mods/<ticket>/<storage_key>/*`（每次启动随机不透明访问令牌 + 严格每模块 CSP）：直接为Peer 端 WebView `<iframe>` 提供模块静态资源，Peer 端不再本地缓存或注册 `ride-mod://` 自定义协议。
  - **严禁**添加 HTTP `/ping` 路由、手动 `last_seen` 定时清扫协程（sweeper）、SSE 流或通用的 `kernel/module/rpc` 复用通道——每个业务服务一律在 Zenoh 总线上暴露语义化斜杠分隔的 AsyncAPI 3.0 通道（如 `peer/rpc`、`provider/rpc`、`kernel/modules`、`kernel/host/*`）。
- **视图语义统一在 wasm 侧 `crates/ride-std/ride-std-peer/src/view/row.rs` 计算**：
  - 一条记录如何变成 `PromptView`、它的内容如何拆成 `ChatPart`、工具调用显示什么动词（`verb`）、摘要（`summary`）和位置（`location`）、耗时如何计算，统一由 `ride_std_peer::view::row::row` 决定；类型契约以 `crates/ride-std/ride-std-peer/wit/peer.wit` 为唯一源并 vendor 至 `ride-std-chat/wit/deps/peer.wit`。TUI（`ride-ratatui` / `ride-std-chat`）和 GUI（`ride-tauri`）只负责把 `PromptView` 画出来，**严禁在Peer 端各自解析工具 JSON 参数去猜视图状态**。

### 4. 全仓统一版本与远端锚定铁律 (Remote-Anchored Lockstep Versioning)
- **全仓锁步、协议解耦**：`Cargo.toml`、`crates/ride-tauri/tauri.conf.json`、6 个前端 `package.json` 与 `ride-std` / `ride-std-ext` 全部 10 个 `module.json`（共 18 份清单）共用唯一一个发版 `version`（由 `scripts/version.mjs` 统一管理并受 `.githooks/pre-commit` 第 5 道门禁守卫）；`PROTOCOL_VERSION`、`module.json` `"protocol"` 与 `*.wit` `@x.y.z` 属于宿主-插件 ABI 协议号，无宿主 WIT 契约变更时严禁随发版号修改。
- **以远端 Tag 为唯一演进锚点，杜绝本地多轮合入版本膨胀**：版本基线只认远端实际状态（`git ls-remote --tags origin` / `node scripts/version.mjs status`），绝不依赖对话历史或上下文压缩后的记忆。只要本地 `version` 已高于远端最新 Tag（处于尚未推送打 Tag 的本地开发周期，例如远端最新为 `0.1.2-dev` 而本地为 `0.1.2-dev.1`），后续本地无论连续合入多少个 worktree、经历多少轮上下文压缩，**默认一律保持当前开发版本号不变**；仅当该版本已在远端打 Tag 发布后开启新周期，或用户明确要求切版/转正式版时才 bump。

### 5. 纯声明式开源归属 (`license.json`)
- **零生成脚本、按需声明**：每个宿主产物（`crates/ride-cli/license.json`、`crates/ride-tauri/license.json`）及模块包目录（与 `module.json` 同级的 `license.json`，可选）直接维护静态声明式 `license.json`，格式为 `{ "license"?: "<SPDX>", "dependencies"?: [{ "name", "license", "ecosystem"?, "repository"?, "version"?, "authors"?, "notice"? }] }`。
- **Agent 维护规范**：不引入依赖自动扫描脚本或锁步构建期采集器；当你在本仓新增、替换或移除宿主/模块的**直接第三方开源依赖或打包第三方资源**时，顺手同步更新对应目录的 `license.json` 即可，表达对上游开源协议与作者的尊重。

### 6. 纯声明式版本兼容性约定 (`docs/compatibility.md`)
- **约定优于重型程序化门禁**：模块仅通过 `module.json` 的 `protocol`（支持 Cargo-style SemVer 范围，指向 `ride:kernel` 协议）与可选 `shells`（`{ "<shell-id>": "<semver-req>" }`，如 `"tauri"` / `"ratatui"`）声明兼容性；运行期忽略未知顶层字段以保持描述文件前向兼容。壳与模块错位时优先做温和提示（如 `ride doctor` / UI 警告），不在内核里堆叠复杂的运行时能力矩阵或强制断连拦截器。
- **维护者自觉遵守 + AI Review (`D8`) 暴露风险 + 用户确认**：任何涉及 WIT、`module.json` / AsyncAPI、Control Plane RPC、GUI Web Bridge 或持久化格式的改动，必须对照 `docs/compatibility.md` 自查前向与后向兼容影响；提审期由独立 Reviewer Subagent 按 `D8` 维度审查并在《Agent 评审裁决单》中向用户显式披露兼容性风险，由用户拍板确认。

---

## 三、反劣化与防呆对照表 (Do's & Don'ts for AI Agents)

在编写或修改任何代码时，对照下表自查。**凡是命中左侧 ❌ 的写法，一律视为劣化代码，必须改为右侧 ✅ 写法**：

| 场景 | ❌ 严禁的垃圾设计 (Don't) | ✅ 正确的简洁设计 (Do) |
| --- | --- | --- |
| **架构简化与抽象纯化** | 把旧逻辑搬进新的 `Adapter`/`Bridge`/`Wrapper`/`Conv`、在同边界内建 Mirror DTO、保留单实现内部 `trait`，或先写兼容垫片维持中间态可编译 | 动手前列《概念增删账本》（删 > 增），改源头契约“先炸编译再直连收敛”；边界内强制扁平直连，物理边界胶水过厚时收敛协议动词或撤销多余边界 |
| **外层包装结构体**（如 `History` 包 `Conversation`） | 手写 20 个一模一样的转发函数：`pub fn foo(&self) { self.inner.foo() }` | 实现 `Deref<Target = Inner>` 或直接暴露内部类型，只保留真正有附加逻辑的方法 |
| **修改函数签名或废弃参数** | 留下不再使用的参数写成 `_source: LogSource`，或永远传空切片 `answers(recorded, &[])` | 从函数签名中彻底删掉该参数，并更新所有调用点 |
| **编译器报 unused 警告** | 加 `#[allow(dead_code)]` 或给字段加 `_` 前缀掩盖警告 | 顺着调用链把未使用的函数、结构体字段、枚举变体彻底删除 |
| **事件广播 (`broadcast::channel`)** | 把每个流式 token（`PromptDelta`）或无人监听的内部事件无节制克隆给所有无关模块 | 通道只发给需要消费的活跃订阅者；`server::stream` 按 `PUSH_WINDOW` 合并高频流式事件后下发给Peer 端 `Conversation` |
| **测试代码与生产代码** | 在业务代码里写 `#[cfg(test)]` / `#[cfg(not(test))]` 分支，或者在测试里手写一套旁路数据结构拼装持久化文件 | 生产与测试走完全相同的代码路径；停机或测试断言前统一调 `persisted().await`；测试夹具统一用 `Conversation::new` / `AgentEvent` 投影 |
| **重构与单测取舍** | 为了“让旧单测继续编过/跑过”而保留生产端已无人调用的兼容层、废弃字段或死分支，或把已被后续架构覆盖的历史里程碑测试原封不动留着堆叠 | **单测是用于约束真实工作的代码的行为，在重构时，它不应该成为冗余代码的存在理由**：生产逻辑简化或下线时，旧单测及其独享的支撑代码必须同步删改、去重合并 |
| **WASM 模块测试策略** | 为 `ride-std` 等真实 WASM module 编写或补回全链路端到端（E2E）测试、在测试中 seed 全量 WASM 与 UI 资源 | **WASM 不做 E2E**：只写基于业务逻辑的单元测试（Rust unit tests / Vitest）与宿主层极小夹具 WASM 契约测试；严禁其他 Agent 默认补回重型 WASM E2E 测试 |
| **长会话列表渲染与读取** | 每帧或每个流式 token 遍历 `0..row_len()` 全量读取、全量跑 `serde_json::to_value`、全量克隆 `Vec<Line>` | **按视口 `index` 按需加载（Lazy Viewport Indexing）**：只解码和渲染当前屏幕可见的 `index` 范围及末尾活跃行；没被引擎点名的行有状态保存在槽位中直接复用 |
| **判断 UI 行是否需要重绘** | 发明 `answer_version` / `clock_bucket` 每帧对所有块算 Hash 去比对缓存 | 按需重建：没变的行直接保存在 `PlaceSlot` 中；哪行变了由引擎在 move 里点名（`rows-move.changed`，或 `whole`），只重读被点名的行和最后一行；窗口缩放或点击折叠时显式将对应槽位的 `rendered = None` |
| **旧版本数据格式变更** | 保留几百行 `migrate_sequence`、`old_shape`、`backup_before_xxx` 或多字段回退读取 | 除非用户明确要求兼容迁移，否则直接删除旧 Schema 迁移代码与废弃常量 |
| **UI 视图与视觉一致性** | 手搓 `border-dashed` 虚线空状态、裸 `<hr>`、`border-border`、卡片外孤立灰色 `+` 按钮、双层嵌套 `glass-pane-*` 或厚重阴影悬浮目录卡片 | 动笔前先读 `docs/ui-guidelines.md`，复用 `@ride/ui` 的 `GlassSection`（`variant="card"` / `"inset"`）、`GlassSectionHeader`（`variant="cobalt"` 主操作收入 Header 右侧）、`GlassSectionEmpty` 与无框 `GlassOutlineNav`；技术标识用 `font-mono`，中英文混排用 `formatCjkSpacing` |
| **版本号维护与 PR 合入** | 凭上下文印象猜测已发版本、手改部分 `module.json` / `package.json`、误把 `"protocol"` 改成 `-dev.x`，或在未推送打 Tag 期间每次 PR 都递增版本号导致版本膨胀 | 发 PR 前必跑 `node scripts/version.mjs status` 对比远端 Tag 并向用户汇报；已超前远端未发版时默认不重复 bump；确需改版时统一用 `node scripts/version.mjs set <semver>` |
| **跨版本兼容性治理** | 在内核里堆叠重型运行时能力矩阵/硬断连门禁，或静默修改 WIT / AsyncAPI / Web Bridge / Control Plane 而不评估前向/后向影响 | 遵守 `docs/compatibility.md`：在 `module.json` 用极简 `protocol` + 可选 `shells` 范围诚实声明，运行期温和提示不硬锁死；提审时通过 Reviewer `D8` 向用户披露兼容性风险并确认 |

---

## 四、发 PR 前强制自检清单 (Pre-PR Checklist)

在用户确认提审 / 发 PR 并呈交《Agent 评审裁决单》之前，必须逐条确认以下 6 个问题（全部回答“是”才允许放行；迭代中途无需跑这套全量清单）：

1. **[Worktree 与禁改 `main` 检查]**：我当前的工作目录是在 `.worktrees/<task>` 下吗？我是否确保**绝不在本地合入或直推 `main`**，所有交付均走独立分支 + GitHub PR？
2. **[真减法与零垫片检查]**：我的改动是否把旧函数、参数、枚举变体、字段及只剩旧单测调用的死代码彻底删干净（无 `#[allow(dead_code)]`）？是否确认没有把业务逻辑转嫁到新的直通 `Adapter`/`Bridge`/`Wrapper`、同边界 Mirror DTO 或单实现内部 `trait` 里？
3. **[单一机制检查]**：我是否复用了现有的 `Conversation`（唯一状态源）和单端口 HTTP(S) 静态分发 + `/zenoh` WS 总线 / `request_stream` 通道，而没有发明新的旁路状态、业务 HTTP/SSE 旁路、通用复用通道或重复的包装函数？
4. **[复杂度检查]**：我改动的代码如果运行在每帧绘制或每个流式 token 到达的路径上，它的复杂度是否为 $O(1)$ 或 $O(\text{viewport})$（绝无 `0..total` 全量遍历或全量深拷贝）？
5. **[提审前全量门禁检查]**：在进入提审流程后，我是否已在 worktree 中跑通 `cargo fmt && cargo check --tests && cargo clippy --tests`、受影响单测与 `.githooks/pre-commit`，且输出为 **0 errors, 0 warnings**？
6. **[独立对抗评审检查]**：在进入提审流程后，我是否已由**独立只读 Reviewer Subagent**（未传入作者自辩摘要）对最终 `origin/main..HEAD` 给出 `VERDICT: APPROVE` 后才推送分支并发起 GitHub PR？

### 反劣化规则从哪来

`docs/lint-gate.md` 记着每条 lint 的来源、阈值实测与豁免理由。新增或调整一条规则时，
**先把本文档对应小节补上**再改配置——门禁的规则和它对人的解释不能漂移。
