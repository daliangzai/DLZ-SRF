//! 拆字 / 部件反查：输入 `uu` + 部件拼音（如 `uunvzi`）查由这些部件组成的字。
//!
//! 码表来自 rime-ice 的 `radical_pinyin.dict.yaml`（mirtlecn/rime_radical_pinyin），
//! 已压缩成 `data/radicals.txt`：每行 `部件拼音<Tab>候选字（按权重从高到低）`。
//! 输入会被 TIP 统一转小写，所以触发前缀是 `uu`（用户敲 `uU` 得到同样效果）。

use crate::{Candidate, CandidateKind};
use std::collections::BTreeMap;
use std::sync::OnceLock;

static RAW: &str = include_str!("../../../data/radicals.txt");

static TABLE: OnceLock<BTreeMap<String, Vec<char>>> = OnceLock::new();

fn table() -> &'static BTreeMap<String, Vec<char>> {
    TABLE.get_or_init(|| {
        let mut map = BTreeMap::new();
        for line in RAW.lines() {
            let Some((code, chars)) = line.split_once('\t') else {
                continue;
            };
            if code.is_empty() {
                continue;
            }
            map.insert(code.to_string(), chars.chars().collect());
        }
        map
    })
}

/// 查部件组合。`query` 是去掉 `uu` 前缀后的部分（可带分隔符）。
pub fn lookup(query: &str, full_input_len: usize, limit: usize) -> Vec<Candidate> {
    if limit == 0 {
        return Vec::new();
    }
    let key: String = query
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .flat_map(|c| c.to_lowercase())
        .collect();
    if key.is_empty() {
        return Vec::new();
    }
    let t = table();
    let mut chars: Vec<char> = Vec::new();
    // 先精确匹配，找不到再按编码前缀补全
    if let Some(exact) = t.get(&key) {
        chars.extend(exact.iter().copied());
    } else {
        // 前缀补全：短编码优先（`nvz` 先给 `nvzi` 这组完整组合，而不是更长的码）
        let mut keys: Vec<&String> = Vec::new();
        for code in t.range(key.clone()..).map(|(code, _)| code) {
            if !code.starts_with(&key) {
                break;
            }
            keys.push(code);
        }
        keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        'outer: for code in keys {
            let Some(list) = t.get(code) else { continue };
            for &c in list {
                if !chars.contains(&c) {
                    chars.push(c);
                    if chars.len() >= limit {
                        break 'outer;
                    }
                }
            }
        }
    }
    chars
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(i, c)| Candidate {
            text: c.to_string(),
            score: 1000.0 - i as f32,
            kind: CandidateKind::Plugin,
            consumed: full_input_len,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radical_lookup_finds_hao() {
        let hits = lookup("nvzi", 6, 9);
        assert_eq!(
            hits.first().map(|c| c.text.as_str()),
            Some("好"),
            "{hits:?}"
        );
        assert_eq!(hits[0].consumed, 6);
        let prefix = lookup("nvz", 5, 9);
        assert!(prefix.iter().any(|c| c.text == "好"), "{prefix:?}");
    }
}
