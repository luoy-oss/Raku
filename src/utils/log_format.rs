//! 统一日志行格式：`[HH:MM:SS.mmm] [I/W/E/D/T] 目标: 消息`
//!
//! 行内不再重复日期，日期由日志文件名携带（`luo9-YYYYMMDD-HHMMSS-毫秒.log`）。
//! 级别用单字母标签，控制台按级别着色；文件与内存缓冲保存去色后的纯文本。

use std::fmt;

use chrono::Local;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::FmtContext;
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::registry::LookupSpan;

/// 紧凑事件格式
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CompactLogFormat;

impl<S, N> FormatEvent<S, N> for CompactLogFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let metadata = event.metadata();
        let tag = level_tag(*metadata.level());
        let color = if writer.has_ansi_escapes() {
            level_color(tag)
        } else {
            ""
        };
        if !color.is_empty() {
            writer.write_str(color)?;
        }
        write!(
            writer,
            "[{}] [{}] {}: ",
            Local::now().format("%H:%M:%S%.3f"),
            tag,
            metadata.target()
        )?;
        ctx.format_fields(writer.by_ref(), event)?;
        if !color.is_empty() {
            writer.write_str("\x1b[0m")?;
        }
        writeln!(writer)
    }
}

/// 级别对应的单字母标签
pub(crate) fn level_tag(level: Level) -> char {
    match level {
        Level::TRACE => 'T',
        Level::DEBUG => 'D',
        Level::INFO => 'I',
        Level::WARN => 'W',
        Level::ERROR => 'E',
    }
}

/// 控制台着色：错误红、警告黄、调试/跟踪灰、信息无色（参考 log.c）
fn level_color(tag: char) -> &'static str {
    match tag {
        'E' => "\x1b[1;31m",
        'W' => "\x1b[1;33m",
        'D' | 'T' => "\x1b[90m",
        _ => "",
    }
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
    fn level_tags_match_reference_single_letters() {
        assert_eq!(level_tag(Level::TRACE), 'T');
        assert_eq!(level_tag(Level::DEBUG), 'D');
        assert_eq!(level_tag(Level::INFO), 'I');
        assert_eq!(level_tag(Level::WARN), 'W');
        assert_eq!(level_tag(Level::ERROR), 'E');
    }

    #[test]
    fn line_has_time_and_letter_level_but_no_date() {
        let buffer = SharedBuffer::new();
        let subscriber = tracing_subscriber::fmt::Subscriber::builder()
            .with_ansi(false)
            .with_max_level(Level::TRACE)
            .event_format(CompactLogFormat)
            .with_writer(buffer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: "plugin", "测试消息");
            tracing::info!(target: "luo9_bot::demo", answer = 42, "完成");
        });
        let text = buffer.contents();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "输出应有两行: {text}");
        assert!(
            lines[0].ends_with("] [W] plugin: 测试消息"),
            "级别与目标格式不符: {}",
            lines[0]
        );
        assert!(lines[1].starts_with('[') && lines[1].contains("] [I] luo9_bot::demo: "));
        assert!(!lines[0].contains("2026-"), "行内不应带日期: {}", lines[0]);
        let stamp_end = lines[0].find("] [W]").expect("应能找到级别分隔");
        let stamp = &lines[0][1..stamp_end];
        assert_eq!(stamp.len(), 12, "时间应为 HH:MM:SS.mmm: {stamp}");
        assert_eq!(stamp.matches(':').count(), 2);
        assert!(stamp.contains('.'));
    }
}
