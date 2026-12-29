// src/plugin/task_cron.rs
// 定时任务的 cron 解析与下次触发时间计算（6 字段，支持 ? L W #）

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use std::collections::HashSet;
use tracing::warn;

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
    fn is_any(&self) -> bool {
        matches!(self, FieldSet::Any)
    }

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
            last_day_of_month: days_in_month(date.year(), date.month()),
        }
    }
}

/// 下次触发时间的最大搜索天数：覆盖 2100 年非闰年造成的 8 年闰日空档
const MAX_SEARCH_DAYS: u32 = 366 * 9;

pub(super) struct CronTime {
    pub(super) second: u32,
    pub(super) minute: u32,
    pub(super) hour: u32,
    pub(super) day: u32,
    pub(super) month: u32,
    pub(super) year: i32,
}

// ── Cron 表达式解析 ────────────────────────────────────────────

pub(super) struct CronExpr {
    seconds: FieldSet,
    minutes: FieldSet,
    hours: FieldSet,
    days: FieldSet,
    months: HashSet<u32>,
    weekdays: FieldSet,
}

impl CronExpr {
    pub(super) fn parse(expr: &str) -> Option<Self> {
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

    pub(super) fn matches(&self, time: &CronTime) -> bool {
        let Some(date) = NaiveDate::from_ymd_opt(time.year, time.month, time.day) else {
            return false;
        };
        let ctx = MatchContext::for_date(date);
        self.months.contains(&time.month)
            && self.date_matches(date, &ctx)
            && self.time_matches(time.hour, time.minute, time.second, &ctx)
    }

    /// 从 `from` 之后（严格晚于当前秒）找下一次匹配的本地时间
    pub(super) fn next_after(&self, from: NaiveDateTime) -> Option<NaiveDateTime> {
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
        let weekday = normalize_weekday(date.weekday().num_days_from_sunday());
        // 通配字段被忽略；日与周都受限时按标准 cron 语义取并集
        match (self.days.is_any(), self.weekdays.is_any()) {
            (true, true) => true,
            (true, false) => self.weekdays.matches(weekday, ctx),
            (false, true) => self.days.matches(date.day(), ctx),
            (false, false) => {
                self.days.matches(date.day(), ctx) || self.weekdays.matches(weekday, ctx)
            }
        }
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

// ── 字段解析 ──────────────────────────────────────────────────

const MONTH_NAMES: &[(&str, &str)] = &[
    ("JAN", "1"),
    ("FEB", "2"),
    ("MAR", "3"),
    ("APR", "4"),
    ("MAY", "5"),
    ("JUN", "6"),
    ("JUL", "7"),
    ("AUG", "8"),
    ("SEP", "9"),
    ("OCT", "10"),
    ("NOV", "11"),
    ("DEC", "12"),
];

const WEEKDAY_NAMES: &[(&str, &str)] = &[
    ("SUN", "0"),
    ("MON", "1"),
    ("TUE", "2"),
    ("WED", "3"),
    ("THU", "4"),
    ("FRI", "5"),
    ("SAT", "6"),
];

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

/// 解析列表中的一段：支持 `a`、`a-b`、`*`、`a/step`、`a-b/step`、`*/step`，并校验边界。
fn parse_range_part(part: &str, min: u32, max: u32, set: &mut HashSet<u32>) -> Option<()> {
    if part.is_empty() {
        return None;
    }
    let (range, step) = match part.split_once('/') {
        Some((range, step_str)) => {
            let step: u32 = step_str.parse().ok()?;
            if step == 0 {
                return None;
            }
            (range, Some(step))
        }
        None => (part, None),
    };
    let (start, end) = if range == "*" {
        (min, max)
    } else if let Some((left, right)) = range.split_once('-') {
        if right.contains('-') {
            return None;
        }
        let start: u32 = left.parse().ok()?;
        let end: u32 = right.parse().ok()?;
        if start > end {
            return None;
        }
        (start, end)
    } else {
        let value: u32 = range.parse().ok()?;
        match step {
            Some(_) => (value, max),
            None => {
                if value < min || value > max {
                    return None;
                }
                set.insert(value);
                return Some(());
            }
        }
    };
    if start < min || end > max {
        return None;
    }
    let stride = step.unwrap_or(1);
    let mut value = start;
    while value <= end {
        set.insert(value);
        let Some(next) = value.checked_add(stride) else {
            break;
        };
        if next > end {
            break;
        }
        value = next;
    }
    Some(())
}

fn parse_day_field(field: &str) -> Option<FieldSet> {
    if field == "*" || field == "?" {
        return Some(FieldSet::Any);
    }
    if field == "L" {
        return Some(FieldSet::LastDay);
    }
    if let Some(day_str) = field.strip_suffix('W') {
        let day: u32 = day_str.parse().ok()?;
        if !(1..=31).contains(&day) {
            return None;
        }
        return Some(FieldSet::NearestWeekday(day));
    }
    let mut set = HashSet::new();
    field
        .split(',')
        .try_for_each(|part| parse_range_part(part, 1, 31, &mut set))?;
    Some(FieldSet::Values(set))
}

fn parse_month_field(field: &str) -> Option<HashSet<u32>> {
    if field == "*" || field == "?" {
        return Some((1..=12).collect());
    }
    let mut set = HashSet::new();
    field.split(',').try_for_each(|part| {
        let normalized = normalize_tokens(part, MONTH_NAMES);
        parse_range_part(&normalized, 1, 12, &mut set)
    })?;
    Some(set)
}

fn normalize_name(raw: &str, table: &[(&str, &str)]) -> String {
    let upper = raw.to_uppercase();
    table
        .iter()
        .find(|(name, _)| *name == upper)
        .map(|(_, value)| (*value).to_string())
        .unwrap_or_else(|| raw.to_string())
}

/// 归一化片段里的月份/星期名称，保留 `-` 与 `/` 分隔符，让范围、列表与步长共用解析器。
fn normalize_tokens(part: &str, table: &[(&str, &str)]) -> String {
    let mut normalized = String::with_capacity(part.len());
    for segment in part.split_inclusive(['-', '/']) {
        let separator = segment.chars().last().filter(|c| *c == '-' || *c == '/');
        if let Some(sep) = separator {
            let token = &segment[..segment.len() - sep.len_utf8()];
            normalized.push_str(&normalize_name(token, table));
            normalized.push(sep);
        } else {
            normalized.push_str(&normalize_name(segment, table));
        }
    }
    normalized
}

fn parse_weekday_token(raw: &str) -> Option<u32> {
    let normalized = normalize_name(raw, WEEKDAY_NAMES);
    let weekday: u32 = normalized.parse().ok()?;
    (weekday <= 7).then_some(weekday)
}

fn parse_weekday_field(field: &str) -> Option<FieldSet> {
    if field == "?" {
        return Some(FieldSet::Any);
    }
    if let Some((wd_str, n_str)) = field.split_once('#') {
        let weekday = parse_weekday_token(wd_str)?;
        let n: u32 = n_str.parse().ok()?;
        if !(1..=5).contains(&n) {
            return None;
        }
        return Some(FieldSet::NthWeekday { weekday, n });
    }
    if let Some(wd_str) = field.strip_suffix('L') {
        let weekday = parse_weekday_token(wd_str)?;
        return Some(FieldSet::LastWeekday(weekday));
    }
    parse_std_weekday_field(field)
}

fn parse_std_weekday_field(field: &str) -> Option<FieldSet> {
    if field == "*" {
        return Some(FieldSet::Any);
    }
    let mut set = HashSet::new();
    field.split(',').try_for_each(|part| {
        let normalized = normalize_tokens(part, WEEKDAY_NAMES);
        parse_range_part(&normalized, 0, 7, &mut set)
    })?;
    // 0 与 7 都表示周日，统一成 date_matches 使用的 7 口径
    Some(FieldSet::Values(
        set.into_iter().map(normalize_weekday).collect(),
    ))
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

/// chrono 的 0=周日统一映射成 7，与 cron 周字段的 1-7 口径一致
fn normalize_weekday(weekday: u32) -> u32 {
    if weekday == 0 { 7 } else { weekday }
}

/// 当月最后一个 weekday（0=Sun..7=Sun）
fn last_weekday_of_month(year: i32, month: u32, weekday: u32) -> Option<u32> {
    let last = days_in_month(year, month);
    let date = NaiveDate::from_ymd_opt(year, month, last)?;
    let wd = date.weekday().num_days_from_sunday();
    let wd = normalize_weekday(wd);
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
        }
        6 => {
            if day > 1 {
                Some(day - 1)
            } else {
                Some(day + 2)
            }
        }
        _ => Some(day),
    }
}

/// 当月第 n 个 weekday
fn nth_weekday(year: i32, month: u32, weekday: u32, n: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let first_wd = first.weekday().num_days_from_sunday();
    let first_wd = normalize_weekday(first_wd);
    let offset = (weekday as i32 - first_wd as i32 + 7) % 7;
    let day = 1 + offset as u32 + (n - 1) * 7;
    if day <= days_in_month(year, month) {
        Some(day)
    } else {
        None
    }
}

// ── 下次触发时间换算 ──────────────────────────────────────────

/// 本地时间转 Unix 时间戳；夏令时歧义取较早时刻，不存在的本地时刻返回 None
pub(super) fn local_timestamp(time: NaiveDateTime) -> Option<u64> {
    let datetime = time.and_local_timezone(Local).earliest()?;
    u64::try_from(datetime.timestamp()).ok()
}
