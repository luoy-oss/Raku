//! 运行日志系统：控制台 + 内存环形缓冲（WebUI）+ 按启动时刻命名的日志文件
//!
//! 内存缓冲只有一个不变量：**每行带一个单调递增的 seq**。WebUI 记住最后看到的 seq，
//! 下次带 `after=<seq>` 取增量；一次 write 不等于一行，按 `\n` 切分并保留半行。
//!
//! 日志行格式统一为 `[HH:MM:SS.mmm] [I/W/E/D/T] 目标: 消息`：行内不重复日期，
//! 日期时间由启动时生成的日志文件名 `luo9-YYYYMMDD-HHMMSS-毫秒.log` 携带。
//! 日志文件目录与单文件上限来自 `[logging].dir` / `[logging].max_bytes`。

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};

use tracing_subscriber::filter::EnvFilter;
use tracing_subscriber::fmt;

use super::log_file::LogFile;
use super::log_format::CompactLogFormat;

/// 确保日志系统只初始化一次
static INIT: Once = Once::new();

/// 本次启动的日志文件；打开失败时为空，只保留控制台与内存缓冲
static LOG_FILE: OnceLock<LogFile> = OnceLock::new();

/// 本次启动的日志目录；即使日志文件创建失败也保留配置值，供 WebUI 列出历史日志
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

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
fn push_chunk(chunk: &str) {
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

/// 去除 ANSI 转义序列
pub(super) fn strip_ansi(s: &str) -> String {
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

/// 同时写入 stdout、日志文件和全局缓冲区的 writer
struct GlobalWriter;

impl Write for GlobalWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        // 内存缓冲与日志文件存储去色后的纯文本
        push_chunk(&text);
        if let Some(file) = LOG_FILE.get() {
            file.write_chunk(&text);
        }
        // 终端输出保留颜色（非终端时订阅器本身关闭 ANSI）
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

/// 初始化日志系统：控制台、内存缓冲与日志文件
pub fn init(level: &str, log_dir: &str, max_bytes: u64) {
    INIT.call_once(|| {
        let _ = LOG_DIR.set(PathBuf::from(log_dir));
        let log_file = match LogFile::create(log_dir, max_bytes) {
            Ok(file) => {
                let _ = LOG_FILE.set(file);
                LOG_FILE.get().map(|file| file.path().to_path_buf())
            }
            Err(error) => {
                eprintln!("日志文件不可用，仅输出到控制台与 WebUI 缓冲: {error}");
                None
            }
        };

        // 屏蔽第三方网络库与底层握手日志的 debug/info 噪声
        let filter = [
            "reqwest",
            "h2",
            "hyper_util",
            "rustls_platform_verifier",
            "rustls",
            "log",
        ]
        .into_iter()
        .fold(EnvFilter::new(level), |filter, noisy| {
            filter.add_directive(format!("{noisy}=warn").parse().unwrap())
        });

        let init_result = fmt::Subscriber::builder()
            .with_env_filter(filter)
            .with_ansi(std::io::stdout().is_terminal())
            .event_format(CompactLogFormat)
            .with_writer(GlobalWriterMaker)
            .try_init();

        match init_result {
            Ok(()) => match log_file {
                Some(path) => {
                    tracing::info!(
                        "日志系统已初始化，级别: {}，日志文件: {}",
                        level,
                        path.display()
                    );
                }
                None => {
                    tracing::info!("日志系统已初始化，级别: {}（未启用日志文件）", level);
                }
            },
            Err(error) => {
                eprintln!("日志系统已由其他组件初始化，跳过重复初始化: {}", error);
            }
        }
    });
}

/// 本次启动使用的日志目录（WebUI 历史日志列表使用）
pub fn log_dir() -> Option<&'static Path> {
    LOG_DIR.get().map(|path| path.as_path())
}

/// 当前进程正在写入的日志文件名（未启用日志文件时为空）
pub fn current_file_name() -> Option<&'static str> {
    LOG_FILE
        .get()
        .and_then(|file| file.path().file_name())
        .and_then(|name| name.to_str())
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
