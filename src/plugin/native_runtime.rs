// src/plugin/native_runtime.rs
use libloading::Library;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use tracing::{error, info, warn};

use super::runtime::PluginRuntime;

/// 原生 DLL/SO 插件运行时
///
/// 通过 libloading 加载动态库，在独立线程中调用 plugin_main()。
/// 插件通过 luo9_core.dll FFI 直接与宿主共享 Bus 单例。
pub struct NativeRuntime {
    pub name: String,
    pub lib: Arc<Library>,
    pub thread_handle: Option<JoinHandle<()>>,
    pub subscriber_ids: HashMap<String, usize>,
    pub path: PathBuf,
    /// 插件可选的退出回调 `plugin_exit`；没有导出时为 None，视为无需处理退出。
    plugin_exit: Option<unsafe extern "C" fn()>,
}

impl PluginRuntime for NativeRuntime {
    fn start(&mut self, subscriber_ids: HashMap<String, usize>) -> Result<(), String> {
        self.subscriber_ids = subscriber_ids;

        let lib = Arc::clone(&self.lib);
        let subs = self.subscriber_ids.clone();
        let name = self.name.clone();

        self.thread_handle = Some(std::thread::spawn(move || {
            Self::run_plugin(lib, &name, subs);
        }));

        Ok(())
    }

    fn is_alive(&self) -> bool {
        match &self.thread_handle {
            Some(handle) => !handle.is_finished(),
            None => false,
        }
    }

    fn stop(&mut self, timeout: Option<std::time::Duration>) -> Result<bool, String> {
        match self.thread_handle.take() {
            Some(handle) => Ok(super::runtime::join_thread(handle, timeout)),
            None => Ok(true),
        }
    }

    fn request_exit(&mut self) -> bool {
        let Some(plugin_exit) = self.plugin_exit else {
            return false;
        };
        // SAFETY: 回调在加载时按 `extern "C" fn()` ABI 解析，且动态库在运行时存活期间保持加载。
        unsafe {
            plugin_exit();
        }
        info!("插件 {} 退出回调已执行", self.name);
        true
    }

    fn subscriber_ids(&self) -> &HashMap<String, usize> {
        &self.subscriber_ids
    }
}

impl NativeRuntime {
    /// 创建新的原生运行时（加载 DLL/SO）
    ///
    /// # Safety
    ///
    /// `path` 必须指向受信任且与当前宿主 ABI 兼容的动态库。加载动态库可能执行其
    /// 初始化代码，调用方必须保证这些副作用对当前进程有效。
    pub unsafe fn new(path: &PathBuf) -> Result<Self, String> {
        let lib = unsafe {
            Arc::new(Library::new(path).map_err(|e| format!("加载动态库失败: {}", e))?)
        };
        // plugin_exit 是可选导出；没有它说明插件无需处理退出。
        let plugin_exit = unsafe {
            lib.get::<unsafe extern "C" fn()>(b"plugin_exit\0")
                .ok()
                .map(|symbol| *symbol)
        };

        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        let name = extract_display_name(file_name);

        Ok(Self {
            name,
            lib,
            thread_handle: None,
            subscriber_ids: HashMap::new(),
            path: path.clone(),
            plugin_exit,
        })
    }

    /// 检查是否导出了 plugin_main 符号
    ///
    /// # Safety
    ///
    /// 插件导出的 `plugin_main` 必须符合 `unsafe extern "C" fn()` ABI。
    pub unsafe fn has_plugin_main(&self) -> bool {
        unsafe {
            self.lib
                .get::<unsafe extern "C" fn()>(b"plugin_main\0")
                .is_ok()
        }
    }

    /// 在独立线程中驱动插件的 plugin_main
    fn run_plugin(lib: Arc<Library>, plugin_name: &str, subscriber_ids: HashMap<String, usize>) {
        unsafe {
            // 尝试调用 luo9_init_subscribers 传递预创建的 subscriber ID
            #[repr(C)]
            struct PluginSubscribersRaw {
                message_sub_id: i32,
                meta_event_sub_id: i32,
                notice_sub_id: i32,
                request_sub_id: i32,
                task_sub_id: i32,
                send_sub_id: i32,
            }

            type InitSubscribersFn = unsafe extern "C" fn(*const PluginSubscribersRaw);
            let init_result = lib.get::<InitSubscribersFn>(b"luo9_init_subscribers\0");
            match init_result {
                Ok(init_fn) => {
                    use super::bus::{
                        TOPIC_MESSAGE, TOPIC_META_EVENT, TOPIC_NOTICE, TOPIC_REQUEST, TOPIC_SEND,
                        TOPIC_TASK,
                    };
                    let subs = PluginSubscribersRaw {
                        message_sub_id: subscriber_ids.get(TOPIC_MESSAGE).copied().unwrap_or(0)
                            as i32,
                        meta_event_sub_id: subscriber_ids
                            .get(TOPIC_META_EVENT)
                            .copied()
                            .unwrap_or(0) as i32,
                        notice_sub_id: subscriber_ids.get(TOPIC_NOTICE).copied().unwrap_or(0)
                            as i32,
                        request_sub_id: subscriber_ids.get(TOPIC_REQUEST).copied().unwrap_or(0)
                            as i32,
                        task_sub_id: subscriber_ids.get(TOPIC_TASK).copied().unwrap_or(0) as i32,
                        send_sub_id: subscriber_ids.get(TOPIC_SEND).copied().unwrap_or(0) as i32,
                    };
                    info!(
                        "[native] 插件 {} 传递 subscriber 映射: msg={}, notice={}, meta={}, request={}, task={}, send={}",
                        plugin_name,
                        subs.message_sub_id,
                        subs.notice_sub_id,
                        subs.meta_event_sub_id,
                        subs.request_sub_id,
                        subs.task_sub_id,
                        subs.send_sub_id
                    );
                    init_fn(&subs);
                    info!("插件 {} 已初始化 subscriber 映射", plugin_name);
                }
                Err(_) => {
                    warn!(
                        "插件 {} 未导出 luo9_init_subscribers，将使用默认订阅",
                        plugin_name
                    );
                }
            }

            // 获取 plugin_main 符号
            let plugin_main: libloading::Symbol<unsafe extern "C" fn()> =
                match lib.get(b"plugin_main\0") {
                    Ok(s) => s,
                    Err(e) => {
                        error!("插件 {} 获取 plugin_main 失败: {}", plugin_name, e);
                        return;
                    }
                };

            info!("插件 {} 线程启动", plugin_name);

            // 入口是 extern "C" 函数：Rust 在 C ABI 边界遇到 panic 会直接 abort，
            // catch_unwind 永远拿不到插件内部的 panic，所以这里不再假装兜住它。
            // 进程退出前 panic hook（src/lib.rs）会先记下 panic 的位置与消息。
            plugin_main();
            info!("插件 {} 已正常退出", plugin_name);
        }
    }
}

/// 从文件名提取显示名称（去掉 lib 前缀和 .so/.dll 后缀）
pub fn extract_display_name(file_name: &str) -> String {
    let name = if file_name.ends_with(".so") {
        file_name.trim_end_matches(".so")
    } else if file_name.ends_with(".dll") {
        file_name.trim_end_matches(".dll")
    } else {
        file_name
    };
    let name = name.strip_prefix("lib").unwrap_or(name);
    name.to_string()
}
