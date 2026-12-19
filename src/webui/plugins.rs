//! 已安装插件的扫描、启用/禁用/热重载、上传、删除与优先级管理。

use super::*;

pub(crate) async fn api_status(State(state): State<Arc<WebuiState>>) -> impl IntoResponse {
    let plugins = scan_plugins(&state.plugin_dir);
    let ws_connected = crate::plugin::sender::is_connected().await;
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

    // 从插件管理器获取运行时信息与「为什么没在跑」的原因
    let manager = crate::plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
    plugins.iter_mut().for_each(|plugin| {
        if let Some(info) = manager.get_plugin_info(&plugin.name) {
            plugin.version = info.version.clone();
            plugin.priority = info.priority;
            plugin.block_enabled = info.block_enabled;
            plugin.active = info.active;
        }
        if let Some(failure) = manager.load_failure_of(&plugin.name) {
            plugin.load_error = Some(failure.message());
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
    let lifecycle = crate::plugin::PluginLifecycle::lock().await;

    // 重命名文件：与运行时加载放在同一个生命周期事务里，避免和更新/删除交叉
    if let Err(e) = fs::rename(&disabled_path, &enabled_path) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, &format!("启用失败: {e}"));
    }

    // 运行时加载插件
    let config = crate::config::LNConfig::load();
    let config_entries = config
        .as_ref()
        .map(|c| c.plugins.plugins.clone())
        .unwrap_or_default();
    match lifecycle
        .enable(&name, &enabled_path, &config_entries)
        .await
    {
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

    // 运行时禁用：在生命周期事务里等线程退出（最多 500ms），等待不占用管理器锁
    let lifecycle = crate::plugin::PluginLifecycle::lock().await;
    match lifecycle.disable(&name).await {
        Ok(msg) => info!("{msg}"),
        Err(e) => {
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("运行时禁用失败: {e}"),
            );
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
pub(crate) async fn api_plugin_reload(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let config = crate::config::LNConfig::load();
    let config_entries = config
        .as_ref()
        .map(|c| c.plugins.plugins.clone())
        .unwrap_or_default();
    let plugin_dir = PathBuf::from(&state.plugin_dir);

    match crate::plugin::reload_plugin(&name, &plugin_dir, &config_entries).await {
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
        // 只接受纯插件文件名：禁止路径分隔符与 ..，并复用加载器的扩展名口径
        let Some(file_name) = field.file_name().and_then(sanitize_upload_name) else {
            continue;
        };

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
            "未收到有效的插件文件（支持 .dll / .so / .py / .jar / .js）",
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

    // 如果插件是启用状态，先在生命周期事务里卸载：等待线程退出有 5 秒上限，
    // 超时直接中止删除，避免删掉仍在使用的插件文件。
    let lifecycle = crate::plugin::PluginLifecycle::lock().await;
    if enabled.is_some() {
        let report = match lifecycle.stop_for_replace(&name).await {
            Ok(report) => report,
            Err(e) => {
                warn!("插件 {} 运行时卸载失败: {}", name, e);
                return json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("卸载插件 {name} 失败: {e}"),
                );
            }
        };
        if !report.exited {
            let message = format!("{}；已取消删除，旧文件保持不变", report.message);
            warn!("插件 {} 运行时卸载失败: {}", name, message);
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, &message);
        }
        info!("{}", report.message);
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

pub(crate) fn find_enabled_file(dir: &std::path::Path, name: &str) -> Option<PathBuf> {
    crate::plugin::loader::find_plugin_file(dir, name, false)
}

pub(crate) fn find_disabled_file(dir: &std::path::Path, name: &str) -> Option<PathBuf> {
    crate::plugin::loader::find_plugin_file(dir, name, true)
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
                    if !path.is_file() {
                        return None;
                    }
                    let file_name = path.file_name()?.to_string_lossy();
                    let name = extract_plugin_name(&file_name)?;

                    Some(PluginInfo {
                        name,
                        file: file_name.to_string(),
                        enabled: !file_name.ends_with(".disabled"),
                        version: String::new(),
                        priority: 0,
                        block_enabled: false,
                        active: false,
                        load_error: None,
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

/// 校验上传/下载得到的插件文件名：只接受纯文件名，拒绝目录分隔符与 `.`/`..`。
pub(crate) fn sanitize_upload_name(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
        return None;
    }
    if raw == "." || raw == ".." {
        return None;
    }
    crate::plugin::loader::plugin_name_from_file_name(raw)?;
    Some(raw.to_string())
}

/// 把新插件内容原子替换到插件目录。
///
/// 先写同目录临时文件，再把旧文件改名为备份，最后用临时文件替换目标；任何一步失败
/// 都会还原旧文件。成功后才清掉备份，避免下载失败或落盘失败把已安装插件弄丢。
pub(crate) fn replace_plugin_file(
    dir: &std::path::Path,
    asset_name: &str,
    bytes: &[u8],
    old_paths: &[PathBuf],
) -> Result<PathBuf, String> {
    let Some(file_name) = sanitize_upload_name(asset_name) else {
        return Err(format!("插件文件名不合法: {asset_name}"));
    };
    if let Err(error) = fs::create_dir_all(dir) {
        return Err(format!("创建插件目录失败: {error}"));
    }

    let stamp = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    );
    let temp = dir.join(format!(".{file_name}.{stamp}.tmp"));
    if let Err(error) = fs::write(&temp, bytes) {
        let _ = fs::remove_file(&temp);
        return Err(format!("保存插件文件失败: {error}"));
    }

    let target = dir.join(&file_name);
    if target.is_dir() {
        let _ = fs::remove_file(&temp);
        return Err(format!("插件目标路径是目录: {}", target.display()));
    }
    let mut all_old: Vec<PathBuf> = Vec::new();
    for path in old_paths {
        if !all_old.contains(path) {
            all_old.push(path.clone());
        }
    }
    if target.exists() && !all_old.contains(&target) {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "目标插件文件已存在但未纳入替换列表: {}",
            target.display()
        ));
    }

    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (index, old_path) in all_old.iter().enumerate() {
        if !old_path.exists() {
            continue;
        }
        let old_name = old_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("old-{index}"));
        let backup = dir.join(format!(".{old_name}.{stamp}.bak.{index}"));
        if let Err(error) = fs::rename(old_path, &backup) {
            restore_backups(&backups);
            let _ = fs::remove_file(&temp);
            return Err(format!("备份旧插件文件失败: {error}"));
        }
        backups.push((old_path.clone(), backup));
    }

    match fs::rename(&temp, &target) {
        Ok(()) => {
            for (_, backup) in backups {
                let _ = fs::remove_file(backup);
            }
            Ok(target)
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            restore_backups(&backups);
            Err(format!("替换插件文件失败: {error}"))
        }
    }
}

fn restore_backups(backups: &[(PathBuf, PathBuf)]) {
    for (original, backup) in backups.iter().rev() {
        let _ = fs::rename(backup, original);
    }
}

/// 从文件名推导插件名（含 `.disabled` 变体）。
///
/// 直接复用加载器的口径：WebUI 列表、启用/禁用/删除的文件定位、`[[plugins.plugins]].name`
/// 必须与宿主实际加载的插件名完全一致，否则同一个文件会出现两个名字。
pub(crate) fn extract_plugin_name(file_name: &str) -> Option<String> {
    crate::plugin::loader::plugin_name_from_file_name(file_name)
}
