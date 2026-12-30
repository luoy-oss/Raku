pub mod config;
pub mod connection;
pub mod error;
pub mod handler;
pub mod utils;

pub mod event;
pub mod message;
pub mod notice;
pub mod request;

pub mod plugin;
pub mod self_update;
pub mod sub_type;
pub mod webui;

use config::{EventSource, LNConfig};
use error::Result;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use plugin as Plugin;

// 全局重启信号
lazy_static::lazy_static! {
    pub static ref RESTART_TX: watch::Sender<bool> = {
        let (tx, _rx) = watch::channel(false);
        tx
    };
}

/// 应用上下文
pub struct LNContext {
    pub config: LNConfig,
    pub rx: connection::Receiver,
    pub tx: Option<connection::Sender>,
    receiver_task: Option<JoinHandle<()>>,
    retry_task: Option<JoinHandle<()>>,
}
impl LNContext {
    pub async fn initialize() -> Result<Self> {
        let config: LNConfig = LNConfig::load()?;
        utils::logger::init(
            &config.logging.level,
            &config.logging.dir,
            config.logging.max_bytes,
        );

        // 设置 panic hook：任何线程 panic 都会先记下位置与消息。
        // 隔离边界要说清：嵌入式运行时（.py/.jar/.js）的 panic 由各自的 catch_unwind 兜住，
        // 线程结束后由存活巡检摘出分发链；原生插件的 plugin_main 是 extern "C"，
        // panic 跨 C ABI 边界会直接 abort 进程，hook 只保证日志里看得清是谁、在哪崩的。
        std::panic::set_hook(Box::new(|panic_info| {
            let location = panic_info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".to_string());
            let message = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown error".to_string()
            };
            tracing::error!("插件 panic at {}: {}", location, message);
        }));

        info!(
            "当前核心版本: luo9_core < {} >",
            luo9_sdk::Bot::get_version()
        );

        info!("开始初始化应用...");

        let rx =
            connection::Receiver::new(&config.napcat.ws_client_host, config.napcat.ws_client_port);

        // 尝试连接 Napcat API，失败时不中断程序
        let (tx, initial_events) = match connection::Sender::connect_with_events(
            &config.napcat.ws_server_host,
            config.napcat.ws_server_port,
            config.napcat.timeout_seconds,
            &config.napcat.token,
        )
        .await
        {
            Ok((sender, events)) => {
                info!("✓ Napcat API 连接成功");
                (Some(sender), Some(events))
            }
            Err(e) => {
                warn!("⚠ Napcat API 连接失败: {}", e);
                warn!("WebUI 将继续运行，但插件功能可能不可用");
                (None, None)
            }
        };

        // 先准备 Sender，再加载插件；插件启动时即可查询 API。
        if let Some(ref sender) = tx {
            Plugin::sender::init_sender(sender.clone()).await;
        }
        if config.plugins.enabled {
            Plugin::initialize(&config.plugins)
                .await
                .map_err(|error| error::LNErr::Config(format!("插件初始化失败: {error}")))?;
        } else {
            info!("[plugins] plugins.enabled = false，插件系统未启动");
        }

        // 始终监督连接：首次失败、运行中断线都会重连。
        let napcat = config.napcat.clone();
        let initial_sender = tx.clone();
        let retry_task = Some(tokio::spawn(async move {
            let mut session = initial_sender.zip(initial_events);
            loop {
                if let Some((sender, mut events)) = session.take() {
                    while let Some(event) = events.recv().await {
                        if napcat.event_source == EventSource::Forward
                            && let Err(error) = handler::core::handle(event)
                        {
                            warn!(%error, "处理正向 WS 事件失败");
                        }
                    }
                    Plugin::sender::clear_sender().await;
                    sender.close().await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                match connection::Sender::connect_with_events(
                    &napcat.ws_server_host,
                    napcat.ws_server_port,
                    napcat.timeout_seconds,
                    &napcat.token,
                )
                .await
                {
                    Ok((sender, events)) => {
                        Plugin::sender::init_sender(sender.clone()).await;
                        info!("NapCat API 重连成功");
                        session = Some((sender, events));
                    }
                    Err(error) => warn!(%error, "NapCat API 重连失败"),
                }
            }
        }));

        info!("应用初始化完成");

        Ok(Self {
            config,
            rx,
            tx,
            receiver_task: None,
            retry_task,
        })
    }

    /// 启动应用
    pub async fn run(&mut self) -> Result<()> {
        info!("启动 Napcat Bridge...");

        if self.config.napcat.event_source == EventSource::Reverse {
            let rx = self.rx.clone();
            self.receiver_task = Some(tokio::spawn(async move {
                if let Err(error) = rx.start().await {
                    tracing::error!(%error, "反向 WS 接收器启动失败");
                }
            }));
        }

        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        if let Some(ref tx) = self.tx {
            match tx.get_login_info().await {
                Ok(_info) => {
                    info!("✓ Napcat API 连接正常");
                }
                Err(e) => {
                    tracing::warn!("⚠ Napcat API 连接异常: {}", e);
                    tracing::warn!(
                        "请确保 Napcat 已启动并监听 {}:{}",
                        self.config.napcat.ws_server_host,
                        self.config.napcat.ws_server_port
                    );
                }
            }
        } else {
            tracing::warn!("⚠ Napcat API 未连接，插件功能不可用");
            tracing::warn!(
                "请确保 Napcat 已启动并监听 {}:{}",
                self.config.napcat.ws_server_host,
                self.config.napcat.ws_server_port
            );
        }

        info!("应用已启动，等待消息...");

        Ok(())
    }

    /// 释放资源（用于重启）
    pub async fn shutdown(&mut self) {
        info!("正在释放资源...");

        if let Some(receiver_task) = self.receiver_task.take() {
            receiver_task.abort();
            let _ = receiver_task.await;
        }

        if let Some(retry_task) = self.retry_task.take() {
            retry_task.abort();
            let _ = retry_task.await;
        }

        // 禁用所有插件：等待线程退出时不能占住管理器锁，否则 WebUI 会读不到列表
        let active_names: Vec<String> = {
            let manager = plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
            manager
                .get_all_plugins()
                .iter()
                .filter(|plugin_info| plugin_info.active)
                .map(|plugin_info| plugin_info.name.clone())
                .collect()
        };
        let lifecycle = plugin::PluginLifecycle::lock().await;
        for name in active_names {
            info!("正在禁用插件: {}", name);
            match lifecycle.disable(&name).await {
                Ok(msg) => info!("{}", msg),
                Err(e) => warn!("禁用插件 {} 失败: {}", name, e),
            }
        }
        drop(lifecycle);
        let mut manager = plugin::GLOBAL_PLUGIN_MANAGER.lock().await;
        manager.clear();
        drop(manager);

        plugin::shutdown_background().await;
        plugin::update_dispatch_list(Vec::new());
        plugin::sender::clear_sender().await;
        if let Some(sender) = self.tx.take() {
            sender.close().await;
        }

        info!("资源释放完成");
    }
}
