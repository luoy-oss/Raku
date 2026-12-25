// src/plugin/version.rs
// 插件版本查询：宿主启动后广播查询，收集各插件版本信息

use std::time::Duration;
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, error, info, warn};

use super::bus;
use super::manager::{GLOBAL_PLUGIN_MANAGER, PluginManager};

/// 查询所有插件版本，带超时
///
/// 必须在插件加载完成、插件线程已启动之后调用。
/// 内部流程：
/// 1. 启动 `TopicReceiver` 订阅 `luo9_version_reply`（接收插件响应）
/// 2. 发布 query 到 `luo9_version`（触发插件响应）
/// 3. 在超时内收集响应，超时后停止接收器
/// 4. 将未响应的插件标记为 "Unknown"
pub async fn query_versions(timeout: Duration) {
    query_versions_with(&GLOBAL_PLUGIN_MANAGER, timeout).await;
}

/// 版本查询的实际实现；管理器以参数传入，便于测试隔离全局状态
async fn query_versions_with(manager: &Mutex<PluginManager>, timeout: Duration) {
    // 1. 先启动响应接收器，订阅在返回前完成，确保不会漏掉任何响应
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let receiver = bus::TopicReceiver::start(bus::TOPIC_VERSION_REPLY, move |json| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(json);
        }
    });
    info!("[version] 已订阅版本响应 topic");

    // 2. 发布查询
    let query = r#"{"action":"query"}"#;
    if let Err(e) = bus::Bus::topic(bus::TOPIC_VERSION).publish(query) {
        error!("[version] 发布版本查询失败: {:?}", e);
        receiver.shutdown().await;
        return;
    }
    info!("[version] 已发布版本查询，等待插件响应...");

    // 3. 收集响应（带超时）；超时后停止接收器，避免残留订阅或接收线程
    let mut responded = 0u32;
    let collect = async {
        while let Some(json) = rx.recv().await {
            debug!("[version] 收到响应: {}", json);
            match serde_json::from_str::<serde_json::Value>(&json) {
                Ok(resp) => {
                    let action = resp["action"].as_str().unwrap_or("");
                    if action == "response" {
                        let name = resp["name"].as_str().unwrap_or("").to_string();
                        let version = resp["version"].as_str().unwrap_or("Unknown").to_string();
                        if !name.is_empty() {
                            let mut manager = manager.lock().await;
                            manager.update_plugin_version(&name, &version);
                            responded += 1;
                        }
                    }
                }
                Err(e) => warn!("[version] 解析响应失败: {}", e),
            }
        }
    };
    let _ = tokio::time::timeout(timeout, collect).await;
    receiver.shutdown().await;

    // 4. 标记未响应的插件
    let total = {
        let mut manager = manager.lock().await;
        manager.mark_unknown_versions();
        manager.get_all_plugins().len()
    };

    info!(
        "[version] 版本查询完成: {}/{} 个插件已响应",
        responded, total
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::manager::PluginInfo;

    fn plugin(name: &str) -> PluginInfo {
        PluginInfo {
            id: 0,
            name: name.to_string(),
            version: String::new(),
            enabled: true,
            path: None,
            priority: 0,
            block_enabled: false,
            active: true,
            stats: Default::default(),
        }
    }

    /// 超时后未响应插件被标记为 Unknown，已响应插件保留响应版本
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timeout_marks_unanswered_plugin_unknown() {
        bus::Bus::init().unwrap();
        let mut plugins = PluginManager::new();
        plugins.register_plugin(plugin("answered"));
        plugins.register_plugin(plugin("silent"));
        let manager = Mutex::new(plugins);

        let responder = tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let payload = r#"{"action":"response","name":"answered","version":"1.2.3"}"#;
            bus::Bus::topic(bus::TOPIC_VERSION_REPLY)
                .publish(payload)
                .unwrap();
        });

        tokio::time::timeout(
            Duration::from_secs(2),
            query_versions_with(&manager, Duration::from_millis(300)),
        )
        .await
        .expect("版本查询未在限定时间内完成");
        responder.await.unwrap();

        let manager = manager.lock().await;
        assert_eq!(
            manager.get_plugin_info("answered").unwrap().version,
            "1.2.3"
        );
        assert_eq!(
            manager.get_plugin_info("silent").unwrap().version,
            "Unknown"
        );
    }
}
