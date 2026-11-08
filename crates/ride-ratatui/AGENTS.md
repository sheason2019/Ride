# TUI 维护约定

这个 crate 直接用 ratatui 画界面，没有自己的 UI 框架。维护它只需要理解三个概念：
**路由**、**组件**、**Outcome**。

## 路由：现在谁拥有屏幕和键盘

`focus.rs` 里的 `Focus` 是唯一的路由表，`focus_of(app)` 是唯一计算它的地方。
绘制（`ui::draw`）和按键分发（`focus::route`）都对 `focus_of(app)` 做**穷尽的 `match`，不写 `_ =>`**。
这样新增一个路由时，编译器会逼你把画和按键两边都补上。

| `Focus` | 画在哪 | 按键交给 | 组件模块 |
| --- | --- | --- | --- |
| `Disconnected` | 全屏 | `Disconnected::handle_key` | `disconnected.rs` |
| `AgentPicker` | 全屏 | `AgentPicker::handle_key` | `agent_picker/` |
| `NarratorPicker` | 全屏 | `NarratorPicker::handle_key` | `narrator_picker.rs` |
| `ModelSelector` | 聊天布局，占输入框的位置 | `ModelSelector::handle_key` | `model_selector.rs` |
| `Ask` | 聊天布局，占输入框的位置 | `AskPanel::handle_key` | `ask.rs` |
| `Editor` | 聊天布局 | `Composer::handle_key` | `composer/` |

聊天布局（`ui.rs`）自上而下：消息区 `chat/`、`inbox.rs`、输入框位（`Composer`、`AskPanel` 或 `ModelSelector`）、
`status_bar.rs`。全屏页面由 `AppMode`（在 `focus.rs`）决定。浮层的优先级只写在 `focus_of` 里。
Ctrl+C 退出写在 `focus::route` 的最前面，对所有路由生效。
Agent / Narrator 选择框通过 Tab 切换；当前会话由 `SessionInfo` 区分类型，Story 创作与开始游玩暂不提供。
打开一个 Narrator 存档即进入它的会话。

## 组件：一个模块，一个主类型

一个组件就是一个按主类型命名的模块，状态、按键、绘制和测试都放在这一个地方：

```rust
pub struct ModelSelector { /* 私有字段 */ }

impl ModelSelector {
    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome { .. }
    pub fn render(&self, frame: &mut Frame, area: Rect) { .. }
    pub fn height(&self) -> u16 { .. }   // 需要布局给它留高度时才有
}
```

- **聊天流里的行**写成 `fn lines(.., width: usize) -> Vec<Line<'static>>`，由 `chat::HistoryList` 拼进滚动缓冲区。
  固定区域写成 `render(&self, frame, area)`。没有第三种形式。
- **组件看不到 `App`**：不 import `crate::app`、`DaemonClient`、`bus`。
  需要外部事实就加参数（例如 `Composer::handle_key(key, busy: bool)`）。
  只有 `app.rs`、`ui.rs`、`focus.rs` 能读 `App`。
- **组件只改自己的状态**。要影响别处（请求 daemon、切换 agent、切换页面、显示错误）就返回一个 `Outcome`。
- 新组件的字段私有，对外只暴露行为方法。
- 模块超过约 400 行时，把次要类型拆成子模块，按它的类型命名（例如 `agent_picker/agent_row.rs`）。
  不建 `utils`、`common`、`helpers`、`widgets` 之类的模块。

## Outcome：组件向上说话的唯一方式

`focus::Outcome` 是组件能产生的全部意图。`app.rs` 对它做穷尽的 `match` 并执行副作用；
所有副作用都在那里，别处没有。`Outcome::Continue` 表示「我处理完了，没有别的事」。

## 聊天列表（`chat::HistoryList`）的性能铁律

`HistoryList` 与 Flutter 端一样，使用**按 `index` 视口按需加载 + 有状态槽位（`PlaceSlot`）**：

1. **严禁全量遍历 `0..total`**：
   - 会话可能有数千条记录。`rebuild_viewport` 只能从末尾（贴底跟随模式）或当前滚动锚点 `anchor_row` 出发，按 `index` 按需解码和渲染填满当前视口高度（`viewport_height`）所需的行。未进入视口的早期 `index` 保持 `None`，绝不提前从 Loro 解码或跑 Markdown。
2. **有状态保存解码数据与渲染结果，严禁搞每帧 Hash 缓存**：
   - 每个已加载的 `PlaceSlot` 直接持有解码后的 `(prompts::Model, Vec<ToolResult>)` 和渲染后的 `RenderedRow`（内部为 `Arc<[Line<'static>]>`）。
   - 已完结的历史行（`is_settled()`）在后续帧中**既不重新读取 Loro，也不重新计算 Markdown**。
   - **不要发明 `answer_version` / `hash_version` 之类的每帧哈希探测机制**。只有三种情况会使已完结行的 `rendered` 失效：终端宽度变化、Story 模式切换、用户点击折叠/展开了该行的 Thinking 或 Tool 卡片（`invalidate_id`）。
3. **绘制阶段零拷贝**：
   - `ui::draw_messages` 通过 `HistoryList::for_each_visible_line` 二分定位当前视口行并直接写入 Ratatui 的 `Frame::buffer_mut()`，不要在每帧把所有行的 `Line` 克隆拼接成大 `Vec`。

## 共享的东西

- `text.rs`：宽度、折行（`wrap_chunks`）、拼行的小函数（`wrapped`、`blank_line`）。
- `theme.rs`：只放颜色和 `MarkdownTheme`。
- `markdown.rs`：markdown 转 `Vec<Line>`。

凡是高度由 `wrap_chunks` 预先算出的内容，渲染时也用 `wrap_chunks` 切行，**不要用 `Paragraph::wrap`**。

## 常见改动的固定步骤

**给现有组件加一个按键**
1. 只改这个组件的 `handle_key`。
2. 如果需要影响组件以外的东西：在 `Outcome` 加一个变体，然后在 `app.rs` 的 `match` 里处理（编译器会指出位置）。
3. 在组件模块里加测试：构造组件，调 `handle_key`，断言状态和返回的 `Outcome`。

**在聊天布局里加一个浮层**（像模型选择器那样）
1. 新建 `xxx.rs`，主类型 `Xxx`，带 `handle_key`、`render`、`height`、`open` / `close`。
2. `App` 加字段 `xxx: Xxx`。
3. `Focus` 加变体，在 `focus_of` 里按优先级插入。
4. 分别补上 `focus::route` 和 `ui::draw` 新增的 `match` 分支（编译器会指出）。
5. 打开它的入口是一个 `Outcome`（例如 `OpenXxx`），在 `app.rs` 里执行 `app.xxx.open(..)`。
6. 测试：`focus_of` 的优先级，以及组件自身的按键和绘制。

**加一个全屏页面**：同上，另外给 `AppMode` 加变体。离开时返回 `Outcome::LeavePicker(AppMode::Chat)`。

**加一种聊天行或内容块**
1. 在 `ride_daemon::view::row` 中把记录加工为 `ChatRow` / `ChatPart`（视图语义统一在 `ride-daemon/src/view.rs` 决定，不在客户端各自猜）。
2. 新建或更新 `chat/xxx.rs`，提供 `lines(.., width) -> Vec<Line<'static>>`。
3. 在 `history_list.rs` 的 `row_lines` / `answer_lines` 中加分支。

**改一个组件的样子**：只改它的 `render` / `lines`，以及 `theme.rs` 里的颜色。

## 验证

`cargo fmt`、`cargo check -p ride-ratatui --all-targets`、`cargo clippy -p ride-ratatui --all-targets`。
仓库规则默认不跑测试，用户授权后才跑 `cargo test -p ride-ratatui`。
