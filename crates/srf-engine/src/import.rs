//! 词库导入：把 Rime 格式词典（`*.dict.yaml`）转成引擎自己的 KVD 文本。
//!
//! 为什么从 Rime 词库起手：搜狗的系统词库是私有熵编码，逆向成本高且会随版本漂移；
//! 而打字手感主要由「哪些词存在」和「词之间怎么排序」决定。rime-ice 的 `base.dict.yaml`
//! 有 54 万条带频次的词，`8105.dict.yaml` 有全部通用规范汉字的字频，正好拼成一张
//! 完整词表；搜狗那边再用个人词库和 bigram 校准。两边的格式都不改，只做单向转换。
//!
//! Rime 数据行是 `词<TAB>音节 空格 分开<TAB>频次`，与 KVD 的唯一差别是列顺序无关、
//! 频次是语料计数而不是调过的权重。转换时做四件事：
//!
//! 1. 音节归一（`ü` → `v`，`n`/`ng` 这类口语音节映射到标准音节）
//! 2. 丢掉音节表里不存在的条目（打不出来，留着只占内存）
//! 3. 合并同名同音的重复行（不同来源的同一个词，频次相加）
//! 4. 频次上限截断（rime-ice 里有 `19260817` 这类玩梗权重，不截会把正常词全压下去）

use crate::syllable::SyllableTable;
use std::collections::HashMap;

/// 导入参数。
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// 单条权重上限。rime-ice 里超过这个数的都是玩梗数据（`jiang ze min = 19260817`）。
    pub max_weight: f32,
    /// 低于此权重直接丢掉。0 表示全留。
    pub min_weight: f32,
    /// 一个词最多几个音节，超过的丢掉——引擎的词长上限比它大就没意义了。
    pub max_syllables: usize,
    /// 是否保留含非汉字的条目（`3Q`、`666` 之类）。
    pub keep_non_cjk: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            max_weight: 3_000_000.0,
            min_weight: 0.0,
            max_syllables: 12,
            keep_non_cjk: true,
        }
    }
}

/// 导入统计。每个丢弃原因单独计数，方便判断是词库脏还是我的音节表缺东西。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportStats {
    /// 扫描过的非空数据行。
    pub lines: usize,
    /// 解析成功的行（音节合法之前）。
    pub entries: usize,
    /// 最终写入的词条数。
    pub kept: usize,
    /// 因重复被合并掉的行。
    pub merged: usize,
    /// 音节不在音节表里。
    pub dropped_syllable: usize,
    /// 音节数超过上限。
    pub dropped_long: usize,
    /// 含非汉字字符且 `keep_non_cjk = false`。
    pub dropped_chars: usize,
    /// 权重低于 `min_weight`。
    pub dropped_weight: usize,
    /// 权重被截断到 `max_weight`。
    pub clamped: usize,
    /// 音节能归一但用了别名（`n` → `en`）。
    pub aliased: usize,
}

/// 口语音节到标准音节的别名。
///
/// Rime 里「嗯」标 `n`、「哼」标 `hng`，而声母韵母表里没有 `n`/`hng` 这种独立音节。
/// 用户实际打的是 `en`/`heng`（搜狗也这么做），所以这里按用户习惯映射，而不是按注音。
const ALIASES: &[(&str, &str)] = &[
    ("n", "en"),
    ("ng", "eng"),
    ("m", "mu"),
    ("hm", "hen"),
    ("hng", "heng"),
];

/// 把一批词典文本转换成 KVD。返回 `(kvd 文本, 统计)`。
///
/// 多个来源会被合并：`base.dict.yaml` 出词，`8105.dict.yaml` 出字，两份都要进同一张表。
pub fn convert(
    sources: &[&str],
    table: &SyllableTable,
    opts: &ImportOptions,
) -> (String, ImportStats) {
    let mut stats = ImportStats::default();
    // (词, 归一后的音节串) → 累计权重
    let mut merged: HashMap<(String, String), f32> = HashMap::new();

    for text in sources {
        for raw in text.lines() {
            let line = raw.trim_end_matches(['\r', '\n']);
            if line.is_empty() || line.starts_with('#') || line.starts_with("---") {
                continue;
            }
            let mut cols = line.split('\t');
            let (Some(word), Some(pinyin)) = (cols.next(), cols.next()) else {
                continue;
            };
            let word = word.trim();
            let pinyin = pinyin.trim();
            if word.is_empty() || pinyin.is_empty() {
                continue;
            }
            stats.lines += 1;
            stats.entries += 1;

            if !opts.keep_non_cjk && !word.chars().all(is_cjk) {
                stats.dropped_chars += 1;
                continue;
            }

            let mut syllables = Vec::with_capacity(4);
            let mut ok = true;
            for token in pinyin.split_whitespace() {
                match normalize_syllable(token, table) {
                    Normalized::Canonical(s) => syllables.push(s),
                    Normalized::Aliased(s) => {
                        stats.aliased += 1;
                        syllables.push(s);
                    }
                    Normalized::Unknown => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok || syllables.is_empty() {
                stats.dropped_syllable += 1;
                continue;
            }
            if syllables.len() > opts.max_syllables {
                stats.dropped_long += 1;
                continue;
            }

            let weight: f32 = cols
                .next()
                .and_then(|w| w.trim().parse().ok())
                .unwrap_or(1.0);
            if weight < opts.min_weight {
                stats.dropped_weight += 1;
                continue;
            }

            // 用归一后的规范音节名重建音节串：别名映射（`n` → `en`）后要和词表一致
            let key_pinyin = syllables
                .iter()
                .map(|&s| table.name(s))
                .collect::<Vec<_>>()
                .join(" ");
            let key = (word.to_string(), key_pinyin);
            match merged.get_mut(&key) {
                Some(slot) => {
                    *slot += weight;
                    stats.merged += 1;
                }
                None => {
                    merged.insert(key, weight);
                }
            }
        }
    }

    let mut rows: Vec<((String, String), f32)> = merged.into_iter().collect();
    // 权重降序、同权重按词排：输出稳定，git diff 才有意义
    rows.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.1.cmp(&b.0.1))
            .then_with(|| a.0.0.cmp(&b.0.0))
    });

    let mut out = String::with_capacity(rows.len() * 34);
    out.push_str("# srf-lexicon v1\n");
    out.push_str("# 由 srf dict import 生成，勿手改；重新导入即可覆盖\n");
    stats.kept = rows.len();
    for ((word, pinyin), weight) in rows {
        let w = if weight > opts.max_weight {
            stats.clamped += 1;
            opts.max_weight
        } else {
            weight
        };
        if w.fract() == 0.0 {
            out.push_str(&format!("{word}\t{pinyin}\t{}\n", w as i64));
        } else {
            out.push_str(&format!("{word}\t{pinyin}\t{w}\n"));
        }
    }
    (out, stats)
}

enum Normalized {
    Canonical(crate::syllable::Syl),
    Aliased(crate::syllable::Syl),
    Unknown,
}

/// 单个音节的归一。
fn normalize_syllable(token: &str, table: &SyllableTable) -> Normalized {
    let mut lowered = String::with_capacity(token.len());
    for ch in token.trim().chars() {
        match ch {
            'ü' | 'Ü' => lowered.push('v'),
            c => lowered.extend(c.to_lowercase()),
        }
    }
    if let Some(syl) = table.lookup(&lowered) {
        return Normalized::Canonical(syl);
    }
    for (from, to) in ALIASES {
        if lowered == *from {
            if let Some(syl) = table.lookup(to) {
                return Normalized::Aliased(syl);
            }
        }
    }
    Normalized::Unknown
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> SyllableTable {
        SyllableTable::new(&[])
    }

    const SAMPLE: &str = "\
# Rime dictionary
# encoding: utf-8

---
name: test
version: \"x\"
sort: by_weight
...

你好\tni hao\t332885
中国\tzhong guo\t500000
怪词\tqq qq\t900
嗯\tn\t700
略\tlüe\t600
很长很长的词\ta a a a a a a a a a a a a a\t500
3Q\tsan q\t400
你好\tni hao\t1000
低权重\tdi quan zhong\t1
";

    #[test]
    fn converts_sample_dictionary() {
        let (kvd, stats) = convert(&[SAMPLE], &table(), &ImportOptions::default());
        assert!(kvd.starts_with("# srf-lexicon v1"));
        assert!(kvd.contains("你好\tni hao\t333885"), "重复行要合并: {kvd}");
        assert!(kvd.contains("中国\tzhong guo\t500000"));
        assert!(kvd.contains("嗯\ten\t700"), "n 要归一成 en");
        assert!(kvd.contains("略\tlve\t600"), "ü 要归一成 v");
        assert_eq!(stats.dropped_syllable, 2, "`qq` 与 `q` 都不是合法音节");
        assert_eq!(stats.dropped_long, 1);
        assert_eq!(stats.merged, 1);
        assert_eq!(stats.aliased, 1);
        assert_eq!(stats.kept, 5, "实际: {kvd}");
    }

    #[test]
    fn output_is_sorted_by_weight() {
        let (kvd, _) = convert(&[SAMPLE], &table(), &ImportOptions::default());
        let weights: Vec<i64> = kvd
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.rsplit('\t').next().and_then(|w| w.parse().ok()))
            .collect();
        assert!(
            weights.windows(2).all(|w| w[0] >= w[1]),
            "必须降序: {weights:?}"
        );
    }

    #[test]
    fn clamps_meme_weights() {
        let src = "某词\tmou ci\t19260817\n正常词\tzheng chang ci\t1000\n";
        let opts = ImportOptions {
            max_weight: 1_000_000.0,
            ..Default::default()
        };
        let (kvd, stats) = convert(&[src], &table(), &opts);
        assert_eq!(stats.clamped, 1);
        assert!(kvd.contains("某词\tmou ci\t1000000"), "{kvd}");
        assert!(kvd.contains("正常词\tzheng chang ci\t1000"));
    }

    #[test]
    fn zero_and_missing_weight_survive() {
        let src = "无权重\twu quan zhong\n零权重\tling quan zhong\t0\n";
        let (kvd, _) = convert(&[src], &table(), &ImportOptions::default());
        assert!(kvd.contains("无权重\twu quan zhong\t1"));
        assert!(kvd.contains("零权重\tling quan zhong\t0"));
    }

    #[test]
    fn non_cjk_can_be_dropped() {
        let src = "3Q\tsan qiu\t400\n汉字\than zi\t300\n";
        let keep = convert(&[src], &table(), &ImportOptions::default());
        assert!(keep.0.contains("3Q"), "默认保留夹杂字母的词");
        let opts = ImportOptions {
            keep_non_cjk: false,
            ..Default::default()
        };
        let (kvd, stats) = convert(&[src], &table(), &opts);
        assert_eq!(stats.dropped_chars, 1);
        assert!(!kvd.contains("3Q"));
        assert!(kvd.contains("汉字"));
    }

    #[test]
    fn min_weight_filters_noise() {
        let src = "噪声\tsao sheng\t1\n真词\tzhen ci\t500\n";
        let opts = ImportOptions {
            min_weight: 10.0,
            ..Default::default()
        };
        let (kvd, stats) = convert(&[src], &table(), &opts);
        assert_eq!(stats.dropped_weight, 1);
        assert!(!kvd.contains("噪声"));
        assert!(kvd.contains("真词"));
    }

    #[test]
    fn multi_source_merge() {
        let a = "你好\tni hao\t100\n";
        let b = "你好\tni hao\t50\n世界\tshi jie\t80\n";
        let (kvd, stats) = convert(&[a, b], &table(), &ImportOptions::default());
        assert_eq!(stats.kept, 2);
        assert!(kvd.contains("你好\tni hao\t150"), "{kvd}");
        assert!(kvd.contains("世界\tshi jie\t80"));
    }
}
