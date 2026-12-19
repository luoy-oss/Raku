//! WebUI：axum HTTP 服务，负责鉴权、静态资源、路由装配与全局状态。
//!
//! 各 API 按职责拆分在同级子模块中，路由表仍是唯一的入口清单。

mod config_api;
mod messages;
mod mirrors;
mod plugins;
mod registry;
mod system;
mod tasks;
#[cfg(test)]
mod tests;
mod update;

// 子模块统一复用这些导入，避免每个文件重复声明同一串 axum 类型
pub(crate) use axum::{
    Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{
        Html, IntoResponse, Json, Response,
        sse::{Event, Sse},
    },
    routing::{delete, get, post, put},
};
pub(crate) use futures_util::stream::Stream;
pub(crate) use serde::{Deserialize, Serialize};
pub(crate) use std::collections::HashMap;
pub(crate) use std::fs;
pub(crate) use std::path::PathBuf;
pub(crate) use std::sync::Arc;
pub(crate) use tokio::sync::{RwLock, broadcast};
pub(crate) use tracing::{debug, info, warn};

pub(crate) use crate::utils::logger;
pub(crate) use tower_http::cors::CorsLayer;

use self::config_api::*;
use self::messages::*;
use self::mirrors::*;
use self::plugins::*;
use self::registry::*;
use self::system::*;
use self::tasks::*;
use self::update::*;

/// HTTP 请求超时时间
const HTTP_TIMEOUT_SECS: u64 = 10;

/// WebUI 版本号
const WEBUI_VERSION: &str = "1.0.0";

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Registry {
    plugins: HashMap<String, RegistryPlugin>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct RegistryPlugin {
    description: String,
    repo: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    versions: Vec<RegistryVersion>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct RegistryVersion {
    version: String,
    tag: String,
    #[serde(default)]
    sdk_version: String,
    assets: HashMap<String, String>,
}

/// GitHub Release 信息
#[derive(Debug, Clone, Serialize, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: String,
    prerelease: bool,
    draft: bool,
    published_at: String,
    assets: Vec<GitHubAsset>,
}

/// GitHub Release Asset
#[derive(Debug, Clone, Serialize, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

/// 测试版版本信息（从 GitHub Release 转换）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BetaVersion {
    version: String,
    tag: String,
    channel: String,
    sdk_version: String,
    assets: HashMap<String, String>,
    published_at: String,
}

/// GitHub API 缓存条目
#[derive(Debug, Clone)]
pub struct BetaCacheEntry {
    releases: Vec<GitHubRelease>,
    fetched_at: std::time::Instant,
    /// GitHub API ETag（用于条件请求，减少数据传输）
    etag: Option<String>,
}

/// 下载进度状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProgressStatus {
    Downloading,
    Success,
    Error,
    Restarting,
}

/// 下载进度事件。`source` 为 `Some` 时表示某个并行来源的进度，`None` 表示插件操作整体。
#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub plugin_name: String,
    pub status: ProgressStatus,
    pub message: String,
    pub progress: Option<f32>, // 0.0 - 1.0，None 表示不确定
    pub source: Option<String>,
}

impl DownloadProgress {
    pub(crate) fn operation(
        plugin_name: &str,
        status: ProgressStatus,
        message: impl Into<String>,
        progress: Option<f32>,
    ) -> Self {
        Self {
            plugin_name: plugin_name.to_string(),
            status,
            message: message.into(),
            progress,
            source: None,
        }
    }

    pub(crate) fn source(
        plugin_name: &str,
        source: &str,
        status: ProgressStatus,
        message: impl Into<String>,
        progress: Option<f32>,
    ) -> Self {
        Self {
            plugin_name: plugin_name.to_string(),
            status,
            message: message.into(),
            progress,
            source: Some(source.to_string()),
        }
    }
}

/// 镜像健康状态
#[derive(Debug, Clone, Serialize)]
struct MirrorStatus {
    url: String,
    latency_ms: u64,
    available: bool,
}

/// 镜像健康检查缓存
#[derive(Debug, Clone)]
pub struct MirrorCache {
    /// 可用的 raw 镜像（按延迟排序）
    raw_mirrors: Vec<MirrorStatus>,
    /// 可用的 release 镜像（按延迟排序）
    release_mirrors: Vec<MirrorStatus>,
    /// 上次检查时间
    last_check: std::time::Instant,
}

pub struct WebuiState {
    pub plugin_dir: String,
    /// 启动时的 Unix 时间戳（秒）
    pub start_timestamp: u64,
    pub token: String,
    pub progress_tx: broadcast::Sender<DownloadProgress>,
    /// 镜像健康检查缓存
    pub mirror_cache: Arc<RwLock<Option<MirrorCache>>>,
    /// 用户手动选择的镜像（None 表示自动选择最优）
    pub user_selected_mirror: Arc<RwLock<Option<String>>>,
    /// GitHub API 缓存：repo → BetaCacheEntry
    pub beta_cache: Arc<RwLock<HashMap<String, BetaCacheEntry>>>,
    /// 下载来源的实测速度与失败记录，用于自动选优
    pub download_ranking: Arc<RwLock<DownloadRanking>>,
}

#[derive(Serialize, Deserialize)]
struct PluginInfo {
    name: String,
    file: String,
    enabled: bool,
    #[serde(default)]
    version: String,
    #[serde(default)]
    priority: i32,
    #[serde(default)]
    block_enabled: bool,
    #[serde(default)]
    active: bool,
    /// 没能跑起来的原因（缺 plugin_main、feature 未启用、白名单未列、初始化失败）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    load_error: Option<String>,
}

#[derive(Serialize)]
struct StatusResponse {
    /// 启动时间的 Unix 时间戳（秒）
    start_timestamp: u64,
    plugin_count: usize,
    plugins: Vec<PluginInfo>,
    plugin_dir: String,
    bot_version: String,
    webui_version: String,
    /// WebSocket 连接状态
    ws_connected: bool,
}

#[derive(Deserialize)]
struct LogQuery {
    /// 客户端最后看到的日志序号；缺省表示"从头要"
    after: Option<u64>,
}

#[derive(Serialize)]
struct LogResponse {
    entries: Vec<logger::LogLine>,
    /// 服务端当前最新序号，客户端下次拿它当 `after`
    last_seq: u64,
}

#[derive(Serialize)]
struct MsgResponse {
    ok: bool,
    message: String,
}

#[derive(Deserialize)]
struct PriorityRequest {
    priority: i32,
}

#[derive(Deserialize)]
struct BlockRequest {
    block_enabled: bool,
}

/// 注册表中可用插件的展示信息
#[derive(Serialize)]
struct AvailablePlugin {
    name: String,
    description: String,
    repo: String,
    #[serde(default)]
    tags: Vec<String>,
    latest_version: String,
    #[serde(default)]
    sdk_version: String,
    installed: bool,
    installed_version: Option<String>,
    #[serde(default)]
    has_update: bool,
    #[serde(default)]
    versions: Vec<RegistryVersion>,
    #[serde(default)]
    has_beta: bool,
    #[serde(default)]
    beta_versions: Vec<BetaVersion>,
}

#[derive(Deserialize)]
struct RawConfigUpdate {
    content: String,
}

/// 生成随机 token（16 位十六进制）
fn generate_token() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // 简单的伪随机：时间戳的低位 + 进程 ID
    let pid = std::process::id();
    format!("{:016x}", timestamp.wrapping_mul(pid as u128))
}

pub async fn start(host: &str, port: u16, plugin_dir: String, config_token: String) {
    // token 生成逻辑：配置为空时随机生成
    let token = if config_token.is_empty() {
        let generated = generate_token();
        info!("WebUI token 未配置，已自动生成: {}", generated);
        generated
    } else {
        info!("WebUI 使用配置的 token");
        config_token
    };

    // 创建下载进度广播通道
    let (progress_tx, _) = broadcast::channel::<DownloadProgress>(100);

    // 镜像健康检查缓存
    let mirror_cache = Arc::new(RwLock::new(None));
    let user_selected_mirror = Arc::new(RwLock::new(None));

    // GitHub API 缓存
    let beta_cache = Arc::new(RwLock::new(HashMap::new()));
    let beta_cache_for_preload = beta_cache.clone();

    // 下载来源实测表现缓存
    let download_ranking = Arc::new(RwLock::new(DownloadRanking::default()));

    let state = Arc::new(WebuiState {
        plugin_dir,
        start_timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        token: token.clone(),
        progress_tx,
        mirror_cache: mirror_cache.clone(),
        user_selected_mirror: user_selected_mirror.clone(),
        beta_cache,
        download_ranking,
    });

    // 启动镜像健康检查任务（后台预热）
    let cache_for_check = mirror_cache.clone();
    let mut background_tasks = tokio::task::JoinSet::new();
    background_tasks.spawn(async move {
        // 首次立即检查
        check_mirrors_health(&cache_for_check).await;

        // 定时刷新
        let mut interval =
            tokio::time::interval(std::time::Duration::from_secs(MIRROR_CHECK_INTERVAL_SECS));
        loop {
            interval.tick().await;
            check_mirrors_health(&cache_for_check).await;
        }
    });

    // 启动测试版信息预加载任务（后台预热）
    let mirror_cache_for_preload = mirror_cache.clone();
    let user_selected_mirror_for_preload = user_selected_mirror.clone();
    background_tasks.spawn(async move {
        // 等待镜像健康检查完成
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;

        info!("开始预加载插件测试版信息...");

        // 获取注册表
        let mirror_plan = resolve_mirror_plan(
            &mirror_cache_for_preload,
            &user_selected_mirror_for_preload,
            MirrorKind::Raw,
        )
        .await;

        match fetch_registry_with_mirrors(&mirror_plan).await {
            Ok(registry) => {
                let total = registry.plugins.len();
                let mut success = 0;
                let mut failed = 0;
                let mut rate_limited = false;

                for (name, plugin) in &registry.plugins {
                    // 如果遇到速率限制，停止预加载
                    if rate_limited {
                        warn!("遇到速率限制，跳过剩余插件预加载");
                        break;
                    }

                    match fetch_beta_releases(&beta_cache_for_preload, &mirror_plan, &plugin.repo)
                        .await
                    {
                        Ok(releases) => {
                            if !releases.is_empty() {
                                info!("预加载测试版: {} ({}个)", name, releases.len());
                            }
                            success += 1;
                        }
                        Err(e) => {
                            warn!("预加载测试版失败: {} - {}", name, e);
                            failed += 1;
                            // 如果是速率限制错误，标记并停止
                            if e.contains("速率限制") {
                                rate_limited = true;
                            }
                        }
                    }
                    // 避免触发速率限制，每个请求间隔 2秒
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }

                info!(
                    "测试版预加载完成: 成功 {}/{}, 失败 {}",
                    success, total, failed
                );
            }
            Err(e) => {
                info!("暂时无法获取注册表，跳过测试版预加载: {}", e);
            }
        }
    });

    // 静态资源无需鉴权，API 需要鉴权
    let static_routes = Router::new()
        .route("/", get(index_page))
        .route("/style.css", get(style_css))
        .route("/app.js", get(app_js));

    let api_routes = Router::new()
        .route("/api/status", get(api_status))
        .route("/api/plugins", get(api_plugins))
        .route("/api/plugins/stats", get(api_plugin_stats))
        .route("/api/plugins/upload", post(api_plugin_upload))
        .route("/api/plugins/{name}", delete(api_plugin_delete))
        .route("/api/plugins/{name}/enable", post(api_plugin_enable))
        .route("/api/plugins/{name}/disable", post(api_plugin_disable))
        .route("/api/plugins/{name}/reload", post(api_plugin_reload))
        .route("/api/plugins/{name}/update", post(api_plugin_update))
        .route("/api/plugins/update-all", post(api_plugins_update_all))
        .route("/api/plugins/{name}/priority", put(api_plugin_priority))
        .route("/api/plugins/{name}/block", put(api_plugin_block))
        .route(
            "/api/plugins/{name}/beta-releases",
            get(api_plugin_beta_releases),
        )
        .route("/api/plugins/install/{name}", post(api_plugin_install))
        .route("/api/registry", get(api_registry))
        .route("/api/logs", get(api_logs))
        .route("/api/messages", get(api_messages))
        .route("/api/tasks", get(api_tasks))
        .route("/api/tasks/{name}/trigger", post(api_task_trigger))
        .route("/api/tasks/{name}", delete(api_task_cancel))
        .route("/api/config/path", get(api_config_path))
        .route("/api/config", get(api_config_get).put(api_config_put))
        .route(
            "/api/config/raw",
            get(api_config_raw_get).put(api_config_raw_put),
        )
        .route("/api/download-progress", get(api_download_progress))
        .route("/api/mirrors", get(api_mirrors))
        .route("/api/mirrors/select", put(api_mirror_select))
        .route("/api/restart", post(api_restart))
        .route("/api/restart-progress", get(api_restart_progress))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    let app = Router::new()
        .merge(static_routes)
        .merge(api_routes)
        .layer(CorsLayer::permissive())
        .layer(DefaultBodyLimit::max(100 * 1024 * 1024)) // 100MB 上传限制
        .with_state(state);

    // 端口被占用时自动自增，最多尝试 20 次
    let start_port = port as u32;
    let mut port = start_port;
    let listener = loop {
        let addr = format!("{}:{}", host, port);
        match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => break l,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::AddrInUse {
                    warn!("端口 {} 被占用，尝试 {}...", port, port + 1);
                    port += 1;
                    if port > 65535 || port - start_port >= 20 {
                        panic!("WebUI 无法绑定端口: {}~{} 均被占用", start_port, port - 1);
                    }
                } else {
                    panic!("WebUI 绑定端口失败: {}", e);
                }
            }
        }
    };

    let actual_port = listener.local_addr().unwrap().port();
    info!(
        "WebUI 启动于 http://{}:{}?token={}",
        host, actual_port, token
    );

    if let Err(error) = axum::serve(listener, app).await {
        tracing::error!("WebUI 服务异常退出: {}", error);
    }
}

/// 从 query 字符串中提取指定参数值
fn extract_query_param(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(candidate, value)| (candidate == key).then(|| value.to_string()))
}

/// API 鉴权中间件：检查 query 参数或 cookie 中的 token
async fn auth_middleware(
    State(state): State<Arc<WebuiState>>,
    request: Request,
    next: Next,
) -> Response {
    let uri = request.uri().clone();
    let headers = request.headers().clone();

    // 1. 从 query 参数获取 token
    let query_token = uri.query().and_then(|q| extract_query_param(q, "token"));

    // 2. 从 cookie 获取 token
    let cookie_token = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|c| {
                let c = c.trim();
                if c.starts_with("luo9_token=") {
                    Some(c.trim_start_matches("luo9_token=").to_string())
                } else {
                    None
                }
            })
        });

    // 验证 token
    let valid = query_token
        .as_deref()
        .or(cookie_token.as_deref())
        .map(|t| t == state.token)
        .unwrap_or(false);

    if !valid {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"ok": false, "message": "未授权访问，请提供有效的 token"})),
        )
            .into_response();
    }

    let mut response = next.run(request).await;

    // 如果是 query 参数验证通过，设置 cookie
    if query_token.is_some() {
        let cookie_value = format!(
            "luo9_token={}; Path=/; HttpOnly; SameSite=Strict",
            state.token
        );
        response
            .headers_mut()
            .insert(header::SET_COOKIE, cookie_value.parse().unwrap());
    }

    response
}

async fn index_page() -> impl IntoResponse {
    Html(include_str!("index.html"))
}

async fn style_css() -> impl IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("style.css"),
    )
}

async fn app_js() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("app.js"),
    )
}

fn json_ok(msg: &str) -> (StatusCode, Json<MsgResponse>) {
    (
        StatusCode::OK,
        Json(MsgResponse {
            ok: true,
            message: msg.to_string(),
        }),
    )
}

fn json_err(status: StatusCode, msg: &str) -> (StatusCode, Json<MsgResponse>) {
    (
        status,
        Json(MsgResponse {
            ok: false,
            message: msg.to_string(),
        }),
    )
}
