//! 插件下载来源竞争、进度推送与实测速度排序。

use super::mirrors::{MIRROR_RACE_CONCURRENCY, USER_AGENT};
use super::*;

/// 来源地址的主机名，用于进度文案。
fn source_host(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or(url)
}

/// 来源的 scheme + host[:port]，作为下载速度记录与选优的键。
fn source_origin(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{authority}")
}

/// 来源最近一次下载表现。
#[derive(Debug, Clone, Copy)]
struct SourceRecord {
    speed_bytes_per_sec: f64,
    failures: u32,
    updated_at: std::time::Instant,
}

/// 来源表现记录的有效期；过期后重新按镜像健康检查的基础顺序排序。
const SOURCE_RECORD_TTL_SECS: u64 = 600;

fn fresh_source_record(record: Option<&SourceRecord>) -> Option<SourceRecord> {
    let record = record?;
    (record.updated_at.elapsed() <= std::time::Duration::from_secs(SOURCE_RECORD_TTL_SECS))
        .then_some(*record)
}

fn source_rank_key(record: Option<SourceRecord>) -> (u8, f64) {
    match record {
        Some(record) if record.failures == 0 => (0, -record.speed_bytes_per_sec),
        Some(_) => (2, 0.0),
        None => (1, 0.0),
    }
}

/// 自动下载选优：记住各来源的实测吞吐与失败记录，优先尝试最快且可用的来源。
///
/// 未观测过的来源保持健康检查给出的基础顺序；成功过的来源按实测速度降序排在前面；
/// 失败过的来源排到未观测来源之后，直到它重新成功。
#[derive(Debug, Default)]
pub struct DownloadRanking {
    records: HashMap<String, SourceRecord>,
}

impl DownloadRanking {
    pub(crate) fn order(&self, urls: &[String]) -> Vec<String> {
        let mut indexed: Vec<(usize, &String)> = urls.iter().enumerate().collect();
        indexed.sort_by(|(left_index, left), (right_index, right)| {
            let left_key =
                source_rank_key(fresh_source_record(self.records.get(&source_origin(left))));
            let right_key =
                source_rank_key(fresh_source_record(self.records.get(&source_origin(right))));
            left_key
                .0
                .cmp(&right_key.0)
                .then_with(|| left_key.1.total_cmp(&right_key.1))
                .then_with(|| left_index.cmp(right_index))
        });
        indexed.into_iter().map(|(_, url)| url.clone()).collect()
    }

    pub(crate) fn record_success(&mut self, url: &str, bytes: usize, elapsed: std::time::Duration) {
        let elapsed_secs = elapsed.as_secs_f64().max(0.001);
        let sample_speed = bytes as f64 / elapsed_secs;
        let now = std::time::Instant::now();
        let record = self
            .records
            .entry(source_origin(url))
            .or_insert(SourceRecord {
                speed_bytes_per_sec: sample_speed,
                failures: 0,
                updated_at: now,
            });
        let was_fresh =
            record.updated_at.elapsed() <= std::time::Duration::from_secs(SOURCE_RECORD_TTL_SECS);
        if was_fresh && record.failures == 0 {
            // 用滑动平均过滤单次网络抖动
            record.speed_bytes_per_sec = record.speed_bytes_per_sec * 0.5 + sample_speed * 0.5;
        } else {
            record.speed_bytes_per_sec = sample_speed;
        }
        record.failures = 0;
        record.updated_at = now;
    }

    pub(crate) fn record_failure(&mut self, url: &str) {
        let now = std::time::Instant::now();
        let record = self
            .records
            .entry(source_origin(url))
            .or_insert(SourceRecord {
                speed_bytes_per_sec: 0.0,
                failures: 0,
                updated_at: now,
            });
        let was_fresh =
            record.updated_at.elapsed() <= std::time::Duration::from_secs(SOURCE_RECORD_TTL_SECS);
        record.failures = if was_fresh {
            record.failures.saturating_add(1)
        } else {
            1
        };
        record.updated_at = now;
    }
}

/// 从一个来源下载完整字节；流中断或长度不符一律视为失败，由调用方换来源。
async fn download_source(
    client: reqwest::Client,
    url: &str,
    progress_tx: &broadcast::Sender<DownloadProgress>,
    plugin_name: &str,
) -> Result<(Vec<u8>, String), String> {
    let _ = progress_tx.send(DownloadProgress::source(
        plugin_name,
        url,
        ProgressStatus::Downloading,
        "正在连接...",
        Some(0.0),
    ));
    let resp = client
        .get(url)
        .header("User-Agent", USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("请求失败 ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} ({url})", resp.status()));
    }
    let total_size = resp.content_length().unwrap_or(0);
    let connected_message = if total_size > 0 {
        format!("已连接，共 {:.1} KB", total_size as f64 / 1024.0)
    } else {
        "已连接，等待数据".to_string()
    };
    let _ = progress_tx.send(DownloadProgress::source(
        plugin_name,
        url,
        ProgressStatus::Downloading,
        connected_message,
        Some(0.0),
    ));
    let mut bytes = Vec::new();
    let mut downloaded: u64 = 0;
    let mut last_report = std::time::Instant::now();
    {
        use futures_util::StreamExt;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let data = chunk.map_err(|e| format!("下载中断 ({url}): {e}"))?;
            bytes.extend_from_slice(&data);
            downloaded += data.len() as u64;
            if last_report.elapsed().as_millis() > 200 || downloaded == total_size {
                let (progress, message) = if total_size > 0 {
                    (
                        Some((downloaded as f32 / total_size as f32).min(1.0)),
                        format!(
                            "已下载 {:.1} / {:.1} KB",
                            downloaded as f64 / 1024.0,
                            total_size as f64 / 1024.0
                        ),
                    )
                } else {
                    (None, format!("已下载 {:.1} KB", downloaded as f64 / 1024.0))
                };
                let _ = progress_tx.send(DownloadProgress::source(
                    plugin_name,
                    url,
                    ProgressStatus::Downloading,
                    message,
                    progress,
                ));
                last_report = std::time::Instant::now();
            }
        }
    }
    let complete = downloaded > 0 && (total_size == 0 || downloaded == total_size);
    if !complete {
        return Err(format!(
            "下载不完整 ({url}): 已收到 {downloaded} / {total_size} 字节"
        ));
    }
    Ok((bytes, url.to_string()))
}

/// 构建下载客户端。
///
/// 不能用 `.timeout()`：它限制的是整个请求（含响应体）的总时长，十几 MB 的插件
/// 在慢镜像上会被提前掐断，表现为每个来源都“下载中断”。这里只限制建连和单次
/// 读取：只要来源持续有数据就能下载完，真正卡住的来源仍会被读取超时淘汰。
pub(crate) fn build_download_client(
    connect_timeout: std::time::Duration,
    read_timeout: std::time::Duration,
) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .read_timeout(read_timeout)
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}

/// 为单个来源计时，便于把真实下载速度写回选优记录。
async fn timed_download(
    client: reqwest::Client,
    url: String,
    progress_tx: broadcast::Sender<DownloadProgress>,
    plugin_name: String,
) -> (
    String,
    std::time::Duration,
    Result<(Vec<u8>, String), String>,
) {
    let started = std::time::Instant::now();
    let result = download_source(client, &url, &progress_tx, &plugin_name).await;
    (url, started.elapsed(), result)
}

/// 兼容测试调用的无历史记录入口；正式下载使用 `download_with_ranking` 复用速度记录。
#[cfg(test)]
pub(crate) async fn download_with_fallback(
    urls: &[String],
    progress_tx: &broadcast::Sender<DownloadProgress>,
    plugin_name: &str,
) -> Result<(Vec<u8>, String), String> {
    let ranking = Arc::new(RwLock::new(DownloadRanking::default()));
    download_with_ranking(urls, progress_tx, plugin_name, &ranking).await
}

/// 并行向速度最快的可用来源发起下载，取最先完成且校验通过的结果。
///
/// 候选先按实测历史速度排序（没有历史的保持健康检查顺序），始终保持
/// `MIRROR_RACE_CONCURRENCY` 个最快的来源同时在跑；任意来源失败时立刻补位下一个，
/// 不再等待整批失败。每个来源独立上报进度。
pub(crate) async fn download_with_ranking(
    urls: &[String],
    progress_tx: &broadcast::Sender<DownloadProgress>,
    plugin_name: &str,
    ranking: &Arc<RwLock<DownloadRanking>>,
) -> Result<(Vec<u8>, String), String> {
    use futures_util::stream::{FuturesUnordered, StreamExt};

    if urls.is_empty() {
        return Err("没有可用的下载来源".to_string());
    }
    let ordered_urls = { ranking.read().await.order(urls) };
    let client = build_download_client(
        std::time::Duration::from_secs(HTTP_TIMEOUT_SECS),
        std::time::Duration::from_secs(HTTP_TIMEOUT_SECS + 5),
    )?;

    let mut candidates = ordered_urls.into_iter();
    let mut pending = FuturesUnordered::new();
    for _ in 0..MIRROR_RACE_CONCURRENCY {
        let Some(url) = candidates.next() else {
            break;
        };
        pending.push(timed_download(
            client.clone(),
            url,
            progress_tx.clone(),
            plugin_name.to_string(),
        ));
    }

    let mut last_err = String::new();
    while let Some((url, elapsed, result)) = pending.next().await {
        match result {
            Ok((bytes, _used_url)) => {
                ranking
                    .write()
                    .await
                    .record_success(&url, bytes.len(), elapsed);
                let _ = progress_tx.send(DownloadProgress::source(
                    plugin_name,
                    &url,
                    ProgressStatus::Success,
                    format!("下载完成 · {:.1} KB", bytes.len() as f64 / 1024.0),
                    Some(1.0),
                ));
                let host = source_host(&url);
                let _ = progress_tx.send(DownloadProgress::operation(
                    plugin_name,
                    ProgressStatus::Downloading,
                    format!(
                        "下载完成: {:.1} KB（{}）",
                        bytes.len() as f64 / 1024.0,
                        host
                    ),
                    Some(0.95),
                ));
                return Ok((bytes, url));
            }
            Err(error) => {
                ranking.write().await.record_failure(&url);
                let _ = progress_tx.send(DownloadProgress::source(
                    plugin_name,
                    &url,
                    ProgressStatus::Error,
                    format!("下载失败: {error}"),
                    None,
                ));
                warn!("来源下载失败: {}", error);
                last_err = error;
                if let Some(next_url) = candidates.next() {
                    pending.push(timed_download(
                        client.clone(),
                        next_url,
                        progress_tx.clone(),
                        plugin_name.to_string(),
                    ));
                }
            }
        }
    }
    if last_err.is_empty() {
        last_err = "没有可用的下载来源".to_string();
    }
    Err(last_err)
}
