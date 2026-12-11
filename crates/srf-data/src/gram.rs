//! Rime octagram 语言模型（`.gram`）的只读解析。
//!
//! 为什么用这份数据而不是搜狗自己的 `sgim_gd_bigram.bin`：搜狗的二元模型是私有熵编码，
//! 而且记录里只有词 ID，词 ID 又指向同样被熵编码的 `sgim_sys.bin`——两份文件都要先逆向，
//! 优先级和收益都不划算。`.gram` 是 Rime 生态里公开、稳定、有文档的数据格式，词级模型
//! 直接给出「前文 + 当前词」的搭配权重，正是整句排序缺的那一项。
//!
//! 文件布局（Darts 双数组 trie，小端）：
//!
//! ```text
//! 偏移 0    32 字节   魔数 "Rime::Grammar/1.0"，零填充
//! 偏移 32   u32       校验和，实测恒为 0
//! 偏移 36   u32       单元个数
//! 偏移 40   i32       相对本字段的偏移，实测恒为 4 → 数组从 44 开始
//! 偏移 44   unit[]    每单元 4 字节
//! ```
//!
//! 单元的位域来自 `darts.h::DoubleArrayBuilderUnit`：
//! `bit31` 叶子标志（存 value）、`bit8` 本节点是某个键的结尾、`bit0..7` 边上的字节、
//! `bit10..` offset（`bit9` 置位时整体再左移 8）。寻址是 `base = node ^ offset(node)`，
//! 子节点是 `base ^ label`。
//!
//! 键不是 UTF-8，而是 `gram_encoding.cc` 的私有编码：基本区汉字两字节、扩展区四字节，
//! 用 `0xE0|n` 前缀区分长度，所以编码结果里不会出现 `0x00`。
//!
//! 查询语义同样照抄 `octagram.cc`：拿前文的最后几个字逐字回退去走 trie，再对当前词做
//! 前缀检索，取所有命中里最高的那个（命中越短、`collocation_len` 不够就当弱搭配）。

use std::fmt;
use std::path::Path;

use memmap2::Mmap;

/// 文件里 32 字节的魔数区。
const FORMAT_MAX: usize = 32;
/// 词模型的前缀。只校验前缀，将来 `1.1` 也能读。
const FORMAT_PREFIX: &[u8] = b"Rime::Grammar/";
/// 一次前缀检索最多收几个命中，与 `GramDb::kMaxResults` 一致。
const MAX_RESULTS: usize = 8;
/// 文件里 value 的缩放：`value = round(ln(count) * 10000)`。
const VALUE_SCALE: f64 = 10000.0;
/// 句子结尾标记，`word$` 这种键表示「词出现在句末」。
const SENTENCE_END: &str = "$";

/// 一个键命中：值是 `ln(count)`，`length` 是词侧编码后匹配了几个字节。
#[derive(Debug, Clone, Copy)]
struct Match {
    value: f64,
    length: usize,
}

/// 解析错误。
#[derive(Debug)]
pub enum GrammarError {
    Io(std::io::Error),
    /// 魔数不对：拿错文件了，或者格式换了一代。
    Format(String),
    /// 头部声明的数组长度和文件实际大小对不上。
    Truncated {
        declared: usize,
        actual: usize,
    },
}

impl fmt::Display for GrammarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "读取语言模型失败：{e}"),
            Self::Format(s) => write!(f, "不是 Rime octagram 语言模型：{s}"),
            Self::Truncated { declared, actual } => write!(
                f,
                "语言模型被截断：头部声明 {declared} 字节，实际 {actual} 字节"
            ),
        }
    }
}

impl std::error::Error for GrammarError {}

impl From<std::io::Error> for GrammarError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// 查询结果里的罚分。数值照抄 `octagram.cc` 的 `GrammarConfig`。
///
/// 命中一个搭配得到 `ln(count) + penalty`：`ln(count)` 在高频搭配上能到 10 以上，
/// 罚分把它拉回「比没命中更好、但不会压过词频」的区间。
#[derive(Debug, Clone, Copy)]
pub struct GrammarWeights {
    /// 搭配最长几个字（含前后文）。`octagram.cc` 默认 4。
    pub max_length: usize,
    /// 少于这么多字算「弱搭配」。
    pub min_length: usize,
    /// 正常搭配罚分。
    pub collocation: f64,
    /// 没命中任何搭配时的基线。
    pub non_collocation: f64,
    /// 命中但字数不够时的罚分。
    pub weak_collocation: f64,
    /// 「词出现在句末」这条证据的罚分。
    pub rear: f64,
}

impl Default for GrammarWeights {
    fn default() -> Self {
        Self {
            max_length: 4,
            min_length: 3,
            collocation: -12.0,
            non_collocation: -12.0,
            weak_collocation: -24.0,
            rear: -18.0,
        }
    }
}

/// 只读的词级语言模型。内存映射打开，39 MB 的模型不会真的全进物理内存。
pub struct Grammar {
    map: Mmap,
    /// 数组起始偏移（通常 44）。
    array: usize,
    units: usize,
    weights: GrammarWeights,
}

impl fmt::Debug for Grammar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grammar")
            .field("bytes", &self.map.len())
            .field("units", &self.units)
            .finish()
    }
}

impl Grammar {
    /// 打开一个 `.gram` 文件。
    pub fn open(path: &Path) -> Result<Self, GrammarError> {
        Self::open_with(path, GrammarWeights::default())
    }

    pub fn open_with(path: &Path, weights: GrammarWeights) -> Result<Self, GrammarError> {
        let file = std::fs::File::open(path)?;
        let map = unsafe { Mmap::map(&file)? };
        let data = &map[..];
        if data.len() < FORMAT_MAX + 12 {
            return Err(GrammarError::Format("文件太短".into()));
        }
        if !data.starts_with(FORMAT_PREFIX) {
            let head = String::from_utf8_lossy(&data[..FORMAT_MAX.min(data.len())]);
            return Err(GrammarError::Format(format!(
                "魔数 {:?}",
                head.trim_end_matches('\0')
            )));
        }
        let units = u32::from_le_bytes(data[36..40].try_into().unwrap()) as usize;
        let rel = i32::from_le_bytes(data[40..44].try_into().unwrap()) as usize;
        let array = 40 + rel;
        let declared = array + units * 4;
        if declared != data.len() {
            return Err(GrammarError::Truncated {
                declared,
                actual: data.len(),
            });
        }
        Ok(Self {
            map,
            array,
            units,
            weights,
        })
    }

    /// 单元个数。测试和日志用。
    pub fn unit_count(&self) -> usize {
        self.units
    }

    /// 把映射的页面提前踩热。
    ///
    /// 模型有 39 MB、一千多万个单元，靠缺页从文件缓存里一页页捞，第一次查询要十几
    /// 到几十毫秒。把这段成本挪到启动阶段：引擎本来就要花一秒读词库，多这几十毫秒
    /// 用户感觉不到；留在打字路径上就是每换一次输入法都卡一下。
    pub fn prefetch(&self) {
        const STEP: usize = 4096;
        let mut sum: u32 = 0;
        let mut i = 0;
        while i < self.map.len() {
            sum = sum.wrapping_add(self.map[i] as u32);
            i += STEP;
        }
        std::hint::black_box(sum);
    }

    pub fn weights(&self) -> GrammarWeights {
        self.weights
    }

    pub fn set_weights(&mut self, weights: GrammarWeights) {
        self.weights = weights;
    }

    #[inline]
    fn unit(&self, i: usize) -> u32 {
        let at = self.array.saturating_add(i.saturating_mul(4));
        // 用 `get` 而不是下标：模型是外部数据，越界的下标会直接 panic 掉引擎进程。
        // 读到空单元（全 0）时 label 和 offset 都是 0，遍历会立刻停下，不会死循环。
        match self.map.get(at..at + 4) {
            Some(bytes) => u32::from_le_bytes(bytes.try_into().unwrap()),
            None => 0,
        }
    }

    /// 从根节点沿 `key` 走到底，返回 `(节点, 匹配字节数)`。
    fn traverse(&self, key: &[u8]) -> (usize, usize) {
        let mut node = 0usize;
        let mut u = self.unit(0);
        for (i, &c) in key.iter().enumerate() {
            node ^= u_offset(u) ^ c as usize;
            if node >= self.units {
                return (0, i);
            }
            u = self.unit(node);
            if u_label(u) != c as u32 {
                return (0, i);
            }
        }
        (node, key.len())
    }

    /// 从 `node` 出发对 `key` 做前缀检索，最多收 [`MAX_RESULTS`] 个命中。
    ///
    /// 写成往定长数组里塞而不是返回 `Vec`：整句打分时每个词都要查好几次，
    /// 每次分配一个 `Vec` 会把 0.6 ms 的输入拖到 8 ms。
    fn common_prefix(&self, node: usize, key: &[u8], out: &mut [Match; MAX_RESULTS]) -> usize {
        let mut n = 0usize;
        let mut node = node ^ u_offset(self.unit(node));
        for (i, &c) in key.iter().enumerate() {
            node ^= c as usize;
            if node >= self.units {
                return n;
            }
            let u = self.unit(node);
            if u_label(u) != c as u32 {
                return n;
            }
            if u_has_leaf(u) && n < MAX_RESULTS {
                out[n] = Match {
                    value: u_value(self.unit(node ^ u_offset(u))) as f64 / VALUE_SCALE,
                    length: i + 1,
                };
                n += 1;
            }
            node ^= u_offset(u);
        }
        n
    }

    /// 底层查表：`context` 走到底之后，在 `word` 上做前缀检索。
    fn lookup(&self, context: &[u8], word: &[u8], out: &mut [Match; MAX_RESULTS]) -> usize {
        let (node, matched) = self.traverse(context);
        if matched != context.len() {
            return 0;
        }
        self.common_prefix(node, word, out)
    }

    /// 查询「前文 `context` 之后接 `word`」的搭配分。数值语义与 `octagram.cc::Query` 一致。
    ///
    /// 返回的是可以直接加到对数似然上的增量：没命中任何搭配时等于
    /// `non_collocation`（默认 -12），命中时是 `ln(count) + penalty`，通常比基线高十几分。
    ///
    /// `context` 传字符切片而不是字符串：调用方本来就只保留末尾三个字，
    /// 直接沿用可以省掉一次分配和一次 UTF-8 解码。
    pub fn query_chars(&self, context: &[char], word: &str, is_rear: bool) -> f64 {
        if context.is_empty() || word.is_empty() {
            return self.weights.non_collocation;
        }
        let w = self.weights;
        let max_ctx = w.max_length.saturating_sub(1);
        // 前文最多留 3 个字，整句里传进来的也是这个长度；多给了就取最后几个
        let skip_chars = context.len().saturating_sub(max_ctx);
        let ctx = &context[skip_chars..];

        let mut ctx_buf = [0u8; 32];
        let mut ctx_starts = [0usize; 8];
        let ctx_bytes = encode_into(ctx, &mut ctx_buf, &mut ctx_starts);
        // 词侧只看前三个字，正好放进定长数组，不分配
        let mut word_head = ['\0'; 3];
        let mut word_head_len = 0usize;
        for c in word.chars().take(max_ctx) {
            word_head[word_head_len] = c;
            word_head_len += 1;
        }
        let mut word_buf = [0u8; 32];
        let mut word_starts = [0usize; 8];
        let word_bytes = encode_into(&word_head[..word_head_len], &mut word_buf, &mut word_starts);
        let word_query = &word_buf[..word_bytes];
        let word_len = word.chars().count();

        let mut result = w.non_collocation;
        let mut matches = [Match {
            value: 0.0,
            length: 0,
        }; MAX_RESULTS];
        // 从最近的一个字开始，逐字吃掉前文再试
        for start in (0..ctx.len()).rev() {
            let context_len = ctx.len() - start;
            let context_query = &ctx_buf[ctx_starts[start]..ctx_bytes];
            let n = self.lookup(context_query, word_query, &mut matches);
            for m in &matches[..n] {
                let match_len = unicode_length(word_query, m.length);
                let collocation_len = context_len + match_len;
                let whole = start == 0 && m.length == word_query.len();
                let penalty = if collocation_len >= w.min_length || whole {
                    w.collocation
                } else {
                    w.weak_collocation
                };
                let candidate = m.value + penalty;
                if candidate > result {
                    result = candidate;
                }
            }
        }

        if is_rear && word_len <= max_ctx {
            let mut full = [0u8; 32];
            let mut starts = [0usize; 8];
            let len = encode_into(&word_head[..word_head_len], &mut full, &mut starts);
            if self.lookup(&full[..len], SENTENCE_END.as_bytes(), &mut matches) > 0 {
                let candidate = matches[0].value + w.rear;
                if candidate > result {
                    result = candidate;
                }
            }
        }
        result
    }

    /// 按字符串查询，内部转成字符切片。
    pub fn query(&self, context: &str, word: &str, is_rear: bool) -> f64 {
        let chars: Vec<char> = context.chars().collect();
        self.query_chars(&chars, word, is_rear)
    }

    /// 翻译成打分器直接相加的增量。
    ///
    /// 这里**保留**没命中时的基线（默认 -12），不做「减去基线、截到 0」的处理。
    /// 原因是一个词一个增量：如果没命中的搭配算 0、命中的算正数，那么切得越碎、
    /// 增量项越多，总分就越高——引擎会被系统性地推向「一个字一个字地切」，
    /// 出现 `美/力`、`这/此` 这种多切一刀反而分高的结果。保留基线后，每个词
    /// 固定交 12 分「过路费」，少切一刀就少交一次，和词频的方向一致。
    ///
    /// `weight` 控制语言模型相对词频的话语权，1.0 与 Rime 的默认行为一致，0 关闭。
    pub fn delta(&self, context: &str, word: &str, is_rear: bool, weight: f32) -> f32 {
        if weight <= 0.0 {
            return 0.0;
        }
        (self.query(context, word, is_rear) as f32) * weight
    }

    /// 同 [`Self::delta`]，前文用字符切片。
    pub fn delta_chars(&self, context: &[char], word: &str, is_rear: bool, weight: f32) -> f32 {
        if weight <= 0.0 {
            return 0.0;
        }
        (self.query_chars(context, word, is_rear) as f32) * weight
    }
}

#[inline]
fn u_label(u: u32) -> u32 {
    // 和 darts 的 `label()` 一致：保留最高位。叶子单元的最高位是 1，
    // 于是它永远不会等于任何输入字节（0..255），也就不会被当成一条边。
    // 只取低 8 位的话，叶子单元的值里凑巧等于当前字节时会被误判成边，
    // 接着 `has_leaf` 去读 value 的 bit8、`offset` 去读 value 的高位，
    // 一路算出一个天文数字的节点下标。
    u & 0x8000_00FF
}

#[inline]
fn u_has_leaf(u: u32) -> bool {
    (u >> 8) & 1 == 1
}

#[inline]
fn u_value(u: u32) -> u32 {
    u & 0x7FFF_FFFF
}

#[inline]
fn u_offset(u: u32) -> usize {
    ((u >> 10) << ((u & (1 << 9)) >> 6)) as usize
}

/// `gram_encoding.cc::encode` 的移植。
///
/// 基本区汉字（U+4000..U+A000）两字节，其余多字节用 `0xE0|n` 前缀。
/// 得到的字节串不含 `0x00`，所以 trie 里可以直接当 C 字符串用。
pub fn encode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for ch in text.chars() {
        let mut u = ch as u32;
        if u < 0x80 {
            out.push(if u == 0 { 0xE0 } else { u as u8 });
        } else if (0x4000..0xA000).contains(&u) {
            if u & 0xFF == 0 {
                out.push(0xE1);
                out.push(((u >> 8) + 0x40) as u8);
            } else {
                out.push(((u >> 8) + 0x40) as u8);
                out.push((u & 0xFF) as u8);
            }
        } else {
            let mut bits = 32;
            while bits > 0 && (u & 0xFE00_0000) == 0 {
                bits -= 7;
                u <<= 7;
            }
            let mut n = (bits + 6) / 7;
            out.push(0xE0 | n as u8);
            while n > 0 {
                n -= 1;
                out.push((((u >> 25) & 0x7F) | 0x80) as u8);
                u <<= 7;
            }
        }
    }
    out
}

/// 把字符切片编码进定长缓冲区，返回写了多少字节。
///
/// `starts[i]` 记第 i 个字编码后的起始偏移，回退前文时按字边界切。
/// 缓冲区开 32 字节：单个字最多 5 字节，三个字的搭配上下文足够。
fn encode_into(chars: &[char], buf: &mut [u8], starts: &mut [usize]) -> usize {
    let mut n = 0usize;
    for (i, &ch) in chars.iter().enumerate() {
        if i < starts.len() {
            starts[i] = n;
        }
        let mut u = ch as u32;
        if u < 0x80 {
            if n < buf.len() {
                buf[n] = if u == 0 { 0xE0 } else { u as u8 };
            }
            n += 1;
        } else if (0x4000..0xA000).contains(&u) {
            if u & 0xFF == 0 {
                if n + 2 <= buf.len() {
                    buf[n] = 0xE1;
                    buf[n + 1] = ((u >> 8) + 0x40) as u8;
                }
                n += 2;
            } else {
                if n + 2 <= buf.len() {
                    buf[n] = ((u >> 8) + 0x40) as u8;
                    buf[n + 1] = (u & 0xFF) as u8;
                }
                n += 2;
            }
        } else {
            let mut bits = 32;
            while bits > 0 && (u & 0xFE00_0000) == 0 {
                bits -= 7;
                u <<= 7;
            }
            let mut count = (bits + 6) / 7;
            if n < buf.len() {
                buf[n] = 0xE0 | count as u8;
            }
            n += 1;
            while count > 0 {
                count -= 1;
                if n < buf.len() {
                    buf[n] = (((u >> 25) & 0x7F) | 0x80) as u8;
                }
                n += 1;
                u <<= 7;
            }
        }
    }
    n.min(buf.len())
}

/// 编码串里前 `length` 个字节对应多少个字。
fn unicode_length(encoded: &[u8], length: usize) -> usize {
    let mut len = 0;
    let mut i = 0;
    while i < length.min(encoded.len()) {
        let b = encoded[i];
        i += if b & 0x80 == 0 {
            1
        } else if b & 0xF0 == 0xE0 {
            (b & 0x0F) as usize + 1
        } else {
            2
        };
        len += 1;
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> Option<Grammar> {
        let p = Path::new("../../data/grammars/zh-hans-t-essay-bgw.gram");
        if !p.is_file() {
            return None;
        }
        Grammar::open(p).ok()
    }

    #[test]
    fn encode_basic_han_is_two_bytes() {
        let e = encode("你好");
        assert_eq!(e.len(), 4);
        assert_eq!(e[0], ((0x4F60u32 >> 8) + 0x40) as u8);
        assert_eq!(e[1], (0x4F60u32 & 0xFF) as u8);
        // 低字节为 0 的汉字（如 U+4E00 一）走 0xE1 前缀
        assert_eq!(encode("一"), vec![0xE1, (0x4E + 0x40) as u8]);
        // ASCII 原样
        assert_eq!(encode("a$"), b"a$".to_vec());
        // 编码结果不含 0
        for c in "一二三你好$".chars() {
            assert!(!encode(&c.to_string()).contains(&0), "{c}");
        }
    }

    #[test]
    fn unicode_length_counts_chars() {
        let e = encode("你好啊");
        assert_eq!(unicode_length(&e, 2), 1);
        assert_eq!(unicode_length(&e, 6), 3);
    }

    #[test]
    fn opens_real_model_and_sees_collocations() {
        let Some(g) = model() else {
            eprintln!("没有模型文件，跳过");
            return;
        };
        assert!(g.unit_count() > 1_000_000, "词模型应该有上百万单元");
        // 「现/在」是一个词，「现/再」不是，模型要能分开
        let good = g.query("现", "在", false);
        let bad = g.query("现", "再", false);
        assert!(good > bad, "现在 应该比 现再 强：{good} vs {bad}");
        assert!(good > g.weights().non_collocation);
    }

    #[test]
    fn sentence_rear_lookup_favours_particles() {
        let Some(g) = model() else {
            eprintln!("没有模型文件，跳过");
            return;
        };
        // 句末「吧」比「把」常见
        let bar = g.query("走", "吧", true);
        let ba = g.query("走", "把", true);
        assert!(bar > ba, "走吧 应该强于 走把：{bar} vs {ba}");
    }

    #[test]
    fn delta_is_proportional_to_weight() {
        let Some(g) = model() else {
            eprintln!("没有模型文件，跳过");
            return;
        };
        // 未命中的组合拿到的就是基线，不再是 0
        let miss = g.delta("龘", "螺", false, 0.5);
        let base = g.weights().non_collocation as f32 * 0.5;
        assert!((miss - base).abs() < 1e-4, "{miss} vs {base}");
        // 命中搭配比基线高
        let hit = g.delta("做的", "菜", false, 0.5);
        assert!(hit > miss, "命中搭配要加分：{hit} vs {miss}");
        assert_eq!(
            g.delta("做的", "菜", false, 0.0),
            0.0,
            "权重为 0 时彻底关掉"
        );
    }
}
