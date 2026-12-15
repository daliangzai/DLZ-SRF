//! 日期 / 农历插件：可编辑的模板列表，按触发串生成候选。
//!
//! 插件保存在用户词库目录的 `date_plugins.toml`，首次使用时写入内置的两条
//! （公历日期、农历日期）。每条有独立的 id、名称、启用开关、触发串、模板与
//! 自定义变量。模板里的 `{year}`、`{month}`、`{lunar}` 等由系统变量填入，
//! 同名时自定义变量优先，因此用户可以在不改模板的情况下覆盖某个值。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::lunar_data::YEAR_INFOS;

/// 插件文件名（位于用户词库目录）。
pub const DATE_PLUGIN_FILE: &str = "date_plugins.toml";

/// 本机民用时间。所有日期渲染都从这里取，便于测试注入固定时刻。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CivilTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = 星期日，1 = 星期一，…，6 = 星期六。
    pub weekday: u32,
}

impl CivilTime {
    /// 从公历年月日时分秒构造，并算出星期。
    pub fn new(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Self {
        let weekday = weekday_of(year, month, day);
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            weekday,
        }
    }
}

/// 取本机当前本地时间。
pub fn local_now() -> CivilTime {
    #[cfg(windows)]
    {
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        CivilTime {
            year: st.wYear as i32,
            month: st.wMonth as u32,
            day: st.wDay as u32,
            hour: st.wHour as u32,
            minute: st.wMinute as u32,
            second: st.wSecond as u32,
            weekday: st.wDayOfWeek as u32,
        }
    }
    #[cfg(not(windows))]
    {
        // 非 Windows 只用于测试/编译：用 Unix 时间换算 UTC 民用日期。
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        from_unix_seconds(secs)
    }
}

#[cfg(not(windows))]
fn from_unix_seconds(secs: i64) -> CivilTime {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let weekday = (days + 4).rem_euclid(7) as u32; // 1970-01-01 星期四
    CivilTime {
        year: y,
        month: m,
        day: d,
        hour: (rem / 3600) as u32,
        minute: ((rem % 3600) / 60) as u32,
        second: (rem % 60) as u32,
        weekday,
    }
}

/// Howard Hinnant 的 days_from_civil：公历日期 → 1970-01-01 起的天数。
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as i64; // [0, 399]
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(not(windows))]
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (mp + if mp < 10 { 3 } else { -9 }) as u32;
    ((y + i64::from(m <= 2)) as i32, m, d)
}

/// 公历日期的星期：0 = 星期日。
fn weekday_of(year: i32, month: u32, day: u32) -> u32 {
    // 1970-01-01 是星期四（4）
    (days_from_civil(year, month, day) + 4).rem_euclid(7) as u32
}

// ---------------------------------------------------------------- 农历

/// 农历日期（1900–2099）。超出范围返回 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LunarDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub is_leap: bool,
}

fn leap_month(year_info: u32) -> u32 {
    year_info & 0xf
}

fn leap_days(year_info: u32) -> u32 {
    if leap_month(year_info) == 0 {
        0
    } else if (year_info >> 16) & 1 == 1 {
        30
    } else {
        29
    }
}

fn month_days(year_info: u32, month: u32) -> u32 {
    if (year_info >> (16 - month)) & 1 == 1 {
        30
    } else {
        29
    }
}

fn lunar_year_days(year_info: u32) -> u32 {
    let mut total = 0;
    for m in 1..=12 {
        total += month_days(year_info, m);
    }
    total + leap_days(year_info)
}

/// 公历 → 农历。
pub fn solar_to_lunar(year: i32, month: u32, day: u32) -> Option<LunarDate> {
    // 基准：1900-01-31 是农历 1900 年正月初一
    let base = days_from_civil(1900, 1, 31);
    let target = days_from_civil(year, month, day);
    let mut offset = target - base;
    if offset < 0 {
        return None;
    }
    let mut year = 1900i32;
    let mut idx = 0usize;
    loop {
        let info = *YEAR_INFOS.get(idx)?;
        let days = i64::from(lunar_year_days(info));
        if offset < days {
            let info = info;
            let leap = leap_month(info);
            for m in 1..=12u32 {
                let d = month_days(info, m);
                if offset < i64::from(d) {
                    return Some(LunarDate {
                        year,
                        month: m,
                        day: (offset + 1) as u32,
                        is_leap: false,
                    });
                }
                offset -= i64::from(d);
                if leap == m {
                    let ld = leap_days(info);
                    if offset < i64::from(ld) {
                        return Some(LunarDate {
                            year,
                            month: m,
                            day: (offset + 1) as u32,
                            is_leap: true,
                        });
                    }
                    offset -= i64::from(ld);
                }
            }
            return None;
        }
        offset -= days;
        year += 1;
        idx += 1;
    }
}

fn digit_chinese(n: u32) -> char {
    const DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];
    DIGITS[(n % 10) as usize]
}

fn year_chinese(year: i32) -> String {
    let mut s = String::new();
    for d in year.to_string().chars() {
        if let Some(v) = d.to_digit(10) {
            s.push(digit_chinese(v));
        }
    }
    s
}

fn lunar_month_name(month: u32, leap: bool) -> String {
    const NAMES: [&str; 12] = [
        "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月",
        "腊月",
    ];
    let name = NAMES
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    if leap {
        format!("闰{name}")
    } else {
        name.to_string()
    }
}

fn lunar_day_name(day: u32) -> String {
    const DIGITS: [&str; 10] = ["", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match day {
        1..=10 => format!("初{}", DIGITS[day as usize]),
        11..=19 => format!("十{}", DIGITS[(day - 10) as usize]),
        20 => "二十".into(),
        21..=29 => format!("廿{}", DIGITS[(day - 20) as usize]),
        30 => "三十".into(),
        _ => String::new(),
    }
}

fn ganzhi(year: i32) -> String {
    const STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
    const BRANCHES: [&str; 12] = [
        "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
    ];
    let i = (year - 4).rem_euclid(60) as usize;
    format!("{}{}", STEMS[i % 10], BRANCHES[i % 12])
}

fn zodiac(year: i32) -> &'static str {
    const ANIMALS: [&str; 12] = [
        "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪",
    ];
    ANIMALS[(year - 4).rem_euclid(12) as usize]
}

// ---------------------------------------------------------------- 插件

/// 一条日期/农历候选模板。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DatePlugin {
    /// 稳定标识，用于在设置界面与命令行里定位这一条。
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// 输入完全等于其中任一串时生成候选。
    pub triggers: Vec<String>,
    /// 模板，支持 `{变量}`、`${变量}` 与 `$变量` 三种写法。
    pub template: String,
    /// 自定义变量，同名时覆盖系统变量。
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

impl Default for DatePlugin {
    fn default() -> Self {
        Self {
            id: "custom".into(),
            name: "自定义日期".into(),
            enabled: true,
            triggers: Vec::new(),
            template: "{year}年{month}月{day}日".into(),
            vars: BTreeMap::new(),
        }
    }
}

/// `date_plugins.toml` 的磁盘结构。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DatePluginFile {
    pub plugins: Vec<DatePlugin>,
}

/// 内置插件：公历日期与农历日期。
pub fn default_plugins() -> Vec<DatePlugin> {
    vec![
        DatePlugin {
            id: "date".into(),
            name: "公历日期".into(),
            enabled: true,
            triggers: vec!["riqi".into(), "rq".into(), "date".into()],
            template: "{year}年{month}月{day}日".into(),
            vars: BTreeMap::new(),
        },
        DatePlugin {
            id: "date_iso".into(),
            name: "公历短格式".into(),
            enabled: true,
            triggers: vec!["rq".into(), "riqi".into()],
            template: "{year}-{month2}-{day2}".into(),
            vars: BTreeMap::new(),
        },
        DatePlugin {
            id: "lunar".into(),
            name: "农历日期".into(),
            enabled: true,
            triggers: vec!["nongli".into(), "nl".into(), "lunar".into()],
            template: "农历{ganzhi}年{lunar_month}{lunar_day}".into(),
            vars: BTreeMap::new(),
        },
    ]
}

pub fn path_in(user_dir: &Path) -> PathBuf {
    user_dir.join(DATE_PLUGIN_FILE)
}

/// 从磁盘读插件；文件不存在时写入内置三条并返回它们。
pub fn load(user_dir: &Path) -> Vec<DatePlugin> {
    let path = path_in(user_dir);
    if !path.is_file() {
        let defaults = default_plugins();
        let _ = save(user_dir, &defaults);
        return defaults;
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<DatePluginFile>(&text) {
            Ok(file) => file.plugins,
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "日期插件文件解析失败，使用内置插件");
                default_plugins()
            }
        },
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "日期插件文件读取失败，使用内置插件");
            default_plugins()
        }
    }
}

/// 写回插件文件，自动创建父目录。
pub fn save(user_dir: &Path, plugins: &[DatePlugin]) -> std::io::Result<()> {
    std::fs::create_dir_all(user_dir)?;
    let file = DatePluginFile {
        plugins: plugins.to_vec(),
    };
    let body = toml::to_string_pretty(&file).map_err(std::io::Error::other)?;
    let header = "# DLZ-SRF 日期 / 农历插件\n\
# 每条 [[plugins]] 的 triggers 是触发输入的拼音串，template 支持系统变量与 vars 自定义变量：\n\
#   公历 {year} {year2} {month} {month2} {day} {day2} {hour} {hour2} {minute} {minute2} {second} {second2}\n\
#   星期 {week} {week_short} {week_num}   日期/时间 {date} {time}\n\
#   农历 {lunar} {lunar_full} {lunar_year} {lunar_month} {lunar_day} {ganzhi} {zodiac}\n\
# 变量可写成 {name}、${name} 或 $name。\n";
    std::fs::write(path_in(user_dir), format!("{header}{body}"))
}

/// 生成当前时刻的所有变量，供模板替换。
pub fn system_vars(now: CivilTime) -> BTreeMap<String, String> {
    let mut v = BTreeMap::new();
    let pad = |n: u32| format!("{n:02}");
    v.insert("year".into(), now.year.to_string());
    v.insert("year2".into(), format!("{:02}", now.year.rem_euclid(100)));
    v.insert("month".into(), now.month.to_string());
    v.insert("month2".into(), pad(now.month));
    v.insert("day".into(), now.day.to_string());
    v.insert("day2".into(), pad(now.day));
    v.insert("hour".into(), now.hour.to_string());
    v.insert("hour2".into(), pad(now.hour));
    v.insert("minute".into(), now.minute.to_string());
    v.insert("minute2".into(), pad(now.minute));
    v.insert("second".into(), now.second.to_string());
    v.insert("second2".into(), pad(now.second));
    v.insert(
        "week".into(),
        format!(
            "星期{}",
            ["日", "一", "二", "三", "四", "五", "六"][(now.weekday % 7) as usize]
        ),
    );
    v.insert(
        "week_short".into(),
        format!(
            "周{}",
            ["日", "一", "二", "三", "四", "五", "六"][(now.weekday % 7) as usize]
        ),
    );
    v.insert("week_num".into(), now.weekday.to_string());
    v.insert(
        "date".into(),
        format!("{:04}-{:02}-{:02}", now.year, now.month, now.day),
    );
    v.insert(
        "time".into(),
        format!("{:02}:{:02}:{:02}", now.hour, now.minute, now.second),
    );
    // 常用单字母别名，方便照搬 Rime 的 $Y $m $d 写法。
    v.insert("Y".into(), now.year.to_string());
    v.insert("m".into(), now.month.to_string());
    v.insert("d".into(), now.day.to_string());
    v.insert("H".into(), pad(now.hour));
    v.insert("M".into(), pad(now.minute));
    v.insert("S".into(), pad(now.second));

    if let Some(lunar) = solar_to_lunar(now.year, now.month, now.day) {
        let y_zh = year_chinese(lunar.year);
        let m_zh = lunar_month_name(lunar.month, lunar.is_leap);
        let d_zh = lunar_day_name(lunar.day);
        let gz = ganzhi(lunar.year);
        let z = zodiac(lunar.year);
        v.insert("lunar".into(), format!("{y_zh}年{m_zh}{d_zh}"));
        v.insert("lunar_full".into(), format!("农历{gz}年{m_zh}{d_zh}"));
        v.insert("lunar_year".into(), y_zh);
        v.insert("lunar_month".into(), m_zh);
        v.insert("lunar_day".into(), d_zh);
        v.insert("ganzhi".into(), gz);
        v.insert("zodiac".into(), z.to_string());
        v.insert("shengxiao".into(), z.to_string());
    }
    v
}

/// 用变量表展开模板；自定义变量可以引用系统变量，最多展开 4 层。
pub fn render_template(template: &str, vars: &BTreeMap<String, String>) -> String {
    fn expand(template: &str, vars: &BTreeMap<String, String>, depth: usize) -> String {
        if depth > 4 {
            return template.to_string();
        }
        let chars: Vec<char> = template.chars().collect();
        let mut out = String::with_capacity(template.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(end) = find_close(&chars, i + 2) {
                    let name: String = chars[i + 2..end].iter().collect();
                    if let Some(val) = vars.get(&name) {
                        out.push_str(&expand(val, vars, depth + 1));
                        i = end + 1;
                        continue;
                    }
                }
            }
            if c == '{' {
                if let Some(end) = find_close(&chars, i + 1) {
                    let name: String = chars[i + 1..end].iter().collect();
                    if let Some(val) = vars.get(&name) {
                        out.push_str(&expand(val, vars, depth + 1));
                        i = end + 1;
                        continue;
                    }
                }
            }
            if c == '$' && i + 1 < chars.len() {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j > i + 1 {
                    let name: String = chars[i + 1..j].iter().collect();
                    if let Some(val) = vars.get(&name) {
                        out.push_str(&expand(val, vars, depth + 1));
                        i = j;
                        continue;
                    }
                }
            }
            out.push(c);
            i += 1;
        }
        out
    }

    fn find_close(chars: &[char], from: usize) -> Option<usize> {
        let mut j = from;
        while j < chars.len() {
            if chars[j] == '}' {
                return Some(j);
            }
            if chars[j] == '{' || chars[j] == '\n' {
                return None;
            }
            j += 1;
        }
        None
    }

    expand(template, vars, 0)
}

/// 渲染一条插件。
pub fn render_plugin(plugin: &DatePlugin, now: CivilTime) -> String {
    let mut vars = system_vars(now);
    for (k, v) in &plugin.vars {
        vars.insert(k.clone(), v.clone());
    }
    render_template(&plugin.template, &vars).trim().to_string()
}

/// 输入串命中哪些启用中的插件，按插件顺序返回渲染后的文本（去重、去空）。
pub fn render_for(input: &str, now: CivilTime, plugins: &[DatePlugin]) -> Vec<String> {
    let key = input.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for plugin in plugins {
        if !plugin.enabled {
            continue;
        }
        let hit = plugin
            .triggers
            .iter()
            .any(|t| t.trim().to_ascii_lowercase() == key);
        if !hit {
            continue;
        }
        let text = render_plugin(plugin, now);
        if !text.is_empty() && !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

// ---------------------------------------------------------------- 增删改

/// 新增一条（id 为空时自动生成），返回新插件 id。名称/模板为空时返回 Err。
pub fn add(user_dir: &Path, mut plugin: DatePlugin) -> Result<String, String> {
    if plugin.template.trim().is_empty() {
        return Err("模板不能为空".into());
    }
    if plugin.name.trim().is_empty() {
        plugin.name = plugin.id.clone();
    }
    let mut list = load(user_dir);
    if plugin.id.trim().is_empty() {
        plugin.id = unique_id(&list);
    } else if list.iter().any(|p| p.id == plugin.id) {
        return Err(format!("插件 id「{}」已存在", plugin.id));
    }
    if plugin.name.trim().is_empty() {
        plugin.name = format!("插件 {}", list.len() + 1);
    }
    plugin.triggers = normalize_triggers(plugin.triggers);
    let id = plugin.id.clone();
    list.push(plugin);
    save(user_dir, &list).map_err(|e| e.to_string())?;
    Ok(id)
}

/// 按 id 修改一条插件；`id` 是原 id。
pub fn update(user_dir: &Path, id: &str, mut plugin: DatePlugin) -> Result<(), String> {
    if plugin.template.trim().is_empty() {
        return Err("模板不能为空".into());
    }
    let mut list = load(user_dir);
    let Some(slot) = list.iter_mut().find(|p| p.id == id) else {
        return Err(format!("找不到插件「{id}」"));
    };
    plugin.id = id.to_string();
    plugin.triggers = normalize_triggers(plugin.triggers);
    *slot = plugin;
    save(user_dir, &list).map_err(|e| e.to_string())
}

/// 启用/禁用一条插件。
pub fn set_enabled(user_dir: &Path, id: &str, enabled: bool) -> Result<(), String> {
    let mut list = load(user_dir);
    let Some(slot) = list.iter_mut().find(|p| p.id == id) else {
        return Err(format!("找不到插件「{id}」"));
    };
    slot.enabled = enabled;
    save(user_dir, &list).map_err(|e| e.to_string())
}

/// 删除一条插件。
pub fn remove(user_dir: &Path, id: &str) -> Result<DatePlugin, String> {
    let mut list = load(user_dir);
    let Some(pos) = list.iter().position(|p| p.id == id) else {
        return Err(format!("找不到插件「{id}」"));
    };
    let removed = list.remove(pos);
    save(user_dir, &list).map_err(|e| e.to_string())?;
    Ok(removed)
}

fn normalize_triggers(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for t in items {
        for part in t.split([',', '，', ' ', '\t']) {
            let p = part.trim().to_ascii_lowercase();
            if !p.is_empty() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

fn unique_id(list: &[DatePlugin]) -> String {
    let mut n = list.len() + 1;
    loop {
        let id = format!("custom_{n}");
        if !list.iter().any(|p| p.id == id) {
            return id;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lunar_known_dates() {
        // 2024-02-10 是甲辰年正月初一
        let d = solar_to_lunar(2024, 2, 10).unwrap();
        assert_eq!((d.year, d.month, d.day, d.is_leap), (2024, 1, 1, false));
        assert_eq!(ganzhi(d.year), "甲辰");
        assert_eq!(zodiac(d.year), "龙");
        // 2026-12-15 是丙午年冬月初七（农历十一月）
        let d = solar_to_lunar(2026, 12, 15).unwrap();
        assert_eq!((d.year, d.month, d.day), (2026, 11, 7));
        assert_eq!(ganzhi(d.year), "丙午");
        assert_eq!(zodiac(d.year), "马");
        // 2025 有闰六月
        let d = solar_to_lunar(2025, 7, 25).unwrap();
        assert!(d.is_leap && d.month == 6, "{d:?}");
        assert_eq!(lunar_month_name(6, true), "闰六月");
    }

    #[test]
    fn template_renders_system_and_custom_vars() {
        let now = CivilTime::new(2026, 12, 15, 9, 5, 7);
        let plugin = DatePlugin {
            id: "test".into(),
            name: "t".into(),
            enabled: true,
            triggers: vec!["rq".into()],
            template: "{year}年{month}月{day}日 ${week} $greeting".into(),
            vars: BTreeMap::from([("greeting".into(), "早上好".into())]),
        };
        assert_eq!(render_plugin(&plugin, now), "2026年12月15日 星期二 早上好");
        assert_eq!(
            render_for("RQ", now, &[plugin]).len(),
            1,
            "触发串不区分大小写"
        );
    }

    #[test]
    fn add_update_toggle_remove_roundtrip() {
        let dir = std::env::temp_dir().join(format!("srf-date-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let defaults = load(&dir);
        assert_eq!(defaults.len(), 3);
        let id = add(
            &dir,
            DatePlugin {
                id: String::new(),
                name: "时间".into(),
                enabled: true,
                triggers: vec!["sj".into()],
                template: "{hour2}:{minute2}".into(),
                vars: BTreeMap::new(),
            },
        )
        .unwrap();
        assert!(id.starts_with("custom_"));
        let now = CivilTime::new(2026, 12, 15, 9, 5, 0);
        assert_eq!(render_for("sj", now, &load(&dir)), vec!["09:05"]);
        set_enabled(&dir, &id, false).unwrap();
        assert!(render_for("sj", now, &load(&dir)).is_empty());
        let mut p = load(&dir).into_iter().find(|p| p.id == id).unwrap();
        p.template = "{hour}:{minute}".into();
        p.enabled = true;
        update(&dir, &id, p).unwrap();
        assert_eq!(render_for("sj", now, &load(&dir)), vec!["9:5"]);
        remove(&dir, &id).unwrap();
        assert!(!load(&dir).iter().any(|p| p.id == id));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
