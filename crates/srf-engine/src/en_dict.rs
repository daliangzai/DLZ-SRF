//! 英文词库：从雾凇拼音的 `en.dict.yaml` 提取的常见单词表，按前缀补全。
//!
//! 词表按权重顺序保存在 `data/en_dict.txt`，每行一个单词（保留原始大小写）。
//! 启动后第一次用到时解析一次。

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

static RAW: &str = include_str!("../../../data/en_dict.txt");

#[derive(Debug)]
struct EnDict {
    /// 小写形式 → (词表顺序, 原始写法, 权重)。
    by_lower: BTreeMap<String, Vec<(usize, String, u32)>>,
}

static DICT: OnceLock<EnDict> = OnceLock::new();
static USER: OnceLock<RwLock<EnDict>> = OnceLock::new();

fn parse_words<'a>(sources: impl IntoIterator<Item = &'a str>) -> EnDict {
    let mut by_lower: BTreeMap<String, Vec<(usize, String, u32)>> = BTreeMap::new();
    let mut rank = 0;
    for source in sources {
        for line in source.lines() {
            let (word, weight) = line
                .split_once('\t')
                .map_or((line, None), |(word, weight)| {
                    (word, weight.trim().parse::<u32>().ok())
                });
            let word = word.trim();
            if word.is_empty()
                || word.starts_with('#')
                || !word.bytes().all(|b| b.is_ascii_alphabetic())
            {
                continue;
            }
            by_lower
                .entry(word.to_ascii_lowercase())
                .or_default()
                .push((rank, word.to_string(), weight.unwrap_or(1)));
            rank += 1;
        }
    }
    for variants in by_lower.values_mut() {
        variants.sort_by_key(|(rank, _, _)| *rank);
    }
    EnDict { by_lower }
}

fn dict() -> &'static EnDict {
    DICT.get_or_init(|| parse_words([RAW]))
}

/// 用所有启用词库的合并文本替换用户英文词表；空文本清除旧词条。
pub fn load_user_words(source: &str) {
    let lock = USER.get_or_init(|| RwLock::new(parse_words(std::iter::empty())));
    let extra = parse_words([source]);
    *lock.write().expect("英文词库锁中毒") = extra;
}

/// 输入前缀命中的英文单词，按词表原顺序（越靠前越常用）返回。
pub fn prefix_candidates(input: &str, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let key = input.to_ascii_lowercase();
    if key.len() < 2 || !key.bytes().all(|b| b.is_ascii_lowercase()) {
        return Vec::new();
    }
    let d = dict();
    let user = USER.get_or_init(|| RwLock::new(parse_words(std::iter::empty())));
    let mut hits: Vec<(u32, usize, &str)> = Vec::new();
    for (lower, variants) in d.by_lower.range(key.clone()..) {
        if !lower.starts_with(&key) {
            break;
        }
        for (rank, word, weight) in variants {
            hits.push((*weight, *rank, word.as_str()));
        }
    }
    let user = user.read().expect("英文词库锁中毒");
    for (lower, variants) in user.by_lower.range(key.clone()..) {
        if !lower.starts_with(&key) {
            break;
        }
        for (rank, word, weight) in variants {
            hits.push((*weight, *rank, word.as_str()));
        }
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    // 同一小写形式的变体只保留第一个，避免 AA/aa 之类重复占满候选
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, _, word) in hits {
        let lower = word.to_ascii_lowercase();
        if seen.insert(lower) {
            out.push(word.to_string());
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
    use std::sync::Mutex;

    static USER_TEST_LOCK: Mutex<()> = Mutex::new(());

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
        let _guard = USER_TEST_LOCK.lock().unwrap();
        load_user_words("zzqalpha\t3\nzzqbeta\t1\nzzqgamma\t5");
        assert_eq!(
            prefix_candidates("zzq", 10),
            ["zzqgamma", "zzqalpha", "zzqbeta"]
        );
        load_user_words("");
    }
}
