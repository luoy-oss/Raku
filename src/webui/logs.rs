//! WebUI 日志页：列出并回看 `[logging].dir` 下已落盘的历史日志文件。
//!
//! 实时增量仍走 `/api/logs`（内存缓冲）；这里补上落盘文件：列表只暴露宿主生成的
//! `luo9-*.log` 及其轮转备份，读取只取文件末尾若干行，避免整份大日志进入浏览器。

use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

/// 默认回看的尾部行数
const DEFAULT_TAIL_LINES: usize = 1000;
/// 单次请求允许的最大尾部行数
const MAX_TAIL_LINES: usize = 5000;
/// 尾部读取窗口：只读文件末尾这么多字节
const TAIL_READ_BYTES: u64 = 512 * 1024;

#[derive(Serialize)]
pub(crate) struct LogFileInfo {
    name: String,
    size: u64,
    modified_at: u64,
    current: bool,
}

#[derive(Serialize)]
pub(crate) struct LogFileListResponse {
    dir: String,
    files: Vec<LogFileInfo>,
}

#[derive(Serialize)]
pub(crate) struct LogFileContentResponse {
    name: String,
    content: String,
    size: u64,
    truncated: bool,
}

#[derive(Deserialize)]
pub(crate) struct LogFileQuery {
    name: String,
    lines: Option<usize>,
}

/// 只接受宿主生成的日志文件名：`luo9-<stem>.log` 或轮转备份 `.log.<数字>`
fn is_log_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name == "." || name == ".." {
        return false;
    }
    let Some(rest) = name.strip_prefix("luo9-") else {
        return false;
    };
    let Some((stem, suffix)) = rest.rsplit_once(".log") else {
        return false;
    };
    let stem_ok = !stem.is_empty()
        && stem
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
    if !stem_ok {
        return false;
    }
    suffix.is_empty()
        || (suffix.starts_with('.')
            && suffix.len() > 1
            && suffix[1..].chars().all(|ch| ch.is_ascii_digit()))
}

/// 列出日志目录下的宿主日志文件，按修改时间从新到旧排序
fn list_log_files(dir: &Path, current: Option<&str>) -> Vec<LogFileInfo> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<LogFileInfo> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !is_log_file_name(&name) {
                return None;
            }
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let modified_at = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            Some(LogFileInfo {
                current: current == Some(name.as_str()),
                name,
                size: metadata.len(),
                modified_at,
            })
        })
        .collect();
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    files
}

/// 读取文件末尾至多 `max_bytes` 字节，再取最后 `max_lines` 行
fn read_tail(path: &Path, max_lines: usize, max_bytes: u64) -> std::io::Result<(String, bool)> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(max_bytes);
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    // 从文件中间开始时第一行可能是半行，必须丢掉
    let partial_first = start > 0 && !lines.is_empty();
    if partial_first {
        lines.remove(0);
    }
    let skipped = lines.len().saturating_sub(max_lines);
    let truncated = partial_first || skipped > 0;
    let content = lines[skipped..].join("\n");
    Ok((content, truncated))
}

/// GET /api/logs/files：列出日志目录下的历史日志文件
pub(crate) async fn api_log_files() -> impl IntoResponse {
    let Some(dir) = logger::log_dir() else {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "日志系统尚未初始化，无法列出历史日志",
        )
        .into_response();
    };
    let files = list_log_files(dir, logger::current_file_name());
    Json(LogFileListResponse {
        dir: dir.display().to_string(),
        files,
    })
    .into_response()
}

/// GET /api/logs/file?name=...&lines=...：回看指定历史日志文件的末尾内容
pub(crate) async fn api_log_file(Query(query): Query<LogFileQuery>) -> impl IntoResponse {
    let Some(dir) = logger::log_dir() else {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "日志系统尚未初始化，无法读取历史日志",
        )
        .into_response();
    };
    if !is_log_file_name(&query.name) {
        return json_err(StatusCode::BAD_REQUEST, "日志文件名不合法").into_response();
    }
    let path = dir.join(&query.name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return json_err(StatusCode::NOT_FOUND, "日志文件不存在").into_response(),
    };
    let max_lines = query
        .lines
        .unwrap_or(DEFAULT_TAIL_LINES)
        .clamp(1, MAX_TAIL_LINES);
    match read_tail(&path, max_lines, TAIL_READ_BYTES) {
        Ok((content, truncated)) => Json(LogFileContentResponse {
            name: query.name,
            content,
            size: metadata.len(),
            truncated,
        })
        .into_response(),
        Err(error) => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("读取日志文件失败: {error}"),
        )
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luo9_webui_logs_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn log_file_name_accepts_generated_and_rotated_names_only() {
        assert!(is_log_file_name("luo9-20261229-153440-1798529680123.log"));
        assert!(is_log_file_name("luo9-20261229-153440-1798529680123.log.1"));
        assert!(!is_log_file_name("luo9-20261229.log.bak"));
        assert!(!is_log_file_name("../luo9-20261229.log"));
        assert!(!is_log_file_name("other.log"));
        assert!(!is_log_file_name("luo9-..log"));
    }

    #[test]
    fn list_log_files_filters_sorts_and_marks_current() {
        let dir = temp_dir("list");
        let current = "luo9-20261229-160000-2000.log";
        for (name, content) in [
            ("luo9-20261229-150000-1000.log", "旧"),
            (current, "当前"),
            ("luo9-20261229-150000-1000.log.1", "轮转"),
            ("readme.txt", "忽略"),
        ] {
            fs::write(dir.join(name), content).unwrap();
        }
        let old_path = dir.join("luo9-20261229-150000-1000.log");
        fs::File::options()
            .write(true)
            .open(&old_path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        let files = list_log_files(&dir, Some(current));
        assert_eq!(files.len(), 3);
        assert!(
            files
                .iter()
                .any(|file| file.name == current && file.current)
        );
        assert_eq!(files.last().unwrap().name, "luo9-20261229-150000-1000.log");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_returns_last_lines_and_marks_truncation() {
        let dir = temp_dir("tail");
        let path = dir.join("luo9-20261229-150000-1000.log");
        let body: String = (1..=10).map(|index| format!("line-{index}\n")).collect();
        fs::write(&path, &body).unwrap();
        let (content, truncated) = read_tail(&path, 3, 1024).unwrap();
        assert_eq!(content, "line-8\nline-9\nline-10");
        assert!(truncated);
        let (content, truncated) = read_tail(&path, 20, 1024).unwrap();
        assert_eq!(content, body.trim_end());
        assert!(!truncated);
        let (content, truncated) = read_tail(&path, 20, 12).unwrap();
        assert!(truncated);
        assert_eq!(content, "line-10");
        let _ = fs::remove_dir_all(&dir);
    }
}
