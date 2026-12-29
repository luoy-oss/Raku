//! WebUI HTTP 请求、下载竞争与注册表解析测试。

use super::beta::*;
use super::download::*;
use super::mirrors::*;
use super::registry::*;
use super::semver::*;
use super::*;

// ── 并发来源选择测试 ──────────────────────────────────────────

async fn spawn_http_server(
    body: &'static str,
    delay_ms: u64,
) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request).await;
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
    });
    (format!("http://{addr}"), handle)
}

async fn spawn_http_error_server() -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request).await;
        let _ = socket
            .write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        let _ = socket.shutdown().await;
    });
    (format!("http://{addr}"), handle)
}

/// 分块慢速响应：每个块之间 sleep，总耗时远大于单次读取超时，但持续有数据。
async fn spawn_trickle_http_server(
    chunks: usize,
    delay_ms: u64,
) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {chunks}\r\nConnection: close\r\n\r\n"
        );
        let _ = socket.write_all(head.as_bytes()).await;
        for _ in 0..chunks {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            if socket.write_all(b"x").await.is_err() {
                return;
            }
            let _ = socket.flush().await;
        }
        let _ = socket.shutdown().await;
    });
    (format!("http://{addr}"), handle)
}

/// 连续有数据的大文件不能被总超时掐断；旧的整个请求 timeout 会在这里超时。
#[tokio::test]
async fn download_client_keeps_reading_slow_stream_past_connect_timeout() {
    let (base, handle) = spawn_trickle_http_server(8, 60).await;
    let client = build_download_client(
        std::time::Duration::from_millis(200),
        std::time::Duration::from_millis(200),
    )
    .unwrap();
    let body = client
        .get(format!("{base}/slow.bin"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(body.len(), 8);
    handle.await.unwrap();
}

#[tokio::test]
async fn fetch_validated_with_fallback_returns_fastest_source() {
    let (slow, slow_handle) = spawn_http_server("slow", 500).await;
    let (fast, fast_handle) = spawn_http_server("fast", 0).await;
    let urls = [slow, fast];
    let result = fetch_validated_with_fallback(&urls, "测试", |body| Ok(body.to_string()))
        .await
        .unwrap();
    assert_eq!(result, "fast");
    slow_handle.abort();
    fast_handle.await.unwrap();
}

#[test]
fn download_ranking_prefers_measured_fast_sources_and_deprioritizes_failed() {
    let mut ranking = DownloadRanking::default();
    ranking.record_success(
        "https://slow.example/plugin.dll",
        100,
        std::time::Duration::from_secs(10),
    );
    ranking.record_success(
        "https://fast.example/plugin.dll",
        100,
        std::time::Duration::from_secs(1),
    );
    ranking.record_failure("https://broken.example/plugin.dll");

    let urls = vec![
        "https://broken.example/plugin.dll".to_string(),
        "https://unknown.example/plugin.dll".to_string(),
        "https://slow.example/plugin.dll".to_string(),
        "https://fast.example/plugin.dll".to_string(),
    ];
    assert_eq!(
        ranking.order(&urls),
        vec![
            "https://fast.example/plugin.dll",
            "https://slow.example/plugin.dll",
            "https://unknown.example/plugin.dll",
            "https://broken.example/plugin.dll",
        ]
    );
}

/// 失败来源必须立刻由下一快来源补位，不能等这一批慢来源全部结束。
#[tokio::test]
async fn download_starts_next_fastest_source_immediately_when_one_fails() {
    let (failing, failing_handle) = spawn_http_error_server().await;
    let (slow_a, slow_a_handle) = spawn_http_server("slow-a", 800).await;
    let (slow_b, slow_b_handle) = spawn_http_server("slow-b", 800).await;
    let (slow_c, slow_c_handle) = spawn_http_server("slow-c", 800).await;
    let (fast, fast_handle) = spawn_http_server("fast", 0).await;
    let urls = vec![failing, slow_a, slow_b, slow_c, fast.clone()];
    let (tx, _rx) = broadcast::channel(64);

    let started = std::time::Instant::now();
    let (bytes, used) = download_with_fallback(&urls, &tx, "test").await.unwrap();
    assert_eq!(bytes, b"fast");
    assert_eq!(used, fast);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "失败来源没有立即补位，耗时 {:?}",
        started.elapsed()
    );

    slow_a_handle.abort();
    slow_b_handle.abort();
    slow_c_handle.abort();
    failing_handle.abort();
    fast_handle.await.unwrap();
}

#[tokio::test]
async fn download_with_fallback_races_sources_and_uses_fastest() {
    let (slow, slow_handle) = spawn_http_server("slow", 500).await;
    let (fast, fast_handle) = spawn_http_server("fast", 0).await;
    let (tx, _rx) = broadcast::channel(32);
    let (bytes, used) = download_with_fallback(&[slow, fast.clone()], &tx, "test")
        .await
        .unwrap();
    assert_eq!(bytes, b"fast");
    assert_eq!(used, fast);
    slow_handle.abort();
    fast_handle.await.unwrap();
}

#[tokio::test]
async fn download_with_fallback_reports_progress_for_each_source() {
    let (slow, slow_handle) = spawn_http_server("slow", 300).await;
    let (fast, fast_handle) = spawn_http_server("fast", 0).await;
    let (tx, mut rx) = broadcast::channel(64);
    let (bytes, used) = download_with_fallback(&[slow.clone(), fast.clone()], &tx, "test")
        .await
        .unwrap();
    assert_eq!(bytes, b"fast");
    assert_eq!(used, fast);

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert!(
        events
            .iter()
            .any(|event| event.source.as_deref() == Some(slow.as_str())),
        "慢来源也必须上报独立进度"
    );
    assert!(events.iter().any(|event| {
        event.source.as_deref() == Some(fast.as_str()) && event.status == ProgressStatus::Success
    }));
    assert!(events.iter().any(|event| {
        event.source.is_none()
            && event.status == ProgressStatus::Downloading
            && event.message.contains("下载完成")
    }));

    slow_handle.abort();
    fast_handle.await.unwrap();
}

#[test]
fn download_progress_serializes_typed_status_and_source() {
    let event = DownloadProgress::source(
        "demo",
        "https://mirror.example/",
        ProgressStatus::Downloading,
        "已下载 1.0 / 2.0 KB",
        Some(0.5),
    );
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["status"], "downloading");
    assert_eq!(value["source"], "https://mirror.example/");
    assert_eq!(value["plugin_name"], "demo");
}

#[tokio::test]
async fn fetch_beta_releases_uses_mirrored_api_and_caches() {
    let body = r#"[{"tag_name":"v1.2.3-beta.1","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]}]"#;
    let (base, handle) = spawn_http_server(body, 0).await;
    let cache = Arc::new(RwLock::new(HashMap::new()));
    let mirror_plan = MirrorPlan::Auto(vec![format!("{base}/")]);
    let releases = fetch_beta_releases(&cache, &mirror_plan, "luo9-bot/demo")
        .await
        .unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].tag_name, "v1.2.3-beta.1");

    // 第二次命中缓存，不再向任何来源发请求
    let cached = fetch_beta_releases(&cache, &mirror_plan, "luo9-bot/demo")
        .await
        .unwrap();
    assert_eq!(cached.len(), 1);
    handle.await.unwrap();
}

#[test]
fn version_cmp_orders_semver_and_numeric_prerelease_parts() {
    let mut versions = vec![
        "5.3.0-beta.9",
        "5.3.0-beta.8",
        "5.3.0-beta.11",
        "5.3.0-beta.10",
        "5.3.0-beta.2",
        "5.2.3-beta.24",
        "5.3.0",
        "5.2.3",
    ];
    versions.sort_by(|left, right| version_cmp(right, left));
    assert_eq!(
        versions,
        vec![
            "5.3.0",
            "5.3.0-beta.11",
            "5.3.0-beta.10",
            "5.3.0-beta.9",
            "5.3.0-beta.8",
            "5.3.0-beta.2",
            "5.2.3",
            "5.2.3-beta.24",
        ]
    );
    assert_eq!(
        version_cmp("v5.3.0-beta.11", "5.3.0-beta.9"),
        std::cmp::Ordering::Greater
    );
}

#[tokio::test]
async fn fetch_beta_releases_sorts_newest_version_first() {
    let body = r#"[{"tag_name":"v5.3.0-beta.9","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]},{"tag_name":"v5.3.0-beta.8","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]},{"tag_name":"v5.3.0-beta.7","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]},{"tag_name":"v5.3.0-beta.11","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]},{"tag_name":"v5.3.0-beta.10","name":"beta","prerelease":true,"draft":false,"published_at":"2026-01-01T00:00:00Z","assets":[{"name":"demo.dll","browser_download_url":"https://example.invalid/demo.dll","size":1}]}]"#;
    let (base, handle) = spawn_http_server(body, 0).await;
    let cache = Arc::new(RwLock::new(HashMap::new()));
    let mirror_plan = MirrorPlan::Auto(vec![format!("{base}/")]);
    let releases = fetch_beta_releases(&cache, &mirror_plan, "luo9-bot/demo-sorted")
        .await
        .unwrap();
    let tags: Vec<&str> = releases.iter().map(|r| r.tag_name.as_str()).collect();
    assert_eq!(
        tags,
        vec![
            "v5.3.0-beta.11",
            "v5.3.0-beta.10",
            "v5.3.0-beta.9",
            "v5.3.0-beta.8",
            "v5.3.0-beta.7",
        ]
    );
    handle.await.unwrap();
}

// ── 来源正文校验与来源竞争测试 ───────────────────────────────

#[tokio::test]
async fn fetch_validated_with_fallback_skips_invalid_body() {
    // 坏正文来源立刻返回，合法来源稍慢；必须跳过坏正文，等合法来源胜出
    let (bad, bad_handle) = spawn_http_server("<html>错误页</html>", 0).await;
    let (good, good_handle) = spawn_http_server(r#"{"plugins":{}}"#, 150).await;
    let urls = [bad, good];
    let registry = fetch_validated_with_fallback(&urls, "注册表", parse_registry)
        .await
        .unwrap();
    assert!(registry.plugins.is_empty());
    bad_handle.abort();
    good_handle.await.unwrap();
}

#[tokio::test]
async fn fetch_validated_with_fallback_rejects_all_invalid_bodies() {
    let (empty, empty_handle) = spawn_http_server("", 0).await;
    let (html, html_handle) = spawn_http_server("<html>429 Too Many Requests</html>", 0).await;
    let urls = [empty, html];
    let result = fetch_validated_with_fallback(&urls, "注册表", parse_registry).await;
    assert!(result.is_err(), "所有来源正文都无效时应返回错误");
    empty_handle.await.unwrap();
    html_handle.await.unwrap();
}

#[tokio::test]
async fn fetch_validated_with_fallback_all_fail() {
    let urls = vec![
        "http://127.0.0.1:1/fail".to_string(),
        "http://127.0.0.1:2/fail".to_string(),
    ];
    let result = fetch_validated_with_fallback(&urls, "测试", |body| Ok(body.to_string())).await;
    assert!(result.is_err(), "所有 URL 都失败时应返回错误");
}

#[tokio::test]
async fn fetch_validated_with_fallback_empty_urls() {
    let urls: Vec<String> = vec![];
    let result =
        fetch_validated_with_fallback::<String, _>(&urls, "测试", |body| Ok(body.to_string()))
            .await;
    assert!(result.is_err(), "空 URL 列表应返回错误");
}

#[test]
fn parse_registry_rejects_empty_html_and_unrelated_json() {
    assert!(parse_registry(r#"{"plugins":{}}"#).is_ok());
    assert!(parse_registry("").is_err());
    assert!(parse_registry("<html>429</html>").is_err());
    assert!(
        parse_registry("{}").is_err(),
        "缺少 plugins 字段的 JSON 不是注册表"
    );
}

#[test]
fn mirror_probe_validates_response_body() {
    assert!(mirror_serves_registry(br#"{"plugins":{}}"#));
    assert!(!mirror_serves_registry(b""));
    assert!(!mirror_serves_registry(b"<html>429</html>"));
    assert!(!mirror_serves_registry(b"\xff\xfe"));
    assert!(mirror_serves_archive(b"PK\x03\x04"));
    assert!(!mirror_serves_archive(b"<html>error</html>"));
}

#[tokio::test]
async fn download_with_fallback_rejects_truncated_stream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 1024];
        let _ = socket.read(&mut request).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc")
            .await
            .unwrap();
        let _ = socket.shutdown().await;
    });
    let (tx, _rx) = broadcast::channel(16);
    let result = download_with_fallback(&[format!("http://{addr}/plugin.dll")], &tx, "test").await;
    server.await.unwrap();
    assert!(result.is_err(), "截断的下载不能被当成成功文件");
}

#[tokio::test]
async fn fetch_beta_releases_classifies_rate_limit_and_server_errors() {
    let (base, handle) = spawn_http_error_server().await;
    let cache = Arc::new(RwLock::new(HashMap::new()));
    let mirror_plan = MirrorPlan::Manual(format!("{base}/"));
    let error = fetch_beta_releases(&cache, &mirror_plan, "luo9-bot/demo-server-error")
        .await
        .unwrap_err();
    assert!(!error.is_rate_limited());
    assert!(error.to_string().contains("GitHub API 请求失败"));
    handle.await.unwrap();

    let (base, handle) = spawn_http_server("<html>not json</html>", 0).await;
    let error = fetch_beta_releases(
        &cache,
        &MirrorPlan::Manual(format!("{base}/")),
        "luo9-bot/demo-invalid-body",
    )
    .await
    .unwrap_err();
    assert!(!error.is_rate_limited());
    assert!(error.to_string().contains("解析 GitHub API 响应失败"));
    handle.await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 1024];
        let _ = socket.read(&mut request).await;
        let _ = socket
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        let _ = socket.shutdown().await;
    });
    let error = fetch_beta_releases(
        &cache,
        &MirrorPlan::Manual(format!("http://{addr}/")),
        "luo9-bot/demo-rate-limit",
    )
    .await
    .unwrap_err();
    assert!(error.is_rate_limited());
    assert!(error.to_string().contains("429") || error.to_string().contains("访问受限"));
    handle.await.unwrap();
}
