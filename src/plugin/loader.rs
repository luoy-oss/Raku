// src/plugin/loader.rs
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tracing::{error, info, warn};

use super::bus::{
    Bus, TOPIC_MESSAGE, TOPIC_META_EVENT, TOPIC_NOTICE, TOPIC_REQUEST, TOPIC_SEND, TOPIC_TASK,
};
use super::handle::PluginHandle;
use super::manager::{PluginInfo, PluginStats};
use super::native_runtime::NativeRuntime;
use super::runtime::PluginRuntime;

/// 插件加载策略，对应配置文件的 [plugins] 段：
/// - `auto_load = true`：目录下所有插件都加载
/// - `auto_load = false`：只加载 `[[plugins.plugins]]` 里登记过的插件（白名单模式）
pub struct LoadFilter<'a> {
    pub auto_load: bool,
    pub whitelist: &'a [String],
}

impl LoadFilter<'_> {
    /// 该插件是否允许被加载
    pub fn allows(&self, plugin_name: &str) -> bool {
        self.auto_load || self.whitelist.iter().any(|name| name == plugin_name)
    }
}

/// 宿主认识的全部插件扩展名：加载与 WebUI 扫描共用这一份口径
pub const PLUGIN_EXTENSIONS: [&str; 5] = ["dll", "so", "py", "jar", "js"];

/// 扩展名是否为宿主认识的插件类型（大小写不敏感）
pub fn is_plugin_extension(ext: &str) -> bool {
    let ext = ext.trim_start_matches('.');
    PLUGIN_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

/// 由文件名推导插件名；不是插件文件时返回 `None`。
///
/// - 原生插件（`.dll` / `.so`）：去掉扩展名，再去掉开头的 `lib`
/// - 嵌入式插件（`.py` / `.jar` / `.js`）：去掉扩展名
/// - `.disabled` 后缀先剥掉，所以禁用态与启用态同名
///
/// 加载器与 WebUI 的插件列表都只走这一个函数，名字不会再对不上。
pub fn plugin_name_from_file_name(file_name: &str) -> Option<String> {
    let base = file_name.strip_suffix(".disabled").unwrap_or(file_name);
    let ext = base.rsplit_once('.')?.1;
    if !is_plugin_extension(ext) {
        return None;
    }

    let ext = ext.to_ascii_lowercase();
    let name = match ext.as_str() {
        "dll" | "so" => super::native_runtime::extract_display_name(base),
        _ => base[..base.len() - ext.len() - 1].to_string(),
    };
    (!name.is_empty()).then_some(name)
}

/// 在插件目录里按插件名和启停状态查找官方识别的插件文件。
///
/// `disabled = false` 找启用态文件，`disabled = true` 找 `.disabled` 文件；
/// 目录、文本文件以及无法推导出插件名的条目都不会命中。
pub fn find_plugin_file(dir: &Path, name: &str, disabled: bool) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            if !path.is_file() {
                return false;
            }
            path.file_name()
                .and_then(|file_name| file_name.to_str())
                .is_some_and(|file_name| {
                    file_name.ends_with(".disabled") == disabled
                        && plugin_name_from_file_name(file_name).as_deref() == Some(name)
                })
        })
}

/// 一个插件文件没能跑起来的原因。
///
/// 这些原因以前只落在日志里，用户看不到；现在它们是宿主状态的一部分，
/// 通过 [`LoadReport`] 交给管理器，最终显示在 WebUI 的插件条目上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadFailureKind {
    /// 动态库加载成功，但没有导出 `plugin_main`
    MissingEntry,
    /// 当前构建没有编译对应的嵌入式运行时
    FeatureDisabled(&'static str),
    /// 扩展名不在宿主认识的插件类型里
    UnsupportedExtension(String),
    /// 运行时初始化或启动失败，底层错误原样保留
    InitFailed(String),
    /// `auto_load = false` 且不在 [[plugins.plugins]] 白名单里
    NotInWhitelist,
}

impl LoadFailureKind {
    /// 面向用户的中文说明
    pub fn message(&self) -> String {
        match self {
            Self::MissingEntry => "未导出 plugin_main，不是可加载的插件".to_string(),
            Self::FeatureDisabled(feature) => format!("当前构建未启用 {feature} feature"),
            Self::UnsupportedExtension(ext) => format!("不支持的插件扩展名 .{ext}"),
            Self::InitFailed(error) => format!("运行时初始化失败: {error}"),
            Self::NotInWhitelist => "auto_load = false 且未列入 [[plugins.plugins]]".to_string(),
        }
    }
}

/// 一个「文件在、但没跑起来」的插件
#[derive(Debug, Clone)]
pub struct LoadFailure {
    pub name: String,
    pub path: PathBuf,
    pub kind: LoadFailureKind,
}

impl LoadFailure {
    pub fn new(path: &Path, kind: LoadFailureKind) -> Self {
        Self {
            name: PluginLoader::plugin_name_of(path),
            path: path.to_path_buf(),
            kind,
        }
    }

    /// 面向用户的中文说明
    pub fn message(&self) -> String {
        self.kind.message()
    }
}

/// 一轮目录扫描的结果：加载成功的插件，以及没有跑起来的原因
#[derive(Default)]
pub struct LoadReport {
    pub infos: Vec<PluginInfo>,
    pub handles: Vec<PluginHandle>,
    pub failures: Vec<LoadFailure>,
}

/// 插件加载器
pub struct PluginLoader {
    plugin_dir: PathBuf,
}

impl PluginLoader {
    pub fn new<P: AsRef<Path>>(plugin_dir: P) -> Self {
        Self {
            plugin_dir: plugin_dir.as_ref().to_path_buf(),
        }
    }

    /// 扫描插件目录：成功的插件交给运行时，没跑起来的原因随报告一起返回
    pub fn load_all(&self, filter: &LoadFilter) -> Result<LoadReport, String> {
        if !self.plugin_dir.exists() {
            fs::create_dir_all(&self.plugin_dir).map_err(|e| format!("创建插件目录失败: {}", e))?;
            info!("已创建插件目录: {:?}", self.plugin_dir);
            return Ok(LoadReport::default());
        }

        let entries =
            fs::read_dir(&self.plugin_dir).map_err(|e| format!("读取插件目录失败: {}", e))?;

        let mut report = LoadReport::default();
        for (idx, entry) in entries.enumerate() {
            let entry = entry.map_err(|e| format!("读取目录项失败: {}", e))?;
            let path = entry.path();

            if !Self::is_plugin_file(&path) {
                continue;
            }

            let plugin_name = Self::plugin_name_of(&path);
            if !filter.allows(&plugin_name) {
                info!(
                    "跳过插件 {}（auto_load = false 且未列入 [[plugins.plugins]]）",
                    plugin_name
                );
                report
                    .failures
                    .push(LoadFailure::new(&path, LoadFailureKind::NotInWhitelist));
                continue;
            }

            match self.load_single(&path, idx) {
                Ok((info, handle)) => {
                    info!("成功加载插件: {} (ID: {})", info.name, info.id);
                    report.infos.push(info);
                    report.handles.push(handle);
                }
                Err(failure) => {
                    error!(
                        "加载插件失败 {}（{}）: {}",
                        failure.name,
                        failure.path.display(),
                        failure.message()
                    );
                    report.failures.push(failure);
                }
            }
        }

        Ok(report)
    }

    /// 由文件路径推导插件名，统一 DLL/SO 与嵌入式运行时（.py/.jar/.js）的取名口径，
    /// 与 WebUI 展示名、`[[plugins.plugins]].name` 保持一致。
    pub(crate) fn plugin_name_of(path: &Path) -> String {
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        plugin_name_from_file_name(file_name).unwrap_or_else(|| file_name.to_string())
    }

    /// 加载单个插件；任何没能跑起来的情况都收敛成 [`LoadFailure`]
    fn load_single(
        &self,
        path: &Path,
        default_id: usize,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        match ext.as_str() {
            "dll" | "so" => self.load_native_plugin(path, default_id),
            "py" => self.load_python_plugin(path, default_id),
            "jar" => self.load_jvm_plugin(path, default_id),
            "js" => self.load_quickjs_plugin(path, default_id),
            other => Err(LoadFailure::new(
                path,
                LoadFailureKind::UnsupportedExtension(other.to_string()),
            )),
        }
    }

    /// 加载原生 DLL/SO 插件
    fn load_native_plugin(
        &self,
        path: &Path,
        default_id: usize,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        let runtime = unsafe { NativeRuntime::new(&path.to_path_buf()) }
            .map_err(|e| LoadFailure::new(path, LoadFailureKind::InitFailed(e)))?;

        // 没有 plugin_main 就不是插件；与「初始化失败」同样是「文件在、没跑起来」
        if !unsafe { runtime.has_plugin_main() } {
            return Err(LoadFailure::new(path, LoadFailureKind::MissingEntry));
        }

        let subscriber_ids = Self::create_subscribers(&Self::plugin_name_of(path));
        self.start_runtime(path, default_id, runtime, subscriber_ids)
    }

    /// 起一个运行时并生成插件信息：四条加载路径的错误口径因此完全一致
    fn start_runtime<R: PluginRuntime + 'static>(
        &self,
        path: &Path,
        default_id: usize,
        mut runtime: R,
        subscriber_ids: HashMap<String, usize>,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        let plugin_name = Self::plugin_name_of(path);
        if let Err(error) = runtime.start(subscriber_ids.clone()) {
            // 启动失败就把刚建好的订阅退回总线：否则消息会一直堆进无人消费的队列
            for (topic, sub_id) in &subscriber_ids {
                if let Err(e) = Bus::topic(topic).unsubscribe(*sub_id) {
                    warn!("插件 {} 回滚订阅 {} 失败: {:?}", plugin_name, topic, e);
                }
            }
            return Err(LoadFailure::new(path, LoadFailureKind::InitFailed(error)));
        }

        let info = PluginInfo {
            id: default_id,
            name: plugin_name.clone(),
            version: String::new(),
            enabled: true,
            path: Some(path.to_string_lossy().to_string()),
            priority: 0,
            block_enabled: false,
            active: true,
            stats: PluginStats::default(),
        };
        let handle = PluginHandle {
            name: plugin_name,
            runtime: Box::new(runtime),
            priority: 0,
            block_enabled: false,
            active: true,
            path: path.to_path_buf(),
        };
        Ok((info, handle))
    }

    /// 加载 Python 插件
    ///
    /// 参数名带下划线：feature 未启用时函数体用不到它，但两种构建必须共用同一个签名。
    fn load_python_plugin(
        &self,
        path: &Path,
        _default_id: usize,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        #[cfg(feature = "python-plugin")]
        {
            let runtime = super::embedded::python::PythonRuntime::new(path)
                .map_err(|e| LoadFailure::new(path, LoadFailureKind::InitFailed(e)))?;
            let subscriber_ids = Self::create_subscribers(&Self::plugin_name_of(path));
            self.start_runtime(path, _default_id, runtime, subscriber_ids)
        }

        #[cfg(not(feature = "python-plugin"))]
        {
            Err(LoadFailure::new(
                path,
                LoadFailureKind::FeatureDisabled("python-plugin"),
            ))
        }
    }

    /// 加载 JVM 插件
    fn load_jvm_plugin(
        &self,
        path: &Path,
        _default_id: usize,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        #[cfg(feature = "java-plugin")]
        {
            let runtime = super::embedded::jvm::JvmRuntime::new(path)
                .map_err(|e| LoadFailure::new(path, LoadFailureKind::InitFailed(e)))?;
            let subscriber_ids = Self::create_subscribers(&Self::plugin_name_of(path));
            self.start_runtime(path, _default_id, runtime, subscriber_ids)
        }

        #[cfg(not(feature = "java-plugin"))]
        {
            Err(LoadFailure::new(
                path,
                LoadFailureKind::FeatureDisabled("java-plugin"),
            ))
        }
    }

    /// 加载 QuickJS 插件
    fn load_quickjs_plugin(
        &self,
        path: &Path,
        _default_id: usize,
    ) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
        #[cfg(feature = "quickjs-plugin")]
        {
            let runtime = super::embedded::quickjs::QuickjsRuntime::new(path)
                .map_err(|e| LoadFailure::new(path, LoadFailureKind::InitFailed(e)))?;
            let subscriber_ids = Self::create_subscribers(&Self::plugin_name_of(path));
            self.start_runtime(path, _default_id, runtime, subscriber_ids)
        }

        #[cfg(not(feature = "quickjs-plugin"))]
        {
            Err(LoadFailure::new(
                path,
                LoadFailureKind::FeatureDisabled("quickjs-plugin"),
            ))
        }
    }

    /// 为插件在各 topic 上创建 subscriber
    pub(crate) fn create_subscribers(plugin_name: &str) -> HashMap<String, usize> {
        info!("[loader] 为插件 {} 创建 subscriber...", plugin_name);
        let topics = [
            TOPIC_MESSAGE,
            TOPIC_NOTICE,
            TOPIC_META_EVENT,
            TOPIC_REQUEST,
            TOPIC_TASK,
            TOPIC_SEND,
        ];
        let ids = topics
            .into_iter()
            .filter_map(|topic| {
                info!("[loader] 插件 {} 尝试订阅 topic: {}", plugin_name, topic);
                match Bus::topic(topic).subscribe() {
                    Ok(id) => {
                        info!(
                            "[loader] 插件 {} 订阅成功: {} -> id={}",
                            plugin_name, topic, id
                        );
                        Some((topic.to_string(), id))
                    }
                    Err(e) => {
                        error!(
                            "[loader] 插件 {} 订阅失败: {} -> {:?}",
                            plugin_name, topic, e
                        );
                        None
                    }
                }
            })
            .collect();
        info!(
            "[loader] 插件 {} 最终 subscriber_ids: {:?}",
            plugin_name, ids
        );
        ids
    }

    /// 宿主认识的文件都要被扫描到：feature 未启用也照样列出来，
    /// 由 [`LoadFailureKind::FeatureDisabled`] 说明为什么没跑
    fn is_plugin_file(path: &Path) -> bool {
        path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(is_plugin_extension)
    }
}

/// 独立的单个插件加载函数（供 enable_plugin / reload_plugin 调用）
pub fn load_single_plugin(
    path: &Path,
    default_id: usize,
) -> Result<(PluginInfo, PluginHandle), LoadFailure> {
    let loader = PluginLoader::new(path.parent().unwrap_or(Path::new(".")));
    loader.load_single(path, default_id)
}

#[cfg(test)]
mod tests {
    use super::{LoadFilter, PluginLoader};
    use std::path::Path;

    /// 自动加载模式下不限制插件
    #[test]
    fn auto_load_keeps_every_plugin() {
        let whitelist: Vec<String> = Vec::new();
        let filter = LoadFilter {
            auto_load: true,
            whitelist: &whitelist,
        };
        assert!(filter.allows("任意插件"));
    }

    /// 关闭自动加载后只放行白名单内的插件
    #[test]
    fn manual_mode_only_allows_whitelisted_plugins() {
        let whitelist = vec!["echo_plugin".to_string()];
        let filter = LoadFilter {
            auto_load: false,
            whitelist: &whitelist,
        };
        assert!(filter.allows("echo_plugin"));
        assert!(!filter.allows("other_plugin"));
    }

    /// 插件名口径与 [[plugins.plugins]].name 一致：.py 取主干名，.so 去掉 lib 前缀
    #[test]
    fn plugin_name_matches_config_entry_naming() {
        assert_eq!(
            PluginLoader::plugin_name_of(Path::new("plugins/echo_plugin.py")),
            "echo_plugin"
        );
        assert_eq!(
            PluginLoader::plugin_name_of(Path::new("plugins/libecho_plugin.so")),
            "echo_plugin"
        );
    }

    /// 每个运行时的文件都走同一套命名规则，WebUI 与加载器不会各算一套
    #[test]
    fn plugin_names_cover_every_runtime() {
        use super::plugin_name_from_file_name;

        for (file, expected) in [
            ("libecho.so", Some("echo")),
            ("libecho.dll", Some("echo")),
            ("echo.dll", Some("echo")),
            ("echo.py", Some("echo")),
            ("echo.jar", Some("echo")),
            ("echo.js", Some("echo")),
            ("echo.py.disabled", Some("echo")),
            ("readme.txt", None),
            (".versions.json", None),
        ] {
            assert_eq!(
                plugin_name_from_file_name(file).as_deref(),
                expected,
                "文件 {file}"
            );
        }
    }

    /// 每种失败原因都要有自己的中文说明，不能都落到同一句话上
    #[test]
    fn load_failure_reasons_have_distinct_messages() {
        use super::LoadFailureKind;

        assert_eq!(
            LoadFailureKind::MissingEntry.message(),
            "未导出 plugin_main，不是可加载的插件"
        );
        assert_eq!(
            LoadFailureKind::FeatureDisabled("python-plugin").message(),
            "当前构建未启用 python-plugin feature"
        );
        assert_eq!(
            LoadFailureKind::UnsupportedExtension("txt".to_string()).message(),
            "不支持的插件扩展名 .txt"
        );
        assert_eq!(
            LoadFailureKind::InitFailed("加载动态库失败".to_string()).message(),
            "运行时初始化失败: 加载动态库失败"
        );
        assert_eq!(
            LoadFailureKind::NotInWhitelist.message(),
            "auto_load = false 且未列入 [[plugins.plugins]]"
        );
    }

    /// 目录里的文件按插件名 + 启停状态定位，目录项和无关文件不命中
    #[test]
    fn find_plugin_file_matches_name_state_and_skips_directories() {
        use super::find_plugin_file;

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("luo9_loader_find_{}_{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("echo.dll"), b"x").unwrap();
        std::fs::write(dir.join("other.py.disabled"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("fake.dll")).unwrap();

        assert_eq!(
            find_plugin_file(&dir, "echo", false),
            Some(dir.join("echo.dll"))
        );
        assert_eq!(
            find_plugin_file(&dir, "other", true),
            Some(dir.join("other.py.disabled"))
        );
        assert!(find_plugin_file(&dir, "echo", true).is_none());
        assert!(find_plugin_file(&dir, "fake", false).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
