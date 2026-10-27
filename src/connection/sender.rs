use crate::error::{LNErr, Result};
use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, protocol::Message},
};
use tracing::{debug, info, warn};

type WsSink = SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
type Pending = Mutex<HashMap<String, oneshot::Sender<Value>>>;
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

struct Connection {
    write: tokio::sync::Mutex<WsSink>,
    pending: Pending,
    closed: AtomicBool,
    reader: Mutex<Option<JoinHandle<()>>>,
}
impl Connection {
    fn disconnect(&self) {
        self.closed.store(true, Ordering::Release);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(reader) = self
            .reader
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            reader.abort();
        }
    }
}
/// 取消 future、超时和发送失败均清理等待者。
struct PendingRequest {
    connection: Arc<Connection>,
    echo: String,
}
impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.connection
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.echo);
    }
}

/// 一条连接仅有一个读任务：按 echo 匹配响应，事件进入独立通道。
#[derive(Clone)]
pub struct Sender {
    connection: Arc<Connection>,
    timeout: Duration,
}

impl Sender {
    /// 兼容旧调用；正向 WS 事件使用 connect_with_events。
    pub async fn connect(
        host: impl Into<String>,
        port: u16,
        timeout_seconds: u64,
        token: impl Into<String>,
    ) -> Result<Self> {
        let (sender, _events) =
            Self::connect_with_events(host, port, timeout_seconds, token).await?;
        Ok(sender)
    }
    pub async fn connect_with_events(
        host: impl Into<String>,
        port: u16,
        timeout_seconds: u64,
        token: impl Into<String>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Value>)> {
        let url = format!("ws://{}:{}", host.into(), port);
        let timeout = Duration::from_secs(timeout_seconds.max(1));
        let token = token.into();
        info!(url = %url, timeout_seconds, "连接 NapCat API");
        let mut request = url.into_client_request()?;
        if !token.is_empty() {
            request.headers_mut().insert(
                "Authorization",
                HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|e| LNErr::InvalidHeaderValue(e.to_string()))?,
            );
        }
        let (ws, _) = tokio::time::timeout(timeout, connect_async(request))
            .await
            .map_err(|_| LNErr::Timeout(timeout.as_secs()))??;
        let (write, mut read) = ws.split();
        let connection = Arc::new(Connection {
            write: tokio::sync::Mutex::new(write),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            reader: Mutex::new(None),
        });
        let weak = Arc::downgrade(&connection);
        // 无界事件队列避免插件消费速度阻塞 API 响应；宿主必须持续消费。
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(async move {
            while let Some(frame) = read.next().await {
                let Some(connection) = weak.upgrade() else {
                    break;
                };
                let value = match frame {
                    Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text),
                    Ok(Message::Binary(bytes)) => serde_json::from_slice::<Value>(&bytes),
                    Ok(Message::Ping(bytes)) => {
                        let sent = tokio::time::timeout(timeout, async {
                            connection
                                .write
                                .lock()
                                .await
                                .send(Message::Pong(bytes))
                                .await
                        })
                        .await;
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                        continue;
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => continue,
                    Err(error) => {
                        warn!(%error, "NapCat WebSocket 接收失败");
                        break;
                    }
                };
                let value = match value {
                    Ok(value) => value,
                    Err(error) => {
                        warn!(%error, "忽略无效的 NapCat JSON");
                        continue;
                    }
                };
                if value.get("post_type").and_then(Value::as_str).is_some() {
                    let _ = event_tx.send(value);
                } else if let Some(echo) = value.get("echo").and_then(Value::as_str) {
                    let waiter = connection
                        .pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(echo);
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(value);
                    } else {
                        debug!(%echo, "丢弃迟到或未知请求的 NapCat 响应");
                    }
                }
            }
            if let Some(connection) = weak.upgrade() {
                connection.disconnect();
            }
            warn!("NapCat API 连接已断开");
        });
        *connection.reader.lock().unwrap_or_else(|e| e.into_inner()) = Some(reader);
        Ok((
            Self {
                connection,
                timeout,
            },
            event_rx,
        ))
    }
    pub fn is_closed(&self) -> bool {
        self.connection.closed.load(Ordering::Acquire)
    }
    pub async fn close(&self) {
        self.connection.disconnect();
        if let Some(reader) = self
            .connection
            .reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            reader.abort();
        }
        let _ = tokio::time::timeout(self.timeout, async {
            self.connection.write.lock().await.close().await
        })
        .await;
    }
    /// 返回完整响应，检查 retcode/status。超时包含写锁等待、发送和响应等待。
    pub async fn send_api(&self, action: &str, params: Value) -> Result<Value> {
        if self.is_closed() {
            return Err(LNErr::Closed);
        }
        let echo = format!("luo9-{}", SEQUENCE.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self
                .connection
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.is_closed() {
                return Err(LNErr::Closed);
            }
            pending.insert(echo.clone(), tx);
        }
        let _guard = PendingRequest {
            connection: self.connection.clone(),
            echo: echo.clone(),
        };
        let payload = json!({"action": action, "params": params, "echo": echo}).to_string();
        let response = tokio::time::timeout(self.timeout, async {
            {
                let mut write = self.connection.write.lock().await;
                if self.is_closed() {
                    return Err(LNErr::Closed);
                }
                if let Err(error) = write.send(Message::Text(payload.into())).await {
                    self.connection.disconnect();
                    return Err(LNErr::WebSocket(error));
                }
            }
            rx.await.map_err(|_| LNErr::Closed)
        })
        .await
        .map_err(|_| LNErr::Timeout(self.timeout.as_secs()))??;
        validate_response(&response)?;
        Ok(response)
    }
    /// 返回 data，可调用任意 NapCat 扩展 API。
    async fn request_data(&self, action: &str, params: Value) -> Result<Value> {
        Ok(self
            .send_api(action, params)
            .await?
            .get("data")
            .cloned()
            .unwrap_or(Value::Null))
    }
    pub async fn get_login_info(&self) -> Result<Value> {
        self.send_api("get_login_info", json!({})).await
    }
    pub async fn send_private_message(&self, user_id: u64, message: &str) -> Result<Value> {
        self.send_api(
            "send_private_msg",
            json!({"user_id": user_id, "message": message}),
        )
        .await
    }
    pub async fn send_group_message(&self, group_id: u64, message: &str) -> Result<Value> {
        self.send_api(
            "send_group_msg",
            json!({"group_id": group_id, "message": message}),
        )
        .await
    }
    pub async fn delete_msg(&self, message_id: u64) -> Result<Value> {
        self.send_api("delete_msg", json!({"message_id": message_id}))
            .await
    }
    pub async fn set_msg_emoji_like(&self, message_id: u64, emoji_id: u64) -> Result<Value> {
        self.send_api(
            "set_msg_emoji_like",
            json!({"message_id": message_id, "emoji_id": emoji_id.to_string()}),
        )
        .await
    }
}
impl Sender {
    /// `get_status`：返回成功响应的 data。
    pub async fn get_status(&self) -> Result<Value> {
        self.request_data("get_status", serde_json::json!({})).await
    }
    /// `get_version_info`：返回成功响应的 data。
    pub async fn get_version_info(&self) -> Result<Value> {
        self.request_data("get_version_info", serde_json::json!({}))
            .await
    }
    /// `get_friend_list`：返回成功响应的 data。
    pub async fn get_friend_list(&self, no_cache: bool) -> Result<Value> {
        self.request_data("get_friend_list", serde_json::json!({"no_cache": no_cache}))
            .await
    }
    /// `get_stranger_info`：返回成功响应的 data。
    pub async fn get_stranger_info(&self, user_id: u64) -> Result<Value> {
        self.request_data("get_stranger_info", serde_json::json!({"user_id": user_id}))
            .await
    }
    /// `get_group_list`：返回成功响应的 data。
    pub async fn get_group_list(&self) -> Result<Value> {
        self.request_data("get_group_list", serde_json::json!({}))
            .await
    }
    /// `get_group_info`：返回成功响应的 data。
    pub async fn get_group_info(&self, group_id: u64, no_cache: bool) -> Result<Value> {
        self.request_data(
            "get_group_info",
            serde_json::json!({"group_id": group_id, "no_cache": no_cache}),
        )
        .await
    }
    /// `get_group_member_info`：返回成功响应的 data。
    pub async fn get_group_member_info(
        &self,
        group_id: u64,
        user_id: u64,
        no_cache: bool,
    ) -> Result<Value> {
        self.request_data(
            "get_group_member_info",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "no_cache": no_cache}),
        )
        .await
    }
    /// `get_group_member_list`：返回成功响应的 data。
    pub async fn get_group_member_list(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_member_list",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_group_honor_info`：返回成功响应的 data。
    pub async fn get_group_honor_info(&self, group_id: u64, kind: &str) -> Result<Value> {
        self.request_data(
            "get_group_honor_info",
            serde_json::json!({"group_id": group_id, "type": kind}),
        )
        .await
    }
    /// `get_msg`：返回成功响应的 data。
    pub async fn get_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data("get_msg", serde_json::json!({"message_id": message_id}))
            .await
    }
    /// `get_forward_msg`：返回成功响应的 data。
    pub async fn get_forward_msg(&self, message_id: &str) -> Result<Value> {
        self.request_data(
            "get_forward_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `get_group_msg_history`：返回成功响应的 data。
    pub async fn get_group_msg_history(
        &self,
        group_id: u64,
        message_seq: Option<&str>,
        count: u32,
        reverse_order: bool,
    ) -> Result<Value> {
        let mut params = serde_json::json!({"group_id": group_id, "message_seq": message_seq, "count": count, "reverse_order": reverse_order});
        if message_seq.is_none() {
            params.as_object_mut().unwrap().remove("message_seq");
        }
        self.request_data("get_group_msg_history", params).await
    }
    /// `get_friend_msg_history`：返回成功响应的 data。
    pub async fn get_friend_msg_history(
        &self,
        user_id: u64,
        message_seq: Option<&str>,
        count: u32,
        reverse_order: bool,
    ) -> Result<Value> {
        let mut params = serde_json::json!({"user_id": user_id, "message_seq": message_seq, "count": count, "reverse_order": reverse_order});
        if message_seq.is_none() {
            params.as_object_mut().unwrap().remove("message_seq");
        }
        self.request_data("get_friend_msg_history", params).await
    }
    /// `get_image`：返回成功响应的 data。
    pub async fn get_image(&self, file: &str) -> Result<Value> {
        self.request_data("get_image", serde_json::json!({"file": file}))
            .await
    }
    /// `get_file`：返回成功响应的 data。
    pub async fn get_file(&self, file: &str) -> Result<Value> {
        self.request_data("get_file", serde_json::json!({"file": file}))
            .await
    }
    /// `get_record`：返回成功响应的 data。
    pub async fn get_record(&self, file: &str, out_format: &str) -> Result<Value> {
        self.request_data(
            "get_record",
            serde_json::json!({"file": file, "out_format": out_format}),
        )
        .await
    }
    /// `ocr_image`：返回成功响应的 data。
    pub async fn ocr_image(&self, image: &str) -> Result<Value> {
        self.request_data("ocr_image", serde_json::json!({"image": image}))
            .await
    }
    /// `can_send_image`：返回成功响应的 data。
    pub async fn can_send_image(&self) -> Result<Value> {
        self.request_data("can_send_image", serde_json::json!({}))
            .await
    }
    /// `can_send_record`：返回成功响应的 data。
    pub async fn can_send_record(&self) -> Result<Value> {
        self.request_data("can_send_record", serde_json::json!({}))
            .await
    }
    /// `send_like`：返回成功响应的 data。
    pub async fn send_like(&self, user_id: u64, times: u32) -> Result<Value> {
        self.request_data(
            "send_like",
            serde_json::json!({"user_id": user_id, "times": times}),
        )
        .await
    }
    /// `set_friend_add_request`：返回成功响应的 data。
    pub async fn set_friend_add_request(
        &self,
        flag: &str,
        approve: bool,
        remark: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_friend_add_request",
            serde_json::json!({"flag": flag, "approve": approve, "remark": remark}),
        )
        .await
    }
    /// `set_group_add_request`：返回成功响应的 data。
    pub async fn set_group_add_request(
        &self,
        flag: &str,
        approve: bool,
        reason: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_group_add_request",
            serde_json::json!({"flag": flag, "approve": approve, "reason": reason}),
        )
        .await
    }
    /// `set_friend_remark`：返回成功响应的 data。
    pub async fn set_friend_remark(&self, user_id: u64, remark: &str) -> Result<Value> {
        self.request_data(
            "set_friend_remark",
            serde_json::json!({"user_id": user_id, "remark": remark}),
        )
        .await
    }
    /// `set_group_ban`：返回成功响应的 data。
    pub async fn set_group_ban(&self, group_id: u64, user_id: u64, duration: u32) -> Result<Value> {
        self.request_data(
            "set_group_ban",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "duration": duration}),
        )
        .await
    }
    /// `set_group_kick`：返回成功响应的 data。
    pub async fn set_group_kick(
        &self,
        group_id: u64,
        user_id: u64,
        reject_add_request: bool,
    ) -> Result<Value> {
        self.request_data("set_group_kick", serde_json::json!({"group_id": group_id, "user_id": user_id, "reject_add_request": reject_add_request})).await
    }
    /// `set_group_whole_ban`：返回成功响应的 data。
    pub async fn set_group_whole_ban(&self, group_id: u64, enable: bool) -> Result<Value> {
        self.request_data(
            "set_group_whole_ban",
            serde_json::json!({"group_id": group_id, "enable": enable}),
        )
        .await
    }
    /// `set_group_admin`：返回成功响应的 data。
    pub async fn set_group_admin(
        &self,
        group_id: u64,
        user_id: u64,
        enable: bool,
    ) -> Result<Value> {
        self.request_data(
            "set_group_admin",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "enable": enable}),
        )
        .await
    }
    /// `set_group_card`：返回成功响应的 data。
    pub async fn set_group_card(&self, group_id: u64, user_id: u64, card: &str) -> Result<Value> {
        self.request_data(
            "set_group_card",
            serde_json::json!({"group_id": group_id, "user_id": user_id, "card": card}),
        )
        .await
    }
    /// `set_group_name`：返回成功响应的 data。
    pub async fn set_group_name(&self, group_id: u64, group_name: &str) -> Result<Value> {
        self.request_data(
            "set_group_name",
            serde_json::json!({"group_id": group_id, "group_name": group_name}),
        )
        .await
    }
    /// `set_group_leave`：返回成功响应的 data。
    pub async fn set_group_leave(&self, group_id: u64, is_dismiss: bool) -> Result<Value> {
        self.request_data(
            "set_group_leave",
            serde_json::json!({"group_id": group_id, "is_dismiss": is_dismiss}),
        )
        .await
    }
    /// `set_group_special_title`：返回成功响应的 data。
    pub async fn set_group_special_title(
        &self,
        group_id: u64,
        user_id: u64,
        special_title: &str,
    ) -> Result<Value> {
        self.request_data("set_group_special_title", serde_json::json!({"group_id": group_id, "user_id": user_id, "special_title": special_title})).await
    }
    /// `group_poke`：返回成功响应的 data。
    pub async fn group_poke(&self, group_id: u64, user_id: u64) -> Result<Value> {
        self.request_data(
            "group_poke",
            serde_json::json!({"group_id": group_id, "user_id": user_id}),
        )
        .await
    }
    /// `friend_poke`：返回成功响应的 data。
    pub async fn friend_poke(&self, user_id: u64) -> Result<Value> {
        self.request_data("friend_poke", serde_json::json!({"user_id": user_id}))
            .await
    }
    /// `set_self_longnick`：返回成功响应的 data。
    pub async fn set_self_longnick(&self, long_nick: &str) -> Result<Value> {
        self.request_data(
            "set_self_longnick",
            serde_json::json!({"longNick": long_nick}),
        )
        .await
    }
    /// `set_input_status`：返回成功响应的 data。
    pub async fn set_input_status(&self, user_id: u64, event_type: u32) -> Result<Value> {
        self.request_data(
            "set_input_status",
            serde_json::json!({"user_id": user_id, "event_type": event_type}),
        )
        .await
    }
    /// `get_essence_msg_list`：返回成功响应的 data。
    pub async fn get_essence_msg_list(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_essence_msg_list",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `set_essence_msg`：返回成功响应的 data。
    pub async fn set_essence_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data(
            "set_essence_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `delete_essence_msg`：返回成功响应的 data。
    pub async fn delete_essence_msg(&self, message_id: i64) -> Result<Value> {
        self.request_data(
            "delete_essence_msg",
            serde_json::json!({"message_id": message_id}),
        )
        .await
    }
    /// `upload_group_file`：返回成功响应的 data。
    pub async fn upload_group_file(
        &self,
        group_id: u64,
        file: &str,
        name: &str,
        folder: Option<&str>,
    ) -> Result<Value> {
        let mut params =
            serde_json::json!({"group_id": group_id, "file": file, "name": name, "folder": folder});
        if folder.is_none() {
            params.as_object_mut().unwrap().remove("folder");
        }
        self.request_data("upload_group_file", params).await
    }
    /// `upload_private_file`：返回成功响应的 data。
    pub async fn upload_private_file(&self, user_id: u64, file: &str, name: &str) -> Result<Value> {
        self.request_data(
            "upload_private_file",
            serde_json::json!({"user_id": user_id, "file": file, "name": name}),
        )
        .await
    }
    /// `get_group_root_files`：返回成功响应的 data。
    pub async fn get_group_root_files(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_root_files",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_group_files_by_folder`：返回成功响应的 data。
    pub async fn get_group_files_by_folder(&self, group_id: u64, folder_id: &str) -> Result<Value> {
        self.request_data(
            "get_group_files_by_folder",
            serde_json::json!({"group_id": group_id, "folder_id": folder_id}),
        )
        .await
    }
    /// `get_group_file_url`：返回成功响应的 data。
    pub async fn get_group_file_url(&self, group_id: u64, file_id: &str) -> Result<Value> {
        self.request_data(
            "get_group_file_url",
            serde_json::json!({"group_id": group_id, "file_id": file_id}),
        )
        .await
    }
    /// `get_group_file_system_info`：返回成功响应的 data。
    pub async fn get_group_file_system_info(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_file_system_info",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `create_group_file_folder`：返回成功响应的 data。
    pub async fn create_group_file_folder(&self, group_id: u64, name: &str) -> Result<Value> {
        self.request_data(
            "create_group_file_folder",
            serde_json::json!({"group_id": group_id, "name": name}),
        )
        .await
    }
    /// `delete_group_folder`：返回成功响应的 data。
    pub async fn delete_group_folder(&self, group_id: u64, folder_id: &str) -> Result<Value> {
        self.request_data(
            "delete_group_folder",
            serde_json::json!({"group_id": group_id, "folder_id": folder_id}),
        )
        .await
    }
    /// `delete_group_file`：返回成功响应的 data。
    pub async fn delete_group_file(&self, group_id: u64, file_id: &str) -> Result<Value> {
        self.request_data(
            "delete_group_file",
            serde_json::json!({"group_id": group_id, "file_id": file_id}),
        )
        .await
    }
    /// `_send_group_notice`：返回成功响应的 data。
    pub async fn send_group_notice(&self, group_id: u64, content: &str) -> Result<Value> {
        self.request_data(
            "_send_group_notice",
            serde_json::json!({"group_id": group_id, "content": content}),
        )
        .await
    }
    /// `_get_group_notice`：返回成功响应的 data。
    pub async fn get_group_notice(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "_get_group_notice",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `_del_group_notice`：返回成功响应的 data。
    pub async fn delete_group_notice(&self, group_id: u64, notice_id: &str) -> Result<Value> {
        self.request_data(
            "_del_group_notice",
            serde_json::json!({"group_id": group_id, "notice_id": notice_id}),
        )
        .await
    }
    /// `get_group_at_all_remain`：返回成功响应的 data。
    pub async fn get_group_at_all_remain(&self, group_id: u64) -> Result<Value> {
        self.request_data(
            "get_group_at_all_remain",
            serde_json::json!({"group_id": group_id}),
        )
        .await
    }
    /// `get_credentials`：返回成功响应的 data。
    pub async fn get_credentials(&self, domain: &str) -> Result<Value> {
        self.request_data("get_credentials", serde_json::json!({"domain": domain}))
            .await
    }
    /// `send_group_msg`：返回成功响应的 data。
    pub async fn send_group_segments(
        &self,
        group_id: u64,
        message: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_group_msg",
            serde_json::json!({"group_id": group_id, "message": message}),
        )
        .await
    }
    /// `send_private_msg`：返回成功响应的 data。
    pub async fn send_private_segments(
        &self,
        user_id: u64,
        message: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_private_msg",
            serde_json::json!({"user_id": user_id, "message": message}),
        )
        .await
    }
    /// `send_group_forward_msg`：返回成功响应的 data。
    pub async fn send_group_forward_msg(
        &self,
        group_id: u64,
        messages: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_group_forward_msg",
            serde_json::json!({"group_id": group_id, "messages": messages}),
        )
        .await
    }
    /// `send_private_forward_msg`：返回成功响应的 data。
    pub async fn send_private_forward_msg(
        &self,
        user_id: u64,
        messages: Vec<luo9_sdk::segment::Segment>,
    ) -> Result<Value> {
        self.request_data(
            "send_private_forward_msg",
            serde_json::json!({"user_id": user_id, "messages": messages}),
        )
        .await
    }
    /// `delete_msg`：返回成功响应的 data。
    pub async fn delete_msg_signed(&self, message_id: i64) -> Result<Value> {
        self.request_data("delete_msg", serde_json::json!({"message_id": message_id}))
            .await
    }
    /// `set_msg_emoji_like`：返回成功响应的 data。
    pub async fn set_msg_emoji_like_signed(
        &self,
        message_id: i64,
        emoji_id: &str,
    ) -> Result<Value> {
        self.request_data(
            "set_msg_emoji_like",
            serde_json::json!({"message_id": message_id, "emoji_id": emoji_id}),
        )
        .await
    }
}

impl Sender {
    /// 执行 SDK 发送协议中的强类型动作；这是核心插件桥接的唯一入口。
    pub(crate) async fn execute_action(
        &self,
        action: &luo9_sdk::send::SendAction,
    ) -> Result<Value> {
        use luo9_sdk::send::SendAction;
        match action {
            SendAction::SendGroupMsg { group_id, message } => {
                self.send_group_message(*group_id, message).await
            }
            SendAction::SendPrivateMsg { user_id, message } => {
                self.send_private_message(*user_id, message).await
            }
            SendAction::DeleteMsg { message_id } => self.delete_msg(*message_id).await,
            SendAction::SetMsgEmojiLike {
                message_id,
                emoji_id,
            } => self.set_msg_emoji_like(*message_id, *emoji_id).await,
            SendAction::SendGroupSegments { group_id, message } => {
                self.send_group_segments(*group_id, message.clone()).await
            }
            SendAction::SendPrivateSegments { user_id, message } => {
                self.send_private_segments(*user_id, message.clone()).await
            }
            SendAction::Query { api, params, .. } => self.request_data(api, params.clone()).await,
        }
    }

    pub(crate) async fn execute_query(&self, api: &str, params: Value) -> Result<Value> {
        self.send_api(api, params).await
    }
}

fn validate_response(response: &Value) -> Result<()> {
    let retcode = response
        .get("retcode")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .ok_or_else(|| LNErr::InvalidResponse("缺少有效 retcode".into()))?;
    let status = response.get("status").and_then(Value::as_str);
    if retcode != 0 || !matches!(status, Some("ok") | Some("async")) {
        let message = ["message", "wording"]
            .iter()
            .filter_map(|key| response.get(key).and_then(Value::as_str))
            .find(|s| !s.is_empty())
            .unwrap_or("NapCat API 返回失败状态")
            .to_owned();
        return Err(LNErr::Api { retcode, message });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;
    #[tokio::test]
    async fn concurrent_requests_match_echo_amid_events_and_out_of_order_responses() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let mut requests = Vec::new();
            for _ in 0..16 {
                let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
                    panic!()
                };
                requests.push(serde_json::from_str::<Value>(&text).unwrap());
                ws.send(Message::Text(
                    json!({"post_type":"meta_event","meta_event_type":"heartbeat"})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            }
            for request in requests.into_iter().rev() {
                ws.send(Message::Text(json!({"status":"ok","retcode":0,"data":request["params"],"echo":request["echo"]}).to_string().into())).await.unwrap();
            }
            ws.close(None).await.unwrap();
        });
        let (sender, mut events) = Sender::connect_with_events("127.0.0.1", port, 3, "")
            .await
            .unwrap();
        let results = futures_util::future::join_all(
            (0..16).map(|n| sender.request_data("get_msg", json!({"n":n}))),
        )
        .await;
        for (n, result) in results.into_iter().enumerate() {
            assert_eq!(result.unwrap()["n"], n);
        }
        let mut count = 0;
        while events.recv().await.is_some() {
            count += 1;
        }
        assert_eq!(count, 16);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn canceled_requests_are_removed_and_disconnect_wakes_waiters() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen_rx) = oneshot::channel();
        let (close_tx, close_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            ws.next().await.unwrap().unwrap();
            seen_tx.send(()).unwrap();
            close_rx.await.unwrap();
            ws.close(None).await.unwrap();
        });
        let sender = Sender::connect("127.0.0.1", port, 30, "").await.unwrap();
        let cloned = sender.clone();
        let canceled = tokio::spawn(async move { cloned.request_data("get_msg", json!({})).await });
        seen_rx.await.unwrap();
        canceled.abort();
        let _ = canceled.await;
        assert!(sender.connection.pending.lock().unwrap().is_empty());
        close_tx.send(()).unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            sender.request_data("get_status", json!({})),
        )
        .await
        .unwrap();
        assert!(result.is_err());
        server.await.unwrap();
    }
    #[test]
    fn failed_status_and_retcode_are_errors() {
        assert!(matches!(
            validate_response(&json!({"status":"failed","retcode":1200,"wording":"无权限"})),
            Err(LNErr::Api { retcode: 1200, .. })
        ));
        assert!(validate_response(&json!({"status":"failed","retcode":0})).is_err());
        assert!(validate_response(&json!({"status":"ok"})).is_err());
        assert!(validate_response(&json!({"status":"ok","retcode":"0"})).is_ok());
    }

    #[tokio::test]
    async fn timed_out_requests_are_cleaned_and_late_responses_are_discarded() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let Message::Text(raw) = ws.next().await.unwrap().unwrap() else {
                panic!()
            };
            let request: Value = serde_json::from_str(&raw).unwrap();
            tokio::time::sleep(Duration::from_millis(1100)).await;
            ws.send(Message::Text(
                json!({"status":"ok", "retcode":0, "data":"late", "echo":request["echo"]})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            let Message::Text(raw) = ws.next().await.unwrap().unwrap() else {
                panic!()
            };
            let request: Value = serde_json::from_str(&raw).unwrap();
            ws.send(Message::Text(
                json!({"status":"ok", "retcode":0, "data":"second", "echo":request["echo"]})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            ws.close(None).await.unwrap();
        });
        let (sender, mut events) = Sender::connect_with_events("127.0.0.1", port, 1, "")
            .await
            .unwrap();
        assert!(matches!(
            sender.request_data("first", json!({})).await,
            Err(LNErr::Timeout(1))
        ));
        assert!(sender.connection.pending.lock().unwrap().is_empty());
        assert_eq!(
            sender.request_data("second", json!({})).await.unwrap(),
            "second"
        );
        server.await.unwrap();
        assert!(events.recv().await.is_none());
    }
}
