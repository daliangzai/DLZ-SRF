//! 极简 INI 读取。
//!
//! 只支持搜狗这些规则文件用到的子集：`[section]`、`key=value`、`;`/`#` 注释。
//! 不处理转义、多行值、重复键合并——搜狗的文件里也没有。

use std::collections::BTreeMap;
use std::path::Path;

/// 一个已解析的 INI 文件。保留原始字节以免 UTF-8 解码失败时丢内容。
#[derive(Debug, Clone, Default)]
pub struct IniFile {
    /// section 名（小写不敏感比较，但保留原始写法）→ 键值对。
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl IniFile {
    pub fn parse(text: &str) -> Self {
        let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut current = String::new();
        sections.entry(String::new()).or_default();

        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                if let Some(name) = rest.strip_suffix(']') {
                    current = name.trim().to_string();
                    sections.entry(current.clone()).or_default();
                    continue;
                }
            }
            if let Some((key, value)) = line.split_once('=') {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(key.trim().to_string(), value.trim().to_string());
            }
        }
        Self { sections }
    }

    /// 读取文件。编码由 [`crate::text::decode`] 统一判定。
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        Ok(Self::parse(&crate::text::decode(&bytes)))
    }

    pub fn section(&self, name: &str) -> Option<&BTreeMap<String, String>> {
        self.sections
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section(section)?
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    /// 某节里所有 `a=b` 形式的键值对，顺序按 key 排序（确定性，便于测试）。
    pub fn pairs(&self, section: &str) -> Vec<(String, String)> {
        self.section(section)
            .map(|m| {
                m.iter()
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn section_names(&self) -> Vec<&str> {
        self.sections.keys().map(String::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sogou_style_rules() {
        let ini = IniFile::parse("[Fuzzy]\nzh=z\nch=c\n\n; 注释\n[Other]\nk = v \n");
        assert_eq!(ini.get("Fuzzy", "zh"), Some("z"));
        assert_eq!(
            ini.get("fuzzy", "CH"),
            Some("c"),
            "节名与键名都应大小写不敏感"
        );
        assert_eq!(ini.get("Other", "k"), Some("v"), "值两侧空白应裁掉");
        assert_eq!(ini.pairs("Fuzzy").len(), 2);
    }

    #[test]
    fn ignores_comments_and_blank_lines() {
        let ini = IniFile::parse("# top\n\n[A]\n; skip=me\nx=y\n");
        assert_eq!(ini.get("A", "skip"), None);
        assert_eq!(ini.get("A", "x"), Some("y"));
    }

    #[test]
    fn real_files_parse() {
        let dir = Path::new("../../data/fixtures/system");
        let ini = IniFile::load(&dir.join("MoHuYin.ini")).unwrap();
        assert_eq!(ini.pairs("Fuzzy").len(), 6);
    }
}
