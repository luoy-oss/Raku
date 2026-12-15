//! 插件注册表、GitHub Release 查询、版本解析与插件下载安装。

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
    // 获取可用镜像列表（优先用户选择，否则按延迟排序）
    let available_mirrors =
        get_available_mirrors(&state.mirror_cache, &state.user_selected_mirror, "raw").await;

    let registry = match fetch_registry_with_mirrors(&available_mirrors).await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"ok": false, "message": format!("获取注册表失败: {e}")})),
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
        let latest = plugin.versions.first();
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

        let mut available_plugin = AvailablePlugin {
            name: name.clone(),
            description: plugin.description.clone(),
            repo: plugin.repo.clone(),
            tags: plugin.tags.clone(),
            latest_version: latest_version.clone(),
            sdk_version: latest.map(|v| v.sdk_version.clone()).unwrap_or_default(),
            installed,
            installed_version,
            has_update,
            versions: plugin.versions.clone(),
            has_beta: false,
            beta_versions: Vec::new(),
        };

        // 如果请求包含测试版，从 GitHub API 获取
        if include_beta {
            match fetch_beta_releases(&state.beta_cache, &plugin.repo).await {
                Ok(releases) => {
                    let beta_versions: Vec<BetaVersion> =
                        releases.iter().map(convert_to_beta_version).collect();
                    available_plugin.has_beta = !beta_versions.is_empty();
                    available_plugin.beta_versions = beta_versions;
                }
                Err(e) => {
                    // 静默降级，不影响稳定版功能
                    warn!("获取 {} 的测试版信息失败: {}", name, e);
                }
            }
        }

        available.push(available_plugin);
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
    // 获取可用镜像列表（优先用户选择，否则按延迟排序）
    let available_mirrors =
        get_available_mirrors(&state.mirror_cache, &state.user_selected_mirror, "raw").await;

    let registry = match fetch_registry_with_mirrors(&available_mirrors).await {
        Ok(r) => r,
        Err(e) => {
            return json_err(StatusCode::BAD_GATEWAY, &format!("获取注册表失败: {e}"))
                .into_response();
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
    match fetch_beta_releases(&state.beta_cache, &plugin.repo).await {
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
    if let Ok(releases) = fetch_beta_releases(&state.beta_cache, &plugin.repo).await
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
    let available_mirrors =
        get_available_mirrors(&state.mirror_cache, &state.user_selected_mirror, "release").await;
    let download_urls = build_mirrored_urls(
        &primary_url,
        &available_mirrors
            .iter()
            .map(|mirror| mirror.as_str())
            .collect::<Vec<_>>(),
    );

    let _ = state.progress_tx.send(DownloadProgress {
        plugin_name: name.to_string(),
        status: "downloading".to_string(),
        message: format!("正在下载 {name} v{}...", version.version),
        progress: Some(0.0),
    });

    let (bytes, _used_url) =
        match download_with_fallback(&download_urls, &state.progress_tx, name).await {
            Ok(downloaded) => downloaded,
            Err(error) => {
                let _ = state.progress_tx.send(DownloadProgress {
                    plugin_name: name.to_string(),
                    status: "error".to_string(),
                    message: format!("下载失败: {error}"),
                    progress: None,
                });
                return Err(format!("下载失败: {error}"));
            }
        };

    Ok((asset_name.clone(), bytes))
}

/// 从注册表安装指定版本（`?version=` 留空 = 最新稳定版）
pub(crate) async fn api_plugin_install(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
    Query(q): Query<InstallQuery>,
) -> impl IntoResponse {
    let available_mirrors =
        get_available_mirrors(&state.mirror_cache, &state.user_selected_mirror, "raw").await;
    let registry = match fetch_registry_with_mirrors(&available_mirrors).await {
        Ok(registry) => registry,
        Err(error) => {
            return json_err(StatusCode::BAD_GATEWAY, &format!("获取注册表失败: {error}"));
        }
    };
    let Some(plugin) = registry.plugins.get(&name) else {
        return json_err(StatusCode::NOT_FOUND, &format!("插件 {name} 不在注册表中"));
    };

    let version = match resolve_plugin_version(&state, plugin, q.version.as_deref()).await {
        Ok(version) => version,
        Err(error) => return json_err(StatusCode::NOT_FOUND, &error),
    };
    let (asset_name, bytes) =
        match fetch_plugin_artifact(&state, &name, &plugin.repo, &version).await {
            Ok(artifact) => artifact,
            Err(error) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &error),
        };

    let dir = PathBuf::from(&state.plugin_dir);
    let enabled = find_enabled_file(&dir, &name);
    let disabled = find_disabled_file(&dir, &name);
    if enabled.is_some() {
        let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
        match manager.disable_plugin(&name, true).await {
            Ok(message) => info!("{message}"),
            Err(error) if !error.contains("已经是禁用状态") && !error.contains("未在运行") =>
            {
                return json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("卸载旧插件失败: {error}"),
                );
            }
            Err(error) => warn!("插件 {name} 运行时状态: {error}"),
        }
    }

    let old_paths: Vec<PathBuf> = enabled.into_iter().chain(disabled).collect();
    let target = match replace_plugin_file(&dir, &asset_name, &bytes, &old_paths) {
        Ok(target) => target,
        Err(error) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    save_installed_version(&state.plugin_dir, &name, &version.version);

    // 自动加载插件（无需重启）
    let config_entries = crate::config::LNConfig::load()
        .map(|config| config.plugins.plugins)
        .unwrap_or_default();
    match crate::plugin::enable_plugin(&name, &target, &config_entries).await {
        Ok(message) => {
            info!("插件 {name} 已自动加载: {message}");
            let text = format!("插件 {name} v{} 安装成功并已加载", version.version);
            let _ = state.progress_tx.send(DownloadProgress {
                plugin_name: name.clone(),
                status: "success".to_string(),
                message: text.clone(),
                progress: Some(1.0),
            });
            json_ok(&text)
        }
        Err(error) => {
            warn!("插件 {name} 安装成功但自动加载失败: {error}");
            let text = format!(
                "插件 {name} v{} 安装成功，但自动加载失败: {error}",
                version.version
            );
            let _ = state.progress_tx.send(DownloadProgress {
                plugin_name: name.clone(),
                status: "success".to_string(),
                message: text.clone(),
                progress: Some(1.0),
            });
            json_ok(&text)
        }
    }
}

/// 带镜像 fallback 的 HTTP GET 请求
///
/// 依次尝试每个 URL，返回第一个成功的响应文本。
/// 所有 URL 都失败时，返回最后一个错误。
pub(crate) async fn fetch_with_fallback(urls: &[String]) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;

    let mut last_err = String::new();
    for url in urls {
        match client
            .get(url)
            .header("User-Agent", "luo9-bot")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(body) => return Ok(body),
                Err(e) => last_err = format!("读取响应失败 ({url}): {e}"),
            },
            Ok(resp) => {
                last_err = format!("HTTP {} ({url})", resp.status());
                warn!("镜像请求失败: {}", last_err);
            }
            Err(e) => {
                last_err = format!("请求失败 ({url}): {e}");
                warn!("镜像请求失败: {}", last_err);
            }
        }
    }
    Err(last_err)
}

/// 带镜像 fallback 的文件下载
///
/// 依次尝试每个 URL，返回第一个成功的响应字节和使用的 URL。
/// 支持流式进度推送。
pub(crate) async fn download_with_fallback(
    urls: &[String],
    progress_tx: &broadcast::Sender<DownloadProgress>,
    plugin_name: &str,
) -> Result<(Vec<u8>, String), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS * 2))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;

    let total_urls = urls.len();
    let mut last_err = String::new();

    for (i, url) in urls.iter().enumerate() {
        // 发送尝试进度：build_mirrored_urls 把原始直连地址放在最后一项
        let progress = (i as f32) / (total_urls as f32) * 0.8;
        let is_mirror = i + 1 < total_urls;
        let source = if is_mirror { "镜像" } else { "直连" };
        let host = url.split('/').nth(2).unwrap_or("...");
        let _ = progress_tx.send(DownloadProgress {
            plugin_name: plugin_name.to_string(),
            status: "downloading".to_string(),
            message: format!("正在尝试{source}: {host}"),
            progress: Some(progress),
        });

        match client
            .get(url)
            .header("User-Agent", "luo9-bot")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let total_size = resp.content_length().unwrap_or(0);
                let mut bytes = Vec::new();
                let mut downloaded: u64 = 0;
                let mut last_report = std::time::Instant::now();
                let mut stream_interrupted = false;

                // 流式读取
                use futures_util::StreamExt;
                let mut stream = resp.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    match chunk {
                        Ok(data) => {
                            bytes.extend_from_slice(&data);
                            downloaded += data.len() as u64;

                            // 每 200ms 推送一次进度
                            if last_report.elapsed().as_millis() > 200 || downloaded == total_size {
                                let progress = if total_size > 0 {
                                    0.8 + (downloaded as f32 / total_size as f32) * 0.15
                                } else {
                                    0.85
                                };
                                let _ = progress_tx.send(DownloadProgress {
                                    plugin_name: plugin_name.to_string(),
                                    status: "downloading".to_string(),
                                    message: format!(
                                        "已下载 {:.1} / {:.1} KB",
                                        downloaded as f64 / 1024.0,
                                        total_size as f64 / 1024.0
                                    ),
                                    progress: Some(progress),
                                });
                                last_report = std::time::Instant::now();
                            }
                        }
                        Err(e) => {
                            last_err = format!("下载中断 ({url}): {e}");
                            warn!("镜像下载失败: {}", last_err);
                            stream_interrupted = true;
                            break;
                        }
                    }
                }

                // 连接中途断开时流也会正常结束，必须同时看错误标记和 Content-Length；
                // 只比较已经累积的字节数会把截断文件当成成功。
                let complete = !stream_interrupted
                    && downloaded > 0
                    && (total_size == 0 || downloaded == total_size);
                if complete {
                    // 下载成功
                    let _ = progress_tx.send(DownloadProgress {
                        plugin_name: plugin_name.to_string(),
                        status: "downloading".to_string(),
                        message: format!("下载完成: {:.1} KB", downloaded as f64 / 1024.0),
                        progress: Some(0.95),
                    });
                    return Ok((bytes, url.clone()));
                }
                if !stream_interrupted {
                    last_err =
                        format!("下载不完整 ({url}): 已收到 {downloaded} / {total_size} 字节");
                    warn!("镜像下载不完整: {}", last_err);
                }
            }
            Ok(resp) => {
                last_err = format!("HTTP {} ({url})", resp.status());
                warn!("镜像下载失败: {}", last_err);
            }
            Err(e) => {
                last_err = format!("请求失败 ({url}): {e}");
                warn!("镜像下载失败: {}", last_err);
            }
        }
    }
    Err(last_err)
}

pub(crate) async fn fetch_registry_with_mirrors(mirrors: &[String]) -> Result<Registry, String> {
    let mirror_refs: Vec<&str> = mirrors.iter().map(|s| s.as_str()).collect();
    let urls = build_mirrored_urls(REGISTRY_URL, &mirror_refs);
    let body = fetch_with_fallback(&urls).await?;
    serde_json::from_str(&body).map_err(|e| format!("解析注册表失败: {e}"))
}

/// GitHub API 缓存 TTL（秒）
pub(crate) const BETA_CACHE_TTL_SECS: u64 = 86400; // 24 小时（减少 API 请求次数，避免速率限制）

/// 从 GitHub API 获取指定仓库的预发布 releases
pub(crate) async fn fetch_beta_releases(
    cache: &Arc<RwLock<HashMap<String, BetaCacheEntry>>>,
    repo: &str,
) -> Result<Vec<GitHubRelease>, String> {
    // 1. 检查缓存
    let cached_etag = {
        let cache_read = cache.read().await;
        if let Some(entry) = cache_read.get(repo) {
            if entry.fetched_at.elapsed().as_secs() < BETA_CACHE_TTL_SECS {
                info!("命中测试版缓存: {} ({}条)", repo, entry.releases.len());
                return Ok(entry.releases.clone());
            }
            entry.etag.clone()
        } else {
            None
        }
    };

    // 2. 调用 GitHub API（直连，无镜像支持）
    let url = format!("https://api.github.com/repos/{}/releases", repo);
    info!("正在获取测试版信息: {}", url);

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS * 2)) // API 超时更长
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;

    let mut request = client
        .get(&url)
        .header("User-Agent", "luo9-bot")
        .header("Accept", "application/vnd.github.v3+json");

    // 使用 ETag 进行条件请求
    if let Some(etag) = &cached_etag {
        request = request.header("If-None-Match", etag);
    }

    let resp = request.send().await.map_err(|e| {
        warn!("GitHub API 请求失败: {} - {}", repo, e);
        format!("GitHub API 请求失败: {e}")
    })?;

    // 304 Not Modified - 使用缓存数据
    if resp.status() == 304 {
        info!("GitHub API 304 Not Modified: {}", repo);
        let cache_read = cache.read().await;
        if let Some(entry) = cache_read.get(repo) {
            return Ok(entry.releases.clone());
        }
    }

    if !resp.status().is_success() {
        let status = resp.status();
        if status.as_u16() == 403 {
            warn!("GitHub API 速率限制: {}", repo);
            return Err("GitHub API 速率限制（未认证每小时60次），请稍后重试".to_string());
        }
        warn!("GitHub API 请求失败: {} HTTP {}", repo, status);
        return Err(format!("GitHub API 请求失败: HTTP {}", status));
    }

    // 获取 ETag
    let new_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let all_releases: Vec<GitHubRelease> = resp
        .json()
        .await
        .map_err(|e| format!("解析 GitHub API 响应失败: {e}"))?;

    info!("获取到 {} 个 releases: {}", all_releases.len(), repo);

    // 3. 过滤预发布版本（排除 draft）
    let beta_releases: Vec<GitHubRelease> = all_releases
        .into_iter()
        .filter(|r| r.prerelease && !r.draft)
        .collect();

    info!("过滤后 {} 个测试版 releases: {}", beta_releases.len(), repo);

    // 4. 更新缓存（保留旧 ETag 如果没有新的）
    {
        let mut cache_write = cache.write().await;
        cache_write.insert(
            repo.to_string(),
            BetaCacheEntry {
                releases: beta_releases.clone(),
                fetched_at: std::time::Instant::now(),
                etag: new_etag.or(cached_etag),
            },
        );
    }

    Ok(beta_releases)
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
