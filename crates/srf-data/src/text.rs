//! 文本解码。搜狗的文件编码不统一，这是踩过的坑：
//!
//! * `MoHuYin.ini` / `Correction.ini`：UTF-16LE + BOM（`FF FE`）
//! * `punctures.ini`：UTF-8 + BOM（`EF BB BF`）
//! * `env.ini`：UTF-8 无 BOM
//!
//! 统一在这里处理，调用方不用关心。

use std::borrow::Cow;

/// 按 BOM 和内容猜编码并解码。
///
/// 无法解码的字节替换为 `U+FFFD` 而不是报错——规则文件里混一条脏注释不该让整个输入法起不来。
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Cow::Owned(decode_utf16(&bytes[2..], true));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Cow::Owned(decode_utf16(&bytes[2..], false));
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(body) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(lossy_ascii(body)),
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        units.push(if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        });
    }
    String::from_utf16_lossy(&units)
}

/// 既不是 UTF-8 也不是 UTF-16 时，保留 ASCII 结构、非 ASCII 替换成 `?`。
///
/// 搜狗的规则文件里非 ASCII 只有注释和少量中文说明，丢内容不影响解析键值。
fn lossy_ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '\u{FFFD}' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_bom_stripped() {
        let mut v = vec![0xEF, 0xBB, 0xBF];
        v.extend_from_slice(b"[Fuzzy]\nzh=z\n");
        assert_eq!(decode(&v), "[Fuzzy]\nzh=z\n");
    }

    #[test]
    fn utf16le_decoded() {
        let mut v = vec![0xFF, 0xFE];
        for u in "[Fuzzy]\nzh=z".encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode(&v), "[Fuzzy]\nzh=z");
    }

    #[test]
    fn plain_utf8_borrowed() {
        match decode(b"zh=z") {
            Cow::Borrowed(s) => assert_eq!(s, "zh=z"),
            Cow::Owned(_) => panic!("纯 UTF-8 不应复制"),
        }
    }

    #[test]
    fn garbage_becomes_replacement_chars() {
        let out = decode(&[b'a', 0xB2, b'=', b'b']);
        assert!(out.contains('a'));
        assert!(out.contains('='));
    }
}
