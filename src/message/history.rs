//! 收发消息流水：给 WebUI「消息」页提供最近进出的消息记录
//!
//! 与 `utils::logger` 同一种取用方式：记录带单调递增 `seq`，客户端带 `after=<seq>`
//! 取增量。容量固定、只存内存，重启即清空——用于排查「这条到底收到/发出没有」。

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use super::Message;

/// 保留的最近消息条数
const MAX_RECORDS: usize = 200;
/// 单条摘要的最大字符数
const MAX_TEXT_CHARS: usize = 180;

/// 消息方向
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// NapCat 推给宿主
    In,
    /// 宿主经 NapCat 发出
    Out,
}

/// 会话类型
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Group,
    Private,
}

/// 一条消息流水记录
#[derive(Clone, Debug, serde::Serialize)]
pub struct MessageRecord {
    pub seq: u64,
    pub direction: Direction,
    pub chat: ChatKind,
    /// 群号（群聊）或对方 QQ 号（私聊）
    pub peer_id: u64,
    pub sender_id: u64,
    pub sender_name: String,
    pub message_id: u64,
    pub text: String,
    /// Unix 时间戳（秒）
    pub time: u64,
}

struct History {
    records: VecDeque<MessageRecord>,
    /// 下一条记录的序号；0 永远不出现，客户端用 0 表示「什么都还没看到」
    next_seq: u64,
}

static HISTORY: Mutex<History> = Mutex::new(History {
    records: VecDeque::new(),
    next_seq: 1,
});

fn lock() -> MutexGuard<'static, History> {
    // 流水只是观测数据：锁中毒时继续用，不把消息主流程带崩
    HISTORY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 压成一行摘要：连续空白折叠成一个空格，超长截断
pub fn summarize(raw: &str) -> String {
    let mut text = String::new();
    let mut last_space = false;
    for (index, ch) in raw.chars().enumerate() {
        if index >= MAX_TEXT_CHARS {
            text.push('…');
            break;
        }
        if ch.is_whitespace() {
            if !last_space && !text.is_empty() {
                text.push(' ');
                last_space = true;
            }
        } else {
            text.push(ch);
            last_space = false;
        }
    }
    text.trim_end().to_string()
}

#[allow(clippy::too_many_arguments)]
fn push(
    direction: Direction,
    chat: ChatKind,
    peer_id: u64,
    sender_id: u64,
    sender_name: &str,
    message_id: u64,
    text: &str,
    time: u64,
) {
    let mut history = lock();
    let record = MessageRecord {
        seq: history.next_seq,
        direction,
        chat,
        peer_id,
        sender_id,
        sender_name: sender_name.to_string(),
        message_id,
        text: summarize(text),
        time,
    };
    history.next_seq += 1;
    if history.records.len() >= MAX_RECORDS {
        history.records.pop_front();
    }
    history.records.push_back(record);
}

/// 记录一条 NapCat 推来的消息
pub fn record_inbound(message: &Message) {
    let (chat, peer_id) = match message.group_id {
        Some(group_id) => (ChatKind::Group, group_id),
        None => (ChatKind::Private, message.user_id),
    };
    // 群名片优先于昵称：群里看到的就是名片
    let sender_name = if message.sender.card.is_empty() {
        &message.sender.nickname
    } else {
        &message.sender.card
    };
    push(
        Direction::In,
        chat,
        peer_id,
        message.user_id,
        sender_name,
        message.message_id,
        &message.message,
        message.time,
    );
}

/// 记录一条宿主发出的消息，在发送成功回执处调用
pub fn record_outbound(params: &Value, message_id: i64) {
    let (chat, peer_id) = match params.get("group_id").and_then(Value::as_u64) {
        Some(group_id) => (ChatKind::Group, group_id),
        None => (
            ChatKind::Private,
            params.get("user_id").and_then(Value::as_u64).unwrap_or(0),
        ),
    };
    let message = params
        .get("message")
        .or_else(|| params.get("messages"))
        .unwrap_or(&Value::Null);
    push(
        Direction::Out,
        chat,
        peer_id,
        0,
        "洛玖",
        u64::try_from(message_id).unwrap_or(0),
        &outbound_text(message),
        chrono::Utc::now().timestamp().max(0) as u64,
    );
}

/// 出站消息可能是 CQ 字符串，也可能是消息段数组
fn outbound_text(message: &Value) -> String {
    if let Some(text) = message.as_str() {
        return text.to_string();
    }
    let Some(segments) = message.as_array() else {
        return String::new();
    };
    segments
        .iter()
        .map(|segment| {
            let kind = segment
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            match kind {
                "text" => segment
                    .get("data")
                    .and_then(|data| data.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                other => format!("[{other}]"),
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

/// 读取 `seq > after` 的记录；`after = None` 表示整份缓冲。
/// 返回 `(记录, 最新 seq)`，客户端下次用它当游标。
pub fn snapshot(after: Option<u64>) -> (Vec<MessageRecord>, u64) {
    let history = lock();
    let last_seq = history.next_seq.saturating_sub(1);
    let records = history
        .records
        .iter()
        .filter(|record| after.is_none_or(|seq| record.seq > seq))
        .cloned()
        .collect();
    (records, last_seq)
}

/// 缓冲里的记录数（状态页与测试用）
pub fn len() -> usize {
    lock().records.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summarize_collapses_whitespace_and_truncates() {
        assert_eq!(summarize("  hello\n\n  world  "), "hello world");
        assert_eq!(summarize("   "), "");
        let summary = summarize(&"字".repeat(MAX_TEXT_CHARS + 10));
        assert_eq!(summary.chars().count(), MAX_TEXT_CHARS + 1);
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn outbound_text_reads_strings_and_segment_arrays() {
        assert_eq!(outbound_text(&json!("你好")), "你好");
        assert_eq!(
            outbound_text(&json!([
                {"type": "text", "data": {"text": "看图"}},
                {"type": "image", "data": {"file": "a.png"}}
            ])),
            "看图[image]"
        );
        assert_eq!(outbound_text(&Value::Null), "");
    }

    #[test]
    fn snapshot_returns_only_newer_records_and_advances_cursor() {
        let start = snapshot(None).1;
        for (id, text) in [(900001, "第一条"), (900002, "第二条")] {
            push(
                Direction::In,
                ChatKind::Group,
                100,
                200,
                "测试",
                id,
                text,
                1,
            );
        }
        let (records, last_seq) = snapshot(Some(start));
        let ours: Vec<u64> = records
            .iter()
            .filter(|record| (900001..=900002).contains(&record.message_id))
            .map(|record| record.message_id)
            .collect();
        assert_eq!(ours, vec![900001, 900002]);
        assert!(last_seq >= start + 2);
        // 游标前进后不会重复拿到旧记录
        let (again, _) = snapshot(Some(last_seq));
        assert!(again.iter().all(|record| record.message_id != 900001));
    }

    #[test]
    fn buffer_never_grows_beyond_capacity() {
        for index in 0..(MAX_RECORDS + 50) {
            push(
                Direction::Out,
                ChatKind::Private,
                10001,
                0,
                "洛玖",
                1,
                &format!("第{index}条"),
                0,
            );
        }
        assert!(len() <= MAX_RECORDS);
    }
}
