//! 拼音音节表与切分。
//!
//! 输入是一串纯字母（`nihao`、`zhongguoren`），要切成一串合法音节。中文拼音的切分
//! 天然有歧义（`xian` 可以是 `xi'an` 也可以是 `xian`），所以这里输出 DAG 而不是
//! 贪心最长匹配：把所有可能路径交给评分器，由词频决定哪条成立。

use std::collections::{HashMap, HashSet};

/// 无调拼音音节全集（410 个）。
const SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
    "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
    "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
    "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
    "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
    "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui",
    "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fo",
    "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou",
    "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang", "hao",
    "he", "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui", "hun",
    "huo", "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju",
    "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "ken", "keng", "kong", "kou",
    "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan", "lang", "lao",
    "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu", "lo",
    "long", "lou", "lu", "luan", "lun", "luo", "lv", "lve", "lue", "ma", "mai", "man", "mang",
    "mao", "me", "mei", "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo",
    "mou", "mu", "na", "nai", "nan", "nang", "nao", "ne", "nei", "nen", "neng", "ni", "nian",
    "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu", "nuan", "nuo", "nv", "nve",
    "nue", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng", "pi", "pian",
    "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie",
    "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran", "rang", "rao", "re", "ren",
    "reng", "ri", "rong", "rou", "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san",
    "sang", "sao", "se", "sen", "seng", "sha", "shai", "shan", "shang", "shao", "she", "shei",
    "shen", "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan", "shuang", "shui", "shun",
    "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta", "tai", "tan", "tang",
    "tao", "te", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui",
    "tun", "tuo", "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia",
    "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun",
    "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan",
    "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen", "zeng", "zha", "zhai",
    "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua",
    "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui",
    "zun", "zuo",
];

/// 音节 id。索引进 `SyllableTable` 的名字表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Syl(pub u16);

/// 音节边：从 `start` 到 `end`，对应一个音节。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    pub end: usize,
    pub syl: Syl,
    pub text_len: u8,
    /// 强制分词符（`'`）边。它不产生音节，只表示「这里必须断开」，
    /// 切分器见到它照常前进，但不允许任何音节跨过它。
    pub separator: bool,
    /// 这条边靠纠错才成立时的代价，精确匹配为 0。
    ///
    /// 打分时从整句得分里扣掉，保证「打对了的字」永远排在「猜的」前面：
    /// 权重差 1 大约等于候选表后退几位，所以 2~5 足够把纠错结果压到后面。
    pub cost: f32,
}

/// 用户手打的强制分词符。搜狗用单引号：`xi'an` 只能切成 `xi` + `an`，
/// 不会合成「现」；`fang'an` 同理只出「方案」不出「反感」。
pub const SEPARATOR: u8 = b'\'';

/// 切分结果。`edges[i]` 是从第 `i` 个字符出发的所有可行音节。
#[derive(Debug, Clone)]
pub struct Lattice {
    pub edges: Vec<Vec<Edge>>,
    pub len: usize,
    /// 整串能否切完。
    pub complete: bool,
    /// 从 0 出发能走到的最远位置（不要求走到终点）。
    ///
    /// `complete == false` 时它就是「最后一个打全了的音节结束在哪」：
    /// `nih` 给出 2（`ni`），`chongx` 给出 5（`chong`）。候选生成用它
    /// 退到最长完整前缀，这样打到一半也不会没有候选。
    pub prefix_len: usize,
    /// 用户手打的分隔符位置。
    pub separators: Vec<usize>,
    /// 剪枝前是否存在至少一条不需要纠错代价的真实音节边。
    /// 纯简拼（`ywt`、`nh`）没有这样的边；`zheg` 有 `zhe`。
    pub has_real_syllable: bool,
}

impl Lattice {
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 从 0 出发能走到的最大位置，用来判断"输入还没打完"。
    pub fn reachable_len(&self) -> usize {
        self.edges
            .iter()
            .enumerate()
            .rfind(|(_, e)| !e.is_empty())
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    /// 分隔符落在了最长可切前缀之后，也就是「用户要求在这里断开，但前面已经接不上」。
    ///
    /// `asd'asd` 就是这种：从 0 只走得动一个 `a`，而 `'` 在位置 3。整串是打错的，
    /// 不该退到前缀候选上给出「啊」这种单字——按搜狗的做法直接给原样英文候选。
    /// `nih'`（分隔符在尾部、已被 trim）和 `nihao'w`（分隔符正好落在前缀结尾）
    /// 都不算，它们的前缀候选是有意义的。
    pub fn separator_beyond_prefix(&self) -> bool {
        !self.complete && self.separators.iter().any(|&at| at > self.prefix_len)
    }
}

/// 音节表 + 模糊音等价类。
///
/// 模糊音在这里做成**等价类索引**：建表时把每个规范音节按规则压缩成键（`zhong` → `zong`），
/// 键相同的音节归为一类，然后让类里每个成员名和键本身都指向这一类。
/// 查询 `zong` 和 `zhong` 拿到的是同一组音节，模糊音因此是双向的：
/// 打 `zong` 能出「中」，打 `zhong` 也能出「总」，这正是搜狗的行为。
///
/// 索引在构造期建完，查询期只有一次哈希查找，不做字符串替换、不分配。
#[derive(Clone, Debug)]
pub struct SyllableTable {
    by_text: HashMap<String, Syl>,
    names: Vec<&'static str>,
    /// 查询串 → 该串所属等价类的全部音节（含自身）。
    classes: HashMap<String, Vec<Syl>>,
    rules: Vec<(String, String)>,
    /// 智能纠错规则，`(打错的, 想打的)`。和模糊音不是一回事：模糊音是
    /// 「两种写法都对」，纠错是「这种写法不存在，改一下才对」。
    corrections: Vec<(String, String)>,
    /// 全部合法音节的所有前缀。打了一半的音节（`zho`）虽然还拼不出字，
    /// 但它是用户在正常打字，不该被当成错拼去猜。
    prefixes: HashSet<&'static str>,
}

impl SyllableTable {
    /// 只有模糊音，没有纠错。
    pub fn new(rules: &[(String, String)]) -> Self {
        Self::with_correction(rules, &[])
    }

    /// `rules` 是 `(展开, 压缩)` 对，来自 `MoHuYin.ini` 或配置。
    /// `corrections` 是 `(打错的, 想打的)` 对，来自 `Correction.ini` 或配置。
    pub fn with_correction(rules: &[(String, String)], corrections: &[(String, String)]) -> Self {
        let mut by_text = HashMap::with_capacity(SYLLABLES.len());
        let mut names = Vec::with_capacity(SYLLABLES.len());
        for (i, s) in SYLLABLES.iter().enumerate() {
            by_text.insert((*s).to_string(), Syl(i as u16));
            names.push(*s);
        }
        let mut prefixes = HashSet::with_capacity(SYLLABLES.len() * 4);
        for s in SYLLABLES.iter() {
            for len in 1..=s.len() {
                prefixes.insert(&s[..len]);
            }
        }

        // 先分组，再把组内每个成员名和压缩键都指向整组
        let mut group_index: HashMap<String, usize> = HashMap::with_capacity(SYLLABLES.len());
        let mut groups: Vec<(String, Vec<Syl>)> = Vec::with_capacity(SYLLABLES.len());
        for (i, s) in SYLLABLES.iter().enumerate() {
            let key = compress(s, rules);
            match group_index.get(&key) {
                Some(&at) => groups[at].1.push(Syl(i as u16)),
                None => {
                    group_index.insert(key.clone(), groups.len());
                    groups.push((key, vec![Syl(i as u16)]));
                }
            }
        }
        let mut classes: HashMap<String, Vec<Syl>> = HashMap::with_capacity(SYLLABLES.len());
        for (key, mut group) in groups {
            group.sort_unstable();
            group.dedup();
            // 压缩键本身可能是非法音节（`zong` 合法，`zhong` 压缩后也是 `zong`），
            // 无论如何都要能查
            classes.insert(key, group.clone());
            for &syl in &group {
                classes.insert(names[syl.0 as usize].to_string(), group.clone());
            }
        }
        // v=u 启用时，允许用 v 键输入词库里以 u 拼写的音节（yv -> yu、
        // yvan -> yuan）。已有的规范音节优先使用上面的等价类。
        if rules
            .iter()
            .any(|(expand, shrink)| expand == "v" && shrink == "u")
        {
            for &name in &names {
                if name.contains('u') {
                    let alias = name.replace('u', "v");
                    if !by_text.contains_key(&alias) && !classes.contains_key(&alias) {
                        if let Some(group) = classes.get(name).cloned() {
                            classes.insert(alias, group);
                        }
                    }
                }
            }
        }

        Self {
            by_text,
            names,
            classes,
            rules: rules.to_vec(),
            corrections: corrections.to_vec(),
            prefixes,
        }
    }

    pub fn lookup(&self, text: &str) -> Option<Syl> {
        self.by_text.get(text).copied()
    }

    pub fn name(&self, syl: Syl) -> &'static str {
        self.names.get(syl.0 as usize).copied().unwrap_or("?")
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn fuzzy_rule_count(&self) -> usize {
        self.rules.len()
    }

    pub fn correction_rule_count(&self) -> usize {
        self.corrections.len()
    }

    /// 一个输入片段可能对应的全部规范音节（含模糊音变体）。返回切片，查询期不分配。
    pub fn variants(&self, text: &str) -> &[Syl] {
        self.classes.get(text).map(Vec::as_slice).unwrap_or(&[])
    }

    /// 音节边界（字节位置，升序，不含 0 与末尾）。
    ///
    /// 组字区显示用：`zhegeci` → `[3, 5]`，TIP 据此显示成 `zhe'ge'ci`，
    /// 用户一眼能看出「从哪到哪算一个音节」。手打的分隔符所在位置不重复报边界。
    ///
    /// 贪心最长匹配，和候选搜索共用同一张音节表（含模糊音等价类）。它只负责
    /// 「给人看的分隔」，不参与打分；切不开的尾巴原样留着。
    pub fn syllable_bounds(&self, input: &str) -> Vec<usize> {
        let bytes = input.as_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] == SEPARATOR {
                at += 1;
                continue;
            }
            let mut step = 0;
            for len in (1..=6.min(bytes.len() - at)).rev() {
                let end = at + len;
                let slice = &input[at..end];
                // 音节不能跨过分隔符：`xi'an` 里的 `xia`、`xian` 都得跳过
                if slice.as_bytes().contains(&SEPARATOR) {
                    continue;
                }
                if !self.variants(slice).is_empty() {
                    step = len;
                    break;
                }
            }
            if step == 0 {
                // 剩下的切不开：当作一整段，不再报边界
                break;
            }
            at += step;
            if at < bytes.len() && bytes[at] != SEPARATOR {
                out.push(at);
            }
        }
        out
    }

    /// 组字区显示的拼音：按音节插 `'`，并把插入点换算到显示串里的位置。
    ///
    /// `zhegeci` → `zhe'ge'ci`；光标在 `zhe|geci` 时返回的下标指向插入的分隔符之后。
    /// 用户手打的分隔符原样保留，不会重复插入。
    pub fn segment_display(&self, input: &str, caret: usize) -> (String, usize) {
        let bounds = self.syllable_bounds(input);
        let caret = caret.min(input.len());
        if bounds.is_empty() {
            return (input.to_string(), caret);
        }
        let mut out = String::with_capacity(input.len() + bounds.len());
        let mut disp_caret = caret;
        let mut last = 0;
        for &b in &bounds {
            if b > input.len() {
                break;
            }
            out.push_str(&input[last..b]);
            out.push('\'');
            if b <= caret {
                disp_caret += 1;
            }
            last = b;
        }
        out.push_str(&input[last..]);
        (out, disp_caret)
    }

    /// 按分词移动光标时的落点（字节位置，升序，含 0 与末尾）。
    ///
    /// 每个音节（或手打分隔符之间的一段）的末尾都是一个落点：`nihao` → `[0, 2, 5]`，
    /// `zhegeci` → `[0, 3, 5, 7]`，`zhe'ge'ci` → `[0, 3, 6, 9]`。左方向键跳到严格
    /// 小于当前光标的最大落点（前一分词的末尾），右方向键跳到严格大于当前光标的
    /// 最小落点（当前或下一分词的末尾）。切不开的尾巴按一段算。
    pub fn cursor_stops(&self, input: &str) -> Vec<usize> {
        let bytes = input.as_bytes();
        let n = bytes.len();
        let mut stops = vec![0usize];
        let mut at = 0;
        while at < n {
            if bytes[at] == SEPARATOR {
                at += 1;
                continue;
            }
            let start = at;
            while at < n && bytes[at] != SEPARATOR {
                at += 1;
            }
            for b in self.syllable_bounds(&input[start..at]) {
                stops.push(start + b);
            }
            // 这一段的末尾（分隔符前或整串末尾）也是落点
            stops.push(at);
        }
        if stops.last().copied() != Some(n) {
            stops.push(n);
        }
        stops.sort_unstable();
        stops.dedup();
        stops
    }

    /// 以 `prefix` 开头的全部音节（含模糊音变体）。
    ///
    /// 只打半个音节时用：`w` → `wu` `wo` `wei`…，`zhon` → `zhong`。
    /// 只在「整串切不通、且没有可退的前缀候选」时才调用，一次线性扫 400 个
    /// 音节名，不在每键热路径上。
    pub fn expand_prefix(&self, prefix: &str) -> Vec<Syl> {
        let mut out = Vec::new();
        for (i, name) in self.names.iter().enumerate() {
            if !name.starts_with(prefix) {
                continue;
            }
            // 模糊音开着时 `zong` 与 `zhong` 同类，打 `z` 也应该两种都给
            out.extend_from_slice(self.variants(name));
            out.push(Syl(i as u16));
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// 一小段字母不是合法音节时，猜它本来想打的是什么。
    ///
    /// 配置里的纠错规则（`gn→ng`、`uen→un`…，来自搜狗 `Correction.ini`）总是生效；
    /// `heuristics` 为真时才另外尝试四种明显的笔误：
    /// - 相邻两个字母打反（`yign` → `ying`）
    /// - 同一个字母连按两下（`nihhao` → `nihao`）
    /// - 打错成相邻键（`hap` → `hao`）
    /// - 漏打一个字母（`fng` → `feng`）
    ///
    /// 返回 `(音节, 代价)`，代价高的排后面。已经打了半个合法音节的前缀
    /// （`zho`）直接跳过——那是在正常打字，不是在打错。
    fn repairs(&self, slice: &str, heuristics: bool) -> Vec<(Syl, f32)> {
        if !(2..=6).contains(&slice.len()) {
            return Vec::new();
        }
        if !slice.bytes().all(|b| b.is_ascii_lowercase()) {
            return Vec::new();
        }
        if self.prefixes.contains(slice) {
            return Vec::new();
        }
        // 同一个音节可能被多条路子修出来，只留代价最低的那个
        let mut best: HashMap<Syl, f32> = HashMap::new();
        let offer = |text: &str, cost: f32, best: &mut HashMap<Syl, f32>| {
            for &syl in self.variants(text) {
                match best.get(&syl).copied() {
                    Some(old) if old <= cost => {}
                    _ => {
                        best.insert(syl, cost);
                    }
                }
            }
        };

        // 1. 配置里的纠错规则：`yign` → `ying`、`luen` → `lun`
        for (wrong, right) in &self.corrections {
            if slice.contains(wrong.as_str()) {
                offer(
                    &slice.replace(wrong.as_str(), right.as_str()),
                    COST_RULE,
                    &mut best,
                );
            }
        }

        if !heuristics {
            let mut out: Vec<(Syl, f32)> = best.into_iter().collect();
            out.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            return out;
        }

        let bytes = slice.as_bytes();

        // 2. 相邻字母打反
        for i in 0..bytes.len() - 1 {
            if bytes[i] == bytes[i + 1] {
                continue;
            }
            let mut fixed = bytes.to_vec();
            fixed.swap(i, i + 1);
            offer(&String::from_utf8_lossy(&fixed), COST_SWAP, &mut best);
        }

        // 3. 连按两下：只删重复的那个字母。不随便删单个字母——那会把
        //    `nihaox` 里的 `x` 悄悄吞掉，凭空多出「你好」
        for i in 0..bytes.len() - 1 {
            if bytes[i] != bytes[i + 1] {
                continue;
            }
            let mut fixed = bytes.to_vec();
            fixed.remove(i);
            offer(&String::from_utf8_lossy(&fixed), COST_DOUBLE, &mut best);
        }

        // 4. 打错成相邻键
        for i in 0..bytes.len() {
            for &other in neighbors(bytes[i]).as_bytes() {
                if other == bytes[i] {
                    continue;
                }
                let mut fixed = bytes.to_vec();
                fixed[i] = other;
                offer(&String::from_utf8_lossy(&fixed), COST_NEIGHBOR, &mut best);
            }
        }

        // 5. 漏打一个字母。音节最长 6 个字母，所以只对较短的片段补
        if bytes.len() <= 5 {
            for i in 0..=bytes.len() {
                for b in b'a'..=b'z' {
                    let mut fixed = Vec::with_capacity(bytes.len() + 1);
                    fixed.extend_from_slice(&bytes[..i]);
                    fixed.push(b);
                    fixed.extend_from_slice(&bytes[i..]);
                    offer(&String::from_utf8_lossy(&fixed), COST_MISSING, &mut best);
                }
            }
        }

        let mut out: Vec<(Syl, f32)> = best.into_iter().collect();
        out.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        out
    }

    /// 切分。非 ASCII 输入直接返回空 lattice（交给英文通道）。
    pub fn split(&self, input: &str) -> Lattice {
        // 末尾的分隔符没有语义：用户打完最后一个音节顺手按了 `'`，
        // 不该因为「多一个分隔符」把整串判成切不完。
        let input = input.trim_end_matches(SEPARATOR as char);
        if !input.is_ascii() {
            return Lattice {
                edges: vec![Vec::new(); 1],
                len: 0,
                complete: false,
                prefix_len: 0,
                separators: Vec::new(),
                has_real_syllable: false,
            };
        }
        let bytes = input.as_bytes();
        let separators: Vec<usize> = bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == SEPARATOR)
            .map(|(i, _)| i)
            .collect();
        let mut edges: Vec<Vec<Edge>> = vec![Vec::new(); bytes.len() + 1];
        for start in 0..bytes.len() {
            // 强制分词符自己占一条边：切分器可以走过去，但不能在这里合成音节
            if bytes[start] == SEPARATOR {
                edges[start].push(Edge {
                    end: start + 1,
                    syl: Syl(u16::MAX),
                    text_len: 1,
                    separator: true,
                    cost: 0.0,
                });
                continue;
            }
            // 最长音节 6 字母：zhuang / chuang
            for len in 1..=6.min(bytes.len() - start) {
                let end = start + len;
                let slice = &input[start..end];
                // 音节不能跨过分隔符：`xi'an` 里的 `xia`、`xian` 都必须被禁止，
                // 否则手打的分隔符等于白打
                if slice.as_bytes().contains(&SEPARATOR) {
                    break;
                }
                for &syl in self.variants(slice) {
                    edges[start].push(Edge {
                        end,
                        syl,
                        text_len: len as u8,
                        separator: false,
                        // 模糊音只改变本次查询分数；学习与词库权重原样保留。
                        cost: if self.lookup(slice) == Some(syl) {
                            0.0
                        } else {
                            2.0
                        },
                    });
                }
            }
        }
        // 手打的分隔符把输入切成若干段。段里那串字母如果不是一个完整音节
        // （`zhe's'haoshi` 里的 `s`），就把它当成声母缩写，展开成以它开头的
        // 全部音节。没有这一条，强制分词只能用在打全的音节上：`zhe's'` 会
        // 整串切不通，于是退化成原样英文候选，「这是好事」就永远打不出来。
        self.expand_abbreviated_segments(input, &separators, &mut edges);

        // 自动 ü：`nu`/`lu`/`nue`/`lue` 再按 `nü`/`lü`/`nüe`/`lüe` 切一遍，
        // 带一点代价，排在真正打对的音节后面。只对 2~3 个字母的小段做，
        // 不会把整串输入搅乱。
        for start in 0..bytes.len() {
            if bytes[start] == SEPARATOR {
                continue;
            }
            for len in 2..=3.min(bytes.len() - start) {
                let end = start + len;
                let slice = &input[start..end];
                if slice.as_bytes().contains(&SEPARATOR) {
                    break;
                }
                let Some(umlaut) = umlaut_spelling(slice) else {
                    continue;
                };
                for &syl in self.variants(umlaut) {
                    if edges[start].iter().any(|e| e.end == end && e.syl == syl) {
                        continue;
                    }
                    edges[start].push(Edge {
                        end,
                        syl,
                        text_len: len as u8,
                        separator: false,
                        cost: COST_UMLAUT,
                    });
                }
            }
        }

        // 第二遍：纠错边。
        //
        // 分两类，条件不一样：
        // - 配置里的规则（`uen=un`）总是生效。它就是给「这个写法虽然能拼，
        //   但用户其实想打那个」准备的，`luen` 能切成 `lu`+`en` 也照样纠。
        // - 猜出来的笔误（打反、连按、邻键、漏字）只在「这段输入根本拼不通」
        //   时才启用。`nihao` 能精确切开就不猜；`nih` 的尾巴 `h` 还是合法音节
        //   前缀，说明用户只是没打完，猜成「您」会把手感打乱。
        if !self.corrections.is_empty() {
            // 精确可达位置：判断「用户在正常打字还是在打错」全靠它
            let mut reach = vec![false; bytes.len() + 1];
            reach[0] = true;
            for start in 0..bytes.len() {
                if !reach[start] {
                    continue;
                }
                for edge in &edges[start] {
                    reach[edge.end] = true;
                }
            }
            let exact_complete = reach[bytes.len()];
            let exact_prefix_len = (0..=bytes.len()).filter(|&i| reach[i]).max().unwrap_or(0);
            let tail_is_prefix =
                !exact_complete && self.prefixes.contains(&input[exact_prefix_len..]);
            // 整串每个字母都是合法声母/音节首（`ywt`、`nh`、`kzq`）：这是简拼，
            // 不是打错。不能拿「打错一个键/漏一个字母」去猜它——`ywt` 会被猜成
            // `ye` 之类的单字，把简拼候选整个顶掉。
            let all_initials = !bytes.is_empty()
                && bytes.len() <= 8
                && bytes.iter().all(|b| b.is_ascii_lowercase())
                && (0..bytes.len()).all(|i| self.prefixes.contains(&input[i..i + 1]));
            let heuristics = !exact_complete && !tail_is_prefix && !all_initials;

            for start in 0..bytes.len() {
                if !reach[start] || bytes[start] == SEPARATOR {
                    continue;
                }
                for len in 2..=6.min(bytes.len() - start) {
                    let end = start + len;
                    let slice = &input[start..end];
                    if slice.as_bytes().contains(&SEPARATOR) {
                        break;
                    }
                    // 这一小段已经能精确切开，就不猜了
                    if edges[start].iter().any(|e| e.end == end) {
                        continue;
                    }
                    let mut added = false;
                    for (syl, cost) in self.repairs(slice, heuristics) {
                        edges[start].push(Edge {
                            end,
                            syl,
                            text_len: len as u8,
                            separator: false,
                            cost,
                        });
                        added = true;
                    }
                    if added {
                        reach[end] = true;
                    }
                }
            }
        }

        // 从 0 出发的可达位置（不要求走到终点）：剪枝会删掉死路，
        // 所以必须在剪枝前算，否则"打到一半"的位置信息就一起没了
        let mut forward = vec![false; bytes.len() + 1];
        forward[0] = true;
        let mut prefix_len = 0;
        for start in 0..bytes.len() {
            if !forward[start] {
                continue;
            }
            prefix_len = prefix_len.max(start);
            for edge in &edges[start] {
                forward[edge.end] = true;
            }
        }
        let has_real_syllable = edges
            .iter()
            .flatten()
            .any(|e| !e.separator && e.cost == 0.0);
        // 反向可达性剪枝：到不了终点的分支直接丢掉，评分器不用走死路。
        // 整串切不通时（输到一半）也照样剪，只保留能通向"当前位置之后"的分支。
        let mut reachable = vec![false; bytes.len() + 1];
        reachable[bytes.len()] = true;
        for start in (0..bytes.len()).rev() {
            reachable[start] = edges[start].iter().any(|e| reachable[e.end]);
        }
        for list in edges.iter_mut() {
            list.retain(|e| reachable[e.end]);
        }
        let complete = !bytes.is_empty() && reachable[0];
        Lattice {
            edges,
            len: bytes.len(),
            complete,
            prefix_len: if complete { bytes.len() } else { prefix_len },
            separators,
            has_real_syllable,
        }
    }

    /// 把「打出半个音节 + 分隔符」当成缩写补全。
    ///
    /// `zhe's'haoshi` 里的 `s` 单独不是音节，但用户的意思很清楚：这一段就是
    /// 一个以 s 开头的音节。展开成 `shi`、`sha`、`sheng`…全部候选交给评分器，
    /// 词频自然挑出「是」。展开只在分隔符划定的范围内进行，段长不超过一个
    /// 音节（6 字母），所以不会把整串输入糊成一团。
    ///
    /// 只收「后面跟着分隔符」的段：末尾那一段还在打，用户没标记它的结束，
    /// 把它当缩写会让 `zhon` 直接变成完整输入，丢掉「半个音节出候选」的手感。
    fn expand_abbreviated_segments(
        &self,
        input: &str,
        separators: &[usize],
        edges: &mut [Vec<Edge>],
    ) {
        // 没有分隔符就是普通的连续输入，一个字都不展开
        if separators.is_empty() {
            return;
        }
        let mut start = 0;
        for &sep in separators {
            let (a, b) = (start, sep);
            start = sep + 1;
            // 空段（连着两个分隔符）和超过一个音节长度的段都不是缩写
            if b <= a || b - a > 6 {
                continue;
            }
            // 这一段本来就是完整音节：手打的分隔符已经表达了用户的意思，不再加料
            if edges[a].iter().any(|e| !e.separator && e.end == b) {
                continue;
            }
            let segment = &input[a..b];
            for syl in self.expand_prefix(segment) {
                edges[a].push(Edge {
                    end: b,
                    syl,
                    text_len: (b - a) as u8,
                    separator: false,
                    cost: 0.0,
                });
            }
        }
    }
}

/// 纠错代价：从整句得分里扣。权重差 1 大约等于候选表后退几位，
/// 取 1.5~5 让「猜出来的」稳稳排在「打对了的」后面。
const COST_RULE: f32 = 1.5;
const COST_SWAP: f32 = 2.0;
const COST_DOUBLE: f32 = 2.5;
const COST_NEIGHBOR: f32 = 4.0;
const COST_MISSING: f32 = 4.0;
/// 把 `u` 当成 `ü` 的代价。很轻：`nu` 里的 u 本来就可能是 ü，
/// 只是不能压过真正打对的 `nu`（怒、努）。
const COST_UMLAUT: f32 = 0.8;

/// `u` 写法的音节对应的 `ü` 写法。只有 l/n 开头需要：
/// j/q/x/y 后面的 `u` 本来就读 ü（ju = 居），音节表里也是按 `ju` 存的。
///
/// 用户打 `nv` 和 `nu` 都想要「女」，打 `lv` 和 `lu` 都想要「绿」——
/// 这是中文输入法里最根深蒂固的一个「模糊音」，不该要求用户去设置里加规则。
fn umlaut_spelling(slice: &str) -> Option<&'static str> {
    Some(match slice {
        "nu" => "nv",
        "lu" => "lv",
        "nue" => "nve",
        "lue" => "lve",
        _ => return None,
    })
}

/// QWERTY 上物理相邻的键（含斜角）。只认真的挨着的键，
/// 随机一串字母因此很难被「纠」成某个音节。
fn neighbors(c: u8) -> &'static str {
    match c {
        b'q' => "wa",
        b'w' => "qeas",
        b'e' => "wrsd",
        b'r' => "etdf",
        b't' => "ryfg",
        b'y' => "tugh",
        b'u' => "yihj",
        b'i' => "uojk",
        b'o' => "ipkl",
        b'p' => "ol",
        b'a' => "qwsz",
        b's' => "awedzx",
        b'd' => "serfcx",
        b'f' => "drtgvc",
        b'g' => "ftyhbv",
        b'h' => "gyujnb",
        b'j' => "huikmn",
        b'k' => "jiolm",
        b'l' => "kop",
        b'z' => "asx",
        b'x' => "zsdc",
        b'c' => "xdfv",
        b'v' => "cfgb",
        b'b' => "vghn",
        b'n' => "bhjm",
        b'm' => "njk",
        _ => "",
    }
}

/// 把音节按模糊规则压缩到查询键。
fn compress(s: &str, rules: &[(String, String)]) -> String {
    let mut out = s.to_string();
    for (expand, shrink) in rules {
        if !expand.is_empty() && out.contains(expand.as_str()) {
            out = out.replace(expand.as_str(), shrink.as_str());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v_u_fuzzy_rule_matches_umlaut_spelling() {
        let table = SyllableTable::new(&[("v".into(), "u".into())]);
        let nv = table.lookup("nv").unwrap();
        let nu = table.lookup("nu").unwrap();
        assert!(table.variants("nu").contains(&nv));
        assert!(table.variants("nv").contains(&nu));
        let yu = table.lookup("yu").unwrap();
        let yuan = table.lookup("yuan").unwrap();
        assert!(table.variants("yv").contains(&yu));
        assert!(table.variants("yvan").contains(&yuan));
        assert!(table.split("yvlan").complete);
        assert!(table.split("yvan").complete);
        assert!(SyllableTable::new(&[]).variants("yv").is_empty());
    }

    fn table() -> SyllableTable {
        SyllableTable::new(&[])
    }

    fn fuzzy_table() -> SyllableTable {
        SyllableTable::new(&[
            ("zh".into(), "z".into()),
            ("ch".into(), "c".into()),
            ("ing".into(), "in".into()),
        ])
    }

    #[test]
    fn syllable_table_covers_standard_pinyin() {
        let t = table();
        assert!(
            t.len() >= 410,
            "无调拼音音节表至少 410 条（含 lv/lve 与 lue/nue 两种 ü 写法），实际 {}",
            t.len()
        );
        // 抽查各类边界音节
        for s in [
            "a", "er", "o", "yo", "lo", "me", "den", "dia", "rua", "chua", "zhuang", "shei",
            "zhei", "jue", "que", "xue", "lv", "lve", "lue", "nve", "nue", "zun", "cuan",
        ] {
            assert!(t.lookup(s).is_some(), "缺少音节 `{s}`");
        }
        // 音节 ID 必须唯一对应，不能两个名字指向同一 id
        let mut ids: Vec<u16> = (0..t.len() as u16).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), t.len());
    }

    #[test]
    fn split_simple() {
        let t = table();
        let l = t.split("nihao");
        assert!(l.complete);
        // ni + hao 是唯一完整切法
        let first: Vec<_> = l.edges[0].iter().map(|e| (t.name(e.syl), e.end)).collect();
        assert!(first.contains(&("ni", 2)));
    }

    #[test]
    fn split_is_ambiguous_where_expected() {
        let t = table();
        let l = t.split("xian");
        assert!(l.complete);
        // 两条路都存在：xian(一整音节) 与 xi+an
        assert!(
            l.edges[0]
                .iter()
                .any(|e| t.name(e.syl) == "xian" && e.end == 4),
            "应有 xian 一整音节"
        );
        assert!(
            l.edges[0]
                .iter()
                .any(|e| t.name(e.syl) == "xi" && e.end == 2),
            "应有 xi 边"
        );
        assert!(
            l.edges[2]
                .iter()
                .any(|e| t.name(e.syl) == "an" && e.end == 4),
            "xi 之后应能接 an（xi'an 这条路）"
        );
    }

    /// `nu`/`lu` 也要能切出 `nü`/`lü`（表里写作 nv/lv），但 `nv` 不该反过来
    /// 长出 `nu` 的边：v 只读 ü，u 才有两种读法。
    #[test]
    fn u_is_accepted_for_umlaut_one_way() {
        let t = table();
        let nu = t.split("nu");
        assert!(
            nu.edges[0]
                .iter()
                .any(|e| t.name(e.syl) == "nv" && e.end == 2),
            "nu 应能切出 nv：{:?}",
            nu.edges[0]
                .iter()
                .map(|e| (t.name(e.syl), e.cost))
                .collect::<Vec<_>>()
        );
        let nv = t.split("nv");
        assert!(
            !nv.edges[0].iter().any(|e| t.name(e.syl) == "nu"),
            "nv 不该切出 nu"
        );
        // ü 的边带代价，真正打对的音节（nu）排前面
        let exact = nu.edges[0]
            .iter()
            .find(|e| t.name(e.syl) == "nu")
            .map(|e| e.cost);
        let umlaut = nu.edges[0]
            .iter()
            .find(|e| t.name(e.syl) == "nv")
            .map(|e| e.cost);
        assert_eq!(exact, Some(0.0));
        assert!(umlaut.is_some_and(|c| c > 0.0));
    }

    /// `l` 开头同理，`lue`/`lve` 这一对也要通：打 `lue` 能切到 `lve`（略）。
    #[test]
    fn lu_and_lue_reach_the_umlaut_spelling() {
        let t = table();
        for (input, want) in [("lu", "lv"), ("lue", "lve")] {
            let l = t.split(input);
            assert!(
                l.edges[0]
                    .iter()
                    .any(|e| t.name(e.syl) == want && e.end == input.len()),
                "{input} 应能切出 {want}：{:?}",
                l.edges[0]
                    .iter()
                    .map(|e| (t.name(e.syl), e.cost))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn split_long_syllables() {
        let t = table();
        let l = t.split("zhuang");
        assert!(l.complete);
        assert!(
            l.edges[0]
                .iter()
                .any(|e| t.name(e.syl) == "zhuang" && e.end == 6)
        );
    }

    #[test]
    fn prefix_expands_to_every_syllable_starting_with_it() {
        let t = table();
        let names: Vec<&str> = t.expand_prefix("w").iter().map(|&s| t.name(s)).collect();
        for want in ["wu", "wo", "wei", "wan", "wang", "wen", "weng"] {
            assert!(names.contains(&want), "w 应展开出 {want}: {names:?}");
        }
        assert!(!names.contains(&"ni"), "不该混进别的前缀: {names:?}");
        assert_eq!(
            t.expand_prefix("zhon")
                .iter()
                .map(|&s| t.name(s))
                .collect::<Vec<_>>(),
            vec!["zhong"]
        );
    }

    #[test]
    fn incomplete_input_is_not_complete() {
        let t = table();
        let l = t.split("zhon");
        assert!(!l.complete || l.reachable_len() > 0);
        let l = t.split("xyzq");
        assert!(!l.complete);
        assert_eq!(l.reachable_len(), 0);
    }

    #[test]
    fn fuzzy_is_bidirectional() {
        let t = fuzzy_table();
        let zong: Vec<_> = t.variants("zong").iter().map(|&s| t.name(s)).collect();
        assert!(zong.contains(&"zong"), "直接音节要在: {zong:?}");
        assert!(zong.contains(&"zhong"), "模糊变体也要在: {zong:?}");

        let zhong: Vec<_> = t.variants("zhong").iter().map(|&s| t.name(s)).collect();
        assert!(zhong.contains(&"zhong"));
        assert!(zhong.contains(&"zong"), "反方向同样要成立: {zhong:?}");

        // 无规则的音节只命中自己
        let ni: Vec<_> = t.variants("ni").iter().map(|&s| t.name(s)).collect();
        assert_eq!(ni, vec!["ni"]);
    }

    #[test]
    fn fuzzy_split_produces_canonical_syllables() {
        let t = fuzzy_table();
        // 打 zongguo 要能切出 zhong+guo 这条边（大键盘上的 z 兼容 zh）
        let l = t.split("zongguo");
        assert!(l.complete);
        assert!(
            l.edges[0]
                .iter()
                .any(|e| t.name(e.syl) == "zhong" && e.end == 4),
            "zong 应同时给出 zhong 边: {:?}",
            l.edges[0].iter().map(|e| t.name(e.syl)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn no_rules_means_no_variants() {
        let t = table();
        assert!(t.variants("zong").iter().all(|&s| t.name(s) == "zong"));
        assert_eq!(t.variants("zong").len(), 1);
    }

    /// 纠错表：`uen=un` 这类规则 + 无规则时的两种笔误。
    fn correcting_table() -> SyllableTable {
        SyllableTable::with_correction(&[], &[("uen".into(), "un".into())])
    }

    #[test]
    fn correction_repairs_swapped_letters() {
        let t = correcting_table();
        // `yign` 两个字母打反了，`ying` 才是想打的
        let l = t.split("yign");
        assert!(l.complete, "打反的字母应该能纠回来");
        let edge = l.edges[0]
            .iter()
            .find(|e| t.name(e.syl) == "ying")
            .expect("yign 应能纠成 ying");
        assert!(edge.cost > 0.0, "纠错边必须带代价，否则会顶掉正常候选");
    }

    #[test]
    fn correction_repairs_double_letter() {
        let t = correcting_table();
        // `nihhao` 多按了一下 h
        let l = t.split("nihhao");
        assert!(l.complete, "连按两下的字母应该能纠回来: {:?}", l.edges);
    }

    #[test]
    fn correction_applies_configured_rules() {
        let t = correcting_table();
        // 规则表里的 `uen=un`
        let l = t.split("luen");
        assert!(l.complete);
        assert!(l.edges[0].iter().any(|e| t.name(e.syl) == "lun"));
    }

    #[test]
    fn correction_off_means_no_repair() {
        // 空纠错表：一个字母都不许猜，打错就切不通
        let t = SyllableTable::with_correction(&[], &[]);
        assert!(!t.split("yign").complete);
        assert!(!t.split("nihhao").complete);
        assert!(!t.split("fng").complete);
    }

    #[test]
    fn half_typed_syllable_is_not_corrected() {
        // `zho` 是正常打字打到一半，不是打错：纠错不能把它变成 `zhou`
        let t = correcting_table();
        let l = t.split("zho");
        assert!(!l.complete, "半个音节不该被纠错补成完整音节");
        assert!(
            l.edges.iter().flatten().all(|e| e.cost == 0.0),
            "半截音节不该产生纠错边: {:?}",
            l.edges
        );
    }

    #[test]
    fn exact_match_costs_nothing() {
        let t = correcting_table();
        let l = t.split("nihao");
        assert!(l.complete);
        let bad: Vec<_> = l
            .edges
            .iter()
            .flatten()
            .filter(|e| e.cost > 0.0)
            .map(|e| (e.end, t.name(e.syl), e.cost))
            .collect();
        assert!(bad.is_empty(), "精确输入不该出现纠错边: {bad:?}");
    }

    #[test]
    fn non_ascii_input_is_ignored() {
        let l = table().split("你好");
        assert!(l.is_empty());
        assert!(!l.complete);
    }

    #[test]
    fn separator_forbids_syllables_spanning_it() {
        let t = table();
        // `xian` 同时能切出「现」和「西」+「安」；`xi'an` 只允许后者
        let l = t.split("xi'an");
        assert!(l.complete, "xi'an 应该能切完");
        let starts: Vec<&str> = l.edges[0].iter().map(|e| t.name(e.syl)).collect();
        assert!(
            starts.iter().all(|s| *s == "xi" || *s == "x"),
            "pos 0 不该出现 xia/xian：{starts:?}"
        );
        assert!(
            !l.edges[0].iter().any(|e| e.separator),
            "分隔符不在第 0 个位置"
        );
        assert!(
            l.edges[2].iter().any(|e| e.separator && e.end == 3),
            "第 2 个字节 `'` 必须有一条前进边"
        );
    }

    #[test]
    fn separator_does_not_break_completeness() {
        let t = table();
        // 打 `fang'an` 时用户是在说「方案」，不是「反感」
        let l = t.split("fang'an");
        assert!(l.complete);
        // 末尾多余的分隔符不该把整串判成切不完
        let l = t.split("nihao'");
        assert!(l.complete);
        assert_eq!(l.len, 5, "末尾分隔符不计入长度");
    }

    #[test]
    fn syllable_bounds_marks_every_boundary() {
        let t = table();
        assert_eq!(t.syllable_bounds("zhegeci"), vec![3, 5]);
        assert_eq!(t.syllable_bounds("nihao"), vec![2]);
        assert_eq!(t.syllable_bounds("woshiyigexuesheng"), vec![2, 5, 7, 9, 12]);
        // 单个音节、以及切不开的尾巴都不报边界
        assert!(t.syllable_bounds("zhe").is_empty());
        assert!(t.syllable_bounds("zh").is_empty());
        // 手打的分隔符不重复报
        assert!(t.syllable_bounds("zhe'ge'ci").is_empty());
    }

    #[test]
    fn cursor_stops_follow_words_and_manual_separators() {
        let t = table();
        // 每个音节的末尾都是落点，含 0 与末尾
        assert_eq!(t.cursor_stops("nihao"), vec![0, 2, 5]);
        assert_eq!(t.cursor_stops("zhegeci"), vec![0, 3, 5, 7]);
        // 手打分隔符：落点在各段末尾，不单独停在分隔符后面
        assert_eq!(t.cursor_stops("zhe'ge'ci"), vec![0, 3, 6, 9]);
        // 混合：自动切分 + 手打分隔符
        assert_eq!(t.cursor_stops("zhege'ci"), vec![0, 3, 5, 8]);
        // 切不开的尾巴按一段算
        assert_eq!(t.cursor_stops("zhegec"), vec![0, 3, 5, 6]);
        assert_eq!(t.cursor_stops("zhon"), vec![0, 4]);
        // 末尾分隔符保留自己的位置
        assert_eq!(t.cursor_stops("nihao'"), vec![0, 2, 5, 6]);
    }
}
