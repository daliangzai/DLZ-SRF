//! 本地输入统计：每天打了多少字、上屏多少次、用了多久。
//!
//! 存在 `stats.tsv` 里，纯文本，一天一行。刻意不引数据库：这张表最多几百行，
//! 打开就是一次 `read_to_string`，用户想手改、想删、想拿 Excel 看都行。
//!
//! 数据不出本机。TIP 每上屏一次发一条消息，引擎累加并定时落盘；
//! `srf stats` 和设置界面读同一个文件。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

const HEADER: &str = "# srf-stats v1";
/// 最多留两年。再往前翻对用户没有意义，文件也不该无限长。
pub const MAX_DAYS: usize = 731;

/// 一次上屏至少要花这么多毫秒才算数，少了会把「按一下空格」算成极速输入。
const MIN_ELAPSED_MS: u64 = 150;
/// 单次上屏最多算一分钟：挂着组字去吃个饭，回来再上屏不该把速度拉到 0。
const MAX_ELAPSED_MS: u64 = 60_000;

/// 一天（或者总计）的累加值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// `YYYY-MM-DD`，本地日期。
    pub date: String,
    /// 上屏的字符数（不含空格与换行）。
    pub chars: u64,
    /// 上屏次数。
    pub commits: u64,
    /// 从第一个拼音字母到上屏累计花掉的时间。
    pub active_ms: u64,
}

impl Row {
    /// 打字速度，字/分。样本太短（不到 200 ms）时返回 `None`：
    /// 一个字的组字除以 20 毫秒会得出 3000 字/分，这种数字只会误导人。
    pub fn speed(&self) -> Option<f64> {
        if self.chars == 0 || self.active_ms < 200 {
            return None;
        }
        Some(self.chars as f64 * 60_000.0 / self.active_ms as f64)
    }
}

/// 全部统计。行按日期升序，最后一行通常就是今天。
#[derive(Debug, Default, Clone)]
pub struct Store {
    rows: Vec<Row>,
    /// 有没有还没落盘的改动。引擎每 10 秒看一眼这个标志。
    dirty: bool,
}

impl Store {
    /// 读文件。文件不存在、读不出来、格式不对都返回空表——统计坏了不能影响打字。
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "统计文件读不出来，按空表处理");
                Self::default()
            }
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut rows: Vec<Row> = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(date), Some(chars), Some(commits), Some(ms)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if date.len() != 10 {
                continue;
            }
            let (Ok(chars), Ok(commits), Ok(ms)) = (
                chars.parse::<u64>(),
                commits.parse::<u64>(),
                ms.parse::<u64>(),
            ) else {
                continue;
            };
            rows.push(Row {
                date: date.to_string(),
                chars,
                commits,
                active_ms: ms,
            });
        }
        // 日期是 ISO 格式，字典序就是时间序。手工合并过文件时可能出现重复日，
        // 这里顺手并成一行，别让「今日」读到的数字取决于行出现顺序。
        rows.sort_by(|a, b| a.date.cmp(&b.date));
        let mut merged: Vec<Row> = Vec::with_capacity(rows.len());
        for row in rows {
            match merged.last_mut() {
                Some(last) if last.date == row.date => {
                    last.chars += row.chars;
                    last.commits += row.commits;
                    last.active_ms += row.active_ms;
                }
                _ => merged.push(row),
            }
        }
        if merged.len() > MAX_DAYS {
            merged.drain(..merged.len() - MAX_DAYS);
        }
        Self {
            rows: merged,
            dirty: false,
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(32 + self.rows.len() * 32);
        out.push_str(HEADER);
        out.push('\n');
        for row in &self.rows {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                row.date, row.chars, row.commits, row.active_ms
            ));
        }
        out
    }

    /// 原子写：先写临时文件再改名，中途被强杀也不会留下半行。
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tsv.tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)?;
        self.dirty = false;
        Ok(())
    }

    /// 记一次上屏。`elapsed_ms` 是这次组字从第一个字母到上屏的时间。
    pub fn add(&mut self, date: &str, chars: u64, elapsed_ms: u64) {
        if chars == 0 || date.is_empty() {
            return;
        }
        let ms = elapsed_ms.clamp(MIN_ELAPSED_MS, MAX_ELAPSED_MS);
        match self.rows.iter_mut().find(|r| r.date == date) {
            Some(row) => {
                row.chars += chars;
                row.commits += 1;
                row.active_ms += ms;
            }
            None => {
                self.rows.push(Row {
                    date: date.to_string(),
                    chars,
                    commits: 1,
                    active_ms: ms,
                });
                self.rows.sort_by(|a, b| a.date.cmp(&b.date));
                if self.rows.len() > MAX_DAYS {
                    self.rows.remove(0);
                }
            }
        }
        self.dirty = true;
    }

    /// 某一天的数据，没有就返回全零行。
    pub fn on(&self, date: &str) -> Row {
        self.rows
            .iter()
            .find(|r| r.date == date)
            .cloned()
            .unwrap_or_else(|| Row {
                date: date.to_string(),
                ..Default::default()
            })
    }

    /// 全部日期加起来。
    pub fn total(&self) -> Row {
        let mut total = Row {
            date: String::from("总计"),
            ..Default::default()
        };
        for row in &self.rows {
            total.chars += row.chars;
            total.commits += row.commits;
            total.active_ms += row.active_ms;
        }
        total
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
}

/// 统计文件位置：跟学习记录放同一个用户目录。
pub fn path_in(user_dir: &Path) -> PathBuf {
    user_dir.join("stats.tsv")
}

/// 按设备拆分的同步统计文件位置。
pub fn usage_path_in(user_dir: &Path) -> PathBuf {
    user_dir.join("stats.json")
}

// ---------------------------------------------------------------- 按设备统计（同步用）

/// 同步统计当前支持的数据格式版本。更高版本写入的文件会明确提示需要升级重装。
pub const USAGE_FORMAT: u64 = 1;

/// 按设备拆分的每日字数：`日期 -> 设备名 -> 当天上屏字数`。
///
/// 落盘成 JSON：`{ "2026-12-29": { "WDNMD-KING": 1234 } }`，日期字典序即时间序。
/// 每个设备每天的计数只会增长，所以多台机器合并时按 `(日期, 设备)` 取最大值，
/// 同一份数据反复同步不会翻倍。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    days: BTreeMap<String, BTreeMap<String, u64>>,
}

impl Usage {
    /// 读文件。不存在按空表处理；内容损坏或来自更高版本时返回可展示的错误文本。
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("统计文件读不出来：{err}")),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("统计 JSON 解析失败：{e}"))?;
        let Some(obj) = value.as_object() else {
            return Err("统计 JSON 顶层应为对象".into());
        };
        if let Some(meta) = obj.get("_meta") {
            if let Some(format) = meta.get("format").and_then(serde_json::Value::as_u64)
                && format > USAGE_FORMAT
            {
                let from = meta
                    .get("version")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("未知版本");
                return Err(format!(
                    "同步统计来自更高版本（{from}，数据格式 {format}），当前版本需要重新安装新版本后再同步"
                ));
            }
        }
        let mut days = BTreeMap::new();
        for (date, devices) in obj {
            if date.starts_with('_') || !is_date_key(date) {
                continue;
            }
            let Some(devices) = devices.as_object() else {
                continue;
            };
            let mut map = BTreeMap::new();
            for (device, num) in devices {
                let device = device.trim();
                if device.is_empty() {
                    continue;
                }
                if let Some(n) = num.as_u64() {
                    map.insert(device.to_string(), n);
                }
            }
            if !map.is_empty() {
                days.insert(date.clone(), map);
            }
        }
        Ok(Self { days })
    }

    pub fn to_json(&self) -> String {
        let mut root = serde_json::Map::new();
        let mut meta = serde_json::Map::new();
        meta.insert("format".into(), serde_json::json!(USAGE_FORMAT));
        meta.insert("app".into(), serde_json::json!("DLZ-SRF"));
        meta.insert(
            "version".into(),
            serde_json::json!(env!("CARGO_PKG_VERSION")),
        );
        root.insert("_meta".into(), serde_json::Value::Object(meta));
        for (date, devices) in &self.days {
            if devices.is_empty() {
                continue;
            }
            let mut map = serde_json::Map::new();
            for (device, n) in devices {
                map.insert(device.clone(), serde_json::json!(n));
            }
            root.insert(date.clone(), serde_json::Value::Object(map));
        }
        serde_json::to_string_pretty(&serde_json::Value::Object(root))
            .unwrap_or_else(|_| "{}".into())
    }

    /// 原子写：先写临时文件再改名。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, self.to_json())?;
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)
    }

    /// 记下某台设备某一天的字数（取较大值）。
    pub fn record(&mut self, date: &str, device: &str, chars: u64) {
        let device = device.trim();
        if date.len() != 10 || device.is_empty() || chars == 0 {
            return;
        }
        let day = self.days.entry(date.to_string()).or_default();
        let entry = day.entry(device.to_string()).or_insert(0);
        *entry = (*entry).max(chars);
    }

    /// 本机新增一次上屏：把字数累加到当前设备名下。
    pub fn add(&mut self, date: &str, device: &str, chars: u64) {
        let device = device.trim();
        if date.len() != 10 || device.is_empty() || chars == 0 {
            return;
        }
        let day = self.days.entry(date.to_string()).or_default();
        *day.entry(device.to_string()).or_insert(0) += chars;
    }

    /// 把本机 `stats.tsv` 里「按设备统计还没有的日期」补进当前设备名下。
    ///
    /// 只补整天缺失的日期：`stats.tsv` 可能是多台设备旧版数据合并后的结果，
    /// 已经有其他设备记录的日期再记一遍本机就会重复计数。返回是否改动。
    pub fn reconcile_local(&mut self, store: &Store, device: &str) -> bool {
        let device = device.trim();
        if device.is_empty() {
            return false;
        }
        let mut changed = false;
        for row in store.rows() {
            if row.chars == 0 || !is_date_key(&row.date) {
                continue;
            }
            if self.days.contains_key(&row.date) {
                continue;
            }
            self.days.insert(
                row.date.clone(),
                BTreeMap::from([(device.to_string(), row.chars)]),
            );
            changed = true;
        }
        changed
    }

    /// 把本机 `stats.tsv` 的字数并进当前设备名下。
    pub fn apply_local(&mut self, store: &Store, device: &str) {
        for row in store.rows() {
            if row.chars > 0 {
                self.record(&row.date, device, row.chars);
            }
        }
    }

    /// 重命名设备：把旧名字下的所有记录并到新名字（取大值），旧名字随即消失。
    /// 返回是否真的改动了数据。
    pub fn rename_device(&mut self, old: &str, new: &str) -> bool {
        let (old, new) = (old.trim(), new.trim());
        if old == new || old.is_empty() || new.is_empty() {
            return false;
        }
        let mut changed = false;
        for devices in self.days.values_mut() {
            if let Some(v) = devices.remove(old) {
                let slot = devices.entry(new.to_string()).or_insert(0);
                *slot = (*slot).max(v);
                changed = true;
            }
            if devices.is_empty() {
                // 空设备表保留不影响显示，这里不额外清理键
            }
        }
        changed
    }

    /// 某一天是否已经记录了某台设备。
    pub fn has_device(&self, device: &str) -> bool {
        let device = device.trim();
        self.days
            .values()
            .any(|devices| devices.contains_key(device))
    }

    /// 已知设备名（按字典序）。
    pub fn devices(&self) -> BTreeSet<String> {
        self.days
            .values()
            .flat_map(|devices| devices.keys().cloned())
            .collect()
    }

    /// 某一天所有设备合计字数。
    pub fn total_on(&self, date: &str) -> u64 {
        self.days
            .get(date)
            .map(|devices| devices.values().sum())
            .unwrap_or(0)
    }

    pub fn days(&self) -> impl Iterator<Item = (&String, &BTreeMap<String, u64>)> {
        self.days.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.days.is_empty()
    }

    /// 最早有记录的一天。
    pub fn first_day(&self) -> Option<&str> {
        self.days.keys().next().map(String::as_str)
    }

    /// 合并两份同步统计：同一天同一台设备取较大值，绝不会把计数翻倍。
    pub fn merge_max(a: &Usage, b: &Usage) -> Usage {
        let mut out = a.clone();
        for (date, devices) in &b.days {
            let day = out.days.entry(date.clone()).or_default();
            for (device, &n) in devices {
                let slot = day.entry(device.clone()).or_insert(0);
                *slot = (*slot).max(n);
            }
        }
        out
    }

    /// 旧版本迁移：`stats.tsv` 是整机合计，把它记到指定设备名下。
    pub fn from_store(store: &Store, device: &str) -> Usage {
        let mut out = Usage::default();
        out.apply_local(store, device);
        out
    }
}

fn is_date_key(s: &str) -> bool {
    s.len() == 10
        && s.as_bytes()[4] == b'-'
        && s.as_bytes()[7] == b'-'
        && s.bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

// ---------------------------------------------------------------- 仪表盘汇总

/// 一个日期区间内的汇总。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub chars: u64,
    pub commits: u64,
    pub active_ms: u64,
    /// 区间内有输入的天数。
    pub active_days: usize,
    /// 平均速度（字/分），样本不足为 `None`。
    pub speed: Option<f64>,
}

/// 按区间汇总：字数来自合并后的按设备统计，上屏次数/用时来自本机 `stats.tsv`。
pub fn summarize(usage: &Usage, store: &Store, start: &str, end: &str) -> Summary {
    let mut s = Summary::default();
    for (date, devices) in usage.days() {
        if date.as_str() < start || date.as_str() > end {
            continue;
        }
        let total: u64 = devices.values().sum();
        if total > 0 {
            s.chars += total;
            s.active_days += 1;
        }
    }
    for row in store.rows() {
        if row.date.as_str() < start || row.date.as_str() > end {
            continue;
        }
        s.commits += row.commits;
        s.active_ms += row.active_ms;
        // 本机有的日期哪怕没进 usage 也算活跃
        if row.chars > 0 && usage.total_on(&row.date) == 0 {
            s.chars += row.chars;
            s.active_days += 1;
        }
    }
    if s.chars > 0 && s.active_ms >= 1000 {
        s.speed = Some(s.chars as f64 * 60_000.0 / s.active_ms as f64);
    }
    s
}

/// 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 算法）。
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 天数 → 公历日期。
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((y + if m <= 2 { 1 } else { 0 }) as i32, m, d)
}

/// 把 `YYYY-MM-DD` 解析成天数。
pub fn parse_date(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i32 = date[0..4].parse().ok()?;
    let m: u32 = date[5..7].parse().ok()?;
    let d: u32 = date[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

pub fn format_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 日期加减天数。解析失败返回原字符串。
pub fn add_days(date: &str, delta: i64) -> String {
    match parse_date(date) {
        Some(d) => format_date(d + delta),
        None => date.to_string(),
    }
}

/// 星期几：0 = 周一 … 6 = 周日。
pub fn weekday_mon0(date: &str) -> Option<usize> {
    let d = parse_date(date)?;
    // 1970-01-01 是周四（3）
    Some((d + 3).rem_euclid(7) as usize)
}

/// 两个日期相差多少天（`b - a`）。
pub fn days_between(a: &str, b: &str) -> Option<i64> {
    Some(parse_date(b)? - parse_date(a)?)
}

/// 本地日期，`YYYY-MM-DD`。用 `GetLocalTime` 而不是 UTC：
/// 「今天打了多少字」按用户感知的那一天算，跨零点时不让人困惑。
pub fn today() -> String {
    #[cfg(windows)]
    unsafe {
        let st = windows::Win32::System::SystemInformation::GetLocalTime();
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
    }
    #[cfg(not(windows))]
    {
        "1970-01-01".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_accumulates_one_day() {
        let mut s = Store::default();
        s.add("2026-12-14", 4, 2_000);
        s.add("2026-12-14", 6, 3_000);
        let row = s.on("2026-12-14");
        assert_eq!(row.chars, 10);
        assert_eq!(row.commits, 2);
        assert_eq!(row.active_ms, 5_000);
        assert!(s.is_dirty());
    }

    #[test]
    fn elapsed_is_clamped() {
        let mut s = Store::default();
        // 按一下空格就上屏：0 毫秒不能算成无穷快
        s.add("2026-12-14", 1, 0);
        // 挂着组字去吃饭：超过一分钟的部分不记
        s.add("2026-12-14", 1, 10 * 60_000);
        let row = s.on("2026-12-14");
        assert_eq!(row.active_ms, MIN_ELAPSED_MS + MAX_ELAPSED_MS);
        assert!(row.speed().unwrap() > 0.0);
    }

    #[test]
    fn zero_chars_is_ignored() {
        let mut s = Store::default();
        s.add("2026-12-14", 0, 1_000);
        assert!(s.is_empty());
        assert!(!s.is_dirty());
    }

    #[test]
    fn speed_is_chars_per_minute() {
        let row = Row {
            date: "2026-12-14".into(),
            chars: 60,
            commits: 20,
            active_ms: 30_000,
        };
        assert!((row.speed().unwrap() - 120.0).abs() < 0.001);
        let too_short = Row {
            active_ms: 100,
            ..row
        };
        assert_eq!(too_short.speed(), None);
    }

    #[test]
    fn text_roundtrip() {
        let mut s = Store::default();
        s.add("2026-12-13", 12, 4_000);
        s.add("2026-12-14", 34, 9_000);
        let text = s.to_text();
        let back = Store::parse(&text);
        assert_eq!(back.rows(), s.rows());
        assert!(!back.is_dirty(), "读回来不该是脏的");
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let text = "# srf-stats v1\n垃圾行\n2026-12-14\tx\t1\t2\n2026-12-14\t5\t1\t1000\n";
        let s = Store::parse(text);
        assert_eq!(s.rows().len(), 1);
        assert_eq!(s.on("2026-12-14").chars, 5);
    }

    #[test]
    fn duplicate_days_are_merged_on_load() {
        let text = "2026-12-14\t5\t1\t1000\n2026-12-14\t7\t2\t2000\n";
        let s = Store::parse(text);
        assert_eq!(s.rows().len(), 1);
        let row = s.on("2026-12-14");
        assert_eq!((row.chars, row.commits, row.active_ms), (12, 3, 3000));
    }

    #[test]
    fn oldest_days_are_dropped() {
        let mut s = Store::default();
        for i in 0..MAX_DAYS + 10 {
            // 只要求定长且字典序递增，日期本身是否真实不影响裁剪逻辑
            s.add(&format!("{i:010}"), 1, 500);
        }
        assert_eq!(s.rows().len(), MAX_DAYS);
        assert_eq!(
            s.rows()[0].date,
            format!("{:010}", 10),
            "最老的那几天被丢掉"
        );
    }

    #[test]
    fn total_sums_every_day() {
        let mut s = Store::default();
        s.add("2026-12-13", 3, 1_000);
        s.add("2026-12-14", 4, 2_000);
        let total = s.total();
        assert_eq!((total.chars, total.commits, total.active_ms), (7, 2, 3_000));
    }

    #[test]
    fn save_and_load_through_disk() {
        let dir = std::env::temp_dir().join(format!("srf-stats-{}", std::process::id()));
        let path = path_in(&dir);
        let mut s = Store::default();
        s.add("2026-12-14", 9, 3_000);
        s.save(&path).unwrap();
        assert!(!s.is_dirty());
        let back = Store::load(&path);
        assert_eq!(back.on("2026-12-14").chars, 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn today_looks_like_a_date() {
        let t = today();
        assert_eq!(t.len(), 10);
        assert_eq!(t.as_bytes()[4], b'-');
    }

    #[test]
    fn usage_roundtrips_through_json_and_merges_by_max() {
        let mut a = Usage::default();
        a.record("2026-12-14", "pc-a", 100);
        a.record("2026-12-15", "pc-a", 30);
        let mut b = Usage::default();
        b.record("2026-12-14", "pc-a", 60);
        b.record("2026-12-14", "pc-b", 50);
        let merged = Usage::merge_max(&a, &b);
        assert_eq!(merged.total_on("2026-12-14"), 150, "同设备取大、异设备相加");
        assert_eq!(merged.total_on("2026-12-15"), 30);

        let json = merged.to_json();
        assert!(json.contains("\"format\": 1"), "{json}");
        assert!(json.contains("\"pc-b\": 50"), "{json}");
        assert_eq!(Usage::parse(&json).unwrap(), merged);
        // 反复合并不会翻倍
        assert_eq!(Usage::merge_max(&merged, &merged), merged);
    }

    #[test]
    fn usage_rejects_newer_format_with_reinstall_hint() {
        let json = r#"{"_meta":{"format":9,"version":"9.9.9"},"2026-12-14":{"pc":1}}"#;
        let err = Usage::parse(json).unwrap_err();
        assert!(err.contains("9.9.9"), "{err}");
        assert!(err.contains("重新安装"), "{err}");
    }

    #[test]
    fn usage_rename_moves_records_without_duplicates() {
        let mut u = Usage::default();
        u.record("2026-12-14", "OLD", 10);
        u.record("2026-12-14", "NEW", 4);
        assert!(u.rename_device("OLD", "NEW"));
        assert_eq!(u.total_on("2026-12-14"), 10, "合并取大，不重复计");
        assert!(!u.has_device("OLD"));
        assert!(u.has_device("NEW"));
    }

    #[test]
    fn usage_migrates_legacy_store_and_reconciles_missing_days() {
        let mut store = Store::default();
        store.add("2026-12-14", 40, 1_000);
        store.add("2026-12-15", 20, 1_000);
        let mut u = Usage::from_store(&store, "pc-a");
        assert_eq!(u.total_on("2026-12-14"), 40);
        assert_eq!(u.first_day(), Some("2026-12-14"));

        // 已有日期不重复补；新日期补到本机名下
        let mut more =
            Store::parse("# srf-stats v1\n2026-12-14\t999\t9\t9000\n2026-12-16\t12\t1\t1000\n");
        assert!(u.reconcile_local(&more, "pc-a"));
        assert_eq!(u.total_on("2026-12-14"), 40);
        assert_eq!(u.total_on("2026-12-16"), 12);
        assert!(!u.reconcile_local(&more, "pc-a"));

        // 本机新增直接累加
        u.add("2026-12-16", "pc-a", 3);
        assert_eq!(u.total_on("2026-12-16"), 15);
    }

    #[test]
    fn summary_combines_usage_and_local_store() {
        let mut u = Usage::default();
        u.record("2026-12-14", "pc-a", 60);
        u.record("2026-12-14", "pc-b", 40);
        u.record("2026-12-20", "pc-a", 10);
        let mut store = Store::default();
        store.add("2026-12-14", 999, 30_000);
        store.add("2026-12-20", 999, 30_000);
        let s = summarize(&u, &store, "2026-12-01", "2026-12-31");
        assert_eq!(s.chars, 110, "usage 已有该日时以 usage 为准");
        assert_eq!(s.commits, 2);
        assert_eq!(s.active_ms, 60_000);
        assert_eq!(s.active_days, 2);
        assert!((s.speed.unwrap() - 110.0).abs() < 0.01);
        let empty = summarize(&u, &store, "2026-01-01", "2026-01-31");
        assert_eq!(empty, Summary::default());
    }

    #[test]
    fn date_helpers_handle_leap_years_and_weekdays() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        let leap = days_from_civil(2024, 2, 29);
        assert_eq!(civil_from_days(leap), (2024, 2, 29));
        assert_eq!(parse_date("2024-02-29"), Some(leap));
        assert_eq!(format_date(leap), "2024-02-29");
        assert_eq!(weekday_mon0("2026-12-14"), Some(0), "2026-12-14 是周一");
        assert_eq!(weekday_mon0("2026-12-20"), Some(6));
        assert_eq!(add_days("2026-12-31", 1), "2027-01-01");
        assert_eq!(days_between("2026-12-14", "2026-12-20"), Some(6));
        assert!(parse_date("bad").is_none());
        assert!(parse_date("2026-13-01").is_none());
    }
}
