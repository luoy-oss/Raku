// src/plugin/task.rs
// luo9_task 总线接收 + 轻量 cron 调度器（6 字段，cron 解析见 task_cron.rs）

use chrono::{Datelike, Local, NaiveDateTime, Timelike};
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use super::bus;
use super::task_cron::{CronExpr, CronTime, local_timestamp};

// ── 调度任务 ───────────────────────────────────────────────────

/// 调度器里的一条任务。`cron` 是解析结果，`cron_raw` 保留插件原始写法用于展示。
struct ScheduledTask {
    name: String,
    cron: CronExpr,
    cron_raw: String,
    payload: String,
}

impl ScheduledTask {
    /// 发布一次 tick 事件；到期触发与手动触发共用这一条路径
    fn publish_tick(&self) {
        info!("[task] 定时任务触发: name={}", self.name);
        let event = serde_json::json!({
            "event": "tick",
            "task_name": self.name,
            "payload": self.payload,
        });
        if let Err(e) = bus::Bus::topic(bus::TOPIC_TASK).publish(&event.to_string()) {
            error!("[task] 发布事件失败: {:?}", e);
        }
    }
}

/// WebUI 的只读任务视图：不带解析后的 cron 结构
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskSnapshot {
    pub name: String,
    pub cron: String,
    pub payload: String,
    /// 下一次触发时间（Unix 秒，宿主本地时区）；未来搜索窗口内无匹配时为 None
    pub next_run: Option<u64>,
}

/// 调度器的任务表。写入者只有调度器线程（持写锁），其余模块只读快照。
#[derive(Default)]
struct TaskRegistry {
    tasks: Vec<ScheduledTask>,
}

impl TaskRegistry {
    /// 注册任务：任务名是主键，同名任务替换旧条目而不是追加，
    /// 否则插件重载后重新注册会让同一个任务被触发两次
    fn schedule(&mut self, task: ScheduledTask) -> bool {
        match self.tasks.iter_mut().find(|slot| slot.name == task.name) {
            Some(slot) => {
                *slot = task;
                false
            }
            None => {
                self.tasks.push(task);
                true
            }
        }
    }

    /// 取消任务，返回是否真的删掉了
    fn cancel(&mut self, name: &str) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|task| task.name != name);
        self.tasks.len() != before
    }

    fn find(&self, name: &str) -> Option<&ScheduledTask> {
        self.tasks.iter().find(|task| task.name == name)
    }

    /// 当前时刻到期的任务
    fn due(&self, time: &CronTime) -> Vec<&ScheduledTask> {
        self.tasks
            .iter()
            .filter(|task| task.cron.matches(time))
            .collect()
    }

    fn snapshot(&self, now: NaiveDateTime) -> Vec<TaskSnapshot> {
        self.tasks
            .iter()
            .map(|task| TaskSnapshot {
                name: task.name.clone(),
                cron: task.cron_raw.clone(),
                payload: task.payload.clone(),
                next_run: task.cron.next_after(now).and_then(local_timestamp),
            })
            .collect()
    }

    fn clear(&mut self) {
        self.tasks.clear();
    }
}

// ── 全局调度器 ──────────────────────────────────────────────────

/// 调度器命令：注册、取消、手动触发都回到调度器线程执行
enum TaskCommand {
    /// 三个变体都装箱，命令通道按固定的小指针传输，不受任务结构大小影响
    Schedule(Box<ScheduledTask>),
    Cancel(Box<str>),
    Trigger(Box<str>),
}

/// 命令通道：进程内重启会重建调度器，因此 sender 必须可替换
static TASK_COMMAND_TX: std::sync::OnceLock<std::sync::Mutex<mpsc::UnboundedSender<TaskCommand>>> =
    std::sync::OnceLock::new();

/// 任务表：进程内只有一份，重启时清空后由插件重新注册
static TASK_REGISTRY: std::sync::OnceLock<std::sync::RwLock<TaskRegistry>> =
    std::sync::OnceLock::new();

/// 取任务表；调度器尚未启动时为 None
fn registry() -> Option<&'static std::sync::RwLock<TaskRegistry>> {
    TASK_REGISTRY.get()
}

/// 向调度器投递命令
fn enqueue(command: TaskCommand) -> bool {
    let Some(channel) = TASK_COMMAND_TX.get() else {
        error!("[task] 调度器未初始化，命令被丢弃");
        return false;
    };
    let sender = match channel.lock() {
        Ok(sender) => sender,
        Err(poisoned) => poisoned.into_inner(),
    };
    match sender.send(command) {
        Ok(()) => true,
        Err(e) => {
            error!("[task] 发送命令到调度器失败: {}", e);
            false
        }
    }
}

fn start_scheduler() -> tokio::task::JoinHandle<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<TaskCommand>();

    // 重启时替换命令通道、清空上一轮任务，保证同一时刻只有一份任务表
    let channel = TASK_COMMAND_TX.get_or_init(|| std::sync::Mutex::new(tx.clone()));
    match channel.lock() {
        Ok(mut sender) => *sender = tx,
        Err(poisoned) => *poisoned.into_inner() = tx,
    }
    let task_table = TASK_REGISTRY.get_or_init(|| std::sync::RwLock::new(TaskRegistry::default()));
    match task_table.write() {
        Ok(mut tasks) => tasks.clear(),
        Err(poisoned) => poisoned.into_inner().clear(),
    }

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        info!("[task] cron 调度器已启动");

        loop {
            tokio::select! {
                Some(command) = rx.recv() => apply_command(command),
                // 每秒检查到期任务
                _ = interval.tick() => {
                    let now = chrono::Local::now();
                    let time = CronTime {
                        second: now.second(),
                        minute: now.minute(),
                        hour: now.hour(),
                        day: now.day(),
                        month: now.month(),
                        year: now.year(),
                    };
                    with_registry_read(|tasks| {
                        tasks.due(&time).into_iter().for_each(|task| task.publish_tick());
                    });
                }
            }
        }
    })
}

/// 在调度器线程里执行命令：任务表因此只有一个写入者
fn apply_command(command: TaskCommand) {
    let Some(task_table) = registry() else {
        error!("[task] 任务表未初始化，命令被丢弃");
        return;
    };
    let mut tasks = match task_table.write() {
        Ok(tasks) => tasks,
        Err(poisoned) => poisoned.into_inner(),
    };

    match command {
        TaskCommand::Schedule(task) => {
            let task = *task;
            let name = task.name.clone();
            let cron = task.cron_raw.clone();
            if tasks.schedule(task) {
                info!("[task] 添加定时任务: name={}, cron={}", name, cron);
            } else {
                info!("[task] 覆盖同名定时任务: name={}, cron={}", name, cron);
            }
        }
        TaskCommand::Cancel(name) => {
            if tasks.cancel(&name) {
                info!("[task] 已取消定时任务: name={}", name);
            } else {
                warn!("[task] 取消任务失败（未找到）: name={}", name);
            }
        }
        TaskCommand::Trigger(name) => match tasks.find(&name) {
            Some(task) => task.publish_tick(),
            None => warn!("[task] 手动触发失败（未找到）: name={}", name),
        },
    }
}

/// 只读访问任务表；锁中毒时继续用，观测性数据不该把调度拖停
fn with_registry_read<R>(visit: impl FnOnce(&TaskRegistry) -> R) -> Option<R> {
    let task_table = registry()?;
    let tasks = match task_table.read() {
        Ok(tasks) => tasks,
        Err(poisoned) => poisoned.into_inner(),
    };
    Some(visit(&tasks))
}

/// 当前调度器里的任务快照；调度器尚未启动时返回空列表
pub fn task_snapshots() -> Vec<TaskSnapshot> {
    let now = Local::now().naive_local();
    with_registry_read(|tasks| tasks.snapshot(now)).unwrap_or_default()
}

/// 手动触发一次任务；任务不存在时返回 false
pub fn trigger_task(name: &str) -> bool {
    if !task_exists(name) {
        return false;
    }
    enqueue(TaskCommand::Trigger(name.into()))
}

/// 取消任务；任务不存在时返回 false
pub fn cancel_task(name: &str) -> bool {
    if !task_exists(name) {
        return false;
    }
    enqueue(TaskCommand::Cancel(name.into()))
}

fn task_exists(name: &str) -> bool {
    with_registry_read(|tasks| tasks.find(name).is_some()).unwrap_or(false)
}

// ── 请求处理 ────────────────────────────────────────────────────

/// 启动 cron 调度器与 task 请求接收器，返回可被宿主停止的后台任务
pub fn start_task_receiver() -> (bus::TopicReceiver, tokio::task::JoinHandle<()>) {
    // 先启动调度器，再接收请求，避免请求先于调度器到达
    let scheduler = start_scheduler();
    let receiver = bus::TopicReceiver::start(bus::TOPIC_TASK_MISO, |payload| async move {
        handle_task(&payload);
    });
    (receiver, scheduler)
}

fn handle_task(json: &str) {
    let Ok(req) = serde_json::from_str::<serde_json::Value>(json) else {
        warn!("[task] JSON 解析失败: {}", json);
        return;
    };

    let action = req["action"].as_str().unwrap_or("unknown");
    match action {
        "schedule" => {
            let name = req["task_name"].as_str().unwrap_or("unnamed").to_string();
            let cron_raw = req["cron"].as_str().unwrap_or("").to_string();
            let payload = req["payload"].as_str().unwrap_or("").to_string();

            let Some(cron) = CronExpr::parse(&cron_raw) else {
                warn!("[task] 无效 cron 表达式: {}", cron_raw);
                return;
            };

            enqueue(TaskCommand::Schedule(Box::new(ScheduledTask {
                name,
                cron,
                cron_raw,
                payload,
            })));
        }
        "cancel" => {
            let name = req["task_name"].as_str().unwrap_or("").to_string();
            if name.is_empty() {
                warn!("[task] cancel 缺少 task_name");
                return;
            }
            enqueue(TaskCommand::Cancel(name.into()));
        }
        "tick" => {
            // 事件来自调度器，插件端处理，宿主忽略
        }
        _ => {
            debug!("[task] 未知 action: {}", action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, NaiveDate};

    /// 构造一条测试任务：cron 用「每秒」或「整分」两种表达式
    fn task(name: &str, cron: &str) -> ScheduledTask {
        ScheduledTask {
            name: name.to_string(),
            cron: CronExpr::parse(cron).expect("测试用 cron 表达式应可解析"),
            cron_raw: cron.to_string(),
            payload: format!("{}-payload", name),
        }
    }

    fn at(second: u32) -> CronTime {
        CronTime {
            second,
            minute: 30,
            hour: 9,
            day: 11,
            month: 12,
            year: 2026,
        }
    }

    fn naive_at(second: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 11)
            .unwrap()
            .and_hms_opt(9, 30, second)
            .unwrap()
    }

    fn cron_time(time: NaiveDateTime) -> CronTime {
        CronTime {
            second: time.second(),
            minute: time.minute(),
            hour: time.hour(),
            day: time.day(),
            month: time.month(),
            year: time.year(),
        }
    }

    /// 同名任务必须覆盖而不是追加，否则重载过的插件会收到两次 tick
    #[test]
    fn schedule_replaces_same_name() {
        let mut registry = TaskRegistry::default();
        assert!(registry.schedule(task("alpha", "* * * * * *")));
        assert!(registry.schedule(task("beta", "* * * * * *")));
        assert!(
            !registry.schedule(task("alpha", "0 * * * * *")),
            "同名任务应被覆盖，登记结果返回 false"
        );

        let snapshot = registry.snapshot(naive_at(0));
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].name, "alpha");
        assert_eq!(snapshot[0].cron, "0 * * * * *", "快照应反映覆盖后的 cron");
    }

    /// 取消按名字删除，重复取消返回 false
    #[test]
    fn cancel_removes_only_the_named_task() {
        let mut registry = TaskRegistry::default();
        registry.schedule(task("alpha", "* * * * * *"));
        registry.schedule(task("beta", "* * * * * *"));

        assert!(registry.cancel("alpha"));
        assert!(!registry.cancel("alpha"), "重复取消应返回 false");

        let snapshot = registry.snapshot(naive_at(0));
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].name, "beta");
    }

    /// 到期判定走 cron 解析结果，快照保持注册顺序
    #[test]
    fn due_matches_cron_in_registration_order() {
        let mut registry = TaskRegistry::default();
        registry.schedule(task("every_second", "* * * * * *"));
        registry.schedule(task("top_of_minute", "0 * * * * *"));

        let due_names = |registry: &TaskRegistry, time: &CronTime| -> Vec<String> {
            registry
                .due(time)
                .iter()
                .map(|task| task.name.clone())
                .collect()
        };

        assert_eq!(
            due_names(&registry, &at(0)),
            vec!["every_second", "top_of_minute"]
        );
        assert_eq!(due_names(&registry, &at(1)), vec!["every_second"]);
    }

    /// 下次触发从当前秒的下一秒开始找，跨分钟和跨天都要正确进位
    #[test]
    fn next_after_moves_past_current_second_and_rolls_over() {
        let from = NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(9, 30, 0)
            .unwrap();

        let every_second = CronExpr::parse("* * * * * *").unwrap();
        assert_eq!(
            every_second.next_after(from),
            Some(from + Duration::seconds(1))
        );

        let top_of_minute = CronExpr::parse("0 * * * * *").unwrap();
        let next = top_of_minute.next_after(from).unwrap();
        assert_eq!(
            next,
            NaiveDate::from_ymd_opt(2026, 12, 15)
                .unwrap()
                .and_hms_opt(9, 31, 0)
                .unwrap()
        );
        assert!(top_of_minute.matches(&cron_time(next)));

        let daily = CronExpr::parse("0 0 9 * * *").unwrap();
        let next = daily.next_after(from).unwrap();
        assert_eq!(
            next,
            NaiveDate::from_ymd_opt(2026, 12, 16)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap()
        );
        assert!(daily.matches(&cron_time(next)));
    }

    /// L、W、# 这类日期修饰符也要能算出下一次匹配
    #[test]
    fn next_after_supports_day_modifiers() {
        let from = NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap();

        let last_day = CronExpr::parse("0 0 0 L * *").unwrap();
        assert_eq!(
            last_day.next_after(from),
            Some(
                NaiveDate::from_ymd_opt(2026, 12, 31)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
            )
        );

        let last_friday = CronExpr::parse("0 0 0 * * 5L").unwrap();
        assert_eq!(
            last_friday.next_after(from),
            Some(
                NaiveDate::from_ymd_opt(2026, 12, 25)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
            )
        );

        let third_tuesday = CronExpr::parse("0 0 0 * * 2#3").unwrap();
        let from_first = NaiveDate::from_ymd_opt(2026, 12, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(
            third_tuesday.next_after(from_first),
            Some(
                NaiveDate::from_ymd_opt(2026, 12, 15)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
            )
        );

        let nearest_weekday = CronExpr::parse("0 0 0 15W * *").unwrap();
        let from_august = NaiveDate::from_ymd_opt(2026, 8, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert_eq!(
            nearest_weekday.next_after(from_august),
            Some(
                NaiveDate::from_ymd_opt(2026, 8, 14)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
            )
        );
    }

    /// 非法字段在解析阶段就拒绝，不可能日期仍返回 None
    #[test]
    fn invalid_fields_are_rejected_and_unmatchable_dates_return_none() {
        let from = NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let impossible_day = CronExpr::parse("0 0 0 30 2 *").unwrap();
        assert_eq!(impossible_day.next_after(from), None);

        for invalid in [
            "60 * * * * *",
            "* 60 * * * *",
            "* * 24 * * *",
            "*/0 * * * * *",
            "5-2 * * * * *",
            "0 0 0 0 * *",
            "0 0 0 32 * *",
            "0 0 0 * 0 *",
            "0 0 0 * 13 *",
            "0 0 0 * * 8",
            "0 0 0 * * 5L6",
            "0 0 0 * * 2#6",
        ] {
            assert!(
                CronExpr::parse(invalid).is_none(),
                "应拒绝非法表达式: {invalid}"
            );
        }
    }

    /// 范围步长与月份/星期名称范围要真正支持
    #[test]
    fn range_step_and_named_ranges_parse_and_match() {
        let stepped_second = CronExpr::parse("*/15 * * * * *").unwrap();
        assert!(stepped_second.matches(&at(0)));
        assert!(stepped_second.matches(&at(15)));
        assert!(stepped_second.matches(&at(45)));
        assert!(!stepped_second.matches(&at(1)));

        let stepped_range = CronExpr::parse("0 0 0 1-10/2 * *").unwrap();
        assert!(stepped_range.matches(&CronTime {
            second: 0,
            minute: 0,
            hour: 0,
            day: 1,
            month: 12,
            year: 2026,
        }));
        assert!(!stepped_range.matches(&CronTime {
            second: 0,
            minute: 0,
            hour: 0,
            day: 2,
            month: 12,
            year: 2026,
        }));
        assert!(stepped_range.matches(&CronTime {
            second: 0,
            minute: 0,
            hour: 0,
            day: 9,
            month: 12,
            year: 2026,
        }));

        let named = CronExpr::parse("0 0 0 * JAN-MAR MON-FRI").unwrap();
        let monday_in_march = cron_time(
            NaiveDate::from_ymd_opt(2026, 3, 2)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        let saturday_in_march = cron_time(
            NaiveDate::from_ymd_opt(2026, 3, 7)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        let monday_in_april = cron_time(
            NaiveDate::from_ymd_opt(2026, 4, 6)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        assert!(named.matches(&monday_in_march));
        assert!(!named.matches(&saturday_in_march));
        assert!(!named.matches(&monday_in_april));
    }

    /// 日与周都受限时按标准 cron 取并集；? 字段被忽略
    #[test]
    fn day_and_weekday_combine_by_or_unless_one_is_wildcard() {
        let either = CronExpr::parse("0 0 0 15 * 1").unwrap();
        let tuesday_15 = cron_time(
            NaiveDate::from_ymd_opt(2026, 12, 15)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        let monday_14 = cron_time(
            NaiveDate::from_ymd_opt(2026, 12, 14)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        let wednesday_16 = cron_time(
            NaiveDate::from_ymd_opt(2026, 12, 16)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
        assert!(either.matches(&tuesday_15));
        assert!(either.matches(&monday_14));
        assert!(!either.matches(&wednesday_16));

        let day_only = CronExpr::parse("0 0 0 15 * ?").unwrap();
        assert!(day_only.matches(&tuesday_15));
        assert!(!day_only.matches(&monday_14));

        let weekday_only = CronExpr::parse("0 0 0 ? * 1").unwrap();
        assert!(weekday_only.matches(&monday_14));
        assert!(!weekday_only.matches(&tuesday_15));
    }

    /// 任务快照要把下一次触发时间一并暴露给 WebUI
    #[test]
    fn snapshot_exposes_next_run_timestamp() {
        let mut registry = TaskRegistry::default();
        registry.schedule(task("daily", "0 0 9 * * *"));
        let now = NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(9, 30, 0)
            .unwrap();
        let expected = local_timestamp(
            NaiveDate::from_ymd_opt(2026, 12, 16)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap(),
        );
        let snapshot = registry.snapshot(now);
        assert_eq!(snapshot[0].next_run, expected);
        assert!(snapshot[0].next_run.is_some());
    }
}
