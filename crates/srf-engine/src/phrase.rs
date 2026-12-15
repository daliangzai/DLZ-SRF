//! 自定义短语：`<user_dir>/phrases.txt` 里的 `短语<Tab>编码[<Tab>权重]`。
//!
//! 编码可以不是合法拼音（`u` → 有、邮箱前缀 → 完整地址等）。输入串与编码
//! 前缀匹配就出候选，匹配到的候选排在普通候选之前，选中即整条上屏。

use crate::{Candidate, CandidateKind};
use std::path::{Path, PathBuf};

pub const PHRASE_FILE: &str = "phrases.txt";

#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub text: String,
    /// 归一化后的编码：小写、去掉拼音分隔符。
    pub code: String,
    pub weight: f32,
}

#[derive(Debug, Clone, Default)]
pub struct PhraseBook {
    entries: Vec<Phrase>,
}

pub fn path_in(user_dir: &Path) -> PathBuf {
    user_dir.join(PHRASE_FILE)
}

impl PhraseBook {
    pub fn load(user_dir: &Path) -> Self {
        let path = path_in(user_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches(['\r', '\n']);
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(text), Some(code)) = (parts.next(), parts.next()) else {
                continue;
            };
            let text = text.trim();
            let code = normalize_code(code);
            if text.is_empty() || code.is_empty() {
                continue;
            }
            let weight = parts
                .next()
                .and_then(|w| w.trim().parse::<f32>().ok())
                .unwrap_or(1.0);
            entries.push(Phrase {
                text: text.to_string(),
                code,
                weight,
            });
        }
        Self { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Phrase] {
        &self.entries
    }

    /// 输入串命中的短语候选：编码以输入为前缀（输入是完整编码也算）。
    pub fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        if self.entries.is_empty() || limit == 0 {
            return Vec::new();
        }
        let norm = normalize_code(input);
        if norm.is_empty() {
            return Vec::new();
        }
        let consumed = input.len();
        let mut hits: Vec<&Phrase> = self
            .entries
            .iter()
            .filter(|p| p.code.starts_with(&norm))
            .collect();
        // 编码短的优先（完整命中），同长度按权重从高到低，保持文件顺序作最后判据
        hits.sort_by(|a, b| {
            a.code
                .len()
                .cmp(&b.code.len())
                .then_with(|| b.weight.total_cmp(&a.weight))
        });
        let mut out = Vec::new();
        for p in hits {
            if out.len() >= limit {
                break;
            }
            if out
                .iter()
                .any(|c: &Candidate| c.text == p.text && c.consumed == consumed)
            {
                continue;
            }
            out.push(Candidate {
                text: p.text.clone(),
                // 自定义短语要压过普通词频，具体分数不参与二次排序
                score: 1_000_000.0 + p.weight,
                kind: CandidateKind::Plugin,
                consumed,
            });
        }
        out
    }
}

fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 新增或覆盖一条短语（同编码同文本覆盖权重）。
pub fn add(user_dir: &Path, text: &str, code: &str, weight: f32) -> Result<(), String> {
    let text = text.trim();
    let code = normalize_code(code);
    if text.is_empty() || code.is_empty() {
        return Err("短语文本与编码都不能为空".into());
    }
    if text.contains('\t') || text.contains('\n') || text.contains('\r') {
        return Err("短语文本不能包含制表符或换行".into());
    }
    let mut book = PhraseBook::load(user_dir);
    if let Some(existing) = book
        .entries
        .iter_mut()
        .find(|p| p.text == text && p.code == code)
    {
        existing.weight = weight;
    } else {
        book.entries.push(Phrase {
            text: text.to_string(),
            code,
            weight,
        });
    }
    save_entries(user_dir, &book.entries)
}

/// 删除匹配的短语；`pattern` 命中文本或编码任意一个即可。
pub fn remove(user_dir: &Path, pattern: &str) -> Result<usize, String> {
    let pattern = pattern.trim();
    let norm = normalize_code(pattern);
    let mut book = PhraseBook::load(user_dir);
    let before = book.entries.len();
    book.entries
        .retain(|p| !(p.text == pattern || (!norm.is_empty() && p.code == norm)));
    let removed = before - book.entries.len();
    if removed == 0 {
        return Err(format!("没有找到匹配「{pattern}」的短语"));
    }
    save_entries(user_dir, &book.entries)?;
    Ok(removed)
}

/// 按「文本 + 编码」精确删除一条短语，不会误删同编码的其他条目。
pub fn remove_exact(user_dir: &Path, text: &str, code: &str) -> Result<(), String> {
    let code = normalize_code(code);
    let mut book = PhraseBook::load(user_dir);
    let before = book.entries.len();
    book.entries.retain(|p| !(p.text == text && p.code == code));
    if book.entries.len() == before {
        return Err(format!("没有找到短语「{text}」"));
    }
    save_entries(user_dir, &book.entries)
}

/// 修改一条已有短语：按「旧文本 + 旧编码」定位，换成新的文本/编码/权重。
pub fn replace(
    user_dir: &Path,
    old_text: &str,
    old_code: &str,
    text: &str,
    code: &str,
    weight: f32,
) -> Result<(), String> {
    let text = text.trim();
    let code = normalize_code(code);
    if text.is_empty() || code.is_empty() {
        return Err("短语文本与编码都不能为空".into());
    }
    if text.contains('\t') || text.contains('\n') || text.contains('\r') {
        return Err("短语文本不能包含制表符或换行".into());
    }
    let old_norm = normalize_code(old_code);
    let mut book = PhraseBook::load(user_dir);
    let Some(pos) = book
        .entries
        .iter()
        .position(|p| p.text == old_text && p.code == old_norm)
    else {
        return Err(format!("找不到短语「{old_text}」"));
    };
    book.entries.remove(pos);
    if let Some(existing) = book
        .entries
        .iter_mut()
        .find(|p| p.text == text && p.code == code)
    {
        existing.weight = weight;
    } else {
        book.entries.insert(
            pos.min(book.entries.len()),
            Phrase {
                text: text.to_string(),
                code,
                weight,
            },
        );
    }
    save_entries(user_dir, &book.entries)
}

/// 确保短语文件存在（打开给用户编辑前用）。
pub fn ensure_file(user_dir: &Path) -> std::io::Result<PathBuf> {
    let path = path_in(user_dir);
    if !path.is_file() {
        save_entries(user_dir, &[]).map_err(std::io::Error::other)?;
    }
    Ok(path)
}

fn save_entries(user_dir: &Path, entries: &[Phrase]) -> Result<(), String> {
    std::fs::create_dir_all(user_dir).map_err(|e| e.to_string())?;
    let mut body = String::from(
        "# DLZ-SRF 自定义短语：短语<Tab>编码[<Tab>权重]\n\
# 编码可以不是合法拼音；输入编码或其前缀时置顶出现。\n",
    );
    for p in entries {
        body.push_str(&format!("{}\t{}\t{}\n", p.text, p.code, p.weight));
    }
    std::fs::write(path_in(user_dir), body).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_prefix() {
        let book = PhraseBook::parse("# comment\n你好\tni hao\n邮箱\tmy_mail\t5\n一个\tig\n");
        assert_eq!(book.entries().len(), 3);
        // "nih" 在归一化后不算前缀（编码是 nihao）；"my" 命中邮箱
        let hit = book.candidates("my", 9);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].text, "邮箱");
        assert_eq!(hit[0].kind, CandidateKind::Plugin);
        let hit = book.candidates("u", 9);
        assert!(hit.is_empty());
        let hit = book.candidates("i", 9);
        assert_eq!(hit[0].text, "一个");
        assert_eq!(hit[0].consumed, 1);
    }

    #[test]
    fn add_remove_roundtrip() {
        let dir = std::env::temp_dir().join(format!("srf-phrase-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        add(&dir, "我的邮箱", "mail", 2.0).unwrap();
        add(&dir, "我的邮箱", "mail", 9.0).unwrap();
        let book = PhraseBook::load(&dir);
        assert_eq!(book.entries().len(), 1);
        assert_eq!(book.entries()[0].weight, 9.0);
        assert_eq!(remove(&dir, "mail").unwrap(), 1);
        assert!(PhraseBook::load(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_updates_an_existing_entry() {
        let dir = std::env::temp_dir().join(format!("srf-phrase-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        add(&dir, "旧文本", "old", 1.0).unwrap();
        add(&dir, "另一条", "other", 1.0).unwrap();
        replace(&dir, "旧文本", "old", "新文本", "new", 4.0).unwrap();
        let book = PhraseBook::load(&dir);
        assert_eq!(book.entries().len(), 2);
        assert_eq!(book.entries()[0].text, "新文本");
        assert_eq!(book.entries()[0].code, "new");
        assert_eq!(book.entries()[0].weight, 4.0);
        assert_eq!(book.entries()[1].text, "另一条");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
