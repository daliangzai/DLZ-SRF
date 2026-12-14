//! 搜狗细胞词库（`.scel`）读取。
//!
//! 细胞词库是不加密的二进制容器：一张全局拼音表，加上按拼音索引分组的词条。
//! 这里只做「读出来 → 变成 `词 音节 权重` 三列」这件事，写不写进用户词库由调用方决定，
//! 解析器因此可以单独测：给一段字节，断言拿到哪些词。
//!
//! 格式来自社区逆向（参考 `scel.py`），要点：
//!
//! - 头 4 字节 `0x1540`，第 5 字节区分 0x44 / 0x45 两种布局，词表起点不同。
//! - `0x120` 词组数、`0x124` 总词数；`0x130` 起依次是名称、分类、描述、示例。
//! - `0x1540` 拼音表：每条 `u16 索引 + u16 字节长 + UTF-16LE 文本`。
//! - 词表每条：`u16 词数 + u16 拼音索引表字节长`，随后是索引表，再是每个词
//!   `u16 字节长 + 文本 + u16 扩展长 + u16 排序号 + …`。
//! - 结尾可能有 `DELTBL` 删除表，写进删除表的是要屏蔽的词。
//!
//! 越界一律当格式错误返回，不 panic：用户会拿各种来源的文件来试。

use std::fmt;

/// 一个细胞词库。
#[derive(Debug, Clone, Default)]
pub struct ScelDict {
    pub title: String,
    pub category: String,
    pub description: String,
    /// 拼音索引 → 音节（如 `zhong`）。词条里存的是索引。
    pub pinyin: Vec<(u16, String)>,
    pub entries: Vec<ScelEntry>,
    /// `DELTBL` 里要求屏蔽的词。调用方可以选择忽略，但不该悄悄当成正常词导入。
    pub deleted: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScelEntry {
    pub word: String,
    /// 一个汉字一个音节。长度与字数不一致时说明文件本身有问题，导入阶段会跳过。
    pub syllables: Vec<String>,
    /// 文件里的排序号，越小越靠前。转权重时用它分档。
    pub order: u16,
}

impl ScelEntry {
    /// 排序号换成 KVD 权重。细胞词库没有频率，只有相对顺序：
    /// 前几条给高分（先出的候选就是词库里最想推的），后面迅速拉平，
    /// 免得一个几百条的词库把主词库的常用词全挤下去。
    pub fn weight(&self) -> f32 {
        (600.0 / (1.0 + self.order as f32 * 0.35)).max(20.0)
    }

    /// 转成用户词库的一行（不含换行）。
    pub fn to_line(&self) -> String {
        format!(
            "{}\t{}\t{:.0}",
            self.word,
            self.syllables.join(" "),
            self.weight()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScelError {
    TooShort,
    BadMagic(u32),
    UnknownLayout(u8),
    Truncated { at: usize, want: usize },
    Empty,
}

impl fmt::Display for ScelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScelError::TooShort => write!(f, "文件太短，不像是细胞词库"),
            ScelError::BadMagic(m) => {
                write!(f, "文件头不对（读到 {m:#x}，应为 0x1540）")
            }
            ScelError::UnknownLayout(t) => {
                write!(f, "未知的细胞词库布局（0x{t:02x}），可能是新版或加密文件")
            }
            ScelError::Truncated { at, want } => {
                write!(f, "文件在中途结束：偏移 {at:#x} 需要 {want} 字节")
            }
            ScelError::Empty => write!(f, "文件里没有可用的词条"),
        }
    }
}

impl std::error::Error for ScelError {}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&self, at: usize, len: usize) -> Result<&'a [u8], ScelError> {
        if at > self.data.len() || self.data.len() - at < len {
            return Err(ScelError::Truncated { at, want: len });
        }
        Ok(&self.data[at..at + len])
    }

    fn u16(&self, at: usize) -> Result<u16, ScelError> {
        let b = self.take(at, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&self, at: usize) -> Result<u32, ScelError> {
        let b = self.take(at, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// UTF-16LE 文本，长度按字节给。奇数长度时补一个 0，容错一些半截文件。
    fn utf16(&self, at: usize, len: usize) -> Result<String, ScelError> {
        let mut raw = self.take(at, len)?.to_vec();
        if raw.len() % 2 == 1 {
            raw.push(0);
        }
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }

    /// 以 `\0\0` 结尾的 UTF-16 文本（对齐到偶地址）。
    /// 头部字段是定长槽位，读完要在遇到双零时停下，否则会把后面字段拼进来。
    fn utf16_z(&self, at: usize) -> Result<String, ScelError> {
        if at >= self.data.len() {
            return Err(ScelError::Truncated { at, want: 2 });
        }
        let mut end = at;
        while end + 1 < self.data.len() {
            if self.data[end] == 0 && self.data[end + 1] == 0 {
                break;
            }
            end += 2;
        }
        self.utf16(at, end.min(self.data.len()) - at)
    }
}

/// 读一个细胞词库。`data` 是完整的文件内容。
pub fn parse(data: &[u8]) -> Result<ScelDict, ScelError> {
    if data.len() < 0x1544 {
        return Err(ScelError::TooShort);
    }
    let r = Reader { data };
    let magic = r.u32(0)?;
    if magic != 0x1540 {
        return Err(ScelError::BadMagic(magic));
    }
    let layout = data[4];
    // 两种布局只差词表起点。
    let words_at = match layout {
        0x44 => 0x2628,
        0x45 => 0x26c4,
        other => return Err(ScelError::UnknownLayout(other)),
    };
    let records = r.u32(0x120)? as usize;

    let mut out = ScelDict {
        title: r.utf16_z(0x130).unwrap_or_default(),
        category: r.utf16_z(0x338).unwrap_or_default(),
        description: r.utf16_z(0x540).unwrap_or_default(),
        ..Default::default()
    };

    // 拼音表
    let py_count = r.u32(0x1540)? as usize;
    let mut at = 0x1544usize;
    out.pinyin.reserve(py_count);
    for _ in 0..py_count {
        let idx = r.u16(at)?;
        let len = r.u16(at + 2)? as usize;
        let text = r.utf16(at + 4, len)?;
        out.pinyin.push((idx, text));
        at += 4 + len;
    }

    // 词表。每条记录的拼音索引表是「每字一个 u16」，字节长除以 2 才是音节数。
    let mut at = words_at;
    for _ in 0..records {
        let word_count = r.u16(at)? as usize;
        let idx_bytes = r.u16(at + 2)? as usize;
        at += 4;
        let idx_count = idx_bytes / 2;
        let mut indices = Vec::with_capacity(idx_count);
        for i in 0..idx_count {
            indices.push(r.u16(at + i * 2)?);
        }
        at += idx_bytes;
        for _ in 0..word_count {
            let word_len = r.u16(at)? as usize;
            at += 2;
            let word = r.utf16(at, word_len)?;
            at += word_len;
            let info_len = r.u16(at)? as usize;
            at += 2;
            let order = r.u16(at).unwrap_or(u16::MAX);
            at += info_len;
            let syllables: Vec<String> = indices
                .iter()
                .map(|idx| {
                    out.pinyin
                        .iter()
                        .find(|(k, _)| k == idx)
                        .map(|(_, s)| s.clone())
                        .unwrap_or_default()
                })
                .collect();
            out.entries.push(ScelEntry {
                word,
                syllables,
                order,
            });
        }
    }

    // 删除表：`DELTBL` 之后是条目数，每条 `u16 字符数 + UTF-16LE`。
    // 标记本身是 UTF-16LE 的 "DELTBL"，一共 12 字节。
    const DELTBL: [u8; 12] = [b'D', 0, b'E', 0, b'L', 0, b'T', 0, b'B', 0, b'L', 0];
    if data.len() >= at + 12 && data[at..at + 12] == DELTBL {
        let mut pos = at + 12;
        let count = r.u16(pos).unwrap_or(0) as usize;
        pos += 2;
        for _ in 0..count {
            let Ok(chars) = r.u16(pos) else { break };
            pos += 2;
            let Ok(word) = r.utf16(pos, chars as usize * 2) else {
                break;
            };
            pos += chars as usize * 2;
            out.deleted.push(word);
        }
    }

    if out.entries.is_empty() {
        return Err(ScelError::Empty);
    }
    Ok(out)
}

// ---------------------------------------------------------------- 多格式读取

/// 一个词库文件读出来的结果。
#[derive(Debug, Default)]
pub struct DictFile {
    /// 文件里自称的名字（细胞词库有标题，文本词库没有）。
    pub title: String,
    pub entries: Vec<ScelEntry>,
}

/// 读任意支持的词库文件。按内容判断，而不是扩展名：
/// 用户经常把一个 `.scel` 存成 `.dat` 或者干脆没有后缀。
///
/// 支持：
/// - 搜狗细胞词库 `.scel`（二进制，见 [`parse`]）
/// - 纯文本：每行「词 + 空白 + 音节…」，音节后可以再跟一个权重（数字）。
///   这是搜狗导出、rime 导出、各家转换工具都能落地的公共子集。
pub fn read_file(path: &std::path::Path) -> Result<DictFile, String> {
    let data = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    if data.len() >= 4 && u32::from_le_bytes([data[0], data[1], data[2], data[3]]) == 0x1540 {
        let dict = parse(&data).map_err(|e| format!("解析 {} 失败：{e}", path.display()))?;
        let title = if dict.title.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            dict.title.clone()
        };
        return Ok(DictFile {
            title,
            entries: dict.entries,
        });
    }
    // 文本：优先 UTF-8，带 BOM 也能吃
    let text = String::from_utf8_lossy(data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&data));
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("---") {
            continue;
        }
        let cols: Vec<&str> = line
            .split(['\t', ' ', ','])
            .filter(|c| !c.is_empty())
            .collect();
        if cols.len() < 2 {
            continue;
        }
        let word = cols[0].to_string();
        let mut syllables: Vec<String> = Vec::new();
        for c in &cols[1..] {
            // 末尾的数字是权重/顺序，不当音节；文本里常见的「词 拼音 权重」三列
            if c.chars().all(|ch| ch.is_ascii_digit()) {
                continue;
            }
            syllables.push(c.trim().to_string());
        }
        if syllables.is_empty() {
            continue;
        }
        // 文本没有独立的排序字段，按行序当顺序：文件里越靠前越优先。
        let order = entries.len().min(u16::MAX as usize) as u16;
        entries.push(ScelEntry {
            word,
            syllables,
            order,
        });
    }
    if entries.is_empty() {
        return Err(format!(
            "{} 里没有识别出词条（既不是细胞词库，也不是「词 + 音节」的文本）",
            path.display()
        ));
    }
    Ok(DictFile {
        title: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        entries,
    })
}

/// 导入统计。`skipped` 的三项分别是：字数不符、非法音节、含字母数字。
#[derive(Debug, Default, Clone, Copy)]
pub struct ImportSummary {
    pub added: usize,
    pub replaced: usize,
    pub skipped: [usize; 3],
}

/// 把词条并进用户词库文件（`词\t音节 音节\t权重` 三列）。
///
/// 过滤规则和手加词一致：音节数必须等于字数、音节必须在音节表里、
/// 词条里不能夹拉丁字母或数字。同一个词以新导入的为准。
pub fn merge_user_words(
    path: &std::path::Path,
    entries: &[ScelEntry],
    table: &crate::syllable::SyllableTable,
) -> Result<ImportSummary, String> {
    let mut lines: Vec<String> = match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .map(str::to_string)
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
    };
    let mut index: std::collections::HashMap<String, usize> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| (l.split('\t').next().unwrap_or("").trim().to_string(), i))
        .collect();

    let mut sum = ImportSummary::default();
    for entry in entries {
        let chars = entry.word.chars().count();
        if chars == 0 || entry.syllables.len() != chars {
            sum.skipped[0] += 1;
            continue;
        }
        if !entry.word.chars().all(|c| !c.is_ascii()) {
            sum.skipped[2] += 1;
            continue;
        }
        if !entry
            .syllables
            .iter()
            .all(|s| !s.is_empty() && table.lookup(s).is_some())
        {
            sum.skipped[1] += 1;
            continue;
        }
        let line = entry.to_line();
        match index.get(&entry.word) {
            Some(&at) if at < lines.len() => {
                lines[at] = line;
                sum.replaced += 1;
            }
            _ => {
                index.insert(entry.word.clone(), lines.len());
                lines.push(line);
                sum.added += 1;
            }
        }
    }
    if sum.added == 0 && sum.replaced == 0 {
        return Err("没有可导入的词条（全部被过滤或本来就是这些词）".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    }
    let mut text = String::from(
        "# DLZ-SRF 用户词库：srf dict add / rm / import-scel 维护，引擎每次启动都会叠在主词库上\n",
    );
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(path, text).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按格式拼一个最小词库：两种布局都用 0x44，词表从 0x2628 开始。
    fn sample() -> Vec<u8> {
        let mut data = vec![0u8; 0x2628];
        data[0..4].copy_from_slice(&0x1540u32.to_le_bytes());
        data[4] = 0x44;
        // 两条记录：一条两词、一条一词
        data[0x120..0x124].copy_from_slice(&2u32.to_le_bytes());
        data[0x124..0x128].copy_from_slice(&3u32.to_le_bytes());
        // 标题
        put_str(&mut data, 0x130, "测试词库");
        // 拼音表：先写条数，再写两个音节
        let mut py = 2u32.to_le_bytes().to_vec();
        for (idx, text) in [(1u16, "suan"), (2u16, "li")] {
            py.extend_from_slice(&idx.to_le_bytes());
            py.extend_from_slice(&((text.encode_utf16().count() * 2) as u16).to_le_bytes());
            for u in text.encode_utf16() {
                py.extend_from_slice(&u.to_le_bytes());
            }
        }
        data[0x1540..0x1540 + py.len()].copy_from_slice(&py);

        let mut at = 0x2628usize;
        // 记录 1：词数 2，拼音索引 [1,2]
        push(&mut data, at, &2u16.to_le_bytes());
        push(&mut data, at + 2, &4u16.to_le_bytes());
        push(&mut data, at + 4, &1u16.to_le_bytes());
        push(&mut data, at + 6, &2u16.to_le_bytes());
        at += 8;
        for (word, order) in [("算力", 0u16), ("算例", 7u16)] {
            let w: Vec<u8> = word.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            push(&mut data, at, &(w.len() as u16).to_le_bytes());
            at += 2;
            push(&mut data, at, &w);
            at += w.len();
            push(&mut data, at, &6u16.to_le_bytes()); // info_len
            at += 2;
            push(&mut data, at, &order.to_le_bytes());
            at += 6;
        }
        // 记录 2：词数 1，拼音索引 [2]
        push(&mut data, at, &1u16.to_le_bytes());
        push(&mut data, at + 2, &2u16.to_le_bytes());
        push(&mut data, at + 4, &2u16.to_le_bytes());
        at += 6;
        let w: Vec<u8> = "里".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        push(&mut data, at, &(w.len() as u16).to_le_bytes());
        at += 2;
        push(&mut data, at, &w);
        at += w.len();
        push(&mut data, at, &6u16.to_le_bytes());
        at += 2;
        push(&mut data, at, &9u16.to_le_bytes());
        data.truncate(at.max(0x2628) + 6);
        data
    }

    /// 往向量里写，短了就扩。用绝对偏移，拼样例时不用一路带着游标。
    fn push(data: &mut Vec<u8>, at: usize, bytes: &[u8]) {
        if data.len() < at + bytes.len() {
            data.resize(at + bytes.len(), 0);
        }
        data[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn put_str(data: &mut Vec<u8>, at: usize, text: &str) {
        let raw: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        push(data, at, &raw);
        push(data, at + raw.len(), &[0, 0]);
    }

    #[test]
    fn reads_words_and_syllables() {
        let d = parse(&sample()).expect("应能解析");
        assert_eq!(d.title, "测试词库");
        assert_eq!(d.entries.len(), 3);
        assert_eq!(d.entries[0].word, "算力");
        assert_eq!(d.entries[0].syllables, vec!["suan", "li"]);
        assert_eq!(d.entries[1].word, "算例");
        assert_eq!(d.entries[2].word, "里");
        assert_eq!(d.entries[2].syllables, vec!["li"]);
    }

    #[test]
    fn order_maps_to_a_decaying_weight() {
        let d = parse(&sample()).expect("应能解析");
        let first = d.entries[0].weight();
        let later = d.entries[1].weight();
        assert!(first > later, "{first} 应大于 {later}");
        assert!(later >= 20.0);
        assert_eq!(d.entries[0].to_line(), "算力\tsuan li\t600");
    }

    #[test]
    fn rejects_a_foreign_file() {
        assert!(matches!(parse(b"not a dict"), Err(ScelError::TooShort)));
        let mut junk = vec![0u8; 0x2000];
        assert!(matches!(parse(&junk), Err(ScelError::BadMagic(0))));
        junk[0..4].copy_from_slice(&0x1540u32.to_le_bytes());
        junk[4] = 0x99;
        assert!(matches!(parse(&junk), Err(ScelError::UnknownLayout(0x99))));
    }
}
