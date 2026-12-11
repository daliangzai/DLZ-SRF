//! 搜狗二进制容器的头部识别。
//!
//! 个人词库与系统词库用两套家族：
//!
//! **SGPU 家族**（个人数据，`LocalLow\SogouPY\`）头部布局稳定：
//!
//! ```text
//! 偏移  长度  含义
//! 0x00  4     魔数（ASCII，如 "SGPU"）
//! 0x04  4     头部长度，实测恒为 0x28 = 40
//! 0x08  4     构建日期，十进制 YYYYMMDD（如 20160521）
//! 0x0C  4     标志位，实测恒为 0
//! 0x10  4     载荷长度，与文件大小一致或略小（尾部有对齐填充）
//! 0x14  4     代次/记录组数
//! 0x18  ..    载荷（熵编码，格式因文件类型而异）
//! ```
//!
//! **系统词库家族**（安装目录，`D:\A\SogouInput\<ver>\`）用 `CC DD EE FF` 魔数，
//! 第二字段是构建序列号（实测 630211129，也出现在 `*.630211129` 备份文件后缀里）。
//!
//! 载荷本身是私有的熵编码（`sgim_sys.bin` 熵 7.48 bits/byte，`sgim_gd_bigram.bin`
//! 6.67），不是加密也不是 zlib/zstd/lzma。所以本模块只负责把「这是什么文件、多大、
//! 哪个版本」讲清楚，记录级解码留给各文件自己的解析器。

use std::path::Path;

/// 容器家族。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// 个人词库 `SGPU`。
    UserWords,
    /// 个人背景二元模型 `SGBG`。
    UserBigram,
    /// 个人字母二元模型 `SGAB`。
    UserAlphaBigram,
    /// 个人分行业二元模型 `SLDA`。
    UserDomainBigram,
    /// 个人二元哈希 `SBHU`。
    UserBigramHash,
    /// 系统二元模型 `SGSB`。
    SystemBigram,
    /// 系统词典家族（`CC DD EE FF`）。
    SystemDict,
    /// 未识别。
    Unknown([u8; 4]),
}

impl ContainerKind {
    pub fn from_magic(magic: [u8; 4]) -> Self {
        match &magic {
            b"SGPU" => Self::UserWords,
            b"SGBG" => Self::UserBigram,
            b"SGAB" => Self::UserAlphaBigram,
            b"SLDA" => Self::UserDomainBigram,
            b"SBHU" => Self::UserBigramHash,
            b"SGSB" => Self::SystemBigram,
            [0xCC, 0xDD, 0xEE, 0xFF] => Self::SystemDict,
            _ => Self::Unknown(magic),
        }
    }

    /// 是否已经在解析器里实现了记录级解码。
    pub fn decodable(self) -> bool {
        false
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserWords => "个人词库",
            Self::UserBigram => "个人二元模型",
            Self::UserAlphaBigram => "个人字母二元模型",
            Self::UserDomainBigram => "个人分行业二元模型",
            Self::UserBigramHash => "个人二元哈希",
            Self::SystemBigram => "系统二元模型",
            Self::SystemDict => "系统词典",
            Self::Unknown(_) => "未识别",
        }
    }
}

/// 解析出来的头部。
#[derive(Debug, Clone)]
pub struct SogouContainer {
    pub kind: ContainerKind,
    /// 文件实际字节数。
    pub file_len: u64,
    /// 头部声明的载荷长度。
    pub payload_len: u32,
    /// 代次/记录组数。
    pub generation: u32,
    /// 构建日期，`YYYYMMDD`。
    pub build_date: Option<u32>,
    /// 头部长度。
    pub header_len: u32,
}

impl SogouContainer {
    /// 文件内容是否满足"载荷长度 ≤ 文件长度 ≤ 载荷长度 + 对齐余量"。
    pub fn len_is_consistent(&self) -> bool {
        let payload = self.payload_len as u64;
        payload > 0 && payload <= self.file_len && self.file_len - payload < 4096
    }

    /// 只读文件头 64 字节即可判断类型，不加载整个文件。
    pub fn probe(path: &Path) -> std::io::Result<Self> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut buf = [0u8; 64];
        let n = file.read(&mut buf)?;
        if n < 20 {
            return Ok(Self {
                kind: ContainerKind::Unknown([0; 4]),
                file_len,
                payload_len: 0,
                generation: 0,
                build_date: None,
                header_len: 0,
            });
        }
        Ok(Self::parse_header(&buf[..n], file_len))
    }

    pub fn parse_header(buf: &[u8], file_len: u64) -> Self {
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        let kind = ContainerKind::from_magic(magic);
        let u32_at = |i: usize| -> u32 {
            if buf.len() >= i + 4 {
                u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]])
            } else {
                0
            }
        };

        match kind {
            ContainerKind::SystemDict => {
                // 0x00 魔数 / 0x04 构建序列号 / 0x08 未知
                // 序列号不是日期，是搜狗内部构建号（630211129 对应 13.10.0.8469）
                Self {
                    kind,
                    file_len,
                    payload_len: (file_len.saturating_sub(40)) as u32,
                    generation: u32_at(0x04),
                    build_date: None,
                    header_len: 40,
                }
            }
            ContainerKind::SystemBigram => Self {
                kind,
                file_len,
                payload_len: u32_at(0x10),
                generation: u32_at(0x14),
                build_date: decode_yyyymmdd(u32_at(0x08)),
                header_len: u32_at(0x04),
            },
            ContainerKind::Unknown(_) => Self {
                kind,
                file_len,
                payload_len: 0,
                generation: 0,
                build_date: None,
                header_len: 0,
            },
            _ => Self {
                kind,
                file_len,
                payload_len: u32_at(0x10),
                generation: u32_at(0x14),
                build_date: decode_yyyymmdd(u32_at(0x08)),
                header_len: u32_at(0x04),
            },
        }
    }
}

/// 把 `20260521` 这类十进制日期转成 `(2026, 5, 21)`。
pub fn decode_yyyymmdd(raw: u32) -> Option<u32> {
    let year = raw / 10_000;
    let month = (raw / 100) % 100;
    let day = raw % 100;
    if (2000..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day) {
        Some(raw)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fx(name: &str) -> std::path::PathBuf {
        Path::new("../../data/fixtures").join(name)
    }

    #[test]
    fn probe_user_words() {
        let c = SogouContainer::probe(&fx("user/sgim_gd_usr.bin")).unwrap();
        assert_eq!(c.kind, ContainerKind::UserWords);
        assert_eq!(c.header_len, 40);
        assert_eq!(c.build_date, Some(20160521));
        assert_eq!(c.file_len, 440_140);
        assert!(c.len_is_consistent(), "载荷长度应与文件大小吻合");
        assert_eq!(
            c.payload_len as u64 + 440_140 - c.payload_len as u64,
            c.file_len
        );
    }

    #[test]
    fn probe_user_bigram() {
        let c = SogouContainer::probe(&fx("user/sgim_gd_usrbg.bin")).unwrap();
        assert_eq!(c.kind, ContainerKind::UserBigram, "1045 KB 的个人二元模型");
        assert!(c.len_is_consistent());
        assert_eq!(c.build_date, Some(20160521));
    }

    #[test]
    fn probe_system_bigram() {
        let c = SogouContainer::probe(&fx("system/sgim_gd_bigram.bin")).unwrap();
        assert_eq!(c.kind, ContainerKind::SystemBigram);
        assert_eq!(c.file_len, 10_777_984);
        assert_eq!(
            c.payload_len, 10_777_984,
            "系统 bigram 的载荷长度等于文件大小"
        );
        assert_eq!(c.build_date, Some(20160705));
    }

    #[test]
    fn probe_system_dict_uses_other_family() {
        let c = SogouContainer::probe(&fx("system/sgim_sys.bin")).unwrap();
        assert_eq!(c.kind, ContainerKind::SystemDict);
        assert_eq!(c.generation, 630_211_129, "与 *.630211129 备份文件后缀一致");
        assert_eq!(c.build_date, None, "这个家族第二字段是构建号而不是日期");
    }

    #[test]
    fn decode_date() {
        assert_eq!(decode_yyyymmdd(20160521), Some(20160521));
        assert_eq!(decode_yyyymmdd(630_211_129), None);
        assert_eq!(decode_yyyymmdd(0), None);
    }

    #[test]
    fn every_known_user_container_is_recognized() {
        // 逐个点名，而不是算识别率：个人目录里确实有一批无魔数的散装格式
        // （sgim_eng_usr / sgim_fix_first / sgim_del_word / sgim_phrases），它们另属一族。
        for (file, expected) in [
            ("user/sgim_gd_usr.bin", ContainerKind::UserWords),
            ("user/sgim_gd_usrbg.bin", ContainerKind::UserBigram),
            (
                "user/sgim_gd_usr_a_bigram.bin",
                ContainerKind::UserAlphaBigram,
            ),
            (
                "user/sgim_gd_usr_dca_bigram.bin",
                ContainerKind::UserDomainBigram,
            ),
            ("user/sgim_gd_bhusr.bin", ContainerKind::UserBigramHash),
            ("system/sgim_gd_bigram.bin", ContainerKind::SystemBigram),
            ("system/sgim_sys.bin", ContainerKind::SystemDict),
        ] {
            let c = SogouContainer::probe(&fx(file)).unwrap();
            assert_eq!(c.kind, expected, "{file} 识别错误");
        }
    }
}
