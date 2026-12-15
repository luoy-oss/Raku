// src/plugin/task.rs
// luo9_task 总线接收 + 轻量 cron 调度器（6 字段，支持 ? L W #）

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use std::collections::HashSet;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use super::bus;

// ── Cron 字段类型 ──────────────────────────────────────────────

enum FieldSet {
    Any,                                 // * 或 ?
    Values(HashSet<u32>),                // 具体值集合
    LastDay,                             // L（当月最后一天）
    LastWeekday(u32),                    // 5L（当月最后一个周五）
    NearestWeekday(u32),                 // 15W（离 15 号最近的工作日）
    NthWeekday { weekday: u32, n: u32 }, // 2#3（当月第 3 个周一）
}

impl FieldSet {
    fn matches(&self, value: u32, ctx: &MatchContext) -> bool {
        match self {
            FieldSet::Any => true,
            FieldSet::Values(set) => set.contains(&value),
            FieldSet::LastDay => value == ctx.last_day_of_month,
            FieldSet::LastWeekday(w) => {
                last_weekday_of_month(ctx.year, ctx.month, *w) == Some(ctx.day)
                    && normalize_weekday(*w) == value
            }
            FieldSet::NearestWeekday(day) => {
                nearest_weekday(ctx.year, ctx.month, *day) == Some(value)
            }
            FieldSet::NthWeekday { weekday, n } => {
                nth_weekday(ctx.year, ctx.month, *weekday, *n) == Some(ctx.day)
                    && normalize_weekday(*weekday) == value
            }
        }
    }
}

struct MatchContext {
    year: i32,
    month: u32,
    day: u32,
    last_day_of_month: u32,
}

impl MatchContext {
    fn for_date(date: NaiveDate) -> Self {
        Self {
            year: date.year(),
            month: date.month(),
            day: date.day(),
            last_day_of_month: last_day_of_month(date.year(), date.month()),
        }
    }
}

/// 下次触发时间的最大搜索天数：覆盖 2100 年非闰年造成的 8 年闰日空档
const MAX_SEARCH_DAYS: u32 = 366 * 9;

struct CronTime {
    second: u32,
    minute: u32,
    hour: u32,
    day: u32,
    month: u32,
    year: i32,
}

// ── Cron 表达式解析 ────────────────────────────────────────────

struct CronExpr {
    seconds: FieldSet,
    minutes: FieldSet,
    hours: FieldSet,
    days: FieldSet,
    months: HashSet<u32>,
    weekdays: FieldSet,
}

impl CronExpr {
    fn parse(expr: &str) -> Option<Self> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 6 {
            warn!(
                "[task] cron 表达式需要 6 个字段（秒 分 时 日 月 周），实际 {} 个: {}",
                fields.len(),
                expr
            );
            return None;
        }
        Some(Self {
            seconds: parse_std_field(fields[0], 0, 59)?,
            minutes: parse_std_field(fields[1], 0, 59)?,
            hours: parse_std_field(fields[2], 0, 23)?,
            days: parse_day_field(fields[3])?,
            months: parse_month_field(fields[4])?,
            weekdays: parse_weekday_field(fields[5])?,
        })
    }

    fn matches(&self, time: &CronTime) -> bool {
        let Some(date) = NaiveDate::from_ymd_opt(time.year, time.month, time.day) else {
            return false;
        };
        let ctx = MatchContext::for_date(date);
        self.months.contains(&time.month)
            && self.date_matches(date, &ctx)
            && self.time_matches(time.hour, time.minute, time.second, &ctx)
    }

    /// 从 `from` 之后（严格晚于当前秒）找下一次匹配的本地时间
    fn next_after(&self, from: NaiveDateTime) -> Option<NaiveDateTime> {
        let start = from + Duration::seconds(1);
        let start_date = start.date();
        let start_hms = (start.hour(), start.minute(), start.second());
        // 时间字段本身就不可能匹配时直接返回，避免逐日空转
        self.first_matching_time(&MatchContext::for_date(start_date), 0, 0, 0)?;

        let mut date = start_date;
        for _ in 0..MAX_SEARCH_DAYS {
            if self.months.contains(&date.month()) {
                let ctx = MatchContext::for_date(date);
                if self.date_matches(date, &ctx) {
                    let (hour, minute, second) = if date == start_date {
                        start_hms
                    } else {
                        (0, 0, 0)
                    };
                    if let Some(time) = self.first_matching_time(&ctx, hour, minute, second) {
                        return Some(date.and_time(time));
                    }
                }
            }
            date = date.succ_opt()?;
        }
        None
    }

    fn date_matches(&self, date: NaiveDate, ctx: &MatchContext) -> bool {
        // 日和周的互斥规则：任一为 ? 则跳过该字段
        let weekday = normalize_weekday(date.weekday().num_days_from_sunday());
        self.days.matches(date.day(), ctx) && self.weekdays.matches(weekday, ctx)
    }

    fn time_matches(&self, hour: u32, minute: u32, second: u32, ctx: &MatchContext) -> bool {
        self.seconds.matches(second, ctx)
            && self.minutes.matches(minute, ctx)
            && self.hours.matches(hour, ctx)
    }

    /// 在指定日期内找不早于 `(hour, minute, second)` 的最早匹配时刻
    fn first_matching_time(
        &self,
        ctx: &MatchContext,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Option<NaiveTime> {
        for h in hour..=23 {
            if !self.hours.matches(h, ctx) {
                continue;
            }
            let minute_start = if h == hour { minute } else { 0 };
            for m in minute_start..=59 {
                if !self.minutes.matches(m, ctx) {
                    continue;
                }
                let second_start = if h == hour && m == minute { second } else { 0 };
                for s in second_start..=59 {
                    if self.seconds.matches(s, ctx) {
                        return NaiveTime::from_hms_opt(h, m, s);
                    }
                }
            }
        }
        None
    }
}

// ── 标准字段解析（秒、分、时）────────────────────────────────

fn parse_std_field(field: &str, min: u32, max: u32) -> Option<FieldSet> {
    if field == "*" || field == "?" {
        return Some(FieldSet::Any);
    }
    let mut set = HashSet::new();
    field
        .split(',')
        .try_for_each(|part| parse_range_part(part, min, max, &mut set))?;
    Some(FieldSet::Values(set))
}

fn parse_range_part(part: &str, min: u32, max: u32, set: &mut HashSet<u32>) -> Option<()> {
    if let Some((base, step_str)) = part.split_once('/') {
        let step: u32 = step_str.parse().ok()?;
        if step == 0 {
            return None;
        }
        let start = if base == "*" || base.is_empty() {
            min
        } else {
            base.parse().ok()?
        };
        let mut v = start;
        while v <= max {
            set.insert(v);
            v += step;
        }
    } else if part == "*" {
        set.extend(min..=max);
    } else if let Some((a, b)) = part.split_once('-') {
        let a: u32 = a.parse().ok()?;
        let b: u32 = b.parse().ok()?;
        set.extend(a..=b);
    } else {
        set.insert(part.parse().ok()?);
    }
    Some(())
}

// ── 日字段解析（支持 ? L W）──────────────────────────────────

fn parse_day_field(field: &str) -> Option<FieldSet> {
    if field == "?" {
        return Some(FieldSet::Any);
    }
    if field == "L" {
        return Some(FieldSet::LastDay);
    }
    // 检查 W 修饰符
    if let Some(day_str) = field.strip_suffix('W') {
        let day: u32 = day_str.parse().ok()?;
        if !(1..=31).contains(&day) {
            return None;
        }
        return Some(FieldSet::NearestWeekday(day));
    }
    parse_std_field(field, 1, 31)
}

// ── 月字段解析（支持月份名）──────────────────────────────────

fn parse_month_field(field: &str) -> Option<HashSet<u32>> {
    if field == "*" || field == "?" {
        return Some((1..=12).collect());
    }
    let mut set = HashSet::new();
    field.split(',').try_for_each(|part| {
        let normalized = normalize_month_name(part);
        parse_range_part(&normalized, 1, 12, &mut set)
    })?;
    Some(set)
}

fn normalize_month_name(s: &str) -> String {
    match s.to_uppercase().as_str() {
        "JAN" => "1",
        "FEB" => "2",
        "MAR" => "3",
        "APR" => "4",
        "MAY" => "5",
        "JUN" => "6",
        "JUL" => "7",
        "AUG" => "8",
        "SEP" => "9",
        "OCT" => "10",
        "NOV" => "11",
        "DEC" => "12",
        _ => return s.to_string(),
    }
    .to_string()
}

// ── 周字段解析（支持 ? L # 星期名）────────────────────────────

fn parse_weekday_field(field: &str) -> Option<FieldSet> {
    if field == "?" {
        return Some(FieldSet::Any);
    }
    // 检查 # 修饰符: 2#3 = 当月第 3 个周一
    if let Some((wd_str, n_str)) = field.split_once('#') {
        let weekday = normalize_weekday_name(wd_str).parse().ok()?;
        let n: u32 = n_str.parse().ok()?;
        if weekday > 7 || !(1..=5).contains(&n) {
            return None;
        }
        return Some(FieldSet::NthWeekday { weekday, n });
    }
    // 检查 L 修饰符: 5L = 当月最后一个周五
    if let Some(wd_str) = field.strip_suffix('L') {
        let weekday = normalize_weekday_name(wd_str).parse().ok()?;
        if weekday > 7 {
            return None;
        }
        return Some(FieldSet::LastWeekday(weekday));
    }
    // 普通值
    parse_std_weekday_field(field)
}

fn parse_std_weekday_field(field: &str) -> Option<FieldSet> {
    if field == "*" {
        return Some(FieldSet::Any);
    }
    let mut set = HashSet::new();
    field.split(',').try_for_each(|part| {
        if let Some((a, b)) = part.split_once('-') {
            let a = normalize_weekday_name(a).parse::<u32>().ok()?;
            let b = normalize_weekday_name(b).parse::<u32>().ok()?;
            set.extend(a..=b);
        } else if let Some((base, step_str)) = part.split_once('/') {
            let step: u32 = step_str.parse().ok()?;
            if step == 0 {
                return None;
            }
            let start = if base == "*" {
                0
            } else {
                normalize_weekday_name(base).parse().ok()?
            };
            let mut v = start;
            while v <= 7 {
                set.insert(v);
                v += step;
            }
        } else {
            set.insert(normalize_weekday_name(part).parse().ok()?);
        }
        Some(())
    })?;
    Some(FieldSet::Values(set))
}

fn normalize_weekday_name(s: &str) -> String {
    match s.to_uppercase().as_str() {
        "SUN" => "0",
        "MON" => "1",
        "TUE" => "2",
        "WED" => "3",
        "THU" => "4",
        "FRI" => "5",
        "SAT" => "6",
        _ => return s.to_string(),
    }
    .to_string()
}

// ── 日期计算辅助函数 ──────────────────────────────────────────

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn last_day_of_month(year: i32, month: u32) -> u32 {
    days_in_month(year, month)
}

/// chrono 的 0=周日统一映射成 7，与 cron 周字段的 1-7 口径一致
fn normalize_weekday(weekday: u32) -> u32 {
    if weekday == 0 { 7 } else { weekday }
}

/// 当月最后一个 weekday（0=Sun..7=Sun）
fn last_weekday_of_month(year: i32, month: u32, weekday: u32) -> Option<u32> {
    let last = days_in_month(year, month);
    let date = NaiveDate::from_ymd_opt(year, month, last)?;
    let wd = date.weekday().num_days_from_sunday();
    let wd = if wd == 0 { 7 } else { wd }; // 0=Sun → 7
    let diff = (wd as i32 - weekday as i32 + 7) % 7;
    last.checked_sub(diff as u32)
}

/// 离指定日期最近的工作日（不跨月）
fn nearest_weekday(year: i32, month: u32, day: u32) -> Option<u32> {
    let dim = days_in_month(year, month);
    let day = day.min(dim);
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let wd = date.weekday().num_days_from_sunday();
    match wd {
        0 => {
            if day < dim {
                Some(day + 1)
            } else {
                Some(day - 2)
            }
        } // Sun → Mon (or Fri if month end)
        6 => {
            if day > 1 {
                Some(day - 1)
            } else {
                Some(day + 2)
            }
        } // Sat → Fri (or Mon if month start)
        _ => Some(day),
    }
}

/// 当月第 n 个 weekday
fn nth_weekday(year: i32, month: u32, weekday: u32, n: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let first_wd = first.weekday().num_days_from_sunday();
    let first_wd = if first_wd == 0 { 7 } else { first_wd };
    let offset = (weekday as i32 - first_wd as i32 + 7) % 7;
    let day = 1 + offset as u32 + (n - 1) * 7;
    if day <= days_in_month(year, month) {
        Some(day)
    } else {
        None
    }
}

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

/// 本地时间转 Unix 时间戳；夏令时歧义取较早时刻，不存在的本地时刻返回 None
fn local_timestamp(time: NaiveDateTime) -> Option<u64> {
    let datetime = time.and_local_timezone(Local).earliest()?;
    u64::try_from(datetime.timestamp()).ok()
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

pub fn start_scheduler() -> tokio::task::JoinHandle<()> {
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
    debug!("[task] 收到消息: {}", json);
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

    /// 不可能日期与越界时间字段不能拖垮搜索，应返回 None
    #[test]
    fn next_after_returns_none_for_unmatchable_expressions() {
        let from = NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let impossible_day = CronExpr::parse("0 0 0 30 2 *").unwrap();
        assert_eq!(impossible_day.next_after(from), None);

        let invalid_time = CronExpr::parse("60 * * * * *").unwrap();
        assert_eq!(invalid_time.next_after(from), None);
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
