//! 运行日志的内存环形缓冲：给 WebUI「日志」页提供可增量读取的行
//!
//! 这里只有一个不变量：**每行带一个单调递增的 seq**。WebUI 记住最后看到的 seq，
//! 下次带 `after=<seq>` 取增量。旧实现拿"缓冲区下标"当游标：容量满 500 行之后
//! `total` 恒等于 500、`after < total` 恒为 false，日志页从此再也不刷新。
//!
//! 另一件事是"一次 write 不等于一行"：tracing 的 writer 拿到的是不完整的一段，
//! 所以这里按 `\n` 切分并保留半行——堆栈与多行消息不会塌成一行。

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Mutex, MutexGuard, Once};

use tracing_subscriber::filter::EnvFilter;
use tracing_subscriber::fmt;

/// 确保日志系统只初始化一次
static INIT: Once = Once::new();

/// 保留的日志行数：够排一次现场，又不会把内存吃满
const MAX_LOG_LINES: usize = 1000;

/// 一条日志行：`seq` 单调递增（从 1 开始），缓冲淘汰后也不回退
#[derive(Clone, Debug, serde::Serialize)]
pub struct LogLine {
    pub seq: u64,
    pub text: String,
}

struct LogBuffer {
    lines: VecDeque<LogLine>,
    /// 下一条日志的序号；0 永远不出现，所以客户端可以用 0 表示"我什么都还没看到"
    next_seq: u64,
    /// 上一次 `write()` 留下的半行
    pending: String,
}

static LOG_BUFFER: Mutex<LogBuffer> = Mutex::new(LogBuffer {
    lines: VecDeque::new(),
    next_seq: 1,
    pending: String::new(),
});

fn lock() -> MutexGuard<'static, LogBuffer> {
    match LOG_BUFFER.lock() {
        Ok(guard) => guard,
        // 缓冲只是观测数据：锁中毒时继续用，不让日志把主流程带崩
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl LogBuffer {
    fn push_line(&mut self, raw: &str) {
        let mut text = std::mem::take(&mut self.pending);
        text.push_str(raw.trim_end_matches(['\r', '\n']));
        let line = LogLine {
            seq: self.next_seq,
            text: strip_ansi(&text),
        };
        self.next_seq += 1;
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }
}

/// 写入一段文本：按行切分，不完整的尾巴留到下一次拼接
pub fn push_chunk(chunk: &str) {
    let mut buffer = lock();
    let mut rest = chunk;
    while let Some(index) = rest.find('\n') {
        let (head, tail) = rest.split_at(index + 1);
        buffer.push_line(head);
        rest = tail;
    }
    if !rest.is_empty() {
        buffer.pending.push_str(rest);
    }
}

/// 读取 `seq > after` 的日志；`after = None` 表示整份缓冲
///
/// 返回 `(条目, 最新 seq)`：客户端下次用它当游标。
pub fn snapshot(after: Option<u64>) -> (Vec<LogLine>, u64) {
    let buffer = lock();
    let last_seq = buffer.next_seq.saturating_sub(1);
    let lines = buffer
        .lines
        .iter()
        .filter(|line| after.is_none_or(|seq| line.seq > seq))
        .cloned()
        .collect();
    (lines, last_seq)
}

/// 缓冲里的条目数（状态页与测试用）
pub fn len() -> usize {
    lock().lines.len()
}

/// 去除 ANSI 转义序列
fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // 跳过整个转义序列：\x1b[ ... m
            for next in chars.by_ref() {
                if next == 'm' {
                    break;
                }
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// 同时写入 stdout 和全局缓冲区的 writer
struct GlobalWriter;

impl Write for GlobalWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // 缓冲区存储纯文本（去掉 ANSI 颜色码）
        let text = String::from_utf8_lossy(buf);
        push_chunk(&text);
        // 终端输出带颜色的原始内容
        std::io::stdout().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

/// 实现 MakeWriter，让 tracing-subscriber 使用 GlobalWriter
struct GlobalWriterMaker;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for GlobalWriterMaker {
    type Writer = GlobalWriter;

    fn make_writer(&'a self) -> Self::Writer {
        GlobalWriter
    }
}

pub fn init(level: &str) {
    INIT.call_once(|| {
        // 屏蔽第三方网络库的 debug 日志
        let filter = [
            "reqwest",
            "h2",
            "hyper_util",
            "rustls_platform_verifier",
            "rustls",
        ]
        .into_iter()
        .fold(EnvFilter::new(level), |filter, noisy| {
            filter.add_directive(format!("{noisy}=warn").parse().unwrap())
        });

        let init_result = fmt::Subscriber::builder()
            .with_env_filter(filter)
            .with_target(true)
            .with_thread_ids(true)
            .with_ansi(true)
            .with_writer(GlobalWriterMaker)
            .try_init();

        match init_result {
            Ok(()) => tracing::info!("日志系统已初始化，级别: {}", level),
            Err(error) => eprintln!("日志系统已由其他组件初始化，跳过重复初始化: {}", error),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 日志缓冲是进程级全局状态：这几个用例必须串行执行，否则会互相清空半行
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn reset() {
        let mut buffer = lock();
        buffer.lines.clear();
        buffer.pending.clear();
    }

    #[test]
    fn one_write_with_several_lines_becomes_several_entries() {
        let _guard = serial();
        reset();
        push_chunk("第一行\n第二行\n");
        let (lines, _) = snapshot(None);
        // 静态缓冲在测试间共享：只断言本次写入的尾部
        assert!(lines.iter().any(|line| line.text == "第一行"));
        assert!(lines.iter().any(|line| line.text == "第二行"));
    }

    #[test]
    fn a_split_line_is_joined_before_it_is_published() {
        let _guard = serial();
        reset();
        push_chunk("hel");
        assert!(snapshot(None).0.is_empty());
        push_chunk("lo\n");
        let (lines, _) = snapshot(None);
        assert_eq!(lines.last().map(|line| line.text.as_str()), Some("hello"));
    }

    #[test]
    fn cursor_still_advances_after_the_buffer_is_full() {
        let _guard = serial();
        reset();
        for index in 0..(MAX_LOG_LINES + 20) {
            push_chunk(&format!("line-{index}\n"));
        }
        let (_, cursor) = snapshot(None);
        push_chunk("after-full\n");
        let (new_lines, cursor_after) = snapshot(Some(cursor));
        assert_eq!(new_lines.len(), 1);
        assert_eq!(new_lines[0].text, "after-full");
        assert!(cursor_after > cursor);
    }
}
