# Ride 同步协议

一份文档，一条连接，两个方向。没有命令，没有应答，没有重试。

## 形态

一条 WebSocket，一条 agent 的会话。连上时带一个版本；之后两边都只做一件事：
**把自己知道的、对方不知道的 op 发过去。**

```jsonc
// 服务端 → 客户端
{"type": "update", "update": "<base64 loro update>"}
{"type": "live",   "update": "<base64 astore all>"}
{"type": "ready",  "vv": "<base64url json>"}   // 打开时最后一帧，带服务端版本

// 客户端 → 服务端
{"type": "update", "update": "<base64 loro update>"}
{"type": "live",   "update": "<base64 astore all>"}
```

三种帧，两种载荷。`ready` 是唯一一句"到此为止"。

连接：`GET /api/agents/{id}/socket?vv=<base64url json>`

- 带 `vv`：服务端发 `export(updates_since(vv))`，客户端缺什么补什么
- 不带 `vv`：服务端发整份 snapshot（客户端第一次打开）

`vv` 不是本 doc 走过的版本也没关系。Loro 的 `export(updates(&vv))` 会把能给的
都给出来 —— 那是整个历史，不是错误。没有"落后检测"，没有"整档重讲"。

## 为什么够了

文档本身就是唯一的真相源。客户端写一条消息，是往文档里 append 一个 op；它立刻
在自己那份里生效，然后把 op 发出去。服务端 `import` 之后，两端是同一份文档。

没人需要问"我的消息被接受了吗"。文档里有它，就是接受了。

没人需要问"服务端现在什么状态"。`live` 帧带着 astore，status 就在里面。

## 一致性

- **并发写**：Loro 的 CRDT merge。同一个 list 上的两次 append 都有它们的位置，
  不会丢。
- **同一个视野**：谁后写谁赢（LWW），由 Loro 自己按 Lamport 时钟决定。
- **重连**：两端各带自己的 `vv`，各自算差集。断线一天也只收缺的那段。

## 不收的东西

- **不用应用层 ping/pong 帧**。保活交给 WebSocket 协议层的 Ping —— 一次
  长思考可以几十秒没有一帧，NAT 会把这个静默当死连接。协议层的 Ping 不占
  载荷、不进 JSON，正好是干这个的。
- **没有 seq / ack / retry**。TCP 管这些。
- **没有整档重放**。`export(updates_since)` 在 vv 太旧时自然退化成整个历史，
  不需要额外分支。
- **没有 `HeadMoved` 断流**。它原本是 rewind 的产物；现在 rewind 已删，
  文档不会再被截短，历史只增不减，断流没有意义。事件本身留着，因为它还
  负责在重置时清掉 astore 里的 tool 状态。

## 谁驱动

两端都订阅自己文档的变更，变了就发。

```rust
doc.subscribe_root(Arc::new(move |event| {
    // 只有本地写要发出去；import 进来的 op 是对方给的，发回去就是回声。
    if event.triggered_by == EventTriggerKind::Local {
        let update = doc.export(ExportMode::updates(&last_sent));
        queue(update);
    }
}))
```

`EventTriggerKind` 分 `Local` / `Import` / `Checkout`。这一条判断就是全部的
防回环逻辑——不需要 seq，不需要 ack，不需要“这条是不是我自己发的”。

攒一小段（16ms）再发一帧，因为一个回答是一 token 一次写，而一 token 一帧
就是一次回答几千个 socket 写。这是唯一的合并点。

## 补得回来的写

两边都跟着自己的 vv 走，所以没有“谁落后”这回事：

- 客户端连上带 `vv`，服务端 `export(updates_since(vv))`，客户端补上缺的。
- `ready` 帧带上服务端自己的 `vv`。客户端拿到后发现比自己旧，就把
  `export(updates_since(server_vv))` 发过去。

服务端重启丢了未落盘的写，客户端那份就补回去。**同一个机制，反方向**——
一个 `ready` 里带的 vv 就够，不需要 `Behind` 那种专门的帧。

## 打开时

```jsonc
// 服务端，连上后依次发：
{"type": "live",   "update": "..."}              // astore 全量，先给状态
{"type": "update", "update": "..."}              // 差集，或整份
{"type": "ready",  "vv": "<base64url json>"}     // 之后都只是增量
```

先 `live` 再文档：屏幕可以先画出"正在回答"的样子，再等历史补上。

## 需要保留的边界

- **单 agent 单连接**：一条流只带一个会话的文档。多开就多条连接。
- **服务端在 import 之后 `consume_inbox`**：文档变了，运行时才知道要取消息。
  这是文档与运行时的唯一耦合点。
