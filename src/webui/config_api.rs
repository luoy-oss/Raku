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
///
/// 直接序列化 LNConfig，新增配置字段自动出现在返回体里，不需要在这里逐项列举。
pub(crate) async fn api_config_get() -> impl IntoResponse {
    match crate::config::LNConfig::load() {
        Ok(config) => match serde_json::to_value(&config) {
            Ok(value) => Json(serde_json::json!({"ok": true, "config": value})).into_response(),
            Err(e) => json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("序列化配置失败: {e}"),
            )
            .into_response(),
        },
        Err(e) => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("加载配置失败: {e}"),
        )
        .into_response(),
    }
}

/// 更新配置（JSON 补丁，按 TOML 表递归合并）
pub(crate) async fn api_config_put(Json(patch): Json<toml::Value>) -> impl IntoResponse {
    let mut config = match crate::config::LNConfig::load() {
        Ok(config) => config,
        Err(e) => {
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("加载配置失败: {e}"),
            );
        }
    };

    if let Err(e) = apply_config_patch(&mut config, patch) {
        return json_err(StatusCode::BAD_REQUEST, &e);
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

/// 把补丁合并进当前配置并重新校验。
///
/// 基准是带类型的当前配置（toml::Value::try_from），所以补丁没提到的字段原样保留，
/// 结构体新增字段自动可见；补丁里多出来的未知字段会在反序列化时被 serde 丢弃，
/// 不会写进配置文件。这样配置结构与接口之间只剩一处定义，不会再漂移。
pub(crate) fn apply_config_patch(
    config: &mut crate::config::LNConfig,
    patch: toml::Value,
) -> Result<(), String> {
    let mut merged =
        toml::Value::try_from(&*config).map_err(|e| format!("序列化当前配置失败: {e}"))?;
    merge_config_value(&mut merged, patch);
    *config = merged
        .try_into()
        .map_err(|e| format!("配置字段校验失败: {e}"))?;
    Ok(())
}

/// 递归合并：两边都是表就按字段往下走，否则整体替换
pub(crate) fn merge_config_value(base: &mut toml::Value, patch: toml::Value) {
    match (base, patch) {
        (toml::Value::Table(base_table), toml::Value::Table(patch_table)) => {
            for (key, value) in patch_table {
                match base_table.get_mut(&key) {
                    Some(slot) => merge_config_value(slot, value),
                    None => {
                        base_table.insert(key, value);
                    }
                }
            }
        }
        (slot, value) => *slot = value,
    }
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
