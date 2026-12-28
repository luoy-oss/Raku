//! 插件统一日志桥：把 `luo9_log` 上的结构化日志接入宿主日志管线
//!
//! 插件通过 SDK 的 `log` 模块（或已有 tracing 的插件转发层）向 `luo9_log` 发布
//! `{"level":"...","source":"...","message":"..."}`。这里把它解析后重放到宿主的
//! tracing 订阅中，控制台与 WebUI 日志缓冲因此与本体日志使用同一套格式：
//!
//! ```text
//! 时间 级别 plugin: [来源模块] 消息
//! ```
//!
//! 无效载荷只写 debug 日志，避免坏插件反复刷屏；发布失败由插件侧静默忽略。

use serde::Deserialize;
use tracing::{debug, error, info, trace, warn};

use super::bus::{TOPIC_LOG, TopicReceiver};

/// 与 SDK `luo9_sdk::log::LogRecord` 对齐的线协议
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct RawRecord {
    level: String,
    source: String,
    message: String,
}

/// 插件日志级别，与宿主 tracing 级别一一对应
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl PluginLogLevel {
    fn parse(level: &str) -> Option<Self> {
        match level.trim().to_ascii_lowercase().as_str() {
            "trace" => Some(Self::Trace),
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// 解析并校验过的一条插件日志
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginLog {
    pub level: PluginLogLevel,
    pub source: String,
    pub message: String,
}

impl PluginLog {
    /// 与本体日志同构的显示文本：`[来源模块] 消息`
    pub fn rendered(&self) -> String {
        format!("[{}] {}", self.source, self.message)
    }
}

/// 解析一条 `luo9_log` 线协议载荷
pub fn parse_record(json: &str) -> Result<PluginLog, String> {
    let raw: RawRecord =
        serde_json::from_str(json).map_err(|error| format!("JSON 解析失败: {error}"))?;
    let level =
        PluginLogLevel::parse(&raw.level).ok_or_else(|| format!("未知日志级别: {}", raw.level))?;
    let source = raw.source.trim();
    if source.is_empty() {
        return Err("来源模块为空".to_string());
    }
    Ok(PluginLog {
        level,
        source: source.to_string(),
        message: raw.message,
    })
}

/// 解析并转发一条插件日志；无法解析的载荷只记 debug
pub fn forward(json: &str) {
    match parse_record(json) {
        Ok(record) => emit(&record),
        Err(error) => debug!(
            target: "luo9_bot::plugin::log_bridge",
            "忽略无效的插件日志载荷: {}",
            error
        ),
    }
}

/// 按记录级别重放到宿主 tracing，目标固定为 `plugin`
fn emit(record: &PluginLog) {
    let message = record.rendered();
    match record.level {
        PluginLogLevel::Trace => trace!(target: "plugin", "{message}"),
        PluginLogLevel::Debug => debug!(target: "plugin", "{message}"),
        PluginLogLevel::Info => info!(target: "plugin", "{message}"),
        PluginLogLevel::Warn => warn!(target: "plugin", "{message}"),
        PluginLogLevel::Error => error!(target: "plugin", "{message}"),
    }
}

/// 启动 `luo9_log` 接收器（宿主后台任务之一）
pub fn start() -> TopicReceiver {
    TopicReceiver::start(TOPIC_LOG, |json| async move {
        forward(&json);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl SharedBuffer {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Vec::new())))
        }

        fn contents(&self) -> String {
            let bytes = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut bytes = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for SharedBuffer {
        type Writer = SharedBuffer;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn parses_valid_wire_record_and_normalizes_level_and_source() {
        let record = parse_record(
            r#"{"level":" WARN ","source":" plugin_ai_chat::conversation ","message":"历史写入失败"}"#,
        )
        .expect("合法载荷应能解析");
        assert_eq!(record.level, PluginLogLevel::Warn);
        assert_eq!(record.source, "plugin_ai_chat::conversation");
        assert_eq!(
            record.rendered(),
            "[plugin_ai_chat::conversation] 历史写入失败"
        );
    }

    #[test]
    fn rejects_malformed_unknown_level_and_empty_source() {
        assert!(parse_record("not json").is_err());
        assert!(parse_record(r#"{"level":"verbose","source":"x","message":"m"}"#).is_err());
        assert!(parse_record(r#"{"level":"info","source":"  ","message":"m"}"#).is_err());
    }

    #[test]
    fn forward_replays_plugin_log_in_host_format() {
        let buffer = SharedBuffer::new();
        let subscriber = tracing_subscriber::fmt::Subscriber::builder()
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .with_writer(buffer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            forward(
                r#"{"level":"warn","source":"plugin_ai_chat::conversation","message":"历史写入失败"}"#,
            );
        });
        let text = buffer.contents();
        assert!(text.contains("WARN"), "输出应包含级别: {text}");
        assert!(text.contains("plugin:"), "输出应使用 plugin 目标: {text}");
        assert!(
            text.contains("[plugin_ai_chat::conversation] 历史写入失败"),
            "输出应包含来源与消息: {text}"
        );
    }
}
