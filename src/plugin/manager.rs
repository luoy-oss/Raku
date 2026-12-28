// src/plugin/manager.rs
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::dispatch::update_dispatch_list;
use super::handle::PluginHandle;
use super::loader::{LoadFailure, load_single_plugin};

/// 插件性能统计
#[derive(Debug, Clone, Default)]
pub struct PluginStats {
    /// 消息处理次数
    pub message_count: u64,
    /// 通知处理次数
    pub notice_count: u64,
    /// 元事件处理次数
    pub meta_event_count: u64,
    /// 请求处理次数
    pub request_count: u64,
    /// 总响应时间（微秒）
    pub total_response_time_us: u64,
    /// 最后一次响应时间（微秒）
    pub last_response_time_us: u64,
    /// 错误次数
    pub error_count: u64,
    /// 最后活跃时间
    pub last_active: Option<std::time::Instant>,
}

/// 插件信息（用于 API 返回和注册）
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub id: usize,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub path: Option<String>,
    pub priority: i32,
    pub block_enabled: bool,
    pub active: bool,
    pub stats: PluginStats,
}

/// 优先级分发条目
#[derive(Debug, Clone)]
pub struct DispatchEntry {
    pub name: String,
    pub priority: i32,
    pub block_enabled: bool,
    pub message_sub_id: Option<usize>,
    pub notice_sub_id: Option<usize>,
    pub meta_event_sub_id: Option<usize>,
    pub request_sub_id: Option<usize>,
}

/// 插件管理器
pub struct PluginManager {
    plugin_infos: Vec<PluginInfo>,
    handles: HashMap<String, PluginHandle>,
    /// 没能跑起来的插件与原因，按插件名索引；重载成功后清除
    load_failures: Vec<LoadFailure>,
}

/// 停止流程阶段一的结果：要么无需等待，要么已摘出句柄等待锁外退出。
pub(crate) enum StopStart {
    /// 没有运行中的实例，消息说明当前状态
    Idle(String),
    /// 已取消订阅并摘出分发列表，调用方需在锁外等待句柄退出
    Waiting(PluginHandle),
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginManager {
    pub fn new() -> Self {
        Self {
            plugin_infos: Vec::new(),
            handles: HashMap::new(),
            load_failures: Vec::new(),
        }
    }

    /// 注册插件信息
    pub fn register_plugin(&mut self, info: PluginInfo) {
        info!("插件 #{} ({}) 已注册", info.id, info.name);
        self.plugin_infos.push(info);
    }

    /// 注册插件句柄
    pub fn register_handle(&mut self, handle: PluginHandle) {
        info!("插件 {} 句柄已注册", handle.name);
        self.handles.insert(handle.name.clone(), handle);
    }

    /// 获取所有插件信息
    pub fn get_all_plugins(&self) -> &[PluginInfo] {
        &self.plugin_infos
    }

    pub fn clear(&mut self) {
        self.plugin_infos.clear();
        self.handles.clear();
        self.load_failures.clear();
    }

    /// 记录（或覆盖）一个插件的加载失败原因
    ///
    /// 覆盖而不是追加：同一个文件重载失败时，应该看到最新的原因，而不是一串历史。
    pub fn record_load_failure(&mut self, failure: LoadFailure) {
        self.load_failures
            .retain(|existing| existing.name != failure.name);
        warn!("插件 {} 未能加载: {}", failure.name, failure.message());
        self.load_failures.push(failure);
    }

    /// 清除插件的加载失败原因（重载成功后调用）
    pub fn clear_load_failure(&mut self, name: &str) {
        self.load_failures.retain(|failure| failure.name != name);
    }

    /// 查询插件的加载失败原因
    pub fn load_failure_of(&self, name: &str) -> Option<&LoadFailure> {
        self.load_failures
            .iter()
            .find(|failure| failure.name == name)
    }

    /// 按名称获取插件信息
    pub fn get_plugin_info(&self, name: &str) -> Option<&PluginInfo> {
        self.plugin_infos.iter().find(|p| p.name == name)
    }

    /// 按名称更新插件版本
    pub fn update_plugin_version(&mut self, name: &str, version: &str) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.version = version.to_string();
            info!("插件 #{} ({}) 版本更新为: {}", info.id, info.name, version);
        }
    }

    /// 将所有空版本的插件标记为 Unknown
    pub fn mark_unknown_versions(&mut self) {
        self.plugin_infos
            .iter_mut()
            .filter(|info| info.version.is_empty())
            .for_each(|info| {
                info.version = "Unknown".to_string();
            });
    }

    /// 禁用阶段一：在管理器锁内完成状态变更，把等待线程退出留给锁外。
    ///
    /// 取消所有 topic 订阅后立即标记 inactive、摘出句柄并刷新分发列表，所以调用方
    /// 接下来即使等待插件线程退出，管理器锁也是释放的，WebUI 仍能读取插件列表。
    /// 有运行中的句柄时返回 StopStart::Waiting，调用方负责在管理器锁外等待退出；
    /// 没有运行中的实例时返回 StopStart::Idle，文件重命名/替换可以继续。
    pub(crate) fn begin_stop(&mut self, name: &str) -> Result<StopStart, String> {
        let Some(mut handle) = self.handles.remove(name) else {
            // 从未加载成功的插件没有线程要停，只清掉旧的失败记录。
            self.clear_load_failure(name);
            return Ok(StopStart::Idle(format!("插件 {name} 未在运行，无需卸载")));
        };

        if !handle.active {
            if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
                info.active = false;
            }
            return Ok(StopStart::Idle(format!("插件 {name} 已经是禁用状态")));
        }

        info!("正在禁用插件: {name}");

        // 取消所有订阅（会立即唤醒阻塞的 wait_pop）
        handle.unsubscribe_all();
        handle.active = false;
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.active = false;
        }

        // 立刻重建分发列表：等待线程退出时不再向它投递消息，也不占用后面的优先级名额。
        update_dispatch_list(self.get_dispatch_list());

        Ok(StopStart::Waiting(handle))
    }

    /// 启用插件（运行时热加载）
    ///
    /// 1. 加载 DLL
    /// 2. 创建 subscriber
    /// 3. spawn plugin_main 线程
    /// 4. 注册 PluginHandle 和 PluginInfo
    /// 5. 更新分发列表
    pub async fn enable_plugin(
        &mut self,
        name: &str,
        path: &Path,
        config_entries: &[crate::config::PluginEntry],
    ) -> Result<String, String> {
        // 检查是否已有同名且 active 的插件
        if self.handles.get(name).is_some_and(|handle| handle.active) {
            return Err(format!("插件 {name} 已经在运行中"));
        }

        // 移除 inactive 的旧句柄（释放 Runtime）
        if let Some(old) = self.handles.remove(name) {
            if old.active {
                // 不应该到这里，但以防万一
                return Err(format!("插件 {name} 仍在运行中"));
            }
            info!("已移除插件 {} 的旧句柄", name);
        }

        // 也移除旧的 PluginInfo
        self.plugin_infos.retain(|p| p.name != name);

        // 加载插件：成功即清除旧的失败原因，失败则把原因记成宿主状态
        let next_id = self.plugin_infos.len();
        let (mut info, mut handle) = match load_single_plugin(path, next_id) {
            Ok(loaded) => {
                self.clear_load_failure(name);
                loaded
            }
            Err(failure) => {
                let message = failure.message();
                self.record_load_failure(failure);
                return Err(format!("加载插件 {name} 失败: {message}"));
            }
        };

        // 从配置中应用 priority/block_enabled
        if let Some(entry) = config_entries.iter().find(|e| e.name == name) {
            info.priority = entry.priority;
            info.block_enabled = entry.block_enabled;
            handle.priority = entry.priority;
            handle.block_enabled = entry.block_enabled;
        }

        // 注册
        self.register_plugin(info);
        self.register_handle(handle);

        // 更新分发列表
        let entries = self.get_dispatch_list();
        update_dispatch_list(entries);

        info!("插件 {} 已启用并加载", name);
        Ok(format!("插件 {name} 已启用并加载"))
    }

    /// 解析重载目标路径：运行句柄 → 插件信息 → 加载失败记录 → 插件目录扫描。
    fn resolve_reload_path(&self, name: &str, plugin_dir: &Path) -> Option<PathBuf> {
        self.handles
            .get(name)
            .map(|handle| handle.path.clone())
            .or_else(|| {
                self.plugin_infos
                    .iter()
                    .find(|info| info.name == name)
                    .and_then(|info| info.path.as_ref().map(PathBuf::from))
            })
            .or_else(|| {
                self.load_failure_of(name)
                    .map(|failure| failure.path.clone())
            })
            .or_else(|| super::loader::find_plugin_file(plugin_dir, name, false))
    }

    /// 热重载阶段一：解析目标路径并摘出运行中的句柄。
    ///
    /// 与 begin_stop 一样只做管理器锁内的状态变更；调用方在锁外等待句柄退出后，
    /// 再重新加锁调用 enable_plugin。返回的路径已按「运行句柄 → 插件信息 →
    /// 加载失败记录 → 插件目录」的顺序解析完成。
    pub(crate) fn detach_for_reload(
        &mut self,
        name: &str,
        plugin_dir: &Path,
    ) -> Result<(PathBuf, Option<PluginHandle>), String> {
        let path = self
            .resolve_reload_path(name, plugin_dir)
            .ok_or_else(|| format!("插件 {name} 不存在，无法获取路径"))?;

        let handle = if self.handles.get(name).is_some_and(|handle| handle.active) {
            match self.begin_stop(name)? {
                StopStart::Waiting(handle) => Some(handle),
                StopStart::Idle(_) => None,
            }
        } else {
            // 已经不运行的旧句柄直接释放，等 enable_plugin 重新加载时再创建新句柄。
            self.handles.remove(name);
            None
        };

        self.plugin_infos.retain(|p| p.name != name);
        Ok((path, handle))
    }

    /// 获取优先级分发列表（按优先级降序）
    pub fn get_dispatch_list(&self) -> Vec<DispatchEntry> {
        let mut entries: Vec<DispatchEntry> = self
            .handles
            .values()
            .filter(|h| h.active)
            .map(|h| DispatchEntry {
                name: h.name.clone(),
                priority: h.priority,
                block_enabled: h.block_enabled,
                message_sub_id: h.runtime.subscriber_ids().get("luo9_message").copied(),
                notice_sub_id: h.runtime.subscriber_ids().get("luo9_notice").copied(),
                meta_event_sub_id: h.runtime.subscriber_ids().get("luo9_meta_event").copied(),
                request_sub_id: h.runtime.subscriber_ids().get("luo9_request").copied(),
            })
            .collect();

        // 按优先级降序排序
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.priority));
        entries
    }

    /// 摘除已退出的插件，返回本轮被摘除的插件名
    ///
    /// 插件线程可能在宿主不知情的情况下结束：`plugin_main` 自己返回，或者嵌入式运行时的
    /// panic 被 `catch_unwind` 兜住后线程结束。此时它仍是分发列表里的活跃成员，消息会继续投进一个没人消费的
    /// 无界队列；如果它还开着 `block_enabled`，后面的插件就再也收不到消息。
    ///
    /// 这里做三件事：取消订阅、标记 inactive、重建分发列表。**句柄保留**——动态库与文件路径
    /// 都还要给「重载」用，删掉句柄会让恢复没有入口。
    pub fn reap_dead_plugins(&mut self) -> Vec<String> {
        let mut reaped = Vec::new();

        for handle in self.handles.values_mut() {
            if !handle.active || handle.is_alive() {
                continue;
            }

            handle.unsubscribe_all();
            handle.active = false;
            reaped.push(handle.name.clone());
        }

        if reaped.is_empty() {
            return reaped;
        }

        for name in &reaped {
            if let Some(info) = self.plugin_infos.iter_mut().find(|info| info.name == *name) {
                info.active = false;
            }
        }

        update_dispatch_list(self.get_dispatch_list());
        reaped
    }

    /// 更新插件优先级
    pub fn update_priority(&mut self, name: &str, priority: i32) -> Result<(), String> {
        if let Some(handle) = self.handles.get_mut(name) {
            handle.priority = priority;
        }
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.priority = priority;
            Ok(())
        } else {
            Err(format!("插件 {name} 不存在"))
        }
    }

    /// 更新插件阻断设置
    pub fn update_block(&mut self, name: &str, block_enabled: bool) -> Result<(), String> {
        if let Some(handle) = self.handles.get_mut(name) {
            handle.block_enabled = block_enabled;
        }
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.block_enabled = block_enabled;
            Ok(())
        } else {
            Err(format!("插件 {name} 不存在"))
        }
    }

    /// 更新插件消息统计
    pub fn update_message_stats(&mut self, name: &str, response_time_us: u64) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.stats.message_count += 1;
            info.stats.total_response_time_us += response_time_us;
            info.stats.last_response_time_us = response_time_us;
            info.stats.last_active = Some(std::time::Instant::now());
        }
    }

    /// 更新插件通知统计
    pub fn update_notice_stats(&mut self, name: &str, response_time_us: u64) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.stats.notice_count += 1;
            info.stats.total_response_time_us += response_time_us;
            info.stats.last_response_time_us = response_time_us;
            info.stats.last_active = Some(std::time::Instant::now());
        }
    }

    /// 更新插件元事件统计
    pub fn update_meta_event_stats(&mut self, name: &str, response_time_us: u64) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.stats.meta_event_count += 1;
            info.stats.total_response_time_us += response_time_us;
            info.stats.last_response_time_us = response_time_us;
            info.stats.last_active = Some(std::time::Instant::now());
        }
    }

    /// 更新插件错误统计
    pub fn update_error_stats(&mut self, name: &str) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.stats.error_count += 1;
        }
    }

    /// 更新插件请求统计
    pub fn update_request_stats(&mut self, name: &str, response_time_us: u64) {
        if let Some(info) = self.plugin_infos.iter_mut().find(|p| p.name == name) {
            info.stats.request_count += 1;
            info.stats.total_response_time_us += response_time_us;
            info.stats.last_response_time_us = response_time_us;
            info.stats.last_active = Some(std::time::Instant::now());
        }
    }

    /// 获取所有插件统计信息
    pub(crate) fn get_all_stats(&self) -> Vec<PluginStatsInfo> {
        self.plugin_infos
            .iter()
            .map(|p| {
                let total_count = p.stats.message_count
                    + p.stats.notice_count
                    + p.stats.meta_event_count
                    + p.stats.request_count;
                PluginStatsInfo {
                    name: p.name.clone(),
                    active: p.active,
                    message_count: p.stats.message_count,
                    notice_count: p.stats.notice_count,
                    meta_event_count: p.stats.meta_event_count,
                    request_count: p.stats.request_count,
                    avg_response_time_ms: if total_count > 0 {
                        p.stats.total_response_time_us as f64 / total_count as f64 / 1000.0
                    } else {
                        0.0
                    },
                    last_response_time_ms: p.stats.last_response_time_us as f64 / 1000.0,
                    error_count: p.stats.error_count,
                    last_active_secs: p.stats.last_active.map(|t| t.elapsed().as_secs()),
                }
            })
            .collect()
    }
}

/// 插件统计信息（用于 API 返回）
#[derive(Debug, Clone, Serialize)]
pub(crate) struct PluginStatsInfo {
    pub name: String,
    pub active: bool,
    pub message_count: u64,
    pub notice_count: u64,
    pub meta_event_count: u64,
    pub request_count: u64,
    pub avg_response_time_ms: f64,
    pub last_response_time_ms: f64,
    pub error_count: u64,
    pub last_active_secs: Option<u64>,
}

lazy_static::lazy_static! {
    pub static ref GLOBAL_PLUGIN_MANAGER: Mutex<PluginManager> = {
        Mutex::new(PluginManager::new())
    };
}

/// 初始化全局插件管理器
///
/// `config_entries` 为配置文件中的插件条目，用于覆盖默认的 priority/block_enabled。
pub async fn init_global_manager(
    infos: Vec<PluginInfo>,
    handles: Vec<PluginHandle>,
    failures: Vec<LoadFailure>,
    config_entries: &[crate::config::PluginEntry],
) {
    let mut manager = GLOBAL_PLUGIN_MANAGER.lock().await;
    failures
        .into_iter()
        .for_each(|failure| manager.record_load_failure(failure));

    infos
        .into_iter()
        .map(|mut info| {
            if let Some(entry) = config_entries.iter().find(|entry| entry.name == info.name) {
                info.priority = entry.priority;
                info.block_enabled = entry.block_enabled;
            }
            info
        })
        .for_each(|info| manager.register_plugin(info));

    handles
        .into_iter()
        .map(|mut handle| {
            if let Some(entry) = config_entries
                .iter()
                .find(|entry| entry.name == handle.name)
            {
                handle.priority = entry.priority;
                handle.block_enabled = entry.block_enabled;
            }
            handle
        })
        .for_each(|handle| manager.register_handle(handle));

    info!("全局插件管理器初始化完成");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::dispatch::DISPATCH_TEST_LOCK;
    use crate::plugin::runtime::PluginRuntime;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// 测试运行时：存活状态可由外部翻转，用来模拟「插件线程已经结束」
    struct FakeRuntime {
        alive: Arc<AtomicBool>,
        subscriber_ids: HashMap<String, usize>,
    }

    impl PluginRuntime for FakeRuntime {
        fn start(&mut self, subscriber_ids: HashMap<String, usize>) -> Result<(), String> {
            self.subscriber_ids = subscriber_ids;
            Ok(())
        }

        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }

        fn stop(&mut self, _timeout: Option<Duration>) -> Result<bool, String> {
            Ok(true)
        }

        fn subscriber_ids(&self) -> &HashMap<String, usize> {
            &self.subscriber_ids
        }
    }

    fn handle(name: &str, alive: Arc<AtomicBool>) -> PluginHandle {
        PluginHandle {
            name: name.to_string(),
            // 空订阅表：摘除时不会碰到进程级总线
            runtime: Box::new(FakeRuntime {
                alive,
                subscriber_ids: HashMap::new(),
            }),
            priority: 0,
            block_enabled: false,
            active: true,
            path: PathBuf::from(format!("{name}.dll")),
        }
    }

    fn info(name: &str) -> PluginInfo {
        PluginInfo {
            id: 0,
            name: name.to_string(),
            version: String::new(),
            enabled: true,
            path: Some(format!("{name}.dll")),
            priority: 0,
            block_enabled: false,
            active: true,
            stats: PluginStats::default(),
        }
    }

    /// 死插件：标记翻成 inactive、退出分发列表，且同一插件只报告一次
    #[test]
    fn reap_dead_plugin_leaves_dispatch_list_and_reports_once() {
        let _guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let alive = Arc::new(AtomicBool::new(true));
        let mut manager = PluginManager::new();
        manager.register_plugin(info("alpha"));
        manager.register_handle(handle("alpha", Arc::clone(&alive)));

        assert_eq!(manager.get_dispatch_list().len(), 1);
        assert!(
            manager.reap_dead_plugins().is_empty(),
            "线程还在跑时不该摘除"
        );

        alive.store(false, Ordering::SeqCst);
        assert_eq!(manager.reap_dead_plugins(), vec!["alpha".to_string()]);
        assert!(!manager.get_plugin_info("alpha").unwrap().active);
        assert!(
            manager.get_dispatch_list().is_empty(),
            "退出的插件不应继续留在分发列表"
        );
        assert!(manager.reap_dead_plugins().is_empty(), "同一插件只报告一次");
    }

    /// 一死一活：只摘死的那一个，活插件状态不动
    #[test]
    fn reap_only_touches_exited_plugins() {
        let _guard = DISPATCH_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let live = Arc::new(AtomicBool::new(true));
        let dead = Arc::new(AtomicBool::new(false));

        let mut manager = PluginManager::new();
        manager.register_plugin(info("alive"));
        manager.register_plugin(info("gone"));
        manager.register_handle(handle("alive", Arc::clone(&live)));
        manager.register_handle(handle("gone", dead));

        assert_eq!(manager.reap_dead_plugins(), vec!["gone".to_string()]);
        assert!(manager.get_plugin_info("alive").unwrap().active);
        assert!(!manager.get_plugin_info("gone").unwrap().active);

        let names: Vec<String> = manager
            .get_dispatch_list()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, vec!["alive".to_string()]);
    }

    /// 加载失败要能记录、覆盖与清除：WebUI 的「ⓘ 加载失败」直接读这三个入口
    #[test]
    fn load_failure_is_upserted_then_cleared() {
        use crate::plugin::loader::{LoadFailure, LoadFailureKind};

        let mut manager = PluginManager::new();
        manager.record_load_failure(LoadFailure::new(
            std::path::Path::new("plugins/echo.py"),
            LoadFailureKind::FeatureDisabled("python-plugin"),
        ));
        let first = manager.load_failure_of("echo").expect("应记录失败原因");
        assert_eq!(first.name, "echo");
        assert_eq!(first.message(), "当前构建未启用 python-plugin feature");

        // 同名新原因覆盖旧原因，不在列表里追加第二条
        manager.record_load_failure(LoadFailure::new(
            std::path::Path::new("plugins/echo.py"),
            LoadFailureKind::InitFailed("解释器启动失败".to_string()),
        ));
        assert_eq!(manager.load_failures.len(), 1);
        assert_eq!(
            manager.load_failure_of("echo").unwrap().message(),
            "运行时初始化失败: 解释器启动失败"
        );

        manager.clear_load_failure("echo");
        assert!(manager.load_failure_of("echo").is_none());
    }

    /// 加载失败记录和插件目录里的新文件都要能被重载定位
    #[test]
    fn reload_resolves_failed_or_unloaded_plugin_paths() {
        use crate::plugin::loader::{LoadFailure, LoadFailureKind};

        let mut manager = PluginManager::new();
        manager.record_load_failure(LoadFailure::new(
            Path::new("plugins/failed.py"),
            LoadFailureKind::FeatureDisabled("python-plugin"),
        ));
        assert_eq!(
            manager.resolve_reload_path("failed", Path::new("plugins")),
            Some(PathBuf::from("plugins/failed.py"))
        );

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "luo9_manager_reload_{}_{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fresh.jar"), b"x").unwrap();
        assert_eq!(
            manager.resolve_reload_path("fresh", &dir),
            Some(dir.join("fresh.jar"))
        );
        assert!(manager.resolve_reload_path("missing", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 从未加载成功的插件也要能禁用：没有线程要停，只清失败记录
    #[test]
    fn begin_stop_never_loaded_plugin_is_not_an_error() {
        use crate::plugin::loader::{LoadFailure, LoadFailureKind};

        let mut manager = PluginManager::new();
        manager.record_load_failure(LoadFailure::new(
            Path::new("plugins/echo.py"),
            LoadFailureKind::FeatureDisabled("python-plugin"),
        ));

        let StopStart::Idle(message) = manager
            .begin_stop("echo")
            .expect("从未加载的插件禁用不应报错")
        else {
            panic!("没有句柄时不应进入等待退出阶段");
        };
        assert!(message.contains("未在运行"));
        // 文件被禁用后 WebUI 应显示「已停止」，而不是继续挂着「加载失败」
        assert!(manager.load_failure_of("echo").is_none());
    }
}
