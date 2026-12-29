//! OneBot 事件数字字段的统一解析。
//!
//! NapCat 在不同版本/配置下会把 `user_id`、`group_id`、`message_id` 等数字字段
//! 发成 JSON 数字或十进制字符串；所有事件模型共用这两个函数，避免某个字段被
//! 静默解析成 0。

use serde_json::Value;

/// 解析无符号整数：同时接受 JSON 数字与十进制字符串。
pub fn unsigned_id(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

/// 解析有符号整数：用于保留负数 `message_id`。
pub fn signed_id(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_numbers_and_decimal_strings() {
        assert_eq!(unsigned_id(&json!(42)), Some(42));
        assert_eq!(unsigned_id(&json!("42")), Some(42));
        assert_eq!(unsigned_id(&json!(-1)), None);
        assert_eq!(signed_id(&json!(-7)), Some(-7));
        assert_eq!(signed_id(&json!("-7")), Some(-7));
        assert_eq!(unsigned_id(&json!(null)), None);
        assert_eq!(signed_id(&json!("not-a-number")), None);
    }
}
