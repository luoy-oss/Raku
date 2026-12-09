use crate::error::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::sync::Arc;
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc},
};
use tokio_tungstenite::{accept_async, tungstenite::protocol::Message};
use tracing::{info, warn};

struct ReaderTask(tokio::task::JoinHandle<()>);
impl Drop for ReaderTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 每个反向连接独立读取，闲置客户端不会锁住其他客户端或阻止新连接。
#[derive(Clone)]
pub struct Receiver {
    host: String,
    port: u16,
    events_tx: mpsc::UnboundedSender<Value>,
    events_rx: Arc<Mutex<mpsc::UnboundedReceiver<Value>>>,
}
impl Receiver {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        Self {
            host: host.into(),
            port,
            events_tx,
            events_rx: Arc::new(Mutex::new(events_rx)),
        }
    }
    pub async fn start(&self) -> Result<()> {
        self.napcat_start().await
    }
    pub async fn napcat_start(&self) -> Result<()> {
        let listener = TcpListener::bind(format!("{}:{}", self.host, self.port)).await?;
        self.serve(listener).await
    }

    async fn serve(&self, listener: TcpListener) -> Result<()> {
        info!(port = self.port, "NapCat 反向 WS 接收器已启动");
        let mut readers: Vec<ReaderTask> = Vec::new();
        loop {
            let (stream, addr) = listener.accept().await?;
            readers.retain(|reader| !reader.0.is_finished());
            let events = self.events_tx.clone();
            readers.push(ReaderTask(tokio::spawn(async move {
                let mut ws = match tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    accept_async(stream),
                )
                .await
                {
                    Ok(Ok(ws)) => ws,
                    _ => {
                        warn!(%addr, "NapCat 反向 WS 握手失败或超时");
                        return;
                    }
                };
                while let Some(frame) = ws.next().await {
                    let parsed = match frame {
                        Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text),
                        Ok(Message::Binary(bytes)) => serde_json::from_slice::<Value>(&bytes),
                        Ok(Message::Ping(bytes)) => {
                            if !matches!(
                                tokio::time::timeout(
                                    std::time::Duration::from_secs(10),
                                    ws.send(Message::Pong(bytes))
                                )
                                .await,
                                Ok(Ok(()))
                            ) {
                                break;
                            }
                            continue;
                        }
                        Ok(Message::Close(_)) | Err(_) => break,
                        Ok(_) => continue,
                    };
                    match parsed {
                        Ok(value) if value.get("post_type").and_then(Value::as_str).is_some() => {
                            let _ = events.send(value);
                        }
                        Ok(_) => {}
                        Err(error) => warn!(%error, "忽略无效的反向 WS 事件"),
                    }
                }
            })));
        }
    }
    pub async fn receive_one(&self) -> Result<Option<Value>> {
        Ok(self.events_rx.lock().await.try_recv().ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn an_idle_reverse_client_does_not_block_another_client() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let receiver = Receiver::new("127.0.0.1", address.port());
        let cloned = receiver.clone();
        let server = tokio::spawn(async move { cloned.serve(listener).await });
        let (_idle, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        let (mut active, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        active
            .send(Message::Text(
                serde_json::json!({"post_type":"message", "user_id":123})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                if let Some(event) = receiver.receive_one().await.unwrap() {
                    break event;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(event["user_id"], 123);
        server.abort();
        let _ = server.await;
    }
}
