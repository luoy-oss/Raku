//! GitHub Release 测试版查询与缓存。

use super::mirrors::*;
use super::semver::*;
use super::*;
use std::fmt;
use tracing::trace;

/// GitHub API 缓存 TTL（秒）
pub(crate) const BETA_CACHE_TTL_SECS: u64 = 86400; // 24 小时（减少 API 请求次数，避免速率限制）

/// 测试版查询失败：类型化区分限流与普通错误，预加载据此决定是否继续。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BetaFetchError {
    /// GitHub API 返回 403，继续请求只会加重限流
    RateLimited(String),
    /// 请求、响应解析或全部来源失败
    Failed(String),
}

impl BetaFetchError {
    pub(crate) fn is_rate_limited(&self) -> bool {
        matches!(self, Self::RateLimited(_))
    }
}

impl fmt::Display for BetaFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

/// 从 GitHub API 获取指定仓库的预发布 releases。
///
/// 请求地址同样支持 raw 镜像前缀，并与其他来源并行竞争：谁先返回可解析的响应
/// 就用谁，不再固定直连 GitHub。缓存 TTL 与 ETag 语义保持不变。
pub(crate) async fn fetch_beta_releases(
    cache: &Arc<RwLock<HashMap<String, BetaCacheEntry>>>,
    mirror_plan: &MirrorPlan,
    repo: &str,
) -> Result<Vec<GitHubRelease>, BetaFetchError> {
    // 1. 检查缓存
    let cached_etag = {
        let cache_read = cache.read().await;
        if let Some(entry) = cache_read.get(repo) {
            if entry.fetched_at.elapsed().as_secs() < BETA_CACHE_TTL_SECS {
                return Ok(entry.releases.clone());
            }
            entry.etag.clone()
        } else {
            None
        }
    };

    // 2. 并行请求镜像与直连，取最先成功的可用响应
    let original_url = format!("https://api.github.com/repos/{}/releases", repo);
    let urls = mirror_plan.request_urls(&original_url);
    enum ReleaseResponse {
        NotModified,
        Body {
            releases: Vec<GitHubRelease>,
            etag: Option<String>,
        },
    }

    // API 超时更长
    let client = http_client(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS * 2))
        .map_err(BetaFetchError::Failed)?;

    use futures_util::stream::{FuturesUnordered, StreamExt};
    let mut pending = FuturesUnordered::new();
    for candidate in urls {
        let client = client.clone();
        let cached_etag = cached_etag.clone();
        pending.push(async move {
            let mut request = client
                .get(&candidate)
                .header("User-Agent", USER_AGENT)
                .header("Accept", "application/vnd.github.v3+json");
            if let Some(etag) = cached_etag.as_deref() {
                request = request.header("If-None-Match", etag);
            }
            let resp = request
                .send()
                .await
                .map_err(|e| (0u16, format!("请求失败 ({candidate}): {e}")))?;
            let status = resp.status();
            if status.as_u16() == 304 {
                return Ok((candidate, ReleaseResponse::NotModified));
            }
            if !status.is_success() {
                return Err((status.as_u16(), format!("HTTP {} ({candidate})", status)));
            }
            let etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = resp
                .text()
                .await
                .map_err(|e| (0u16, format!("读取响应失败 ({candidate}): {e}")))?;
            let releases: Vec<GitHubRelease> = serde_json::from_str(&body)
                .map_err(|e| (0u16, format!("解析 GitHub API 响应失败 ({candidate}): {e}")))?;
            Ok((candidate, ReleaseResponse::Body { releases, etag }))
        });
    }

    let mut errors: Vec<String> = Vec::new();
    let mut saw_rate_limit = false;
    while let Some(result) = pending.next().await {
        match result {
            Ok((candidate, ReleaseResponse::NotModified)) => {
                let mut cache_write = cache.write().await;
                if let Some(entry) = cache_write.get_mut(repo) {
                    entry.fetched_at = std::time::Instant::now();
                    return Ok(entry.releases.clone());
                }
                errors.push(format!("上游返回 304，但本地没有可用缓存 ({candidate})"));
            }
            Ok((
                _candidate,
                ReleaseResponse::Body {
                    releases: all_releases,
                    etag,
                },
            )) => {
                let mut beta_releases: Vec<GitHubRelease> = all_releases
                    .into_iter()
                    .filter(|r| r.prerelease && !r.draft)
                    .collect();
                beta_releases.sort_by(|left, right| version_cmp(&right.tag_name, &left.tag_name));
                let mut cache_write = cache.write().await;
                cache_write.insert(
                    repo.to_string(),
                    BetaCacheEntry {
                        releases: beta_releases.clone(),
                        fetched_at: std::time::Instant::now(),
                        etag: etag.or(cached_etag.clone()),
                    },
                );
                return Ok(beta_releases);
            }
            Err((status, error)) => {
                if status == 403 {
                    saw_rate_limit = true;
                }
                trace!("测试版来源不可用: {}", error);
                errors.push(error);
            }
        }
    }
    let summary = errors
        .last()
        .cloned()
        .unwrap_or_else(|| "GitHub API 没有可用来源".to_string());
    if saw_rate_limit {
        return Err(BetaFetchError::RateLimited(format!(
            "GitHub API 访问受限（部分来源返回 403）: {summary}"
        )));
    }
    Err(BetaFetchError::Failed(format!(
        "GitHub API 请求失败: {summary}"
    )))
}
