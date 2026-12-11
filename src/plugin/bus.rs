// src/plugin/bus.rs

pub use luo9_sdk::bus::{Bus, BusError};
use tracing::{debug, error, info, warn};

use super::data::PluginData;

pub const TOPIC_MESSAGE: &str = "luo9_message";
pub const TOPIC_META_EVENT: &str = "luo9_meta_event";
pub const TOPIC_NOTICE: &str = "luo9_notice";
pub const TOPIC_REQUEST: &str = "luo9_request";
pub const TOPIC_TASK_MISO: &str = "luo9_task_miso";
pub const TOPIC_TASK: &str = "luo9_task";
pub const TOPIC_SEND: &str = "luo9_send";
pub const TOPIC_SENT: &str = "luo9_sent";
pub use luo9_sdk::napcat::TOPIC_RESPONSE;
pub const TOPIC_VERSION: &str = "luo9_version";
pub const TOPIC_VERSION_REPLY: &str = "luo9_version_reply";

pub fn publish_data(data: &PluginData) {
    let topic_name = match data {
        PluginData::Message(_) => TOPIC_MESSAGE,
        PluginData::MetaEvent(_) => TOPIC_META_EVENT,
        PluginData::Notice(_) => TOPIC_NOTICE,
        PluginData::Request(_) => TOPIC_REQUEST,
    };

    let payload = match serde_json::to_string(data) {
        Ok(json) => json,
        Err(e) => {
            error!("序列化 PluginData 失败: {}", e);
            return;
        }
    };

    debug!("消息推送内容: {}", payload);
    let topic = Bus::topic(topic_name);
    match topic.publish(&payload) {
        Ok(()) => debug!("已发布到 topic: {}", topic_name),
        Err(e) => error!("发布到 topic {} 失败: {:?}", topic_name, e),
    }
}

/// 一个在独立 tokio task 中运行的 topic 接收循环
///
/// 内部使用 `spawn_blocking` + `wait_pop` 阻塞等待消息，不占用 tokio worker 线程。
/// 退出有两条路径：插件侧取消订阅（收到哨兵）或宿主调用 `shutdown()`/`abort()`。
pub struct TopicReceiver {
    topic: &'static str,
    sub_id: usize,
    handle: tokio::task::JoinHandle<()>,
}

impl TopicReceiver {
    /// 启动接收器。订阅在返回前完成，避免刚加载的插件发布查询时接收器尚未就绪。
    pub fn start<F, Fut>(topic_name: &'static str, handler: F) -> Self
    where
        F: Fn(String) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        let sub_id = Bus::topic(topic_name)
            .subscribe()
            .unwrap_or_else(|e| panic!("订阅 {} topic 失败: {:?}", topic_name, e));
        let handle = tokio::spawn(async move {
            info!(
                "bus 接收器已启动: topic={}, subscriber_id={}",
                topic_name, sub_id
            );

            loop {
                let result =
                    tokio::task::spawn_blocking(move || Bus::topic(topic_name).wait_pop(sub_id))
                        .await
                        .expect("spawn_blocking panicked");

                match result {
                    Ok(json) => handler(json).await,
                    Err(BusError::Unsubscribed) => break,
                    Err(e) => error!("bus wait_pop 失败: {:?}", e),
                }
            }
        });
        Self {
            topic: topic_name,
            sub_id,
            handle,
        }
    }

    /// 优雅停止：先取消订阅唤醒阻塞线程，再等任务收尾，超时则强制中止
    pub async fn shutdown(self) {
        if let Err(error) = Bus::topic(self.topic).unsubscribe(self.sub_id) {
            warn!("取消订阅 {} 失败: {:?}", self.topic, error);
        }
        let handle = self.handle;
        let abort = handle.abort_handle();
        if tokio::time::timeout(std::time::Duration::from_secs(1), handle)
            .await
            .is_err()
        {
            abort.abort();
            warn!("bus 接收器 {} 未在 1s 内结束，已强制中止", self.topic);
        }
    }

    /// 同步中止：没有 async 上下文时用，取消订阅后直接 abort 任务
    pub fn abort(self) {
        let _ = Bus::topic(self.topic).unsubscribe(self.sub_id);
        self.handle.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// 接收器能收到消息，也能被宿主从外部停掉
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn topic_receiver_stops_when_shutdown() {
        Bus::init().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let receiver = TopicReceiver::start("luo9_test_receiver_shutdown", move |payload| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(payload);
            }
        });
        Bus::topic("luo9_test_receiver_shutdown")
            .publish("ping")
            .unwrap();
        let received = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(2)))
            .await
            .unwrap();
        assert_eq!(received.ok().as_deref(), Some("ping"));

        tokio::time::timeout(Duration::from_secs(3), receiver.shutdown())
            .await
            .expect("接收器未能在限定时间内停止");
    }
}
