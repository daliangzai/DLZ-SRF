//! `punctures.ini` 解码：半角/全角标点映射表。
//!
//! 搜狗把这个文件"轻度混淆"了一下：每个字节写成两个 `a`–`p` 的字母（`a`=0，`p`=15），
//! 拼起来就是原始字节流，再按 UTF-16LE 解读。所以它不是加密，只是不想让人一眼看懂。
//!
//! 结构（13.10.0.8469 实测）：
//!
//! ```text
//! [version]
//! main=1
//! sub=20070516
//! [<键的混淆编码>]          ; 段名本身也是编码后的键字符
//! Name=<混淆编码>            ; 人类可读名，如 "shift + 1"
//! ChHalf=<混淆编码>          ; 中文输入法半角状态下的输出
//! ChFull=<混淆编码>          ; 全角状态下的输出
//! ```
//!
//! 每个值解码后是「字符 + `U+0000` 终止符 + 一个多余字节」，多余字节是校验/长度残留，
//! 按第一个 `U+0000` 截断即可。

use std::collections::BTreeMap;
use std::path::Path;

/// 一条标点映射。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PunctEntry {
    /// 触发键（解码后的段名），通常是 ASCII 字符。
    pub key: char,
    /// 人类可读名，如 `shift + 1`。
    pub name: String,
    /// 半角输出。
    pub half: String,
    /// 全角输出。
    pub full: String,
}

/// 整张标点表，按触发键索引。
#[derive(Debug, Clone, Default)]
pub struct PunctuationTable {
    entries: BTreeMap<char, PunctEntry>,
}

impl PunctuationTable {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: char) -> Option<&PunctEntry> {
        self.entries.get(&key)
    }

    /// 按全角/半角状态查输出。
    pub fn output(&self, key: char, full_width: bool) -> Option<&str> {
        let e = self.entries.get(&key)?;
        let s = if full_width { &e.full } else { &e.half };
        if s.is_empty() { None } else { Some(s.as_str()) }
    }

    pub fn iter(&self) -> impl Iterator<Item = &PunctEntry> {
        self.entries.values()
    }

    pub fn load(path: &Path) -> Result<Self, PunctError> {
        let bytes = std::fs::read(path).map_err(|source| PunctError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&crate::text::decode(&bytes))
    }

    pub fn parse(text: &str) -> Result<Self, PunctError> {
        let mut entries = BTreeMap::new();
        let mut current: Option<char> = None;
        let mut pending: Option<(String, String, String)> = None;

        let flush = |current: &mut Option<char>,
                     pending: &mut Option<(String, String, String)>,
                     entries: &mut BTreeMap<char, PunctEntry>|
         -> Result<(), PunctError> {
            if let (Some(key), Some((name, half, full))) = (current.take(), pending.take()) {
                entries.insert(
                    key,
                    PunctEntry {
                        key,
                        name,
                        half,
                        full,
                    },
                );
            }
            Ok(())
        };

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                flush(&mut current, &mut pending, &mut entries)?;
                let Some(body) = rest.strip_suffix(']') else {
                    continue;
                };
                // `[version]` 之类是明文的元数据段：字母超出 a–p 就说明不是混淆编码
                let is_letters = body.chars().all(|c| matches!(c, 'a'..='p' | 'A'..='P'));
                if is_letters && body.len() >= 4 && body.len() % 2 == 0 {
                    if let Ok(bytes) = decode_letters(body) {
                        current = first_char_of_utf16(&bytes);
                    }
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if current.is_none() {
                continue;
            }
            let Ok(value_bytes) = decode_letters(value.trim()) else {
                continue;
            };
            let Some(decoded) = first_string_of_utf16(&value_bytes) else {
                continue;
            };
            let slot = pending.get_or_insert_with(Default::default);
            match key.trim() {
                "Name" => slot.0 = decoded,
                "ChHalf" => slot.1 = decoded,
                "ChFull" => slot.2 = decoded,
                _ => {}
            }
        }
        flush(&mut current, &mut pending, &mut entries)?;
        Ok(Self { entries })
    }
}

/// 两个 `a`–`p` 字母 → 一个字节。`a`=0，`p`=15，高位在前。
fn decode_letters(s: &str) -> Result<Vec<u8>, PunctError> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return Err(PunctError::Encoding(format!("长度为奇数: `{s}`")));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let mut chars = s.chars();
    while let (Some(hi), Some(lo)) = (chars.next(), chars.next()) {
        let nibble = |c: char| -> Result<u8, PunctError> {
            match c {
                'a'..='p' => Ok(c as u8 - b'a'),
                'A'..='P' => Ok(c as u8 - b'A'),
                _ => Err(PunctError::Encoding(format!("非法字符 `{c}`"))),
            }
        };
        out.push(nibble(hi)? << 4 | nibble(lo)?);
    }
    Ok(out)
}

/// 解码后的字节按 UTF-16LE 读出第一个字符串，遇 `U+0000` 截断。
fn first_string_of_utf16(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    if units.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&units))
}

fn first_char_of_utf16(bytes: &[u8]) -> Option<char> {
    first_string_of_utf16(bytes)?.chars().next()
}

#[derive(Debug, thiserror::Error)]
pub enum PunctError {
    #[error("读取 {path}: {source}")]
    Read {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("标点表编码错误: {0}")]
    Encoding(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_letter_hex() {
        assert_eq!(decode_letters("aa").unwrap(), vec![0x00]);
        assert_eq!(decode_letters("hd").unwrap(), vec![0x73]);
        assert_eq!(decode_letters("cl").unwrap(), vec![0x2B]);
        assert!(decode_letters("zz").is_err());
        assert!(decode_letters("a").is_err());
    }

    #[test]
    fn decodes_utf16_string() {
        // 把 "shift + 1" 按真实编码方式生成，再解回来
        let mut bytes = Vec::new();
        for unit in "shift + 1".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0x00, 0x00, 0x3E]); // 真实的尾部残留字节
        let encoded: String = bytes
            .iter()
            .flat_map(|b| [(b'a' + (b >> 4)) as char, (b'a' + (b & 0x0F)) as char])
            .collect();
        let decoded = decode_letters(&encoded).unwrap();
        assert_eq!(
            first_string_of_utf16(&decoded).as_deref(),
            Some("shift + 1")
        );
    }

    #[test]
    fn parses_real_file() {
        let path = Path::new("../../data/fixtures/system/punctures.ini");
        let table = PunctuationTable::load(path).unwrap();
        assert!(table.len() > 30, "实际解出 {} 条", table.len());

        // 实测：反引号键输出间隔号（搜狗中文状态下的行为）
        let backtick = table.get('`').expect("应有反引号条目");
        assert_eq!(backtick.name, "`");
        assert_eq!(backtick.half, "·");
        assert_eq!(backtick.full, "·");

        // shift+1 → 全角感叹号（半角与全角都是，实测如此）
        let one = table.get('!').expect("应有感叹号条目");
        assert_eq!(one.name, "shift + 1");
        assert_eq!(one.half, "！");

        // shift+2 → @ / ＠，半角全角有区别
        let at = table.get('@').unwrap();
        assert_eq!(at.name, "shift + 2");
        assert_eq!(at.half, "@");
        assert_eq!(at.full, "＠");

        // shift+` → ~ / ～
        let tilde = table.get('~').unwrap();
        assert_eq!(tilde.name, "shift + `");
        assert_eq!(tilde.half, "~");
        assert_eq!(tilde.full, "～");
    }

    #[test]
    fn full_width_lookup() {
        let table =
            PunctuationTable::load(Path::new("../../data/fixtures/system/punctures.ini")).unwrap();
        assert_eq!(table.output('@', false), Some("@"));
        assert_eq!(table.output('@', true), Some("＠"));
        assert_eq!(table.output('~', true), Some("～"));
        assert_eq!(
            table.output('\u{4E00}', false),
            None,
            "未定义的键不应给出输出"
        );
    }
}
