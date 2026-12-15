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

/// 注册表 / API 类 raw 镜像的健康检查测试 URL
pub(crate) const MIRROR_TEST_URL: &str =
    "https://raw.githubusercontent.com/luo9-bot/registry/main/registry.json";

/// 插件下载类 release 镜像的健康检查测试 URL
///
/// 使用 GitHub 公开仓库归档而不是 raw 内容，确保 release 代理前缀本身被真实测试到。
pub(crate) const MIRROR_RELEASE_TEST_URL: &str =
    "https://github.com/luo9-bot/registry/archive/refs/heads/main.zip";

/// 镜像健康检查间隔（秒）
pub(crate) const MIRROR_CHECK_INTERVAL_SECS: u64 = 300; // 5 分钟

/// 并行尝试下载来源的批次大小：同时向多个来源发起请求，最快完成的胜出
pub(crate) const MIRROR_RACE_BATCH_SIZE: usize = 4;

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

    // raw 与 release 并行探测，各自过滤可用镜像并按延迟排序
    let (raw_mirrors, release_mirrors) = tokio::join!(
        probe_mirrors(
            &client,
            GITHUB_RAW_MIRRORS,
            MIRROR_TEST_URL,
            mirror_serves_registry,
        ),
        probe_mirrors(
            &client,
            GITHUB_RELEASE_MIRRORS,
            MIRROR_RELEASE_TEST_URL,
            mirror_serves_archive,
        ),
    );

    // 更新缓存：某一类探测结果为空时保留上次可用列表，避免短暂抖动把镜像全清掉
    let mut cache_write = cache.write().await;
    let (raw_mirrors, release_mirrors) = {
        let previous = cache_write.as_ref();
        (
            merge_probe_results(
                previous.map(|data| data.raw_mirrors.as_slice()),
                raw_mirrors,
            ),
            merge_probe_results(
                previous.map(|data| data.release_mirrors.as_slice()),
                release_mirrors,
            ),
        )
    };
    let raw_count = raw_mirrors.len();
    let release_count = release_mirrors.len();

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

/// 并行探测一组镜像，读取正文并用 `validate` 校验内容，返回按延迟升序的可用镜像。
async fn probe_mirrors(
    client: &reqwest::Client,
    mirrors: &[&str],
    test_url: &str,
    validate: fn(&[u8]) -> bool,
) -> Vec<MirrorStatus> {
    let probes = mirrors.iter().map(|mirror| {
        let client = client.clone();
        let url = format!("{}{}", mirror, test_url);
        let mirror = mirror.to_string();
        async move {
            let start = std::time::Instant::now();
            let available = match client
                .get(&url)
                .header("User-Agent", "luo9-bot")
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => match response.bytes().await {
                    Ok(body) => validate(&body),
                    Err(_) => false,
                },
                _ => false,
            };
            let latency = start.elapsed().as_millis() as u64;
            MirrorStatus {
                url: mirror,
                latency_ms: latency,
                available,
            }
        }
    });
    let results = futures_util::future::join_all(probes).await;
    sort_available_mirrors(results)
}

/// raw 镜像返回的正文必须能解析为注册表，空正文、跳转页与 HTML 错误页一律判为不可用。
pub(crate) fn mirror_serves_registry(body: &[u8]) -> bool {
    std::str::from_utf8(body)
        .map(|text| super::registry::parse_registry(text).is_ok())
        .unwrap_or(false)
}

/// release 镜像探测的是 GitHub 归档，正文应以 ZIP 魔数 `PK` 开头。
pub(crate) fn mirror_serves_archive(body: &[u8]) -> bool {
    body.starts_with(b"PK")
}

/// 过滤不可用镜像并按延迟升序排序
pub(crate) fn sort_available_mirrors(mut mirrors: Vec<MirrorStatus>) -> Vec<MirrorStatus> {
    mirrors.retain(|mirror| mirror.available);
    mirrors.sort_by_key(|mirror| mirror.latency_ms);
    mirrors
}

/// 合并一轮探测结果：本轮没有可用镜像时沿用上次列表，避免一次抖动清空缓存。
pub(crate) fn merge_probe_results(
    previous: Option<&[MirrorStatus]>,
    fresh: Vec<MirrorStatus>,
) -> Vec<MirrorStatus> {
    if fresh.is_empty() {
        previous.unwrap_or(&[]).to_vec()
    } else {
        fresh
    }
}

/// 默认镜像列表：缓存为空或尚未完成健康检查时仍会尝试所有已知镜像。
fn default_mirrors(mirror_type: &str) -> Vec<String> {
    match mirror_type {
        "raw" => GITHUB_RAW_MIRRORS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        "release" => GITHUB_RELEASE_MIRRORS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        _ => Vec::new(),
    }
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

    // 否则优先使用缓存中按延迟排序的镜像；即使已过期也沿用上次排序，
    // 后台健康检查会继续刷新。缓存为空时回退默认列表，不能退化成只直连 GitHub。
    let cache_read = cache.read().await;
    let cached = cache_read
        .as_ref()
        .and_then(|cache_data| match mirror_type {
            "raw" => Some(&cache_data.raw_mirrors),
            "release" => Some(&cache_data.release_mirrors),
            _ => None,
        });

    if let Some(mirrors) = cached
        && !mirrors.is_empty()
    {
        return mirrors.iter().map(|mirror| mirror.url.clone()).collect();
    }

    default_mirrors(mirror_type)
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
