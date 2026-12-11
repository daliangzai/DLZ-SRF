//! 搜狗输入法本地数据的解析。
//!
//! 全部是只读逆向，不修改安装目录里的任何文件。数据来源固定为 13.10.0.8469 的快照
//! （见 `data/fixtures/`），新版搜狗不在支持范围内——格式漂移时解析器会报错而不是猜。

pub mod container;
pub mod gram;
pub mod ini;
pub mod punct;
pub mod text;

pub use container::{ContainerKind, SogouContainer};
pub use ini::IniFile;
pub use punct::PunctuationTable;

use std::path::Path;

/// 从搜狗安装目录一次性读出所有纯文本规则。
///
/// 这些文件要么明文，要么是简单的双字母十六进制混淆，解析成本极低但决定了打字的"手感细节"：
/// 模糊音、纠错、标点映射。搜狗把这三个放在安装目录而不是用户目录，所以升级会被覆盖。
#[derive(Debug, Clone, Default)]
pub struct SogouTextRules {
    /// 模糊音规则 `(展开形, 压缩形)`，来自 `MoHuYin.ini`。
    pub fuzzy: Vec<(String, String)>,
    /// 智能纠错规则，来自 `Correction.ini`。
    pub correction: Vec<(String, String)>,
}

impl SogouTextRules {
    /// 读取 `MoHuYin.ini` 与 `Correction.ini`。文件缺失时返回空规则而不是报错——
    /// 用户可能只想用标点表。
    pub fn load(dir: &Path) -> Self {
        let fuzzy = load_rule_file(&dir.join("MoHuYin.ini"), "Fuzzy");
        let correction = load_rule_file(&dir.join("Correction.ini"), "Correction");
        Self { fuzzy, correction }
    }
}

fn load_rule_file(path: &Path, section: &str) -> Vec<(String, String)> {
    let Some(ini) = IniFile::load(path).ok() else {
        tracing::debug!(path = %path.display(), "规则文件不存在，跳过");
        return Vec::new();
    };
    ini.pairs(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> &'static Path {
        Path::new("../../data/fixtures/system")
    }

    #[test]
    fn reads_fuzzy_rules_from_sogou() {
        let rules = SogouTextRules::load(fixtures());
        assert!(
            rules.fuzzy.contains(&("zh".to_string(), "z".to_string())),
            "本机 MoHuYin.ini 的首条规则是 zh=z，实际 {:?}",
            rules.fuzzy
        );
        assert!(rules.fuzzy.contains(&("eng".to_string(), "en".to_string())));
    }

    #[test]
    fn reads_correction_rules_from_sogou() {
        let rules = SogouTextRules::load(fixtures());
        assert!(
            rules
                .correction
                .contains(&("gn".to_string(), "ng".to_string()))
        );
        assert!(
            rules
                .correction
                .contains(&("iou".to_string(), "iu".to_string()))
        );
        assert_eq!(rules.correction.len(), 5);
    }

    #[test]
    fn missing_files_give_empty_rules() {
        let rules = SogouTextRules::load(Path::new("/nonexistent-dir"));
        assert!(rules.fuzzy.is_empty());
        assert!(rules.correction.is_empty());
    }
}
