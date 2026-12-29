//! 宿主日志文件落盘：按启动时刻命名，支持轮转与删除后重建
//!
//! 文件名参考 `nc`：`luo9-YYYYMMDD-HHMMSS-毫秒.log`，日期时间只出现在文件名里；
//! 文件内容与内存缓冲一致，都是去色后的纯文本行。

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{DateTime, Local};

use super::logger::strip_ansi;

/// 一个按启动时刻命名的日志文件
pub(crate) struct LogFile {
    path: PathBuf,
    max_bytes: u64,
    state: Mutex<SinkState>,
}

struct SinkState {
    file: Option<File>,
    bytes: u64,
    pending: String,
    failed_reported: bool,
}

/// 由启动时刻生成日志文件名：`luo9-YYYYMMDD-HHMMSS-<epoch_ms>.log`
pub(crate) fn file_name_at(now: DateTime<Local>) -> String {
    format!(
        "luo9-{}-{}.log",
        now.format("%Y%m%d-%H%M%S"),
        now.timestamp_millis()
    )
}

impl LogFile {
    /// 创建本次启动的日志文件；目录不存在时自动创建
    pub(crate) fn create(dir: &str, max_bytes: u64) -> Result<Self, String> {
        let dir_path = PathBuf::from(dir);
        fs::create_dir_all(&dir_path)
            .map_err(|error| format!("创建日志目录 {} 失败: {error}", dir_path.display()))?;
        let path = dir_path.join(file_name_at(Local::now()));
        let file = File::create(&path)
            .map_err(|error| format!("创建日志文件 {} 失败: {error}", path.display()))?;
        Ok(Self {
            path,
            max_bytes,
            state: Mutex::new(SinkState {
                file: Some(file),
                bytes: 0,
                pending: String::new(),
                failed_reported: false,
            }),
        })
    }

    /// 日志文件路径（供启动日志展示）
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 写入一段文本：按行切分，完整行落盘，半行留到下一次拼接
    pub(crate) fn write_chunk(&self, chunk: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending.push_str(chunk);
        while let Some(index) = state.pending.find('\n') {
            let line = state.pending[..=index].to_string();
            state.pending.drain(..=index);
            self.write_line(&mut state, &line);
        }
    }

    /// 保证日志句柄可用：路径缺失时重建，句柄丢失时重新打开并同步字节数。
    fn ensure_open(&self, state: &mut SinkState) -> bool {
        if state.file.is_some() && self.path.exists() {
            return true;
        }
        state.file = None;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        match options.open(&self.path) {
            Ok(file) => {
                state.bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                state.file = Some(file);
                true
            }
            Err(error) => {
                if !state.failed_reported {
                    state.failed_reported = true;
                    eprintln!("打开日志文件 {} 失败: {error}", self.path.display());
                }
                state.bytes = 0;
                false
            }
        }
    }

    fn write_line(&self, state: &mut SinkState, raw: &str) {
        let clean = format!("{}\n", strip_ansi(raw.trim_end_matches(['\r', '\n'])));
        if !self.ensure_open(state) {
            return;
        }
        if self.max_bytes != 0
            && state.bytes > 0
            && state.bytes + clean.len() as u64 > self.max_bytes
        {
            self.rotate(state);
            if !self.ensure_open(state) {
                return;
            }
        }
        let Some(file) = state.file.as_mut() else {
            return;
        };
        match file.write_all(clean.as_bytes()) {
            Ok(()) => {
                state.bytes += clean.len() as u64;
                state.failed_reported = false;
            }
            Err(error) => {
                state.file = None;
                if !state.failed_reported {
                    state.failed_reported = true;
                    eprintln!("写入日志文件 {} 失败: {error}", self.path.display());
                }
            }
        }
    }

    fn rotate(&self, state: &mut SinkState) {
        state.file = None;
        let mut backup_os = self.path.clone().into_os_string();
        backup_os.push(".1");
        let backup = PathBuf::from(backup_os);
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        if fs::rename(&self.path, &backup).is_ok() {
            state.bytes = 0;
        } else {
            // 改名失败时继续追加，宁可超限也不丢旧内容；句柄由下一次 ensure_open 重开
            state.bytes = fs::metadata(&self.path).map(|meta| meta.len()).unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn file_name_carries_startup_date_time_and_millis() {
        let now = Local
            .with_ymd_and_hms(2026, 12, 28, 13, 57, 2)
            .single()
            .expect("固定时间应能构造");
        let name = file_name_at(now);
        assert_eq!(
            name,
            format!("luo9-20261228-135702-{}.log", now.timestamp_millis())
        );
    }

    #[test]
    fn joins_partial_chunks_and_rotates_at_limit() {
        let dir = std::env::temp_dir().join(format!(
            "luo9_log_file_test_{}_{}",
            std::process::id(),
            Local::now().timestamp_millis()
        ));
        let sink = LogFile::create(dir.to_str().expect("临时目录应是 UTF-8"), 12)
            .expect("日志文件应能创建");
        sink.write_chunk("第一");
        assert_eq!(
            fs::read_to_string(&sink.path).expect("应能读出日志"),
            "",
            "半行不应提前落盘"
        );
        sink.write_chunk("行\n");
        assert_eq!(
            fs::read_to_string(&sink.path).expect("应能读出日志"),
            "第一行\n"
        );
        sink.write_chunk("第二行\n");
        assert_eq!(
            fs::read_to_string(&sink.path).expect("应能读出轮转后的日志"),
            "第二行\n"
        );
        let backup = PathBuf::from(format!("{}.1", sink.path.display()));
        assert_eq!(
            fs::read_to_string(&backup).expect("应能读出轮转备份"),
            "第一行\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovers_after_log_file_handle_is_lost() {
        let dir = std::env::temp_dir().join(format!(
            "luo9_log_file_recover_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sink = LogFile::create(dir.to_str().expect("临时目录应是 UTF-8"), 0)
            .expect("日志文件应能创建");
        {
            let mut state = sink.state.lock().unwrap();
            state.file = None;
            state.bytes = 0;
        }
        sink.write_chunk("恢复行\n");
        assert_eq!(
            fs::read_to_string(&sink.path).expect("应能读出日志"),
            "恢复行\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
