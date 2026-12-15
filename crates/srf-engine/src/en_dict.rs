//! 英文词库：从雾凇拼音的 `en.dict.yaml` 提取的常见单词表，按前缀补全。
//!
//! 词表按权重顺序保存在 `data/en_dict.txt`，每行一个单词（保留原始大小写）。
//! 启动后第一次用到时解析一次。

use std::collections::BTreeMap;
use std::sync::OnceLock;

static RAW: &str = include_str!("../../../data/en_dict.txt");

#[derive(Debug)]
struct EnDict {
    /// 小写形式 → 按词表顺序排列的原始写法。
    by_lower: BTreeMap<String, Vec<(usize, String)>>,
}

static DICT: OnceLock<EnDict> = OnceLock::new();

fn dict() -> &'static EnDict {
    DICT.get_or_init(|| {
        let mut by_lower: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
        for (rank, line) in RAW.lines().enumerate() {
            let word = line.trim();
            if word.is_empty() {
                continue;
            }
            by_lower
                .entry(word.to_ascii_lowercase())
                .or_default()
                .push((rank, word.to_string()));
        }
        for variants in by_lower.values_mut() {
            variants.sort_by_key(|(rank, _)| *rank);
        }
        EnDict { by_lower }
    })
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
    let mut hits: Vec<(usize, &str)> = Vec::new();
    for (lower, variants) in d.by_lower.range(key.clone()..) {
        if !lower.starts_with(&key) {
            break;
        }
        for (rank, word) in variants {
            hits.push((*rank, word.as_str()));
            if hits.len() > limit * 8 {
                break;
            }
        }
    }
    hits.sort_by_key(|(rank, _)| *rank);
    // 同一小写形式的变体只保留第一个，避免 AA/aa 之类重复占满候选
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, word) in hits {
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
}
