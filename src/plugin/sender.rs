//! SDK 发送/查询桥接。共享线协议，并将查询结果定向送回调用者。
use super::bus;
use crate::{connection::Sender, error::LNErr};
use luo9_sdk::{
    napcat::ApiResponse,
    segment::Segment,
    send::{SendAction, SendRequest},
};
use serde_json::{Value, json};
use tokio::sync::{Mutex, Semaphore};
use tracing::{debug, error, info};

static GLOBAL_SENDER: Mutex<Option<Sender>> = Mutex::const_new(None);
pub async fn init_sender(sender: Sender) {
    *GLOBAL_SENDER.lock().await = Some(sender);
    info!("bus 消息发送器已初始化");
}
pub async fn clear_sender() {
    *GLOBAL_SENDER.lock().await = None;
}

/// 查询实际 API 连接状态，包含后台重连建立的新连接。
pub async fn is_connected() -> bool {
    GLOBAL_SENDER
        .lock()
        .await
        .as_ref()
        .is_some_and(|sender| !sender.is_closed())
}

pub fn start_send_receiver() -> bus::TopicReceiver {
    // 限制并发数量，避免 API 请求积压成为无界 tokio task。
    let permits = std::sync::Arc::new(Semaphore::new(32));
    bus::TopicReceiver::start(bus::TOPIC_SEND, move |json| {
        let permits = permits.clone();
        async move {
            match serde_json::from_str::<SendRequest>(&json) {
                Ok(request) => {
                    let Ok(permit) = permits.acquire_owned().await else {
                        return;
                    };
                    tokio::spawn(async move {
                        let _permit = permit;
                        handle_request(request).await;
                    });
                }
                Err(error) => error!(%error, "解析发送请求失败"),
            }
        }
    })
}

async fn handle_request(request: SendRequest) {
    // 网络等待期间不持有全局锁。
    let sender = GLOBAL_SENDER.lock().await.clone();
    let (api, params) = request.action.api_call();
    let result = match sender {
        Some(sender) => match &request.action {
            SendAction::Query { api, params, .. } => {
                sender.execute_query(api, params.clone()).await
            }
            _ => sender.execute_action(&request.action).await,
        },
        None => Err(LNErr::Closed),
    };
    if let Ok(response) = &result {
        publish_sent_echo(api, &params, response);
    }
    if let SendAction::Query {
        req_id,
        response_subscriber,
        ..
    } = &request.action
    {
        let response = query_response(req_id, api, result);
        let payload = json!({"ApiResponse": response}).to_string();
        let topic = bus::Bus::topic(bus::TOPIC_RESPONSE);
        let published = match response_subscriber {
            Some(subscriber) => topic.publish_to(&payload, &[*subscriber]),
            None => topic.publish(&payload),
        };
        if let Err(error) = published {
            error!(?error, %api, "发布 API 查询响应失败");
        }
    } else if let Err(error) = result {
        error!(%api, %error, "NapCat API 调用失败");
    }
}

fn query_response(req_id: &str, api: &str, result: crate::error::Result<Value>) -> ApiResponse {
    match result {
        Ok(response) => ApiResponse {
            req_id: req_id.to_owned(),
            api: api.to_owned(),
            ok: true,
            data: response.get("data").cloned().unwrap_or(Value::Null),
            retcode: Some(0),
            error: None,
        },
        Err(error) => ApiResponse {
            req_id: req_id.to_owned(),
            api: api.to_owned(),
            ok: false,
            data: Value::Null,
            retcode: match &error {
                LNErr::Api { retcode, .. } => Some(*retcode),
                _ => None,
            },
            error: Some(error.to_string()),
        },
    }
}

fn signed_message_id(response: &Value) -> Option<i64> {
    let id = response.get("data")?.get("message_id")?;
    id.as_i64().or_else(|| id.as_str()?.parse().ok())
}

/// CQ 和消息段的回执都提供 message_format；原有 message 字段仍是字符串。
fn publish_sent_echo(api: &str, params: &Value, response: &Value) {
    if !matches!(
        api,
        "send_group_msg"
            | "send_private_msg"
            | "send_msg"
            | "send_group_forward_msg"
            | "send_private_forward_msg"
    ) {
        return;
    }
    let Some(message_id) = signed_message_id(response) else {
        debug!("发送响应没有 message_id");
        return;
    };
    let message = params
        .get("message")
        .or_else(|| params.get("messages"))
        .cloned()
        .unwrap_or(Value::Null);
    let segments: Vec<Segment> = serde_json::from_value(message.clone()).unwrap_or_default();
    let format = if message.is_array() {
        "array"
    } else {
        "string"
    };
    crate::message::history::record_outbound(params, message_id);
    let payload = json!({"Sent": {
        "group_id": params.get("group_id"), "user_id": params.get("user_id").cloned().unwrap_or(json!(0)),
        "message_id": u64::try_from(message_id).unwrap_or(0), "signed_message_id": message_id,
        "message": message.as_str().map(str::to_owned).unwrap_or_else(|| message.to_string()),
        "message_format": format, "segments": segments,
        "time": chrono::Utc::now().timestamp().max(0) as u64,
    }});
    if let Err(error) = bus::Bus::topic(bus::TOPIC_SENT).publish(&payload.to_string()) {
        error!(?error, "发布发送回执失败");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_errors_and_signed_message_ids_are_preserved() {
        let response = query_response(
            "request",
            "get_image",
            Err(LNErr::Api {
                retcode: 1404,
                message: "not found".into(),
            }),
        );
        assert!(!response.ok);
        assert_eq!(response.retcode, Some(1404));
        assert_eq!(
            signed_message_id(&json!({"data":{"message_id":"-42"}})),
            Some(-42)
        );
        let response = query_response("request", "get_status", Err(LNErr::Closed));
        assert!(!response.ok);
        assert_eq!(response.retcode, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sdk_queries_round_trip_through_bus_bridge_and_websocket() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::{accept_async, tungstenite::Message};
        bus::Bus::init().unwrap();
        let subscriber = bus::Bus::topic(bus::TOPIC_SEND)
            .subscribe_independent()
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let mut requests = Vec::new();
            for _ in 0..12 {
                let Message::Text(text) = ws.next().await.unwrap().unwrap() else {
                    panic!()
                };
                requests.push(serde_json::from_str::<Value>(&text).unwrap());
            }
            for request in requests.into_iter().rev() {
                let id = request["params"]["message_id"].as_u64().unwrap();
                let response = if id == 3 {
                    json!({"status":"failed", "retcode":1404, "wording":"找不到消息", "echo":request["echo"]})
                } else {
                    json!({"status":"ok", "retcode":0, "data":{"message_id":id}, "echo":request["echo"]})
                };
                ws.send(Message::Text(response.to_string().into()))
                    .await
                    .unwrap();
            }
            ws.close(None).await.unwrap();
        });
        init_sender(Sender::connect("127.0.0.1", port, 5, "").await.unwrap()).await;
        let bridge = tokio::spawn(async move {
            let mut calls = Vec::new();
            for _ in 0..12 {
                let raw = tokio::task::spawn_blocking(move || {
                    bus::Bus::topic(bus::TOPIC_SEND).wait_pop(subscriber)
                })
                .await
                .unwrap()
                .unwrap();
                calls.push(tokio::spawn(handle_request(
                    serde_json::from_str(&raw).unwrap(),
                )));
            }
            for call in calls {
                call.await.unwrap();
            }
            bus::Bus::topic(bus::TOPIC_SEND)
                .unsubscribe(subscriber)
                .unwrap();
        });
        let clients: Vec<_> = (0..12)
            .map(|id| {
                std::thread::spawn(move || {
                    luo9_sdk::napcat::ApiClient::new(std::time::Duration::from_secs(5)).get_msg(id)
                })
            })
            .collect();
        let results = tokio::task::spawn_blocking(move || {
            clients
                .into_iter()
                .map(|client| client.join().unwrap())
                .collect::<Vec<_>>()
        })
        .await
        .unwrap();
        for (id, result) in results.into_iter().enumerate() {
            if id == 3 {
                assert!(matches!(
                    result,
                    Err(luo9_sdk::napcat::ApiError::Remote {
                        retcode: Some(1404),
                        ..
                    })
                ));
            } else {
                assert_eq!(result.unwrap()["message_id"], id);
            }
        }
        bridge.await.unwrap();
        server.await.unwrap();
        clear_sender().await;
    }
}
