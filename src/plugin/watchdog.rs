// src/plugin/watchdog.rs
//! 插件存活巡检
//!
//! 插件线程结束有两条正常路径（宿主禁用时收到哨兵、用户主动停止），也有两条意外路径：
//! `plugin_main` 自己返回、嵌入式运行时的 panic 被 `catch_unwind` 兜住后线程结束。意外退出后宿主不会收到任何通知，
//! 于是连着出三件事：
//!
//! 1. 分发层仍把消息 `publish_to` 给这个插件的 subscriber，但已经没人 `pop` 了。
//!    总线是无界队列，消息只进不出，内存随消息量稳步上涨。
//! 2. 如果这个插件开了 `block_enabled`，它后面的插件全部被截断——机器人表现为「装死」，
//!    而日志里只有它当初崩溃的那一行。
//! 3. WebUI 的「已安装」页仍显示「运行中」，运维看不出问题出在哪个插件。
//!
//! 这里每 5 秒对账一次：线程已结束却仍标记为 active 的插件被取消订阅、摘出分发链路，
//! 并在日志里点名。插件代码零修改；动态库句柄保留到用户重载或禁用，
//! 所以 WebUI 的「重载」还能按原路径把新实例拉起来。

use std::time::Duration;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use super::manager::GLOBAL_PLUGIN_MANAGER;

/// 巡检间隔：短到插件退出几秒内就能在 WebUI 看见，又不至于每帧争抢管理器锁
pub const CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// 启动巡检任务，返回的句柄由 `plugin::BackgroundTasks` 统一管理
pub fn start() -> JoinHandle<()> {
    info!(
        "插件存活巡检已启动（每 {} 秒对账一次）",
        CHECK_INTERVAL.as_secs()
    );

    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(CHECK_INTERVAL);
        // 上一轮对账被锁挡住导致错过 tick 时不要补跑，直接顺延
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            ticker.tick().await;
            let reaped = check_once().await;
            if !reaped.is_empty() {
                warn!(
                    "[watchdog] 以下插件线程已退出，已摘出分发链路: {}（可在 WebUI 里重载）",
                    reaped.join(", ")
                );
            }
        }
    })
}

/// 对账一次，返回本轮摘除的插件名
///
/// 单独暴露出来是为了让调用方（测试、将来的命令行自检）不必等 5 秒的周期。
pub async fn check_once() -> Vec<String> {
    let mut manager = GLOBAL_PLUGIN_MANAGER.lock().await;
    manager.reap_dead_plugins()
}
