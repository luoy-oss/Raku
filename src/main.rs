use luo9_bot::LNContext;
use luo9_bot::error::Result;
use luo9_bot::handler::core;
use tracing::{error, info};

#[cfg(unix)]
fn restart_current_process() -> Result<()> {
    use std::os::unix::process::CommandExt;

    let executable = std::env::current_exe()?;
    let error = std::process::Command::new(executable)
        .args(std::env::args_os().skip(1))
        .exec();

    Err(error.into())
}

#[cfg(windows)]
fn spawn_restarted_process() -> Result<()> {
    let executable = std::env::current_exe()?;
    std::process::Command::new(executable)
        .args(std::env::args_os().skip(1))
        .env("LUO9_RESTART_DELAY_MS", "800")
        .spawn()?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // Windows 更新替换后新进程稍等旧进程退出，避开同一 WebUI 端口的短暂占用
    if let Ok(delay) = std::env::var("LUO9_RESTART_DELAY_MS")
        && let Ok(delay_ms) = delay.parse::<u64>()
    {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms.min(3000)));
    }
    luo9_bot::self_update::cleanup_stale_files();

    loop {
        info!("正在初始化应用...");
        let mut ctx: LNContext = LNContext::initialize().await?;

        // 启动 WebUI（不依赖 WebSocket 连接）
        let webui_cfg = ctx.config.webui.clone();
        let plugin_dir = ctx.config.plugins.plugin_dir.clone();

        let webui_task = if webui_cfg.enabled {
            Some(tokio::spawn(async move {
                luo9_bot::webui::start(
                    &webui_cfg.host,
                    webui_cfg.port,
                    plugin_dir,
                    webui_cfg.token,
                )
                .await;
            }))
        } else {
            None
        };

        ctx.run().await?;

        // 启动消息接收器
        let rx = ctx.rx.clone();
        let mut rx_task = tokio::spawn(async move {
            info!("开始监听 Napcat 推送的消息...");

            loop {
                match rx.receive_one().await {
                    Ok(Some(data)) => {
                        let _ = core::handle(data);
                    }
                    Ok(None) => {
                        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
                    }
                    Err(e) => {
                        error!("接收消息错误: {}", e);
                        tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                    }
                }
            }
        });

        // 监听重启信号
        let mut restart_rx = luo9_bot::RESTART_TX.subscribe();

        tokio::select! {
            _ = &mut rx_task => {
                info!("接收任务结束");
                break;
            }
            _ = restart_rx.changed() => {
                if *restart_rx.borrow() {
                    info!("收到重启信号，正在重启...");
                    rx_task.abort();
                    let _ = rx_task.await;

                    if let Some(webui_task) = webui_task {
                        webui_task.abort();
                        let _ = webui_task.await;
                    }

                    ctx.shutdown().await;

                    let updated = match luo9_bot::self_update::apply_staged_update() {
                        Ok(applied) => applied,
                        Err(error) => {
                            tracing::warn!("应用暂存的宿主更新失败: {}", error);
                            false
                        }
                    };
                    if updated {
                        info!("已应用暂存的宿主更新");
                    }

                    #[cfg(unix)]
                    {
                        info!("资源已释放，即将替换当前进程...");
                        return restart_current_process();
                    }

                    #[cfg(windows)]
                    {
                        if updated {
                            info!("正在启动新版本进程...");
                            spawn_restarted_process()?;
                            std::process::exit(0);
                        }
                        luo9_bot::RESTART_TX.send(false).ok();
                        info!("资源已释放，即将重新初始化...");
                        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                        continue;
                    }

                    #[cfg(not(any(unix, windows)))]
                    {
                        luo9_bot::RESTART_TX.send(false).ok();
                        info!("资源已释放，即将重新初始化...");
                        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                        continue;
                    }
                }
            }
        }

        break;
    }

    Ok(())
}
