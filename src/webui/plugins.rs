//! 已安装插件的扫描、启用/禁用/热重载、上传、删除与优先级管理。

use super::*;
use super::mirrors::*;
use super::registry::*;

pub(crate) async fn api_status(State(state): State<Arc<WebuiState>>) -> impl IntoResponse {
    let plugins = scan_plugins(&state.plugin_dir);
    let ws_connected = crate::plugin::sender::is_connected().await;
    *state.ws_connected.write().await = ws_connected;
    let resp = StatusResponse {
        start_timestamp: state.start_timestamp,
        plugin_count: plugins.len(),
        plugins,
        plugin_dir: state.plugin_dir.clone(),
        bot_version: env!("CARGO_PKG_VERSION").to_string(),
        webui_version: WEBUI_VERSION.to_string(),
        ws_connected,
    };
    Json(resp)
}

pub(crate) async fn api_plugins(State(state): State<Arc<WebuiState>>) -> impl IntoResponse {
    let mut plugins = scan_plugins(&state.plugin_dir);

    // 从插件管理器获取运行时信息
    let manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
    plugins.iter_mut().for_each(|plugin| {
        if let Some(info) = manager.get_plugin_info(&plugin.name) {
            plugin.version = info.version.clone();
            plugin.priority = info.priority;
            plugin.block_enabled = info.block_enabled;
            plugin.active = info.active;
        }
    });

    Json(plugins)
}

/// 获取插件统计信息
pub(crate) async fn api_plugin_stats() -> impl IntoResponse {
    let manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
    let stats = manager.get_all_stats();
    Json(stats)
}

pub(crate) async fn api_plugin_enable(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);

    let disabled_path = find_disabled_file(&dir, &name);
    let Some(disabled_path) = disabled_path else {
        return json_err(StatusCode::NOT_FOUND, &format!("未找到禁用的插件 {name}"));
    };

    let original_name = disabled_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_end_matches(".disabled")
        .to_string();
    let enabled_path = dir.join(&original_name);

    // 重命名文件
    if let Err(e) = fs::rename(&disabled_path, &enabled_path) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, &format!("启用失败: {e}"));
    }

    // 运行时加载插件
    let config = crate::config::LNConfig::load();
    let config_entries = config
        .as_ref()
        .map(|c| c.plugins.plugins.clone())
        .unwrap_or_default();
    match crate::plugin::enable_plugin(&name, &enabled_path, &config_entries).await {
        Ok(msg) => {
            info!("{}", msg);
            json_ok(&format!("插件 {name} 已启用并加载"))
        }
        Err(e) => {
            warn!("插件 {name} 文件已恢复但运行时加载失败: {e}");
            json_ok(&format!("插件 {name} 文件已恢复，但运行时加载失败: {e}"))
        }
    }
}

pub(crate) async fn api_plugin_disable(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);

    let enabled_path = find_enabled_file(&dir, &name);
    let Some(enabled_path) = enabled_path else {
        return json_err(StatusCode::NOT_FOUND, &format!("未找到插件 {name}"));
    };

    let file_name = enabled_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let disabled_path = dir.join(format!("{file_name}.disabled"));

    // 运行时禁用（取消订阅，等待线程退出，释放 DLL 锁）
    {
        let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
        match manager.disable_plugin(&name, false).await {
            Ok(msg) => info!("{}", msg),
            Err(e) => {
                // 如果不是"已经禁用"的错误，则中止文件重命名
                if !e.contains("已经是禁用状态") {
                    return json_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("运行时禁用失败: {e}"),
                    );
                }
                warn!("插件 {} 运行时状态: {}", name, e);
            }
        }
    }

    // 文件重命名（持久化）
    if let Err(e) = fs::rename(&enabled_path, &disabled_path) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, &format!("禁用失败: {e}"));
    }

    info!("插件已禁用: {name}");
    json_ok(&format!("插件 {name} 已禁用"))
}

/// 热重载插件
pub(crate) async fn api_plugin_reload(Path(name): Path<String>) -> impl IntoResponse {
    let config = crate::config::LNConfig::load();
    let config_entries = config
        .as_ref()
        .map(|c| c.plugins.plugins.clone())
        .unwrap_or_default();

    match crate::plugin::reload_plugin(&name, &config_entries).await {
        Ok(msg) => {
            info!("{}", msg);
            json_ok(&msg)
        }
        Err(e) => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("热重载失败: {e}"),
        ),
    }
}

/// 更新插件到指定版本（`?version=` 留空 = 最新稳定版；可指定任意测试版）
///
/// 已安装插件换版本的唯一写路径：先禁用正在运行的实例（释放 .so/.dll 映射），
/// 再删旧文件、下载、落盘，最后按原状态重新加载。直接覆盖正在加载的库文件
/// 是不安全的，这正是"换测试版只能卸载重装"的由来。
pub(crate) async fn api_plugin_update(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
    Query(q): Query<InstallQuery>,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);
    let enabled_path = find_enabled_file(&dir, &name);
    let disabled_path = find_disabled_file(&dir, &name);
    if enabled_path.is_none() && disabled_path.is_none() {
        return json_err(StatusCode::NOT_FOUND, &format!("插件 {name} 未安装"));
    }
    let was_enabled = enabled_path.is_some();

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

    // 版本记录比文件名可靠：文件名里没有版本号
    let installed_version = load_installed_versions(&state.plugin_dir).get(&name).cloned();
    if installed_version.as_deref() == Some(version.version.as_str()) {
        return json_ok(&format!(
            "插件 {name} 已经是 v{}，无需更新",
            version.version
        ));
    }

    info!("正在更新插件: {name} -> v{}", version.version);

    // 启用中的插件先禁用（强制等待线程退出，确保 DLL 解锁）
    if was_enabled {
        let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
        match manager.disable_plugin(&name, true).await {
            Ok(message) => info!("{message}"),
            Err(error) => {
                if !error.contains("已经是禁用状态") {
                    return json_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("禁用插件失败: {error}"),
                    );
                }
            }
        }
    }

    // 删掉旧文件（启用态是原名，禁用态是 .disabled，两处都清）
    for path in [enabled_path, disabled_path].into_iter().flatten() {
        if path.exists()
            && let Err(error) = fs::remove_file(&path)
        {
            warn!("删除旧插件文件失败 {}: {error}", path.display());
        }
    }

    let target = match download_plugin_version(&state, &name, &plugin.repo, &version).await {
        Ok(target) => target,
        Err(error) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &error),
    };
    info!("插件更新成功: {name} v{}", version.version);

    if !was_enabled {
        let text = format!(
            "插件 {name} v{} 更新成功（插件处于禁用状态，未加载）",
            version.version
        );
        let _ = state.progress_tx.send(DownloadProgress {
            plugin_name: name.clone(),
            status: "success".to_string(),
            message: text.clone(),
            progress: Some(1.0),
        });
        return json_ok(&text);
    }

    let config_entries = crate::config::LNConfig::load()
        .map(|config| config.plugins.plugins)
        .unwrap_or_default();
    let text = match crate::plugin::enable_plugin(&name, &target, &config_entries).await {
        Ok(message) => {
            info!("插件 {name} 已重新加载: {message}");
            format!("插件 {name} v{} 更新成功并已加载", version.version)
        }
        Err(error) => {
            warn!("插件 {name} 更新成功但重新加载失败: {error}");
            format!(
                "插件 {name} v{} 更新成功，但重新加载失败: {error}",
                version.version
            )
        }
    };
    let _ = state.progress_tx.send(DownloadProgress {
        plugin_name: name.clone(),
        status: "success".to_string(),
        message: text.clone(),
        progress: Some(1.0),
    });
    json_ok(&text)
}

/// 设置插件优先级
pub(crate) async fn api_plugin_priority(
    Path(name): Path<String>,
    Json(req): Json<PriorityRequest>,
) -> impl IntoResponse {
    let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
    match manager.update_priority(&name, req.priority) {
        Ok(()) => {
            // 更新分发列表
            let entries = manager.get_dispatch_list();
            drop(manager);
            crate::plugin::update_dispatch_list(entries);

            // 持久化到配置文件
            let mut config = match crate::config::LNConfig::load() {
                Ok(c) => c,
                Err(e) => {
                    return json_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("加载配置失败: {e}"),
                    );
                }
            };
            config.upsert_plugin_entry(crate::config::PluginEntry {
                name: name.clone(),
                priority: req.priority,
                block_enabled: config
                    .get_plugin_entry(&name)
                    .map(|e| e.block_enabled)
                    .unwrap_or(false),
            });
            if let Err(e) = config.save() {
                return json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("保存配置失败: {e}"),
                );
            }

            json_ok(&format!("插件 {name} 优先级已设置为 {}", req.priority))
        }
        Err(e) => json_err(StatusCode::NOT_FOUND, &e),
    }
}

/// 设置插件消息阻断
pub(crate) async fn api_plugin_block(
    Path(name): Path<String>,
    Json(req): Json<BlockRequest>,
) -> impl IntoResponse {
    let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
    match manager.update_block(&name, req.block_enabled) {
        Ok(()) => {
            // 更新分发列表
            let entries = manager.get_dispatch_list();
            drop(manager);
            crate::plugin::update_dispatch_list(entries);

            // 持久化到配置文件
            let mut config = match crate::config::LNConfig::load() {
                Ok(c) => c,
                Err(e) => {
                    return json_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &format!("加载配置失败: {e}"),
                    );
                }
            };
            config.upsert_plugin_entry(crate::config::PluginEntry {
                name: name.clone(),
                priority: config
                    .get_plugin_entry(&name)
                    .map(|e| e.priority)
                    .unwrap_or(0),
                block_enabled: req.block_enabled,
            });
            if let Err(e) = config.save() {
                return json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("保存配置失败: {e}"),
                );
            }

            let status = if req.block_enabled {
                "启用"
            } else {
                "禁用"
            };
            json_ok(&format!("插件 {name} 消息阻断已{status}"))
        }
        Err(e) => json_err(StatusCode::NOT_FOUND, &e),
    }
}

pub(crate) async fn api_plugin_upload(
    State(state): State<Arc<WebuiState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);
    if !dir.exists()
        && let Err(e) = fs::create_dir_all(&dir)
    {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("创建目录失败: {e}"),
        );
    }

    let mut saved_count = 0;
    while let Some(field) = multipart.next_field().await.unwrap_or(None) {
        let file_name = match field.file_name() {
            Some(name) => name.to_string(),
            None => continue,
        };

        let lower = file_name.to_lowercase();
        if !lower.ends_with(".dll") && !lower.ends_with(".so") {
            continue;
        }

        let data = match field.bytes().await {
            Ok(d) => d,
            Err(_) => continue,
        };

        let target = dir.join(&file_name);
        if let Err(e) = fs::write(&target, &data) {
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("保存文件失败: {e}"),
            );
        }

        info!("插件已上传: {} ({} 字节)", file_name, data.len());
        saved_count += 1;
    }

    if saved_count == 0 {
        return json_err(
            StatusCode::BAD_REQUEST,
            "未收到有效的插件文件（需要 .dll 或 .so）",
        );
    }

    json_ok(&format!("已上传 {saved_count} 个插件文件，重启后生效"))
}

pub(crate) async fn api_plugin_delete(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);

    let enabled = find_enabled_file(&dir, &name);
    let disabled = find_disabled_file(&dir, &name);

    if enabled.is_none() && disabled.is_none() {
        return json_err(StatusCode::NOT_FOUND, &format!("未找到插件 {name}"));
    }

    // 如果插件是启用状态，先运行时卸载（取消订阅、强制等待线程退出、释放 DLL 锁）
    if enabled.is_some() {
        let mut manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
        match manager.disable_plugin(&name, true).await {
            Ok(msg) => info!("{}", msg),
            Err(e) => {
                if !e.contains("已经是禁用状态") {
                    warn!("插件 {} 运行时卸载失败: {}", name, e);
                    // 继续尝试删除文件
                }
            }
        }
    }

    // 删除文件
    let mut deleted = 0;
    if let Some(path) = enabled {
        match fs::remove_file(&path) {
            Ok(_) => {
                info!("已删除插件文件: {}", path.display());
                deleted += 1;
            }
            Err(e) => {
                warn!("删除插件文件失败 {}: {}", path.display(), e);
            }
        }
    }
    if let Some(path) = disabled {
        match fs::remove_file(&path) {
            Ok(_) => {
                info!("已删除禁用插件文件: {}", path.display());
                deleted += 1;
            }
            Err(e) => {
                warn!("删除禁用插件文件失败 {}: {}", path.display(), e);
            }
        }
    }

    if deleted == 0 {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("删除插件 {name} 失败"),
        );
    }

    // 删除版本信息
    remove_installed_version(&state.plugin_dir, &name);

    match crate::config::LNConfig::load() {
        Ok(mut config) => {
            config.plugins.plugins.retain(|entry| entry.name != name);
            if let Err(error) = config.save() {
                warn!("删除插件配置失败: {}", error);
            }
        }
        Err(error) => warn!("加载插件配置失败: {}", error),
    }

    json_ok(&format!("插件 {name} 已卸载并删除 {deleted} 个文件"))
}

pub(crate) fn find_enabled_file(dir: &PathBuf, name: &str) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }

    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name().is_some_and(|file_name| {
                let file_name = file_name.to_string_lossy();
                !file_name.ends_with(".disabled") && extract_plugin_name(&file_name) == Some(name)
            })
        })
}

pub(crate) fn find_disabled_file(dir: &PathBuf, name: &str) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }

    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name().is_some_and(|file_name| {
                let file_name = file_name.to_string_lossy();
                file_name.ends_with(".disabled")
                    && extract_plugin_name(file_name.trim_end_matches(".disabled")) == Some(name)
            })
        })
}

pub(crate) fn scan_plugins(plugin_dir: &str) -> Vec<PluginInfo> {
    let dir = PathBuf::from(plugin_dir);
    if !dir.exists() {
        return Vec::new();
    }

    fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let file_name = path.file_name()?.to_string_lossy();
                    let name = extract_plugin_name(&file_name)?;

                    Some(PluginInfo {
                        name: name.to_string(),
                        file: file_name.to_string(),
                        enabled: !file_name.ends_with(".disabled"),
                        version: String::new(),
                        priority: 0,
                        block_enabled: false,
                        active: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 获取版本文件路径
pub(crate) fn versions_file_path(plugin_dir: &str) -> PathBuf {
    PathBuf::from(plugin_dir).join(".versions.json")
}

/// 读取已安装插件版本信息
pub(crate) fn load_installed_versions(plugin_dir: &str) -> HashMap<String, String> {
    let path = versions_file_path(plugin_dir);
    if let Ok(content) = fs::read_to_string(&path) {
        serde_json::from_str(&content).unwrap_or_default()
    } else {
        HashMap::new()
    }
}

/// 保存已安装插件版本信息
pub(crate) fn save_installed_version(plugin_dir: &str, name: &str, version: &str) {
    let mut versions = load_installed_versions(plugin_dir);
    versions.insert(name.to_string(), version.to_string());
    let path = versions_file_path(plugin_dir);
    if let Ok(content) = serde_json::to_string_pretty(&versions) {
        let _ = fs::write(&path, content);
    }
}

/// 删除已安装插件版本信息
pub(crate) fn remove_installed_version(plugin_dir: &str, name: &str) {
    let mut versions = load_installed_versions(plugin_dir);
    versions.remove(name);
    let path = versions_file_path(plugin_dir);
    if let Ok(content) = serde_json::to_string_pretty(&versions) {
        let _ = fs::write(&path, content);
    }
}

pub(crate) fn extract_plugin_name(file_name: &str) -> Option<&str> {
    if file_name.ends_with(".disabled") {
        let base = file_name.trim_end_matches(".disabled");
        return extract_plugin_name(base);
    }
    if cfg!(target_os = "windows") {
        if file_name.ends_with(".dll") {
            return Some(file_name.trim_end_matches(".dll"));
        }
    } else if file_name.ends_with(".so") {
        let name = file_name.trim_end_matches(".so");
        return Some(name.strip_prefix("lib").unwrap_or(name));
    }
    None
}

