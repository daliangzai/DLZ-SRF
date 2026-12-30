//! 候选生成：波束搜索（beam search）走音节网格。
//!
//! 为什么是波束而不是教科书式 Viterbi：中文输入的候选要的是"前 9 个合理的切法"，
//! 不是"唯一最优切法"。Viterbi 只能给一条路径，要拿多条就得跑多次或做 k-best，
//! 复杂度反而更高。波束在所有位置上保留 top-K 部分解，一次扫完就得到排好序的前 N 个。
//!
//! 每步打分：
//!
//! ```text
//! score = ln(词权重) - ln(词库总权重) + 学习加成（自造词默认 +8）
//!       + 手动调权 + 二元模型加成 + 用户搭配加成 + 输入匹配修正
//! ```

pub mod date;
pub mod en_dict;
pub mod import;
pub mod learning;
pub mod lexicon;
pub mod libraries;
mod lunar_data;
pub mod phrase;
pub mod radical;
pub mod rime_ice;
pub mod scel;
pub mod session;
mod smart;
pub mod syllable;

use crate::learning::Learning;
use crate::lexicon::{Bigram, Lexicon};
use crate::syllable::{Lattice, Syl, SyllableTable};
use srf_config::Engine as EngineConfig;
use srf_data::gram::Grammar;

/// 候选来源，UI 用它区分显示样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    /// 多词拼成的整句。
    Phrase,
    /// 单次词库命中的词。
    Word,
    /// 用户词库里的词。
    User,
    /// 英文（原样透传）。
    English,
    /// 标点。
    Punct,
    /// 云端返回。
    Cloud,
    /// 插件候选槽。
    Plugin,
}

impl CandidateKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phrase => "phrase",
            Self::Word => "word",
            Self::User => "user",
            Self::English => "english",
            Self::Punct => "punct",
            Self::Cloud => "cloud",
            Self::Plugin => "plugin",
        }
    }

    /// 跨进程传递用的稳定编号。
    ///
    /// 这些数字会进共享内存，改动等于废弃旧版本引擎进程；只有 IPC 版本号一起升才能动。
    pub fn code(self) -> u8 {
        match self {
            Self::Word => 0,
            Self::Phrase => 1,
            Self::User => 2,
            Self::English => 3,
            Self::Punct => 4,
            Self::Cloud => 5,
            Self::Plugin => 6,
        }
    }

    /// `code` 的逆映射。未知编号按普通词处理，旧引擎发来的多余编号也不会崩。
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Phrase,
            2 => Self::User,
            3 => Self::English,
            4 => Self::Punct,
            5 => Self::Cloud,
            6 => Self::Plugin,
            _ => Self::Word,
        }
    }
}

/// 一个候选。
#[derive(Debug, Clone)]
pub struct Candidate {
    pub text: String,
    pub score: f32,
    pub kind: CandidateKind,
    /// 这个候选吃掉了输入前缀的多少字节。
    ///
    /// 等于输入长度是正常候选（整串上屏）；小于输入长度是「段落候选」——选中它只
    /// 上屏这一段，剩下的拼音继续组字。三字词没进词库时想逐字挑，就靠这个：
    /// `zhegeci` 的候选里有「这」，选了之后 `geci` 还在组字区里。
    pub consumed: usize,
}

/// 每个位置保留的部分解数量。8 足够覆盖"前 9 个候选"，再多就是浪费。
const BEAM_WIDTH: usize = 8;
/// 单个起点的音节序列展开上限，防止极端输入（`a`×20）炸开。
const MAX_SPANS: usize = 96;
/// 一个词最多跨几个音节。与导入器默认的 `max_syllables` 对齐，否则长词导进来也永远用不上。
const MAX_WORD_SYLLABLES: usize = 12;

/// 自造长句最多 16 字；输入串最多 96 字母，足够容纳常见的整句读音。
const MAX_PHRASE_CHARS: usize = 16;
/// 一个音节最多几个字母（`zhuang` 六个）。
const MAX_SYLLABLE_LEN: usize = 6;
/// 自造词的词库基数取中性值；默认 8 分由学习层统一加到对数分上。
const PHRASE_WEIGHT: f32 = 1.0;
/// 自造词上限。用满之后不再学新词，已有词的词频照常学。
const MAX_PHRASES: usize = 4000;
/// 拆音节时最多搜多少个结点。超过就放弃这次造词——正常输入几个结点就够了。
const MAX_PHRASE_NODES: usize = 4096;

/// 整个输入允许花掉的纠错代价总和。
///
/// 一次规则纠错 1.5、一次相邻字母打反 2.0、一次连按 2.5、一次相邻键 4.0。
/// 预算 4.5 的意思是「一句话最多一处猜错」，偶尔允许两处轻的。再多就不是
/// 打错字了，是乱敲键盘——那种输入应该原样透传，不该硬拼成中文。
const MAX_REPAIR: f32 = 4.5;

/// 每个缩写音节扣多少分。
///
/// 全拼一个音节的概率大致是 `1/800`（`ln ≈ -6.7`），缩写把"选哪个音节"这件事
/// 也变成了猜测：`nh` 可以是 `ni'hao`、`na'hong`、`niu'he`……。扣 7 分后，
/// 只要存在全拼切法，它就必然排在任何缩写候选前面。
const ABBREV_PENALTY: f32 = -7.0;

/// 自造词在简拼/混拼里的额外分。
///
/// 自造词入库基数只有 1，学习层的 +8 在缩写查询里会被逐音节扣掉的
/// `ABBREV_PENALTY` 吃掉，排名常落在一堆同缩写词典词后面，甚至被
/// `limit` 截掉。补上这一档，让用户自己造过的词在缩写输入里稳定靠前。
const PHRASE_ABBREV_BONUS: f32 = 12.0;

/// 整句末尾是语气词时的加分。词频里「把」比「吧」高 0.22 个 ln，
/// 0.4 足够翻过来，又不会把真正的动词「把」顶掉（它不是单字句末）。
const SENTENCE_FINAL_BONUS: f32 = 0.4;

/// 时段词的加分。
///
/// 早上打 `zaoshanghao`，「早上好」和「早上耗」同音，词频分不出对错；
/// 但「早上」这两个字本身在上午出现，就是「人此刻想说的」这条证据。
/// 0.6 足够抹平常见同音词的词频差，又不至于把「早上」硬压到「章上」这类
/// 更常用的词前面——那只在用户真的打了 `zhangshang` 时才有冲突，
/// 而它们的词频差远大于 0.6。
const TIME_BONUS: f32 = 0.6;

/// 句末语气词。只收单字，且是「放在句尾才自然」的那批。
fn is_sentence_final(c: char) -> bool {
    matches!(
        c,
        '吧' | '吗' | '呢' | '啊' | '呀' | '嘛' | '呗' | '哦' | '啦' | '咯' | '哟'
    )
}

/// 输入串长度上限（字母数）。超过就是误触或粘贴，直接交还应用。
pub const MAX_INPUT: usize = 96;

#[derive(Debug, Clone)]
struct State {
    score: f32,
    /// 已经花掉的纠错代价。超过预算的路径直接丢弃——「一句话里错两处」
    /// 基本是乱码，继续猜只会把无关的字顶到前面。
    repair: f32,
    words: Vec<u32>,
    last: u32,
    /// 已经拼出来的文本末尾几个字。整句语言模型只需要前文一个短尾巴，
    /// 存整句既浪费又会把波束搜索的克隆成本放大好几倍。
    tail: Tail,
}

/// 语言模型看前文几个字。与 `.gram` 的 `collocation_max_length` 对齐。
const GRAMMAR_CONTEXT: usize = 3;

/// 定长的「前文尾巴」。用 `String` 的话每次扩展都要分配，
/// 一个 12 字母的输入有好几千次扩展，光分配就能吃掉几毫秒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
struct Tail {
    chars: [char; GRAMMAR_CONTEXT],
    len: u8,
}

impl Tail {
    fn as_slice(&self) -> &[char] {
        &self.chars[..self.len as usize]
    }

    /// 追加一个词，只留最后 [`GRAMMAR_CONTEXT`] 个字。
    fn push_word(&self, word: &str) -> Self {
        let mut t = *self;
        for c in word.chars() {
            t.shift(c);
        }
        t
    }

    #[inline]
    fn shift(&mut self, c: char) {
        if (self.len as usize) < GRAMMAR_CONTEXT {
            self.chars[self.len as usize] = c;
            self.len += 1;
        } else {
            self.chars[0] = self.chars[1];
            self.chars[1] = self.chars[2];
            self.chars[2] = c;
        }
    }
}

const NO_PREV: u32 = u32::MAX;

/// 一天里的时段。排序只看这几个粗粒度分段：再细分（比如按小时）就要更高的
/// 时间准确性，而用户对「早上 / 中午 / 下午 / 晚上 / 深夜」的感知本来就是模糊的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeSlot {
    Morning,
    Noon,
    Afternoon,
    Evening,
    /// 深夜（0–4 点）。这时候人要么在熬夜赶工，要么该睡了，
    /// 「晚安」和「睡」是高频词。
    LateNight,
    /// 不知道现在几点（时钟读不出来）。此时不加任何时段分。
    #[default]
    Unknown,
}

impl TimeSlot {
    /// 从小时（0–23）判断时段。
    pub fn from_hour(hour: u32) -> Self {
        match hour {
            5..=10 => Self::Morning,
            11..=13 => Self::Noon,
            14..=17 => Self::Afternoon,
            18..=22 => Self::Evening,
            23 | 0..=4 => Self::LateNight,
            _ => Self::Unknown,
        }
    }

    /// 这个时段最可能出现的词。判断用「候选以它开头」：
    /// 命中「早上」就等于同时命中「早上好」「早上吃过了」。
    fn words(self) -> &'static [&'static str] {
        match self {
            Self::Morning => &["早上", "早安", "早饭", "早餐", "上午", "早点", "起床"],
            Self::Noon => &["中午", "午饭", "午餐", "午休", "吃饭"],
            Self::Afternoon => &["下午", "午后", "下班"],
            Self::Evening => &["晚上", "晚饭", "晚餐", "晚安", "下班", "回家"],
            Self::LateNight => &["晚安", "睡了", "睡觉", "熬夜", "明天"],
            Self::Unknown => &[],
        }
    }

    /// 候选文本是否属于这个时段。
    fn matches(self, text: &str) -> bool {
        self.words().iter().any(|w| text.starts_with(w))
    }
}

/// 引擎。持有音节表、词库、二元模型、学习层。
pub struct Engine {
    table: SyllableTable,
    lexicon: Lexicon,
    bigram: Bigram,
    /// 词级语言模型。词库之外的那一层：`的`+`菜` 和 `的`+`才` 都是合法分词，
    /// 但只有前者在真实语料里反复出现。
    grammar: Option<Grammar>,
    learning: Learning,
    config: EngineConfig,
    /// 当前时段，由调用方按时钟更新。「时间感知排序」开关关着时它不被读取。
    time_slot: TimeSlot,
    /// 自定义短语书（`phrases.txt`）。
    phrases: phrase::PhraseBook,
    /// 日期 / 农历插件（`date_plugins.toml`）。
    date_plugins: Vec<date::DatePlugin>,
    /// 测试/回放时可固定日期时间；正常运行时按系统时钟取。
    fixed_now: Option<date::CivilTime>,
}

impl Engine {
    pub fn new(
        table: SyllableTable,
        lexicon: Lexicon,
        bigram: Bigram,
        learning: Learning,
        config: EngineConfig,
    ) -> Self {
        Self {
            table,
            lexicon,
            bigram,
            grammar: None,
            learning,
            config,
            time_slot: TimeSlot::Unknown,
            phrases: phrase::PhraseBook::default(),
            date_plugins: date::default_plugins(),
            fixed_now: None,
        }
    }

    /// 换入从用户目录加载的自定义短语与日期插件。
    pub fn set_plugins(
        &mut self,
        phrases: phrase::PhraseBook,
        date_plugins: Vec<date::DatePlugin>,
    ) {
        self.phrases = phrases;
        self.date_plugins = date_plugins;
    }

    pub fn set_phrases(&mut self, phrases: phrase::PhraseBook) {
        self.phrases = phrases;
    }

    pub fn set_date_plugins(&mut self, date_plugins: Vec<date::DatePlugin>) {
        self.date_plugins = date_plugins;
    }

    /// 固定当前时间（测试用）。
    pub fn set_now(&mut self, now: date::CivilTime) {
        self.fixed_now = Some(now);
    }

    /// 告诉引擎现在是什么时段。调用方按时钟更新，同一个时段内重复调用是空操作。
    pub fn set_time_slot(&mut self, slot: TimeSlot) {
        self.time_slot = slot;
    }

    pub fn time_slot(&self) -> TimeSlot {
        self.time_slot
    }

    /// 挂上词级语言模型。模型是内存映射的，加载本身几乎不花时间。
    pub fn set_grammar(&mut self, grammar: Option<Grammar>) {
        self.grammar = grammar;
    }

    pub fn grammar(&self) -> Option<&Grammar> {
        self.grammar.as_ref()
    }

    /// 时段加分：候选以这个时段的常见词开头就给一点分。
    ///
    /// 不知道几点（`Unknown`）时返回 0。开关关着的时候调用方根本不会设时段，
    /// 所以「开关」和「时段未知」是同一件事。
    fn time_bonus(&self, text: &str) -> f32 {
        if self.time_slot.matches(text) {
            TIME_BONUS
        } else {
            0.0
        }
    }

    /// 所有查询入口共用的单词分：对数词频 + 用户学习（含自造词默认分与手动调权）。
    fn word_score(&self, id: u32, ln_total: f32) -> f32 {
        let word = self.lexicon.word(id);
        ln_prob(word.weight, ln_total) + self.learning.boost(word.text)
    }

    /// 是否是学习层记着的自造词（区别于 `user/words.txt` 里普通用户词）。
    fn is_self_made(&self, word: crate::lexicon::Word<'_>) -> bool {
        word.user && self.learning.has_phrase(word.text)
    }

    /// 缩写查询的单词分：只按「真正缩写的音节数」扣分，自造词再补一档。
    ///
    /// 混拼里打全的音节不应按缩写扣分；`xuyaocl`（xu yao c l）只缩写了
    /// 后两个音节。纯简拼每个音节都是首字母，等价于 `abbreviated == 音节数`。
    fn abbrev_score(&self, id: u32, ln_total: f32, abbreviated: usize) -> f32 {
        let word = self.lexicon.word(id);
        let mut score = self.word_score(id, ln_total) + abbreviated as f32 * ABBREV_PENALTY;
        if self.is_self_made(word) {
            score += PHRASE_ABBREV_BONUS;
        }
        score
    }

    /// 按分数截断候选池，但给自造词留位置：自造词即使排在 `limit` 之外，
    /// 也要挤掉末尾的普通候选进入结果，否则会被索引截断再也翻不到。
    fn truncate_keep_phrases(&self, scored: &mut Vec<(f32, u32)>, limit: usize) {
        if scored.len() <= limit || limit == 0 {
            return;
        }
        let has_late_phrase = scored[limit..]
            .iter()
            .any(|&(_, id)| self.is_self_made(self.lexicon.word(id)));
        if !has_late_phrase {
            scored.truncate(limit);
            return;
        }
        let mut phrases = Vec::new();
        let mut others = Vec::new();
        for &(score, id) in scored.iter() {
            if self.is_self_made(self.lexicon.word(id)) {
                phrases.push((score, id));
            } else {
                others.push((score, id));
            }
        }
        if phrases.len() >= limit {
            phrases.truncate(limit);
            *scored = phrases;
            return;
        }
        others.truncate(limit - phrases.len());
        others.extend(phrases);
        others.sort_by(|a, b| b.0.total_cmp(&a.0));
        *scored = others;
    }

    /// 相邻两个词的搭配分，长句与常规波束使用相同的模型。
    fn pair_score(&self, prev: u32, next: u32) -> f32 {
        self.bigram.score(prev, next)
            + self
                .learning
                .pair_boost(self.lexicon.word(prev).text, self.lexicon.word(next).text)
    }

    /// 前文 `context` 之后接 `word` 的语言模型增量。没挂模型或权重为 0 时恒为 0。
    fn grammar_delta(&self, context: &[char], word: &str, is_rear: bool) -> f32 {
        let weight = self.config.grammar_weight;
        if weight == 0.0 || context.is_empty() {
            return 0.0;
        }
        let Some(g) = self.grammar.as_ref() else {
            return 0.0;
        };
        g.delta_chars(context, word, is_rear, weight)
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut EngineConfig {
        &mut self.config
    }

    pub fn table(&self) -> &SyllableTable {
        &self.table
    }

    pub fn lexicon(&self) -> &Lexicon {
        &self.lexicon
    }

    pub fn lexicon_mut(&mut self) -> &mut Lexicon {
        &mut self.lexicon
    }

    pub fn bigram_mut(&mut self) -> &mut Bigram {
        &mut self.bigram
    }

    pub fn learning(&self) -> &Learning {
        &self.learning
    }

    pub fn learning_mut(&mut self) -> &mut Learning {
        &mut self.learning
    }

    /// 右键候选调权：`raise` 为真提升，否则降低。返回调整后的偏移量。
    /// 用户显式操作不受「学习」开关影响，总是记录。
    pub fn adjust_weight(&mut self, word: &str, raise: bool) -> f32 {
        let delta = if raise {
            srf_learning_step()
        } else {
            -srf_learning_step()
        };
        self.learning.adjust_weight(word, delta)
    }

    /// 记录一次上屏。`previous` 是上一句最后一个词。
    pub fn observe(&mut self, chosen: &str, previous: Option<&str>) {
        if self.config.enable_learning {
            self.learning.observe(chosen, previous);
        }
    }

    /// 自造词：把「这次上屏的字 + 用的是哪串拼音」变成一条词库里的词。
    ///
    /// 只在能唯一确定「每个字对应哪个音节」时才记：`zhangsanfeng` 选了「张三丰」
    /// 可以，`nh` 选了「你好」不行（`nh` 是简拼，展开成哪几个音节没有定论），
    /// 打错了更不行。记录时用词库里那个字的**规范音节**而不是用户打的字面音节，
    /// 这样模糊音（`zong` ↔ `zhong`）下次两种写法都能找到这个词。
    ///
    /// 返回是否真的往词库里加了一条。
    pub fn learn_phrase(&mut self, text: &str, pinyin: &str) -> bool {
        if !self.config.enable_auto_phrase {
            return false;
        }
        let Some(syls) = self.canonical_syllables(text, pinyin) else {
            return false;
        };
        let syllable_names: Vec<String> = syls
            .iter()
            .map(|&s| self.table.name(s).to_string())
            .collect();
        // 词库本来就有这个词：什么都不做。重复插入会让候选表出现两条一样的
        if self.lexicon.has_word(&syls, text) {
            // 已经学过的词可能刚由 restore_phrases() 插回词库；保留读音以便重启恢复。
            if self.learning.has_phrase(text) {
                self.learning
                    .remember_phrase(text, &syllable_names.join(" "));
            }
            return false;
        }
        // 词表有上限：自造词是用得越多越值钱的东西，但磁盘和内存不能被它吃掉
        if self.learning.phrase_count() >= MAX_PHRASES && !self.learning.has_phrase(text) {
            return false;
        }
        let names: Vec<&str> = syllable_names.iter().map(String::as_str).collect();
        let inserted = {
            let Engine { lexicon, table, .. } = self;
            lexicon.insert_user(text, &names, PHRASE_WEIGHT, table)
        };
        if inserted {
            self.learning
                .remember_phrase(text, &syllable_names.join(" "));
        }
        inserted
    }

    /// 把学习层里记着的自造词重新插回词库。启动时调用一次。
    ///
    /// 返回真的插进去几条。词库已经有（换过词表、上次导入过）就跳过。
    pub fn restore_phrases(&mut self) -> usize {
        let mut added = 0;
        for (text, syllables) in self.learning.phrases() {
            let names: Vec<&str> = syllables.split_whitespace().collect();
            if names.is_empty() {
                continue;
            }
            let mut syls = Vec::with_capacity(names.len());
            let mut ok = true;
            for name in &names {
                match self.table.lookup(name) {
                    Some(s) => syls.push(s),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok || self.lexicon.has_word(&syls, &text) {
                continue;
            }
            let inserted = {
                let Engine { lexicon, table, .. } = self;
                lexicon.insert_user(&text, &names, PHRASE_WEIGHT, table)
            };
            if inserted {
                added += 1;
            }
        }
        added
    }

    /// 把「字 + 拼音」拆成音节，并核对每个字是不是真这么念。
    ///
    /// 返回 `None` 表示说不清：字数对不上、拼音切不出正好这么多音节、
    /// 有多于一种切法、或者某个字在那条切法下念不通。宁可少学一个词，
    /// 也不要造出一条打不出来的词。
    fn canonical_syllables(&self, text: &str, pinyin: &str) -> Option<Vec<Syl>> {
        let chars: Vec<char> = text.chars().collect();
        let n = chars.len();
        // 太长的不学：自造词最长 MAX_PHRASE_CHARS 个字
        if !(2..=MAX_PHRASE_CHARS).contains(&n) {
            return None;
        }
        // 只认纯字母：英文、符号、带空格的内容不造词
        let pinyin: String = pinyin.chars().filter(|&c| c != '\'').collect();
        if !pinyin.chars().all(|c| c.is_ascii_lowercase())
            || pinyin.len() < n
            || pinyin.len() > n * MAX_SYLLABLE_LEN
        {
            return None;
        }
        let bytes = pinyin.as_bytes();
        // 深度优先枚举所有「正好 n 个音节」的切法。找到第二种就收工：
        // 两种切法意味着有两种读音，说不清用哪个。
        let mut found: Option<Vec<Syl>> = None;
        let mut stack: Vec<(usize, usize, Vec<Syl>)> = vec![(0, 0, Vec::with_capacity(n))];
        let mut nodes = 0usize;
        while let Some((pos, idx, chosen)) = stack.pop() {
            nodes += 1;
            if nodes > MAX_PHRASE_NODES {
                return None;
            }
            if idx == n {
                if pos == bytes.len() {
                    match &found {
                        Some(prev) if *prev != chosen => return None,
                        Some(_) => {}
                        None => found = Some(chosen),
                    }
                }
                continue;
            }
            let left = n - idx;
            let rest = bytes.len() - pos;
            // 剩下的字母要够每个字至少一个字母，也不能多到每个字都超长
            if rest < left || rest > left * MAX_SYLLABLE_LEN {
                continue;
            }
            for len in 1..=MAX_SYLLABLE_LEN.min(rest) {
                let seg = &pinyin[pos..pos + len];
                if self.table.lookup(seg).is_none() {
                    continue;
                }
                // 这个字是不是真这么念。模糊音按等价类算：打 `zong` 也能对上「中」
                let mut matched: Option<Syl> = None;
                for &alt in self.table.variants(seg) {
                    if self.lexicon.has_char_syllable(chars[idx], alt) {
                        if matched.is_some() {
                            matched = None; // 一个字两种念法都说得通，不学
                            break;
                        }
                        matched = Some(alt);
                    }
                }
                let Some(syl) = matched else {
                    continue;
                };
                let mut next = chosen.clone();
                next.push(syl);
                stack.push((pos + len, idx + 1, next));
            }
        }
        found
    }

    /// 生成候选。
    ///
    /// `input` 是纯小写字母串。`limit` 是要几个候选。
    pub fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        if input.is_empty() || limit == 0 {
            return Vec::new();
        }
        let normalized = input.to_ascii_lowercase();
        let n = normalized.len();
        // 拆字/部件反查：`uu` + 部件拼音，不走普通音节网格
        if self.config.enable_radical && normalized.starts_with("uu") && n > 2 {
            let hits = radical::lookup(&normalized[2..], n, limit);
            if !hits.is_empty() {
                return hits;
            }
        }
        let lattice = self.table.split(&normalized);
        if lattice.is_empty() {
            let mut out = Vec::new();
            self.apply_plugins(&normalized, &mut out, limit);
            let english = self.english_candidates(input, limit);
            self.place_english(input, &mut out, english, limit);
            return out;
        }
        let mut out = self.search(&normalized, &lattice);
        for cand in &mut out {
            cand.consumed = n;
        }
        if lattice.complete && n >= 16 {
            let extra = self.long_phrase_candidates(&normalized, &lattice, limit);
            for cand in extra {
                if !out.iter().any(|old| old.text == cand.text) {
                    out.push(cand);
                }
            }
            out.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
        // 先收集段落候选，完整输入的各条生成路径结束后再合并。
        let mut prefixes = Vec::new();
        if lattice.complete {
            let cuts = self.syllable_cuts(&normalized, &lattice);
            let top: Option<String> = out.first().map(|c| c.text.clone());
            let (front, back) = self.prefix_candidates(&normalized, &cuts, top.as_deref());
            append_unique(&mut prefixes, back);
            append_unique(&mut prefixes, front);
            prefixes.sort_by(|a, b| b.consumed.cmp(&a.consumed));
        }
        if !lattice.complete {
            // 整个输入就是半个音节（`w`、`zh`、`zhon`）：先给这批音节的字。
            // 搜狗单打一个 `w` 出「我 为 无」，就是这个行为；字母本身不是音节，
            // 走不到全拼搜索，只能靠音节前缀展开。
            let extra = self.partial_syllable_candidates(&normalized, 0, limit);
            merge_unique(&mut out, extra, limit);
        }
        if out.len() < limit {
            // 简拼与混拼都走索引：导入时为每个多字词建了「全拼前缀 + 首字母后缀」的
            // 全部变体，查询是一次哈希。`nh` → 女孩、`zg` → 这个、
            // `zhongg` → 中国、`beijdx` → 北京大学 都从这里出。
            //
            // 「一个音节都切不出来」= 纯简拼。`kzq` 的 `k` 不是音节，整串只能按
            // 首字母查；之前这里一律按混拼查，纯简拼全部落空，`nh`、`zg`、`kzq`
            // 只能看到原样字母。
            // 「整串一个真实音节都切不出来」= 纯简拼。`kzq`、`ywt` 的 `k`、`y`
            // 不是完整音节，整串只能按首字母查；只认 `prefix_len == 0` 不够：
            // 纠错边也可能把半截输入接到前面，让 `ywt` 误走混拼索引而全部落空。
            let pure_initials = lattice.prefix_len == 0 || !lattice.has_real_syllable;
            if pure_initials || out.len() < limit {
                let extra = self.index_candidates(&normalized, pure_initials, limit);
                merge_unique(&mut out, extra, limit);
            }
        }
        // 长句的全拼/简拼走精确用户索引；常规搜索的句子跨度及混拼枚举有更低上限。
        let extra = self.learned_phrase_candidates(&normalized, limit);
        for cand in extra.into_iter().rev() {
            if !out
                .iter()
                .any(|old| old.text == cand.text && old.consumed == cand.consumed)
            {
                out.insert(0, cand);
            }
        }
        // 通用混拼：每个音节都可以全拼或只打首字母，全拼不必集中在开头。
        // `zmyangl` = z + m + yang + l → 怎么样了；`zmyang` 里的 `yang`
        // 是完整音节，按旧索引（全拼前缀 + 首字母后缀）查不到。
        if !lattice.complete
            && out.len() < limit
            && normalized.bytes().all(|b| b.is_ascii_lowercase())
        {
            let extra = self.mixed_candidates(&normalized, limit);
            merge_unique(&mut out, extra, limit);
            // 多打了尾巴上的首字母、或最后一个音节还没打完（上面没命中整串）：
            // 退到最长的、能按通用混拼命中的前缀，作为段落候选。选中它只上屏
            // 这一段，剩下的字母留在组字区里继续选。`zmyangl` → 怎么样了
            // 之后接「怎么样」（消费 `zmyang`，尾巴 `l` 继续组字）。
            if out.len() < limit {
                for cut in (2..n).rev() {
                    if !normalized.is_char_boundary(cut) {
                        continue;
                    }
                    let head = &normalized[..cut];
                    let mut extra = self.mixed_candidates(head, limit);
                    if extra.is_empty() {
                        continue;
                    }
                    for cand in &mut extra {
                        cand.consumed = cut;
                    }
                    merge_unique(&mut out, extra, limit);
                    break;
                }
            }
        }
        if !lattice.complete && lattice.prefix_len > 0 {
            // `tes` has a complete `te` syllable followed by an unfinished `s`.
            // Keep the single-character choices for the completed prefix available
            // even when mixed-prefix search already returned longer words.
            let prefix_len = lattice.prefix_len.min(n);
            if normalized.is_char_boundary(prefix_len) {
                let head = &normalized[..prefix_len];
                let head_lattice = self.table.split(head);
                if head_lattice.complete {
                    let mut singles: Vec<_> = self
                        .search(head, &head_lattice)
                        .into_iter()
                        .filter(|cand| cand.text.chars().count() == 1)
                        .collect();
                    for cand in &mut singles {
                        cand.consumed = n;
                    }
                    append_unique(&mut out, singles);
                }
            }
        }
        if out.is_empty() && !lattice.complete && !lattice.separator_beyond_prefix() {
            // 尾部音节还没打完（`nih`、`chongx`）：候选退到最长完整前缀。
            // 搜狗就是这个行为——候选跟着打全的部分走，组字里仍显示整串拼音。
            // 不这么做的话，每敲到半个音节候选就塌成一个原始拼音，看着一直在闪。
            let prefix = lattice.prefix_len.min(normalized.len());
            if prefix > 0 && normalized.is_char_boundary(prefix) {
                let head = &normalized[..prefix];
                let head_lattice = self.table.split(head);
                out = self.search(head, &head_lattice);
                for cand in &mut out {
                    cand.consumed = n;
                }
            }
        }
        if out.is_empty() && !lattice.complete {
            // 前缀候选也给不出（`zhon` 这种一上来就是半个音节的）：按末尾那半个
            // 音节展开。
            out = self.partial_syllable_candidates(&normalized, lattice.prefix_len, limit);
        }
        // 学习层自造词可能用全拼、简拼或任意混拼打出；按实际缩写数算分补进候选，
        // 覆盖混拼索引/枚举因全拼优先剪枝或音节数上限漏掉的形态。
        self.merge_self_made_phrases(&normalized, &mut out);
        self.merge_smart_candidates(&normalized, &mut out);
        append_unique(&mut out, prefixes);
        // 完整候选在先；段落候选按消费长度递减，同组保留权重顺序。
        out.sort_by(|a, b| b.consumed.cmp(&a.consumed));
        // 插件候选：自定义短语置顶，日期固定第 3 位（都受 limit 约束）
        self.apply_plugins(&normalized, &mut out, limit);
        // 英文候选和中文候选一起参与学习升权，但只能从第 4 位（下标 3）开始出现。
        // 中英混输关掉时只去掉原样字母，英文词库补全仍按开关走。
        let english = self.english_candidates(input, limit);
        self.place_english(input, &mut out, english, limit);
        out
    }

    /// 把自定义短语、日期/农历并入 `out`。
    ///
    /// 排列固定：自定义短语在最前；日期/农历从下标 2（第三个）开始插。
    fn apply_plugins(&self, input: &str, out: &mut Vec<Candidate>, limit: usize) {
        if limit == 0 {
            return;
        }
        let consumed = input.len();
        if self.config.enable_phrases {
            let head = self.phrases.candidates(input, limit);
            if !head.is_empty() {
                let mut merged = head;
                for c in out.drain(..) {
                    if !merged
                        .iter()
                        .any(|h| h.text == c.text && h.consumed == c.consumed)
                    {
                        merged.push(c);
                    }
                }
                *out = merged;
            }
        }
        if self.config.enable_date_plugin {
            let now = self.fixed_now.unwrap_or_else(date::local_now);
            let texts = date::render_for(input, now, &self.date_plugins);
            let mut insert_at = 2.min(out.len());
            for text in texts {
                if out.iter().any(|c| c.text == text && c.consumed == consumed) {
                    continue;
                }
                let cand = Candidate {
                    text,
                    score: 5000.0,
                    kind: CandidateKind::Plugin,
                    consumed,
                };
                let at = insert_at.min(out.len());
                out.insert(at, cand);
                insert_at = at + 1;
            }
        }
    }

    /// 英文候选：已学英文词、英文词库补全、原样字母，按词频基础分与学习分排序。
    ///
    /// 选中次数与右键调权都经 `learning.boost` 进入 `score`，英文候选因此和
    /// 中文候选一样可以被顶到前面；具体能出现在哪些位置由 [`place_english`] 约束。
    fn english_candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        if limit == 0 {
            return Vec::new();
        }
        let consumed = input.len();
        let mut out: Vec<Candidate> = Vec::new();
        let ln_total = self.lexicon.ln_total_weight();
        if self.config.enable_en_dict {
            let words: Vec<(String, u32)> = self
                .learning
                .english_prefix(input, 3)
                .into_iter()
                .map(|word| (word, 1))
                .chain(en_dict::weighted_prefix_candidates(input, 3))
                .collect();
            for (word, weight) in words {
                let score = ln_prob(weight as f32, ln_total) + self.learning.boost(&word);
                if let Some(old) = out.iter_mut().find(|c| c.text.eq_ignore_ascii_case(&word)) {
                    old.score = old.score.max(score);
                    continue;
                }
                out.push(Candidate {
                    text: word,
                    score,
                    kind: CandidateKind::English,
                    consumed,
                });
            }
            out.sort_by(|a, b| b.score.total_cmp(&a.score));
            out.truncate(3);
        }
        // 中文输入里也给一个原样字母候选，想直接打出这串英文时选它即可。
        // 中英混输关掉时这条去掉。
        if self.config.enable_mixed_en && !out.iter().any(|c| c.text == input) {
            out.push(Candidate {
                text: input.to_string(),
                score: ln_prob(1.0, ln_total) + self.learning.boost(input),
                kind: CandidateKind::English,
                consumed,
            });
        }
        // 总分高的排前面；同分保持原顺序（已学词/词库词在前，原样字母在后）
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    }

    /// 把英文候选放进总候选表：英文只能出现在第 4 位及以后（下标 ≥ 3）。
    ///
    /// 保留中文自身的分组顺序；英文按分数寻找插入点，最早为下标 3。
    /// 不足三位时没有合法的英文位置，就不列英文（原样字母仍可用回车直接上屏）。
    /// 一个非英文候选都没有（纯英文或乱码）时直接透传英文候选，原样字母排第一。
    fn place_english(
        &self,
        input: &str,
        out: &mut Vec<Candidate>,
        english: Vec<Candidate>,
        limit: usize,
    ) {
        const ENGLISH_MIN_INDEX: usize = 3;
        let mut english: Vec<Candidate> = english
            .into_iter()
            .filter(|c| !out.iter().any(|old| old.text.eq_ignore_ascii_case(&c.text)))
            .collect();
        if out.is_empty() {
            if english.is_empty() && limit > 0 {
                // 兜底：没有任何候选时仍把原样字母透传出去，屏幕上才有东西
                english.push(Candidate {
                    text: input.to_string(),
                    score: 0.0,
                    kind: CandidateKind::English,
                    consumed: input.len(),
                });
            }
            if let Some(pos) = english.iter().position(|c| c.text == input) {
                let raw = english.remove(pos);
                english.insert(0, raw);
            }
            out.extend(english);
            out.truncate(limit);
            return;
        }
        if limit <= ENGLISH_MIN_INDEX || out.len() < ENGLISH_MIN_INDEX {
            out.truncate(limit);
            return;
        }
        for candidate in english {
            let at = out
                .iter()
                .enumerate()
                .skip(ENGLISH_MIN_INDEX)
                .find(|(_, old)| old.score < candidate.score)
                .map_or(out.len(), |(i, _)| i);
            out.insert(at, candidate);
        }
        out.truncate(limit);
    }

    /// 按音节切分的位置（字节下标，升序，不含 0 与末尾）。
    ///
    /// 用音节自身的词频做 DP：`xian` 是 `xian` 还是 `xi'an`、`nihao` 是 `ni'hao`
    /// 还是 `niha'o`，取决于哪种切法的音节更常见。它只决定「段落候选切在哪」，
    /// 不参与整句打分，所以不需要波束，单条最优路径就够。
    fn syllable_cuts(&self, _input: &str, lattice: &Lattice) -> Vec<usize> {
        let n = lattice.len;
        if n == 0 {
            return Vec::new();
        }
        let mut best = vec![f32::NEG_INFINITY; n + 1];
        let mut prev = vec![0usize; n + 1];
        best[0] = 0.0;
        for start in 0..n {
            if !best[start].is_finite() {
                continue;
            }
            for edge in &lattice.edges[start] {
                // 强制分词符不产生音节，按中性分通过
                let w = if edge.separator {
                    0.0
                } else {
                    self.lexicon.syllable_ln(edge.syl)
                };
                let score = best[start] + w;
                if score > best[edge.end] {
                    best[edge.end] = score;
                    prev[edge.end] = start;
                }
            }
        }
        if !best[n].is_finite() {
            return Vec::new();
        }
        let mut cuts = Vec::new();
        let mut at = n;
        while at > 0 {
            let p = prev[at];
            if p > 0 {
                cuts.push(p);
            }
            if p == at {
                break;
            }
            at = p;
        }
        cuts.reverse();
        cuts
    }

    /// 段落候选：每个音节边界之前的那段输入的候选。
    ///
    /// `zhegeci` 切成 `zhe|ge|ci`，就给「这」和「这个」两组，
    /// 选中哪一组就只上屏那一组，后面的继续组字。三字词不在词库里时，
    /// 这是唯一能逐字挑出一条新词组的路子。
    ///
    /// 返回两组：`front` 是第一个音节的候选，`back` 是更长前缀的候选。
    /// 调用方统一按消费长度排序，放到所有完整候选之后。
    ///
    /// `top` 是整句首选，第一个音节里跟它同头的那张字会被提到最前面：
    /// `beijingdaxue` 首选「北京大学」，那「北」就该排在「被」「备」之前——
    /// 高频单字的权重都被截到同一个上限，光看权重排不出人想要的那个。
    fn prefix_candidates(
        &self,
        input: &str,
        cuts: &[usize],
        top: Option<&str>,
    ) -> (Vec<Candidate>, Vec<Candidate>) {
        const FIRST_CUT: usize = 128;
        const PER_CUT: usize = 2;
        let head_char = top.and_then(|t| t.chars().next());
        let n = input.len();
        let mut front = Vec::new();
        let mut back = Vec::new();
        // 降序收集较长前缀，使预算优先用于最长可选段落；第一音节单独保留。
        for (i, &cut) in cuts.iter().enumerate().rev() {
            if cut == 0 || cut >= n || (i > 0 && back.len() >= 12) {
                continue;
            }
            // 切点可能正好落在用户手打的分隔符后面（`zhe'|geci`）
            let head = input[..cut].trim_end_matches('\'');
            if head.is_empty() {
                continue;
            }
            let consumed = head.len();
            let head_lattice = self.table.split(head);
            if !head_lattice.complete {
                continue;
            }
            let mut cands = self.search(head, &head_lattice);
            for cand in &mut cands {
                cand.consumed = consumed;
            }
            if i == 0 {
                // 第一音节保留最多 128 个字，保证像 `tuozhu` 里的「拓」
                // 能从整句候选中选出来；其他切点仍只取少量以控制长句候选规模。
                if let Some(c) = head_char
                    && let Some(pos) = cands
                        .iter()
                        .position(|x| x.text.starts_with(c) && x.text.chars().count() == 1)
                {
                    let hit = cands.remove(pos);
                    cands.insert(0, hit);
                }
                cands.truncate(FIRST_CUT);
                append_unique(&mut front, cands);
            } else {
                cands.truncate(PER_CUT);
                append_unique(&mut back, cands);
            }
        }
        (front, back)
    }

    /// 简拼与混拼的候选，统一从索引取。
    ///
    /// 两种输入的共同点：都是「音节没打全」，所以按音节数扣缩写分。
    /// 扣完之后，只要有全拼切法，它就一定排在这些候选前面——「能打全就打全」
    /// 是搜狗手感的底线。
    ///
    /// `pure_initials` 区分两种缩写形态，判据是「整串能不能切出一个完整音节」：
    ///
    /// - `nh`、`kzq`、`bjdx` 一个音节都切不出来（`k` 本身不是音节），每个字母都是
    ///   某个音节的首字母，只能查首字母串索引。
    /// - `zheg`、`kongzq` 开头就是完整音节，末尾挂着半个音节。这时查首字母串是错的：
    ///   `zheg` 会被当成 `zh e g` 的首字母串，命中「找活儿干」这种八竿子打不着的词；
    ///   混拼索引恰好是对的——「zhe」+「g」开头的第二个音节，命中「这个」「这股」。
    fn index_candidates(&self, input: &str, pure_initials: bool, limit: usize) -> Vec<Candidate> {
        let ids = if pure_initials {
            self.lexicon.by_initials(input)
        } else {
            self.lexicon.by_mixed(input)
        };
        if ids.is_empty() {
            return Vec::new();
        }
        let ln_total = self.lexicon.ln_total_weight();
        let mut scored: Vec<(f32, u32)> = ids
            .iter()
            .map(|&id| {
                let w = self.lexicon.word(id);
                let abbreviated = if pure_initials {
                    w.syls.len()
                } else {
                    self.mixed_key_abbreviated(input, w)
                };
                (self.abbrev_score(id, ln_total, abbreviated), id)
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.truncate_keep_phrases(&mut scored, limit);
        scored
            .into_iter()
            .map(|(score, id)| {
                let w = self.lexicon.word(id);
                Candidate {
                    text: w.text.to_string(),
                    score,
                    kind: if w.user {
                        CandidateKind::User
                    } else {
                        CandidateKind::Phrase
                    },
                    consumed: input.len(),
                }
            })
            .collect()
    }

    /// `by_mixed` 里的词命中了 `input` 时，它有几个音节是按首字母打的。
    ///
    /// 混拼索引键是「前 k 个音节全拼 + 其余音节首字母」；同一输入偶尔
    /// 能由不同 k 拼出来，取缩写最少（k 最大）的那种切法来扣分。
    fn mixed_key_abbreviated(&self, input: &str, word: crate::lexicon::Word<'_>) -> usize {
        let n = word.syls.len();
        if n <= 1 {
            return n;
        }
        for k in (1..n).rev() {
            let mut key = String::with_capacity(input.len());
            for &syl in &word.syls[..k] {
                key.push_str(self.table.name(syl));
            }
            for &syl in &word.syls[k..] {
                if let Some(c) = self.table.name(syl).chars().next() {
                    key.push(c);
                }
            }
            if key == input {
                return n - k;
            }
        }
        n
    }

    /// 输入是否正好是这个自造词的一种拼法（全拼、简拼或任意混拼）。
    /// 返回其中按首字母打的音节数，取缩写最少的一种切法；不匹配返回 `None`。
    ///
    /// 专查学习层的自造词，不依赖混拼索引和枚举剪枝：像 `chufa`（chu + f + a）
    /// 这种「缩写片段刚好拼成另一个合法音节」的混拼，通用枚举会按全拼优先
    /// 剪掉，但自造词仍应能被认出来并进入候选计算。
    fn match_self_made_phrase(&self, input: &str, names: &[&str]) -> Option<usize> {
        let m = input.len();
        let n = names.len();
        if n == 0 || m < n || m > n * MAX_SYLLABLE_LEN {
            return None;
        }
        let mut cur = vec![u8::MAX; m + 1];
        cur[0] = 0;
        for (i, &name) in names.iter().enumerate() {
            let syl = self.table.lookup(name)?;
            let mut next = vec![u8::MAX; m + 1];
            let remaining = n - i - 1;
            for pos in 0..=m {
                let abbr = cur[pos];
                if abbr == u8::MAX {
                    continue;
                }
                // 首字母；单字母音节本身就是完整音节，不按缩写算
                if pos < m && name.as_bytes()[0] == input.as_bytes()[pos] {
                    let cost = if name.len() == 1 { 0 } else { 1 };
                    let np = pos + 1;
                    let left = m - np;
                    if left >= remaining && left <= remaining * MAX_SYLLABLE_LEN {
                        next[np] = next[np].min(abbr + cost);
                    }
                }
                // 完整音节（含模糊音等价类）
                for len in 2..=MAX_SYLLABLE_LEN.min(m - pos) {
                    let tok = &input[pos..pos + len];
                    if !self.table.variants(tok).contains(&syl) {
                        continue;
                    }
                    let np = pos + len;
                    let left = m - np;
                    if left >= remaining && left <= remaining * MAX_SYLLABLE_LEN {
                        next[np] = next[np].min(abbr);
                    }
                }
            }
            cur = next;
        }
        (cur[m] != u8::MAX).then_some(cur[m] as usize)
    }

    /// 把匹配当前输入、但还没出现在普通候选里的自造词补进来。
    ///
    /// 按缩写规则算出分数后，插到 `out` 中第一个比它低分的候选前面；
    /// 这样全拼仍能优先，而缩写形态与全拼撞车的自造词（`chufa` → 出方案）
    /// 也能凭分数进入候选表，而不是被整段丢掉。
    fn merge_self_made_phrases(&self, input: &str, out: &mut Vec<Candidate>) {
        if input.len() < 2
            || input.len() > MAX_INPUT
            || !input.bytes().all(|b| b.is_ascii_lowercase())
        {
            return;
        }
        let first = input.as_bytes()[0];
        let ln_total = self.lexicon.ln_total_weight();
        let mut extra = Vec::new();
        for (text, syllables) in self.learning.phrase_entries() {
            let Some(first_name) = syllables.split_whitespace().next() else {
                continue;
            };
            if first_name.as_bytes().first().copied() != Some(first) {
                continue;
            }
            if out.iter().any(|c| c.text == text) {
                continue;
            }
            let names: Vec<&str> = syllables.split_whitespace().collect();
            let Some(abbreviated) = self.match_self_made_phrase(input, &names) else {
                continue;
            };
            let mut syls = Vec::with_capacity(names.len());
            let mut valid = true;
            for name in &names {
                match self.table.lookup(name) {
                    Some(syl) => syls.push(syl),
                    None => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid {
                continue;
            }
            let Some(&id) = self
                .lexicon
                .by_syls(&syls)
                .iter()
                .find(|&&id| self.lexicon.word(id).text == text)
            else {
                continue;
            };
            let score = self.abbrev_score(id, ln_total, abbreviated);
            extra.push(Candidate {
                text: text.to_string(),
                score,
                kind: CandidateKind::User,
                consumed: input.len(),
            });
        }
        extra.sort_by(|a, b| b.score.total_cmp(&a.score));
        for cand in extra {
            if out.iter().any(|c| c.text == cand.text) {
                continue;
            }
            let at = out
                .iter()
                .position(|c| cand.score > c.score)
                .unwrap_or(out.len());
            out.insert(at, cand);
        }
    }

    /// 长句按已学习的规范读音核对整串全拼或逐字首字母。
    fn learned_phrase_candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        if !input.bytes().all(|b| b.is_ascii_lowercase()) {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let ln_total = self.lexicon.ln_total_weight();
        let mut seen = std::collections::HashSet::new();
        let initials = self.lexicon.by_initials(input);
        for &id in self
            .lexicon
            .by_long_pinyin(input)
            .iter()
            .chain(initials.iter())
        {
            if !seen.insert(id) {
                continue;
            }
            let word = self.lexicon.word(id);
            if !word.user || word.syls.len() <= 8 || word.syls.len() > MAX_PHRASE_CHARS {
                continue;
            }
            let score = self.word_score(id, ln_total);
            hits.push(Candidate {
                text: word.text.to_string(),
                score,
                kind: CandidateKind::User,
                consumed: input.len(),
            });
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(limit);
        hits
    }

    /// 长句按音节递归拼接词库短语；每个位置限制词数和后缀路径数。
    fn long_phrase_candidates(
        &self,
        input: &str,
        lattice: &Lattice,
        limit: usize,
    ) -> Vec<Candidate> {
        let tokens: Vec<&str> = if input.contains('\'') {
            input.split('\'').collect()
        } else {
            let mut start = 0;
            let mut tokens = Vec::new();
            for end in self
                .syllable_cuts(input, lattice)
                .into_iter()
                .chain(std::iter::once(input.len()))
            {
                tokens.push(&input[start..end]);
                start = end;
            }
            tokens
        };
        if tokens.len() < 5
            || tokens.len() > MAX_PHRASE_CHARS
            || tokens.iter().any(|s| s.is_empty())
        {
            return Vec::new();
        }
        let variants: Vec<_> = tokens.iter().map(|t| self.table.variants(t)).collect();
        if variants.iter().any(|v| v.is_empty()) {
            return Vec::new();
        }
        let len = tokens.len();
        let mut choices: Vec<Vec<u32>> = vec![Vec::new(); len];
        for start in 0..len {
            let mut paths: Vec<Vec<Syl>> = vec![Vec::new()];
            for end in start..(start + MAX_WORD_SYLLABLES).min(len) {
                let mut next = Vec::new();
                for path in &paths {
                    for &syl in variants[end] {
                        if next.len() >= MAX_SPANS {
                            break;
                        }
                        let mut p = path.clone();
                        p.push(syl);
                        next.push(p);
                    }
                }
                paths = next;
                for path in &paths {
                    choices[start].extend(self.lexicon.by_syls(path).iter().copied());
                }
                if paths.is_empty() {
                    break;
                }
            }
            choices[start].sort_unstable();
            choices[start].dedup();
            let ln_total = self.lexicon.ln_total_weight();
            choices[start].sort_by(|&a, &b| {
                let score = |id| self.word_score(id, ln_total);
                score(b).total_cmp(&score(a))
            });
            choices[start].truncate(12);
        }
        let mut suffix: Vec<Vec<(f32, Vec<u32>)>> = vec![Vec::new(); len + 1];
        suffix[len].push((0.0, Vec::new()));
        let ln_total = self.lexicon.ln_total_weight();
        for start in (0..len).rev() {
            let mut paths = Vec::new();
            for &id in &choices[start] {
                let word = self.lexicon.word(id);
                let end = start + word.syls.len();
                if end > len
                    || !word
                        .syls
                        .iter()
                        .enumerate()
                        .all(|(i, syl)| variants[start + i].contains(syl))
                {
                    continue;
                }
                for (rest_score, rest) in &suffix[end] {
                    let fuzzy_cost = word
                        .syls
                        .iter()
                        .enumerate()
                        .filter(|(i, syl)| self.table.lookup(tokens[start + i]) != Some(**syl))
                        .count() as f32
                        * 2.0;
                    let pair = rest.first().map_or(0.0, |&next| self.pair_score(id, next));
                    let mut path = Vec::with_capacity(rest.len() + 1);
                    path.push(id);
                    path.extend_from_slice(rest);
                    paths.push((
                        rest_score + self.word_score(id, ln_total) - fuzzy_cost + pair,
                        path,
                    ));
                }
            }
            paths.sort_by(|a, b| b.0.total_cmp(&a.0));
            paths.truncate(BEAM_WIDTH);
            suffix[start] = paths;
        }
        suffix[0]
            .iter()
            .filter(|(_, path)| path.len() > 1)
            .take(limit)
            .map(|(score, path)| {
                let text: String = path.iter().map(|&id| self.lexicon.word(id).text).collect();
                let mut tail = Tail::default();
                let mut grammar = 0.0;
                for (i, &id) in path.iter().enumerate() {
                    let word = self.lexicon.word(id);
                    grammar += self.grammar_delta(tail.as_slice(), word.text, i + 1 == path.len());
                    tail = tail.push_word(word.text);
                }
                let mut final_score =
                    *score + grammar + self.learning.boost(&text) + self.time_bonus(&text);
                if let Some(&last) = path.last() {
                    let word = self.lexicon.word(last);
                    if word.syls.len() == 1
                        && word.text.chars().next().is_some_and(is_sentence_final)
                    {
                        final_score += SENTENCE_FINAL_BONUS;
                    }
                }
                Candidate {
                    text,
                    score: final_score,
                    kind: CandidateKind::Phrase,
                    consumed: input.len(),
                }
            })
            .fold(Vec::new(), |mut out: Vec<Candidate>, cand| {
                if !out.iter().any(|old| old.text == cand.text) {
                    out.push(cand);
                }
                out
            })
    }

    /// 通用混拼查询：输入里的每个音节可以是完整音节，也可以只打首字母，
    /// 完整音节可以出现在任意位置（`zmyangl` = z + m + yang + l）。
    ///
    /// 先枚举输入所有可能的「音节/首字母」切分；每段首字母拼起来就是简拼键，
    /// 直接查 `by_initials`，再拿切分模式逐音节过滤（单字母段只比首字母，
    /// 多字母段要求是同一音节等价类）。这样一个两字词到十六字词的混拼都能命中，
    /// 不用给词库建 2^音节数 张索引。
    fn mixed_candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        // 自造词最长 16 字，混拼枚举也要覆盖到 16 个音节。
        const MAX_TOKENS: usize = MAX_PHRASE_CHARS;
        const MAX_NODES: usize = 16384;
        if !(2..=MAX_INPUT).contains(&input.len()) || !input.bytes().all(|b| b.is_ascii_lowercase())
        {
            return Vec::new();
        }
        let n = input.len();
        let mut seen_ids: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        let mut scored: Vec<(f32, u32)> = Vec::new();
        let ln_total = self.lexicon.ln_total_weight();
        // 栈里放的是「当前切到哪 + 已切出的片段（起始..结束）」
        let mut stack: Vec<(usize, Vec<(usize, usize)>, String)> =
            vec![(0, Vec::new(), String::new())];
        let mut nodes = 0usize;
        while let Some((pos, tokens, key)) = stack.pop() {
            nodes += 1;
            if nodes > MAX_NODES {
                break;
            }
            if pos == n {
                if tokens.len() < 2 {
                    continue;
                }
                for id in self.lexicon.by_initials(&key).iter().copied() {
                    let w = self.lexicon.word(id);
                    if w.syls.len() != tokens.len() {
                        continue;
                    }
                    let mut ok = true;
                    let mut abbreviated = 0usize;
                    for (&(a, b), &syl) in tokens.iter().zip(w.syls) {
                        let tok = &input[a..b];
                        let name = self.table.name(syl);
                        if tok.len() == 1 {
                            if !name.starts_with(tok) {
                                ok = false;
                                break;
                            }
                            // `a`、`e` 这类单字母本身也是完整音节，不按缩写扣分。
                            if name != tok {
                                abbreviated += 1;
                            }
                        } else if !self.table.variants(tok).contains(&syl) {
                            ok = false;
                            break;
                        }
                    }
                    if !ok {
                        continue;
                    }
                    let score = self.abbrev_score(id, ln_total, abbreviated);
                    // 同一个词可能被多种切法命中，保留缩写最少（分最高）的那种
                    match seen_ids.get(&id) {
                        Some(&idx) => {
                            if score > scored[idx].0 {
                                scored[idx].0 = score;
                            }
                        }
                        None => {
                            seen_ids.insert(id, scored.len());
                            scored.push((score, id));
                        }
                    }
                }
                continue;
            }
            if tokens.len() >= MAX_TOKENS {
                continue;
            }
            let max_len = 6.min(n - pos);
            // 完整音节优先：这个位置能切出多字母音节（`zheg` 的 `zhe`）时，
            // 不把它拆成首字母串（`z h e g` 会命中「找活儿干」这种无关四字词）。
            let mut syllables: Vec<usize> = Vec::new();
            for len in 2..=max_len {
                if !self.table.variants(&input[pos..pos + len]).is_empty() {
                    syllables.push(len);
                }
            }
            if syllables.is_empty() {
                // 选项一：这个字母单独成段，当首字母用
                let mut next_tokens = tokens.clone();
                next_tokens.push((pos, pos + 1));
                let mut next_key = key.clone();
                next_key.push(input.as_bytes()[pos] as char);
                stack.push((pos + 1, next_tokens, next_key));
            }
            // 选项二：从这个位置起切出一个完整音节
            for len in syllables {
                let slice = &input[pos..pos + len];
                let mut next_tokens = tokens.clone();
                next_tokens.push((pos, pos + len));
                let mut next_key = key.clone();
                next_key.push(slice.as_bytes()[0] as char);
                stack.push((pos + len, next_tokens, next_key));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        self.truncate_keep_phrases(&mut scored, limit);
        scored
            .into_iter()
            .map(|(score, id)| {
                let w = self.lexicon.word(id);
                Candidate {
                    text: w.text.to_string(),
                    score,
                    kind: if w.user {
                        CandidateKind::User
                    } else {
                        CandidateKind::Phrase
                    },
                    consumed: input.len(),
                }
            })
            .collect()
    }

    /// 末尾半个音节的候选：把 `w`、`zh`、`zhon` 展开成所有以它开头的音节，
    /// 取这批音节下的字（单字词条），按权重排。
    ///
    /// 只在「整串切不通、前面的前缀也给不出候选」时兜底。搜索和简拼索引都走空，
    /// 说明用户打的字母还不足以拼成一个音节，这时给这个字母开头的常用字，
    /// 正是搜狗的手感：`w` → 我 为 无 问…，`h` → 好 会 和 还…
    fn partial_syllable_candidates(
        &self,
        input: &str,
        prefix_len: usize,
        limit: usize,
    ) -> Vec<Candidate> {
        let tail = &input[prefix_len.min(input.len())..];
        // 半个音节最多 6 个字母（zhuang）；带分隔符、带数字都不属于这条路径
        if tail.is_empty() || tail.len() > 6 || !tail.bytes().all(|b| b.is_ascii_lowercase()) {
            return Vec::new();
        }
        let ln_total = self.lexicon.ln_total_weight();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for syl in self.table.expand_prefix(tail) {
            for id in self.lexicon.by_syls(&[syl]).iter().copied() {
                let w = self.lexicon.word(id);
                // 同一个字可能挂在多个音节下（`这` 有 zhe / zhei），按文字去重
                if !seen.insert(w.text.to_string()) {
                    continue;
                }
                let score = self.word_score(id, ln_total) + ABBREV_PENALTY;
                out.push(Candidate {
                    text: w.text.to_string(),
                    score,
                    kind: if w.user {
                        CandidateKind::User
                    } else {
                        CandidateKind::Word
                    },
                    consumed: input.len(),
                });
            }
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out.truncate(limit);
        out
    }

    fn search(&self, input: &str, lattice: &Lattice) -> Vec<Candidate> {
        let n = lattice.len;
        let ln_total = self.lexicon.ln_total_weight();
        // 每个位置的可行音节序列只算一次：波束里 8 个状态共用同一份枚举结果，
        // 否则同一个位置要重复展开 8 遍，词典大了就是纯浪费。
        let spans_at: Vec<Vec<Span>> = (0..n).map(|pos| self.spans(input, lattice, pos)).collect();
        let mut beams: Vec<Vec<State>> = vec![Vec::new(); n + 1];
        beams[0].push(State {
            score: 0.0,
            repair: 0.0,
            words: Vec::new(),
            last: NO_PREV,
            tail: Tail::default(),
        });

        for pos in 0..n {
            if beams[pos].is_empty() {
                continue;
            }
            // 借出本位置的解；push 到后面位置不影响它
            let mut incoming = std::mem::take(&mut beams[pos]);
            incoming.sort_by(|a, b| b.score.total_cmp(&a.score));
            incoming.truncate(BEAM_WIDTH);

            for state in &incoming {
                for span in &spans_at[pos] {
                    // 纠错预算：整句最多花 MAX_REPAIR。超了就是「一句话错两处」，
                    // 那更可能是乱码，不该继续拼成中文。
                    let repair = state.repair + span.repair;
                    if repair > MAX_REPAIR {
                        continue;
                    }
                    for &id in &span.ids {
                        let word = self.lexicon.word(id);
                        let mut score = state.score - span.cost + self.word_score(id, ln_total);
                        if state.last != NO_PREV {
                            score += self.pair_score(state.last, id);
                        }
                        // 语言模型：前文最后几个字 + 当前词。`is_rear` 只在整句收尾时
                        // 才让「词出现在句末」这条证据参与打分。
                        let is_rear = span.end == n;
                        score += self.grammar_delta(state.tail.as_slice(), word.text, is_rear);

                        let mut words = state.words.clone();
                        words.push(id);
                        beams[span.end].push(State {
                            score,
                            repair,
                            words,
                            last: id,
                            tail: state.tail.push_word(word.text),
                        });
                    }
                }
            }
            // 部分解用完就丢；`pos` 只会被处理一次，不需要回填
            drop(incoming);
        }

        let mut finals = std::mem::take(&mut beams[n]);
        // 句末语气词加分：`吃饭把` / `吃饭吧` 这种同音争执，词频分不出对错，
        // 但「吧」是语气词、「把」不是——整句末尾落在一个语气词上，几乎总是人想打的。
        // 加分只要够抹平单字词频差（高频虚词都被截到接近同一个权重）就行。
        for state in finals.iter_mut() {
            // 时间感知：早上打 `zaoshanghao`，「早上好」和别的同音组合词频一样，
            // 但「早上」这两个字在上午出现，本身就是一条证据。单字候选也要算，
            // 所以这一步放在 `words.len() < 2` 的 continue 之前。
            //
            // 开关关着时 `time_slot` 恒为 `Unknown`（调用方不会给它设值），
            // 这里连整句文本都不用拼。
            if self.time_slot != TimeSlot::Unknown {
                let text: String = state
                    .words
                    .iter()
                    .map(|&id| self.lexicon.word(id).text)
                    .collect();
                state.score += self.time_bonus(&text);
            }
            if state.words.len() < 2 {
                continue;
            }
            // 整句学习：多个词拼出来的组合不在词库里，词级加分够不到它。
            // 用户选过一次「这歌词」，下次它就该往前站——这是「自造词组」的权重。
            let text: String = state
                .words
                .iter()
                .map(|&id| self.lexicon.word(id).text)
                .collect();
            state.score += self.learning.boost(&text);

            let Some(&last) = state.words.last() else {
                continue;
            };
            let word = self.lexicon.word(last);
            let mut chars = word.text.chars();
            if word.syls.len() == 1
                && let (Some(c), None) = (chars.next(), chars.next())
                && is_sentence_final(c)
            {
                state.score += SENTENCE_FINAL_BONUS;
            }
        }
        finals.sort_by(|a, b| b.score.total_cmp(&a.score));

        let mut out: Vec<Candidate> = Vec::with_capacity(finals.len().min(64));
        let mut seen = std::collections::HashSet::new();
        for state in finals {
            let text: String = state
                .words
                .iter()
                .map(|&id| self.lexicon.word(id).text)
                .collect();
            if text.is_empty() || !seen.insert(text.clone()) {
                continue;
            }
            let kind = if state.words.len() > 1 {
                CandidateKind::Phrase
            } else if self.lexicon.word(state.words[0]).user {
                CandidateKind::User
            } else {
                CandidateKind::Word
            };
            // 整句学习已经算进 `state.score`（见上面的 finals 循环）
            out.push(Candidate {
                text,
                score: state.score,
                kind,
                consumed: input.len(),
            });
            if out.len() >= 64 {
                break;
            }
        }

        // 单音节输入额外补上"按权重排的单字"，波束里可能被整句路径挤掉
        if out.len() < 8 {
            out.extend(self.single_syllable_extras(input, lattice));
        }
        out
    }

    /// 单音节时把该音节下的高频字补进候选尾部。
    fn single_syllable_extras(&self, input: &str, lattice: &Lattice) -> Vec<Candidate> {
        // 取「能走到末尾、代价最低」的那条边。不能拿 `edges[0][0]`：纠错边可能
        // 排在精确边前面，那样补出来的字会带着一个没扣掉的纠错代价。
        let Some(edge) = lattice
            .edges
            .first()
            .and_then(|list| {
                list.iter()
                    .filter(|e| e.end == lattice.len && !e.separator)
                    .min_by(|a, b| a.cost.total_cmp(&b.cost))
            })
            .copied()
        else {
            return Vec::new();
        };
        // 超过预算的纠错路径已经被打分器丢掉，这里也不能偷偷放回来
        if edge.cost > MAX_REPAIR {
            return Vec::new();
        }
        let ln_total = self.lexicon.ln_total_weight();
        let score_of = |id: u32| self.word_score(id, ln_total) - edge.cost;
        let mut ids = self.lexicon.by_syls(&[edge.syl]).to_vec();
        ids.sort_by(|&a, &b| score_of(b).total_cmp(&score_of(a)));
        ids.iter()
            .take(16)
            .map(|&id| {
                let w = self.lexicon.word(id);
                Candidate {
                    text: w.text.to_string(),
                    score: score_of(id),
                    kind: if w.user {
                        CandidateKind::User
                    } else {
                        CandidateKind::Word
                    },
                    consumed: input.len(),
                }
            })
            .collect()
    }

    /// 从 `pos` 出发，枚举所有能连成词条的音节序列。
    fn spans(&self, input: &str, lattice: &Lattice, pos: usize) -> Vec<Span> {
        let mut out = Vec::new();
        // (当前位置, 已选音节, 查询扣分, 实际纠错预算)
        let mut stack: Vec<(usize, Vec<Syl>, f32, f32)> = vec![(pos, Vec::new(), 0.0, 0.0)];
        // 命中数量无法限制无结果的纠错分支；同时约束实际遍历工作量。
        const MAX_SPAN_NODES: usize = 4096;
        let mut nodes = 0;
        while let Some((at, syls, cost, repair)) = stack.pop() {
            nodes += 1;
            if nodes > MAX_SPAN_NODES || out.len() >= MAX_SPANS {
                break;
            }
            if out.len() >= MAX_SPANS || syls.len() >= MAX_WORD_SYLLABLES {
                continue;
            }
            for edge in &lattice.edges[at] {
                // 强制分词符只让位置前进，不进音节序列，也不查词库
                if edge.separator {
                    if edge.end < lattice.len {
                        stack.push((edge.end, syls.clone(), cost, repair));
                    }
                    continue;
                }
                let mut next_syls = syls.clone();
                next_syls.push(edge.syl);
                let next_cost = cost + edge.cost;
                let slice = &input[at..edge.end];
                let fuzzy = edge.cost == 2.0
                    && self.table.lookup(slice) != Some(edge.syl)
                    && self.table.variants(slice).contains(&edge.syl);
                let next_repair = repair + if fuzzy { 0.0 } else { edge.cost };
                // 搜索阶段也拒绝这些路径，在枚举阶段就剪掉，防止连按字母
                // 产生指数级无效路径并堵住共享引擎。
                if next_repair > MAX_REPAIR {
                    continue;
                }
                let ids = self.lexicon.by_syls(&next_syls);
                if !ids.is_empty() {
                    out.push(Span {
                        end: edge.end,
                        ids: ids.to_vec(),
                        cost: next_cost,
                        repair: next_repair,
                    });
                }
                if edge.end < lattice.len {
                    stack.push((edge.end, next_syls, next_cost, next_repair));
                }
            }
        }
        out
    }
}

struct Span {
    end: usize,
    ids: Vec<u32>,
    /// 这条音节链路上纠错边累计的代价，精确匹配为 0
    cost: f32,
    repair: f32,
}

/// 把 `extra` 里还没出现过的候选追加到 `out`，不设上限。
///
/// 段落候选用的是这条：它必须全部留着，不能因为「整句候选已经够了」被截掉。
fn append_unique(out: &mut Vec<Candidate>, extra: Vec<Candidate>) {
    for cand in extra {
        if out.iter().any(|c| c.text == cand.text) {
            continue;
        }
        out.push(cand);
    }
}

/// 把 `extra` 里还没出现过的候选追加到 `out`，最多到 `limit` 个。
///
/// 全拼候选始终排在前面：它们已经按分数降序，简拼/混拼只做补充，
/// 这样"能打全拼就打全拼"的手感不会被缩写候选顶掉。
fn merge_unique(out: &mut Vec<Candidate>, extra: Vec<Candidate>, limit: usize) {
    for cand in extra {
        if out.len() >= limit {
            break;
        }
        if out.iter().any(|c| c.text == cand.text) {
            continue;
        }
        out.push(cand);
    }
}

/// 权重取对数概率。权重 1.0 且总量 1.0 → 0；权重 0 或负数按最低分处理，不让它变成 NaN。
fn ln_prob(w: f32, ln_total: f32) -> f32 {
    if w <= 0.0 {
        return -30.0;
    }
    w.ln() - ln_total
}

/// 与 `learning::WEIGHT_STEP` 同步的一步调权幅度。
fn srf_learning_step() -> f32 {
    crate::learning::WEIGHT_STEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use srf_config::Engine as EngineConfig;

    #[test]
    fn held_letter_queries_leave_engine_responsive() {
        let config = EngineConfig::default();
        let table =
            SyllableTable::with_correction(&config.fuzzy_pairs(), &config.correction_pairs());
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 100.0, &table);
        lex.insert("好", &["hao"], 100.0, &table);
        lex.insert("你好", &["ni", "hao"], 100.0, &table);
        let engine = Engine::new(table, lex, Bigram::new(), Learning::new(), config);
        for n in 1..=MAX_INPUT {
            let input = format!("c{}", "s".repeat(n - 1));
            let started = std::time::Instant::now();
            let _ = engine.candidates(&input, 27);
            assert!(
                started.elapsed() < std::time::Duration::from_millis(500),
                "held letter length {n}: {:?}",
                started.elapsed()
            );
        }
        assert!(!engine.candidates("nihao", 9).is_empty());
    }

    #[test]
    fn fuzzy_match_is_temporarily_penalized_but_keeps_learning_boost() {
        let table = SyllableTable::new(&[("zh".into(), "z".into())]);
        let mut lex = Lexicon::new();
        lex.insert("总", &["zong"], 100.0, &table);
        lex.insert("中", &["zhong"], 100.0, &table);
        let mut engine = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let hits = engine.candidates("zong", 8);
        assert!(
            hits.iter().position(|c| c.text == "总") < hits.iter().position(|c| c.text == "中")
        );
        let fuzzy_score = hits.iter().find(|c| c.text == "中").unwrap().score;
        engine.learning_mut().adjust_weight("中", 4.5);
        let boosted = engine.candidates("zong", 8);
        assert!(boosted.iter().find(|c| c.text == "中").unwrap().score > fuzzy_score + 4.0);
        assert_eq!(engine.lexicon().word(1).weight, 100.0);
        let lattice = engine.table().split("zong'zong'zong");
        assert!(
            engine
                .search("zong'zong'zong", &lattice)
                .iter()
                .any(|c| c.text == "中中中")
        );
    }

    #[test]
    fn new_phrase_gets_one_eight_point_bonus_on_the_same_score_scale() {
        let mut engine = build();
        assert!(engine.learn_phrase("你耗", "nihao"));
        let id = engine
            .lexicon
            .by_syls(&engine.canonical_syllables("你耗", "nihao").unwrap())
            .iter()
            .copied()
            .find(|&id| engine.lexicon.word(id).text == "你耗")
            .unwrap();
        let ln_total = engine.lexicon.ln_total_weight();
        assert!(
            (engine.word_score(id, ln_total) - ln_prob(PHRASE_WEIGHT, ln_total) - 8.0).abs()
                < 0.001
        );
        engine.adjust_weight("你耗", true);
        assert!(
            (engine.word_score(id, ln_total) - ln_prob(PHRASE_WEIGHT, ln_total) - 9.5).abs()
                < 0.001
        );
    }

    #[test]
    fn long_sentence_uses_multi_character_words_after_third_token() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        for (text, pinyin) in [
            ("长", "chang"),
            ("句", "ju"),
            ("子", "zi"),
            ("拼", "pin"),
            ("接", "jie"),
            ("候", "hou"),
            ("选", "xuan"),
        ] {
            lex.insert(text, &[pinyin], 100.0, &table);
        }
        lex.insert("长句子", &["chang", "ju", "zi"], 500.0, &table);
        lex.insert("拼接", &["pin", "jie"], 500.0, &table);
        lex.insert("候选", &["hou", "xuan"], 500.0, &table);
        let engine = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let hits = engine.candidates("chang'ju'zi'pin'jie'hou'xuan", 9);
        assert!(
            hits.iter()
                .any(|c| c.text == "长句子拼接候选" && c.consumed == 28),
            "{hits:?}"
        );
        assert!(
            engine
                .candidates("changjuzipinjiehouxuan", 9)
                .iter()
                .any(|c| c.text == "长句子拼接候选")
        );
    }

    #[test]
    fn real_dict_tuozhu_offers_tuo_char_for_composition() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon.txt");
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.load_file(&path, &table).unwrap();
        let engine = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let single = engine.candidates("tuo", 128);
        assert!(single.iter().any(|c| c.text == "拓"));
        // 完整双字候选全部列完，才轮到单字；拓仍应能翻页选到。
        let combined = engine.candidates("tuozhu", 256);
        let candidates: Vec<_> = combined
            .iter()
            .enumerate()
            .filter(|(_, c)| c.text == "拓")
            .collect();
        assert!(
            candidates.iter().any(|(_, c)| c.consumed == 3),
            "拓: {candidates:?}; tuozhu: {:?}",
            combined
                .iter()
                .take(40)
                .map(|c| (&c.text, c.consumed))
                .collect::<Vec<_>>()
        );
        let mut engine = engine;
        let mut session = crate::session::Session::new(9);
        for ch in "tuozhu".chars() {
            session.handle(crate::session::Key::Char(ch), &mut engine);
        }
        let mut found = false;
        for _ in 0..32 {
            if let Some(idx) = session
                .page_candidates()
                .iter()
                .position(|c| c.text == "拓")
            {
                assert_eq!(
                    session.commit_candidate(idx, &mut engine),
                    crate::session::Outcome::CommitPartial {
                        text: "拓".into(),
                        rest: "zhu".into()
                    }
                );
                found = true;
                break;
            }
            if session.handle(crate::session::Key::PageDown, &mut engine)
                != crate::session::Outcome::Updated
            {
                break;
            }
        }
        assert!(found, "拓应能从分页候选中选出");
        assert!(
            session.candidates().iter().any(|c| c.text == "竹"),
            "剩余 zhu 应能选竹"
        );
        let mut bamboo = None;
        for _ in 0..8 {
            if let Some(idx) = session
                .page_candidates()
                .iter()
                .position(|c| c.text == "竹")
            {
                bamboo = Some(idx);
                break;
            }
            if session.handle(crate::session::Key::PageDown, &mut engine)
                != crate::session::Outcome::Updated
            {
                break;
            }
        }
        let bamboo = bamboo.expect("竹应能从后续页选出");
        assert_eq!(
            session.commit_candidate(bamboo, &mut engine),
            crate::session::Outcome::Commit("竹".into())
        );
        assert_eq!(session.last_committed(), Some("拓竹"));
        assert!(
            engine
                .candidates("tuozhu", 32)
                .iter()
                .any(|c| c.text == "拓竹")
        );
    }

    fn build() -> Engine {
        build_with(Learning::new())
    }

    /// 同一套小词库，配一份指定的学习记录（用来模拟「重启后带回来」）。
    fn build_with(learning: Learning) -> Engine {
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 500.0, &table);
        lex.insert("尼", &["ni"], 50.0, &table);
        lex.insert("好", &["hao"], 600.0, &table);
        lex.insert("耗", &["hao"], 30.0, &table);
        lex.insert("你好", &["ni", "hao"], 1200.0, &table);
        lex.insert("大家好", &["da", "jia", "hao"], 800.0, &table);
        lex.insert("大", &["da"], 400.0, &table);
        lex.insert("家", &["jia"], 300.0, &table);
        Engine::new(table, lex, Bigram::new(), learning, cfg)
    }

    #[test]
    fn auto_phrase_learns_a_name_and_offers_it_next_time() {
        let mut e = build();
        // 词库里有「你好」，不该再插一条同音同形的
        assert!(!e.learn_phrase("你好", "nihao"), "词库已有的词不重复插入");

        // 「你耗」不在词库：打 nihao 选这两个字，就该被记住
        assert!(e.learn_phrase("你耗", "nihao"), "读得通的词组要能学下来");
        assert_eq!(e.learning().phrase_count(), 1);
        let id = e
            .lexicon
            .by_syls(&e.canonical_syllables("你耗", "nihao").unwrap())
            .iter()
            .copied()
            .find(|&id| e.lexicon.word(id).text == "你耗")
            .unwrap();
        assert_eq!(e.lexicon.word(id).weight, PHRASE_WEIGHT);
        let cands = e.candidates("nihao", 10);
        assert!(
            cands.iter().any(|c| c.text == "你耗"),
            "学过的词下次要能出现在候选里: {:?}",
            cands.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn existing_word_is_not_duplicated_as_a_phrase() {
        let mut e = build();
        e.lexicon.insert("你耗", &["ni", "hao"], 100.0, &e.table);
        assert!(!e.learn_phrase("你耗", "nihao"));
        assert!(!e.learning().has_phrase("你耗"));
    }

    #[test]
    fn auto_phrase_needs_a_readable_reading() {
        let mut e = build();
        // 简拼 `nh` 展开成什么音节没有定论，不能拿它当读音
        assert!(!e.learn_phrase("你耗", "nh"), "简拼不学");
        // 「好」不念 `hei`
        assert!(!e.learn_phrase("你好", "nihei"), "读音对不上不学");
        // 词库外的字（`呀`）无法核对读音
        assert!(!e.learn_phrase("你好呀", "nihaoya"), "有不认识的字不学");
        // 长度对不上：两个字配一个音节
        assert!(!e.learn_phrase("你耗", "nihaoaa"), "音节数和字数对不上不学");
        assert_eq!(e.learning().phrase_count(), 0, "一条都不该学下来");
    }

    #[test]
    fn auto_phrase_switch_off_learns_nothing() {
        let mut e = build();
        e.config_mut().enable_auto_phrase = false;
        assert!(!e.learn_phrase("你耗", "nihao"));
        assert_eq!(e.learning().phrase_count(), 0);
    }

    #[test]
    fn phrases_come_back_after_a_restart() {
        let mut e = build();
        assert!(e.learn_phrase("你耗", "nihao"));
        for key in ["nihao", "nh", "nih", "nhao"] {
            assert!(
                e.candidates(key, 10).iter().any(|c| c.text == "你耗"),
                "刚学完就要有 {key}"
            );
        }
        // 模拟重启：新引擎拿同一份学习记录
        let mut restarted = build_with(e.learning().clone());
        assert_eq!(restarted.restore_phrases(), 1, "自造词要插回词库");
        for key in ["nihao", "nh", "nih", "nhao"] {
            assert!(
                restarted
                    .candidates(key, 10)
                    .iter()
                    .any(|c| c.text == "你耗"),
                "重启后 {key} 候选里还得有"
            );
        }
    }

    #[test]
    fn self_made_phrase_ranks_in_initials_and_mixed_candidates() {
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("电", &["dian"], 100.0, &table);
        lex.insert("去", &["qu"], 100.0, &table);
        for (word, syllables, weight) in [
            ("大气", &["da", "qi"][..], 5000.0),
            ("地区", &["di", "qu"][..], 8000.0),
            ("地球", &["di", "qiu"][..], 12000.0),
            ("底气", &["di", "qi"][..], 15000.0),
            ("当前", &["dang", "qian"][..], 20000.0),
            ("大全", &["da", "quan"][..], 25000.0),
            ("定期", &["ding", "qi"][..], 30000.0),
            ("夺取", &["duo", "qu"][..], 40000.0),
            ("顶球", &["ding", "qiu"][..], 45000.0),
        ] {
            lex.insert(word, syllables, weight, &table);
        }
        let mut e = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        assert!(e.learn_phrase("电去", "dianqu"));
        let initials = e.candidates("dq", 9);
        assert_eq!(
            initials[0].text, "电去",
            "简拼里自造词要排前面: {initials:?}"
        );
        for key in ["dianq", "dqu"] {
            assert!(
                e.candidates(key, 9).iter().any(|c| c.text == "电去"),
                "混拼 {key} 要带出自造词: {:?}",
                e.candidates(key, 9)
                    .iter()
                    .map(|c| &c.text)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn self_made_phrase_mixed_form_colliding_with_full_pinyin_is_offered() {
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        for (word, syllables, weight) in [
            ("出", &["chu"][..], 120000.0),
            ("方", &["fang"][..], 100.0),
            ("案", &["an"][..], 100.0),
            ("处罚", &["chu", "fa"][..], 1_000_000.0),
            ("出发", &["chu", "fa"][..], 500_000.0),
            ("触发", &["chu", "fa"][..], 300_000.0),
            ("处", &["chu"][..], 100_000.0),
            ("楚", &["chu"][..], 80000.0),
            ("初", &["chu"][..], 60000.0),
        ] {
            lex.insert(word, syllables, weight, &table);
        }
        let mut e = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        assert!(e.learn_phrase("出方案", "chufangan"));
        let cands = e.candidates("chufa", 64);
        let pos = cands
            .iter()
            .position(|c| c.text == "出方案")
            .unwrap_or_else(|| {
                panic!(
                    "chufa 混拼要能带出「出方案」: {:?}",
                    cands.iter().map(|c| &c.text).collect::<Vec<_>>()
                )
            });
        assert!(
            cands.iter().position(|c| c.text == "处罚") < Some(pos),
            "全拼候选「处罚」仍应排在混拼自造词前面: {cands:?}"
        );
    }

    #[test]
    fn truncation_keeps_late_self_made_phrase() {
        let mut e = build();
        assert!(e.learn_phrase("你耗", "nihao"));
        let phrase_id = (0..e.lexicon().len() as u32)
            .find(|&id| e.lexicon().word(id).text == "你耗")
            .unwrap();
        let others: Vec<u32> = (0..e.lexicon().len() as u32)
            .filter(|&id| id != phrase_id)
            .collect();
        let mut scored: Vec<(f32, u32)> = others
            .iter()
            .enumerate()
            .map(|(i, &id)| (100.0 - i as f32, id))
            .collect();
        scored.push((0.0, phrase_id));
        e.truncate_keep_phrases(&mut scored, 3);
        assert_eq!(scored.len(), 3);
        assert!(scored.iter().any(|&(_, id)| id == phrase_id));
        assert!(
            !scored.iter().any(|&(_, id)| id == others[2]),
            "挤掉的应是末尾普通词: {scored:?}"
        );
    }

    #[test]
    fn very_long_self_made_phrase_offers_mixed_forms_after_restart() {
        let table = SyllableTable::new(&[]);
        let pairs = [
            ("我", "wo"),
            ("们", "men"),
            ("一", "yi"),
            ("起", "qi"),
            ("学", "xue"),
            ("习", "xi"),
            ("中", "zhong"),
            ("文", "wen"),
            ("输", "shu"),
            ("入", "ru"),
            ("法", "fa"),
            ("真", "zhen"),
            ("的", "de"),
        ];
        let add_chars = |engine: &mut Engine| {
            for (ch, syl) in pairs {
                engine.lexicon.insert(ch, &[syl], 50.0, &table);
            }
        };
        let add_chars_ref = &add_chars;
        let mut e = build();
        add_chars_ref(&mut e);
        let text = "我们一起学习中文输入法真的";
        let pinyin = "womenyiqixuexizhongwenshurufazhende";
        let initials = "wmyqxxzwsrfzd";
        assert!(e.learn_phrase(text, pinyin));
        let keys = [
            pinyin,
            initials,
            "womenyiqxxzwsrfzd",
            "wmyqixuexizhongwenshurufazd",
        ];
        for key in keys {
            assert!(
                e.candidates(key, 9).iter().any(|c| c.text == text),
                "长词混拼 {key}: {:?}",
                e.candidates(key, 9)
                    .iter()
                    .map(|c| &c.text)
                    .collect::<Vec<_>>()
            );
        }
        let mut fresh = build_with(e.learning().clone());
        add_chars_ref(&mut fresh);
        assert_eq!(fresh.restore_phrases(), 1);
        for key in keys {
            assert!(
                fresh.candidates(key, 9).iter().any(|c| c.text == text),
                "重启后长词混拼 {key}"
            );
        }
    }

    #[test]
    fn composed_long_phrase_reappears_by_full_pinyin_and_initials_after_restart() {
        let mut e = build();
        let table = SyllableTable::new(&[]);
        for (ch, syl) in [
            ("我", "wo"),
            ("们", "men"),
            ("一", "yi"),
            ("起", "qi"),
            ("学", "xue"),
            ("习", "xi"),
            ("中", "zhong"),
            ("文", "wen"),
            ("输", "shu"),
            ("入", "ru"),
        ] {
            e.lexicon.insert(ch, &[syl], 50.0, &table);
        }
        let text = "我们一起学习中文输入";
        let pinyin = "womenyiqixuexizhongwenshuru";
        assert!(e.learn_phrase(text, pinyin));
        for key in [pinyin, "wmyqxxzwsr"] {
            assert!(e.candidates(key, 9).iter().any(|c| c.text == text), "{key}");
        }
        let mut fresh = build_with(e.learning().clone());
        for (ch, syl) in [
            ("我", "wo"),
            ("们", "men"),
            ("一", "yi"),
            ("起", "qi"),
            ("学", "xue"),
            ("习", "xi"),
            ("中", "zhong"),
            ("文", "wen"),
            ("输", "shu"),
            ("入", "ru"),
        ] {
            fresh.lexicon.insert(ch, &[syl], 50.0, &table);
        }
        assert_eq!(fresh.restore_phrases(), 1);
        for key in [pinyin, "wmyqxxzwsr"] {
            assert!(
                fresh.candidates(key, 9).iter().any(|c| c.text == text),
                "重启后 {key}"
            );
        }
    }

    #[test]
    fn time_slot_covers_every_hour() {
        assert_eq!(
            TimeSlot::from_hour(24),
            TimeSlot::Unknown,
            "读不出时钟时不算时段"
        );
        assert_eq!(TimeSlot::from_hour(8), TimeSlot::Morning);
        assert_eq!(TimeSlot::from_hour(12), TimeSlot::Noon);
        assert_eq!(TimeSlot::from_hour(15), TimeSlot::Afternoon);
        assert_eq!(TimeSlot::from_hour(20), TimeSlot::Evening);
        assert_eq!(TimeSlot::from_hour(2), TimeSlot::LateNight);
        assert_eq!(TimeSlot::from_hour(0), TimeSlot::LateNight);
        assert_eq!(TimeSlot::from_hour(23), TimeSlot::LateNight);
        // 每个小时都要有归属，不能有洞
        for h in 0..24 {
            assert_ne!(
                TimeSlot::from_hour(h),
                TimeSlot::Unknown,
                "{h} 点没归到任何时段"
            );
        }
    }

    #[test]
    fn time_slot_matches_by_prefix() {
        assert!(TimeSlot::Morning.matches("早上好"), "前缀命中就行");
        assert!(TimeSlot::Morning.matches("早上"));
        assert!(!TimeSlot::Morning.matches("晚上好"), "别的时段的词不该命中");
        assert!(TimeSlot::LateNight.matches("晚安"));
        assert!(
            !TimeSlot::Unknown.matches("早上好"),
            "不知道几点时什么都不加"
        );
    }

    #[test]
    fn time_bonus_lifts_the_current_slot_word() {
        // 造一对只有时段差异的词：「早上好」和「早伤好」词频完全一样
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("早上", &["zao", "shang"], 100.0, &table);
        lex.insert("早伤", &["zao", "shang"], 100.0, &table);
        let mut e = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);

        let flat = e.candidates("zaoshang", 4);
        let flat_zaoshang = flat
            .iter()
            .find(|c| c.text == "早上")
            .map(|c| c.score)
            .unwrap_or_default();

        // 上午：两条候选同分，纯粹靠插入顺序；加时段分后「早上」必须翻到前面
        e.set_time_slot(TimeSlot::Morning);
        let morning = e.candidates("zaoshang", 4);
        assert_eq!(
            morning[0].text, "早上",
            "上午应该把「早上」顶上来: {morning:?}"
        );
        let morning_zaoshang = morning
            .iter()
            .find(|c| c.text == "早上")
            .map(|c| c.score)
            .unwrap_or_default();
        assert!(
            morning_zaoshang > flat_zaoshang,
            "时段分要真的加到分数上：{flat_zaoshang} → {morning_zaoshang}"
        );

        // 晚上：同一个词不该再有加成，分数回到没有时段分时的水平
        e.set_time_slot(TimeSlot::Evening);
        let evening = e.candidates("zaoshang", 4);
        for c in &evening {
            let base = flat
                .iter()
                .find(|f| f.text == c.text)
                .map(|f| f.score)
                .unwrap_or_default();
            assert!(
                (c.score - base).abs() < 1e-4,
                "晚上不该给上午的词加分：{} 从 {base} 变成 {}",
                c.text,
                c.score
            );
        }
    }

    #[test]
    fn prefers_whole_word() {
        let e = build();
        let c = e.candidates("nihao", 9);
        assert_eq!(c[0].text, "你好", "整词权重最高应排第一: {c:?}");
        assert_eq!(c[0].kind, CandidateKind::Word);
        // 单字组合也应出现在候选里
        assert!(
            c.iter()
                .any(|x| x.text == "你" || x.text == "好" || x.text == "你耗")
        );
    }

    #[test]
    fn v_u_fuzzy_input_finds_yu_lan_word() {
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = true;
        let table = SyllableTable::new(&cfg.fuzzy_pairs());
        let mut lex = Lexicon::new();
        assert!(lex.insert("预览", &["yu", "lan"], 1000.0, &table));
        let engine = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        for input in ["yulan", "yvlan"] {
            assert!(
                engine.candidates(input, 9).iter().any(|c| c.text == "预览"),
                "{input} should find 预览"
            );
        }
    }

    #[test]
    fn phrase_when_no_whole_word() {
        let e = build();
        let c = e.candidates("dajiahao", 9);
        assert_eq!(c[0].text, "大家好", "整词命中应排第一: {c:?}");
        let phrase = e.candidates("dajia", 9);
        assert!(phrase.iter().any(|x| x.text == "大家" || x.text == "大你"));
    }

    #[test]
    fn composed_phrase_gets_weight_after_selection() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("打", &["da"], 900.0, &table);
        lex.insert("大", &["da"], 400.0, &table);
        lex.insert("家", &["jia"], 300.0, &table);
        lex.insert("好", &["hao"], 300.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let mut eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);

        // 词库里没有「大家好」，默认落在「打家好」后面
        assert_eq!(eng.candidates("dajiahao", 9)[0].text, "打家好");
        // 选过几次之后就该往前站：这是自造词组的权重
        for _ in 0..3 {
            eng.observe("大家好", None);
        }
        let after = eng.candidates("dajiahao", 9);
        assert_eq!(after[0].text, "大家好", "整句学习没生效: {after:?}");
    }

    #[test]
    fn long_input_offers_first_syllable_as_partial_candidate() {
        let e = build();
        // 三字词不在词库时，用户靠它逐字组出新词。
        let c = e.candidates("dajiahao", 12);
        let da = c
            .iter()
            .find(|x| x.text == "大")
            .unwrap_or_else(|| panic!("没有单字段落候选: {c:?}"));
        assert_eq!(da.consumed, 2, "「大」只吃掉 da");
        // 更长前缀「大家」也要够得着
        assert!(
            c.iter().any(|x| x.text == "大家" && x.consumed == 5),
            "没有两音节段落候选: {c:?}"
        );
        // 整句候选仍然在首位
        assert_eq!(c[0].text, "大家好");
    }

    #[test]
    fn single_syllable_returns_chars_by_weight() {
        let e = build();
        let c = e.candidates("ni", 9);
        assert_eq!(c[0].text, "你");
        assert!(c.iter().any(|x| x.text == "尼"));
        let texts: Vec<_> = c.iter().map(|x| x.text.as_str()).collect();
        let pos_ya = texts.iter().position(|t| *t == "尼");
        let pos_ni = texts.iter().position(|t| *t == "你");
        assert!(pos_ni < pos_ya, "权重高的字应在前: {texts:?}");
    }

    #[test]
    fn trailing_letter_falls_back_to_prefix_candidates() {
        let e = build();
        // 尾巴上的 q 切不出来：按最长完整前缀 `nihao` 给候选，
        // 和搜狗一致（候选跟已打全的部分走，拼音串照旧显示完整输入）
        let c = e.candidates("nihaoq", 9);
        assert_eq!(c[0].text, "你好", "{c:?}");
    }

    #[test]
    fn half_typed_syllable_keeps_prefix_candidates() {
        let e = build();
        // `nih` 里的 h 还不是音节：混拼索引把 h 展开成 hao，命中「你好」，
        // 而不是把这串字母原样塌成一个候选
        let c = e.candidates("nih", 9);
        assert_ne!(c[0].text, "nih", "半截音节不该把候选塌成原始拼音: {c:?}");
        assert!(
            c.iter().any(|x| x.text == "你好"),
            "应把尾部 h 展开成音节给出「你好」: {c:?}"
        );
    }

    #[test]
    fn half_typed_tail_keeps_single_char_from_completed_syllable() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("特", &["te"], 900.0, &table);
        lex.insert("测试", &["ce", "shi"], 800.0, &table);
        let eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );

        let c = eng.candidates("tes", 9);
        let special = c
            .iter()
            .find(|candidate| candidate.text == "特")
            .unwrap_or_else(|| panic!("`tes` 应保留 `te` 的单字候选: {c:?}"));
        assert_eq!(special.consumed, 3, "选择单字后应继续消费输入中的尾字母");
    }

    #[test]
    fn pure_initials_hit_the_initials_index() {
        // 全简拼：一个音节都切不出来时，每个字母都是某个音节的首字母。
        // 这里曾经一律按混拼索引查，于是 `nh`、`zg`、`kzq` 全部落空，
        // 候选里只剩原样字母。
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("控制器", &["kong", "zhi", "qi"], 235_835.0, &table);
        lex.insert("控制权", &["kong", "zhi", "quan"], 51_395.0, &table);
        lex.insert("女孩", &["nv", "hai"], 500_470.0, &table);
        lex.insert("这个", &["zhe", "ge"], 503_750.0, &table);
        let eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );

        for (input, want) in [("kzq", "控制器"), ("nh", "女孩"), ("zg", "这个")] {
            let c = eng.candidates(input, 9);
            assert_eq!(
                c.first().map(|x| x.text.as_str()),
                Some(want),
                "`{input}` 的首选应是「{want}」: {c:?}"
            );
        }
    }

    #[test]
    fn mixed_input_with_full_syllable_in_the_middle() {
        // `zmyangl` = z + m + yang + l：完整音节不在开头，旧的
        // 「全拼前缀 + 首字母后缀」索引查不到，要靠通用混拼。
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("怎么样了", &["zen", "me", "yang", "le"], 33_965.0, &table);
        lex.insert("怎么样", &["zen", "me", "yang"], 394_185.0, &table);
        lex.insert("这么样", &["zhe", "me", "yang"], 9_915.0, &table);
        lex.insert("女孩", &["nv", "hai"], 500_000.0, &table);
        let eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );

        let c = eng.candidates("zmyangl", 9);
        let texts: Vec<&str> = c.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(c[0].text, "怎么样了", "{texts:?}");
        assert_eq!(c[0].consumed, 7, "整串输入应全部消费: {c:?}");
        // `zmyang` 能整串命中「怎么样」；输入末尾多出的 `l` 让它作为
        // 段落候选出现，选中后 `l` 留在组字区继续选
        let zmy = c
            .iter()
            .find(|x| x.text == "怎么样")
            .unwrap_or_else(|| panic!("应给出段落候选「怎么样」: {texts:?}"));
        assert_eq!(zmy.consumed, 6, "{c:?}");
        assert!(texts.contains(&"这么样"), "{texts:?}");

        // 不带尾巴的 `zmyang` 直接命中「怎么样」，且 `zmy` 仍按简拼走
        let c2 = eng.candidates("zmyang", 9);
        assert_eq!(c2[0].text, "怎么样", "{c2:?}");
        assert_eq!(c2[0].consumed, 6);
        let c3 = eng.candidates("nh", 9);
        assert_eq!(c3[0].text, "女孩", "{c3:?}");
    }

    #[test]
    fn single_letter_initials_beat_correction_heuristics() {
        // 每个字母都是合法的音节首：这是简拼不是打错。
        // 纠错开着时曾经把 `ywt` 猜成 `ye` 之类的单字，简拼候选一个都出不来。
        let table = SyllableTable::with_correction(&[], &[("gn".to_string(), "ng".to_string())]);
        let mut lex = Lexicon::new();
        lex.insert("有问题", &["you", "wen", "ti"], 5_000.0, &table);
        lex.insert("因为他", &["yin", "wei", "ta"], 7_000.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        let c = eng.candidates("ywt", 9);
        let texts: Vec<&str> = c.iter().map(|x| x.text.as_str()).collect();
        assert!(texts.contains(&"有问题"), "ywt 应命中简拼: {texts:?}");
        assert!(texts.contains(&"因为他"), "ywt 应命中简拼: {texts:?}");
        assert_eq!(c[0].text, "因为他", "{texts:?}");
    }

    #[test]
    fn half_syllable_does_not_match_a_distant_initials_string() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("这", &["zhe"], 900.0, &table);
        lex.insert("个", &["ge"], 900.0, &table);
        lex.insert("这个", &["zhe", "ge"], 500.0, &table);
        // 首字母串恰好也是 zheg：zhao huo er gan
        lex.insert("找活儿干", &["zhao", "huo", "er", "gan"], 700.0, &table);
        let eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        // `zheg` 的 g 是半个音节，只能按「zhe + g 开头的音节」找，
        // 不能当成四字词的简拼——那会给出和输入毫无关系的长词
        let c = eng.candidates("zheg", 9);
        assert!(
            !c.iter().any(|x| x.text == "找活儿干"),
            "半截音节不该命中四字简拼: {c:?}"
        );
        assert_eq!(c[0].text, "这个", "{c:?}");
    }

    #[test]
    fn abbreviated_segment_between_separators_expands() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        for (text, syls, w) in [
            ("这", &["zhe"][..], 900.0),
            ("着", &["zhe"][..], 500.0),
            ("是", &["shi"][..], 950.0),
            ("时", &["shi"][..], 600.0),
            ("好", &["hao"][..], 900.0),
            ("事", &["shi"][..], 700.0),
            ("这是", &["zhe", "shi"][..], 800.0),
            ("好事", &["hao", "shi"][..], 800.0),
            ("西安", &["xi", "an"][..], 800.0),
            ("先", &["xian"][..], 900.0),
        ] {
            lex.insert(text, syls, w, &table);
        }
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);

        // `zhe's'haoshi`：中间的 `s` 不是音节，但用户已经用分隔符圈定了它的
        // 边界，应当当成「s 开头的音节」补全，整串才能拼出「这是好事」。
        let c = eng.candidates("zhe's'haoshi", 9);
        assert_eq!(c[0].text, "这是好事", "{c:?}");
        // 打全的分隔符仍然是「只能这么切」的意思，不能靠缩写绕过
        let c = eng.candidates("xi'an", 9);
        assert_eq!(c[0].text, "西安", "{c:?}");
    }

    #[test]
    fn raw_letters_are_offered_as_english_candidate() {
        let e = build();
        let c = e.candidates("nihao", 9);
        // 前三位必须是非英文候选；原样字母从第 4 位（下标 3）开始出现
        assert!(
            c[..3].iter().all(|x| x.kind != CandidateKind::English),
            "前三位不能出现英文候选: {c:?}"
        );
        let raw = c
            .iter()
            .find(|x| x.text == "nihao")
            .expect("原样字母要在候选表里");
        assert_eq!(raw.kind, CandidateKind::English);
        assert_eq!(raw.score, ln_prob(1.0, e.lexicon.ln_total_weight()));
        assert!(
            c.iter().position(|x| x.text == "nihao").unwrap() >= 3,
            "原样字母只能在第 4 位及以后: {c:?}"
        );
        // 中文候选照旧排在最前面
        assert_eq!(c[0].text, "你好", "{c:?}");
    }

    #[test]
    fn mixed_en_off_removes_the_raw_letters_candidate() {
        let mut e = build();
        e.config_mut().enable_mixed_en = false;
        let c = e.candidates("nihao", 9);
        assert!(
            c.iter().all(|x| x.kind != CandidateKind::English),
            "关掉中英混输后不该再有原样英文候选: {c:?}"
        );
        assert_eq!(c[0].text, "你好", "{c:?}");
        // 打一半（不成音节）时仍要原样透传，否则屏幕上一个字都没有
        let half = e.candidates("zhon", 9);
        assert!(
            half.iter().any(|x| x.text == "zhon"),
            "半个音节必须能看到自己打的字母: {half:?}"
        );
    }

    #[test]
    fn typo_is_corrected_into_real_word() {
        // 纠错表 + 词库里的 你/好：`nihhao`（多按一下）和 `yign`（打反）
        // 都要能回到正确的音节上。
        let table = SyllableTable::with_correction(&[], &[("uen".into(), "un".into())]);
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 500.0, &table);
        lex.insert("好", &["hao"], 600.0, &table);
        lex.insert("你好", &["ni", "hao"], 1200.0, &table);
        lex.insert("应", &["ying"], 800.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);

        let c = eng.candidates("nihhao", 9);
        assert_eq!(c[0].text, "你好", "多按一下要能纠回来: {c:?}");
        let c = eng.candidates("yign", 9);
        assert_eq!(c[0].text, "应", "打反的字母要能纠回来: {c:?}");
    }

    #[test]
    fn correction_never_beats_correct_input() {
        // 打对了就不许有纠错边，候选排序必须和关掉纠错时一致
        let table = SyllableTable::with_correction(&[], &[("uen".into(), "un".into())]);
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 500.0, &table);
        lex.insert("好", &["hao"], 600.0, &table);
        lex.insert("你好", &["ni", "hao"], 1200.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        assert_eq!(eng.candidates("nihao", 9)[0].text, "你好");
    }

    #[test]
    fn half_typed_syllable_is_not_guessed() {
        // `nih` 的 `h` 还是合法音节前缀，用户只是没打完：候选该跟着「你」走，
        // 不该把 `nih` 猜成「您」（那是 nin 的纠错）
        let table = SyllableTable::with_correction(&[], &[]);
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 500.0, &table);
        lex.insert("您", &["nin"], 900.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        let c = eng.candidates("nih", 9);
        assert_eq!(c[0].text, "你", "{c:?}");
        assert!(
            !c.iter().any(|x| x.text == "您"),
            "半截音节不该被猜成别的音节: {c:?}"
        );
    }

    #[test]
    fn correction_budget_rejects_multi_typo_garbage() {
        // 一句话错两处就是乱敲键盘了，不该硬拼成中文
        let table = SyllableTable::with_correction(&[], &[]);
        let mut lex = Lexicon::new();
        lex.insert("许", &["xu"], 500.0, &table);
        lex.insert("咋", &["za"], 500.0, &table);
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        let eng = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        let c = eng.candidates("xyzq", 9);
        // 允许「许」这种只吃一个前缀的段落候选，但不能整串都拼成中文
        assert!(
            c.iter()
                .all(|x| x.kind == CandidateKind::English || x.consumed < 4),
            "整串乱码不该拼成中文: {c:?}"
        );
    }

    #[test]
    fn single_letter_gives_characters_of_that_initial() {
        let e = build();
        // `n` / `h` 都不是完整音节，得靠「半个音节展开」出字。
        // 搜狗单打一个字母就是这样：`w` → 我 为 无，`h` → 好 会 和。
        let c = e.candidates("n", 9);
        // 末尾那个原样字母是英文候选（见表尾），不算「序号候选」
        let hits: Vec<_> = c
            .iter()
            .filter(|x| x.kind != CandidateKind::English)
            .collect();
        assert_eq!(hits.len(), 2, "n 应给出 ni 下的两个字: {c:?}");
        assert_eq!(c[0].text, "你", "{c:?}");
        assert!(c.iter().any(|x| x.text == "尼"), "{c:?}");
        let c = e.candidates("h", 9);
        assert_eq!(c[0].text, "好", "{c:?}");
        assert!(c.iter().any(|x| x.text == "耗"), "{c:?}");
        // 非英文候选不足三位，排不进第 4 位：英文候选（原样字母）不列出
        assert_eq!(hits.len(), 2, "h 应给出 hao 下的两个字: {c:?}");
        assert!(
            c.iter().all(|x| x.kind != CandidateKind::English),
            "前三位凑不满时不该出现英文候选: {c:?}"
        );
    }

    #[test]
    fn english_weights_interleave_without_displacing_top_three() {
        let e = build();
        let candidate = |text: &str, score, kind| Candidate {
            text: text.into(),
            score,
            kind,
            consumed: 2,
        };
        let mut out: Vec<_> = [100.0, 90.0, 80.0, 70.0, 50.0, 30.0]
            .into_iter()
            .enumerate()
            .map(|(i, score)| candidate(&format!("中文{i}"), score, CandidateKind::Word))
            .collect();
        let english = vec![
            candidate("high", 200.0, CandidateKind::English),
            candidate("middle", 60.0, CandidateKind::English),
            candidate("low", 10.0, CandidateKind::English),
        ];
        e.place_english("xx", &mut out, english, 20);
        let texts: Vec<_> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "中文0", "中文1", "中文2", "high", "中文3", "middle", "中文4", "中文5", "low"
            ]
        );
    }

    #[test]
    fn unlearned_english_keeps_its_base_weight_below_frequent_chinese() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        for text in ["你", "尼", "泥", "拟", "逆", "倪"] {
            lex.insert(text, &["ni"], 1000.0, &table);
        }
        let mut e = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let before = e.candidates("ni", 32);
        assert!(
            before[..6].iter().all(|c| c.kind != CandidateKind::English),
            "{before:?}"
        );
        for _ in 0..20 {
            e.adjust_weight("ni", true);
        }
        let after = e.candidates("ni", 32);
        assert_eq!(after[3].text, "ni", "{after:?}");
        assert!(
            after[..3].iter().all(|c| c.kind != CandidateKind::English),
            "{after:?}"
        );
    }

    #[test]
    fn complete_candidates_then_longest_prefixes() {
        let e = build();
        let c = e.candidates("dajiahao", 256);
        let chinese: Vec<_> = c
            .iter()
            .filter(|c| c.kind != CandidateKind::English)
            .collect();
        assert!(chinese.iter().any(|c| c.consumed == 2), "{c:?}");
        assert!(chinese.iter().any(|c| c.consumed == 5), "{c:?}");
        assert!(
            chinese.windows(2).all(|w| w[0].consumed >= w[1].consumed),
            "{c:?}"
        );
    }

    #[test]
    fn prefix_budget_keeps_longest_segments_and_single_char_choices() {
        let e = build();
        let input = "da".repeat(10);
        let cuts: Vec<_> = (1..10).map(|n| n * 2).collect();
        let (front, back) = e.prefix_candidates(&input, &cuts, None);
        assert!(front.iter().any(|c| c.text == "大" && c.consumed == 2));
        assert_eq!(back.first().map(|c| c.consumed), Some(18));
        assert!(back.len() <= 12);
        assert!(back.windows(2).all(|w| w[0].consumed >= w[1].consumed));
    }

    #[test]
    fn smart_titles_and_numeric_units_are_full_candidates() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("王", &["wang"], 1000.0, &table);
        lex.insert("小明", &["xiao", "ming"], 1000.0, &table);
        let e = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        for (input, expected) in [
            ("wangge", "王哥"),
            ("wangjie", "王姐"),
            ("xiaomingzong", "小明总"),
            ("sanbaiwushiwei", "350位"),
            ("sanbaiwushiwei", "三百五十位"),
            ("liangqianmi", "2000米"),
            ("sandianwugongli", "3.5公里"),
        ] {
            let c = e.candidates(input, 64);
            assert!(
                c.iter()
                    .any(|c| c.text == expected && c.consumed == input.len()),
                "{input}: {c:?}"
            );
        }
    }

    #[test]
    fn smart_candidate_commits_on_selection_and_learns_weight() {
        let mut e = build();
        let mut s = session::Session::new(9);
        for ch in "sanbaiwushiwei".chars() {
            assert_eq!(
                s.handle(session::Key::Char(ch), &mut e),
                session::Outcome::Updated
            );
        }
        assert_eq!(s.input(), "sanbaiwushiwei");
        let index = s
            .page_candidates()
            .iter()
            .position(|c| c.text == "350位")
            .unwrap();
        assert_eq!(
            s.commit_candidate(index, &mut e),
            session::Outcome::Commit("350位".into())
        );
        assert!(s.input().is_empty());
        let before = e
            .candidates("sanbaiwushiwei", 64)
            .into_iter()
            .find(|c| c.text == "350位")
            .unwrap()
            .score;
        e.adjust_weight("350位", true);
        let after = e
            .candidates("sanbaiwushiwei", 64)
            .into_iter()
            .find(|c| c.text == "350位")
            .unwrap()
            .score;
        assert!(after > before);
    }

    #[test]
    fn english_candidates_never_occupy_the_first_three_slots() {
        let mut e = build();
        // 用 aban 这类英文前缀：词库补全与原样字母都只能从第 4 位开始
        e.set_phrases(phrase::PhraseBook::parse(
            "阿办\taban\t1\n阿班\taban\t1\n阿版\taban\t1\n",
        ));
        let c = e.candidates("aban", 9);
        assert!(c.len() <= 9 && c.len() >= 6, "{c:?}");
        assert!(
            c[..3].iter().all(|x| x.kind != CandidateKind::English),
            "{c:?}"
        );
        let english: Vec<_> = c
            .iter()
            .enumerate()
            .filter(|(_, x)| x.kind == CandidateKind::English)
            .collect();
        assert!(english.len() >= 2, "英文候选要真正列进候选表: {c:?}");
        assert!(
            english.iter().all(|(i, _)| *i >= 3),
            "英文候选只能出现在第 4 位及以后: {c:?}"
        );
        assert!(
            english.iter().any(|(_, x)| x.text == "abandon"),
            "英文词库补全要在候选表里: {c:?}"
        );
        assert!(
            english.iter().any(|(_, x)| x.text == "aban"),
            "原样字母要在候选表里: {c:?}"
        );
        // 限制成 3 个候选时没有英文的位置
        let short = e.candidates("aban", 3);
        assert_eq!(short.len(), 3);
        assert!(
            short.iter().all(|x| x.kind != CandidateKind::English),
            "{short:?}"
        );
    }

    #[test]
    fn english_candidates_are_promoted_by_learning_and_weight() {
        let mut e = build();
        e.set_phrases(phrase::PhraseBook::parse(
            "阿办\taban\t1\n阿班\taban\t1\n阿版\taban\t1\n",
        ));
        // 给英文词库里的两个字各加一次权重差：被提升的排到英文候选最前
        e.adjust_weight("abandoned", true);
        let c = e.candidates("aban", 9);
        let first_english = c
            .iter()
            .position(|x| x.kind == CandidateKind::English)
            .expect("应有英文候选");
        assert!(first_english >= 3, "{c:?}");
        assert_eq!(c[first_english].text, "abandoned", "{c:?}");
        assert!(
            c[first_english].score > ln_prob(1.0, e.lexicon.ln_total_weight()),
            "{c:?}"
        );

        // 连续选中原样字母「aban」后，它的学习分反超被调过权的词库词
        for _ in 0..40 {
            e.observe("aban", None);
        }
        let c = e.candidates("aban", 9);
        let first_english = c
            .iter()
            .position(|x| x.kind == CandidateKind::English)
            .expect("应有英文候选");
        assert_eq!(c[first_english].text, "aban", "{c:?}");
    }

    #[test]
    fn real_garbage_still_passes_through() {
        let e = build();
        // 连一个完整音节都没有，才透传
        let c = e.candidates("xyz", 9);
        assert_eq!(c[0].text, "xyz");
    }

    #[test]
    fn separator_after_garbage_does_not_show_prefix_candidates() {
        let e = build();
        // `asd'asd`：从 0 只走得动一个 `a`，分隔符却要求在第 3 位断开。
        // 退到前缀会给一堆「啊」这类单字，和整串输入毫无关系——直接原样透传。
        let c = e.candidates("asd'asd", 9);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].text, "asd'asd");
        assert_eq!(c[0].kind, CandidateKind::English);
        // 分隔符落在前缀之内时，前缀候选照旧保留（`nihao'w` 退到 `nihao`）
        let c = e.candidates("nihao'w", 9);
        assert_eq!(c[0].text, "你好", "{c:?}");
    }

    #[test]
    fn empty_input_has_no_candidates() {
        let e = build();
        assert!(e.candidates("", 9).is_empty());
        assert!(e.candidates("ni", 0).is_empty());
    }

    #[test]
    fn learning_promotes_previously_chosen() {
        let mut e = build();
        // 尼 权重远低于 你，先学 20 次
        for _ in 0..20 {
            e.observe("尼", None);
        }
        let c = e.candidates("ni", 9);
        assert_eq!(c[0].text, "尼", "学习后应反超: {c:?}");
    }

    #[test]
    fn manual_weight_adjustment_moves_the_candidate() {
        let mut e = build();
        assert_eq!(e.candidates("ni", 9)[0].text, "你");
        // 降低「你」两次（-3.0），原本领先 ln(10)≈2.30 的差距被抹平，尼反超
        e.adjust_weight("你", false);
        assert_eq!(e.candidates("ni", 9)[0].text, "你");
        e.adjust_weight("你", false);
        assert_eq!(e.candidates("ni", 9)[0].text, "尼");
        // 再提升「你」一次就回到首位
        e.adjust_weight("你", true);
        assert_eq!(e.candidates("ni", 9)[0].text, "你");
        assert!(e.learning().is_dirty());
    }

    #[test]
    fn bigram_breaks_ties() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("是", &["shi"], 100.0, &table);
        lex.insert("事", &["shi"], 100.0, &table);
        lex.insert("们", &["men"], 100.0, &table);
        lex.insert("我", &["wo"], 100.0, &table);

        let mut big = Bigram::new();
        // 我 → 事 更强。真实数据里 bigram 权重是"对数概率增量"，1.0 已经是很强的偏好。
        let id_of = |lex: &Lexicon, text: &str| -> u32 {
            (0..lex.len() as u32)
                .find(|&i| lex.word(i).text == text)
                .expect("测试词应已插入")
        };
        let wo_id = id_of(&lex, "我");
        let shi_shi = id_of(&lex, "事");
        big.insert(wo_id, shi_shi, 1.0);

        let e = Engine::new(table, lex, big, Learning::new(), EngineConfig::default());
        let c = e.candidates("woshi", 9);
        assert_eq!(c[0].text, "我事", "bigram 应把 事 推上来: {c:?}");
    }

    #[test]
    fn candidate_kind_marks_user_words() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("暗号", &["an", "hao"], 10.0, &table);
        lex.mark_user(0);
        let e = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let c = e.candidates("anhao", 9);
        assert_eq!(c[0].kind, CandidateKind::User);
    }

    #[test]
    fn result_is_deterministic() {
        let e = build();
        let a = e.candidates("nihao", 9);
        let b = e.candidates("nihao", 9);
        assert_eq!(
            a.iter().map(|c| &c.text).collect::<Vec<_>>(),
            b.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
    }

    /// 用真实 `.gram` 模型验证整句搭配：同音的「菜」和「才」词频差得很远
    /// （菜 28 万 vs 才 277 万），只有语言模型能把它们分开。
    fn engine_with_grammar(weight: f32) -> Option<Engine> {
        let path = std::path::Path::new("../../data/grammars/zh-hans-t-essay-bgw.gram");
        if !path.is_file() {
            return None;
        }
        let grammar = Grammar::open(path).ok()?;
        let mut cfg = EngineConfig::default();
        cfg.enable_fuzzy = false;
        cfg.grammar_weight = weight;
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        for (w, syls, wei) in [
            ("我", &["wo"][..], 3000.0),
            ("喜欢", &["xi", "huan"][..], 5000.0),
            ("你", &["ni"][..], 3000.0),
            ("做", &["zuo"][..], 3000.0),
            ("的", &["de"][..], 3000.0),
            ("菜", &["cai"][..], 1000.0),
            ("才", &["cai"][..], 3000.0),
        ] {
            lex.insert(w, syls, wei, &table);
        }
        let mut e = Engine::new(table, lex, Bigram::new(), Learning::new(), cfg);
        e.set_grammar(Some(grammar));
        Some(e)
    }

    #[test]
    fn grammar_fixes_homophone_at_sentence_end() {
        let Some(e) = engine_with_grammar(1.0) else {
            eprintln!("没有语言模型，跳过");
            return;
        };
        let c = e.candidates("woxihuannizuodecai", 9);
        assert_eq!(c[0].text, "我喜欢你做的菜", "{c:?}");
    }

    #[test]
    fn grammar_off_keeps_pure_word_frequency_order() {
        let Some(e) = engine_with_grammar(0.0) else {
            eprintln!("没有语言模型，跳过");
            return;
        };
        // 关掉语言模型后只剩词频：才 权重大于 菜，结果就是「做的才」
        let c = e.candidates("woxihuannizuodecai", 9);
        assert_eq!(c[0].text, "我喜欢你做的才", "{c:?}");
    }

    #[test]
    fn date_plugin_sits_at_third_slot_and_custom_vars_override_system() {
        let mut e = build();
        e.set_now(date::CivilTime::new(2026, 12, 15, 9, 5, 7));
        let mut plugin = date::DatePlugin {
            id: "test".into(),
            name: "测试日期".into(),
            enabled: true,
            triggers: vec!["nihao".into()],
            template: "{year}-{month}-{day} {week} {greeting}".into(),
            vars: std::collections::BTreeMap::from([
                ("year".to_string(), "二〇二六".to_string()),
                ("greeting".to_string(), "早上好".to_string()),
            ]),
        };
        e.set_date_plugins(vec![plugin.clone()]);
        let c = e.candidates("nihao", 9);
        assert_eq!(
            c[2].text,
            "二〇二六-12-15 星期二 早上好",
            "{:?}",
            c.iter().map(|x| &x.text).collect::<Vec<_>>()
        );
        assert_eq!(c[2].kind, CandidateKind::Plugin);
        assert_eq!(c[2].consumed, 5);
        plugin.enabled = false;
        e.set_date_plugins(vec![plugin]);
        assert!(
            e.candidates("nihao", 9)
                .iter()
                .all(|x| x.kind != CandidateKind::Plugin)
        );
    }

    #[test]
    fn custom_phrase_is_put_at_the_front() {
        let mut e = build();
        e.set_phrases(phrase::PhraseBook::parse(
            "我的邮箱\tmail\t5\n你好呀\tnihao\t1\n",
        ));
        let c = e.candidates("mai", 9);
        assert_eq!(c[0].text, "我的邮箱");
        assert_eq!(c[0].kind, CandidateKind::Plugin);
        assert_eq!(c[0].consumed, 3);
        let c = e.candidates("nihao", 9);
        assert_eq!(c[0].text, "你好呀");
    }

    #[test]
    fn en_dict_words_are_visible_within_the_limit() {
        let e = build();
        let c = e.candidates("aban", 9);
        assert!(
            c.len() <= 9,
            "{:?}",
            c.iter().map(|x| &x.text).collect::<Vec<_>>()
        );
        assert!(
            c.iter().any(|x| x.text == "abandon"),
            "{:?}",
            c.iter().map(|x| &x.text).collect::<Vec<_>>()
        );
        assert!(c.iter().any(|x| x.text == "aban"), "原样英文仍附在最后");
    }
}
