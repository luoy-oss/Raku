//! 插件注册表、GitHub Release 查询、版本解析与插件下载安装。

use super::beta::*;
use super::download::*;
use super::mirrors::*;
use super::plugins::*;
use super::semver::*;
use super::*;
use tracing::trace;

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
        let mut results: Vec<(usize, Result<Vec<GitHubRelease>, BetaFetchError>)> =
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
        state,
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
        super::update::ReplaceRequest {
            name: &name,
            asset_name: &asset_name,
            bytes: &bytes,
            version: Some(&version.version),
            was_enabled: true,
            wording: &super::update::INSTALL_WORDING,
        },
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
