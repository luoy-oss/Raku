//! 插件生命周期事务：串行启停/换版，等待线程退出期间不持有管理器锁。
//!
//! GLOBAL_PLUGIN_MANAGER 只保护插件状态。等待插件线程退出属于可能阻塞的操作，
//! 必须移到管理器锁之外并在阻塞线程池里执行；否则一个不响应取消的插件会把
//! WebUI 的插件列表请求一起拖住。生命周期事务锁保证“停止→替换文件→重新加载”
//! 仍按顺序执行，不会出现两个请求同时改同一个插件。

use std::time::Duration;

use tokio::sync::{Mutex, MutexGuard};
use tracing::{info, warn};

use super::handle::PluginHandle;
use super::manager::{GLOBAL_PLUGIN_MANAGER, PluginManager, StopStart};

/// 普通禁用的最长等待时间；超时后线程留在后台收尾。
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(500);
/// 替换/删除/重载插件文件前的强制停止上限。
///
/// 更新/安装超时后仍可重命名旧文件并加载新实例；删除/重载必须以返回值判断是否继续。
const REPLACE_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// 生命周期事务串行锁：只包住启停与换版，不包住 WebUI 的只读查询。
static LIFECYCLE_LOCK: Mutex<()> = Mutex::const_new(());

/// 一次插件生命周期事务。
pub struct PluginLifecycle {
    _guard: MutexGuard<'static, ()>,
}

impl PluginLifecycle {
    /// 进入事务。同一进程内同一时刻只允许一个启停/换版事务。
    pub async fn lock() -> Self {
        Self {
            _guard: LIFECYCLE_LOCK.lock().await,
        }
    }

    /// 普通禁用：最多等 500ms，线程未退出也继续返回成功，由后台收尾。
    pub async fn disable(&self, name: &str) -> Result<String, String> {
        let outcome = stop_in_manager(&GLOBAL_PLUGIN_MANAGER, name, GRACEFUL_STOP_TIMEOUT).await?;
        Ok(outcome.message)
    }

    /// 替换文件前强制停止：最多等 5s，返回线程是否已退出。
    ///
    /// 更新/安装即使旧线程未退出，也可以继续把旧文件重命名为隐藏备份后写入新文件、
    /// 加载新实例；删除与重载则必须检查 `exited`，超时后不得继续改文件。
    pub async fn stop_for_replace(&self, name: &str) -> Result<StopReport, String> {
        stop_in_manager(&GLOBAL_PLUGIN_MANAGER, name, REPLACE_STOP_TIMEOUT).await
    }

    /// 启用或重新加载一个已经落盘的插件。
    pub async fn enable(
        &self,
        name: &str,
        path: &std::path::Path,
        config_entries: &[crate::config::PluginEntry],
    ) -> Result<String, String> {
        let mut manager = GLOBAL_PLUGIN_MANAGER.lock().await;
        manager.enable_plugin(name, path, config_entries).await
    }

    /// 热重载：锁内解析路径并摘出运行句柄，锁外等待退出，再锁内重新加载。
    pub async fn reload(
        &self,
        name: &str,
        plugin_dir: &std::path::Path,
        config_entries: &[crate::config::PluginEntry],
    ) -> Result<String, String> {
        let (path, handle) = {
            let mut manager = GLOBAL_PLUGIN_MANAGER.lock().await;
            manager.detach_for_reload(name, plugin_dir)?
        };

        if let Some(handle) = handle {
            let report = stop_detached(name, handle, REPLACE_STOP_TIMEOUT).await?;
            if !report.exited {
                warn!("插件 {} 停止失败: {}", name, report.message);
                return Err(format!("{}；热重载已取消，旧文件保持不变", report.message));
            }
            info!("{}", report.message);
        }

        let mut manager = GLOBAL_PLUGIN_MANAGER.lock().await;
        manager.enable_plugin(name, &path, config_entries).await
    }
}

/// 一次停止流程的结果。
pub struct StopReport {
    pub message: String,
    pub exited: bool,
}

/// 管理器内只做阶段一，等待线程退出在锁外、阻塞线程池里完成。
async fn stop_in_manager(
    manager: &Mutex<PluginManager>,
    name: &str,
    timeout: Duration,
) -> Result<StopReport, String> {
    let start = {
        let mut guard = manager.lock().await;
        guard.begin_stop(name)?
    };

    match start {
        StopStart::Idle(message) => Ok(StopReport {
            message,
            exited: true,
        }),
        StopStart::Waiting(handle) => {
            let report = stop_detached(name, handle, timeout).await?;
            if report.exited {
                info!("{}", report.message);
            } else {
                warn!("{}", report.message);
            }
            Ok(report)
        }
    }
}

/// 对已经摘出的句柄执行停止：先调用可选的退出回调，再按约定等待线程结束。
///
/// 没有导出 / 注册退出回调的插件视为无需处理退出，直接返回 `exited = true`，
/// 不再等待它的线程，避免每次卸载都卡到超时。有回调时调用回调并等待插件线程退出；
/// 退出回调本身也要受超时保护，不能让一个卡死的回调长期占住请求。
async fn stop_detached(
    name: &str,
    mut handle: PluginHandle,
    timeout: Duration,
) -> Result<StopReport, String> {
    if !handle.is_alive() {
        return Ok(StopReport {
            message: format!("插件 {name} 线程已结束"),
            exited: true,
        });
    }

    let request = tokio::task::spawn_blocking(move || {
        let invoked = handle.request_exit();
        (handle, invoked)
    });
    let (handle, invoked) = match tokio::time::timeout(timeout, request).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            return Err(format!("等待插件 {name} 退出回调失败: {error}"));
        }
        Err(_) => {
            return Ok(StopReport {
                message: format!(
                    "插件 {name} 退出回调未在 {}ms 内返回，已标记为 inactive，线程将在后台收尾",
                    timeout.as_millis()
                ),
                exited: false,
            });
        }
    };

    if !invoked {
        return Ok(StopReport {
            message: format!("插件 {name} 未注册退出回调，无需处理退出"),
            exited: true,
        });
    }

    let exited = wait_exit(name, handle, timeout).await?;
    if exited {
        Ok(StopReport {
            message: format!("插件 {name} 已禁用"),
            exited: true,
        })
    } else {
        Ok(StopReport {
            message: format!(
                "插件 {name} 线程未在 {}ms 内退出，已标记为 inactive，线程将在后台收尾",
                timeout.as_millis()
            ),
            exited: false,
        })
    }
}

/// 阻塞等待插件线程结束，调用方此时不能持有管理器锁。
async fn wait_exit(
    name: &str,
    mut handle: PluginHandle,
    timeout: Duration,
) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || handle.wait_exit(Some(timeout)))
        .await
        .map_err(|error| format!("等待插件 {name} 退出失败: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::dispatch::DISPATCH_TEST_LOCK;
    use crate::plugin::manager::{PluginInfo, PluginStats};
    use crate::plugin::runtime::PluginRuntime;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    /// 可控阻塞的测试运行时：退出回调通知测试线程，stop 等待测试放行。
    struct BlockingRuntime {
        started: Option<mpsc::Sender<()>>,
        release: mpsc::Receiver<()>,
        subscriber_ids: HashMap<String, usize>,
    }

    impl PluginRuntime for BlockingRuntime {
        fn start(&mut self, _subscriber_ids: HashMap<String, usize>) -> Result<(), String> {
            Ok(())
        }

        fn is_alive(&self) -> bool {
            true
        }

        fn request_exit(&mut self) -> bool {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            true
        }

        fn stop(&mut self, _timeout: Option<Duration>) -> Result<bool, String> {
            let released = self.release.recv_timeout(Duration::from_secs(3)).is_ok();
            Ok(released)
        }

        fn subscriber_ids(&self) -> &HashMap<String, usize> {
            &self.subscriber_ids
        }
    }

    /// 退出回调卡住的测试运行时：宿主对回调本身也要有超时保护。
    struct BlockedCallbackRuntime {
        release: mpsc::Receiver<()>,
        subscriber_ids: HashMap<String, usize>,
    }

    impl PluginRuntime for BlockedCallbackRuntime {
        fn start(&mut self, _subscriber_ids: HashMap<String, usize>) -> Result<(), String> {
            Ok(())
        }

        fn is_alive(&self) -> bool {
            true
        }

        fn request_exit(&mut self) -> bool {
            let _ = self.release.recv_timeout(Duration::from_secs(3));
            true
        }

        fn stop(&mut self, _timeout: Option<Duration>) -> Result<bool, String> {
            Ok(true)
        }

        fn subscriber_ids(&self) -> &HashMap<String, usize> {
            &self.subscriber_ids
        }
    }

    /// 没有退出回调的测试运行时：宿主不应再调用 stop 等待线程。
    struct NoCallbackRuntime {
        stop_called: Arc<AtomicBool>,
        subscriber_ids: HashMap<String, usize>,
    }

    impl PluginRuntime for NoCallbackRuntime {
        fn start(&mut self, _subscriber_ids: HashMap<String, usize>) -> Result<(), String> {
            Ok(())
        }

        fn is_alive(&self) -> bool {
            true
        }

        fn stop(&mut self, _timeout: Option<Duration>) -> Result<bool, String> {
            self.stop_called.store(true, Ordering::SeqCst);
            Ok(false)
        }

        fn subscriber_ids(&self) -> &HashMap<String, usize> {
            &self.subscriber_ids
        }
    }

    /// 等待线程退出必须发生在管理器锁之外：停止期间管理器仍可获取，且插件已立即摘出。
    #[test]
    fn waiting_for_exit_does_not_hold_manager_lock() {
        let _dispatch_guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let manager = Arc::new(Mutex::new(PluginManager::new()));
            {
                let mut guard = manager.lock().await;
                guard.register_plugin(PluginInfo {
                    id: 0,
                    name: "alpha".to_string(),
                    version: String::new(),
                    enabled: true,
                    path: Some("alpha.dll".to_string()),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    stats: PluginStats::default(),
                });
                guard.register_handle(PluginHandle {
                    name: "alpha".to_string(),
                    runtime: Box::new(BlockingRuntime {
                        started: Some(started_tx),
                        release: release_rx,
                        subscriber_ids: HashMap::new(),
                    }),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    path: PathBuf::from("alpha.dll"),
                });
            }

            let stop_task = tokio::spawn({
                let manager = Arc::clone(&manager);
                async move { stop_in_manager(&manager, "alpha", Duration::from_secs(2)).await }
            });

            // 等退出回调真正触发，确认调用方已经进入停止流程。
            tokio::task::spawn_blocking(move || started_rx.recv_timeout(Duration::from_secs(2)))
                .await
                .expect("等待开始信号的任务不应 panic")
                .expect("停止流程应该很快进入等待");

            // 关键断言：运行实例已经摘出，管理器锁仍可立即获取。
            let guard = tokio::time::timeout(Duration::from_millis(200), manager.lock())
                .await
                .expect("等待插件退出时不应持有管理器锁");
            assert!(guard.get_dispatch_list().is_empty());
            assert!(!guard.get_plugin_info("alpha").expect("插件信息还在").active);
            drop(guard);

            release_tx.send(()).expect("放行测试运行时");
            let outcome = stop_task
                .await
                .expect("停止任务不应 panic")
                .expect("停止流程应成功");
            assert!(outcome.exited);
        });
    }

    /// 插件线程不退出时，停止流程返回明确的超时结果，而不是无限等待。
    #[test]
    fn stop_timeout_is_reported_explicitly() {
        let _dispatch_guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let (release_tx, release_rx) = mpsc::channel();
            drop(release_tx);
            let manager = Arc::new(Mutex::new(PluginManager::new()));
            {
                let mut guard = manager.lock().await;
                guard.register_plugin(PluginInfo {
                    id: 0,
                    name: "alpha".to_string(),
                    version: String::new(),
                    enabled: true,
                    path: Some("alpha.dll".to_string()),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    stats: PluginStats::default(),
                });
                guard.register_handle(PluginHandle {
                    name: "alpha".to_string(),
                    runtime: Box::new(BlockingRuntime {
                        started: None,
                        release: release_rx,
                        subscriber_ids: HashMap::new(),
                    }),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    path: PathBuf::from("alpha.dll"),
                });
            }

            let outcome = stop_in_manager(&manager, "alpha", Duration::from_millis(50))
                .await
                .expect("超时不是内部错误，应返回明确结果");
            assert!(!outcome.exited);
            assert!(
                outcome.message.contains("未在 50ms 内退出"),
                "{}",
                outcome.message
            );
        });
    }

    /// 退出回调卡住时，停止流程返回明确的超时结果，而不是无限等待。
    #[test]
    fn blocked_exit_callback_is_reported_as_timeout() {
        let _dispatch_guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let (release_tx, release_rx) = mpsc::channel();
            let manager = Arc::new(Mutex::new(PluginManager::new()));
            {
                let mut guard = manager.lock().await;
                guard.register_plugin(PluginInfo {
                    id: 0,
                    name: "alpha".to_string(),
                    version: String::new(),
                    enabled: true,
                    path: Some("alpha.dll".to_string()),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    stats: PluginStats::default(),
                });
                guard.register_handle(PluginHandle {
                    name: "alpha".to_string(),
                    runtime: Box::new(BlockedCallbackRuntime {
                        release: release_rx,
                        subscriber_ids: HashMap::new(),
                    }),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    path: PathBuf::from("alpha.dll"),
                });
            }

            let outcome = stop_in_manager(&manager, "alpha", Duration::from_millis(50))
                .await
                .expect("回调超时不是内部错误，应返回明确结果");
            assert!(!outcome.exited);
            assert!(
                outcome.message.contains("退出回调未在 50ms 内返回"),
                "{}",
                outcome.message
            );
            release_tx.send(()).expect("放行退出回调");
        });
    }

    /// 没有退出回调的插件不做退出处理：不等待、不调用 stop，立即返回成功。
    #[test]
    fn stop_without_exit_callback_does_not_wait_or_fail() {
        use std::time::Instant;

        let _dispatch_guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("创建测试运行时");
        runtime.block_on(async {
            let stop_called = Arc::new(AtomicBool::new(false));
            let manager = Arc::new(Mutex::new(PluginManager::new()));
            {
                let mut guard = manager.lock().await;
                guard.register_plugin(PluginInfo {
                    id: 0,
                    name: "alpha".to_string(),
                    version: String::new(),
                    enabled: true,
                    path: Some("alpha.dll".to_string()),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    stats: PluginStats::default(),
                });
                guard.register_handle(PluginHandle {
                    name: "alpha".to_string(),
                    runtime: Box::new(NoCallbackRuntime {
                        stop_called: Arc::clone(&stop_called),
                        subscriber_ids: HashMap::new(),
                    }),
                    priority: 0,
                    block_enabled: false,
                    active: true,
                    path: PathBuf::from("alpha.dll"),
                });
            }

            let started = Instant::now();
            let outcome = stop_in_manager(&manager, "alpha", Duration::from_secs(2))
                .await
                .expect("没有退出回调不应报错");
            assert!(outcome.exited);
            assert!(
                outcome.message.contains("未注册退出回调"),
                "{}",
                outcome.message
            );
            assert!(
                !stop_called.load(Ordering::SeqCst),
                "没有回调时不应等待 stop"
            );
            assert!(
                started.elapsed() < Duration::from_millis(500),
                "没有回调时不应卡到删除/重载超时"
            );
        });
    }
}
