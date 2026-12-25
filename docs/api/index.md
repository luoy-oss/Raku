# API 参考

本节提供 luo9_bot 的 API 参考文档。

## 目录

- [WebUI API](/api/webui) — HTTP API 端点
- [事件类型](/api/events) — OneBot v11 事件定义

## 快速参考

### WebUI API

全部端点、方法与请求/响应格式见 [WebUI API](/api/webui)，本文不再维护第二份可能不完整的端点表。

### 事件类型

总线载荷顶层键（详见 [事件类型](/api/events)）：

| 顶层键 | 总线 topic | 说明 |
|---|---|---|
| `Message` | `luo9_message` | 消息事件 |
| `Notice` | `luo9_notice` | 通知事件 |
| `Request` | `luo9_request` | 请求事件 |
| `MetaEvent` | `luo9_meta_event` | 元事件 |
