//! WebUI 单元测试。

use super::config_api::*;
use super::mirrors::*;
use super::plugins::*;
use super::registry::*;
use super::update::*;
use super::*;
use std::collections::HashSet;

// ── MirrorPlan ──────────────────────────────────────────────

fn auto_plan(mirrors: &[&str]) -> MirrorPlan {
    MirrorPlan::Auto(mirrors.iter().map(|mirror| (*mirror).to_string()).collect())
}

#[test]
fn test_auto_mirror_plan_registry() {
    let urls = auto_plan(GITHUB_RAW_MIRRORS).request_urls(REGISTRY_URL);
    // 镜像优先（每个镜像 = 前缀 + 完整原始地址），原始直连在最后兜底
    assert_eq!(urls.len(), 1 + GITHUB_RAW_MIRRORS.len());
    for (mirror, url) in GITHUB_RAW_MIRRORS
        .iter()
        .zip(&urls[..GITHUB_RAW_MIRRORS.len()])
    {
        assert!(url.starts_with(mirror), "镜像前缀不符: {url}");
        assert!(
            url.ends_with(REGISTRY_URL),
            "镜像 URL 应以原始地址结尾: {url}"
        );
    }
    assert_eq!(urls[GITHUB_RAW_MIRRORS.len()], REGISTRY_URL);
}

#[test]
fn test_auto_mirror_plan_release() {
    let primary = "https://github.com/luo9-bot/plugin/releases/download/v1.0/plugin.dll";
    let urls = auto_plan(GITHUB_RELEASE_MIRRORS).request_urls(primary);
    assert_eq!(urls.len(), 1 + GITHUB_RELEASE_MIRRORS.len());
    for (mirror, url) in GITHUB_RELEASE_MIRRORS
        .iter()
        .zip(&urls[..GITHUB_RELEASE_MIRRORS.len()])
    {
        assert!(url.starts_with(mirror), "镜像前缀不符: {url}");
        assert!(url.ends_with(primary), "镜像 URL 应以原始地址结尾: {url}");
    }
    assert_eq!(urls[GITHUB_RELEASE_MIRRORS.len()], primary);
}

#[test]
fn test_auto_mirror_plan_without_mirrors_uses_direct() {
    let urls = MirrorPlan::Auto(Vec::new()).request_urls("https://example.com/file.json");
    assert_eq!(urls, vec!["https://example.com/file.json"]);
}

#[test]
fn test_manual_mirror_plan_never_falls_back_to_direct() {
    let primary = "https://github.com/luo9-bot/plugin/releases/download/v1.0/plugin.dll";
    let urls = MirrorPlan::Manual("https://ghproxy.example/".to_string()).request_urls(primary);
    assert_eq!(urls, vec![format!("https://ghproxy.example/{primary}")]);
    assert!(!urls.iter().any(|url| url == primary));
}

// ── detect_platform ──────────────────────────────────────────

#[test]
fn test_detect_platform_format() {
    let platform = detect_platform();
    let parts: Vec<&str> = platform.split('-').collect();
    assert_eq!(parts.len(), 2, "平台格式应为 os-arch");
    assert!(
        ["windows", "linux", "macos"].contains(&parts[0]),
        "未知操作系统: {}",
        parts[0]
    );
    assert!(
        ["x86_64", "aarch64", "unknown"].contains(&parts[1]),
        "未知架构: {}",
        parts[1]
    );
}

#[test]
fn test_detect_platform_current() {
    let platform = detect_platform();
    if cfg!(target_os = "windows") {
        assert!(platform.starts_with("windows"));
    } else if cfg!(target_os = "linux") {
        assert!(platform.starts_with("linux"));
    } else {
        assert!(platform.starts_with("macos"));
    }
}

// ── extract_plugin_name ──────────────────────────────────────

#[test]
fn test_extract_plugin_name_native() {
    assert_eq!(
        extract_plugin_name("plugin_doro.dll").as_deref(),
        Some("plugin_doro")
    );
    assert_eq!(
        extract_plugin_name("plugin_doro.so").as_deref(),
        Some("plugin_doro")
    );
    // lib 前缀按文档约定去掉，启用态与禁用态同名
    assert_eq!(
        extract_plugin_name("libplugin_doro.so").as_deref(),
        Some("plugin_doro")
    );
}

#[test]
fn test_extract_plugin_name_disabled_variant() {
    assert_eq!(
        extract_plugin_name("plugin_doro.dll.disabled").as_deref(),
        Some("plugin_doro")
    );
    assert_eq!(
        extract_plugin_name("libplugin_doro.so.disabled").as_deref(),
        Some("plugin_doro")
    );
}

/// 嵌入式插件以前被这个函数判成「不是插件」，于是 WebUI 里永远看不到它们
#[test]
fn test_extract_plugin_name_embedded() {
    assert_eq!(
        extract_plugin_name("echo_plugin.py").as_deref(),
        Some("echo_plugin")
    );
    assert_eq!(
        extract_plugin_name("echo_plugin.jar").as_deref(),
        Some("echo_plugin")
    );
    assert_eq!(
        extract_plugin_name("echo_plugin.js").as_deref(),
        Some("echo_plugin")
    );
    assert_eq!(
        extract_plugin_name("echo_plugin.py.disabled").as_deref(),
        Some("echo_plugin")
    );
}

#[test]
fn test_extract_plugin_name_unknown() {
    assert_eq!(extract_plugin_name("readme.txt"), None);
    assert_eq!(extract_plugin_name("config.toml"), None);
    assert_eq!(extract_plugin_name(".versions.json"), None);
}

// ── Registry JSON 解析 ───────────────────────────────────────

#[test]
fn test_registry_parse_empty() {
    let json = r#"{"plugins": {}}"#;
    let registry: Registry = serde_json::from_str(json).unwrap();
    assert!(registry.plugins.is_empty());
}

#[test]
fn test_registry_parse_single_plugin() {
    let json = r#"{
        "plugins": {
            "test_plugin": {
                "description": "测试插件",
                "repo": "luo9-bot/test-plugin",
                "tags": ["工具"],
                "versions": [
                    {
                        "version": "1.0.0",
                        "tag": "v1.0.0",
                        "sdk_version": "0.6.0",
                        "assets": {
                            "windows-x86_64": "test_plugin.dll",
                            "linux-x86_64": "libtest_plugin.so"
                        }
                    }
                ]
            }
        }
    }"#;
    let registry: Registry = serde_json::from_str(json).unwrap();
    let plugin = registry.plugins.get("test_plugin").unwrap();
    assert_eq!(plugin.description, "测试插件");
    assert_eq!(plugin.repo, "luo9-bot/test-plugin");
    assert_eq!(plugin.tags, vec!["工具"]);
    assert_eq!(plugin.versions.len(), 1);
    assert_eq!(plugin.versions[0].version, "1.0.0");
    assert_eq!(plugin.versions[0].assets.len(), 2);
}

#[test]
fn test_registry_parse_no_tags_no_versions() {
    let json = r#"{
        "plugins": {
            "bare_plugin": {
                "description": "裸插件",
                "repo": "luo9-bot/bare-plugin"
            }
        }
    }"#;
    let registry: Registry = serde_json::from_str(json).unwrap();
    let plugin = registry.plugins.get("bare_plugin").unwrap();
    assert!(plugin.tags.is_empty());
    assert!(plugin.versions.is_empty());
}

// ── URL 构建验证 ─────────────────────────────────────────────

#[test]
fn test_registry_url_is_valid() {
    assert!(REGISTRY_URL.starts_with("https://"));
    assert!(REGISTRY_URL.contains("raw.githubusercontent.com"));
    assert!(REGISTRY_URL.ends_with(".json"));
}

#[test]
fn mirror_health_filters_and_sorts_available() {
    let mirrors = sort_available_mirrors(vec![
        MirrorStatus {
            url: "slow".to_string(),
            latency_ms: 300,
            available: true,
        },
        MirrorStatus {
            url: "dead".to_string(),
            latency_ms: 1,
            available: false,
        },
        MirrorStatus {
            url: "fast".to_string(),
            latency_ms: 50,
            available: true,
        },
    ]);
    let urls: Vec<&str> = mirrors.iter().map(|mirror| mirror.url.as_str()).collect();
    assert_eq!(urls, vec!["fast", "slow"]);
}

#[test]
fn mirror_probe_keeps_last_good_list_when_fresh_result_is_empty() {
    let previous = vec![MirrorStatus {
        url: "https://last-good/".to_string(),
        latency_ms: 20,
        available: true,
    }];
    let kept = merge_probe_results(Some(&previous), Vec::new());
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].url, "https://last-good/");

    let fresh = vec![MirrorStatus {
        url: "https://fresh/".to_string(),
        latency_ms: 5,
        available: true,
    }];
    let replaced = merge_probe_results(Some(&previous), fresh);
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].url, "https://fresh/");
}

#[tokio::test]
async fn available_mirrors_fall_back_when_cache_is_empty() {
    let cache = Arc::new(RwLock::new(Some(MirrorCache {
        raw_mirrors: Vec::new(),
        release_mirrors: Vec::new(),
        last_check: std::time::Instant::now(),
    })));
    let selected = Arc::new(RwLock::new(None));

    let raw = resolve_mirror_plan(&cache, &selected, MirrorKind::Raw).await;
    let release = resolve_mirror_plan(&cache, &selected, MirrorKind::Release).await;
    assert_eq!(raw, auto_plan(GITHUB_RAW_MIRRORS));
    assert_eq!(release, auto_plan(GITHUB_RELEASE_MIRRORS));
}

#[tokio::test]
async fn available_mirrors_prefers_cached_latency_order() {
    let cache = Arc::new(RwLock::new(Some(MirrorCache {
        raw_mirrors: vec![
            MirrorStatus {
                url: "https://fast/".to_string(),
                latency_ms: 10,
                available: true,
            },
            MirrorStatus {
                url: "https://slow/".to_string(),
                latency_ms: 200,
                available: true,
            },
        ],
        release_mirrors: Vec::new(),
        last_check: std::time::Instant::now(),
    })));
    let selected = Arc::new(RwLock::new(None));

    let raw = resolve_mirror_plan(&cache, &selected, MirrorKind::Raw).await;
    assert_eq!(
        raw,
        MirrorPlan::Auto(vec![
            "https://fast/".to_string(),
            "https://slow/".to_string()
        ])
    );
}

#[tokio::test]
async fn manual_mirror_plan_overrides_cache_and_only_uses_selected_mirror() {
    let cache = Arc::new(RwLock::new(Some(MirrorCache {
        raw_mirrors: vec![MirrorStatus {
            url: "https://fast/".to_string(),
            latency_ms: 10,
            available: true,
        }],
        release_mirrors: Vec::new(),
        last_check: std::time::Instant::now(),
    })));
    let selected = Arc::new(RwLock::new(Some("https://manual/".to_string())));

    let plan = resolve_mirror_plan(&cache, &selected, MirrorKind::Raw).await;
    assert_eq!(plan, MirrorPlan::Manual("https://manual/".to_string()));
    assert_eq!(
        plan.request_urls(REGISTRY_URL),
        vec![format!("https://manual/{REGISTRY_URL}")]
    );
}

#[test]
fn test_mirror_urls_all_https() {
    for mirror in GITHUB_RAW_MIRRORS {
        assert!(
            mirror.starts_with("https://"),
            "镜像必须使用 HTTPS: {mirror}"
        );
        assert!(mirror.ends_with('/'), "镜像前缀必须以 / 结尾: {mirror}");
    }
    for mirror in GITHUB_RELEASE_MIRRORS {
        assert!(
            mirror.starts_with("https://"),
            "镜像必须使用 HTTPS: {mirror}"
        );
        assert!(mirror.ends_with('/'), "镜像前缀必须以 / 结尾: {mirror}");
    }
}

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

// ── 配置补丁合并 ──────────────────────────────────────────────

fn example_config() -> crate::config::LNConfig {
    toml::from_str(include_str!("../../config/example.toml")).unwrap()
}

/// 补丁只改提到的字段，其余字段（含 event_source 之外的新字段）原样保留
#[test]
fn config_patch_keeps_unmentioned_fields_and_updates_event_source() {
    let mut config = example_config();
    let patch: toml::Value =
        toml::from_str("[napcat]\nevent_source = \"forward\"\nws_server_port = 3100\n").unwrap();

    apply_config_patch(&mut config, patch).unwrap();

    assert_eq!(
        config.napcat.event_source,
        crate::config::EventSource::Forward
    );
    assert_eq!(config.napcat.ws_server_port, 3100);
    assert_eq!(
        config.napcat.ws_client_port, 7000,
        "未提及的字段必须保持原值"
    );
    assert_eq!(config.logging.level, "info");
}

/// 类型不符要报错，未知字段在反序列化时丢弃，不落进配置
#[test]
fn config_patch_rejects_wrong_types_and_drops_unknown_fields() {
    let mut config = example_config();
    let wrong_type: toml::Value = toml::from_str("[napcat]\nws_server_port = \"三千\"\n").unwrap();
    assert!(apply_config_patch(&mut config, wrong_type).is_err());

    let unknown: toml::Value =
        toml::from_str("[napcat]\nnot_a_field = 1\nevent_source = \"reverse\"\n").unwrap();
    apply_config_patch(&mut config, unknown).unwrap();
    assert_eq!(
        config.napcat.event_source,
        crate::config::EventSource::Reverse
    );
}
// ── update：一键更新的待更新筛选 ─────────────────────────────

fn registry_plugin(versions: &[&str]) -> RegistryPlugin {
    RegistryPlugin {
        description: String::new(),
        repo: "luo9-bot/example".to_string(),
        tags: Vec::new(),
        versions: versions
            .iter()
            .map(|version| RegistryVersion {
                version: version.to_string(),
                tag: format!("v{version}"),
                sdk_version: String::new(),
                assets: HashMap::new(),
            })
            .collect(),
    }
}

#[test]
fn test_needs_update_版本记录缺失视为可更新() {
    assert!(needs_update(None, "1.0.0"));
    assert!(!needs_update(Some("1.0.0"), "1.0.0"));
    assert!(needs_update(Some("0.9.0"), "1.0.0"));
    // 注册表没有版本号时不产生候选
    assert!(!needs_update(Some("1.0.0"), ""));
}

#[test]
fn test_select_update_candidates_只收已安装且落后的插件() {
    let mut plugins = HashMap::new();
    plugins.insert("alpha".to_string(), registry_plugin(&["1.1.0"]));
    plugins.insert("beta".to_string(), registry_plugin(&["0.3.0-beta.1"]));
    plugins.insert("gamma".to_string(), registry_plugin(&["2.0.0", "1.9.0"]));
    plugins.insert("no_version".to_string(), registry_plugin(&[]));
    let registry = Registry { plugins };

    let mut installed_versions = HashMap::new();
    installed_versions.insert("alpha".to_string(), "1.0.0".to_string());
    installed_versions.insert("beta".to_string(), "0.3.0-beta.1".to_string());
    installed_versions.insert("gamma".to_string(), "1.9.0".to_string());
    let installed_names: HashSet<String> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .map(|name| name.to_string())
        .collect();

    let candidates = select_update_candidates(&registry, &installed_versions, &installed_names);
    let names: Vec<&str> = candidates.iter().map(|(name, _)| name.as_str()).collect();
    // delta 不在注册表、beta 已是最新、no_version 没有版本号，都不进候选
    assert_eq!(names, vec!["alpha", "gamma"]);
    assert_eq!(candidates[0].1.version, "1.1.0");
    assert_eq!(candidates[1].1.version, "2.0.0");
}

// ── apply_config_patch ───────────────────────────────────────

/// 配置页只提交自己管的字段：补丁里没有 webui.enabled 时必须保留原值，
/// 勾掉复选框时才写回 false。
#[test]
fn config_patch_keeps_webui_enabled_unless_the_form_sends_it() {
    let mut config: crate::config::LNConfig =
        toml::from_str(include_str!("../../config/example.toml")).unwrap();
    config.webui.enabled = true;

    // 表单只改了宿主地址，没带 enabled → 原值保留
    let patch: toml::Value = toml::from_str("[webui]\nhost = \"127.0.0.1\"\n").unwrap();
    apply_config_patch(&mut config, patch).unwrap();
    assert!(config.webui.enabled);
    assert_eq!(config.webui.host, "127.0.0.1");

    // 取消勾选 → 明确写成 false
    let patch: toml::Value = toml::from_str("[webui]\nenabled = false\n").unwrap();
    apply_config_patch(&mut config, patch).unwrap();
    assert!(!config.webui.enabled);
}

// ── 下载完整性与插件文件原子替换 ─────────────────────────────

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "luo9_webui_{prefix}_{}_{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

#[test]
fn replace_plugin_file_keeps_old_file_on_directory_target() {
    let dir = unique_temp_dir("replace");
    let old = dir.join("plugin.dll");
    std::fs::write(&old, b"old-plugin").unwrap();
    let bad_target = dir.join("bad.dll");
    std::fs::create_dir_all(&bad_target).unwrap();

    let error =
        replace_plugin_file(&dir, "bad.dll", b"new", std::slice::from_ref(&old)).unwrap_err();
    assert!(error.contains("目录"), "{error}");
    assert_eq!(std::fs::read(&old).unwrap(), b"old-plugin");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replace_plugin_file_swaps_and_removes_backups() {
    let dir = unique_temp_dir("swap");
    let old = dir.join("plugin.dll");
    std::fs::write(&old, b"old").unwrap();
    let disabled = dir.join("old_plugin.dll.disabled");
    std::fs::write(&disabled, b"disabled-old").unwrap();

    let target =
        replace_plugin_file(&dir, "plugin.dll", b"new", &[old.clone(), disabled.clone()]).unwrap();
    assert_eq!(target, old);
    assert_eq!(std::fs::read(&old).unwrap(), b"new");
    assert!(!disabled.exists());
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp") || name.contains(".bak."))
        .collect();
    assert!(leftovers.is_empty(), "临时/备份文件未清理: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sanitize_upload_name_accepts_only_plain_plugin_names() {
    assert_eq!(
        sanitize_upload_name("plugin.dll").as_deref(),
        Some("plugin.dll")
    );
    assert_eq!(
        sanitize_upload_name("libplugin.so.disabled").as_deref(),
        Some("libplugin.so.disabled")
    );
    assert!(sanitize_upload_name("../evil.dll").is_none());
    assert!(sanitize_upload_name("dir/evil.dll").is_none());
    assert!(sanitize_upload_name("dir\\evil.dll").is_none());
    assert!(sanitize_upload_name("readme.txt").is_none());
    assert!(sanitize_upload_name("").is_none());
}

#[test]
fn scan_plugins_ignores_directories() {
    let dir = unique_temp_dir("scan");
    std::fs::write(dir.join("real.dll"), b"x").unwrap();
    std::fs::create_dir_all(dir.join("fake.dll")).unwrap();
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();

    let plugins = scan_plugins(&dir.to_string_lossy());
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].name, "real");
    let _ = std::fs::remove_dir_all(&dir);
}

// ── announce_progress / HTTP 客户端 ──────────────────────────

fn test_state(progress_tx: broadcast::Sender<DownloadProgress>) -> WebuiState {
    WebuiState {
        plugin_dir: String::new(),
        start_timestamp: 0,
        token: String::new(),
        progress_tx,
        mirror_cache: Arc::new(RwLock::new(None)),
        user_selected_mirror: Arc::new(RwLock::new(None)),
        beta_cache: Arc::new(RwLock::new(HashMap::new())),
        download_ranking: Arc::new(RwLock::new(DownloadRanking::default())),
    }
}

/// 统一进度入口必须保留调用方给的进度值，并且操作事件不带 source。
#[test]
fn announce_progress_emits_operation_event_with_requested_progress() {
    let (progress_tx, mut progress_rx) = broadcast::channel(8);
    let state = test_state(progress_tx);

    announce_progress(
        &state,
        "demo",
        ProgressStatus::Downloading,
        "正在下载 demo",
        Some(0.0),
    );

    let event = progress_rx.try_recv().expect("应收到进度事件");
    assert_eq!(event.plugin_name, "demo");
    assert_eq!(event.status, ProgressStatus::Downloading);
    assert_eq!(event.message, "正在下载 demo");
    assert_eq!(event.progress, Some(0.0));
    assert!(event.source.is_none(), "operation 事件不应带来源");
}

#[test]
fn http_client_uses_shared_user_agent() {
    assert_eq!(USER_AGENT, "luo9-bot");
    assert!(
        http_client(std::time::Duration::from_secs(1)).is_ok(),
        "共享 HTTP 客户端应可构造"
    );
}
