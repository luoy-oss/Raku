// src/plugin/mod.rs
pub mod bus;
pub mod data;
pub mod dispatch;
pub mod embedded;
pub mod handle;
pub mod lifecycle;
pub mod loader;
pub mod manager;
pub mod native_runtime;
pub mod runtime;
pub mod sender;
pub mod task;
pub mod version;
pub mod watchdog;

// 重新导出常用类型和函数
pub use dispatch::{
    priority_dispatch_message, priority_dispatch_meta_event, priority_dispatch_notice,
    priority_dispatch_request, update_dispatch_list,
};
pub use lifecycle::PluginLifecycle;
pub use loader::PluginLoader;
pub use manager::{GLOBAL_PLUGIN_MANAGER, PluginInfo, PluginManager, init_global_manager};

use crate::event::MetaEvent;
use crate::message::Message;
use crate::notice::Notice;
use crate::request::Request;
use std::sync::Mutex as StdMutex;
use tokio::task::JoinHandle;
use tracing::{error, info};

/// 插件系统的后台任务：总线接收器 + cron 调度器 + 存活巡检
///
/// 重启/退出时由 `shutdown_background()` 统一停止；进程内重启会先停掉上一轮，
/// 保证每个 topic 只有一份消费者、每一刻只有一个巡检任务。
#[derive(Default)]
struct BackgroundTasks {
    receivers: Vec<bus::TopicReceiver>,
    scheduler: Option<JoinHandle<()>>,
    /// 插件存活巡检（见 `watchdog`）
    watchdog: Option<JoinHandle<()>>,
}

static BACKGROUND_TASKS: StdMutex<BackgroundTasks> = StdMutex::new(BackgroundTasks {
    receivers: Vec::new(),
    scheduler: None,
    watchdog: None,
});

/// 后台任务列表：锁中毒时继续用，不让观测性状态把主流程带崩
fn lock_background_tasks() -> std::sync::MutexGuard<'static, BackgroundTasks> {
    match BACKGROUND_TASKS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 启动本轮后台任务；上一轮还在跑就先停掉它的句柄
fn start_background_tasks() {
    let (previous_receivers, previous_scheduler, previous_watchdog) = {
        let mut tasks = lock_background_tasks();
        (
            std::mem::take(&mut tasks.receivers),
            tasks.scheduler.take(),
            tasks.watchdog.take(),
        )
    };
    for receiver in previous_receivers {
        receiver.abort();
    }
    if let Some(scheduler) = previous_scheduler {
        scheduler.abort();
    }
    if let Some(watchdog) = previous_watchdog {
        watchdog.abort();
    }

    let (task_receiver, scheduler) = task::start_task_receiver();
    let mut tasks = lock_background_tasks();
    tasks.receivers = vec![task_receiver, sender::start_send_receiver()];
    tasks.scheduler = Some(scheduler);
    tasks.watchdog = Some(watchdog::start());
}

/// 停止总线接收器、cron 调度器与存活巡检（重启/退出前调用）
pub async fn shutdown_background() {
    let (receivers, scheduler, watchdog) = {
        let mut tasks = lock_background_tasks();
        (
            std::mem::take(&mut tasks.receivers),
            tasks.scheduler.take(),
            tasks.watchdog.take(),
        )
    };

    for receiver in receivers {
        receiver.shutdown().await;
    }
    if let Some(scheduler) = scheduler {
        scheduler.abort();
        let _ = scheduler.await;
    }
    if let Some(watchdog) = watchdog {
        watchdog.abort();
        let _ = watchdog.await;
    }
}

/// 初始化插件系统
///
/// `config` 为配置文件里的整个 [plugins] 段：`plugin_dir` 决定扫描目录，
/// `auto_load` 与 `[[plugins.plugins]]` 共同决定哪些插件会被加载。
pub async fn initialize(
    config: &crate::config::PluginConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    info!("正在初始化插件系统...");

    // 初始化 FFI 总线（无界队列，不丢消息）
    if let Err(e) = bus::Bus::init() {
        error!("FFI 总线初始化失败: {:?}", e);
        return Err(Box::new(std::io::Error::other("Bus init failed")));
    }

    // 先启动总线接收器，再加载插件，避免插件发布消息时接收器尚未订阅
    start_background_tasks();

    // 加载插件（加载后自动启动各插件的 plugin_main 线程，并创建 subscriber）
    let plugin_loader = PluginLoader::new(&config.plugin_dir);
    let whitelist: Vec<String> = config
        .plugins
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    if !config.auto_load {
        info!(
            "[plugins] auto_load = false，仅加载 [[plugins.plugins]] 中列出的 {} 个插件",
            whitelist.len()
        );
    }
    let filter = loader::LoadFilter {
        auto_load: config.auto_load,
        whitelist: &whitelist,
    };
    let report = plugin_loader.load_all(&filter)?;

    info!(
        "成功加载 {} 个插件，{} 个文件未能加载",
        report.infos.len(),
        report.failures.len()
    );

    // 注册插件信息、句柄与加载失败原因到全局管理器（应用配置中的 priority/block_enabled）
    init_global_manager(
        report.infos,
        report.handles,
        report.failures,
        &config.plugins,
    )
    .await;

    // 初始化优先级分发列表
    let dispatch_entries = {
        let manager = GLOBAL_PLUGIN_MANAGER.lock().await;
        manager.get_dispatch_list()
    };
    update_dispatch_list(dispatch_entries);

    // 查询插件版本（5秒超时）
    version::query_versions(std::time::Duration::from_secs(5)).await;

    info!("插件系统初始化完成");
    Ok(())
}

/// 统一的消息分发函数（使用优先级分发）
pub fn dispatch_message(msg: Message) {
    priority_dispatch_message(msg);
}

/// 分发元事件（使用优先级分发）
pub fn dispatch_meta_event(event: MetaEvent) {
    priority_dispatch_meta_event(event);
}

/// 分发通知（使用优先级分发）
pub fn dispatch_notice(notice: Notice) {
    priority_dispatch_notice(notice);
}

/// 分发请求（使用优先级分发）
pub fn dispatch_request(request: Request) {
    priority_dispatch_request(request);
}

/// 启用插件（运行时热加载）
pub async fn enable_plugin(
    name: &str,
    path: &std::path::Path,
    config_entries: &[crate::config::PluginEntry],
) -> Result<String, String> {
    PluginLifecycle::lock()
        .await
        .enable(name, path, config_entries)
        .await
}

/// 禁用插件（等待线程退出时不持有管理器锁）
pub async fn disable_plugin(name: &str) -> Result<String, String> {
    PluginLifecycle::lock().await.disable(name).await
}

/// 热重载插件（禁用后重新加载）
pub async fn reload_plugin(
    name: &str,
    plugin_dir: &std::path::Path,
    config_entries: &[crate::config::PluginEntry],
) -> Result<String, String> {
    PluginLifecycle::lock()
        .await
        .reload(name, plugin_dir, config_entries)
        .await
}
