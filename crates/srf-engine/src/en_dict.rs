//! 英文词库：从雾凇拼音的 `en.dict.yaml` 提取的常见单词表，按前缀补全。
//!
//! 词表按权重顺序保存在 `data/en_dict.txt`，每行一个单词（保留原始大小写）。
//! 启动后第一次用到时解析一次。
//!
//! 内置词表编译进二进制（`&'static str`），解析时直接借用原文，不再给每个
//! 键和拼写各分配一份堆内存；只有导入词库里的动态英文词才拷贝成 `Cow::Owned`。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

static RAW: &str = include_str!("../../../data/en_dict.txt");

type Variant<'a> = (usize, Cow<'a, str>, u32);

#[derive(Debug)]
struct EnDict<'a> {
    /// 小写形式 → (词表顺序, 原始写法, 权重)。
    by_lower: BTreeMap<Cow<'a, str>, Vec<Variant<'a>>>,
}

static DICT: OnceLock<EnDict<'static>> = OnceLock::new();
static USER: OnceLock<RwLock<EnDict<'static>>> = OnceLock::new();

fn empty_dict() -> EnDict<'static> {
    EnDict {
        by_lower: BTreeMap::new(),
    }
}

/// 拆一行 `单词\t权重`。注释、空行和非纯字母词返回 `None`。
fn clean_line(line: &str) -> Option<(&str, u32)> {
    let (word, weight) = line
        .split_once('\t')
        .map_or((line, None), |(word, weight)| {
            (word, weight.trim().parse::<u32>().ok())
        });
    let word = word.trim();
    if word.is_empty() || word.starts_with('#') || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some((word, weight.unwrap_or(1)))
}

/// 解析内置词表：键和拼写都借用静态文本，全小写的常见词不再分配。
fn parse_static(source: &'static str) -> EnDict<'static> {
    let mut by_lower: BTreeMap<Cow<'static, str>, Vec<Variant<'static>>> = BTreeMap::new();
    let mut rank = 0;
    for line in source.lines() {
        let Some((word, weight)) = clean_line(line) else {
            continue;
        };
        let key = if word.bytes().all(|b| !b.is_ascii_uppercase()) {
            Cow::Borrowed(word)
        } else {
            Cow::Owned(word.to_ascii_lowercase())
        };
        by_lower
            .entry(key)
            .or_default()
            .push((rank, Cow::Borrowed(word), weight));
        rank += 1;
    }
    sort_variants(&mut by_lower);
    EnDict { by_lower }
}

/// 解析动态来源（导入词库里的英文词），换成本结构自有的字符串。
fn parse_owned(source: &str) -> EnDict<'static> {
    let mut by_lower: BTreeMap<Cow<'static, str>, Vec<Variant<'static>>> = BTreeMap::new();
    let mut rank = 0;
    for line in source.lines() {
        let Some((word, weight)) = clean_line(line) else {
            continue;
        };
        by_lower
            .entry(Cow::Owned(word.to_ascii_lowercase()))
            .or_default()
            .push((rank, Cow::Owned(word.to_string()), weight));
        rank += 1;
    }
    sort_variants(&mut by_lower);
    EnDict { by_lower }
}

fn sort_variants<'a>(by_lower: &mut BTreeMap<Cow<'a, str>, Vec<Variant<'a>>>) {
    for variants in by_lower.values_mut() {
        variants.sort_by_key(|(rank, _, _)| *rank);
    }
}

fn dict() -> &'static EnDict<'static> {
    DICT.get_or_init(|| parse_static(RAW))
}

/// 用所有启用词库的合并文本替换用户英文词表；空文本清除旧词条。
pub fn load_user_words(source: &str) {
    let lock = USER.get_or_init(|| RwLock::new(empty_dict()));
    let extra = parse_owned(source);
    *lock.write().expect("英文词库锁中毒") = extra;
}

/// 输入前缀命中的英文单词，按词表原顺序（越靠前越常用）返回。
pub fn prefix_candidates(input: &str, limit: usize) -> Vec<String> {
    weighted_prefix_candidates(input, limit)
        .into_iter()
        .map(|(word, _)| word)
        .collect()
}

/// 保留词库权重，供中英文候选使用同一对数分数尺度。
pub fn weighted_prefix_candidates(input: &str, limit: usize) -> Vec<(String, u32)> {
    if limit == 0 {
        return Vec::new();
    }
    let key = input.to_ascii_lowercase();
    if key.len() < 2 || !key.bytes().all(|b| b.is_ascii_lowercase()) {
        return Vec::new();
    }
    let d = dict();
    let user = USER.get_or_init(|| RwLock::new(empty_dict()));
    let user = user.read().expect("英文词库锁中毒");
    prefix_from_dicts(&key, limit, d, &user)
}

fn prefix_from_dicts(
    key: &str,
    limit: usize,
    d: &EnDict<'_>,
    user: &EnDict<'_>,
) -> Vec<(String, u32)> {
    let mut hits: Vec<(u32, usize, &str)> = Vec::new();
    let start = Cow::Borrowed(key);
    for (lower, variants) in d.by_lower.range(start.clone()..) {
        if !lower.starts_with(key) {
            break;
        }
        for (rank, word, weight) in variants {
            hits.push((*weight, *rank, word.as_ref()));
        }
    }
    for (lower, variants) in user.by_lower.range(start..) {
        if !lower.starts_with(key) {
            break;
        }
        for (rank, word, weight) in variants {
            hits.push((*weight, *rank, word.as_ref()));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    // 同一小写形式的变体只保留第一个，避免 AA/aa 之类重复占满候选
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (weight, _, word) in hits {
        let lower = word.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push((word.to_string(), weight));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_matches_common_words() {
        let hits = prefix_candidates("aban", 5);
        assert!(
            hits.iter().any(|w| w.eq_ignore_ascii_case("abandon")),
            "{hits:?}"
        );
        assert!(hits.len() <= 5);
        assert!(prefix_candidates("a", 5).is_empty(), "单字母太吵不补全");
    }

    #[test]
    fn weighted_user_words_rank_above_lower_weight_words() {
        let user = parse_owned("zzqalpha\t3\nzzqbeta\t1\nzzqgamma\t5");
        assert_eq!(
            prefix_from_dicts("zzq", 10, &empty_dict(), &user),
            [
                ("zzqgamma".into(), 5),
                ("zzqalpha".into(), 3),
                ("zzqbeta".into(), 1)
            ]
        );
    }
}
