//! 用户学习层：记录你选了哪个候选、上一句之后接什么。
//!
//! 存的是**词的文本**而不是词条 id。这样重建词库（导入新版公开词表、重新校准搜狗数据）
//! 之后学习记录依然有效——id 会变，文本不会。
//!
//! 落盘格式是纯文本，一行一条，方便你直接看、直接删：
//!
//! ```text
//! # srf-learning v1
//! w	你好	42          # 词 你好 被选过 42 次
//! p	你好	世界	7      # 你好 之后选 世界 7 次
//! u	张三丰	zhang san feng   # 自造词：张三丰 的拼音是 zhang san feng
//! o	你好	+1.50           # 右键手动调权：候选 你好 的权重偏移
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 学习数据。
#[derive(Debug, Clone, Default)]
pub struct Learning {
    /// 词文本 → 被选中次数。
    words: HashMap<String, u32>,
    /// (前一个词, 当前词) → 连续次数。
    pairs: HashMap<(String, String), u32>,
    /// 自造词：词文本 → 音节串（空格分开）。
    ///
    /// 这里只记「哪个字配哪串拼音」；自造词默认加 8 分，排序也叠加
    /// `words` 里的选择次数。词库重建（换公开词表、重新解析搜狗数据）
    /// 之后这些词照样能插回去——和 `words` 一样按文本存而不是按词条 id。
    phrases: HashMap<String, String>,
    /// 右键手动调权：词文本 → 权重偏移（正数提升，负数降低）。
    weights: HashMap<String, f32>,
    dirty: bool,
}

/// 单个词的学习分上限。超过之后不再增加，避免用了五年的词永远压在第一。
const MAX_BOOST: f32 = 8.0;
/// 右键每点一次「提升/降低权重」的偏移量。
pub const WEIGHT_STEP: f32 = 1.5;
pub const MAX_OVERRIDE: f32 = 9.0;

impl Learning {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn word_count(&self) -> usize {
        self.words.len()
    }

    /// 已上屏至少三次的英文词，供英文前缀补全使用；按学习分（次数 + 右键调权）
    /// 从高到低排，和中文候选的升权口径一致。
    pub fn english_prefix(&self, prefix: &str, limit: usize) -> Vec<String> {
        if prefix.len() < 2 || limit == 0 || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Vec::new();
        }
        let prefix = prefix.to_ascii_lowercase();
        let mut matches: Vec<_> = self
            .words
            .iter()
            .filter(|(word, count)| {
                **count >= 3
                    && word.len() >= 2
                    && word.bytes().all(|b| b.is_ascii_alphabetic())
                    && word.to_ascii_lowercase().starts_with(&prefix)
            })
            .collect();
        matches.sort_by(|a, b| {
            self.boost(b.0)
                .total_cmp(&self.boost(a.0))
                .then_with(|| b.1.cmp(a.1))
                .then_with(|| a.0.cmp(b.0))
        });
        matches
            .into_iter()
            .take(limit)
            .map(|(word, _)| word.clone())
            .collect()
    }

    pub fn pair_count(&self) -> usize {
        self.pairs.len()
    }

    /// 记录一次上屏。
    pub fn observe(&mut self, chosen: &str, previous: Option<&str>) {
        if chosen.is_empty() {
            return;
        }
        *self.words.entry(chosen.to_string()).or_insert(0) += 1;
        if let Some(prev) = previous.filter(|p| !p.is_empty() && *p != chosen) {
            *self
                .pairs
                .entry((prev.to_string(), chosen.to_string()))
                .or_insert(0) += 1;
        }
        self.dirty = true;
    }

    /// 词的加分 = 自造词默认分 + 学习次数（对数曲线）+ 右键手动调权。
    /// 第 1 次和第 2 次的差距大，第 100 次和第 101 次几乎没差别。
    pub fn boost(&self, word: &str) -> f32 {
        let n = self.words.get(word).copied().unwrap_or(0);
        let learned = if n == 0 {
            0.0
        } else {
            (1.0 + n as f32).ln().min(MAX_BOOST)
        };
        let phrase_default = if self.phrases.contains_key(word) {
            8.0
        } else {
            0.0
        };
        learned + phrase_default + self.weight_override(word)
    }

    /// 右键手动调权偏移；没调过返回 0。
    pub fn weight_override(&self, word: &str) -> f32 {
        self.weights.get(word).copied().unwrap_or(0.0)
    }

    /// 调整一个候选的权重：`delta` 为正提升，为负降低。返回调整后的偏移量。
    /// 幅度夹在 `[-MAX_OVERRIDE, MAX_OVERRIDE]`；回到 0 时删掉记录。
    pub fn adjust_weight(&mut self, word: &str, delta: f32) -> f32 {
        if word.is_empty() || delta == 0.0 {
            return self.weight_override(word);
        }
        let next = (self.weight_override(word) + delta).clamp(-MAX_OVERRIDE, MAX_OVERRIDE);
        if next.abs() < 0.005 {
            self.weights.remove(word);
            0.0
        } else {
            self.weights.insert(word.to_string(), next);
            self.dirty = true;
            next
        }
    }

    /// 搭配加分：`prev` 之后出现过 `cur`。
    pub fn pair_boost(&self, prev: &str, cur: &str) -> f32 {
        let n = self
            .pairs
            .get(&(prev.to_string(), cur.to_string()))
            .copied()
            .unwrap_or(0);
        if n == 0 {
            return 0.0;
        }
        (1.0 + n as f32).ln().min(MAX_BOOST)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn phrase_count(&self) -> usize {
        self.phrases.len()
    }

    pub fn has_phrase(&self, text: &str) -> bool {
        self.phrases.contains_key(text)
    }

    /// 记一个自造词。`syllables` 是空格分开的音节（`zhang san feng`）。
    ///
    /// 同一个词换了拼音（多音字、重新分词）时覆盖旧的：文本才是身份，
    /// 一个词不该有两条拼音互相抢候选。
    pub fn remember_phrase(&mut self, text: &str, syllables: &str) -> bool {
        if text.is_empty() || syllables.is_empty() {
            return false;
        }
        if self.phrases.get(text).is_some_and(|old| old == syllables) {
            return false;
        }
        self.phrases.insert(text.to_string(), syllables.to_string());
        self.dirty = true;
        true
    }

    /// 全部自造词，`(词, 音节串)`。引擎启动时按它把词插回词库。
    pub fn phrases(&self) -> Vec<(String, String)> {
        self.phrases
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// 借用遍历自造词，给候选计算用，避免每次按键都克隆整张表。
    pub fn phrase_entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.phrases
            .iter()
            .map(|(text, syllables)| (text.as_str(), syllables.as_str()))
    }

    pub fn clear(&mut self) {
        self.words.clear();
        self.pairs.clear();
        self.phrases.clear();
        self.weights.clear();
        self.dirty = true;
    }

    /// 忘记一个词（用户删词）。
    pub fn forget(&mut self, word: &str) {
        if self.words.remove(word).is_some() {
            self.dirty = true;
        }
        if self.phrases.remove(word).is_some() {
            self.dirty = true;
        }
        if self.weights.remove(word).is_some() {
            self.dirty = true;
        }
        let before = self.pairs.len();
        self.pairs.retain(|(a, b), _| a != word && b != word);
        if self.pairs.len() != before {
            self.dirty = true;
        }
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(e) => return Err(e),
        };
        Ok(Self::parse(&text))
    }

    pub fn parse(text: &str) -> Self {
        let mut out = Self::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            match parts.as_slice() {
                ["w", word, count] => {
                    if let Ok(n) = count.trim().parse() {
                        out.words.insert((*word).to_string(), n);
                    }
                }
                ["p", a, b, count] => {
                    if let Ok(n) = count.trim().parse() {
                        out.pairs.insert(((*a).to_string(), (*b).to_string()), n);
                    }
                }
                ["u", word, syllables] => {
                    let syllables = syllables.trim();
                    if !word.is_empty() && !syllables.is_empty() {
                        out.phrases
                            .insert((*word).to_string(), syllables.to_string());
                    }
                }
                ["o", word, delta] => {
                    if !word.is_empty() {
                        if let Ok(v) = delta.trim().parse::<f32>() {
                            let v = v.clamp(-MAX_OVERRIDE, MAX_OVERRIDE);
                            if v.abs() >= 0.005 {
                                out.weights.insert((*word).to_string(), v);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# srf-learning v1\n");
        // 排序保证输出确定，git diff 干净
        let mut words: Vec<_> = self.words.iter().collect();
        words.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for (w, n) in words {
            s.push_str(&format!("w\t{w}\t{n}\n"));
        }
        let mut pairs: Vec<_> = self.pairs.iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        for ((a, b), n) in pairs {
            s.push_str(&format!("p\t{a}\t{b}\t{n}\n"));
        }
        let mut phrases: Vec<_> = self.phrases.iter().collect();
        phrases.sort_by(|a, b| a.0.cmp(b.0));
        for (word, syllables) in phrases {
            s.push_str(&format!("u\t{word}\t{syllables}\n"));
        }
        let mut weights: Vec<_> = self.weights.iter().collect();
        weights.sort_by(|a, b| a.0.cmp(b.0));
        for (word, delta) in weights {
            s.push_str(&format!("o\t{word}\t{delta:+.2}\n"));
        }
        s
    }

    /// 原子保存。先写 `.tmp` 再改名，断电不会留下半个文件。
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        if !self.dirty && path.exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = tmp_path(path);
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)?;
        self.dirty = false;
        Ok(())
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boost_grows_with_use_and_saturates() {
        let mut l = Learning::new();
        assert_eq!(l.boost("你好"), 0.0, "没选过不加分");
        l.observe("你好", None);
        let one = l.boost("你好");
        assert!(one > 0.0);
        for _ in 0..1000 {
            l.observe("你好", None);
        }
        let many = l.boost("你好");
        assert!(many > one);
        assert!(many <= MAX_BOOST, "加分必须有上限，实际 {many}");
    }

    #[test]
    fn pair_boost_recorded() {
        let mut l = Learning::new();
        l.observe("你好", Some("说"));
        assert!(l.pair_boost("说", "你好") > 0.0);
        assert_eq!(l.pair_boost("你好", "说"), 0.0, "方向不能反");
    }

    #[test]
    fn roundtrip_text() {
        let mut l = Learning::new();
        l.observe("你好", None);
        l.observe("世界", Some("你好"));
        let text = l.to_text();
        let back = Learning::parse(&text);
        assert_eq!(back.boost("你好"), l.boost("你好"));
        assert_eq!(
            back.pair_boost("你好", "世界"),
            l.pair_boost("你好", "世界")
        );
    }

    #[test]
    fn save_load_atomic() {
        let dir = std::env::temp_dir().join(format!("srf-learn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("learning.txt");
        let mut l = Learning::new();
        l.observe("测试", None);
        l.save(&path).unwrap();
        assert!(path.exists());
        assert!(!tmp_path(&path).exists(), "临时文件应已改名");
        let back = Learning::load(&path).unwrap();
        assert_eq!(back.word_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_removes_word_and_its_pairs() {
        let mut l = Learning::new();
        l.observe("坏词", Some("前"));
        l.observe("好词", None);
        l.forget("坏词");
        assert_eq!(l.boost("坏词"), 0.0);
        assert_eq!(l.pair_boost("前", "坏词"), 0.0);
        assert!(l.boost("好词") > 0.0);
    }

    #[test]
    fn phrases_roundtrip() {
        let mut l = Learning::new();
        assert!(l.remember_phrase("张三丰", "zhang san feng"));
        // 同样的词、同样的拼音：不重复写盘
        assert!(!l.remember_phrase("张三丰", "zhang san feng"));
        // 换了拼音要覆盖，不能同一个词两条拼音抢候选
        assert!(l.remember_phrase("张三丰", "zhang shan feng"));
        assert_eq!(l.phrase_count(), 1);

        let text = l.to_text();
        let back = Learning::parse(&text);
        assert_eq!(
            back.phrases(),
            vec![("张三丰".to_string(), "zhang shan feng".to_string())]
        );
    }

    #[test]
    fn forget_also_drops_the_phrase() {
        let mut l = Learning::new();
        l.remember_phrase("张三丰", "zhang san feng");
        l.forget("张三丰");
        assert_eq!(l.phrase_count(), 0, "删词要连自造词一起删，否则还会冒出来");
    }

    #[test]
    fn weight_adjustment_changes_boost_and_roundtrips() {
        let mut l = Learning::new();
        assert_eq!(l.weight_override("你好"), 0.0);
        let up = l.adjust_weight("你好", WEIGHT_STEP);
        assert!(up > 0.0);
        assert!(l.boost("你好") > 0.0);
        let back = Learning::parse(&l.to_text());
        assert!((back.weight_override("你好") - up).abs() < 0.01);
        // 降低到负值，且总幅度有上限
        for _ in 0..100 {
            l.adjust_weight("你好", -WEIGHT_STEP);
        }
        assert_eq!(l.weight_override("你好"), -MAX_OVERRIDE);
        // 回到 0 时不再保留记录
        l.adjust_weight("你好", MAX_OVERRIDE);
        assert_eq!(l.weight_override("你好"), 0.0);
        // 删词也删调权
        l.adjust_weight("坏词", WEIGHT_STEP);
        l.forget("坏词");
        assert_eq!(l.weight_override("坏词"), 0.0);
    }

    #[test]
    fn empty_phrase_is_rejected() {
        let mut l = Learning::new();
        assert!(!l.remember_phrase("", "zhang"));
        assert!(!l.remember_phrase("张三丰", ""));
        assert_eq!(l.phrase_count(), 0);
    }
}
