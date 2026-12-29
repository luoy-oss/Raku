# NapCat / OneBot 消息覆盖说明

## 目标与兼容策略

宿主不丢弃 NapCat 协议里的数据，但也不再维护一份"平行"的 JSON 段数组：

| 字段 | 位置 | 语义 |
|---|---|---|
| `message` | `Message` | CQ 原文（`raw_message`）。既有按 CQ 码解析的插件行为不变 |
| `segments` | `Message` | 结构化消息段 `Vec<luo9_sdk::segment::Segment>`：`kind` + `data: Value` + `#[serde(flatten)] extra`。未知段类型与未知参数原样保留 |
| `raw_event` | `Message` / `Notice` / `Request` / `MetaEvent` | 完整原始事件，尚未建模的字段（含 `message` 数组原文）都能读到 |

两条来源都成段：宿主收到 `message` 数组时按 `Segment` 反序列化，收到字符串时用
`luo9_sdk::segment::from_cq` 反解；`message` 字段统一是重新拼接的 CQ 原文。
已识别的便利字段（`message_id`、`sender`、`notice_type`、`honor_type`……）继续提供。

与 `feat/napcat-full-coverage-20261010` 的差异：该分支用
`message_segments: Vec<serde_json::Value>` 承载段。同一份数据在 Rust 线已经是强类型
`Vec<Segment>`（未知字段经 `flatten` 保留），所以整合时保留强类型字段，没有引入第二份
平行数组——否则每消息都要多存一遍 JSON。

## 覆盖分层

| 优先级 | 覆盖目标 | 宿主侧策略 |
| --- | --- | --- |
| P0 | 文本、@、回复、图片、语音、视频、文件等常见段；私聊/群聊基础字段 | `segments` 强类型解析，`message` 保留 CQ 原文 |
| P1 | 混合段、合并转发、JSON/XML 卡片、段附加数据 | `Segment.data` 是任意 JSON，`extra` 收下未知参数 |
| P2 | NapCat 扩展段、通知/请求扩展字段 | `raw_event` 保留完整事件，已识别字段照旧 |
| P3 | 未来新增的段类型与事件字段 | 不要求宿主先升级模型即可经 `segments[].kind` / `raw_event` 读取 |

## 插件消费示例

```rust
// 旧写法：CQ 原文，按字符串解析
let cq = &message.message;

// 新写法：结构化段。不要假设 kind 只包含已知枚举
for segment in &message.segments {
    match segment.kind.as_str() {
        "image" => { /* segment.data["url"] 可能不存在，NapCat 版本而异 */ }
        other => { /* 未知段也能原样拿到 data 与 extra */ }
    }
}

// 未建模的事件字段
let future = message.raw_event.get("future_napcat_field");
```

注意：`luo9_sdk` 的 `payload::MessagePayload` 目前只反序列化它认识的字段，
`raw_event` 不在其中。需要原始事件的插件应直接解析总线 JSON，或等 SDK 跟进。

## 验证清单

- [x] 字符串数字字段兼容解析：消息/通知/请求/元事件的 id 与时间字段统一走 `utils::number`（`unsigned_id` / `signed_id`）。
- [x] 好友戳一戳与群内戳一戳按 `group_id` 区分（`FriendPoke` / `Poke`）。
- [x] 缺少结构化 `message` 数组时退化为 CQ 段。
- [x] 任意/未知段与嵌套字段保留（`segments` + `raw_event`）。
- [x] 原始事件在 message / notice / request / meta 四种事件上都保留。
- [ ] 真实 NapCat WebSocket 样本联调：图片、语音、视频、文件、合并转发、JSON/XML 卡片、扩展通知。
- [ ] SDK 侧跟进：`MessagePayload` 暴露 `raw_event`，并为强类型段补文档。

## 本地质量基线

仓库已移除自动 CI 检查工作流（`.github/workflows/ci.yml`），保留 `.github/workflows/build.yml` 与 `.github/workflows/publish.yml` 用于发布；提交前在本地执行
`cargo fmt --check` + `cargo clippy --all-targets -- -D warnings` + `cargo test`，
只跑默认 feature（嵌入式运行时依赖按需在本地开）。

基线清理记录：2026-12-29 重新执行 `cargo fmt --check` + `cargo clippy --all-targets -- -D warnings` + `cargo test`，并修掉此前残留的格式差异与三处 clippy 报错；后续提交保持这三项在本地全绿。
