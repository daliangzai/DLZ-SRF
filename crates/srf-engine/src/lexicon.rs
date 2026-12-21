//! 词库：音节序列 → 词条。
//!
//! 存储的是"自建 KVD"文本格式，不是搜狗的二进制。原因在评估里说过：搜狗系统词库是私有
//! 熵编码，逐版本漂移；而真正决定手感的是几万个高频词加各自的权重，这些可以用公开词表
//! 重建，再用个人词库校准。所以引擎只认自己的格式，搜狗数据在导入阶段被转成这个格式。
//!
//! ```text
//! # srf-lexicon v1
//! 你好	ni hao	1200
//! 中国	zhong guo	980
//! ```
//!
//! 三列：词、空格分开的音节、权重。权重是整数，越大越靠前。

use crate::syllable::{Syl, SyllableTable};
use std::collections::HashMap;
use std::path::Path;

/// 一个词条。
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    /// 音节序列。长度即"词跨几个音节"。
    pub syls: Box<[Syl]>,
    /// 权重，取对数前的原始分。
    pub weight: f32,
    /// 该词是否来自用户层（用于 UI 标记）。
    pub user: bool,
}

/// 最多 12 个字母的简拼编码到 u64；更长的自造句保留字符串索引。
fn pack_initials(input: &str) -> Option<u64> {
    if input.len() > 12 {
        return None;
    }
    let mut key = 1u64;
    for byte in input.bytes() {
        if !byte.is_ascii_lowercase() {
            return None;
        }
        key = (key << 5) | u64::from(byte - b'a' + 1);
    }
    Some(key)
}

/// 小写拼音字母每个占 5 位，开头的 1 区分 `a` 与 `aa` 等不同长度的键。
/// 25 字母时最高位在第 125 位，仍能装入 u128。
fn pack_mixed_key(input: &str) -> Option<u128> {
    if input.len() > 25 {
        return None;
    }
    let mut key = 1u128;
    for byte in input.bytes() {
        if !byte.is_ascii_lowercase() {
            return None;
        }
        key = (key << 5) | u128::from(byte - b'a' + 1);
    }
    Some(key)
}

/// 常见短词的音节序列直接装进整数，免去索引键额外的堆分配。
/// 音节表的编号在 10 位以内，前导 1 使不同长度的序列互不冲突。
fn pack_syllables(syls: &[Syl]) -> Option<u128> {
    if syls.len() > 8 {
        return None;
    }
    let mut key = 1u128;
    for syl in syls {
        if syl.0 >= 1024 {
            return None;
        }
        key = (key << 10) | u128::from(syl.0);
    }
    Some(key)
}

#[derive(Debug, Clone, Default)]
pub struct Lexicon {
    words: Vec<Word>,
    /// 常见短词用紧凑整数键；长词与超出编码范围的音节保留原索引。
    by_syllables: HashMap<u128, Vec<u32>>,
    by_syllables_long: HashMap<Box<[Syl]>, Vec<u32>>,
    /// 简拼 → 词条下标。大多数键不再分配 String。
    by_initials: HashMap<u64, Vec<u32>>,
    by_initials_long: HashMap<String, Vec<u32>>,
    /// 九字以上自造句的完整拼音索引。
    by_long_pinyin: HashMap<String, Vec<u32>>,
    /// 混拼 → 词条下标：前面几个音节打全拼，后面的只打首字母。
    ///
    /// `中国` → `zhongg`、`zhongguo`；`北京大学` → `beijdx`、`beijingdx`、
    /// `beijingdax`、`bjdx`。每个 n 音节的词贡献 n-1 个键（纯全拼和纯简拼
    /// 已经有各自的索引）。
    ///
    /// 为什么在导入时建而不是查询时枚举：混拼的候选空间是「每个音节 20 多种可能」
    /// 的笛卡尔积，`beijdx` 这种四段输入在查询期展开要上万次哈希，实测 140 ms。
    /// 建成索引后查询是一次哈希，导入多花几百毫秒，只花一次。
    /// 常见的短键直接编码为整数，省去每个 String 键的堆分配。
    by_mixed: HashMap<u128, Vec<u32>>,
    /// 极长混拼键（超过 25 个字母）保留完整字符串。
    by_mixed_long: HashMap<String, Vec<u32>>,
    /// 音节 → 该音节下所有词条权重之和。
    ///
    /// 切分用：`xian` 是 `xian` 还是 `xi'an`、`nihao` 是 `ni'hao` 还是 `niha'o`，
    /// 取决于哪个音节更常见。和候选打分无关，只决定段落候选切在哪。
    syllable_weight: HashMap<Syl, f64>,
    /// 全部词条的「音节出现次数 × 权重」，给音节概率做分母。
    syllable_total: f64,
    /// 全部词条权重之和，用于把权重换算成概率。
    total_weight: f64,
}

/// 插入一个词的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// 新词条，已经挂进各张索引。
    Added,
    /// 同音同形的词已在库里，权重加到了已有词条上。
    Merged,
    /// 音节不合法或词为空，丢弃。
    Invalid,
}

impl Lexicon {
    pub fn new() -> Self {
        Self::default()
    }

    /// 加一个词。音节必须是音节表里的合法音节，否则丢弃并计数。
    pub fn insert(
        &mut self,
        text: &str,
        syllables: &[&str],
        weight: f32,
        table: &SyllableTable,
    ) -> bool {
        self.insert_with(text, syllables, weight, table, false, false) == InsertOutcome::Added
    }

    /// 插入导入词库的词条：同音同形的词已经在库里时把权重合到已有条目上，
    /// 不新增重复条目；`user` 为真时把新词条标成用户层。
    ///
    /// 导入词库天然会和主词库、其他导入词库重叠。直接追加会让同一个词在
    /// `by_syllables` 里出现多份，权重总量也被重复计一遍；合并后既保持索引干净，
    /// 也把「两本词库都有这个词」变成权重上的证据。
    pub fn insert_merged(
        &mut self,
        text: &str,
        syllables: &[&str],
        weight: f32,
        table: &SyllableTable,
        user: bool,
    ) -> InsertOutcome {
        self.insert_with(text, syllables, weight, table, user, true)
    }

    fn insert_with(
        &mut self,
        text: &str,
        syllables: &[&str],
        weight: f32,
        table: &SyllableTable,
        user: bool,
        merge: bool,
    ) -> InsertOutcome {
        if text.is_empty() || syllables.is_empty() {
            return InsertOutcome::Invalid;
        }
        let mut syls = Vec::with_capacity(syllables.len());
        for s in syllables {
            match table.lookup(s) {
                Some(syl) => syls.push(syl),
                None => {
                    tracing::trace!(syllable = s, word = text, "非法音节，词条已跳过");
                    return InsertOutcome::Invalid;
                }
            }
        }
        let w = weight.max(0.0) as f64;
        if merge {
            let existing = self
                .by_syls(&syls)
                .iter()
                .copied()
                .find(|&id| self.words[id as usize].text == text);
            if let Some(id) = existing {
                let word = &mut self.words[id as usize];
                word.weight += weight.max(0.0);
                if user {
                    word.user = true;
                }
                self.total_weight += w;
                for &syl in &syls {
                    *self.syllable_weight.entry(syl).or_insert(0.0) += w;
                    self.syllable_total += w;
                }
                return InsertOutcome::Merged;
            }
        }
        let id = self.words.len() as u32;
        let initials: String = syllables.iter().filter_map(|s| s.chars().next()).collect();

        if let Some(key) = pack_syllables(&syls) {
            self.by_syllables.entry(key).or_default().push(id);
        } else {
            self.by_syllables_long
                .entry(syls.clone().into_boxed_slice())
                .or_default()
                .push(id);
        }
        // 单字不建简拼索引：一个字母对应几百个字，查了也没意义
        if syllables.len() > 1 {
            if let Some(key) = pack_initials(&initials) {
                self.by_initials.entry(key).or_default().push(id);
            } else {
                self.by_initials_long.entry(initials).or_default().push(id);
            }
            self.index_mixed(id, syllables);
            if user && syllables.len() > 8 {
                self.by_long_pinyin
                    .entry(syllables.concat())
                    .or_default()
                    .push(id);
            }
        }
        self.total_weight += w;
        for &syl in &syls {
            *self.syllable_weight.entry(syl).or_insert(0.0) += w;
            // 音节总权重也按「出现次数」累：一个三字词给三个音节各记一次，
            // 这样 sum(音节) / 总音节权重 才是一个概率
            self.syllable_total += w;
        }
        self.words.push(Word {
            text: text.to_string(),
            syls: syls.into_boxed_slice(),
            weight,
            user,
        });
        InsertOutcome::Added
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn word(&self, id: u32) -> &Word {
        &self.words[id as usize]
    }

    /// 按音节序列精确查词。
    pub fn by_syls(&self, syls: &[Syl]) -> &[u32] {
        if let Some(key) = pack_syllables(syls) {
            self.by_syllables
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or(&[])
        } else {
            self.by_syllables_long
                .get(syls)
                .map(Vec::as_slice)
                .unwrap_or(&[])
        }
    }

    /// 简拼查词（`nh` → 你好、女孩）。
    pub fn by_initials(&self, initials: &str) -> &[u32] {
        if let Some(key) = pack_initials(initials) {
            self.by_initials.get(&key).map(Vec::as_slice).unwrap_or(&[])
        } else {
            self.by_initials_long
                .get(initials)
                .map(Vec::as_slice)
                .unwrap_or(&[])
        }
    }

    pub fn by_long_pinyin(&self, pinyin: &str) -> &[u32] {
        self.by_long_pinyin
            .get(pinyin)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 这串音节下是否已经有这个词。
    ///
    /// 自造词入库前先问一句：词库本来就有「你好」时，别再加一条同音同形的，
    /// 否则候选表里会出现两条一模一样的。
    pub fn has_word(&self, syls: &[Syl], text: &str) -> bool {
        self.by_syls(syls)
            .iter()
            .any(|&id| self.words[id as usize].text == text)
    }

    /// 查「这个词是哪个音节的字」：`('长', zhang)`、`('长', chang)` 都可能为真。
    ///
    /// 自造词要靠它验证「这个字确实这么念」，否则用户打 `zhangsanfeng` 选了
    /// 「张三风」，就会造出一条读音对不上的词。
    pub fn has_char_syllable(&self, ch: char, syl: Syl) -> bool {
        self.by_syls(&[syl]).iter().any(|&id| {
            let text = &self.words[id as usize].text;
            let mut it = text.chars();
            it.next() == Some(ch) && it.next().is_none()
        })
    }

    /// 这个字在词库里所有的读音，按音节名返回（去重、按音节表顺序）。
    ///
    /// `srf dict add` 靠它把用户手输的词自动注音：单读音的字直接填，
    /// 多读音（长 zhang/chang、行 xing/hang）就报出来让用户自己指定。
    ///
    /// 只扫音节表（411 个）而不是整张词表：单字词条一律按音节挂了索引。
    pub fn char_readings(&self, ch: char, table: &SyllableTable) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for i in 0..table.len() {
            let syl = Syl(i as u16);
            let hit = self.by_syls(&[syl]).iter().any(|&id| {
                let text = &self.words[id as usize].text;
                let mut it = text.chars();
                it.next() == Some(ch) && it.next().is_none()
            });
            if hit {
                out.push(table.name(syl).to_string());
            }
        }
        out
    }

    /// 混拼查词（`zhongg` → 中国，`beijdx` → 北京大学）。
    pub fn by_mixed(&self, input: &str) -> &[u32] {
        if let Some(key) = pack_mixed_key(input) {
            self.by_mixed.get(&key).map(Vec::as_slice).unwrap_or(&[])
        } else {
            self.by_mixed_long
                .get(input)
                .map(Vec::as_slice)
                .unwrap_or(&[])
        }
    }

    /// 给词条建混拼索引：`k` 个音节打全拼，其余打首字母。
    ///
    /// `k` 从 1 数到 `n-1`：`k=0` 是纯简拼（`by_initials` 已经有了），
    /// `k=n` 是纯全拼（`by_syllables` 已经有了）。
    fn index_mixed(&mut self, id: u32, syllables: &[&str]) {
        let n = syllables.len();
        if !(2..=8).contains(&n) {
            return;
        }
        // 复用同一个 String：截断再加首字母，避免每个变体都重新拼接
        let mut key = String::with_capacity(24);
        for k in 1..n {
            key.clear();
            for s in &syllables[..k] {
                key.push_str(s);
            }
            for s in &syllables[k..] {
                if let Some(c) = s.chars().next() {
                    key.push(c);
                }
            }
            if let Some(packed) = pack_mixed_key(&key) {
                self.by_mixed.entry(packed).or_default().push(id);
            } else {
                self.by_mixed_long.entry(key.clone()).or_default().push(id);
            }
        }
    }

    /// 全部权重之和。
    ///
    /// 这个数字是把"权重"变成"概率"的关键。没有它，两个字的分数相加必然大于一个词的分数，
    /// 于是 `你` + `好` 永远压过 `你好`。除以总量后 `ln(p)` 是负数，切得越碎总分越低，
    /// 整词自然胜出——这也是真实语言模型的行为。
    pub fn total_weight(&self) -> f64 {
        self.total_weight
    }

    /// `ln(总权重)`，引擎每次打分用。
    pub fn ln_total_weight(&self) -> f32 {
        (self.total_weight.max(1.0)).ln() as f32
    }

    /// 音节的「常见程度」：`ln(该音节权重 / 音节总权重)`。
    ///
    /// 分母不能省：每个音节各加一项 ln，少切一刀就少加一项。不除总权重时
    /// 每一项都是正数，切分器会倾向于把输入切成更多更碎的音节（`nihao`
    /// 变成 `ni'ha'o`）。除掉之后每项都是负数，切得越碎扣得越多。
    ///
    /// 缺省给一个明显偏低的常数，让从没出现在词库里的音节在切分时退后。
    pub fn syllable_ln(&self, syl: Syl) -> f32 {
        match self.syllable_weight.get(&syl) {
            Some(&w) if w > 0.0 => (w / self.syllable_total.max(1.0)).ln() as f32,
            _ => -12.0,
        }
    }

    /// 标记录入的词来自用户层。导入个人词库时用。
    pub fn mark_user(&mut self, id: u32) {
        if let Some(w) = self.words.get_mut(id as usize) {
            w.user = true;
        }
    }

    /// 插入一个用户层的词（自造词、个人词库）。音节不合法时返回 `false`。
    pub fn insert_user(
        &mut self,
        text: &str,
        syllables: &[&str],
        weight: f32,
        table: &SyllableTable,
    ) -> bool {
        if !self.insert(text, syllables, weight, table) {
            return false;
        }
        self.mark_user(self.words.len() as u32 - 1);
        true
    }

    /// 解析 KVD 文本。返回 `(词条数, 丢弃行数)`。
    pub fn load_str(&mut self, text: &str, table: &SyllableTable) -> (usize, usize) {
        self.load_lines(text, table, false)
    }

    /// 解析用户词库（同 KVD 格式），词条全部标成用户层。
    ///
    /// 用户词库是「词库不够」的补丁层：装好的主词库是只读快照，
    /// 手加的词、自造词都落在 `user/words.txt`，加载完主词库再叠上去。
    pub fn load_user_str(&mut self, text: &str, table: &SyllableTable) -> (usize, usize) {
        self.load_lines(text, table, true)
    }

    pub fn load_user_file(
        &mut self,
        path: &Path,
        table: &SyllableTable,
    ) -> std::io::Result<(usize, usize)> {
        let text = std::fs::read_to_string(path)?;
        Ok(self.load_user_str(&text, table))
    }

    fn load_lines(&mut self, text: &str, table: &SyllableTable, user: bool) -> (usize, usize) {
        let mut added = 0;
        let mut skipped = 0;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(word), Some(syllables), weight) = (parts.next(), parts.next(), parts.next())
            else {
                skipped += 1;
                continue;
            };
            let weight: f32 = weight.and_then(|w| w.trim().parse().ok()).unwrap_or(1.0);
            let syllables: Vec<&str> = syllables.split_whitespace().collect();
            let ok = if user {
                self.insert_user(word.trim(), &syllables, weight, table)
            } else {
                self.insert(word.trim(), &syllables, weight, table)
            };
            if ok {
                added += 1;
            } else {
                skipped += 1;
            }
        }
        (added, skipped)
    }

    pub fn load_file(
        &mut self,
        path: &Path,
        table: &SyllableTable,
    ) -> std::io::Result<(usize, usize)> {
        let text = std::fs::read_to_string(path)?;
        Ok(self.load_str(&text, table))
    }

    /// 加载一本导入词库（KVD 文本），`scale` 是权重缩放。
    /// 同音同形的词与已有词条合并权重；新词条按普通词库词条处理，不标成用户词。
    /// 返回 `(新增, 合并, 跳过)`。
    pub fn load_library_str(
        &mut self,
        text: &str,
        table: &SyllableTable,
        scale: f32,
    ) -> (usize, usize, usize) {
        let scale = scale.max(0.0);
        let mut added = 0;
        let mut merged = 0;
        let mut skipped = 0;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(word), Some(syllables), weight) = (parts.next(), parts.next(), parts.next())
            else {
                skipped += 1;
                continue;
            };
            let weight: f32 = weight.and_then(|w| w.trim().parse().ok()).unwrap_or(1.0) * scale;
            let syllables: Vec<&str> = syllables.split_whitespace().collect();
            match self.insert_merged(word.trim(), &syllables, weight, table, false) {
                InsertOutcome::Added => added += 1,
                InsertOutcome::Merged => merged += 1,
                InsertOutcome::Invalid => skipped += 1,
            }
        }
        (added, merged, skipped)
    }

    pub fn load_library_file(
        &mut self,
        path: &Path,
        table: &SyllableTable,
        scale: f32,
    ) -> std::io::Result<(usize, usize, usize)> {
        let text = std::fs::read_to_string(path)?;
        Ok(self.load_library_str(&text, table, scale))
    }
}

/// 二元模型：词 A 之后接词 B 的对数概率。
///
/// 用 `HashMap<(u32,u32), f32>` 而不是矩阵：中文高频 bigram 只占词对空间极小一部分，
/// 稀疏存储省几十倍内存。搜狗的 `sgim_gd_bigram.bin` 有 10.7 MB，转成这张表后大约
/// 20 万条有效对。
#[derive(Debug, Clone, Default)]
pub struct Bigram {
    table: HashMap<(u32, u32), f32>,
}

impl Bigram {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.table.len()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    pub fn insert(&mut self, a: u32, b: u32, weight: f32) {
        self.table.insert((a, b), weight);
    }

    /// 查 A→B 的加成。缺省返回 0，表示"没有额外倾向"。
    pub fn score(&self, a: u32, b: u32) -> f32 {
        self.table.get(&(a, b)).copied().unwrap_or(0.0)
    }

    /// 文本格式：`词A<TAB>词B<TAB>权重`，靠词表把文本映射成 id。
    pub fn load_str(&mut self, text: &str, id_of: impl Fn(&str) -> Option<u32>) -> (usize, usize) {
        let mut added = 0;
        let mut skipped = 0;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(a), Some(b), Some(w)) = (parts.next(), parts.next(), parts.next()) else {
                skipped += 1;
                continue;
            };
            let (Some(ia), Some(ib)) = (id_of(a.trim()), id_of(b.trim())) else {
                skipped += 1;
                continue;
            };
            let w: f32 = w.trim().parse().unwrap_or(0.0);
            self.insert(ia, ib, w);
            added += 1;
        }
        (added, skipped)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn packed_initials_preserve_long_phrase_index() {
        use super::{Lexicon, pack_initials};
        use crate::syllable::SyllableTable;
        assert_ne!(pack_initials("a"), pack_initials("aa"));
        assert!(pack_initials(&"a".repeat(12)).is_some());
        assert!(pack_initials(&"a".repeat(13)).is_none());
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        assert!(lex.insert("你好", &["ni", "hao"], 1.0, &table));
        assert_eq!(lex.by_initials("nh"), &[0]);
        assert!(lex.by_initials("nH").is_empty());
        let long = ["ni"; 13];
        assert!(lex.insert("你你你你你你你你你你你你你", &long, 1.0, &table));
        assert_eq!(lex.by_initials(&"n".repeat(13)), &[1]);
    }
    #[test]
    fn packed_syllable_keys_keep_length_order_and_long_words() {
        use super::{Lexicon, pack_syllables};
        use crate::syllable::{Syl, SyllableTable};
        assert_ne!(pack_syllables(&[Syl(0)]), pack_syllables(&[Syl(0), Syl(0)]));
        assert_ne!(
            pack_syllables(&[Syl(1), Syl(2)]),
            pack_syllables(&[Syl(2), Syl(1)])
        );
        assert!(pack_syllables(&[Syl(1024)]).is_none());
        assert!(pack_syllables(&[Syl(0); 9]).is_none());

        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        let short = ["ni", "hao"];
        assert!(lex.insert("你好", &short, 1.0, &table));
        let ids: Vec<_> = short.iter().map(|s| table.lookup(s).unwrap()).collect();
        assert_eq!(lex.by_syls(&ids), &[0]);
        assert_eq!(
            lex.insert_merged("你好", &short, 2.0, &table, false),
            super::InsertOutcome::Merged
        );
        assert_eq!(lex.word(0).weight, 3.0);
        let long = ["ni"; 9];
        assert!(lex.insert("你你你你你你你你你", &long, 1.0, &table));
        let long_ids: Vec<_> = long.iter().map(|s| table.lookup(s).unwrap()).collect();
        assert_eq!(lex.by_syls(&long_ids), &[1]);
    }
    #[test]
    fn packed_mixed_keys_preserve_length_and_long_fallback() {
        use super::{Lexicon, pack_mixed_key};
        use crate::syllable::SyllableTable;

        assert_ne!(pack_mixed_key("a"), pack_mixed_key("aa"));
        assert_ne!(pack_mixed_key("ab"), pack_mixed_key("ba"));
        assert!(pack_mixed_key(&"a".repeat(25)).is_some());
        assert!(pack_mixed_key(&"a".repeat(26)).is_none());
        assert!(pack_mixed_key("A").is_none());

        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        assert!(lex.insert("中国", &["zhong", "guo"], 1.0, &table));
        assert_eq!(lex.by_mixed("zhongg"), &[0]);

        let syllables = ["zhuang"; 8];
        assert!(lex.insert("长长长长长长长长", &syllables, 1.0, &table));
        let long = format!("{}z", "zhuang".repeat(7));
        assert_eq!(lex.by_mixed(&long), &[1]);
        assert!(lex.by_mixed("zhongG").is_empty());
    }
    use super::*;

    fn table() -> SyllableTable {
        SyllableTable::new(&[])
    }

    #[test]
    fn insert_and_lookup() {
        let t = table();
        let mut lex = Lexicon::new();
        assert!(lex.insert("你好", &["ni", "hao"], 100.0, &t));
        assert_eq!(lex.len(), 1);
        let ni = t.lookup("ni").unwrap();
        let hao = t.lookup("hao").unwrap();
        let ids = lex.by_syls(&[ni, hao]);
        assert_eq!(ids.len(), 1);
        assert_eq!(lex.word(ids[0]).text, "你好");
        // 简拼
        assert_eq!(lex.by_initials("nh"), ids);
    }

    #[test]
    fn rejects_illegal_syllables() {
        let t = table();
        let mut lex = Lexicon::new();
        assert!(!lex.insert("怪词", &["guai", "xyz"], 1.0, &t));
        assert!(lex.is_empty());
    }

    #[test]
    fn parses_kvd_text() {
        let t = table();
        let mut lex = Lexicon::new();
        let text =
            "# srf-lexicon v1\n你好\tni hao\t1200\n中国\tzhong guo\t980\n坏行\n坏词\tqq qq\t1\n";
        let (added, skipped) = lex.load_str(text, &t);
        assert_eq!(added, 2);
        assert_eq!(skipped, 2);
        assert_eq!(lex.word(lex.by_initials("zg")[0]).text, "中国");
    }

    #[test]
    fn user_dict_entries_are_marked_and_searchable() {
        let t = table();
        let mut lex = Lexicon::new();
        lex.insert("算", &["suan"], 50.0, &t);
        lex.insert("算力", &["suan", "li"], 900.0, &t);
        let (added, skipped) =
            lex.load_user_str("算力池\tsuan li chi\t1000000\n坏词\tqq qq\t1\n", &t);
        assert_eq!((added, skipped), (1, 1));
        let ids = lex.by_initials("slc");
        assert!(!ids.is_empty(), "用户词也要进简拼索引");
        let w = lex.word(ids[0]);
        assert_eq!(w.text, "算力池");
        assert!(w.user, "用户词库的条目要标成用户层");
        assert!(!lex.word(lex.by_initials("sl")[0]).user);
        // 自动注音靠它：单字读音要能查出来
        assert_eq!(lex.char_readings('算', &t), vec!["suan".to_string()]);
    }

    #[test]
    fn single_char_has_no_initials_entry() {
        let t = table();
        let mut lex = Lexicon::new();
        lex.insert("是", &["shi"], 10.0, &t);
        assert!(lex.by_initials("s").is_empty(), "单字不建简拼索引");
        assert!(!lex.by_syls(&[t.lookup("shi").unwrap()]).is_empty());
    }

    #[test]
    fn bigram_lookup_defaults_to_zero() {
        let mut b = Bigram::new();
        b.insert(1, 2, 5.0);
        assert_eq!(b.score(1, 2), 5.0);
        assert_eq!(b.score(2, 1), 0.0, "未见过的词对不加分");
    }

    #[test]
    fn bigram_loads_by_word_text() {
        let t = table();
        let mut lex = Lexicon::new();
        lex.insert("我", &["wo"], 10.0, &t);
        lex.insert("是", &["shi"], 10.0, &t);
        let mut b = Bigram::new();
        let (added, _) = b.load_str("我\t是\t3.5\n", |w| {
            let ids = lex.by_syls(&[t.lookup(if w == "我" { "wo" } else { "shi" }).unwrap()]);
            ids.first().copied()
        });
        assert_eq!(added, 1);
        assert_eq!(b.len(), 1);
        assert_eq!(b.score(0, 1), 3.5);
    }
}
