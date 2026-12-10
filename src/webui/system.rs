//! 下载进度 SSE 推送与进程重启接口。

use super::*;

/// 把进度广播通道包装成 SSE 流：下载进度与重启进度共用同一份实现
fn progress_stream(
    state: Arc<WebuiState>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let mut rx = state.progress_tx.subscribe();

    let stream = async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(progress) => {
                    let data = serde_json::to_string(&progress).unwrap_or_default();
                    yield Ok(Event::default().data(data));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };

    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("ping"),
    )
}

/// 下载进度 SSE 端点
pub(crate) async fn api_download_progress(
    State(state): State<Arc<WebuiState>>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    progress_stream(state)
}

/// 重启 API 端点
pub(crate) async fn api_restart(State(state): State<Arc<WebuiState>>) -> impl IntoResponse {
    info!("收到重启请求");

    // 发送重启进度
    let _ = state.progress_tx.send(DownloadProgress {
        plugin_name: "system".to_string(),
        status: "restarting".to_string(),
        message: "正在准备重启...".to_string(),
        progress: Some(0.0),
    });

    // 发送重启信号
    crate::RESTART_TX.send(true).ok();

    json_ok("重启指令已发送")
}

/// 重启进度 SSE 端点（复用下载进度通道）
pub(crate) async fn api_restart_progress(
    State(state): State<Arc<WebuiState>>,
) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    progress_stream(state)
}
