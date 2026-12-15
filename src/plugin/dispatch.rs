// src/plugin/dispatch.rs
//! 优先级定向分发：按 priority 降序 publish_to，遇到 block_enabled 即停止。
//!
//! 消息、通知、元事件、请求四条链路的差别只有 topic、payload 与统计函数，
//! 所以这里只保留一份遍历逻辑，四条链路各写一个薄封装。

use std::sync::RwLock;
use std::time::Instant;
use tracing::{debug, error, info};

use super::bus::Bus;
use super::data::PluginData;
use super::manager::{DispatchEntry, GLOBAL_PLUGIN_MANAGER, PluginManager};
use crate::event::MetaEvent;
use crate::message::Message;
use crate::notice::Notice;
use crate::request::Request;

/// 优先级分发列表（无锁快速路径读取）
static DISPATCH_LIST: RwLock<Vec<DispatchEntry>> = RwLock::new(Vec::new());

/// 分发列表是进程级全局状态：管理层（插件启停、存活巡检）的测试也会改写它。
/// 所有会调用 `update_dispatch_list` 的测试都先拿这把锁，串行执行避免互相踩踏。
#[cfg(test)]
pub(crate) static DISPATCH_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 从分发条目里挑出某个 topic 的 subscriber
type SubIdSelector = fn(&DispatchEntry) -> Option<usize>;

/// 记录一次成功分发的耗时统计
type StatsRecorder = fn(&mut PluginManager, &str, u64);

/// 更新分发列表（插件启用/禁用/配置变更时调用）
pub fn update_dispatch_list(entries: Vec<DispatchEntry>) {
    match DISPATCH_LIST.write() {
        Ok(mut list) => {
            info!("[dispatch] 分发列表更新，共 {} 个活跃插件:", entries.len());
            entries.iter().for_each(|entry| {
                let msg = entry
                    .message_sub_id
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "无".into());
                let notice = entry
                    .notice_sub_id
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "无".into());
                let meta = entry
                    .meta_event_sub_id
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "无".into());
                info!(
                    "  - {} (priority={}, block={}, msg_sub={}, notice_sub={}, meta_sub={})",
                    entry.name, entry.priority, entry.block_enabled, msg, notice, meta
                );
            });
            *list = entries;
        }
        Err(e) => {
            error!("更新分发列表失败: {}", e);
        }
    }
}

/// 按优先级降序遍历分发列表：定向推送、按需阻断、记录统计
fn dispatch_payload(
    topic: &'static str,
    payload: &str,
    label: &str,
    select_sub_id: SubIdSelector,
    record_stats: StatsRecorder,
) {
    let list = match DISPATCH_LIST.read() {
        Ok(list) => list,
        Err(e) => {
            error!("读取分发列表失败: {}", e);
            return;
        }
    };

    if list.is_empty() {
        debug!("[dispatch] 分发列表为空，{}被丢弃", label);
        return;
    }

    for entry in list.iter() {
        let Some(sub_id) = select_sub_id(entry) else {
            continue;
        };

        let start = Instant::now();
        match Bus::topic(topic).publish_to(payload, &[sub_id]) {
            Ok(()) => {
                let elapsed = start.elapsed().as_micros() as u64;
                info!(
                    "[dispatch] 已分发{}到 {} (sub_id={}, priority={}, 耗时={}μs)",
                    label, entry.name, sub_id, entry.priority, elapsed
                );
                if let Ok(mut manager) = GLOBAL_PLUGIN_MANAGER.try_lock() {
                    record_stats(&mut manager, &entry.name, elapsed);
                }
            }
            Err(e) => {
                error!(
                    "[dispatch] 定向分发{}到 {} 失败: {:?}",
                    label, entry.name, e
                );
                if let Ok(mut manager) = GLOBAL_PLUGIN_MANAGER.try_lock() {
                    manager.update_error_stats(&entry.name);
                }
            }
        }

        // 该插件启用了阻断：后续插件不再收到这条事件
        if entry.block_enabled {
            info!("[dispatch] 插件 {} 启用了阻断，停止后续分发", entry.name);
            break;
        }
    }
}

/// 优先级分发消息（定向推送，支持阻断）
pub fn priority_dispatch_message(msg: Message) {
    match serde_json::to_string(&PluginData::Message(msg)) {
        Ok(payload) => dispatch_payload(
            super::bus::TOPIC_MESSAGE,
            &payload,
            "消息",
            |entry| entry.message_sub_id,
            PluginManager::update_message_stats,
        ),
        Err(e) => error!("序列化消息失败: {}", e),
    }
}

/// 优先级分发通知（定向推送，支持阻断）
pub fn priority_dispatch_notice(notice: Notice) {
    match serde_json::to_string(&PluginData::Notice(notice)) {
        Ok(payload) => dispatch_payload(
            super::bus::TOPIC_NOTICE,
            &payload,
            "通知",
            |entry| entry.notice_sub_id,
            PluginManager::update_notice_stats,
        ),
        Err(e) => error!("序列化通知失败: {}", e),
    }
}

/// 优先级分发元事件（定向推送，支持阻断）
pub fn priority_dispatch_meta_event(event: MetaEvent) {
    match serde_json::to_string(&PluginData::MetaEvent(event)) {
        Ok(payload) => dispatch_payload(
            super::bus::TOPIC_META_EVENT,
            &payload,
            "元事件",
            |entry| entry.meta_event_sub_id,
            PluginManager::update_meta_event_stats,
        ),
        Err(e) => error!("序列化元事件失败: {}", e),
    }
}

/// 优先级分发请求（定向推送，支持阻断）
pub fn priority_dispatch_request(request: Request) {
    match serde_json::to_string(&PluginData::Request(request)) {
        Ok(payload) => dispatch_payload(
            super::bus::TOPIC_REQUEST,
            &payload,
            "请求",
            |entry| entry.request_sub_id,
            PluginManager::update_request_stats,
        ),
        Err(e) => error!("序列化请求失败: {}", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_TOPIC: &str = "luo9_dispatch_test";

    fn entry(
        name: &str,
        priority: i32,
        block: bool,
        message_sub_id: Option<usize>,
    ) -> DispatchEntry {
        DispatchEntry {
            name: name.to_string(),
            priority,
            block_enabled: block,
            message_sub_id,
            notice_sub_id: None,
            meta_event_sub_id: None,
            request_sub_id: None,
        }
    }

    /// 高优先级先收到；它启用阻断后低优先级收不到；没订阅该 topic 的插件被跳过
    #[test]
    fn blocking_plugin_stops_lower_priority_entries() {
        let _guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Bus::init().unwrap();
        let high = Bus::topic(TEST_TOPIC).subscribe_independent().unwrap();
        let low = Bus::topic(TEST_TOPIC).subscribe_independent().unwrap();
        let other = Bus::topic("luo9_dispatch_test_other")
            .subscribe_independent()
            .unwrap();

        update_dispatch_list(vec![
            entry("high", 100, true, Some(high)),
            entry("no_topic", 50, false, Some(other)),
            entry("low", 0, false, Some(low)),
        ]);

        dispatch_payload(
            TEST_TOPIC,
            "{}",
            "测试",
            |entry| entry.message_sub_id,
            PluginManager::update_message_stats,
        );

        assert_eq!(Bus::topic(TEST_TOPIC).pop(high).as_deref(), Some("{}"));
        assert!(
            Bus::topic(TEST_TOPIC).pop(low).is_none(),
            "高优先级插件阻断后，低优先级不应收到消息"
        );
        assert!(
            Bus::topic("luo9_dispatch_test_other").pop(other).is_none(),
            "未订阅目标 topic 的插件不应被投递"
        );

        update_dispatch_list(Vec::new());
    }
}
