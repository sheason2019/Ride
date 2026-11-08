# Ride 同步协议

一份文档，三个请求，一个方向。

## 形态

| 去哪 | 什么 | 什么时候 |
| --- | --- | --- |
| `GET /api/agents/{id}/events?vv=` | SSE：`live`、`update`、`full` | 一直开着 |
| `GET /api/agents/{id}/doc` | 文档字节 | 客户端无副本或版本无交集时 |
| `PUT /api/agents/{id}/doc` | 文档字节（增量） | 客户端本地有未送达写入时 |

```jsonc
{"type": "live",   "update": "<base64 astore all>"}      // 状态变了，全量
{"type": "update", "update": "<base64 loro>", "more": false} // 文档增量分片
{"type": "full"}                                         // 客户端需要拉整档
```

## 收敛

客户端持有一份副本，副本自带 `vv`，同时记录已知服务端持有的 `server_vv`：

- 连接流时带上自己的 `?vv=`：
  - 若服务端包含该版本，直接通过 `update` 帧下发差集分片（每片不超过 256 KiB）。
  - 若客户端无版本或服务端不包含该版本，下发 `full`，客户端走 `GET doc` 拉取整档后再推回本地增量。
- 运行期间：
  - 服务端文档变动（含自身产生与其他客户端推入）在流任务内按 16ms 窗口合并后通过 `update` 帧直接推送给客户端，客户端无需再发 `GET`。
  - 客户端本地写入通过 `PUT doc` 推送 `server_vv` 之后的增量（`delta_since`），`syncing` 门控保证同一时刻只有一轮推送在飞。

