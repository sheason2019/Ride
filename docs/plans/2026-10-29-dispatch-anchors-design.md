# Dispatch 锚点：一次调用写明它在哪跑

状态：已实现。基线为 `a329f78`。

## 1. 问题

一次 dispatch 调用跑在哪，从前分散在三处：

- `move` 工具写的每agent `ToolContext`，存在 `agent-context.json` 里；
- `Dispatched` 读它，`connect_id` 缺省时用 context 的机器和目录；
- 机器名、connection、`server` 关键字各走一条分支，`server` 还是唯一的
  escape（"不存在的机器"表示本机）。

这带来两个具体的坏处。

**它是隐式状态。** 一次 `read` 说 "does not exist" 时，模型无法从调用本身
知道它在哪台机器上找的。真实故障就是这样：某个 agent 的 context 指向 Mac，
Mac 在线时工具真的跑在 Mac 上，路径自然不对，而调用看起来毫无问题。

**一处改动影响所有后续调用。** `move` 之后每个工具都换了地方，没有任何
调用记录自己依赖了那次 `move`。

## 2. 模型

### 2.1 锚点 = 机器 + 目录，按名字记下

```rust
pub struct Anchor {
    /// 机器键：connection 的 feed 声明的那个，跨进程稳定。
    pub machine: String,
    /// 那台机器上的一个绝对目录。
    pub cwd: String,
}
```

锚点存在工作区的 `dispatch-anchors.json` 里，由 `dispatch_anchors` 工具维护：

- `action=list`：列出所有锚点，每条带 `usable`（机器现在是否在线）；
- `action=set`：设定或移动，`machine` 取 `connections` 列出的机器键，`path`
  缺省为该机器的 `~/.ride`。**设定时就校验**：机器必须在线，目录必须存在
  （走 `stat` 工具问那台机器，不在服务器上猜）；
- `action=delete`：按名字删除。

锚点属于整个工作区，不分 agent：一个 agent 设的，下一个也能用。

### 2.2 每次调用都写明锚点

`bash`/`read`/`write`/`edit`/`grep`/`glob`/`instructions` 的 input schema 里，
`dispatch_anchor` 是**必填**字段。工具本身不再持有 cwd，`Caller.cwd` 也不再
代表"agent 现在在哪"：它由 `Dispatched` 在执行前从锚点填进去，用于把一个
相对路径解析成绝对路径。

没有锚点的调用直接失败，错误信息说清要先 `dispatch_anchors` 设一个。

### 2.3 服务器也是机器，不是关键字

服务器自己启动一个进程内 client：`serve_own_client` 用 `Connections::attach`
建立回环 feed，用与客户端完全相同的 `serve` 跑调用，并每 30 秒 `ping` 一次
——与真实客户端一个心跳，`sweep` 对它一视同仁。

于是 dispatch 只剩下**一条路径**：

```rust
connections.dispatch(&anchor.machine, call, BUDGET)
```

没有 `None => run(...)` 分支，没有 `server` escape。服务器的机器键是
`<os>-<arch>-<machine_id>`，与其他机器同构；`connections` 的输出在 `server`
字段里给出这个键，说清它就是运行 daemon 的那台。连接列表本身不标记它。

工作区一个锚点都没有时，daemon 启动会建一个 `default`，指向服务器自己
在工作区目录上——否则第一次工具调用无处可去。

### 2.4 断线即不可用，但不消失

锚点绑的是机器键，不是 `connect_id`：客户端重启画新的 `connect_id`，声明的
机器不变，锚点照旧可用。机器真的下线（心跳失效 75 秒后被 `sweep` 摘掉）时，
锚点仍在 `list` 里，`usable: false`，调用失败并说 "not online"，直到那台机器
重新上线。

## 3. instructions

`instructions` 也要求锚点，它读的就是**锚点目录**的规则：

- **父链**：从锚点目录一路向上到文件系统根，每层取第一个存在的
  `AGENTS.md`（也认 `CLAUDE.md`、`GEMINI.md`），外层在前、内层在后——越近的
  文件越说了算（AGENTS.md 官方规范："the closest AGENTS.md wins"）；
- **机器级**：`~/.agents/AGENTS.md` 排在最前，随时被项目里的覆盖；
- **技能**：`<锚点>/.agents/skills/<name>/SKILL.md` 的索引，再叠加机器级的
  `~/.agents/skills`，同名时目录的赢；
- **返回**分段文本，不是 JSON：`cwd:` 一行，每个规则文件一段，最后是技能
  `name — description — path`。`path` 在锚点目录下时是相对它的路径，来自
  机器级时是绝对路径——两种都能直接交给 `read` 打开。正文靠 `read` 读。

`.agents/commands` 的模板不再读给用户：`/` 命令只剩 ride 自己的那几条。从
磁盘读配置的入口只有 `instructions` 一处。

## 4. 移除的东西

| 移除 | 原因 |
|---|---|
| `move` 工具 | 隐式状态，正是本次要拆掉的东西 |
| `agent-context.json` / `AgentContexts` / `ToolContext` | 同上；旧记录**丢弃不迁移**，它们记的机器可能早就没了 |
| Answer 首行 `[ran on <machine>]` | 位置现在写在调用里，不需要回合里再标注 |
| `connect_id` 输入字段 | 被 `dispatch_anchor` 取代 |
| `Kind::Template` / `docs::commands` / `Slash::reload` | 命令是固定的，磁盘不再改它 |

## 5. 客户端

`view.rs` 把工具调用的 `dispatch_anchor` 装进 `ChatPart.connection`（字段名
保留，语义变成锚点名），`tool_verb` 给出 `anchors-list`/`anchors-set`/
`anchors-delete`。TUI 的工具卡读作 `tool:bash @work · 10s`。Flutter 的
`tool_row.dart` 为这三个动词加了 l10n 词条（`toolAnchors*`，arb + 三份
generated 手工同步，服务器无 flutter）。
