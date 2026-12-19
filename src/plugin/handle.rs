// src/plugin/handle.rs
use std::path::PathBuf;
use tracing::{info, warn};

use super::bus::Bus;
use super::runtime::PluginRuntime;

/// 插件运行时句柄
///
/// 持有 PluginRuntime trait 对象，支持原生 DLL、Python、Java 等多种运行时。
pub struct PluginHandle {
    pub name: String,
    pub runtime: Box<dyn PluginRuntime>,
    pub priority: i32,
    pub block_enabled: bool,
    pub active: bool,
    pub path: PathBuf,
}

impl PluginHandle {
    /// 取消所有 topic 的订阅，触发插件退出
    pub fn unsubscribe_all(&self) {
        self.runtime
            .subscriber_ids()
            .iter()
            .for_each(|(topic, &sub_id)| {
                if let Err(e) = Bus::topic(topic).unsubscribe(sub_id) {
                    warn!("插件 {} 取消订阅 {} 失败: {:?}", self.name, topic, e);
                } else {
                    info!(
                        "插件 {} 已取消订阅 {} (sub_id={})",
                        self.name, topic, sub_id
                    );
                }
            });
    }

    /// 检查插件是否仍在运行
    pub fn is_alive(&self) -> bool {
        self.runtime.is_alive()
    }

    /// 请求插件退出：返回 true 表示调用了插件的退出回调，false 表示插件未注册回调
    pub fn request_exit(&mut self) -> bool {
        self.runtime.request_exit()
    }

    /// 等待插件退出：timeout 为 None 时一直等到线程结束，否则最多等这么久
    pub fn wait_exit(&mut self, timeout: Option<std::time::Duration>) -> bool {
        self.runtime.stop(timeout).unwrap_or(false)
    }
}
