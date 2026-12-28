//! 导入词库管理：每本导入词库独立放在 `<user_dir>\dicts\<id>\` 下。
//!
//! ```text
//! <user_dir>/
//!   dicts/
//!     rime-ice/
//!       dict.txt      # 引擎 KVD 文本（词\t音节 音节\t权重）
//!       meta.toml     # 名称、来源、启用状态、词条数、更新时间
//!     <另一个词库>/
//!       dict.txt
//!       meta.toml
//!       original.scel # 可选：导入时的原始文件，供「导出原文件」用
//! ```
//!
//! 启用/禁用只改 `meta.toml` 的 `enabled`，引擎重启时按启用状态逐本加载；
//! 删除就是删掉整个词库目录；导出复制一份 `dict.txt`（或原始文件），不动库本身。

use crate::lexicon::Lexicon;
use crate::syllable::SyllableTable;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 用户词库目录下存放导入词库的子目录名。
pub const DICTS_DIR: &str = "dicts";
/// 每本导入词库的 KVD 文本文件名。
pub const DICT_FILE: &str = "dict.txt";
/// 每本导入词库的元数据文件名。
pub const META_FILE: &str = "meta.toml";
/// 雾凇拼音词库的固定 id。
pub const RIME_ICE_ID: &str = "rime-ice";
/// 雾凇拼音词库的显示名。
pub const RIME_ICE_NAME: &str = "雾凇拼音 rime-ice";
/// 雾凇拼音词库的来源地址。
pub const RIME_ICE_SOURCE: &str = "https://github.com/iDvel/rime-ice";

/// 一本导入词库的元数据，序列化成词库目录下的 `meta.toml`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LibraryMeta {
    /// 目录名，也是 `srf dict enable/disable/remove/export` 用的 id。
    pub id: String,
    /// 界面上显示的名字。
    pub name: String,
    /// `rime-ice` / `scel` / `text` / `bdict` / `thuocl` / `english`。
    pub kind: String,
    /// 来源：本地文件路径或仓库地址。
    pub source: String,
    /// 最后导入/更新时间（本地时间，`YYYY-MM-DD HH:MM`）。
    pub updated_at: String,
    /// 词条数。
    pub entries: usize,
    /// 引擎加载时是否启用。
    pub enabled: bool,
    /// 加载时的权重缩放；1.0 表示原样。
    pub weight_scale: f32,
    /// rime-ice 的来源 commit（其余词库为空）。
    pub commit: String,
    /// 词库目录里保存的原始文件名（没有原文件时为空）。
    pub raw_file: String,
    /// 备注（例如 rime-ice 用了哪几份 cn_dicts）。
    pub note: String,
}

impl Default for LibraryMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: "text".into(),
            source: String::new(),
            updated_at: String::new(),
            entries: 0,
            enabled: true,
            weight_scale: 1.0,
            commit: String::new(),
            raw_file: String::new(),
            note: String::new(),
        }
    }
}

impl LibraryMeta {
    /// 词库类型的中文标签。
    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "rime-ice" => "雾凇拼音",
            "scel" => "细胞词库",
            "kvd" => "KVD 文本",
            "bdict" => "百度词库",
            "thuocl" => "THUOCL 词库",
            "english" => "英文词库",
            _ => "文本词库",
        }
    }

    /// 是否支持「手动更新」（目前只有 rime-ice）。
    pub fn updatable(&self) -> bool {
        self.kind == "rime-ice"
    }

    /// 界面/列表用的一行摘要。
    pub fn detail(&self) -> String {
        let mut parts = vec![
            format!("{} 条", fmt_thousands(self.entries)),
            self.kind_label().to_string(),
        ];
        if !self.updated_at.is_empty() {
            parts.push(format!(
                "{}于 {}",
                if self.updatable() { "更新" } else { "导入" },
                self.updated_at
            ));
        }
        if !self.commit.is_empty() {
            let short: String = self.commit.chars().take(8).collect();
            parts.push(short);
        }
        if let Some(name) = Path::new(&self.source).file_name().and_then(|n| n.to_str())
            && self.source.len() < 260
            && !self.source.starts_with("http")
            && self.kind != "rime-ice"
        {
            parts.push(name.to_string());
        }
        parts.join(" · ")
    }
}

/// 索引目录：`<user_dir>\dicts`。
pub fn dicts_dir(user_dir: &Path) -> PathBuf {
    user_dir.join(DICTS_DIR)
}

/// 某本词库的目录：`<user_dir>\dicts\<id>`。
pub fn library_dir(user_dir: &Path, id: &str) -> PathBuf {
    dicts_dir(user_dir).join(id)
}

/// 某本词库的 KVD 路径。
pub fn dict_path(user_dir: &Path, id: &str) -> PathBuf {
    library_dir(user_dir, id).join(DICT_FILE)
}

/// 某本词库的元数据路径。
pub fn meta_path(user_dir: &Path, id: &str) -> PathBuf {
    library_dir(user_dir, id).join(META_FILE)
}

/// id 必须是单层目录名，不能带路径分隔符或 `..`。
pub fn is_valid_id(id: &str) -> bool {
    !id.trim().is_empty()
        && id != "."
        && id != ".."
        && id.len() <= 120
        && !id.contains(['/', '\\', ':', '\0'])
        && !id.starts_with('.')
}

/// 名字 → 目录 id：保留字母数字（含中文）与 `-` `_`，其余换成 `-`。
/// 全被过滤掉时回退到内容哈希，保证永远拿得到合法目录名。
pub fn slug_id(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if (ch.is_whitespace() || ch == '.') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed: String = out.trim_matches(['-', '_', '.']).chars().take(48).collect();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '.' || c == '-') {
        format!("lib-{:08x}", fnv1a(name.as_bytes()))
    } else {
        trimmed
    }
}

fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 给新导入的词库挑一个可用 id：同名同类型的目录已存在就沿用它（等同更新），
/// 同名但不同类型的目录已存在就追加 `-2`、`-3`…，不覆盖别的词库。
fn choose_id(user_dir: &Path, base: &str, kind: &str, source: &Path) -> String {
    let source = source.display().to_string();
    let mut candidate = base.to_string();
    if candidate == RIME_ICE_ID && kind != "rime-ice" {
        candidate.push_str("-lib");
    }
    let mut n = 1usize;
    loop {
        let dir = library_dir(user_dir, &candidate);
        if !dir.exists() {
            return candidate;
        }
        match read_meta(user_dir, &candidate) {
            // 同一个来源文件重复导入：更新原来那本，保留启用状态与权重缩放。
            // 只是同名但来自别处的文件要新建一本，不能互相覆盖。
            Ok(meta) if meta.kind == kind && meta.source == source => return candidate,
            _ if n == 1 => {
                candidate = format!("{base}-2");
                n = 2;
            }
            _ => {
                candidate = format!("{base}-{}", n + 1);
                n += 1;
            }
        }
    }
}

/// 本地时间 `YYYY-MM-DD HH:MM`。用 Win32 `GetLocalTime`，不引入时间库。
pub fn now_string() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(st: *mut SystemTime);
        }
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        unsafe { GetLocalTime(&mut st) };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.year, st.month, st.day, st.hour, st.minute
        )
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("unix-{secs}")
    }
}

fn fmt_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    // 每次写用独立的临时文件名：设置窗和命令行可能同时导入同一本词库，
    // 共用固定的 `*.tmp` 会互相覆盖/抢重命名。临时文件先写完再原子替换目标文件。
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = PathBuf::from(tmp);
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入 {} 失败：{e}", tmp.display()));
    }
    // 目标文件偶尔被杀毒/索引器/正在读旧词库的引擎短暂占用，rename 会拒绝访问；
    // 重试几次通常就能过。最终失败时清掉临时文件，旧词库保持原样可用。
    let mut last_err = None;
    for attempt in 0..6u64 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(50 * (attempt + 1)));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(format!(
        "重命名 {} 失败：{}",
        path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

// ---------------------------------------------------------------- 读写元数据

/// 直接读某本词库的 `meta.toml`；目录不存在或文件坏了返回错误。
pub fn read_meta(user_dir: &Path, id: &str) -> Result<LibraryMeta, String> {
    if !is_valid_id(id) {
        return Err(format!("非法词库 id：{id}"));
    }
    let path = meta_path(user_dir, id);
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let mut meta: LibraryMeta =
        toml::from_str(&text).map_err(|e| format!("解析 {} 失败：{e}", path.display()))?;
    // 目录名才是权威 id，避免复制目录后 meta 里还留着旧 id
    meta.id = id.to_string();
    if meta.weight_scale <= 0.0 {
        meta.weight_scale = 1.0;
    }
    Ok(meta)
}

/// 取一本词库的元数据；不存在时报一句人能看懂的错。
pub fn get(user_dir: &Path, id: &str) -> Result<LibraryMeta, String> {
    if !is_valid_id(id) {
        return Err(format!("非法词库 id：{id}"));
    }
    if !meta_path(user_dir, id).is_file() {
        return Err(format!(
            "没有叫「{id}」的导入词库（srf dict libs 查看列表）"
        ));
    }
    read_meta(user_dir, id)
}

/// 保存元数据并写出 `meta.toml`。
pub fn save_meta(user_dir: &Path, meta: &LibraryMeta) -> Result<(), String> {
    if !is_valid_id(&meta.id) {
        return Err(format!("非法词库 id：{}", meta.id));
    }
    let dir = library_dir(user_dir, &meta.id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    let text = toml::to_string_pretty(meta).map_err(|e| format!("序列化 meta 失败：{e}"))?;
    write_atomic(&meta_path(user_dir, &meta.id), &text)
}

/// 写出某本词库的 KVD 文本。
pub fn save_dict(user_dir: &Path, id: &str, kvd: &str) -> Result<(), String> {
    if !is_valid_id(id) {
        return Err(format!("非法词库 id：{id}"));
    }
    write_atomic(&dict_path(user_dir, id), kvd)
}

/// 列出全部导入词库（按 rime-ice 优先、名称排序）。目录里没有 meta 的子目录跳过。
pub fn list(user_dir: &Path) -> Vec<LibraryMeta> {
    let dir = dicts_dir(user_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') || !is_valid_id(&name) {
            continue;
        }
        if let Ok(meta) = read_meta(user_dir, &name) {
            out.push(meta);
        }
    }
    out.sort_by(|a, b| {
        let a_rime = a.kind == "rime-ice";
        let b_rime = b.kind == "rime-ice";
        b_rime
            .cmp(&a_rime)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// 启用/禁用一本词库，返回更新后的元数据。
pub fn set_enabled(user_dir: &Path, id: &str, enabled: bool) -> Result<LibraryMeta, String> {
    let mut meta = get(user_dir, id)?;
    meta.enabled = enabled;
    save_meta(user_dir, &meta)?;
    Ok(meta)
}

/// 删除一本词库目录。只删有 `meta.toml` 的词库目录，不碰其他位置。
pub fn remove(user_dir: &Path, id: &str) -> Result<LibraryMeta, String> {
    let meta = get(user_dir, id)?;
    let dir = library_dir(user_dir, id);
    std::fs::remove_dir_all(&dir).map_err(|e| format!("删除 {} 失败：{e}", dir.display()))?;
    Ok(meta)
}

/// 导出一本词库：默认复制 KVD 文本；`raw` 为真且存有原始文件时复制原始文件。
///
/// `target` 是目录时自动在目录里起名 `<id>.txt`（原始文件保留原扩展名）；
/// 否则按给定路径写。返回实际写出的文件路径。
pub fn export(user_dir: &Path, id: &str, target: &Path, raw: bool) -> Result<PathBuf, String> {
    let meta = get(user_dir, id)?;
    let dir = library_dir(user_dir, id);
    let use_raw = raw && !meta.raw_file.is_empty() && dir.join(&meta.raw_file).is_file();
    let src = if use_raw {
        dir.join(&meta.raw_file)
    } else {
        dir.join(DICT_FILE)
    };
    if !src.is_file() {
        return Err(format!("词库「{id}」的数据文件不存在：{}", src.display()));
    }
    let default_name = if use_raw {
        format!("{id}{}", extension_with_dot(&meta.raw_file))
    } else {
        format!("{id}.txt")
    };
    let dest = if target.is_dir() {
        target.join(default_name)
    } else {
        target.to_path_buf()
    };
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    }
    std::fs::copy(&src, &dest).map_err(|e| format!("导出到 {} 失败：{e}", dest.display()))?;
    Ok(dest)
}

fn extension_with_dot(file: &str) -> String {
    match Path::new(file).extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!(".{ext}"),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------- 导入本地文件

/// 导入本地词库文件的统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// 写进 `dict.txt` 的词条数。
    pub kept: usize,
    /// 跳过：字数与音节数不符。
    pub skipped_len: usize,
    /// 跳过：音节不在音节表里。
    pub skipped_syllable: usize,
    /// 跳过：含字母或数字（打不出来）。
    pub skipped_ascii: usize,
    /// 跳过：同一个词在文件里重复出现。
    pub skipped_duplicate: usize,
}

/// 把本地词库文件（`.scel` 或「词 + 音节」文本）导入成一本独立词库。
///
/// 过滤规则沿用原来并进用户词库时的口径：音节数等于字数、音节合法、
/// 词条不含拉丁字母或数字。原始文件复制到词库目录里留着「导出原文件」用。
pub fn import_file(
    user_dir: &Path,
    table: &SyllableTable,
    path: &Path,
) -> Result<(LibraryMeta, ImportReport), String> {
    let data = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let bdict = data.starts_with(b"biptbdsw");
    if bdict {
        return import_baidu_with_parser(user_dir, table, path, &data);
    }
    if let Some(words) = parse_english_weighted(&data) {
        return import_english_words(user_dir, path, &data, &words);
    }
    let is_scel =
        data.len() >= 4 && u32::from_le_bytes([data[0], data[1], data[2], data[3]]) == 0x1540;
    let thuocl_source = is_thuocl_word_list(&data);
    let dict = if thuocl_source {
        read_thuocl_text(&data, path)?
    } else {
        crate::scel::read_file(path)?
    };
    if thuocl_source {
        return import_thuocl_file(user_dir, path, &data, dict);
    }
    let mut report = ImportReport::default();
    let mut seen = HashSet::new();
    let mut kvd = String::from("# srf-lexicon v1\n");
    for entry in &dict.entries {
        let chars = entry.word.chars().count();
        if chars == 0 || entry.syllables.len() != chars {
            report.skipped_len += 1;
            continue;
        }
        if !entry.word.chars().all(|c| !c.is_ascii()) {
            report.skipped_ascii += 1;
            continue;
        }
        if !entry
            .syllables
            .iter()
            .all(|s| !s.is_empty() && table.lookup(s).is_some())
        {
            report.skipped_syllable += 1;
            continue;
        }
        if !seen.insert(entry.word.clone()) {
            report.skipped_duplicate += 1;
            continue;
        }
        kvd.push_str(&entry.to_line());
        kvd.push('\n');
        report.kept += 1;
    }
    if report.kept == 0 {
        return Err(format!(
            "{} 里没有可导入的词条（字数不符 {} / 非法音节 {} / 含字母数字 {}）",
            path.display(),
            report.skipped_len,
            report.skipped_syllable,
            report.skipped_ascii
        ));
    }

    let kind = if is_scel { "scel" } else { "text" };
    let title = {
        let raw = strip_known_ext(dict.title.trim());
        if raw.is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "导入词库".into())
        } else {
            raw.to_string()
        }
    };
    let id = choose_id(user_dir, &slug_id(&title), kind, path);
    let old = read_meta(user_dir, &id).ok();

    let dir = library_dir(user_dir, &id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    if report.kept > 0 {
        save_dict(user_dir, &id, &kvd)?;
    } else {
        std::fs::write(library_dir(user_dir, &id).join(DICT_FILE), "")
            .map_err(|e| format!("写入空词库失败：{e}"))?;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "dat".into());
    let raw_file = format!("original.{ext}");
    std::fs::copy(path, dir.join(&raw_file))
        .map_err(|e| format!("复制原始文件到 {} 失败：{e}", dir.display()))?;

    let meta = LibraryMeta {
        id: id.clone(),
        name: title,
        kind: kind.into(),
        source: path.display().to_string(),
        updated_at: now_string(),
        entries: report.kept,
        enabled: old.as_ref().map(|m| m.enabled).unwrap_or(true),
        weight_scale: old.as_ref().map(|m| m.weight_scale).unwrap_or(1.0),
        commit: String::new(),
        raw_file,
        note: String::new(),
    };
    save_meta(user_dir, &meta)?;
    Ok((meta, report))
}

/// 英文词表格式：每行 `ASCII 单词<Tab>正整数权重`，允许 # 注释与空行。
/// 只接受纯字母单词，避免把 THUOCL 词频或普通中文文本误识别为英文词库。
pub fn parse_english_weighted(data: &[u8]) -> Option<Vec<(String, u32)>> {
    let text = std::str::from_utf8(data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data)).ok()?;
    let mut words = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (word, weight) = line.split_once('\t')?;
        let weight: u32 = weight.trim().parse().ok()?;
        if word.is_empty() || !word.bytes().all(|c| c.is_ascii_alphabetic()) || weight == 0 {
            return None;
        }
        if seen.insert(word.to_ascii_lowercase()) {
            words.push((word.to_string(), weight));
        }
    }
    (!words.is_empty()).then_some(words)
}

fn import_english_words(
    user_dir: &Path,
    path: &Path,
    data: &[u8],
    words: &[(String, u32)],
) -> Result<(LibraryMeta, ImportReport), String> {
    let title = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "英文词库".into());
    let id = choose_id(user_dir, &slug_id(&title), "english", path);
    let old = read_meta(user_dir, &id).ok();
    let dir = library_dir(user_dir, &id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    let text = words
        .iter()
        .map(|(word, weight)| format!("{word}\t{weight}\n"))
        .collect::<String>();
    save_dict(user_dir, &id, &text)?;
    let raw_file = "original.txt";
    std::fs::write(dir.join(raw_file), data).map_err(|e| format!("保存英文原文件失败：{e}"))?;
    let meta = LibraryMeta {
        id,
        name: title,
        kind: "english".into(),
        source: path.display().to_string(),
        updated_at: now_string(),
        entries: words.len(),
        enabled: old.as_ref().map(|m| m.enabled).unwrap_or(true),
        weight_scale: old.as_ref().map(|m| m.weight_scale).unwrap_or(1.0),
        raw_file: raw_file.into(),
        note: "英文前缀补全（词条权重见 dict.txt）".into(),
        ..Default::default()
    };
    save_meta(user_dir, &meta)?;
    Ok((
        meta,
        ImportReport {
            kept: words.len(),
            ..Default::default()
        },
    ))
}

/// Validate a Baidu dictionary and return its parsed entry count without writing files.
pub fn inspect_bdict(data: &[u8]) -> Result<usize, String> {
    cidian::bdict::parse(data)
        .map(|dict| dict.entries.len())
        .map_err(|e| e.to_string())
}

fn import_baidu_with_parser(
    user_dir: &Path,
    table: &SyllableTable,
    path: &Path,
    data: &[u8],
) -> Result<(LibraryMeta, ImportReport), String> {
    let parsed = cidian::bdict::parse(data)
        .map_err(|e| format!("解析百度 bdict {} 失败：{e}", path.display()))?;
    if parsed.entries.is_empty() {
        return Err(format!(
            "{} 没有词条记录，保留现有用户词库不变",
            path.display()
        ));
    }
    let title = parsed
        .metadata
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "百度词库".into())
        });
    let mut report = ImportReport::default();
    let mut seen = HashSet::new();
    let mut kvd = String::from("# srf-lexicon v1\n");
    let mut english = Vec::new();
    for (order, entry) in parsed.entries.iter().enumerate() {
        if entry.word.len() > 1 && entry.word.bytes().all(|b| b.is_ascii_alphabetic()) {
            if seen.insert(entry.word.to_ascii_lowercase()) {
                english.push(entry.word.clone());
            } else {
                report.skipped_duplicate += 1;
            }
            continue;
        }
        if entry.word.chars().any(|c| c.is_ascii()) {
            report.skipped_ascii += 1;
            continue;
        }
        let syllables = if entry.code.len() == entry.word.chars().count() {
            entry.code.clone()
        } else if entry.code.len() == 1 {
            entry.code[0].split('\'').map(str::to_string).collect()
        } else {
            report.skipped_len += 1;
            continue;
        };
        if syllables.len() != entry.word.chars().count() {
            report.skipped_len += 1;
            continue;
        }
        if !syllables
            .iter()
            .all(|s| !s.is_empty() && table.lookup(s).is_some())
        {
            report.skipped_syllable += 1;
            continue;
        }
        if !seen.insert(entry.word.clone()) {
            report.skipped_duplicate += 1;
            continue;
        }
        let weight = entry
            .weight
            .unwrap_or_else(|| 600u32.saturating_sub(order as u32).max(20));
        kvd.push_str(&format!(
            "{}\t{}\t{}\n",
            entry.word,
            syllables.join(" "),
            weight
        ));
        report.kept += 1;
    }
    if report.kept == 0 && english.is_empty() {
        return Err(format!(
            "{} 解析成功，但没有可用于中文候选或英文补全的词条",
            path.display()
        ));
    }
    let kind = "bdict";
    let id = choose_id(user_dir, &slug_id(&title), kind, path);
    let old = read_meta(user_dir, &id).ok();
    let dir = library_dir(user_dir, &id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    save_dict(user_dir, &id, &kvd)?;
    std::fs::write(dir.join("english.txt"), english.join("\n"))
        .map_err(|e| format!("写入英文词库失败：{e}"))?;
    let raw_file = "original.bdict";
    std::fs::write(dir.join(raw_file), data).map_err(|e| format!("保存原文件失败：{e}"))?;
    let meta = LibraryMeta {
        id: id.clone(),
        name: title,
        kind: kind.into(),
        source: path.display().to_string(),
        updated_at: now_string(),
        entries: report.kept + english.len(),
        enabled: old.as_ref().map(|m| m.enabled).unwrap_or(true),
        weight_scale: old.as_ref().map(|m| m.weight_scale).unwrap_or(1.0),
        commit: String::new(),
        raw_file: raw_file.into(),
        note: format!(
            "百度 bdict；中文 {} 条，英文 {} 条",
            report.kept,
            english.len()
        ),
    };
    save_meta(user_dir, &meta)?;
    Ok((meta, report))
}

fn read_thuocl_text(data: &[u8], path: &Path) -> Result<crate::scel::DictFile, String> {
    let text = String::from_utf8_lossy(data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data));
    let entries = text
        .lines()
        .filter_map(|line| {
            let word = line.split('\t').next()?.trim();
            (!word.is_empty()).then(|| crate::scel::ScelEntry {
                word: word.to_string(),
                syllables: Vec::new(),
                order: 0,
            })
        })
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return Err(format!("{} 里没有识别出词条", path.display()));
    }
    Ok(crate::scel::DictFile {
        title: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        entries,
    })
}

/// 识别 THUOCL 原始「词 + Tab + 频次」格式。
pub fn is_thuocl_word_list(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data));
    let lines: Vec<_> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(20)
        .collect();
    !lines.is_empty()
        && lines.iter().all(|line| {
            let cols: Vec<_> = line.split('\t').collect();
            cols.len() >= 2
                && !cols[0].trim().is_empty()
                && cols.get(1).is_some_and(|c| c.trim().parse::<u64>().is_ok())
        })
}

/// 存档无拼音的原始词条，等待用户提供拼音来源。
fn import_thuocl_file(
    user_dir: &Path,
    path: &Path,
    data: &[u8],
    dict: crate::scel::DictFile,
) -> Result<(LibraryMeta, ImportReport), String> {
    let mut seen = HashSet::new();
    let mut words = Vec::new();
    for entry in dict.entries {
        let word = entry.word.trim();
        if word.is_empty() {
            continue;
        }
        if !seen.insert(word.to_ascii_lowercase()) {
            continue;
        }
        words.push(format!("{word}\t\t{}", entry.order));
    }
    if words.is_empty() {
        return Err(format!("{} 里没有可用词条", path.display()));
    }
    let title = if dict.title.trim().is_empty()
        || dict.title == path.file_name().unwrap_or_default().to_string_lossy()
    {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "THUOCL 词库".into())
    } else {
        strip_known_ext(dict.title.trim()).to_string()
    };
    let kind = "thuocl";
    let id = choose_id(user_dir, &slug_id(&title), kind, path);
    let old = read_meta(user_dir, &id).ok();
    let dir = library_dir(user_dir, &id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;
    let dict_path = library_dir(user_dir, &id).join(DICT_FILE);
    let mut text = String::from("# srf-lexicon v1\n");
    for line in &words {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&dict_path, text)
        .map_err(|e| format!("写入 {} 失败：{e}", dict_path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("dat");
    let raw_file = format!("original.{}", ext.to_ascii_lowercase());
    std::fs::write(dir.join(&raw_file), data).map_err(|e| format!("保存原始文件失败：{e}"))?;
    let meta = LibraryMeta {
        id: id.clone(),
        name: title,
        kind: kind.into(),
        source: path.display().to_string(),
        updated_at: now_string(),
        entries: words.len(),
        enabled: false,
        weight_scale: old.as_ref().map(|m| m.weight_scale).unwrap_or(1.0),
        commit: String::new(),
        raw_file,
        note: "THUOCL IT 中文词条，需拼音后供中文候选使用".into(),
    };
    save_meta(user_dir, &meta)?;
    Ok((
        meta,
        ImportReport {
            kept: words.len(),
            ..ImportReport::default()
        },
    ))
}

/// 批量导入时认的词库文件扩展名。
const IMPORTABLE_EXTS: &[&str] = &["scel", "txt", "dict", "kvd", "bdict"];

/// 收集文件夹（含子文件夹，最多下钻 8 层）里可批量导入的词库文件，按路径排序。
///
/// 只按扩展名筛：`.scel`、`.txt`、`.dict`、`.bdict`、`.kvd`。读不出来的文件留给
/// [`import_folder`] 记成失败项，不影响其他文件。
pub fn collect_import_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!("{} 不是文件夹", dir.display()));
    }
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir)
            .map_err(|e| format!("读取文件夹 {} 失败：{e}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if depth < 8 {
                    walk(&path, depth + 1, out)?;
                }
            } else if path.is_file() {
                let importable = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .is_some_and(|e| IMPORTABLE_EXTS.contains(&e.as_str()));
                if importable {
                    out.push(path);
                }
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, 0, &mut files)?;
    files.sort();
    Ok(files)
}

/// 批量导入的结果：成功了哪些、失败了哪些。
#[derive(Debug, Default, Clone)]
pub struct BatchImport {
    /// 成功导入/更新的词库。
    pub imported: Vec<LibraryMeta>,
    /// 失败的文件及原因。
    pub failed: Vec<(PathBuf, String)>,
    /// 成功导入的词条总数。
    pub total_entries: usize,
}

/// 把文件夹里所有词库文件逐个导入成独立词库。
///
/// 单个文件失败只记进 `failed`，继续处理剩余文件；文件夹里一个词库文件
/// 都没找到时返回错误。
pub fn import_folder(
    user_dir: &Path,
    table: &SyllableTable,
    dir: &Path,
) -> Result<BatchImport, String> {
    let files = collect_import_files(dir)?;
    if files.is_empty() {
        return Err(format!(
            "{} 里没有找到词库文件（支持 .scel / .txt / .dict / .bdict / .kvd）",
            dir.display()
        ));
    }
    let mut batch = BatchImport::default();
    for path in files {
        match import_file(user_dir, table, &path) {
            Ok((meta, _)) => {
                batch.total_entries += meta.entries;
                batch.imported.push(meta);
            }
            Err(err) => batch.failed.push((path, err)),
        }
    }
    Ok(batch)
}

fn strip_known_ext(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in [".scel", ".dict.yaml", ".txt", ".dict", ".dat"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

// ---------------------------------------------------------------- 引擎加载

/// 一本已加载的导入词库的统计。
#[derive(Debug, Clone)]
pub struct LoadedLibrary {
    pub meta: LibraryMeta,
    pub added: usize,
    pub merged: usize,
    pub skipped: usize,
}

/// 把启用中的导入词库按 `list()` 顺序叠进 `lex`。单本词库缺失或读不出来只跳过，
/// 不影响其他词库与引擎启动。
pub fn load_enabled(
    lex: &mut Lexicon,
    table: &SyllableTable,
    user_dir: &Path,
) -> Vec<LoadedLibrary> {
    let mut out = Vec::new();
    let mut english_sources = Vec::new();
    for meta in list(user_dir) {
        if !meta.enabled || meta.kind == "thuocl" {
            continue;
        }
        let path = dict_path(user_dir, &meta.id);
        if matches!(meta.kind.as_str(), "english") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                english_sources.push(text);
                out.push(LoadedLibrary {
                    meta,
                    added: 0,
                    merged: 0,
                    skipped: 0,
                });
            } else {
                tracing::warn!(id = %meta.id, "英文词库读不出来，已跳过");
            }
            continue;
        }
        if meta.kind == "bdict" {
            if let Ok((added, merged, skipped)) =
                lex.load_library_file_pending(&path, table, meta.weight_scale)
            {
                if let Ok(english) = std::fs::read_to_string(path.with_file_name("english.txt")) {
                    english_sources.push(english);
                }
                out.push(LoadedLibrary {
                    meta,
                    added,
                    merged,
                    skipped,
                });
            }
            continue;
        }
        match lex.load_library_file_pending(&path, table, meta.weight_scale) {
            Ok((added, merged, skipped)) => out.push(LoadedLibrary {
                meta,
                added,
                merged,
                skipped,
            }),
            Err(err) => {
                tracing::warn!(id = %meta.id, error = %err, "导入词库读不出来，已跳过");
            }
        }
    }
    // 所有启用的导入词库共用一个待压缩倒排表，循环结束再压平一次。
    lex.freeze();
    crate::en_dict::load_user_words(&english_sources.join("\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    static LOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn weighted_english_file_imports_and_is_used_for_completion() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("english-weighted");
        let source = user.join("english.txt");
        std::fs::write(
            &source,
            "# test\nzzqalpha\t3\nzzqbeta\t1\nzzqgamma\t3\nzzqalpha\t9\n",
        )
        .unwrap();
        let (meta, report) = import_file(&user, &table(), &source).unwrap();
        assert_eq!(meta.kind, "english");
        assert_eq!(report.kept, 3);
        assert_eq!(
            std::fs::read_to_string(dict_path(&user, &meta.id)).unwrap(),
            "zzqalpha\t3\nzzqbeta\t1\nzzqgamma\t3\n"
        );
        load_enabled(&mut Lexicon::new(), &table(), &user);
        let candidates = crate::en_dict::prefix_candidates("zzq", 10);
        assert_eq!(candidates, ["zzqalpha", "zzqgamma", "zzqbeta"]);
        std::fs::remove_dir_all(user).unwrap();
    }

    #[test]
    #[ignore = "requires SRF_BDICT_SAMPLES pointing to local Baidu samples"]
    fn local_baidu_samples_are_validated_without_touching_user_data() {
        let samples =
            PathBuf::from(std::env::var_os("SRF_BDICT_SAMPLES").expect("sample directory"));
        let user = temp_user("local-baidu");
        for name in [
            "dict_file_6972_20160330010440_1.0.2.bdict",
            "dict_file_6973_20160330010549_1.0.1.bdict",
            "dict_file_3050_20131112231702_1.0.0.bdict",
        ] {
            let result = import_file(&user, &table(), &samples.join(name));
            println!("{name}: {result:?}");
            assert!(
                result.is_err(),
                "sample support changed: review expected result"
            );
        }
        assert!(list(&user).is_empty());
        assert!(!dicts_dir(&user).exists());
        std::fs::remove_dir_all(user).unwrap();
    }

    fn baidu_fixture(words: &[&str]) -> Vec<u8> {
        let mut data = vec![0; 0x350];
        data[..8].copy_from_slice(b"biptbdsw");
        data[8..12].copy_from_slice(&1u32.to_le_bytes());
        // Regular entry: ni + hao, followed by two UTF-16 characters.
        data.extend_from_slice(&[2, 0, 100, 0, 11, 29, 5, 13]);
        for unit in "你好".encode_utf16() {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        let english_offset = data.len() as u32;
        for word in words {
            data.extend_from_slice(&(word.len() as u16).to_le_bytes());
            data.extend_from_slice(&100u16.to_le_bytes());
            data.extend_from_slice(word.as_bytes());
        }
        let english_size = data.len() as u32 - english_offset;
        for (at, value) in [
            (0x40, 0x350u32),
            (0x44, 12),
            (0x70, 1),
            (0x50, english_offset),
            (0x54, english_size),
            (0x74, words.len() as u32),
        ] {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        data
    }

    #[test]
    fn baidu_roundtrip_filters_deduplicates_and_clears_old_english() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("baidu");
        let src = user.join("sample.bdict");
        let t = table();
        std::fs::write(&src, baidu_fixture(&["ZzqAlpha", "zzqalpha", "two words"])).unwrap();
        let (meta, report) = import_file(&user, &t, &src).unwrap();
        assert_eq!(report.kept, 1);
        assert_eq!(report.skipped_duplicate, 1);
        assert_eq!(report.skipped_ascii, 1);
        assert_eq!(meta.entries, 2);
        let mut lex = Lexicon::new();
        load_enabled(&mut lex, &t, &user);
        let ids = lex.by_syls(&[t.lookup("ni").unwrap(), t.lookup("hao").unwrap()]);
        assert_eq!(lex.word(ids[0]).text, "你好");
        assert_eq!(crate::en_dict::prefix_candidates("zzq", 10), ["ZzqAlpha"]);
        set_enabled(&user, &meta.id, false).unwrap();
        std::fs::write(&src, baidu_fixture(&[])).unwrap();
        let (again, _) = import_file(&user, &t, &src).unwrap();
        assert!(!again.enabled);
        assert_eq!(again.entries, 1);
        assert_eq!(
            std::fs::read_to_string(library_dir(&user, &meta.id).join("english.txt")).unwrap(),
            ""
        );
        load_enabled(&mut Lexicon::new(), &t, &user);
        assert!(crate::en_dict::prefix_candidates("zzq", 10).is_empty());
        std::fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn invalid_baidu_preserves_existing_library_and_rejects_empty() {
        let user = temp_user("baidu-invalid");
        let src = user.join("sample.bdict");
        let t = table();
        std::fs::write(&src, baidu_fixture(&["ZzqAlpha"])).unwrap();
        let (meta, _) = import_file(&user, &t, &src).unwrap();
        let before = std::fs::read(dict_path(&user, &meta.id)).unwrap();
        let old_meta = std::fs::read(meta_path(&user, &meta.id)).unwrap();
        std::fs::write(&src, b"biptbdsw").unwrap();
        assert!(import_file(&user, &t, &src).is_err());
        assert_eq!(std::fs::read(dict_path(&user, &meta.id)).unwrap(), before);
        assert_eq!(std::fs::read(meta_path(&user, &meta.id)).unwrap(), old_meta);
        let mut empty = vec![0; 0x350];
        empty[..8].copy_from_slice(b"biptbdsw");
        empty[8..12].copy_from_slice(&1u32.to_le_bytes());
        let empty_src = user.join("empty.bdict");
        std::fs::write(&empty_src, empty).unwrap();
        assert!(import_file(&user, &t, &empty_src).is_err());
        assert_eq!(list(&user).len(), 1);
        std::fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn enabled_english_libraries_are_aggregated_and_disabled_words_removed() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("english-many");
        for (id, kind, word) in [("one", "english", "ZzqAlpha"), ("two", "bdict", "ZzqBeta")] {
            save_dict(
                &user,
                id,
                if kind == "english" {
                    word
                } else {
                    "# srf-lexicon v1\n"
                },
            )
            .unwrap();
            if kind == "bdict" {
                std::fs::write(library_dir(&user, id).join("english.txt"), word).unwrap();
            }
            save_meta(
                &user,
                &LibraryMeta {
                    id: id.into(),
                    kind: kind.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let t = table();
        load_enabled(&mut Lexicon::new(), &t, &user);
        let hits = crate::en_dict::prefix_candidates("zzq", 10);
        assert!(hits.contains(&"ZzqAlpha".to_string()) && hits.contains(&"ZzqBeta".to_string()));
        set_enabled(&user, "one", false).unwrap();
        load_enabled(&mut Lexicon::new(), &t, &user);
        assert_eq!(crate::en_dict::prefix_candidates("zzq", 10), ["ZzqBeta"]);
        set_enabled(&user, "two", false).unwrap();
        load_enabled(&mut Lexicon::new(), &t, &user);
        assert!(crate::en_dict::prefix_candidates("zzq", 10).is_empty());
        std::fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn thuocl_is_archived_without_entering_candidates() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("thuocl");
        let src = user.join("THUOCL_it.txt");
        std::fs::write(&src, "数据库\t100\nIPv6\t50\n").unwrap();
        let t = table();
        let (meta, _) = import_file(&user, &t, &src).unwrap();
        assert_eq!(meta.kind, "thuocl");
        assert_eq!(meta.entries, 2);
        assert!(!meta.enabled);
        set_enabled(&user, &meta.id, true).unwrap();
        assert!(load_enabled(&mut Lexicon::new(), &t, &user).is_empty());
        std::fs::remove_dir_all(user).unwrap();
    }

    fn table() -> SyllableTable {
        SyllableTable::new(&[])
    }

    fn temp_user(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "srf-libs-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn slug_keeps_readable_names_and_blocks_traversal() {
        assert_eq!(slug_id("医学词汇"), "医学词汇");
        assert_eq!(slug_id("  My Dict v2.txt "), "My-Dict-v2-txt");
        assert!(slug_id("...").starts_with("lib-"));
        assert!(!is_valid_id("../evil"));
        assert!(!is_valid_id("a/b"));
        assert!(is_valid_id("rime-ice"));
    }

    #[test]
    fn import_text_creates_managed_library_and_roundtrips() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("import");
        let src = user.join("sample.txt");
        std::fs::write(
            &src,
            "算力\tsuan li\t500\n算力池\tsuan li chi\t300\n坏词\tqq qq\t1\n坏词\tabc\t1\n",
        )
        .unwrap();
        let t = table();
        let (meta, report) = import_file(&user, &t, &src).unwrap();
        assert_eq!(meta.id, "sample");
        assert_eq!(meta.name, "sample");
        assert_eq!(meta.kind, "text");
        assert_eq!(meta.enabled, true);
        assert_eq!(report.kept, 2);
        assert_eq!(report.skipped_len, 1);
        assert_eq!(report.skipped_syllable, 1);
        assert!(dict_path(&user, "sample").is_file());
        assert!(library_dir(&user, "sample").join("original.txt").is_file());

        let listed = list(&user);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "sample");

        // 启用状态落盘并读回
        let disabled = set_enabled(&user, "sample", false).unwrap();
        assert!(!disabled.enabled);
        assert!(!list(&user)[0].enabled);
        // 默认加载跳过禁用的
        let mut lex = Lexicon::new();
        assert!(load_enabled(&mut lex, &t, &user).is_empty());
        // 启用后加载：新词入索引并标成用户层
        set_enabled(&user, "sample", true).unwrap();
        let loaded = load_enabled(&mut lex, &t, &user);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].added, 2);
        assert_eq!(loaded[0].merged, 0);
        let ni = t.lookup("suan").unwrap();
        let li = t.lookup("li").unwrap();
        let ids = lex.by_syls(&[ni, li]);
        assert_eq!(ids.len(), 1);
        assert!(!lex.word(ids[0]).user);

        // 导出 KVD 与原始文件
        let out_dir = user.join("out");
        std::fs::create_dir_all(&out_dir).unwrap();
        let kvd_out = export(&user, "sample", &out_dir, false).unwrap();
        assert_eq!(kvd_out, out_dir.join("sample.txt"));
        let text = std::fs::read_to_string(&kvd_out).unwrap();
        assert!(text.contains("算力\tsuan li\t600"), "{text}");
        let raw_out = export(&user, "sample", &user.join("raw.txt"), true).unwrap();
        assert!(raw_out.is_file());

        // 删除后列表为空、加载为空
        remove(&user, "sample").unwrap();
        assert!(list(&user).is_empty());
        assert!(get(&user, "sample").is_err());
        let _ = std::fs::remove_dir_all(&user);
    }

    #[test]
    fn library_entries_merge_weight_with_main_lexicon() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let user = temp_user("merge");
        let t = table();
        let dir = library_dir(&user, "extra");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(DICT_FILE),
            "你好\tni hao\t300\n新词\txin ci\t400\n",
        )
        .unwrap();
        save_meta(
            &user,
            &LibraryMeta {
                id: "extra".into(),
                name: "extra".into(),
                kind: "text".into(),
                entries: 2,
                enabled: true,
                ..Default::default()
            },
        )
        .unwrap();

        let mut lex = Lexicon::new();
        lex.insert("你好", &["ni", "hao"], 1000.0, &t);
        let loaded = load_enabled(&mut lex, &t, &user);
        assert_eq!(loaded[0].added, 1);
        assert_eq!(loaded[0].merged, 1);
        let ni = t.lookup("ni").unwrap();
        let hao = t.lookup("hao").unwrap();
        let ids = lex.by_syls(&[ni, hao]);
        assert_eq!(ids.len(), 1, "同音同形词不能重复入索引");
        assert!(!lex.word(ids[0]).user, "合并后的主词库词条保持原样");
        assert!((lex.word(ids[0]).weight - 1300.0).abs() < 1e-3);
        // 合并的权重也进了总量
        assert!(lex.total_weight() >= 1700.0);
        let _ = std::fs::remove_dir_all(&user);
    }

    #[test]
    fn reimport_same_library_keeps_enabled_state_and_increments_other_kind() {
        let user = temp_user("reimport");
        let t = table();
        let a = user.join("a.txt");
        std::fs::write(&a, "算力\tsuan li\t500\n").unwrap();
        let (meta, _) = import_file(&user, &t, &a).unwrap();
        set_enabled(&user, &meta.id, false).unwrap();
        // 重导同名文本库：同一个目录，启用状态保留
        std::fs::write(&a, "算力\tsuan li\t600\n算例\tsuan li\t400\n").unwrap();
        let (again, report) = import_file(&user, &t, &a).unwrap();
        assert_eq!(again.id, meta.id);
        assert!(!again.enabled);
        assert_eq!(report.kept, 2);
        assert_eq!(again.entries, 2);
        // rime-ice 是保留 id：普通文件不能抢占
        let b = user.join("rime-ice.txt");
        std::fs::write(&b, "测试\tce shi\t1\n").unwrap();
        let (other, _) = import_file(&user, &t, &b).unwrap();
        assert_ne!(other.id, RIME_ICE_ID);
        let _ = std::fs::remove_dir_all(&user);
    }

    #[test]
    fn folder_import_collects_nested_files_and_isolates_failures() {
        let user = temp_user("folder");
        let pack = user.join("pack");
        std::fs::create_dir_all(pack.join("子目录")).unwrap();
        std::fs::write(pack.join("a.txt"), "算力\tsuan li\t500\n").unwrap();
        std::fs::write(pack.join("子目录").join("b.txt"), "算例\tsuan li\t400\n").unwrap();
        std::fs::write(pack.join("坏词库.txt"), "没有音节的行\n").unwrap();
        std::fs::write(pack.join("说明.md"), "不是词库").unwrap();

        let t = table();
        let files = collect_import_files(&pack).unwrap();
        assert_eq!(files.len(), 3, "只收可导入扩展名，含子目录：{files:?}");

        let batch = import_folder(&user, &t, &pack).unwrap();
        assert_eq!(batch.imported.len(), 2);
        assert_eq!(batch.total_entries, 2);
        assert_eq!(batch.failed.len(), 1);
        assert!(batch.failed[0].0.ends_with("坏词库.txt"));
        assert_eq!(list(&user).len(), 2);

        // 同名但来自不同文件夹：新建一本，不覆盖已有词库
        let other = user.join("其他");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("a.txt"), "算力\tsuan li\t100\n").unwrap();
        let (second, _) = import_file(&user, &t, &other.join("a.txt")).unwrap();
        assert_ne!(second.id, "a");
        assert_eq!(list(&user).len(), 3);

        // 文件夹里一个词库文件都没有：报错
        let empty = user.join("空文件夹");
        std::fs::create_dir_all(&empty).unwrap();
        let err = import_folder(&user, &t, &empty).unwrap_err();
        assert!(err.contains("没有找到词库文件"), "{err}");
        let _ = std::fs::remove_dir_all(&user);
    }
}
