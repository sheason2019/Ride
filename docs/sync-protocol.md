# Ride 同步协议

一份文档，一条连接，两个方向。协议层没有请求应答，也没有重试——只有「把自己知道的、
对方不知道的 op 发过去」；断线由连接层自动重拨。

## 形态

一条 WebSocket，一条 agent 的会话，连在 `GET /api/agents/{id}/events`。socket 上每个帧
都套一层信封，`value` 是下面那几种帧的 JSON 文本：

```jsonc
{"channel": "agent-events", "source": "<connect uid>", "value": "<帧的 JSON 文本>"}
```

订阅本身也是一帧，`value` 说订哪个 agent、带什么版本：

```jsonc
{"id": "<agent id>", "query": "vv=<base64url json>&chunks=1&ack=1"}
```

## 帧

```jsonc
// 服务端 → 客户端
{"type": "update",       "update": "<base64 loro update>"}
{"type": "update_start", "id": "<update id>", "total": 12345678}  // 字节数
{"type": "update_chunk", "id": "<update id>", "offset": 0, "update": "<base64 片>"}  // 从第几字节起
{"type": "update_end",   "id": "<update id>"}
{"type": "ready",        "vv": "<base64url json>"}   // 打开时最后一帧，带服务端版本
{"type": "error",        "failure": {"code": "…", "message": "…", "status": 503}}

// 客户端 → 服务端
{"type": "update",     "update": "<base64 loro update>"}
{"type": "update_ack", "id": "<update id>", "offset": 262144}  // 已拼装到的字节偏移
```

- 带 `vv`：服务端发 `updates_since(vv)`，客户端缺什么补什么
- 不带 `vv`：服务端发整份 snapshot（客户端第一次打开，或一次应用失败后的重读）
  - 客户端手上留着的副本就是它的版本：打开对话时先读磁盘缓存，把副本的
    `version_now` 作为 `vv` 传上去，缓存不比服务端旧时只补差集。
- 带 `chunks=1`：超过 256KB 的一次更新以 `update_start` / 若干 `update_chunk` /
  `update_end` 过来，一片一段字节，`offset` 说它从哪个字节开始。乱序或重复的片被拒绝。
- 带 `ack=1`（与 `chunks=1` 配合）：客户端每拼装完一片回一条 `update_ack` 报出当前已收
  字节偏移，服务端将未确认在途字节数控制在滑动窗口（8 片 / 2 MiB）内，避免大快照突发灌满
  socket 出站队列或撑爆客户端接收内存。
- 丢在半路：重拨时带 `&update=<id>&offset=<已收到的字节>`，从断处续；服务端拿不出那批
  字节就换一个新 `id`，客户端从头来，不会把两份文档缝在一起。
- `ready` 帧带上服务端自己的 `vv`；客户端拿到后把 `delta_since(server_vv)` 推回去，
  服务端重启丢失的窗口或新建会话在打开流前写入的首条消息均由此收敛。
- `error` 是一次拒绝，不是一次应答：流开不起来，或者 daemon 模块被换掉（`stream_gone`），
  后者让客户端立刻按自己持有的版本重开。
