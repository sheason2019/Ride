# Agent 重新设计：自有状态，持久化做插槽

状态：已实现（未提交）。基线为 `00e0214`。

## 1. 目标与非目标

**目标**

- `ride-agent` 不依赖 ride 的持久化也能完整运行：命令行、测试、其他宿主都能直接用。
- 宿主按业务场景接入持久化：不存、写透、写后、宽松，由宿主自己的实现决定，agent 不感知。
- agent 不完全依赖持久化：存储出错时怎么办是一条明确的策略，而不是让 agent 卡住或悄悄分叉。
- 保留现有的业务语义（见第 6 节），daemon 的 HTTP 接口和客户端看到的 `AgentRuntimeEvent` 不变。

**非目标**

- 不做通用的事件溯源框架，不做多副本或 CRDT。
- 这一轮不做"重启后收件箱还在"，只给它留出扩展位置（见 4.3）。
- 不改 `prompts` 表的结构和 JSON 格式，不需要数据迁移。

## 2. 为什么现在怎么改都别扭

现在一个状态机被拆给了两个所有者：

- loop 产生绝大多数变化（取进消息、回答、工具结果、压缩、停下），
- 状态却归宿主所有：`AgentState` 只能由宿主 `emit`，loop 每改一步都要发一个提交、等宿主写库并回复。

这条接缝带来了这一路遇到的所有问题：

- 停下时，loop 不知道在途的提交写没写成，只能先等，再分几次补写剩余内容，于是有了"停下后、状态写入前"的窗口；
- 把剩余内容挪到宿主上算，宿主就得理解 agent 的内部规则（`leftovers`、`owed`）；
- `send`、`rewind`、`watch` 也要改状态或读一致的状态，于是有了 journal 锁；去掉锁又得在 ride 里再造一个单写者任务。

每一轮修补都只是把接缝挪了个位置。根本的改法是：**agent 完全拥有自己的状态，持久化是 agent 在固定时机调用的插槽。**

## 3. 核心模型

### 3.1 agent 是一个任务，对外只有句柄

```rust
/// A handle on a running agent. Clones are the same agent; the agent ends
/// once every handle is dropped.
#[derive(Clone)]
pub struct Agent<M> { commands: UnboundedSender<Command<M>> }

impl<M: Clone + Send + Sync + 'static> Agent<M> {
    /// Starts an agent that goes on from `seed`, an already kept history.
    pub fn spawn<S, O, C>(seed: Vec<Entry<M>>, configure: C, store: S, observer: O) -> Self
    where
        S: Store<M>,
        O: Observer<M>,
        C: Configure;

    /// Puts `ask` in the inbox. Refused once the agent is closed.
    pub async fn send(&self, ask: Ask<M>) -> Result<(), AgentError>;
    /// Stops the run in flight; returns once it is settled, and whether there was one.
    pub async fn interrupt(&self) -> bool;
    /// Replaces the history with `entries`, nothing queued. Refused while busy.
    pub async fn reset(&self, entries: Vec<Entry<M>>) -> Result<(), AgentError>;
    /// Runs `f` inside the agent, between two changes.
    pub async fn inspect<R: Send + 'static>(&self, f: impl FnOnce(&View<M>) -> R + Send + 'static) -> R;
    /// Refuses whatever is sent or reset from now on, then stops the run in flight.
    pub async fn close(&self);
}
```

agent 任务是自己状态的**唯一写者**。所有输入都是命令，在这个任务里一条一条处理。没有 `emit`，没有提交请示，没有 `Report`。

### 3.2 状态

```rust
struct State<M> {
    /// From the last compaction on, notices included.
    history: Vec<Entry<M>>,
    queue: VecDeque<Ask<M>>,
    /// Busy exactly while a step is in flight.
    status: Status,
    /// Closed: no more sends or resets.
    closed: bool,
    /// The step in flight, and what it has produced so far.
    step: Option<Step>,
    partial: Partial, // answer as far as it got, tool results so far
}
```

`Status` 保持现有的 `Idle | Answering | Compacting | Interrupted | Failed(String)`。

### 3.3 run 是 agent 正在推进的一"步"

一步就是一个 effect 流，agent 在自己的 `select` 里推进它：

```rust
enum StepEvent {
    Configured(Arc<AgentConfig>),
    Delta(PromptDelta),          // folded into partial.answer, then observed
    ToolDone(ToolResult),        // pushed onto partial.results
    Done(Result<Outcome, AgentError>),
}
type Step = BoxStream<'static, StepEvent>;
```

agent 主循环：

```rust
loop {
    select! {
        Some(command) = commands.recv() => self.command(command).await,
        Some(event) = next(&mut self.step) => self.advance(event).await,
        else => break,
    }
    if self.step.is_none() { self.start_next().await; }
}
```

- 步骤有三种：**回答**（流式生成一个回答）、**工具**（按顺序执行这批工具调用）、**压缩**（流式生成摘要）。一个 run 由若干步组成，第一步之前先取配置。
- effect 和完成信号走同一个流，所以顺序天然正确：一步的所有 delta 和工具结果都先于它的 `Done` 到达。
- 每一步做完，agent 自己把结果写进历史（经过存储插槽，见第 4 节），再由一个**纯函数** `next(&State) -> Next` 决定下一步。现在 `drive` 里的流程（多条消息合并成一次请求、压缩屏障、按上下文窗口自动压缩）都收进这个函数，可以脱离 IO 单独测试。
- 取配置（`configure`）是第一步的一部分，不阻塞命令处理。从发现有活要干那一刻起，状态就是 `Answering`，所以取配置期间 `reset` 会被拒绝。

### 3.4 打断和失败在同一个任务里收尾

`interrupt` 命令到达时，agent 直接丢掉当前这一步的流，然后依次：

1. 把半截回答记成一条回答（压缩中途的摘要不算回答，丢弃）；
2. 给上一条回答里还没结果的工具调用补上"已中断"的结果，和已有的结果合成一条；
3. 记一条停下说明（`Notice::Interrupted`）；
4. 状态改为 `Interrupted`，回复 `interrupt`。

一步返回错误或 panic（流的轮询包在 `catch_unwind` 里）走同一条路径，说明换成 `Failed`。因为 `send` 也在这个任务里处理，停下的过程中插不进任何东西，**不存在收尾窗口**。

## 4. 两个插槽

### 4.1 存储插槽：确定下来的事实

```rust
pub trait Store<M>: Send + 'static {
    /// Called in order, before the change takes effect; the agent goes on
    /// once it returns.
    fn record(&mut self, change: &Change<M>) -> BoxFuture<'_, Result<(), String>>;
}

pub enum Change<M> {
    /// An entry joined the history, after the one before it.
    Appended { entry: Entry<M>, after: Option<Uuid> },
    /// The history was replaced; its last entry, if any, is the new head.
    Reset(Vec<Entry<M>>),
}

impl<M> Store<M> for () { /* keeps nothing */ }
```

**agent 的承诺**：每个确定下来的事实，都按发生顺序、恰好交给插槽一次，等插槽返回后才生效、才通知观察者。所以：

- 插槽里保存的，永远是 agent 内存记录的一个**有序前缀**；
- 写透的插槽下，两者在每次变化之后完全相同，等价于现在的"内存永远不领先于数据库"。

**交给插槽的**：取进来的用户消息、回答、工具结果、压缩摘要、停下说明、历史被替换。

**不交给插槽的**：排队、状态、delta。它们是临时的，只通知观察者。

**插槽返回错误时**：

| 变化 | agent 的处理 |
| --- | --- |
| 取进消息 | 不生效，消息留在队列里，这次 run 以 `Failed` 停下 |
| 回答、工具结果、摘要 | 不生效，这次 run 以 `Failed` 停下 |
| 停下时的剩余内容 | 跳过这条和它之后的剩余内容，停下说明和状态照常写 |
| 停下说明 | 丢掉说明，状态照常改 |
| 历史被替换（`reset`） | 不生效，`reset` 返回错误 |

这和现在的行为一致。想要别的策略的宿主，在自己的插槽实现里决定：

- **不存**：`()`。命令行和测试直接用。
- **写透**：插槽里同步写库，写完返回（ride 默认）。
- **写后**：插槽只把记录交给一个写库任务就返回；库里仍是有序前缀，只是落后一点。
- **宽松**：写库失败只记日志、返回成功，agent 不会因为数据库出问题而停下。

### 4.2 观察插槽：发生的每件事

```rust
pub trait Observer<M>: Send + 'static {
    /// Called in the agent's task, in order, for everything that happens.
    /// Must not block.
    fn observe(&self, event: &Event<M>);
}

pub enum Event<M> {
    Queued(Ask<M>),
    TookIn,
    Delta(PromptDelta),
    Recorded { entry: Entry<M>, after: Option<Uuid> },
    Status(Status),
    Reset { head: Option<Uuid> },
}
```

观察者在 agent 任务里同步调用，所以它看到的顺序就是 agent 的顺序。之所以不用"agent 自带一个 broadcast、宿主再起任务转发"，是因为多一跳就会落后：ride 的工具会把输出直接广播出去，如果"带工具调用的回答"这条记录还在转发途中，客户端就会先收到一个未知调用的输出。观察者内联以后，这条记录在工具开始执行之前就已经广播出去了。

agent crate 自带一个 `broadcast::Sender<Event<M>>` 的观察者实现，给不需要转换的宿主用。

### 4.3 以后的扩展位置

- **收件箱持久化**：给 `Store` 加 `fn queued(&mut self, ask: &Ask<M>)` 和 `fn took_in(&mut self)`，默认什么都不做。
- **写库超时**：由插槽实现自己加。agent 不做超时，因为超时后怎么办（重试、放弃、停下）是业务决定的。

## 5. 条目与宿主元数据

```rust
pub struct Entry<M> {
    pub id: Uuid,              // minted by the agent, v7
    pub at: DateTime<Utc>,
    pub body: Body,
    /// The host's own, carried as is: ride's SenderInfo.
    pub meta: Option<M>,
}

/// Moved from ride's `agent_runtime::prompt::Prompt`, serde unchanged.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    Provider(Prompt),
    Compaction(Compaction),
    Notice(Notice),
}
```

- `Body` 和 ride 的 `Prompt` 枚举形状相同，`Compaction`、`Notice` 从 ride 搬进 agent crate，serde 格式不变，所以记录格式不需要迁移。ride 仍保留自己的 `Prompt` 枚举作为记录的类型，和 `Body` 一一互转。
- `Entry` 和一条对话记录一一对应，以 JSON 存在该 agent/save 的 Loro 文档里：`id`、`created_at = at`、`sender = meta`、`entry = body`，`parent_id` 就是 `Change::Appended` 里的 `after`。
- 模型读到的内容由配置里的渲染函数生成：

  ```rust
  pub struct AgentConfig {
      // ...existing fields
      /// What the model reads of an entry; `None` for what it never reads.
      pub render: fn(&Entry<M>) -> Option<Prompt>,
  }
  ```

  ride 的渲染函数就是现在的 `From<&prompts::Model> for Option<ride_ai::Prompt>`：用户消息前加发送者那一行，摘要当作用户消息，说明不读。历史里保存原始内容加元数据，**`split_sender` 可以删掉**。
- `AgentConfig` 因此带上类型参数 `M`。

## 6. 业务语义（保持不变）

1. 消息按到达顺序取进。连续的多条消息合并进一次请求。
2. 压缩排在收件箱里，等它前面的消息都回答完才执行；历史为空时跳过。
3. 已知上下文窗口时，请求加上预留的输出长度达到窗口，就自动压缩。
4. 打断和失败都只停下处理，**不动队列**。停下以后再来一条 `send`，agent 恢复为 `Idle`，从队列最早的一条继续。
5. `reset`（rewind）在忙时拒绝；成功后历史被替换、队列清空、状态回到 `Idle`，欠着的工具结果补齐。
6. 每个 run 开始时取一次配置；取不到配置，这次 run 以 `Failed` 停下。
7. 工具调用按顺序执行。

## 7. ride 怎么接入

| 现在 | 改成 |
| --- | --- |
| `journal.rs`（锁、`Held`、`write`） | 改写为两个插槽的实现 |
| `Report`、`AgentEvent`、`AgentState::emit`、`ride_ai::StreamingPrompt` | 删除 |
| `prompt.rs` 的 `Compaction`/`Notice` | 搬到 agent crate；`Prompt` 留在 ride，与 `Body` 互转 |
| `split_sender` | 删除 |
| — | `Journal: Store<SenderInfo>`（`journal.rs`） |
| — | `Watchers: Observer<SenderInfo>`（`journal.rs`） |

**`Journal`（存储插槽）**

- `Appended { entry, after }`：插入一行（`parent_id = after`），把 head 改成 `entry.id`。不再每次先读一遍 head。
- `Reset(entries)`：把 head 改成最后一条的 id，没有条目就改成空。
- 失败原样返回，由 agent 按 4.1 的表处理。

**`Watchers`（观察插槽）**

把 `Event` 翻译成 `AgentRuntimeEvent` 发到 ride 现有的 broadcast：`Recorded` 直接由 `entry` 和 `after` 构造出 `prompts::Model`，不查库；`Reset { head }` 翻译成 `HeadMoved`。状态变化时同时通知 `changes`。工具输出照旧由工具直接广播。

**`AgentRuntime` 各方法**

- `open`：`history.context()` 读出条目，`Agent::spawn(seed, configure, Journal, Watchers)`。启动时欠着的工具结果，由 agent 补齐并经插槽落库。
- `send`：先检查模型配置（和现在一样），再 `agent.send(ask)`。
- `interrupt`：`agent.interrupt()`。
- `rewind(head)`：`history.parent_of(head)` 校验，用新加的 `history.context_at(head)` 读出到 `head` 为止的上下文，然后 `agent.reset(entries)`。记录不可变，所以读和重置之间 agent 即使跑了一轮也没关系，结果仍然是"head 回到 `head`"。
- `watch(limit)`：

  ```rust
  let (updates, head, inbox) = agent
      .inspect(move |view| (events.subscribe(), view.head(), view.queued()))
      .await;
  let history = self.history.page_ending_at(head, limit).await?;
  ```

  订阅和读 head 在 agent 任务里同时完成，之后的历史页按"截止到这个 head"去读。一条记录的祖先永远不变，所以这一页和之后的更新之间不漏也不重，**不需要锁**。`History` 要加一个 `page_ending_at`。
- 删除：`agent.close()`，再删行。

daemon、TUI、GUI 不需要改。

## 8. 迁移步骤

1. **agent crate 重写核心**：任务、句柄、命令、三种步骤、`next` 纯函数、两个插槽、`Body` 搬入。用 `()` 和内存插槽写测试：
   - 流式中途打断，半截回答和补齐的结果都在，停下说明在最后；
   - 停下不动队列，停下后的 `send` 让 agent 继续；
   - 忙时 `reset` 被拒绝，`reset` 清空队列；
   - 插槽在各类变化上返回错误时，行为和 4.1 的表一致；
   - 观察者看到的顺序和插槽收到的顺序一致。
2. **ride 接入**：`journal.rs` 改写为 `Journal`、`Watchers` 两个插槽实现，`AgentRuntime` 改为转发，`History` 加 `page_ending_at`、`context_at`、`set_head`。
3. **清理**：删 `split_sender`、`Report`、`AgentEvent`，更新各模块文档。

每一步结束时 `cargo check` 通过。第 1 步可以单独提交，ride 在第 2 步之前仍用旧接口的话，需要两套并存一段时间；也可以 1、2 合成一次提交。

## 9. 代价与待定问题

**代价**

- 写透插槽下，写库期间这个 agent 的命令（包括 `interrupt`）要等这一次写完，和现在相同。数据库挂住时 agent 也会挂住，需要的话由插槽加超时。
- 观察者和 `inspect` 的闭包在 agent 任务里执行，必须很快、不能阻塞。
- agent crate 的核心基本重写，ride 的 `agent_runtime` 改动也不小。

**已定**

1. 元数据用泛型 `M`。它是宿主的数据，随一条用户消息从 `Ask` 带到 `Entry`，再交给存储、观察者和渲染函数，agent 只携带不解读；回答、工具结果、停下说明的元数据为 `None`。ride 的 `M` 是 `SenderInfo`。
2. agent crate 新增 `uuid`、`chrono` 依赖，条目 id（v7）和时间由 agent 生成。
3. 提交方式不限：分两次或一次都可以。
4. 工具输出先不经过 agent，照旧由工具直接广播。
