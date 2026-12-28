// src/plugin/data.rs
// 插件数据类型定义

use crate::event::MetaEvent;
use crate::message::Message;
use crate::notice::Notice;
use crate::request::Request;
use serde::Serialize;

/// 插件数据类型枚举
/// 统一所有可能传递给插件的数据类型
#[derive(Debug, Clone, Serialize)]
pub enum PluginData {
    /// 消息类型
    Message(Message),
    /// 元事件类型
    MetaEvent(MetaEvent),
    /// 通知类型
    Notice(Notice),
    /// 请求类型
    Request(Request),
}
