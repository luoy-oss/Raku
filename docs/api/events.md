# 事件类型

luo9_bot 全量适配 Napcat OneBot v11 协议。宿主把事件解析为强类型结构，再以 `PluginData` 包装发布到总线（见 `src/plugin/data.rs` 与 `src/plugin/dispatch.rs`）。总线载荷的顶层键是事件类型名，而不是 `PostType`：

| 顶层键 | 总线 topic | 说明 |
|---|---|---|
| `{"Message": {...}}` | `luo9_message` | 消息事件 |
| `{"Notice": {...}}` | `luo9_notice` | 通知事件 |
| `{"Request": {...}}` | `luo9_request` | 请求事件 |
| `{"MetaEvent": {...}}` | `luo9_meta_event` | 元事件 |

SDK 通过 `BusPayload::parse()` 反序列化，见 [Payload 载荷格式](/sdk/payload)。

## 消息事件

```json
{
  "Message": {
    "time": 1714500000,
    "self_id": 987654,
    "post_type": "message",
    "message_type": "group",
    "sub_type": "normal",
    "message_id": 12345,
    "message_seq": 12345,
    "real_id": 12345,
    "real_seq": "12345",
    "user_id": 123456,
    "group_id": 789012,
    "message": "你好",
    "font": 0,
    "sender": {
      "user_id": 123456,
      "nickname": "测试用户",
      "card": "",
      "sex": "unknown",
      "age": 0,
      "area": "",
      "level": "",
      "role": "member",
      "title": ""
    },
    "anonymous": null,
    "message_format": "array",
    "segments": [
      { "type": "text", "data": { "text": "你好" } }
    ],
    "signed_message_id": 12345,
    "target_id": null,
    "raw_event": {
      "time": 1714500000,
      "self_id": 987654,
      "post_type": "message",
      "message_type": "group",
      "sub_type": "normal",
      "message_id": 12345,
      "user_id": 123456,
      "group_id": 789012,
      "message": [
        { "type": "text", "data": { "text": "你好" } }
      ]
    }
  }
}
```

`message` 是 CQ 码原文（由 `segments` 重新拼出，或直接取字符串消息），结构化消息段在 `segments`，未建模的字段都保留在 `raw_event` 中；结构体本身没有 `raw_message` 字段。消息段与 CQ 码的完整覆盖见 [NapCat 消息覆盖说明](/napcat-message-coverage)。

### 子类型

| 值 | 说明 |
|---|---|
| `friend` | 好友消息 |
| `normal` | 普通群消息 |
| `anonymous` | 匿名消息 |
| `group_self` | 自己发送 |

## 通知事件

```json
{
  "Notice": {
    "time": 1714500000,
    "self_id": 987654,
    "post_type": "notice",
    "notice_type": "group_increase",
    "sub_type": "approve",
    "user_id": 123456,
    "group_id": 789012,
    "operator_id": 10001,
    "target_id": null,
    "message_id": null,
    "file": null,
    "duration": null,
    "card_new": null,
    "card_old": null,
    "honor_type": null,
    "title": null,
    "flag": null,
    "comment": null,
    "raw_event": {
      "post_type": "notice",
      "notice_type": "group_increase",
      "sub_type": "approve",
      "user_id": 123456,
      "group_id": 789012
    }
  }
}
```

### NoticeType

| 类型 | 触发场景 | 关键字段 |
|---|---|---|
| `friend_add` | 好友添加 | `user_id` |
| `friend_recall` | 好友撤回 | `user_id`, `message_id` |
| `friend_poke` | 好友戳一戳（`notify` + `poke` 且无 `group_id` → `NoticeType::FriendPoke`；带 `group_id` 归 `poke`） | `user_id`, `target_id` |
| `group_admin` | 管理员变动 | `group_id`, `user_id`, `sub_type`(Set/Unset) |
| `group_ban` | 群禁言 | `group_id`, `user_id`, `operator_id`, `duration`, `sub_type`(Ban/LiftBan/Unban) |
| `group_increase` | 成员增加 | `group_id`, `user_id`, `operator_id`, `sub_type`(Approve/Invite/Add) |
| `group_decrease` | 成员减少 | `group_id`, `user_id`, `operator_id`, `sub_type`(Leave/Kick/KickMe) |
| `group_card` | 名片修改 | `group_id`, `user_id`, `card_new`, `card_old` |
| `group_recall` | 群消息撤回 | `group_id`, `user_id`, `operator_id`, `message_id` |
| `group_upload` | 文件上传 | `group_id`, `user_id`, `file` |
| `group_title` | 头衔变更 | `group_id`, `user_id`, `title` |
| `honor` | 荣誉变更 | `group_id`, `user_id`, `honor_type`(Talkative/Performer/Emotion) |
| `essence` | 精华消息 | `group_id`, `user_id`, `message_id` |
| `poke` | 戳一戳（群内） | `group_id`, `user_id`, `target_id` |
| `lucky_king` | 运气王 | `group_id`, `user_id`, `target_id` |
| `group_msg_emoji_like` | 表情回应（NapCat 扩展） | `group_id`, `user_id`, `message_id` |
| `notify` | 其他通知（未归入 `poke`/`lucky_king`/`honor`/`title` 的 notify，由 `sub_type` 区分） | 按 `sub_type` 读取对应字段 |
| `unknown` | 未识别的通知类型 | `raw_event` 保留原始事件 |

消息、通知、请求、元事件里的数字字段（`user_id`、`group_id`、`message_id`、`time`、`self_id` 等）统一兼容 JSON 数字与十进制字符串两种写法，字符串不会被静默解析成 0。

## 请求事件

```json
{
  "Request": {
    "time": 1714500000,
    "self_id": 987654,
    "post_type": "request",
    "request_type": "friend",
    "sub_type": "unknown",
    "user_id": 123456,
    "group_id": null,
    "comment": "加个好友",
    "flag": "abc123",
    "raw_event": {
      "post_type": "request",
      "request_type": "friend",
      "user_id": 123456
    }
  }
}
```

| 类型 | 字段 | 说明 |
|---|---|---|
| `friend` | `user_id`, `comment`, `flag` | 好友请求 |
| `group` | `group_id`, `user_id`, `comment`, `flag`, `sub_type`(Add/Invite) | 群请求 |

## 元事件

```json
{
  "MetaEvent": {
    "interval": 30000,
    "meta_event_type": "heartbeat",
    "sub_type": "none",
    "self_id": 987654,
    "status": { "good": true, "online": true },
    "time": 1714500000,
    "raw_event": {
      "post_type": "meta_event",
      "meta_event_type": "heartbeat",
      "interval": 30000
    }
  }
}
```

| 类型 | 字段 | 说明 |
|---|---|---|
| `lifecycle` | `sub_type`(Enable/Disable/Connect) | 生命周期 |
| `heartbeat` | `status`, `interval` | 心跳 |

## 消息段（常见示例）

下表只列出常见消息段；完整覆盖（含未知段类型与扩展参数）与插件消费示例见 [NapCat 消息覆盖说明](/napcat-message-coverage)。总线里的消息段位于 `Message.segments`，每段为 `{"type": ..., "data": {...}}`，未知段类型与参数原样保留。

| 类型 | 说明 |
|---|---|
| `text` | 文本 |
| `face` | QQ 表情 |
| `image` | 图片 |
| `at` | @某人 |
| `reply` | 回复 |
| `json` | JSON 消息 |
| `record` | 语音 |
| `video` | 视频 |

## CQ 码（常见示例）

| CQ 码 | 说明 |
|---|---|
| `[CQ:face,id=14]` | QQ 表情 |
| `[CQ:image,file=abc.image]` | 图片 |
| `[CQ:at,qq=123456]` | @某人 |
| `[CQ:reply,id=12345]` | 回复 |
| `[CQ:record,file=abc.record]` | 语音 |
