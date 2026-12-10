//! 镜像健康检查、镜像选择与镜像 URL 拼装。

use super::*;

/// GitHub Raw 镜像前缀列表（用于 raw.githubusercontent.com 访问）
/// 格式：代理服务器地址 + "/"，拼接时会自动组合完整 URL
pub(crate) const GITHUB_RAW_MIRRORS: &[&str] = &[
    "https://github.chenc.dev/",
    "https://ghproxy.cfd/",
    "https://ghproxy.cc/",
    "https://gh-proxy.net/",
];

/// GitHub release 下载镜像前缀列表（用于 release assets 下载）
pub(crate) const GITHUB_RELEASE_MIRRORS: &[&str] = &[
    "https://github.chenc.dev/",
    "https://ghproxy.cfd/",
    "https://github.tbedu.top/",
    "https://ghproxy.cc/",
    "https://gh.monlor.com/",
    "https://cdn.akaere.online/",
    "https://gh.idayer.com/",
    "https://gh.llkk.cc/",
    "https://ghpxy.hwinzniej.top/",
    "https://github-proxy.memory-echoes.cn/",
    "https://git.yylx.win/",
    "https://gitproxy.mrhjx.cn/",
    "https://gh.fhjhy.top/",
    "https://gp.zkitefly.eu.org/",
    "https://gh-proxy.com/",
    "https://ghfile.geekertao.top/",
    "https://j.1lin.dpdns.org/",
    "https://ghproxy.imciel.com/",
    "https://github-proxy.teach-english.tech/",
    "https://gh.927223.xyz/",
    "https://github.ednovas.xyz/",
    "https://ghf.xn--eqrr82bzpe.top/",
    "https://gh.dpik.top/",
    "https://gh.jasonzeng.dev/",
    "https://gh.xxooo.cf/",
    "https://gh.bugdey.us.kg/",
    "https://ghm.078465.xyz/",
    "https://j.1win.ggff.net/",
    "https://tvv.tw/",
    "https://gitproxy.127731.xyz/",
    "https://gh.inkchills.cn/",
    "https://ghproxy.cxkpro.top/",
    "https://gh.sixyin.com/",
    "https://github.geekery.cn/",
    "https://git.669966.xyz/",
    "https://gh.5050net.cn/",
    "https://gh.felicity.ac.cn/",
    "https://github.dpik.top/",
    "https://ghp.keleyaa.com/",
    "https://gh.wsmdn.dpdns.org/",
    "https://ghproxy.monkeyray.net/",
    "https://fastgit.cc/",
    "https://gh.catmak.name/",
    "https://gh.noki.icu/",
];

/// 镜像健康检查测试 URL（用于检测连通性）
pub(crate) const MIRROR_TEST_URL: &str =
    "https://raw.githubusercontent.com/luo9-bot/registry/main/registry.json";

/// 镜像健康检查间隔（秒）
pub(crate) const MIRROR_CHECK_INTERVAL_SECS: u64 = 300; // 5 分钟

/// 并行检查所有镜像的连通性，按延迟排序
pub(crate) async fn check_mirrors_health(cache: &Arc<RwLock<Option<MirrorCache>>>) {
    info!("开始镜像健康检查...");

    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            warn!("创建 HTTP 客户端失败: {e}");
            return;
        }
    };

    // 并行检查 raw 镜像
    let raw_futures: Vec<_> = GITHUB_RAW_MIRRORS
        .iter()
        .map(|mirror| {
            let url = format!("{}{}", mirror, MIRROR_TEST_URL);
            let client = client.clone();
            async move {
                let start = std::time::Instant::now();
                let result = client
                    .get(&url)
                    .header("User-Agent", "luo9-bot")
                    .send()
                    .await;
                let latency = start.elapsed().as_millis() as u64;

                MirrorStatus {
                    url: mirror.to_string(),
                    latency_ms: latency,
                    available: result.map(|r| r.status().is_success()).unwrap_or(false),
                    download_speed: None,
                }
            }
        })
        .collect();

    // 并行检查 release 镜像（使用相同测试 URL）
    let release_futures: Vec<_> = GITHUB_RELEASE_MIRRORS
        .iter()
        .map(|mirror| {
            let url = format!("{}{}", mirror, MIRROR_TEST_URL);
            let client = client.clone();
            async move {
                let start = std::time::Instant::now();
                let result = client
                    .get(&url)
                    .header("User-Agent", "luo9-bot")
                    .send()
                    .await;
                let latency = start.elapsed().as_millis() as u64;

                MirrorStatus {
                    url: mirror.to_string(),
                    latency_ms: latency,
                    available: result.map(|r| r.status().is_success()).unwrap_or(false),
                    download_speed: None,
                }
            }
        })
        .collect();

    // 等待所有检查完成
    let (raw_results, release_results) = tokio::join!(
        futures_util::future::join_all(raw_futures),
        futures_util::future::join_all(release_futures),
    );

    // 过滤可用镜像并按延迟排序
    let mut raw_mirrors: Vec<_> = raw_results.into_iter().filter(|m| m.available).collect();
    raw_mirrors.sort_by_key(|m| m.latency_ms);

    let mut release_mirrors: Vec<_> = release_results
        .into_iter()
        .filter(|m| m.available)
        .collect();
    release_mirrors.sort_by_key(|m| m.latency_ms);

    let raw_count = raw_mirrors.len();
    let release_count = release_mirrors.len();

    // 更新缓存
    let mut cache_write = cache.write().await;
    *cache_write = Some(MirrorCache {
        raw_mirrors,
        release_mirrors,
        last_check: std::time::Instant::now(),
    });

    info!(
        "镜像健康检查完成: raw {}/{} 可用, release {}/{} 可用",
        raw_count,
        GITHUB_RAW_MIRRORS.len(),
        release_count,
        GITHUB_RELEASE_MIRRORS.len()
    );
}

/// 获取可用镜像列表（优先使用用户选择，否则按延迟排序）
pub(crate) async fn get_available_mirrors(
    cache: &Arc<RwLock<Option<MirrorCache>>>,
    user_selected: &Arc<RwLock<Option<String>>>,
    mirror_type: &str, // "raw" 或 "release"
) -> Vec<String> {
    // 优先使用用户手动选择的镜像
    let selected_read = user_selected.read().await;
    if let Some(ref mirror) = *selected_read {
        return vec![mirror.clone()];
    }
    drop(selected_read);

    // 否则使用缓存中延迟最低的镜像
    let cache_read = cache.read().await;

    if let Some(ref cache_data) = *cache_read {
        // 检查缓存是否过期（5 分钟）
        if cache_data.last_check.elapsed().as_secs() < MIRROR_CHECK_INTERVAL_SECS {
            let mirrors = match mirror_type {
                "raw" => &cache_data.raw_mirrors,
                "release" => &cache_data.release_mirrors,
                _ => return Vec::new(),
            };

            // 返回可用镜像 URL（已按延迟排序）
            return mirrors.iter().map(|m| m.url.clone()).collect();
        }
    }

    // 缓存未命中或已过期，返回默认镜像列表
    match mirror_type {
        "raw" => GITHUB_RAW_MIRRORS.iter().map(|s| s.to_string()).collect(),
        "release" => GITHUB_RELEASE_MIRRORS
            .iter()
            .map(|s| s.to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// 返回镜像健康状态
pub(crate) async fn api_mirrors(State(state): State<Arc<WebuiState>>) -> impl IntoResponse {
    let cache_read = state.mirror_cache.read().await;
    let user_selected = state.user_selected_mirror.read().await;

    if let Some(ref cache_data) = *cache_read {
        Json(serde_json::json!({
            "ok": true,
            "raw_mirrors": cache_data.raw_mirrors,
            "release_mirrors": cache_data.release_mirrors,
            "last_check": cache_data.last_check.elapsed().as_secs(),
            "user_selected_mirror": *user_selected,
        }))
    } else {
        Json(serde_json::json!({
            "ok": true,
            "raw_mirrors": [],
            "release_mirrors": [],
            "last_check": null,
            "user_selected_mirror": *user_selected,
            "message": "镜像健康检查尚未完成",
        }))
    }
}

/// 用户手动选择镜像
#[derive(Deserialize)]
pub(crate) struct MirrorSelectRequest {
    mirror: String,
    mirror_type: String, // "raw" 或 "release"
}

pub(crate) async fn api_mirror_select(
    State(state): State<Arc<WebuiState>>,
    Json(req): Json<MirrorSelectRequest>,
) -> impl IntoResponse {
    // 如果镜像为空，则清除用户选择，恢复自动选择
    if req.mirror.is_empty() {
        let mut selected = state.user_selected_mirror.write().await;
        *selected = None;
        info!("已清除用户镜像选择，恢复自动选择最优镜像");
        return json_ok("已恢复自动选择最优镜像");
    }

    // 验证镜像 URL 是否在允许列表中
    let valid_mirrors = match req.mirror_type.as_str() {
        "raw" => GITHUB_RAW_MIRRORS,
        "release" => GITHUB_RELEASE_MIRRORS,
        _ => return json_err(StatusCode::BAD_REQUEST, "无效的镜像类型"),
    };

    if !valid_mirrors.contains(&req.mirror.as_str()) {
        return json_err(StatusCode::BAD_REQUEST, "指定的镜像不在允许列表中");
    }

    let mut selected = state.user_selected_mirror.write().await;
    *selected = Some(req.mirror.clone());

    info!("用户已手动选择镜像: {}", req.mirror);
    json_ok(&format!("已选择镜像: {}", req.mirror))
}

/// 构建镜像 URL 列表：各镜像 URL + 原始 URL（镜像优先）
///
/// 对于 `https://github.com/...` 形式的 URL，
/// 镜像 URL 为 `https://ghfast.top/https://github.com/...`
pub(crate) fn build_mirrored_urls(original: &str, mirrors: &[&str]) -> Vec<String> {
    // 镜像优先，避免直连 GitHub 超时
    mirrors
        .iter()
        .map(|mirror| format!("{}{}", mirror, original))
        .chain(std::iter::once(original.to_string()))
        .collect()
}

