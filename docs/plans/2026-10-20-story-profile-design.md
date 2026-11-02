# Story Profile：剧本、角色与双维度日志

状态：设计已确认，未实现。日期：2026-10-20。

## 1. 目标与非目标

**目标**

- 用一个完整的 Story Profile 管理 Story 的可定制内容：剧本、角色、日志。
- 剧本继续是一篇自由 Markdown，是故事线每回合收到的设定简报。
- 角色属于 Story，继续由 `characters` 表承载。
- 新增故事维度与角色维度两套日志，记录关键选择与发展。
- 日志不注入 prompt：system prompt 只放固定说明，AI 通过统一工具按需查询。
- 玩家在 AskUser 中的选择由运行时自动记录，不依赖模型自觉。
- Profile 页面取代现有简陋的 Story 表单。

**非目标**

- 不把剧本拆成结构化字段。
- 不做全文索引、向量检索或日志摘要。
- 不把日志条目注入 system prompt。
- 不让 Host 写日志；Host 只读。
- 不记录每一次叙述或每一句话。

## 2. 共享状态

两条线程只共享 Story 记录与角色表：

- `stories`：`name`、`model`、`description`（剧本/大纲）、两个历史头、`archived`。
- `characters`：故事私有的角色卡。
- 日志是只读索引，不参与 system prompt 的拼装。

每条线程每回合开始时重建 system prompt，日志通过工具在运行中按需读取。

## 3. 数据模型

### 3.1 `story_logs`

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | TEXT PK | UUID v7，按时间有序，同时作为分页游标 |
| `story_id` | TEXT NOT NULL | FK `stories(id)`，删除 Story 级联 |
| `kind` | TEXT NOT NULL | `choice` / `beat` / `fact` / `state` / `note` |
| `title` | TEXT NOT NULL | 短标题 |
| `body` | TEXT NOT NULL | 事件、选择或事实的正文 |
| `source` | TEXT NOT NULL | `choice` / `narrator` / `user` |
| `created_at` | TEXT NOT NULL | RFC3339 |

索引：`(story_id, id)`。

### 3.2 `character_logs`

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | TEXT PK | UUID v7 |
| `story_id` | TEXT NOT NULL | 冗余保存，FK `stories(id)` 级联 |
| `character_id` | TEXT NOT NULL | FK `characters(id)` 级联 |
| `kind` | TEXT NOT NULL | `beat` / `fact` / `state` / `note` |
| `title` / `body` | TEXT NOT NULL | 同故事日志 |
| `source` | TEXT NOT NULL | `narrator` / `user` |
| `created_at` | TEXT NOT NULL | RFC3339 |

索引：`(character_id, id)`、`(story_id, id)`。`story_id` 冗余是安全的：角色不能跨 Story 移动。

### 3.3 约定

- 日志 id 用 UUID v7，读接口一律 `ORDER BY id DESC`，`before` 游标就是 id。
- `created_at` 只用于展示与 fork 时间点判断。
- 不做 `pinned`：日志不注入 prompt，置顶没有 AI 侧效果。
- v1 不存 `prompt_id`：自动选择发生在回合记录完成之前，Narrator 的 log 工具也在回合完成之前，精确回链需要额外机制。若以后要“跳回那一轮”，再补。

## 4. 写入路径

### 4.1 自动选择

在 `AgentRuntime::answer_question` 中，仅当 `OwnerKind::Story`：

- 对每个有答案的问题写一条 `story_logs`。
- `kind = choice`，`title = 问题 header`。
- `body = 问题全文 + 所选值`；自由输入记原文；多选按顺序拼接。
- `source = choice`。
- 跳过（空答案）不写；一次多个问题写多条。
- `Waiting::Recovered`（重启后补答）同样写。
- 写失败只 `eprintln!` warning，不能阻塞回答。
- 写完后向 `story_changes` 发送 Story id，驱动 Profile 刷新。

Host 的问答不自动记录。

### 4.2 `log` 工具（仅 Narrator）

输入：

```json
{
  "kind": "choice | beat | fact | state | note",
  "title": "不超过 80 字",
  "body": "这件事与必须记住的后果",
  "character_ids": ["可选"]
}
```

- `character_ids` 为空：写一条 `story_logs`。
- 不为空：为每个角色写一条 `character_logs`，校验属于当前 Story、去重、最多 8 个。
- 同一剧情若同时改变故事走向与角色，允许调用两次，分别记录。
- 只追加，不能改删。

### 4.3 用户

Profile 页直接写入，`source = user`。编辑只允许 `kind/title/body`；维度、归属、来源、时间不可变；删除为物理删除。

### 4.4 权限

| 角色 | 读日志 | 写日志 |
|---|---|---|
| Narrator | `logs` 工具 | `log` 工具 + 自动选择 |
| Host | `logs` 工具 | 无 |
| 用户 | Profile 页 | Profile 页（手写/编辑/删除） |

## 5. 统一读取工具 `logs`

Narrator 与 Host 都有。

```json
{
  "character_id": "可选；不传 = 故事日志，传 = 该角色日志",
  "kind": "可选",
  "query": "可选；按 title/body 子串检索",
  "before": "可选；日志 id 游标",
  "limit": "可选；默认 20，上限 50"
}
```

返回：

```json
{
  "scope": "story | character",
  "entries": [
    {
      "id": "…",
      "kind": "choice",
      "title": "进入地窖",
      "body": "…",
      "source": "choice",
      "character_id": "角色日志才有",
      "character_name": "角色日志才有",
      "created_at": "…"
    }
  ],
  "next_before": "还有更早条目时的游标"
}
```

规则：

- `character_id` 必须属于当前 Story，否则报错。
- `query` 用参数化 `LIKE`，转义 `%`、`_`、`\`。
- 结果按 id 倒序，最新在前。
- 不返回总数。
- AI 工具只查 story 或单个 character；Profile 页的 `scope=all` 由 daemon 合并两表。

## 6. 固定的 prompt 段落

两段都是固定文本，不含任何日志条目。

故事线：

```text
## Story Logs
This Story keeps a story log and a log for each character. Player choices are
recorded automatically. Use `logs` to review them: omit `character_id` for the
story log, pass one for a character's log; filter with `kind` or `query`, and
page older entries with `next_before`.
After narrating a turn, use `log` to record important developments later turns
must remember: choices and their consequences, reveals, irreversible changes,
and shifts in a character's state or relationships. Log story-level events
without `character_ids`; log a character's development with `character_ids`.
Do not log routine narration or repeat what the script already says.
```

主持人：

```text
## Story Logs
This Story keeps a story log and a per-character log, recorded automatically
for player choices and by the Narrator for important developments. Use `logs`
to review what has actually happened before revising the script or the cast.
The logs are read-only here; lasting direction belongs in the script.
```

## 7. Profile 页面

**入口**

- 侧边栏 Story 右键菜单：「编辑故事」改为「故事档案」，删除 Story 保留。
- Story 标题栏、双线程标签右侧增加档案图标，打开当前 Story 的 Profile。
- 仍是独立全页，替换 `StoryFormPage`；聊天视图不变。

**结构**

1. 顶部：Story 名字、模型、保存。
2. 剧本：大 Markdown 编辑器，内容即 `stories.description`；提示“这段文字每回合作为故事线简报”。
3. 角色：现有演员表（名字 + persona + 编辑 + 添加），进入现有 CharacterFormPage，返回 Profile。
4. 日志：故事与角色日志合并时间线，最新在上；显示时间、类型、维度、标题、正文；支持维度/类型过滤、关键词搜索、`before` 分页；每条可编辑/删除；顶部可手写一条。
5. 新建 Story：名字/模型/剧本可填；未保存时角色与日志标签提示先创建。

**实时性**

- 打开日志标签时读取。
- `story_changes` 到达时用单调 revision 触发约 300ms 防抖重取；不轮询、不加状态条。
- 手动编辑/删除后就地更新。

**文案**

- 类型、维度、来源徽标在视图层本地化；wire 值保持 `choice/beat/...`。
- 新增 l10n：`storyProfile`、`script`、`logs`、`logKind*`、`addLog`、`editLog`、`deleteLog*`、`searchLogs`、`noLogsYet`、`loadOlder` 等。

## 8. API / daemon / bridge

```text
GET    /api/stories/{story}/logs?scope=all|story|character&character=&kind=&query=&before=&limit=
POST   /api/stories/{story}/logs          {scope, character_id?, kind, title, body}
PUT    /api/stories/{story}/logs/{log}    {kind?, title?, body?}
DELETE /api/stories/{story}/logs/{log}
```

- 响应条目统一为 `LogInfo`（id、scope、character_id、character_name、kind、title、body、source、created_at）。
- `scope=all` 在 daemon 合并两表：各取 `before` 之前的前 `limit+1` 条，按 id 归并，取前 `limit` 条，返回 `next_before`。
- 写接口的 `source` 固定为 `user`，不接受客户端传入。
- 新增 daemon client 领域 `StoryLogs`（page/create/update/delete）。
- Flutter bridge 增加 `story_logs`、`create_story_log`、`update_story_log`、`delete_story_log`。
- 运行时新增 `Ride` 方法：`story_logs`、`append_story_log`、`append_character_logs`、`edit_log`、`delete_log`；自动选择路径直接经 db 写入。

## 9. fork

- `head` 为 Some：以该历史记录的 `created_at` 为界，复制 `<=` 的日志。
- `head` 为 None：视为当前末尾，复制全部日志。
- 角色卡复制时建立“旧角色 id → 新角色 id”映射（按名字），角色日志使用新 id。
- 日志复制生成新的 UUID v7，保留原 `created_at`、`kind`、`title`、`body`、`source`。
- 与角色复制放在同一事务中，避免部分复制。
- 删除 Story / 角色分别级联删除两类日志。

## 10. 迁移

新增 `m20261020_000011_story_logs`：

```sql
CREATE TABLE story_logs (
  id TEXT PRIMARY KEY NOT NULL,
  story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  source TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX idx_story_logs_story ON story_logs(story_id, id);

CREATE TABLE character_logs (
  id TEXT PRIMARY KEY NOT NULL,
  story_id TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
  character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  source TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX idx_character_logs_character ON character_logs(character_id, id);
CREATE INDEX idx_character_logs_story ON character_logs(story_id, id);
```

不回头改写已有数据；`down` 删除索引与两张表。

## 11. 验证

- 迁移在临时 SQLite 中验证：建表、索引、Story/角色删除级联、同 Story 查询。
- 运行时单元测试（提交钩子会运行）：
  - 自动选择：每个有答案的问题一条、跳过不写、自由输入/多选、Host 不写、重启补答写。
  - `log` 工具：故事/角色维度、跨 Story 拒绝、数量上限、空标题/正文拒绝。
  - `logs` 工具：过滤、分页、角色名、跨 Story 隔离。
  - 用户编辑/删除；维度不可变。
  - fork：按时间截断、角色 id 重映射、无 head 复制全部。
  - 级联删除。
- `cargo fmt --all -- --check`、`cargo check --all-targets`。
- `flutter gen-l10n`、`flutter analyze`、`flutter test`。
- 界面由用户实际运行确认。

## 12. 相关缺陷与后续

- 当前 Host 的 `ask_user` 与 `memory` 通过 `runtime(story_id)` 会命中 Narrator；建议给工具上下文加线程类型，Host 解析到 `ride.host()`。不影响本设计的日志工具（按 story id 直接读写），但会影响 Host 的问答体验。
- 后续可加：日志回链到具体历史记录、全文检索、日志摘要、角色卡页内日志视图。

## 13. 2026-10-20 实现后的修订

与用户再次确认后的边界调整，以此为准：

- **Profile 内容只读。** 剧本、角色名称/人设、日志都由 Agent 维护；用户仍拥有 Story 的名称、模型、创建与删除，以及角色参考图片（角色的 `mediaOnly` 编辑模式）。
- **日志不提供修正。** 没有编辑/删除入口，也没有 Host 修正工具；追加仍来自 Narrator、Host 的剧本变更记录与自动选择记录。日志的 HTTP 写接口和 bridge 命令已移除。
- **改剧本必须留痕。** Host 的 `profile` 工具改 `description` 时必须带 `change`；运行层在同一事务里更新剧本并写一条 `source=host`、`kind=note`、标题为 `Script updated` 的 Story 日志。daemon 的 `UpdateStory` 不再接受 description，用户侧无法静默改剧本。
- **Story 有准备阶段。** 新增 `stories.ready`（migration `000012`）：新 Story 为 `false`，创建后总是进入 Host；Host 调用 `ready_story`（要求非空剧本）后置为 `true`，Storyline Tab 才解锁。运行时拒绝未 ready 的 Narrator `Prompt`/`Control`；fork 继承源 Story 的 ready。

## 14. 2026-10-20 修订：Story 的 ADD 走主持人会话

- Story 列表的 ADD 不再打开 Profile 表单，而是打开一个空的、面向主持人的会话页（与 Agent 的 ADD 一致）。
- 用户发出第一条消息时：先创建 Story（自动命名、`ready=false`、无初始剧本），再把这条消息发给该 Story 的 Host，随后选中 Host 线程。首条消息与后续 Host 对话都在同一个线程里。
- Profile 表单只保留编辑：名称、模型，以及只读的剧本/角色/日志和角色参考图片；不再承担创建。
- Host 提示词要求它在前提清晰后用 `profile` 给 Story 起一个合适的名字，并在剧本可用后调用 `ready_story`。

## 15. 2026-10-20 修复：Host 的 ask_user / memory 命中了 Narrator

`tools::Context` 现在带有 `host` 线程标志。Host 的 `ask_user` 与 `memory` 通过 `Context::runtime()` 解析：Host 走 `Ride::host(story_id)`，Narrator 和普通 Agent 仍走 `Ride::runtime(id)`。此前 Host 工具用 story id 调 `Ride::runtime`，会落到 Narrator，导致问题登记在 Narrator 上，Host 页面只显示一张不可交互的结果卡。回归测试见 `tools::tests::a_hosts_tools_run_on_the_host_not_the_narrator`。

## 16. 2026-10-20 修订：参考图片改由主持人写入

- Profile 角色列表右侧的按钮改为打开只读详情页（名称、人设、参考图片预览），不再直接上传/移除图片；`mediaOnly` 角色编辑模式及其 UI 入口已删除。
- 用户把图片发在主持人对话中，由 Host 调用 `cast` 写入：`attachments` 是用户最近一条带图消息里图片的零基索引，`create` 时随卡写入、`update` 时追加并去重；越界索引报错。`cast` 从 Host 历史中解析该消息的图片块，转成卡片保存的 data URL。
- Host 提示词同步改为"参考图片来自用户消息，不得声称或虚构用户未发送的图片"；角色页提示与详情页说明都指向主持人对话。
- 回归测试 `tools::tests::the_host_writes_the_images_the_user_sent_into_a_card` 覆盖 Host 带图消息 → `cast` 建卡 → 卡片附件落库。
