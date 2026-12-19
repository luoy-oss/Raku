//! 插件版本更新的统一写路径：单插件换版、批量一键更新与待更新筛选。
//!
//! 下载、禁用旧实例、原子替换文件、按原状态重新加载都收在 `update_installed_plugin`，
//! HTTP 处理器只负责解析请求与映射错误。批量入口顺序调用同一个函数，避免出现第二套
//! 换版逻辑；新版本先完整下载成功，再动旧文件，下载失败时已安装版本保持原样。
//! 等待插件线程退出在生命周期事务锁与管理器锁之外完成，不会阻塞 WebUI 的插件列表。

use super::mirrors::*;
use super::plugins::*;
use super::registry::*;
use super::*;
use std::collections::HashSet;

/// 已安装版本是否需要换到 `latest`。
///
/// 版本号由发布流程保证唯一（稳定版与测试版分别递增），所以字符串不等即视为可更新。
/// 没有版本记录（手动上传的插件）按可更新处理，交给下载前的「已经是该版本」检查兜底。
pub(crate) fn needs_update(installed: Option<&str>, latest: &str) -> bool {
    !latest.is_empty() && installed != Some(latest)
}

/// 一键更新的候选：注册表里有稳定版、磁盘上已安装、且版本记录与最新稳定版不同。
///
/// 只读入参，便于单测；返回按插件名排序，保证批量下载顺序稳定、日志可对照。
pub(crate) fn select_update_candidates(
    registry: &Registry,
    installed_versions: &HashMap<String, String>,
    installed_names: &HashSet<String>,
) -> Vec<(String, RegistryVersion)> {
    let mut candidates: Vec<(String, RegistryVersion)> = registry
        .plugins
        .iter()
        .filter(|(name, _)| installed_names.contains(*name))
        .filter_map(|(name, plugin)| {
            let latest = plugin.versions.first()?;
            needs_update(
                installed_versions.get(name).map(String::as_str),
                &latest.version,
            )
            .then(|| (name.clone(), latest.clone()))
        })
        .collect();
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates
}

/// 单插件换版的结果。
pub(crate) enum UpdateOutcome {
    /// 文件已换到目标版本（加载失败时消息里写明原因）
    Updated(String),
    /// 已经是目标版本，没有产生下载
    Unchanged(String),
}

/// 单插件换版的失败原因；HTTP 层据此选择状态码，批量层只记录消息。
pub(crate) enum UpdateError {
    /// 插件文件不在插件目录里
    NotInstalled,
    /// 禁用、下载或落盘失败
    Failed(String),
}

/// 把已安装插件换到指定版本。
///
/// 这是唯一的换版写路径：先完整下载新版字节（失败则旧插件与运行实例都不动），
/// 再进入生命周期事务强制停止运行实例，然后用临时文件原子替换旧文件，最后按原状态重新加载。
/// 等待线程退出发生在生命周期事务锁与管理器锁之外，最多等 5 秒；即使旧线程没有响应取消，
/// 也继续重命名旧文件并加载新实例（旧线程留在后台收尾），避免不处理退订的插件导致无法更新。
pub(crate) async fn update_installed_plugin(
    state: &WebuiState,
    name: &str,
    repo: &str,
    version: &RegistryVersion,
) -> Result<UpdateOutcome, UpdateError> {
    let dir = PathBuf::from(&state.plugin_dir);
    if find_enabled_file(&dir, name).is_none() && find_disabled_file(&dir, name).is_none() {
        return Err(UpdateError::NotInstalled);
    }

    // 版本记录比文件名可靠：文件名里没有版本号
    let installed_version = load_installed_versions(&state.plugin_dir)
        .get(name)
        .cloned();
    if installed_version.as_deref() == Some(version.version.as_str()) {
        return Ok(UpdateOutcome::Unchanged(format!(
            "插件 {name} 已经是 v{}，无需更新",
            version.version
        )));
    }

    info!("正在更新插件: {name} -> v{}", version.version);

    // 先把新版本完整下载到内存，下载失败时不碰旧插件，也不打断正在运行的实例
    let (asset_name, bytes) = fetch_plugin_artifact(state, name, repo, version)
        .await
        .map_err(UpdateError::Failed)?;

    // 从停止等待到重新加载之间持有生命周期事务锁，避免两个换版/删除操作交叉
    let lifecycle = crate::plugin::PluginLifecycle::lock().await;

    // 下载期间插件目录可能被别处改动，进入事务后重新确认目标与版本
    let enabled_path = find_enabled_file(&dir, name);
    let disabled_path = find_disabled_file(&dir, name);
    if enabled_path.is_none() && disabled_path.is_none() {
        return Err(UpdateError::NotInstalled);
    }
    let was_enabled = enabled_path.is_some();
    let installed_version = load_installed_versions(&state.plugin_dir)
        .get(name)
        .cloned();
    if installed_version.as_deref() == Some(version.version.as_str()) {
        return Ok(UpdateOutcome::Unchanged(format!(
            "插件 {name} 已经是 v{}，无需更新",
            version.version
        )));
    }

    // 强制停止：等待在管理器锁之外完成；旧线程不退出也继续替换，交由后台收尾
    let stop_report = lifecycle
        .stop_for_replace(name)
        .await
        .map_err(UpdateError::Failed)?;
    let old_thread_running = !stop_report.exited;
    if old_thread_running {
        warn!("{}；继续替换插件文件并加载新实例", stop_report.message);
    } else {
        info!("{}", stop_report.message);
    }
    let zombie_note = if old_thread_running {
        "（旧实例线程未在 5 秒内退出，已在后台收尾；建议重启宿主清理）"
    } else {
        ""
    };

    let old_paths: Vec<PathBuf> = enabled_path
        .iter()
        .chain(disabled_path.iter())
        .cloned()
        .collect();
    let target =
        replace_plugin_file(&dir, &asset_name, &bytes, &old_paths).map_err(UpdateError::Failed)?;
    save_installed_version(&state.plugin_dir, name, &version.version);
    info!("插件更新成功: {name} v{}", version.version);

    if !was_enabled {
        return Ok(UpdateOutcome::Updated(format!(
            "插件 {name} v{} 更新成功（插件处于禁用状态，未加载）{zombie_note}",
            version.version
        )));
    }

    let config_entries = crate::config::LNConfig::load()
        .map(|config| config.plugins.plugins)
        .unwrap_or_default();
    let text = match lifecycle.enable(name, &target, &config_entries).await {
        Ok(message) => {
            info!("插件 {name} 已重新加载: {message}");
            format!(
                "插件 {name} v{} 更新成功并已加载{zombie_note}",
                version.version
            )
        }
        Err(error) => {
            warn!("插件 {name} 更新成功但重新加载失败: {error}");
            format!(
                "插件 {name} v{} 更新成功，但重新加载失败: {error}{zombie_note}",
                version.version
            )
        }
    };
    Ok(UpdateOutcome::Updated(text))
}

/// 把换版结果推给前端下载进度面板。
pub(crate) fn announce_progress(
    state: &WebuiState,
    plugin_name: &str,
    status: ProgressStatus,
    message: &str,
) {
    let _ = state.progress_tx.send(DownloadProgress::operation(
        plugin_name,
        status,
        message,
        Some(1.0),
    ));
}

/// 单插件更新接口（`?version=` 留空 = 最新稳定版；可指定任意测试版）。
pub(crate) async fn api_plugin_update(
    State(state): State<Arc<WebuiState>>,
    Path(name): Path<String>,
    Query(q): Query<InstallQuery>,
) -> impl IntoResponse {
    let mirror_plan = resolve_mirror_plan(
        &state.mirror_cache,
        &state.user_selected_mirror,
        MirrorKind::Raw,
    )
    .await;
    let registry = match fetch_registry_with_mirrors(&mirror_plan).await {
        Ok(registry) => registry,
        Err(error) => {
            return json_err(StatusCode::BAD_GATEWAY, &format!("获取注册表失败: {error}"))
                .into_response();
        }
    };
    let Some(plugin) = registry.plugins.get(&name) else {
        return json_err(StatusCode::NOT_FOUND, &format!("插件 {name} 不在注册表中"))
            .into_response();
    };
    let version =
        match resolve_plugin_version(&state, plugin, &mirror_plan, q.version.as_deref()).await {
            Ok(version) => version,
            Err(error) => {
                announce_progress(&state, &name, ProgressStatus::Error, &error);
                return json_err(StatusCode::NOT_FOUND, &error).into_response();
            }
        };

    match update_installed_plugin(&state, &name, &plugin.repo, &version).await {
        Ok(UpdateOutcome::Updated(message)) => {
            announce_progress(&state, &name, ProgressStatus::Success, &message);
            json_ok(&message).into_response()
        }
        Ok(UpdateOutcome::Unchanged(message)) => json_ok(&message).into_response(),
        Err(UpdateError::NotInstalled) => {
            let message = format!("插件 {name} 未安装");
            announce_progress(&state, &name, ProgressStatus::Error, &message);
            json_err(StatusCode::NOT_FOUND, &message).into_response()
        }
        Err(UpdateError::Failed(error)) => {
            announce_progress(&state, &name, ProgressStatus::Error, &error);
            json_err(StatusCode::INTERNAL_SERVER_ERROR, &error).into_response()
        }
    }
}

/// 批量更新中单个插件的结果。
#[derive(Serialize)]
pub(crate) struct BatchUpdateItem {
    name: String,
    ok: bool,
    message: String,
}

/// 批量更新汇总。
#[derive(Serialize)]
pub(crate) struct BatchUpdateResponse {
    ok: bool,
    message: String,
    updated: usize,
    skipped: usize,
    failed: usize,
    results: Vec<BatchUpdateItem>,
}

/// 一键更新：把已安装插件逐个升到注册表里的最新稳定版。
///
/// 注册表只拉一次，候选按插件名排序串行下载；单个插件失败只记录结果，不中断批次。
/// 测试版不在批量范围内——整机切到测试通道需要逐个确认，仍走单插件接口。
pub(crate) async fn api_plugins_update_all(
    State(state): State<Arc<WebuiState>>,
) -> impl IntoResponse {
    let mirror_plan = resolve_mirror_plan(
        &state.mirror_cache,
        &state.user_selected_mirror,
        MirrorKind::Raw,
    )
    .await;
    let registry = match fetch_registry_with_mirrors(&mirror_plan).await {
        Ok(registry) => registry,
        Err(error) => {
            return json_err(StatusCode::BAD_GATEWAY, &format!("获取注册表失败: {error}"))
                .into_response();
        }
    };

    let installed_names: HashSet<String> = scan_plugins(&state.plugin_dir)
        .into_iter()
        .map(|plugin| plugin.name)
        .collect();
    let installed_versions = load_installed_versions(&state.plugin_dir);
    let candidates = select_update_candidates(&registry, &installed_versions, &installed_names);

    if candidates.is_empty() {
        return Json(BatchUpdateResponse {
            ok: true,
            message: "所有已安装插件都是最新稳定版".to_string(),
            updated: 0,
            skipped: 0,
            failed: 0,
            results: Vec::new(),
        })
        .into_response();
    }

    info!(
        "一键更新开始：{} 个插件待更新: {}",
        candidates.len(),
        candidates
            .iter()
            .map(|(name, version)| format!("{name}→v{}", version.version))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut results = Vec::with_capacity(candidates.len());
    let mut updated = 0;
    let mut skipped = 0;
    let mut failed = 0;
    for (name, version) in &candidates {
        let repo = registry.plugins[name].repo.clone();
        let (ok, message) = match update_installed_plugin(&state, name, &repo, version).await {
            Ok(UpdateOutcome::Updated(message)) => {
                updated += 1;
                (true, message)
            }
            Ok(UpdateOutcome::Unchanged(message)) => {
                skipped += 1;
                (true, message)
            }
            Err(UpdateError::NotInstalled) => {
                failed += 1;
                (false, format!("插件 {name} 未安装"))
            }
            Err(UpdateError::Failed(error)) => {
                failed += 1;
                (false, error)
            }
        };
        if !ok {
            warn!("一键更新：{} 失败: {}", name, message);
            announce_progress(
                &state,
                name,
                ProgressStatus::Error,
                &format!("插件 {name} 更新失败: {message}"),
            );
        }
        results.push(BatchUpdateItem {
            name: name.clone(),
            ok,
            message,
        });
    }

    let message = if failed == 0 {
        format!("一键更新完成：{updated} 个插件已更新")
    } else {
        format!("一键更新完成：{updated} 个插件已更新，{failed} 个失败")
    };
    info!("{message}");
    announce_progress(
        &state,
        "全部插件",
        if failed == 0 {
            ProgressStatus::Success
        } else {
            ProgressStatus::Error
        },
        &message,
    );

    Json(BatchUpdateResponse {
        ok: failed == 0,
        message,
        updated,
        skipped,
        failed,
        results,
    })
    .into_response()
}
