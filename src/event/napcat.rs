use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::sub_type::SubType;
use crate::utils::number::unsigned_id;

#[derive(Debug, Clone)]
pub enum MetaEventType {
    Lifecycle,
    Heartbeat,
    Unknown,
}

impl Serialize for MetaEventType {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            MetaEventType::Lifecycle => serializer.serialize_str("lifecycle"),
            MetaEventType::Heartbeat => serializer.serialize_str("heartbeat"),
            MetaEventType::Unknown => serializer.serialize_str("unknown"),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Status {
    #[serde(default)]
    pub good: bool,
    #[serde(default)]
    pub online: bool,
}

#[derive(Debug, Serialize, Clone)]
pub struct MetaEvent {
    pub interval: Option<u64>,
    pub meta_event_type: MetaEventType,
    pub sub_type: SubType,
    pub self_id: u64,
    pub status: Option<Status>,
    pub time: u64,
    /// 完整原始事件，保留当前模型未覆盖的协议字段。
    pub raw_event: Value,
}

impl MetaEvent {
    pub fn new(data: Value) -> Self {
        let meta_event_type = match data.get("meta_event_type").and_then(|v| v.as_str()) {
            Some("lifecycle") => MetaEventType::Lifecycle,
            Some("heartbeat") => MetaEventType::Heartbeat,
            _ => MetaEventType::Unknown,
        };

        let sub_type = SubType::deserialize(data.get("sub_type").unwrap_or(&Value::Null))
            .unwrap_or(SubType::None);

        Self {
            interval: data.get("interval").and_then(unsigned_id),
            meta_event_type,
            sub_type,
            self_id: data.get("self_id").and_then(unsigned_id).unwrap_or(0),
            status: data
                .get("status")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            time: data.get("time").and_then(unsigned_id).unwrap_or(0),
            raw_event: data.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn string_numeric_fields_are_not_zeroed() {
        let event = MetaEvent::new(json!({
            "meta_event_type": "heartbeat",
            "sub_type": "none",
            "self_id": "987654",
            "interval": "30000",
            "time": "1714500000"
        }));
        assert!(matches!(event.meta_event_type, MetaEventType::Heartbeat));
        assert_eq!(event.self_id, 987654);
        assert_eq!(event.interval, Some(30000));
        assert_eq!(event.time, 1714500000);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostType {
    MetaEvent,
    Message,
    MessageSent,
    Request,
    Notice,

    Other(String),
}

impl<'de> Deserialize<'de> for PostType {
    fn deserialize<D>(deserializer: D) -> Result<PostType, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let post_type = match s.as_str() {
            "message" => PostType::Message,
            "message_sent" => PostType::MessageSent,
            "meta_event" => PostType::MetaEvent,
            "request" => PostType::Request,
            "notice" => PostType::Notice,
            _ => PostType::Other(s),
        };
        Ok(post_type)
    }
}
