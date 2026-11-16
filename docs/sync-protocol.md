# Ride 同步协议

一份文档，一条连接，两个方向。没有命令，没有应答，没有重试。

## 形态

一条 WebSocket，一条 agent 的会话。连上时带一个版本；之后两边都只做一件事：
**把自己知道的、对方不知道的 op 发过去。**

```jsonc
// 服务端 → 客户端
{"type": "live",   "update": "<base64 astore all>"}
{"type": "update", "update": "<base64 loro update>"}
{"type": "ready",  "vv": "<base64url json>"}   // 打开时最后一帧，带服务端版本

// 客户端 → 服务端
{"type": "update", "update": "<base64 loro update>"}
```

连接：`GET /api/agents/{id}/events?vv=<base64url json>`

- 带 `vv`：服务端发 `updates_since(vv)`（大差集按分片切开），客户端缺什么补什么
- 不带 `vv`：服务端发整份 snapshot（客户端第一次打开，或一次应用失败后的重读）
  - 客户端手上留着的副本就是它的版本：打开对话时先读磁盘缓存，把副本的
    `version_now` 作为 `vv` 传上去，缓存不比服务端旧时只补差集。
- `ready` 帧带上服务端自己的 `vv`；客户端拿到后把 `delta_since(server_vv)` 推回去，
  服务端重启丢失的窗口或新建会话在打开流前写入的首条消息均由此收敛。
