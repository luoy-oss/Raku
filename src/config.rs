use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LNConfig {
    pub napcat: NapcatConfig,
    pub logging: LoggingConfig,
    #[serde(default)]
    pub plugins: PluginConfig,
    #[serde(default)]
    pub webui: WebuiConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NapcatConfig {
    pub ws_client_host: String,
    pub ws_client_port: u16,
    pub ws_server_host: String,
    pub ws_server_port: u16,
    pub timeout_seconds: u64,
    pub token: String,
    /// reverse：旧反向 WS 事件连接；forward：直接消费 API 正向 WS 事件。
    #[serde(default)]
    pub event_source: EventSource,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    #[default]
    Reverse,
    Forward,
}

#[cfg(test)]
mod napcat_config_tests {
    use super::*;
    #[test]
    fn event_source_is_explicit_and_old_configs_keep_reverse_mode() {
        let example = include_str!("../config/example.toml");
        let config: LNConfig = toml::from_str(example).unwrap();
        assert_eq!(config.napcat.event_source, EventSource::Reverse);
        let old: LNConfig =
            toml::from_str(&example.replace("event_source = \"reverse\"", "")).unwrap();
        assert_eq!(old.napcat.event_source, EventSource::Reverse);
        let forward: LNConfig = toml::from_str(
            &example.replace("event_source = \"reverse\"", "event_source = \"forward\""),
        )
        .unwrap();
        assert_eq!(forward.napcat.event_source, EventSource::Forward);
    }
}

#[cfg(test)]
mod plugin_config_tests {
    use super::*;

    /// 默认值与示例配置必须一致，否则缺少 [plugins] 段的配置会与样例行为相反
    #[test]
    fn plugins_default_to_enabled_and_match_example_config() {
        assert!(PluginConfig::default().enabled);
        let example: LNConfig = toml::from_str(include_str!("../config/example.toml")).unwrap();
        assert!(example.plugins.enabled);
        assert!(example.plugins.auto_load);
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LoggingConfig {
    pub level: String,
    /// 日志文件目录；按启动时刻生成 luo9-YYYYMMDD-HHMMSS-毫秒.log
    #[serde(default = "default_log_dir")]
    pub dir: String,
    /// 单个日志文件上限（字节），超过后轮转为 .1 并新建同名文件；0 表示不轮转
    #[serde(default = "default_log_max_bytes")]
    pub max_bytes: u64,
}

fn default_log_dir() -> String {
    "logs".to_string()
}

fn default_log_max_bytes() -> u64 {
    32 * 1024 * 1024
}

#[cfg(test)]
mod logging_config_tests {
    use super::*;

    #[test]
    fn logging_file_fields_default_back_to_example_values() {
        let example: LNConfig = toml::from_str(include_str!("../config/example.toml")).unwrap();
        assert_eq!(example.logging.dir, "logs");
        assert_eq!(example.logging.max_bytes, 32 * 1024 * 1024);
        let legacy_content = include_str!("../config/example.toml")
            .replace("dir = \"logs\"", "")
            .replace("max_bytes = 33554432", "");
        let legacy: LNConfig = toml::from_str(&legacy_content).unwrap();
        assert_eq!(legacy.logging.dir, "logs");
        assert_eq!(legacy.logging.max_bytes, 32 * 1024 * 1024);
        assert_eq!(legacy.logging.level, example.logging.level);
    }
}

/// 插件配置条目（存储在主配置文件的 `[[plugins.plugins]]` 数组中）
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PluginEntry {
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub block_enabled: bool,
}

fn default_priority() -> i32 {
    0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PluginConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_plugin_dir")]
    pub plugin_dir: String,
    #[serde(default = "default_auto_load")]
    pub auto_load: bool,
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            plugin_dir: default_plugin_dir(),
            auto_load: default_auto_load(),
            plugins: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WebuiConfig {
    #[serde(default = "default_webui_enabled")]
    pub enabled: bool,
    #[serde(default = "default_webui_host")]
    pub host: String,
    #[serde(default = "default_webui_port")]
    pub port: u16,
    /// WebUI 访问 token，为空时每次启动随机生成
    #[serde(default)]
    pub token: String,
}

impl Default for WebuiConfig {
    fn default() -> Self {
        Self {
            enabled: default_webui_enabled(),
            host: default_webui_host(),
            port: default_webui_port(),
            token: String::new(),
        }
    }
}

fn default_webui_enabled() -> bool {
    true
}

fn default_webui_host() -> String {
    "0.0.0.0".to_string()
}

fn default_webui_port() -> u16 {
    27080
}

/// 插件系统默认开启：与 config/example.toml、docs/guide/configuration.md 对齐，
/// 也保证缺少 [plugins] 段的老配置不会突然变成"不加载任何插件"。
fn default_enabled() -> bool {
    true
}

fn default_plugin_dir() -> String {
    "plugins".to_string()
}

fn default_auto_load() -> bool {
    true
}

impl LNConfig {
    /// 解析配置文件路径，优先级：
    /// 1. 环境变量 LUO9_CONFIG
    /// 2. ~/.luo9/config/default.toml
    /// 3. config/default.toml（向后兼容）
    pub fn config_path() -> PathBuf {
        if let Ok(path) = env::var("LUO9_CONFIG") {
            return PathBuf::from(path);
        }

        if let Some(home) = dirs::home_dir() {
            let luo9_path = home.join(".luo9").join("config").join("default.toml");
            if luo9_path.exists() {
                return luo9_path;
            }
        }

        PathBuf::from("config/default.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::config_path();
        let content = fs::read_to_string(&path)?;

        let mut config: LNConfig = toml::from_str(&content)?;

        // 环境变量覆盖插件目录
        if let Ok(plugin_dir) = env::var("LUO9_PLUGIN_DIR") {
            config.plugins.plugin_dir = plugin_dir;
        }

        Ok(config)
    }

    /// 保存配置到文件
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        let content = toml::to_string_pretty(self)
            .map_err(|e| crate::error::LNErr::Config(format!("序列化配置失败: {}", e)))?;
        fs::write(&path, content)?;
        Ok(())
    }

    /// 获取指定插件的配置条目
    pub fn get_plugin_entry(&self, name: &str) -> Option<&PluginEntry> {
        self.plugins.plugins.iter().find(|p| p.name == name)
    }

    /// 更新或插入插件配置条目
    pub fn upsert_plugin_entry(&mut self, entry: PluginEntry) {
        if let Some(existing) = self
            .plugins
            .plugins
            .iter_mut()
            .find(|p| p.name == entry.name)
        {
            existing.priority = entry.priority;
            existing.block_enabled = entry.block_enabled;
        } else {
            self.plugins.plugins.push(entry);
        }
    }
}
