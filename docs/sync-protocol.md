# Ride 同步与传输协议

一份会话状态源，一条单端口 HTTP(S) + `/zenoh` WebSocket 协议栈（默认监听 `http(s)://<host>:17433`），零旁路 SSE / HTTP 轮询。

## 传输层与路由

- **单端口 HTTP(S) 服务**：
  - `GET /zenoh`（WebSocket 升级）：桥接嵌入式回环 Zenoh Router，承载所有跨节点调用、流与活跃性探测。
  - `GET /blobs/{sha256}`（Bearer Token 鉴权）：下发 `.wasm` CAS 构件。
  - `GET/HEAD /mods/<ticket>/<storage_key>/*`（随机访问令牌 + 每模块严格 CSP）：直接为 Peer 端 WebView `<iframe>` 提供模块静态资源。
- **统一 AsyncAPI 3.0 斜杠通道**：通道统一使用斜杠分隔地址（如 `agent/events/stream`、`peer/stream`、`peer/rpc`、`provider/rpc`、`kernel/modules`、`kernel/host/*`），由 Zenoh Router 原生做段级 `*` / `**` 通配路由。
- **单一节点 Queryable + `WireQueryMode`**：每节点只挂一个总线 Queryable，通过 attachment 中的 `mode` 字段区分语义：
  - `unary`：请求-应答。
  - `stream`：服务端多帧流式回复（首帧 `[STREAM_TAG_OPEN, ...responder_id]`，后续每帧 `[STREAM_TAG_CHUNK, ...payload]`）。
  - `gather`：并行收集多个订阅者结果。
- **认证与活跃性**：Peer 端通过 Zenoh 原生 `auth_usrpwd` 完成认证；依赖原生 Zenoh session liveliness token 与传输层 keepalive / 自动重试退避；不设 HTTP `/ping` 或手动 sweeper。

## 会话同步流（`request_stream`）

1. **Agent -> Peer 同步**（`agent/events/stream` + `agent/events/page`）：
   - `ride-std-peer` 打开流时携带本地 SQLite 副本的 `(epoch, seq)`。
   - 服务端发送初始快照/补丁并持续推送 `AgentEvent` 增量；若 `epoch` 不一致或出现序号断层，Peer 端立即重同步。
   - 视图层需要的历史行通过 `agent/events/page` 按视口索引按需分页拉取，避免全量解码。
2. **Peer -> UI 实时流**（`peer/stream`）：
   - `ride-std-peer` 在连接建立时依次推送初始 `agents`、`models`、`commands`、`chrome`、`conversation_step`（`step: "Whole"`）帧。
   - 高频流式增量按 20ms `BATCH_WINDOW` 合并为 `ConversationMove`（`"Whole"` | `"Live"` | `{ "Rows": { "listing": ..., "changed": [...] } }`），UI（Web `@ride/std-ui` 与 TUI `ride-std-chat`）共享 `ride-std-peer/wit/peer.wit` 契约类型，只刷新被点名的行和末尾活跃行。
3. **通道维度 ACL 与契约校验**：
   - 通道权限完全由该通道 Authority 侧在 `module.json` 的 `asyncapi` 中声明：`x-default-permissions: "allow" | "approve" | "reject"`（默认 `"reject"`）与 `x-allow-list: ["<canonical-module-id>", ...]`。
   - `x-mode` 与 `x-locality` 声明在 `operations.<op>` 上；payload JSON Schema 与二进制 `x-max-bytes` 在挂载时预编译并由内核强制校验。
   - 宿主非消息队列能力统一暴露为内核虚拟通道（`kernel/host/fs`、`kernel/host/exec`、`kernel/host/env`、`kernel/clipboard/read`、`kernel/clipboard/write`）。
