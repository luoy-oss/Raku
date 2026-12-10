//! 配置读取/写入与运行日志查询接口。

use super::*;

/// 返回当前使用的配置文件路径
pub(crate) async fn api_config_path() -> impl IntoResponse {
    let path = crate::config::LNConfig::config_path();
    Json(serde_json::json!({
        "path": path.to_string_lossy(),
    }))
}

pub(crate) async fn api_logs(Query(q): Query<LogQuery>) -> impl IntoResponse {
    let (entries, last_seq) = logger::snapshot(q.after);
    Json(LogResponse { entries, last_seq })
}

/// 获取当前配置（JSON 格式）
pub(crate) async fn api_config_get() -> impl IntoResponse {
    match crate::config::LNConfig::load() {
        Ok(config) => Json(serde_json::json!({
            "ok": true,
            "config": {
                "napcat": {
                    "ws_client_host": config.napcat.ws_client_host,
                    "ws_client_port": config.napcat.ws_client_port,
                    "ws_server_host": config.napcat.ws_server_host,
                    "ws_server_port": config.napcat.ws_server_port,
                    "timeout_seconds": config.napcat.timeout_seconds,
                    "token": config.napcat.token,
                },
                "logging": {
                    "level": config.logging.level,
                },
                "plugins": {
                    "enabled": config.plugins.enabled,
                    "plugin_dir": config.plugins.plugin_dir,
                    "auto_load": config.plugins.auto_load,
                },
                "webui": {
                    "host": config.webui.host,
                    "port": config.webui.port,
                    "token": config.webui.token,
                },
            }
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "message": format!("加载配置失败: {e}")})),
        )
            .into_response(),
    }
}

/// 更新配置（JSON 格式，合并更新）
pub(crate) async fn api_config_put(Json(req): Json<ConfigUpdateRequest>) -> impl IntoResponse {
    let mut config = match crate::config::LNConfig::load() {
        Ok(c) => c,
        Err(e) => {
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("加载配置失败: {e}"),
            );
        }
    };

    if let Some(napcat) = req.napcat {
        if let Some(v) = napcat.ws_client_host {
            config.napcat.ws_client_host = v;
        }
        if let Some(v) = napcat.ws_client_port {
            config.napcat.ws_client_port = v;
        }
        if let Some(v) = napcat.ws_server_host {
            config.napcat.ws_server_host = v;
        }
        if let Some(v) = napcat.ws_server_port {
            config.napcat.ws_server_port = v;
        }
        if let Some(v) = napcat.timeout_seconds {
            config.napcat.timeout_seconds = v;
        }
        if let Some(v) = napcat.token {
            config.napcat.token = v;
        }
    }

    if let Some(logging) = req.logging
        && let Some(v) = logging.level
    {
        config.logging.level = v;
    }

    if let Some(plugins) = req.plugins {
        if let Some(v) = plugins.enabled {
            config.plugins.enabled = v;
        }
        if let Some(v) = plugins.plugin_dir {
            config.plugins.plugin_dir = v;
        }
        if let Some(v) = plugins.auto_load {
            config.plugins.auto_load = v;
        }
    }

    if let Some(webui) = req.webui {
        if let Some(v) = webui.host {
            config.webui.host = v;
        }
        if let Some(v) = webui.port {
            config.webui.port = v;
        }
        if let Some(v) = webui.token {
            config.webui.token = v;
        }
    }

    if let Err(e) = config.save() {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("保存配置失败: {e}"),
        );
    }

    info!("配置已更新");
    json_ok("配置已保存")
}

/// 获取原始 TOML 配置
pub(crate) async fn api_config_raw_get() -> impl IntoResponse {
    let path = crate::config::LNConfig::config_path();
    match fs::read_to_string(&path) {
        Ok(content) => Json(serde_json::json!({
            "ok": true,
            "path": path.to_string_lossy(),
            "content": content,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "message": format!("读取配置失败: {e}")})),
        )
            .into_response(),
    }
}

/// 更新原始 TOML 配置
pub(crate) async fn api_config_raw_put(Json(req): Json<RawConfigUpdate>) -> impl IntoResponse {
    // 验证 TOML 格式是否合法
    if let Err(e) = toml::from_str::<crate::config::LNConfig>(&req.content) {
        return json_err(StatusCode::BAD_REQUEST, &format!("TOML 格式错误: {e}"));
    }

    let path = crate::config::LNConfig::config_path();
    if let Err(e) = fs::write(&path, &req.content) {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("写入配置失败: {e}"),
        );
    }

    info!("原始配置已更新");
    json_ok("配置已保存，重启后生效")
}

