# Ride 同步与传输协议

一份会话状态源，一条纯 Zenoh 协议栈（默认监听 `tcp/<host>:17433`），零内部 HTTP / WebSocket。

## 传输层与路由

- **统一 Key Expression**：每个模块通道 `<origin>#<path>` 编码为 `<base64url(origin)>/<path>`，由 Zenoh Router 原生做段级 `*` / `**` 通配路由。
- **单一节点 Queryable + `WireQueryMode`**：每节点只挂一个总线 Queryable，通过 attachment 中的 `mode` 字段区分语义：
  - `unary`：请求-应答（如 `ghcr.io/sheason2019/ride-api/client#rpc`、`ghcr.io/sheason2019/ride-api/provider#rpc`、`host/kernel#modules`）。
  - `stream`：服务端多帧流式回复（首帧 `[STREAM_TAG_OPEN, ...responder_id]`，后续每帧 `[STREAM_TAG_CHUNK, ...payload]`，经 `BusCipher` AEAD 封装）。
  - `gather`：中心节点并行收集多个订阅者结果。
- **认证与加密**：客户端通过 `ride/v1/auth` 完成 `Probe` / `Challenge` / `Token` / `Open` 握手获取会话 `BusCipher`；所有总线载荷与流帧均经 AEAD 密封。
- **活跃性与重连**：依赖原生 Zenoh session liveliness token 与传输层 keepalive / 自动重试退避；不设 HTTP `/ping` 或手动 sweeper。

## 会话同步流（`request_stream`）

1. **Agent -> Client 同步**（`ghcr.io/sheason2019/ride-api/agent#events/stream` + `ghcr.io/sheason2019/ride-api/agent#events/page`）：
   - `ride-std-client` 打开流时携带本地 SQLite 副本的 `(epoch, seq)`。
   - 服务端发送初始快照/补丁并持续推送 `AgentEvent` 增量；若 `epoch` 不一致或出现序号断层，客户端立即重同步。
   - 视图层需要的历史行通过 `events/page` 按视口索引按需分页拉取，避免全量解码。
2. **Client -> UI 实时流**（`ghcr.io/sheason2019/ride-api/client#stream`）：
   - `ride-std-client` 在连接建立时依次推送初始 `agents`、`models`、`commands`、`chrome`、`conversation_step`（`step: "Whole"`）帧。
   - 高频流式增量按 20ms `BATCH_WINDOW` 合并为 `ConversationMove`（`"Whole"` | `"Live"` | `{ "Rows": { "listing": ..., "changed": [...] } }`），UI（Web `@ride/std-ui` 与 TUI `ride-std-chat`）共享 `ride-std-client/wit/client.wit` 契约类型，只刷新被点名的行和末尾活跃行。
3. **语义化通道与权限**：
   - 已彻底移除 `host/kernel#module/rpc` 复用通道。
   - 显式指定 `target` 的调用（`rpc` / `stream`）统一校验 `rpc:<target>` / `stream:<target>` 能力（支持 `self`、`*`、`<module_id>`、`interface:<url>`）；未声明或非活跃调用方返回 `KernelError::Forbidden`（`code: "forbidden"`, `status: 403`）。
