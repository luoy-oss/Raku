use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::sub_type::SubType;

/// 消息发送者信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sender {
    pub user_id: u64,
    pub nickname: String,
    #[serde(default)]
    pub card: String,
    #[serde(default)]
    pub sex: String,
    #[serde(default)]
    pub age: u32,
    #[serde(default)]
    pub area: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub title: String,
}

/// 匿名信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Anonymous {
    pub id: u64,
    pub name: String,
    pub flag: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MsgType {
    Private,
    Group,
    Other,
}

impl Serialize for MsgType {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            MsgType::Private => serializer.serialize_str("private"),
            MsgType::Group => serializer.serialize_str("group"),
            MsgType::Other => serializer.serialize_str("other"),
        }
    }
}

/// 完整的 OneBot v11 消息结构
///
/// `message` 字段为纯文本消息（raw_message），保持与 SDK 的兼容性。
#[derive(Debug, Serialize, Clone)]
pub struct Message {
    pub time: u64,
    pub self_id: u64,
    pub post_type: String,
    pub message_type: MsgType,
    pub sub_type: SubType,
    pub message_id: u64,
    pub message_seq: Option<u64>,
    pub real_id: Option<u64>,
    pub real_seq: Option<String>,
    pub user_id: u64,
    pub group_id: Option<u64>,
    /// 纯文本消息内容（raw_message）
    pub message: String,
    pub font: u32,
    pub sender: Sender,
    pub anonymous: Option<Anonymous>,
    pub message_format: String,
    pub segments: Vec<luo9_sdk::segment::Segment>,
    pub signed_message_id: Option<i64>,
    pub target_id: Option<u64>,
    /// 完整原始事件：保留尚未建模的 NapCat / OneBot 字段（含 message 数组原文）。
    pub raw_event: Value,
}

fn unsigned_id(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
fn signed_id(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

impl Message {
    pub fn new(data: Value) -> Self {
        let message_type = match data.get("message_type").and_then(|v| v.as_str()) {
            Some("private") => MsgType::Private,
            Some("group") => MsgType::Group,
            _ => MsgType::Other,
        };

        let sub_type = SubType::deserialize(data.get("sub_type").unwrap_or(&Value::Null))
            .unwrap_or(SubType::None);

        let message_id = data
            .get("message_id")
            .and_then(|v| unsigned_id(v))
            .or_else(|| {
                data.get("message_id")
                    .and_then(|v| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);

        let message_seq = data.get("message_seq").and_then(|v| unsigned_id(v));
        let real_id = data.get("real_id").and_then(|v| unsigned_id(v));
        let real_seq = data
            .get("real_seq")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let user_id = data
            .get("user_id")
            .and_then(|v| unsigned_id(v))
            .unwrap_or(0);
        let group_id = data.get("group_id").and_then(|v| unsigned_id(v));

        let mut segments: Vec<luo9_sdk::segment::Segment> = data
            .get("message")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| serde_json::from_value(item.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let raw_message = if data.get("message").is_some_and(Value::is_array) {
            segments
                .iter()
                .map(luo9_sdk::segment::Segment::to_cq)
                .collect()
        } else {
            data.get("raw_message")
                .and_then(Value::as_str)
                .or_else(|| data.get("message").and_then(Value::as_str))
                .unwrap_or("")
                .to_owned()
        };
        if !data.get("message").is_some_and(Value::is_array) {
            segments = luo9_sdk::segment::from_cq(&raw_message);
        }

        let font = data.get("font").and_then(|v| unsigned_id(v)).unwrap_or(0) as u32;

        let sender: Sender = data
            .get("sender")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(Sender {
                user_id,
                nickname: String::new(),
                card: String::new(),
                sex: "unknown".to_string(),
                age: 0,
                area: String::new(),
                level: String::new(),
                role: "member".to_string(),
                title: String::new(),
            });

        let anonymous = data.get("anonymous").and_then(|v| {
            if v.is_null() {
                None
            } else {
                serde_json::from_value(v.clone()).ok()
            }
        });

        let message_format = data
            .get("message_format")
            .and_then(|v| v.as_str())
            .unwrap_or("array")
            .to_string();

        let time = data.get("time").and_then(|v| unsigned_id(v)).unwrap_or(0);
        let self_id = data
            .get("self_id")
            .and_then(|v| unsigned_id(v))
            .unwrap_or(0);

        Self {
            time,
            self_id,
            post_type: data
                .get("post_type")
                .and_then(Value::as_str)
                .unwrap_or("message")
                .to_owned(),
            message_type,
            sub_type,
            message_id,
            message_seq,
            real_id,
            real_seq,
            user_id,
            group_id,
            message: raw_message, // 使用 raw_message 作为 message 字段
            font,
            sender,
            anonymous,
            message_format,
            segments,
            signed_message_id: data.get("message_id").and_then(signed_id),
            target_id: data.get("target_id").and_then(unsigned_id),
            raw_event: data,
        }
    }

    /// 获取纯文本消息内容
    pub fn get_text(&self) -> &str {
        &self.message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luo9_sdk::payload::{BusPayload, SubType as SdkSubType};
    use serde_json::json;
    #[test]
    fn image_urls_signed_ids_and_self_messages_reach_sdk() {
        let message = Message::new(json!({
            "post_type":"message_sent", "message_type":"group", "group_id":"123", "user_id":"456", "message_id":-7,
            "message":[{"type":"text","data":{"text":"看图"}}, {"type":"image","data":{"file":"hash", "url":"https://example.test/i?a=1&b=2"}}]
        }));
        assert_eq!(message.group_id, Some(123));
        assert!(
            message
                .message
                .contains("url=https://example.test/i?a=1&amp;b=2")
        );
        let payload = json!({"Message": message}).to_string();
        let BusPayload::Message(message) = BusPayload::parse(&payload).unwrap() else {
            panic!()
        };
        assert_eq!(message.onebot_message_id(), Some(-7));
        assert_eq!(message.post_type, "message_sent");
        assert_eq!(message.segments[1].data["file"], "hash");
    }
    #[test]
    fn unknown_notice_subtypes_do_not_break_sdk_parsing() {
        let subtype: SdkSubType = serde_json::from_str("\"future_subtype\"").unwrap();
        assert!(matches!(subtype, SdkSubType::None));
    }
    #[test]
    fn string_messages_keep_cq_escaping() {
        let message = Message::new(
            json!({"message_type":"private", "message":"[CQ:image,url=https://example.test/a&#44;b]&amp;#91;"}),
        );
        assert_eq!(
            message.message,
            "[CQ:image,url=https://example.test/a&#44;b]&amp;#91;"
        );
    }

    /// 段与原始事件：未建模的段类型、事件字段都不该在宿主侧消失
    #[test]
    fn segments_and_unknown_event_fields_survive() {
        let event = json!({
            "time": 1,
            "self_id": 2,
            "post_type": "message",
            "message_type": "group",
            "message_id": "123",
            "user_id": 4,
            "group_id": 5,
            "raw_message": "[CQ:video,file=clip.mp4]",
            "message": [
                {"type": "text", "data": {"text": "hello"}},
                {"type": "video", "data": {"file": "clip.mp4", "extra": {"codec": "h265"}}},
                {"type": "future_segment", "data": {"opaque": [1, 2, 3]}}
            ],
            "future_event_field": {"nested": true}
        });
        let message = Message::new(event);

        assert_eq!(message.segments.len(), 3);
        assert_eq!(message.segments[1].kind, "video");
        assert_eq!(message.segments[1].data["extra"]["codec"], "h265");
        assert_eq!(message.segments[2].kind, "future_segment");
        // message 是由段重新拼出的 CQ 原文；协议里的 raw_message 另存在 raw_event 里
        assert!(message.message.contains("hello"));
        assert_eq!(message.raw_event["raw_message"], "[CQ:video,file=clip.mp4]");
        assert_eq!(message.raw_event["future_event_field"]["nested"], true);
        assert!(message.raw_event["message"].is_array());
    }

    /// 字符串 message_id 与缺失 message 数组：退化成 CQ 段，仍然可读
    #[test]
    fn string_message_id_and_missing_array_fall_back_to_cq_segments() {
        let message = Message::new(json!({
            "message_id": "42",
            "user_id": 9,
            "raw_message": "hello &amp; goodbye"
        }));
        assert_eq!(message.message_id, 42);
        assert_eq!(message.segments.len(), 1);
        assert_eq!(message.segments[0].kind, "text");
        assert_eq!(message.message, "hello &amp; goodbye");
        assert_eq!(message.raw_event["raw_message"], "hello &amp; goodbye");
    }
}
