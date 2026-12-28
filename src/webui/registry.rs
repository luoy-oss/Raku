//! 插件注册表、GitHub Release 查询、版本解析与插件下载安装。

use std::cmp::Ordering;

use tracing::trace;

use super::mirrors::*;
use super::plugins::*;
use super::*;

pub(crate) const REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/luo9-bot/registry/main/registry.json";

#[derive(Deserialize)]
pub(crate) struct RegistryQuery {
    include_beta: Option<bool>,
}

pub(crate) async fn api_registry(
    State(state): State<Arc<WebuiState>>,
    Query(q): Query<RegistryQuery>,
) -> impl IntoResponse {
    let registry = match fetch_registry_for_state(&state).await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"ok": false, "message": e})),
            )
                .into_response();
        }
    };

    let installed = scan_plugins(&state.plugin_dir);
    let installed_map: HashMap<String, &PluginInfo> =
        installed.iter().map(|p| (p.name.clone(), p)).collect();

    // 读取已安装插件的版本信息
    let installed_versions = load_installed_versions(&state.plugin_dir);

    let include_beta = q.include_beta.unwrap_or(false);

    let mut available: Vec<AvailablePlugin> = Vec::new();
    for (name, plugin) in &registry.plugins {
        let mut versions = plugin.versions.clone();
        versions.sort_by(|left, right| version_cmp(&right.version, &left.version));
        let latest = versions.first();
        let inst = installed_map.get(name.as_str());
        let installed = inst.is_some();
        let latest_version = latest.map(|v| v.version.clone()).unwrap_or_default();

        // 获取已安装版本
        let installed_version = if installed {
            installed_versions.get(name.as_str()).cloned()
        } else {
            None
        };

        // 判断是否有更新：与一键更新共用同一份版本判定
        let has_update = installed && needs_update(installed_version.as_deref(), &latest_version);

        available.push(AvailablePlugin {
            name: name.clone(),
            description: plugin.description.clone(),
            repo: plugin.repo.clone(),
            tags: plugin.tags.clone(),
            latest_version: latest_version.clone(),
            sdk_version: latest.map(|v| v.sdk_version.clone()).unwrap_or_default(),
            installed,
            installed_version,
            has_update,
            versions,
            has_beta: false,
            beta_versions: Vec::new(),
        });
    }

    // 测试版列表同样走镜像并自动选最快来源；限制并发，避免一次把上游打满
    if include_beta {
        let mirror_plan = raw_mirror_plan_for_state(&state).await;
        use futures_util::stream::StreamExt;
        let beta_jobs: Vec<(usize, String, MirrorPlan)> = available
            .iter()
            .enumerate()
            .map(|(index, item)| (index, item.repo.clone(), mirror_plan.clone()))
            .collect();
        let beta_cache = state.beta_cache.clone();
        let mut results: Vec<(usize, Result<Vec<GitHubRelease>, String>)> =
            futures_util::stream::iter(beta_jobs.into_iter().map(
                move |(index, repo, mirror_plan)| {
                    let cache = beta_cache.clone();
                    async move {
                        let result = fetch_beta_releases(&cache, &mirror_plan, &repo).await;
                        (index, result)
                    }
                },
            ))
            .buffer_unordered(4)
            .collect()
            .await;
        results.sort_by_key(|(index, _)| *index);
        for (index, result) in results {
            match result {
                Ok(releases) => {
                    let beta_versions: Vec<BetaVersion> =
                        releases.iter().map(convert_to_beta_version).collect();
                    available[index].has_beta = !beta_versions.is_empty();
                    available[index].beta_versions = beta_versions;
                }
                Err(e) => {
                    warn!("获取 {} 的测试版信息失败: {}", available[index].name, e);
                }
            }
        }
    }

    // 按名称排序
    available.sort_by(|a, b| a.name.cmp(&b.name));
    Json(available).into_response()
}

/// 获取指定插件的测试版 releases
pub(crate) async fn api_plugin_beta_releases(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let registry = match fetch_registry_for_state(&state).await {
        Ok(r) => r,
        Err(e) => {
            return json_err(StatusCode::BAD_GATEWAY, &e).into_response();
        }
    };

    let plugin = match registry.plugins.get(&name) {
        Some(p) => p,
        None => {
            return json_err(StatusCode::NOT_FOUND, &format!("插件 {name} 不在注册表中"))
                .into_response();
        }
    };

    // 获取测试版信息
    let mirror_plan = raw_mirror_plan_for_state(&state).await;
    match fetch_beta_releases(&state.beta_cache, &mirror_plan, &plugin.repo).await {
        Ok(releases) => {
            let beta_versions: Vec<BetaVersion> =
                releases.iter().map(convert_to_beta_version).collect();
            Json(serde_json::json!({
                "ok": true,
                "beta_versions": beta_versions,
            }))
            .into_response()
        }
        Err(e) => {
            json_err(StatusCode::BAD_GATEWAY, &format!("获取测试版信息失败: {e}")).into_response()
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct InstallQuery {
    pub(crate) version: Option<String>,
}

/// 解析"要装哪一个版本"：先注册表稳定版，再 beta 缓存里的测试版。
///
/// `None` 表示注册表里的最新稳定版。安装与更新共用这一处解析——旧实现里
/// 更新只取 `versions.first()`，于是"打开测试版"之后已安装的插件永远看不到、
/// 也换不到测试版，只能卸载重装。
pub(crate) async fn resolve_plugin_version(
    state: &WebuiState,
    plugin: &RegistryPlugin,
    mirror_plan: &MirrorPlan,
    requested: Option<&str>,
) -> Result<RegistryVersion, String> {
    let Some(wanted) = requested.filter(|version| !version.is_empty()) else {
        return plugin
            .versions
            .first()
            .cloned()
            .ok_or_else(|| format!("插件 {} 没有可用版本", plugin.repo));
    };
    if let Some(version) = plugin
        .versions
        .iter()
        .find(|version| version.version == wanted)
    {
        return Ok(version.clone());
    }
    // 缓存可能还没预热（刚重启、或没打开过"测试版"开关）：按需拉一次 release 列表。
    // fetch_beta_releases 自带 TTL + ETag，命中缓存时不发请求。
    if let Ok(releases) = fetch_beta_releases(&state.beta_cache, mirror_plan, &plugin.repo).await
        && let Some(beta) = releases
            .iter()
            .map(convert_to_beta_version)
            .find(|beta| beta.version == wanted)
    {
        return Ok(RegistryVersion {
            version: beta.version,
            tag: beta.tag,
            sdk_version: beta.sdk_version,
            assets: beta.assets,
        });
    }
    Err(format!("插件 {} 没有版本 {wanted}", plugin.repo))
}

/// 下载指定版本的插件字节，返回落盘文件名与完整内容。
///
/// 只负责网络下载与进度推送，不触碰磁盘上的旧插件文件；调用方在拿到完整字节后
/// 再决定何时替换旧文件，确保下载失败不会破坏已安装版本。
pub(crate) async fn fetch_plugin_artifact(
    state: &WebuiState,
    name: &str,
    repo: &str,
    version: &RegistryVersion,
) -> Result<(String, Vec<u8>), String> {
    let platform_key = detect_platform();
    let Some(asset_name) = version.assets.get(&platform_key) else {
        return Err(format!(
            "插件 {name} v{} 不支持当前平台 {platform_key}",
            version.version
        ));
    };

    let primary_url = format!(
        "https://github.com/{repo}/releases/download/{}/{}",
        version.tag, asset_name
    );
    let mirror_plan = resolve_mirror_plan(
        &state.mirror_cache,
        &state.user_selected_mirror,
        MirrorKind::Release,
    )
    .await;
    let download_urls = mirror_plan.request_urls(&primary_url);

    super::update::announce_progress(
        &state,
        name,
        ProgressStatus::Downloading,
        &format!("正在下载 {name} v{}...", version.version),
        Some(0.0),
    );

    let (bytes, _used_url) = download_with_ranking(
        &download_urls,
        &state.progress_tx,
        name,
        &state.download_ranking,
    )
    .await
    .map_err(|error| format!("下载失败: {error}"))?;

    Ok((asset_name.clone(), bytes))
}

/// 从注册表安装指定版本（`?version=` 留空 = 最新稳定版）
pub(crate) async fn api_plugin_install(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
    Query(q): Query<InstallQuery>,
) -> impl IntoResponse {
    let registry = match fetch_registry_for_state(&state).await {
        Ok(registry) => registry,
        Err(error) => {
            return json_err(StatusCode::BAD_GATEWAY, &error);
        }
    };
    let Some(plugin) = registry.plugins.get(&name) else {
        return json_err(StatusCode::NOT_FOUND, &format!("插件 {name} 不在注册表中"));
    };

    let mirror_plan = raw_mirror_plan_for_state(&state).await;
    let version =
        match resolve_plugin_version(&state, plugin, &mirror_plan, q.version.as_deref()).await {
            Ok(version) => version,
            Err(error) => {
                super::update::announce_progress(
                    &state,
                    &name,
                    ProgressStatus::Error,
                    &error,
                    Some(1.0),
                );
                return json_err(StatusCode::NOT_FOUND, &error);
            }
        };
    let (asset_name, bytes) =
        match fetch_plugin_artifact(&state, &name, &plugin.repo, &version).await {
            Ok(artifact) => artifact,
            Err(error) => {
                super::update::announce_progress(
                    &state,
                    &name,
                    ProgressStatus::Error,
                    &error,
                    Some(1.0),
                );
                return json_err(StatusCode::INTERNAL_SERVER_ERROR, &error);
            }
        };

    // 从停止等待到重新加载之间持有生命周期事务锁，避免与更新/删除交叉
    let lifecycle = crate::plugin::PluginLifecycle::lock().await;
    match super::update::replace_and_reload(
        &state,
        &lifecycle,
        &name,
        &asset_name,
        &bytes,
        &version.version,
        true,
        &super::update::INSTALL_WORDING,
    )
    .await
    {
        Ok(text) => {
            super::update::announce_progress(
                &state,
                &name,
                ProgressStatus::Success,
                &text,
                Some(1.0),
            );
            json_ok(&text)
        }
        Err(error) => {
            super::update::announce_progress(
                &state,
                &name,
                ProgressStatus::Error,
                &error,
                Some(1.0),
            );
            json_err(StatusCode::INTERNAL_SERVER_ERROR, &error)
        }
    }
}

/// 并行请求所有来源，返回最先通过 `parse` 校验的结果。
///
/// 来源连接失败、返回非 2xx、读取失败或正文未通过校验都只记 debug 日志并继续
/// 等待其他来源；全部来源都失败时输出一条中文 WARN 汇总，并返回最后一个错误。
pub(crate) async fn fetch_validated_with_fallback<T, F>(
    urls: &[String],
    source_label: &str,
    parse: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: Fn(&str) -> Result<T, String> + Send + Sync + 'static,
{
    use futures_util::stream::{FuturesUnordered, StreamExt};

    if urls.is_empty() {
        return Err("没有可用的请求来源".to_string());
    }
    let client = http_client(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))?;
    let parse = Arc::new(parse);

    let mut pending = FuturesUnordered::new();
    for url in urls {
        let client = client.clone();
        let url = url.clone();
        let parse = Arc::clone(&parse);
        pending.push(async move {
            let response = client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .map_err(|e| format!("请求失败 ({url}): {e}"))?;
            if !response.status().is_success() {
                return Err(format!("HTTP {} ({url})", response.status()));
            }
            let body = response
                .text()
                .await
                .map_err(|e| format!("读取响应失败 ({url}): {e}"))?;
            match parse(&body) {
                Ok(value) => Ok((url, value)),
                Err(error) => Err(format!("{error} ({url})")),
            }
        });
    }

    let mut errors: Vec<String> = Vec::new();
    while let Some(result) = pending.next().await {
        match result {
            Ok((_, value)) => return Ok(value),
            Err(error) => {
                trace!("{source_label}来源不可用: {}", error);
                errors.push(error);
            }
        }
    }
    let summary = errors
        .last()
        .cloned()
        .unwrap_or_else(|| "没有可用的请求来源".to_string());
    warn!(
        "{source_label}的所有来源均失败（{} 个来源）: {}",
        errors.len(),
        summary
    );
    Err(summary)
}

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

/// 把注册表响应正文解析为 `Registry`。
///
/// 空正文、代理错误页等非注册表内容都会解析失败，调用方据此把该来源视为不可用。
pub(crate) fn parse_registry(body: &str) -> Result<Registry, String> {
    serde_json::from_str(body).map_err(|e| format!("解析注册表失败: {e}"))
}

pub(crate) async fn fetch_registry_with_mirrors(
    mirror_plan: &MirrorPlan,
) -> Result<Registry, String> {
    let urls = mirror_plan.request_urls(REGISTRY_URL);
    fetch_validated_with_fallback(&urls, "注册表", parse_registry).await
}

/// 解析当前 raw 镜像方案（注册表、测试版 API 等共用）。
pub(crate) async fn raw_mirror_plan_for_state(state: &WebuiState) -> MirrorPlan {
    resolve_mirror_plan(
        &state.mirror_cache,
        &state.user_selected_mirror,
        MirrorKind::Raw,
    )
    .await
}

/// 按当前状态解析 raw 镜像并获取注册表。
///
/// 失败统一带上「获取注册表失败: 」前缀，调用方只需映射 HTTP 状态码，
/// 后台预加载仍按原有级别记日志。
pub(crate) async fn fetch_registry_for_state(state: &WebuiState) -> Result<Registry, String> {
    let mirror_plan = raw_mirror_plan_for_state(state).await;
    fetch_registry_with_mirrors(&mirror_plan)
        .await
        .map_err(|error| format!("获取注册表失败: {error}"))
}

/// GitHub API 缓存 TTL（秒）
pub(crate) const BETA_CACHE_TTL_SECS: u64 = 86400; // 24 小时（减少 API 请求次数，避免速率限制）

/// 从 GitHub API 获取指定仓库的预发布 releases。
///
/// 请求地址同样支持 raw 镜像前缀，并与其他来源并行竞争：谁先返回可解析的响应
/// 就用谁，不再固定直连 GitHub。缓存 TTL 与 ETag 语义保持不变。
pub(crate) async fn fetch_beta_releases(
    cache: &Arc<RwLock<HashMap<String, BetaCacheEntry>>>,
    mirror_plan: &MirrorPlan,
    repo: &str,
) -> Result<Vec<GitHubRelease>, String> {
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
    let client = http_client(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS * 2))?;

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
        return Err(format!(
            "GitHub API 访问受限（部分来源返回 403）: {summary}"
        ));
    }
    if errors.is_empty() {
        return Err(summary);
    }
    Err(format!("GitHub API 请求失败: {summary}"))
}

/// 按语义化版本比较两个版本号：`Greater` 表示 `left` 更新。
///
/// 支持 `v` 前缀、数字主版本段，以及 `beta.9` / `beta.11` 这类数字预发布段；
/// 稳定版高于同号预发布版，无法按数字解析的段按字符串比较。
pub(crate) fn version_cmp(left: &str, right: &str) -> Ordering {
    let (left_core, left_pre) = split_version(left);
    let (right_core, right_pre) = split_version(right);
    let core_order = compare_numeric_parts(left_core, right_core);
    if core_order != Ordering::Equal {
        return core_order;
    }
    match (left_pre.is_empty(), right_pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => compare_prerelease(left_pre, right_pre),
    }
}

fn split_version(version: &str) -> (&str, &str) {
    let version = version.trim();
    let version = version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version);
    let version = version.split('+').next().unwrap_or(version);
    match version.split_once('-') {
        Some((core, pre)) => (core, pre),
        None => (version, ""),
    }
}

fn compare_numeric_parts(left: &str, right: &str) -> Ordering {
    let left_parts: Vec<&str> = left.split('.').collect();
    let right_parts: Vec<&str> = right.split('.').collect();
    let len = left_parts.len().max(right_parts.len());
    for index in 0..len {
        let left_part = left_parts.get(index).copied().unwrap_or("0");
        let right_part = right_parts.get(index).copied().unwrap_or("0");
        let order = match (left_part.parse::<u64>(), right_part.parse::<u64>()) {
            (Ok(left_num), Ok(right_num)) => left_num.cmp(&right_num),
            _ => left_part.cmp(right_part),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_part), Some(right_part)) => {
                let order = compare_prerelease_part(left_part, right_part);
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

fn compare_prerelease_part(left: &str, right: &str) -> Ordering {
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(left_num), Ok(right_num)) => left_num.cmp(&right_num),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => left.cmp(right),
    }
}

/// 从 tag_name 解析版本号和通道类型
pub(crate) fn parse_version_channel(tag: &str) -> (String, String) {
    let version = tag.trim_start_matches('v').to_string();
    let channel = if version.contains("alpha") {
        "alpha".to_string()
    } else if version.contains("beta") {
        "beta".to_string()
    } else if version.contains("rc") {
        "rc".to_string()
    } else if version.contains("dev") {
        "dev".to_string()
    } else {
        "pre".to_string()
    };
    (version, channel)
}

/// 从 GitHub Release 转换为 BetaVersion
pub(crate) fn convert_to_beta_version(release: &GitHubRelease) -> BetaVersion {
    let (version, channel) = parse_version_channel(&release.tag_name);
    let assets = release
        .assets
        .iter()
        .filter_map(|asset| {
            let name = &asset.name;
            let architecture = if name.contains("aarch64") || name.contains("arm64") {
                "aarch64"
            } else {
                "x86_64"
            };
            let platform = if name.ends_with(".dll") {
                "windows"
            } else if name.ends_with(".so") {
                "linux"
            } else {
                return None;
            };

            Some((format!("{platform}-{architecture}"), name.clone()))
        })
        .collect();

    BetaVersion {
        version,
        tag: release.tag_name.clone(),
        channel,
        sdk_version: "unknown".to_string(),
        assets,
        published_at: release.published_at.clone(),
    }
}

pub(crate) fn detect_platform() -> String {
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "macos"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "unknown"
    };
    format!("{os}-{arch}")
}
