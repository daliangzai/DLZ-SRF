//! 本地输入统计：每天打了多少字、上屏多少次、用了多久。
//!
//! 存在 `stats.tsv` 里，纯文本，一天一行。刻意不引数据库：这张表最多几百行，
//! 打开就是一次 `read_to_string`，用户想手改、想删、想拿 Excel 看都行。
//!
//! 数据不出本机。TIP 每上屏一次发一条消息，引擎累加并定时落盘；
//! `srf stats` 和设置界面读同一个文件。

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
}
