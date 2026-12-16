//! 雾凇拼音（[iDvel/rime-ice]）词库：作为一本可管理的导入词库接入。
//!
//! 主词库是构建时固定某个 commit 的快照；这本词库走的是另一条路：手动更新时
//! 从 GitHub 拉取 `cn_dicts/` 下的五份词典，转换成引擎 KVD 后落到
//! `<user_dir>\dicts\rime-ice\`，启用/禁用/导出/删除都走 `libraries` 的统一入口。
//!
//! 不引入 HTTP 库：Windows 10 1803 之后自带 `curl.exe`，下载它足够。
//! 实测本机到 raw.githubusercontent.com 只有 ~90 KB/s（46 MB 要 8 分钟），
//! 而 fastly.jsdelivr.net 能跑 ~4 MB/s（十来秒），所以下载顺序按实测速度排：
//! jsDelivr fastly → jsDelivr gcore → ghfast 代理 → GitHub raw 兜底。
//!
//! [iDvel/rime-ice]: https://github.com/iDvel/rime-ice

use crate::import::{ImportOptions, ImportStats, convert};
use crate::libraries::{self, LibraryMeta, RIME_ICE_ID, RIME_ICE_NAME, RIME_ICE_SOURCE};
use crate::syllable::SyllableTable;
use srf_config::Settings;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 参与转换的 `cn_dicts/` 文件：base 出词、8105 出字、others 补多音与口语、
/// ext 与 tencent 是扩展词表。与 `scripts/build-lexicon.ps1` 保持同一套来源。
pub const SOURCE_FILES: [&str; 5] = [
    "base.dict.yaml",
    "8105.dict.yaml",
    "others.dict.yaml",
    "ext.dict.yaml",
    "tencent.dict.yaml",
];

const RAW_BASE: &str = "https://raw.githubusercontent.com/iDvel/rime-ice";
const FASTLY_BASE: &str = "https://fastly.jsdelivr.net/gh/iDvel/rime-ice";
const CDN_BASE: &str = "https://gcore.jsdelivr.net/gh/iDvel/rime-ice";
const GHFAST_BASE: &str = "https://ghfast.top/https://raw.githubusercontent.com/iDvel/rime-ice";
const COMMIT_API: &str = "https://api.github.com/repos/iDvel/rime-ice/commits/main";

/// 转换参数：与主词库构建命令 `srf dict import --max-syllables 6` 对齐。
pub fn import_options() -> ImportOptions {
    ImportOptions {
        max_weight: 3_000_000.0,
        min_weight: 0.0,
        max_syllables: 6,
        keep_non_cjk: true,
    }
}

/// 与主词库构建相同的音节表（默认模糊音规则）。
pub fn build_table() -> SyllableTable {
    let cfg = Settings::default();
    let fuzzy = cfg.engine.fuzzy_pairs();
    SyllableTable::new(&fuzzy)
}

/// 把五份词典文本合并转换成 KVD。
pub fn convert_sources(sources: &[String], table: &SyllableTable) -> (String, ImportStats) {
    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    convert(&refs, table, &import_options())
}

/// 从本地已下载的 `cn_dicts` 目录生成/更新 rime-ice 词库。
///
/// `commit` 写进 meta 作为来源版本。已存在的 rime-ice 词库保留启用状态与权重缩放。
pub fn update_from_dir(
    user_dir: &Path,
    table: &SyllableTable,
    src_dir: &Path,
    commit: &str,
) -> Result<(LibraryMeta, ImportStats), String> {
    let mut sources = Vec::with_capacity(SOURCE_FILES.len());
    for name in SOURCE_FILES {
        let path = src_dir.join(name);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        sources.push(text);
    }
    let (kvd, stats) = convert_sources(&sources, table);
    if stats.kept == 0 {
        return Err("转换后没有任何词条，拒绝写入".into());
    }
    let old = libraries::get(user_dir, RIME_ICE_ID).ok();
    libraries::save_dict(user_dir, RIME_ICE_ID, &kvd)?;
    let meta = LibraryMeta {
        id: RIME_ICE_ID.into(),
        name: RIME_ICE_NAME.into(),
        kind: "rime-ice".into(),
        source: RIME_ICE_SOURCE.into(),
        updated_at: libraries::now_string(),
        entries: stats.kept,
        enabled: old.as_ref().map(|m| m.enabled).unwrap_or(true),
        weight_scale: old.as_ref().map(|m| m.weight_scale).unwrap_or(1.0),
        commit: commit.to_string(),
        raw_file: String::new(),
        note: "cn_dicts: base + 8105 + others + ext + tencent".into(),
    };
    libraries::save_meta(user_dir, &meta)?;
    Ok((meta, stats))
}

/// 跑一次 `curl.exe`，成功时把响应写到 `out`（给 `None` 时收集 stdout）。
///
/// 下载文件时除了总时限，还设了低速中断：连接建立后如果对端不吐数据（镜像被墙、
/// 半开连接、限速到几字节每秒），20 秒内低于 1 KB/s 就主动断开换下一个镜像，
/// 不会让一次更新干等五分钟。
fn curl(args: &[String], out: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("curl.exe");
    cmd.arg("-fsSL")
        .arg("--retry")
        .arg("1")
        .arg("--connect-timeout")
        .arg("8");
    cmd.arg("-H").arg("User-Agent: DLZ-SRF");
    if let Some(path) = out {
        cmd.arg("-o").arg(path);
        cmd.arg("--max-time").arg("180");
        cmd.arg("--speed-limit").arg("1024");
        cmd.arg("--speed-time").arg("20");
    } else {
        cmd.arg("--max-time").arg("12");
    }
    for a in args {
        cmd.arg(a);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("启动 curl.exe 失败：{e}（本机缺少可用的 curl？）"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "curl 请求失败（{}）：{}",
            output.status,
            err.trim().chars().take(200).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 粗查一个文件是不是像样的 Rime 词典：非空、不是 HTML/JSON 错误页、不是二进制。
///
/// 镜像被劫持或返回网关错误页时 HTTP 状态仍可能是 200，只看文件大小会把它当
/// 词库吞下去，转换后要么一个词都没有，要么悄悄少一大截词。
fn looks_like_dict(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() <= 1024 {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 2048];
    let Ok(n) = file.read(&mut head) else {
        return false;
    };
    let head = &head[..n];
    if head.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('<') || trimmed.starts_with('{') {
        return false;
    }
    text.contains('\t') || text.contains("---")
}

/// 替换目标文件；被杀毒/索引器/读旧词库的引擎短暂占用时重试几次。
fn replace_with_retry(tmp: &Path, dest: &Path) -> Result<(), String> {
    let mut last = None;
    for attempt in 0..6u64 {
        match std::fs::rename(tmp, dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                if attempt < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(50 * (attempt + 1)));
                }
            }
        }
    }
    Err(format!(
        "写入 {} 失败：{}",
        dest.display(),
        last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// 从 GitHub API 响应里取第一个 `"sha": "<40 hex>"`。
fn parse_commit_sha(json: &str) -> Option<String> {
    let mut rest = json;
    while let Some(at) = rest.find("\"sha\"") {
        rest = &rest[at + 5..];
        let Some(colon) = rest.find(':') else {
            return None;
        };
        rest = &rest[colon + 1..];
        let Some(open) = rest.find('"') else {
            return None;
        };
        rest = &rest[open + 1..];
        let Some(close) = rest.find('"') else {
            return None;
        };
        let value = &rest[..close];
        if value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(value.to_string());
        }
    }
    None
}

/// 查询 rime-ice 默认分支最新 commit；网络不可用时返回 `Err`。
pub fn latest_commit() -> Result<String, String> {
    let body = curl(&[COMMIT_API.to_string()], None)?;
    parse_commit_sha(&body).ok_or_else(|| "GitHub API 响应里没有找到 commit sha".to_string())
}

fn valid_ref(git_ref: &str) -> bool {
    let r = git_ref.trim();
    !r.is_empty()
        && r.len() <= 100
        && !r.contains("..")
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn safe_cache_name(label: &str) -> String {
    label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 下载五份词典到缓存目录。`force` 为真时忽略已有缓存。
///
/// 一旦某个镜像下载成功，后面的文件优先走同一个镜像；一个镜像失败后自然顺延到
/// 下一个，避免每个文件都在慢/坏的镜像上重复等超时。
pub fn download_sources(
    label: &str,
    cache_dir: &Path,
    force: bool,
    progress: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    let dir = cache_dir.join(safe_cache_name(label));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建缓存目录 {} 失败：{e}", dir.display()))?;
    let mut preferred = 0usize;
    for name in SOURCE_FILES {
        let dest = dir.join(name);
        if !force && looks_like_dict(&dest) {
            progress(&format!("{name}：使用缓存"));
            continue;
        }
        // 临时文件带进程号：两个进程同时更新时不会共用一个下载文件
        let tmp = dir.join(format!("{name}.{}.download", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut last_err = String::new();
        let urls = [
            format!("{FASTLY_BASE}@{label}/cn_dicts/{name}"),
            format!("{CDN_BASE}@{label}/cn_dicts/{name}"),
            format!("{GHFAST_BASE}/{label}/cn_dicts/{name}"),
            format!("{RAW_BASE}/{label}/cn_dicts/{name}"),
        ];
        let mut ok = false;
        for step in 0..urls.len() {
            let i = (preferred + step) % urls.len();
            let url = &urls[i];
            progress(&format!(
                "{name}：下载中{}",
                if step > 0 { "（备用镜像）" } else { "" }
            ));
            let _ = std::fs::remove_file(&tmp);
            match curl(&[url.clone()], Some(&tmp)) {
                Ok(_) if looks_like_dict(&tmp) => match replace_with_retry(&tmp, &dest) {
                    Ok(()) => {
                        ok = true;
                        preferred = i;
                        break;
                    }
                    Err(err) => {
                        last_err = err;
                        let _ = std::fs::remove_file(&tmp);
                    }
                },
                Ok(_) => {
                    last_err = "下载内容不是有效的词典".into();
                    let _ = std::fs::remove_file(&tmp);
                }
                Err(err) => {
                    last_err = err;
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
        if !ok {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("下载 {name} 失败：{last_err}"));
        }
    }
    Ok(dir)
}

/// 从网络接入或更新 rime-ice 词库。
///
/// `git_ref` 为 `None` 或 `Some("main")` 时先查最新 commit 再按该 commit 下载；
/// 给了具体 commit/分支时直接用它。`cache_dir` 为空时用系统临时目录。
pub fn update_remote(
    user_dir: &Path,
    table: &SyllableTable,
    git_ref: Option<&str>,
    cache_dir: Option<&Path>,
    progress: &mut dyn FnMut(&str),
) -> Result<(LibraryMeta, ImportStats), String> {
    let wanted = git_ref.map(str::trim).filter(|s| !s.is_empty());
    let label = match wanted {
        None | Some("main") => {
            progress("查询 rime-ice 最新 commit…");
            match latest_commit() {
                Ok(sha) => sha,
                Err(err) => {
                    progress(&format!(
                        "查不到最新 commit（{err}），按 main 分支最新内容下载"
                    ));
                    "main".to_string()
                }
            }
        }
        Some(r) => {
            if !valid_ref(r) {
                return Err(format!("不合法的版本引用：{r}"));
            }
            r.to_string()
        }
    };
    let cache = cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::temp_dir().join("DLZ-SRF-rime-ice"));
    // 未解析到固定 sha 时 main 会移动，必须强制重新下载
    let force = label == "main";
    let dir = download_sources(&label, &cache, force, progress)?;
    progress("正在转换为词库…");
    update_from_dir(user_dir, table, &dir, &label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "srf-rime-test-{tag}-{}-{}",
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
    fn parses_first_commit_sha_from_api_json() {
        let api = r#"{
  "sha": "a324536f15d62f0f46315c4ee93f58d01d294342",
  "commit": {
    "tree": { "sha": "1111111111111111111111111111111111111111" }
  }
}"#;
        assert_eq!(
            parse_commit_sha(api).as_deref(),
            Some("a324536f15d62f0f46315c4ee93f58d01d294342")
        );
        assert!(parse_commit_sha("{\"sha\": \"short\"}").is_none());
    }

    #[test]
    fn build_table_matches_default_config() {
        // 默认表能认出常见音节与模糊音等价类
        let t = build_table();
        assert!(t.lookup("zhong").is_some());
        assert!(t.lookup("zong").is_some());
    }

    #[test]
    fn update_from_local_dir_writes_library_and_keeps_enabled() {
        let root = temp_dir("local");
        let user = root.join("user");
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("8105.dict.yaml"),
            "# 字表\n我\two\t100000\n是\tshi\t90000\n",
        )
        .unwrap();
        std::fs::write(src.join("base.dict.yaml"), "# 词表\n我们\two men\t5000\n").unwrap();
        for f in ["others.dict.yaml", "ext.dict.yaml", "tencent.dict.yaml"] {
            std::fs::write(src.join(f), "# 空\n").unwrap();
        }
        let t = build_table();
        let (meta, stats) = update_from_dir(&user, &t, &src, "abc123").unwrap();
        assert_eq!(meta.id, RIME_ICE_ID);
        assert_eq!(meta.kind, "rime-ice");
        assert!(meta.enabled);
        assert!(meta.updatable());
        assert_eq!(meta.commit, "abc123");
        assert_eq!(meta.entries, stats.kept);
        assert!(stats.kept >= 3);
        assert!(libraries::dict_path(&user, RIME_ICE_ID).is_file());

        // 用户禁用后再次更新：保留禁用状态
        libraries::set_enabled(&user, RIME_ICE_ID, false).unwrap();
        let (again, _) = update_from_dir(&user, &t, &src, "def456").unwrap();
        assert!(!again.enabled);
        assert_eq!(again.commit, "def456");
        let dir = libraries::library_dir(&user, RIME_ICE_ID);
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时文件：{leftovers:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_error_pages_and_accepts_dict_text() {
        let root = temp_dir("looks");
        let html = root.join("err");
        std::fs::write(
            &html,
            format!("<!DOCTYPE html><html>{}</html>", "x".repeat(2048)),
        )
        .unwrap();
        assert!(!looks_like_dict(&html));
        let json = root.join("api");
        std::fs::write(
            &json,
            format!("{{\"message\":\"rate limit\"}}{}", " ".repeat(2048)),
        )
        .unwrap();
        assert!(!looks_like_dict(&json));
        let ok = root.join("base.dict.yaml");
        std::fs::write(
            &ok,
            format!(
                "# header\n---\nname: test\n...\n你好\tni hao\t100\n{}",
                "x\t1\n".repeat(600)
            ),
        )
        .unwrap();
        assert!(looks_like_dict(&ok));
        let tiny = root.join("tiny");
        std::fs::write(&tiny, "x\ty").unwrap();
        assert!(!looks_like_dict(&tiny));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_bad_git_ref() {
        assert!(!valid_ref("../x"));
        assert!(!valid_ref("a/b"));
        assert!(valid_ref("fbcc4a40e88062ec5924df7b302dc4c0e9f45359"));
    }
}
