//! 插件上传写路径：校验上传文件名，在生命周期事务内替换旧文件并立即加载。
//!
//! 手动上传与商店安装/更新共用 `update::replace_and_reload`：先停止同名旧实例
//! （等待线程退出在管理器锁之外完成），再原子替换文件，最后按文件是否带
//! `.disabled` 后缀决定立即加载还是只落盘保存。新上传的插件不再需要重启或手动重载。

use super::plugins::*;
use super::update::*;
use super::*;
use crate::plugin::PluginLifecycle;

/// 解析后的上传目标：文件名已经过白名单校验，插件名由加载器同一口径推导。
pub(crate) struct UploadTarget {
    pub(crate) file_name: String,
    pub(crate) plugin_name: String,
    /// 是否在落盘后立即加载；`.disabled` 文件只保存不加载
    pub(crate) load_after_save: bool,
}

/// 校验上传文件名并推导插件名与是否加载。
pub(crate) fn parse_upload_target(raw_name: &str) -> Option<UploadTarget> {
    let file_name = sanitize_upload_name(raw_name)?;
    let plugin_name = extract_plugin_name(&file_name)?;
    let load_after_save = !file_name.ends_with(".disabled");
    Some(UploadTarget {
        file_name,
        plugin_name,
        load_after_save,
    })
}

/// 把一份上传内容写入插件目录，并按启用状态立即加载。
///
/// 调用方必须已持有生命周期事务锁；停止旧实例、原子替换与加载都在这条事务里完成，
/// 不会与安装、更新、删除或重载交叉。加载失败时文件保留，原因交给管理器展示。
pub(crate) async fn save_uploaded_plugin(
    state: &WebuiState,
    lifecycle: &PluginLifecycle,
    target: &UploadTarget,
    bytes: &[u8],
) -> Result<String, String> {
    replace_and_reload(
        state,
        lifecycle,
        ReplaceRequest {
            name: &target.plugin_name,
            asset_name: &target.file_name,
            bytes,
            version: None,
            was_enabled: target.load_after_save,
            wording: &UPLOAD_WORDING,
        },
    )
    .await
}

/// 汇总多文件上传结果：先列成功消息，再列失败原因。
fn compose_upload_message(uploaded: &[String], failures: &[String]) -> String {
    let mut parts = Vec::new();
    if !uploaded.is_empty() {
        parts.push(format!(
            "已上传 {} 个插件：{}",
            uploaded.len(),
            uploaded.join("；")
        ));
    }
    if !failures.is_empty() {
        parts.push(format!(
            "{} 个文件失败：{}",
            failures.len(),
            failures.join("；")
        ));
    }
    parts.join("，")
}

/// POST /api/plugins/upload：保存上传的插件文件并立即加载（`.disabled` 只保存）。
pub(crate) async fn api_plugin_upload(
    State(state): State<Arc<WebuiState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let dir = PathBuf::from(&state.plugin_dir);
    if let Err(error) = fs::create_dir_all(&dir) {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("创建目录失败: {error}"),
        );
    }

    let mut uploaded = Vec::new();
    let mut failures = Vec::new();
    let mut saw_valid = false;
    while let Some(field) = multipart.next_field().await.unwrap_or(None) {
        let Some(raw_name) = field.file_name().map(str::to_string) else {
            continue;
        };
        let Some(target) = parse_upload_target(&raw_name) else {
            failures.push(format!("{raw_name}: 不是可上传的插件文件名"));
            continue;
        };
        saw_valid = true;
        let bytes = match field.bytes().await {
            Ok(bytes) => bytes,
            Err(error) => {
                failures.push(format!("{}: 读取上传内容失败: {error}", target.file_name));
                continue;
            }
        };

        let lifecycle = PluginLifecycle::lock().await;
        match save_uploaded_plugin(&state, &lifecycle, &target, &bytes).await {
            Ok(message) => {
                info!("插件已上传: {} ({} 字节)", target.file_name, bytes.len());
                info!("{}: {}", target.plugin_name, message);
                uploaded.push(message);
            }
            Err(error) => {
                warn!("插件上传失败 {}: {}", target.file_name, error);
                failures.push(error);
            }
        }
    }

    if !saw_valid {
        return json_err(
            StatusCode::BAD_REQUEST,
            "未收到有效的插件文件（支持 .dll / .so / .py / .jar / .js）",
        );
    }

    let message = compose_upload_message(&uploaded, &failures);
    if failures.is_empty() {
        json_ok(&message)
    } else {
        json_err(StatusCode::INTERNAL_SERVER_ERROR, &message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::GLOBAL_PLUGIN_MANAGER;
    use crate::plugin::dispatch::DISPATCH_TEST_LOCK;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "luo9_upload_{prefix}_{}_{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_state(plugin_dir: &std::path::Path) -> WebuiState {
        let (progress_tx, _) = broadcast::channel(8);
        WebuiState {
            plugin_dir: plugin_dir.to_string_lossy().to_string(),
            start_timestamp: 0,
            instance_id: 0,
            token: String::new(),
            progress_tx,
            mirror_cache: Arc::new(RwLock::new(None)),
            user_selected_mirror: Arc::new(RwLock::new(None)),
            beta_cache: Arc::new(RwLock::new(HashMap::new())),
            download_ranking: Arc::new(RwLock::new(DownloadRanking::default())),
        }
    }

    #[test]
    fn parse_upload_target_accepts_all_plugin_types_and_rejects_paths() {
        let dll = parse_upload_target("libdemo.so").expect("应接受原生插件");
        assert_eq!(dll.file_name, "libdemo.so");
        assert_eq!(dll.plugin_name, "demo");
        assert!(dll.load_after_save);

        for name in ["echo.py", "echo.jar", "echo.js"] {
            let target = parse_upload_target(name).expect("应接受嵌入式插件");
            assert_eq!(target.plugin_name, "echo");
            assert!(target.load_after_save);
        }

        let disabled = parse_upload_target("echo.py.disabled").expect("应接受禁用态文件");
        assert_eq!(disabled.plugin_name, "echo");
        assert!(!disabled.load_after_save, "禁用态文件只保存不加载");

        for bad in [
            "../evil.dll",
            "dir/evil.dll",
            "dir\\evil.dll",
            "readme.txt",
            "",
        ] {
            assert!(
                parse_upload_target(bad).is_none(),
                "非法文件名不应接受: {bad}"
            );
        }
    }

    /// 上传禁用态文件：旧启用文件被清理，新文件落盘且不触发加载。
    #[test]
    fn save_uploaded_plugin_writes_disabled_file_and_removes_old_enabled_file() {
        let _guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let dir = unique_temp_dir("disabled");
            std::fs::write(dir.join("demo.dll"), b"old").unwrap();
            let state = test_state(&dir);
            let target = parse_upload_target("demo.dll.disabled").unwrap();

            let lifecycle = PluginLifecycle::lock().await;
            let message = save_uploaded_plugin(&state, &lifecycle, &target, b"new-disabled")
                .await
                .expect("禁用态上传应落盘成功");

            assert!(message.contains("上传成功"), "{message}");
            assert!(message.contains("禁用状态，未加载"), "{message}");
            assert_eq!(
                std::fs::read(dir.join("demo.dll.disabled")).unwrap(),
                b"new-disabled"
            );
            assert!(!dir.join("demo.dll").exists(), "旧启用文件应被替换掉");
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// 上传启用态文件但内容不是有效插件：文件保留，返回加载失败原因并记录到管理器。
    #[test]
    fn save_uploaded_plugin_keeps_file_and_reports_load_failure() {
        let _guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let dir = unique_temp_dir("broken");
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let file_name = format!("broken_{}_{stamp}.dll", std::process::id());
            let target = parse_upload_target(&file_name).unwrap();
            let state = test_state(&dir);

            let lifecycle = PluginLifecycle::lock().await;
            let message = save_uploaded_plugin(&state, &lifecycle, &target, b"not-a-plugin")
                .await
                .expect("落盘成功即返回消息");

            assert!(message.contains("上传成功，但自动加载失败"), "{message}");
            assert_eq!(
                std::fs::read(dir.join(&file_name)).unwrap(),
                b"not-a-plugin"
            );
            let manager = GLOBAL_PLUGIN_MANAGER.lock().await;
            let failure = manager
                .load_failure_of(&target.plugin_name)
                .expect("加载失败原因应记录到管理器");
            assert!(!failure.message().is_empty());
            drop(manager);
            GLOBAL_PLUGIN_MANAGER
                .lock()
                .await
                .clear_load_failure(&target.plugin_name);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
