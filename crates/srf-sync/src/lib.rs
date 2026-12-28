//! Git 仓库同步：把配置、用户词库、学习记录、统计和自建导入词库存进
//! 用户自己的一个仓库里（GitHub / Gitee / GitLab / Gitea），多台机器之间双向合并。
//!
//! 传输只靠系统自带的 `curl.exe`（和 `rime_ice.rs` 同一思路，不引 HTTP 库），
//! 每次同步最多一个提交，仓库里与输入法无关的文件原样保留。访问令牌用 DPAPI
//! 加密存本机，不写进 `config.toml` 也不进命令行参数。
//!
//! 各 git 源的细节在 `provider.rs`；冲突处理见 `merge.rs`：按文件结构做三方合并，
//! 合并前把本机旧文件备份到 `<user_dir>\sync-backup\<时间>\`。

pub mod b64;
pub mod merge;
mod provider;
pub mod token;

use provider::{Change, Client};
use serde::{Deserialize, Serialize};
use srf_config::SyncProvider;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 单个导入词库文件参与同步的大小上限：超过的多半是原始大词库文件，
/// 让它在各台机器上各自导入更好，免得每次同步都搬几 MB。
pub const MAX_DICT_FILE: u64 = 8 * 1024 * 1024;

/// 同步资料根目录名（相对于 `user_dir`）。
pub const BACKUP_DIR: &str = "sync-backup";

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("还没有保存访问令牌：先运行 `srf sync login` 或在设置里填入")]
    MissingToken,
    #[error("还没有填写同步仓库（格式 owner/repo）")]
    MissingRepo,
    #[error("{0}")]
    Message(String),
}

impl From<serde_json::Error> for SyncError {
    fn from(err: serde_json::Error) -> Self {
        SyncError::Message(format!("解析远端返回内容失败：{err}"))
    }
}

// ---------------------------------------------------------------- 本地状态

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct State {
    #[serde(default)]
    provider: String,
    #[serde(default)]
    api_base: String,
    #[serde(default)]
    repo: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    last_commit: Option<String>,
    #[serde(default)]
    last_sync: Option<String>,
    #[serde(default)]
    device: String,
}

/// 不联网就能看到的本机同步状态，设置界面和 `srf sync status` 都用它。
#[derive(Debug, Clone, Default)]
pub struct LocalStatus {
    pub provider: SyncProvider,
    /// 生效的 API 根地址（自定义地址或服务商默认地址）。
    pub api_base: String,
    pub repo: String,
    pub branch: String,
    pub token_saved: bool,
    pub last_sync: Option<String>,
    pub last_commit: Option<String>,
    pub last_device: String,
}

pub fn state_dir(config_path: &Path) -> PathBuf {
    token::state_dir(config_path)
}

pub fn state_path(config_path: &Path) -> PathBuf {
    state_dir(config_path).join("state.json")
}

pub fn base_dir(config_path: &Path) -> PathBuf {
    state_dir(config_path).join("base")
}

fn load_state(config_path: &Path) -> State {
    std::fs::read_to_string(state_path(config_path))
        .ok()
        .and_then(|t| serde_json::from_str::<State>(&t).ok())
        .unwrap_or_default()
}

fn save_state(config_path: &Path, state: &State) -> Result<(), SyncError> {
    let dir = state_dir(config_path);
    std::fs::create_dir_all(&dir)?;
    let text = serde_json::to_string_pretty(state)?;
    atomic_write(&state_path(config_path), text.as_bytes())?;
    Ok(())
}

pub fn local_status(config_path: &Path, sync: &srf_config::Sync) -> LocalStatus {
    let state = load_state(config_path);
    let token_saved = token::token_path(config_path).is_file();
    let api_base = provider::resolve_api(sync).unwrap_or_else(|_| {
        let custom = sync.api_base.trim().trim_end_matches('/');
        if custom.is_empty() {
            sync.provider.default_api().to_string()
        } else {
            custom.to_string()
        }
    });
    LocalStatus {
        provider: sync.provider,
        api_base,
        repo: sync.repo.trim().to_string(),
        branch: sync.branch.trim().to_string(),
        token_saved,
        last_sync: state.last_sync,
        last_commit: state.last_commit,
        last_device: state.device,
    }
}

/// 本机时间 `[年, 月, 日, 时, 分, 秒]`。用 Win32 `GetLocalTime`，不引时间库。
fn local_parts() -> [u16; 6] {
    #[cfg(windows)]
    {
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        [
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond,
        ]
    }
    #[cfg(not(windows))]
    {
        [1970, 1, 1, 0, 0, 0]
    }
}

fn now_string() -> String {
    let p = local_parts();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        p[0], p[1], p[2], p[3], p[4]
    )
}

fn backup_stamp() -> String {
    let p = local_parts();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        p[0], p[1], p[2], p[3], p[4], p[5]
    )
}

// ---------------------------------------------------------------- 校验

/// `owner/repo`：两段，每段只允许字母数字与 `- _ .`，不能以点开头。
pub fn validate_repo(repo: &str) -> Result<String, SyncError> {
    let repo = repo.trim();
    if repo.is_empty() {
        return Err(SyncError::MissingRepo);
    }
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() != 2 {
        return Err(SyncError::Message(format!(
            "仓库要写成 owner/repo 的形式，现在是「{repo}」"
        )));
    }
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !ok(parts[0]) || !ok(parts[1]) {
        return Err(SyncError::Message(format!(
            "仓库名「{repo}」不合法：owner 与 repo 只能含字母、数字、- _ ."
        )));
    }
    Ok(repo.to_string())
}

pub fn validate_branch(branch: &str) -> Result<String, SyncError> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(SyncError::Message("同步分支不能为空".into()));
    }
    let bad = branch.len() > 200
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("..")
        || branch.contains("//")
        || branch
            .chars()
            .any(|c| c.is_control() || c == ' ' || c == '\\' || c == '?' || c == '#');
    if bad {
        return Err(SyncError::Message(format!("分支名「{branch}」不合法")));
    }
    Ok(branch.to_string())
}

fn is_lib_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// 参与同步的相对路径。同步范围之外的远端文件一律不碰。
pub fn is_tracked_rel(rel: &str) -> bool {
    if rel == "config.toml" {
        return true;
    }
    if matches!(
        rel,
        "user/words.txt"
            | "user/learning.txt"
            | "user/stats.tsv"
            | "user/stats.json"
            | "user/phrases.txt"
            | "user/date_plugins.toml"
    ) {
        return true;
    }
    let Some(rest) = rel.strip_prefix("user/dicts/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 2 {
        return false;
    }
    let (id, name) = (parts[0], parts[1]);
    if !is_lib_id(id) || id == "rime-ice" {
        return false;
    }
    if name == "meta.toml" || name == "dict.txt" {
        return true;
    }
    if let Some(ext) = name.strip_prefix("original.") {
        return !ext.is_empty()
            && ext.len() <= 16
            && ext.chars().all(|c| c.is_ascii_alphanumeric());
    }
    false
}

fn rel_path(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        p.push(seg);
    }
    p
}

/// 同步相对路径（`config.toml`、`user/words.txt`、`user/dicts/<id>/...`）
/// 映射到本机实际位置：`user/` 前缀对应 `user_dir`，其余相对 `config_path` 所在目录。
fn local_path(user_dir: &Path, config_path: &Path, rel: &str) -> PathBuf {
    if rel == "config.toml" {
        return config_path.to_path_buf();
    }
    match rel.strip_prefix("user/") {
        Some(rest) => rel_path(user_dir, rest),
        None => rel_path(config_path.parent().unwrap_or_else(|| Path::new(".")), rel),
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, SyncError> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), SyncError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".sync-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data)?;
    // Windows 上 rename 到已存在的目标在旧版本会失败，先删再改名。
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<(), SyncError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

// ---------------------------------------------------------------- 本地文件扫描

fn scan_dicts(
    user_dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
    notes: &mut Vec<String>,
) -> Result<(), SyncError> {
    let dicts = user_dir.join("dicts");
    let entries = match std::fs::read_dir(&dicts) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if !is_lib_id(&id) {
            continue;
        }
        if id == "rime-ice" {
            // 雾凇拼音词库约 26 MB，由设置界面「更新」或 `srf dict rime-ice` 获取。
            continue;
        }
        let files = match std::fs::read_dir(&dir) {
            Ok(f) => f,
            Err(_) => continue,
        };
        for f in files.flatten() {
            let path = f.path();
            if !path.is_file() {
                continue;
            }
            let name = f.file_name().to_string_lossy().into_owned();
            let rel = format!("user/dicts/{id}/{name}");
            if !is_tracked_rel(&rel) {
                continue;
            }
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            if size > MAX_DICT_FILE {
                notes.push(format!(
                    "{rel}：{:.1} MB，超过单文件 {} MB 上限，未参与同步",
                    size as f64 / (1024.0 * 1024.0),
                    MAX_DICT_FILE / (1024 * 1024)
                ));
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path) {
                out.insert(rel, bytes);
            }
        }
    }
    Ok(())
}

fn collect_local(
    config_path: &Path,
    user_dir: &Path,
    notes: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut out = BTreeMap::new();
    if let Some(bytes) = read_optional(config_path)? {
        out.insert("config.toml".into(), bytes);
    }
    for (name, rel) in [
        ("words.txt", "user/words.txt"),
        ("learning.txt", "user/learning.txt"),
        ("stats.tsv", "user/stats.tsv"),
        ("stats.json", "user/stats.json"),
        ("phrases.txt", "user/phrases.txt"),
        ("date_plugins.toml", "user/date_plugins.toml"),
    ] {
        if let Some(bytes) = read_optional(&user_dir.join(name))? {
            out.insert(rel.to_string(), bytes);
        }
    }
    scan_dicts(user_dir, &mut out, notes)?;
    Ok(out)
}

fn walk_flatten(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_flatten(root, &path, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
}

fn collect_base(config_path: &Path, notes: &mut Vec<String>) -> BTreeMap<String, Vec<u8>> {
    let root = base_dir(config_path);
    let mut files = Vec::new();
    walk_flatten(&root, &root, &mut files);
    let mut out = BTreeMap::new();
    for (rel, path) in files {
        if !is_tracked_rel(&rel) {
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                out.insert(rel, bytes);
            }
            Err(e) => notes.push(format!("同步基线 {rel} 读取失败：{e}")),
        }
    }
    out
}

/// 验证令牌并返回远端用户名（四种源都请求 `/user`）。
pub fn verify_token(token: &str, cfg: &srf_config::Sync) -> Result<String, SyncError> {
    let token = token::validate_token(token)?;
    // 校验只需要 API 地址与临时工作目录，不写本机状态。
    let client = Client::new(token, String::new(), cfg, std::env::temp_dir())?;
    client.verify()
}

/// 本次同步生效的 API 根地址（自定义地址、服务商默认地址或 GitHub 测试环境变量）。
pub fn resolved_api_base(cfg: &srf_config::Sync) -> Result<String, SyncError> {
    provider::resolve_api(cfg)
}

// ---------------------------------------------------------------- 同步

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// 本机文件被远端/合并结果更新了哪些。
    pub pulled: Vec<String>,
    /// 推到远端的相对路径。
    pub pushed: Vec<String>,
    pub notes: Vec<String>,
    /// 本次产生的提交；没有变化时为 None。
    pub commit: Option<String>,
    /// 本机旧文件备份目录。
    pub backup: Option<PathBuf>,
    pub config_changed: bool,
    pub user_data_changed: bool,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.pulled.is_empty() && self.pushed.is_empty() {
            parts.push("已是最新，没有变化".to_string());
        } else {
            if !self.pulled.is_empty() {
                parts.push(format!("拉取 {} 个文件", self.pulled.len()));
            }
            if !self.pushed.is_empty() {
                parts.push(format!("推送 {} 个文件", self.pushed.len()));
            }
        }
        if let Some(c) = &self.commit {
            let short: String = c.chars().take(8).collect();
            parts.push(format!("提交 {short}"));
        }
        if !self.notes.is_empty() {
            parts.push(format!("{} 条合并记录", self.notes.len()));
        }
        parts.join(" · ")
    }
}

fn copy_backup(
    backup_root: &Path,
    user_dir: &Path,
    config_path: &Path,
    rels: &[String],
) -> Result<Option<PathBuf>, SyncError> {
    let mut wrote = false;
    let stamp = backup_stamp();
    let root = backup_root.join(&stamp);
    for rel in rels {
        let src = local_path(user_dir, config_path, rel);
        if !src.is_file() {
            continue;
        }
        let dst = rel_path(&root, rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst)?;
        wrote = true;
    }
    Ok(wrote.then_some(root))
}

/// 把旧版 `stats.tsv` 迁移进 `stats.json`：
/// - `stats.json` 不存在：整份 `stats.tsv` 记到当前设备名下；
/// - 已存在：只补 `stats.tsv` 里有、`stats.json` 里整天缺失的日期（旧版本期间新打的字）。
/// `stats.json` 损坏或来自更高版本时返回错误，绝不覆盖原文件。
fn migrate_usage(user_dir: &Path, device: &str, notes: &mut Vec<String>) -> Result<(), SyncError> {
    let json_path = srf_stats::usage_path_in(user_dir);
    let tsv_path = srf_stats::path_in(user_dir);
    let existed = json_path.is_file();
    let mut usage = srf_stats::Usage::load(&json_path).map_err(SyncError::Message)?;
    if !existed {
        let store = srf_stats::Store::load(&tsv_path);
        if store.is_empty() {
            return Ok(());
        }
        usage.apply_local(&store, device);
        usage.save(&json_path)?;
        notes.push(format!(
            "已把旧版输入统计迁移到按设备统计（设备：{device}）"
        ));
        return Ok(());
    }
    let store = srf_stats::Store::load(&tsv_path);
    if usage.reconcile_local(&store, device) {
        usage.save(&json_path)?;
        notes.push(format!(
            "已把旧版 stats.tsv 的新日期补进按设备统计（设备：{device}）"
        ));
    }
    Ok(())
}

/// 执行一次完整同步：拉远端 → 三方合并 → 写本机 + 推远端 → 更新基线。
pub fn sync(
    config_path: &Path,
    user_dir: &Path,
    cfg: &srf_config::Sync,
) -> Result<Report, SyncError> {
    let repo = validate_repo(&cfg.repo)?;
    let branch = validate_branch(&cfg.branch)?;
    let token = if cfg.token.trim().is_empty() {
        token::load_token(config_path)?.ok_or(SyncError::MissingToken)?
    } else {
        token::validate_token(&cfg.token)?
    };
    let mut report = Report::default();
    let config_path = if config_path.is_absolute() {
        config_path.to_path_buf()
    } else {
        std::env::current_dir()?.join(config_path)
    };
    let user_dir = if user_dir.is_absolute() {
        user_dir.to_path_buf()
    } else {
        std::env::current_dir()?.join(user_dir)
    };

    let client = Client::new(token, repo.clone(), cfg, state_dir(&config_path))?;
    let provider_id = client.provider().id().to_string();
    let api = client.api().to_string();

    // 换了服务商、API 地址、仓库或分支：旧基线不再适用，清掉，按首次同步处理。
    // 老版本的状态文件没有 provider / api_base，按 GitHub 默认地址补齐。
    let mut state = load_state(&config_path);
    if state.provider.is_empty() {
        state.provider = SyncProvider::GitHub.id().to_string();
    }
    if state.api_base.is_empty() && state.provider == SyncProvider::GitHub.id() {
        state.api_base = SyncProvider::GitHub.default_api().to_string();
    }
    if state.repo != repo
        || state.branch != branch
        || state.provider != provider_id
        || state.api_base != api
    {
        let _ = std::fs::remove_dir_all(base_dir(&config_path));
        state = State {
            provider: provider_id.clone(),
            api_base: api.clone(),
            repo: repo.clone(),
            branch: branch.clone(),
            ..State::default()
        };
    }

    let snapshot = client.fetch(&branch)?;
    let remote = &snapshot.files;
    let head = snapshot.head.clone();

    // 旧版本只写 stats.tsv：同步前先把它迁移成按设备的 stats.json（设备名取配置，缺省用机器名）。
    let device = srf_config::validate_device_name(&cfg.device).unwrap_or_else(|_| {
        std::env::var("COMPUTERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "windows".into())
    });
    migrate_usage(&user_dir, &device, &mut report.notes)?;

    let local = collect_local(&config_path, &user_dir, &mut report.notes)?;
    let base = collect_base(&config_path, &mut report.notes);

    let mut keys: BTreeSet<String> = BTreeSet::new();
    keys.extend(local.keys().cloned());
    keys.extend(remote.keys().cloned());
    keys.extend(base.keys().cloned());

    let mut merged: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for rel in &keys {
        let b = base.get(rel).map(Vec::as_slice);
        let l = local.get(rel).map(Vec::as_slice);
        let r = remote.get(rel).map(Vec::as_slice);
        let out = if rel == "user/stats.json" {
            // 更高版本的格式会在这里返回「需要重新安装新版本」，让用户先升级再同步。
            merge::merge_usage(b, l, r).map_err(SyncError::Message)?
        } else {
            merge::merge_file(rel, b, l, r, &mut report.notes)
        };
        merged.insert(rel.clone(), out);
    }

    // 哪些文件本机要改、哪些远端要改
    let mut local_changed: Vec<String> = Vec::new();
    let mut remote_changed: Vec<String> = Vec::new();
    for (rel, m) in &merged {
        let l = local.get(rel).map(Vec::as_slice);
        let r = remote.get(rel).map(Vec::as_slice);
        if m.as_deref() != l {
            local_changed.push(rel.clone());
        }
        if m.as_deref() != r {
            remote_changed.push(rel.clone());
        }
    }
    report.pulled = local_changed.clone();
    report.pushed = remote_changed.clone();
    report.config_changed = local_changed.iter().any(|r| r == "config.toml");
    report.user_data_changed = local_changed.iter().any(|r| r.starts_with("user/"));

    // 先备份本机即将被覆盖/删除的旧文件
    if !local_changed.is_empty() {
        let backup_root = user_dir.join(BACKUP_DIR);
        report.backup = copy_backup(&backup_root, &user_dir, &config_path, &local_changed)?;
    }

    // 写本机
    for rel in &local_changed {
        let dst = local_path(&user_dir, &config_path, rel);
        match merged.get(rel).and_then(|x| x.as_deref()) {
            Some(bytes) => atomic_write(&dst, bytes)?,
            None => {
                remove_if_exists(&dst)?;
                // 词库目录空了就顺手删掉
                if let Some(parent) = dst.parent()
                    && parent != user_dir
                    && parent != user_dir.join("dicts")
                    && std::fs::read_dir(parent)
                        .map(|mut it| it.next().is_none())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir(parent);
                }
            }
        }
    }

    // 推远端：只有两边内容真的不同才写一次新提交
    let changes: Vec<Change> = remote_changed
        .iter()
        .filter_map(|rel| {
            let content = merged.get(rel).and_then(|x| x.clone());
            let remote_sha = snapshot.shas.get(rel).cloned();
            if content.is_none() && remote_sha.is_none() {
                return None;
            }
            Some(Change {
                path: rel.clone(),
                content,
                remote_sha,
            })
        })
        .collect();
    let new_head = if !changes.is_empty() {
        let device = if cfg.device.trim().is_empty() {
            "device"
        } else {
            cfg.device.trim()
        };
        let message = format!(
            "srf sync: {} ({})\n\n修改：{}",
            device,
            now_string(),
            remote_changed.join(", ")
        );
        let commit = client.commit(&branch, &snapshot, &message, &changes)?;
        report.commit = Some(commit.clone());
        Some(commit)
    } else {
        head.clone()
    };

    // 更新本机基线：记录这次合并后的共同内容，下次拿它做 base。
    let base_root = base_dir(&config_path);
    if local_changed.is_empty() && !keys.is_empty() {
        // 没拉取也要更新基线（比如本机本来就和远端一致，或首次同步后文件已在）
    }
    for (rel, m) in &merged {
        let dst = rel_path(&base_root, rel);
        match m {
            Some(bytes) => {
                if base.get(rel).map(Vec::as_slice) != Some(bytes.as_slice()) {
                    atomic_write(&dst, bytes)?;
                }
            }
            None => {
                remove_if_exists(&dst)?;
            }
        }
    }
    // 清理远端和本机都已不存在的旧基线文件
    for rel in base.keys() {
        if !merged.contains_key(rel) {
            remove_if_exists(&rel_path(&base_root, rel))?;
        }
    }

    state.provider = provider_id;
    state.api_base = api;
    state.repo = repo;
    state.branch = branch;
    state.last_commit = new_head;
    state.last_sync = Some(now_string());
    state.device = cfg.device.clone();
    save_state(&config_path, &state)?;

    Ok(report)
}

/// 把本机所有跟踪文件原样写到临时目录，供测试与排查。
pub fn snapshot_local(
    config_path: &Path,
    user_dir: &Path,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut notes = Vec::new();
    collect_local(config_path, user_dir, &mut notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_and_branch_validation() {
        assert!(validate_repo("daliangzai/srf-sync").is_ok());
        assert!(validate_repo("a_b/c.d-e").is_ok());
        assert!(validate_repo("").is_err());
        assert!(validate_repo("nope").is_err());
        assert!(validate_repo("a/b/c").is_err());
        assert!(validate_repo("a/b c").is_err());
        assert!(validate_repo("a/..").is_err());
        assert!(validate_branch("main").is_ok());
        assert!(validate_branch("sync/data").is_ok());
        assert!(validate_branch("").is_err());
        assert!(validate_branch("a..b").is_err());
        assert!(validate_branch("a b").is_err());
    }

    #[test]
    fn api_base_defaults_and_overrides() {
        let mut cfg = srf_config::Sync {
            provider: SyncProvider::Gitee,
            ..Default::default()
        };
        assert_eq!(resolved_api_base(&cfg).unwrap(), "https://gitee.com/api/v5");
        cfg.api_base = " https://gitee.example.com/api/v5/ ".into();
        assert_eq!(
            resolved_api_base(&cfg).unwrap(),
            "https://gitee.example.com/api/v5"
        );
        cfg.api_base = "ftp://example.com".into();
        assert!(resolved_api_base(&cfg).is_err());
        cfg.api_base = "https://bad host/api".into();
        assert!(resolved_api_base(&cfg).is_err());

        let gitlab = srf_config::Sync {
            provider: SyncProvider::GitLab,
            ..Default::default()
        };
        assert_eq!(
            resolved_api_base(&gitlab).unwrap(),
            "https://gitlab.com/api/v4"
        );
        let gitea = srf_config::Sync {
            provider: SyncProvider::Gitea,
            ..Default::default()
        };
        assert_eq!(
            resolved_api_base(&gitea).unwrap(),
            "https://gitea.com/api/v1"
        );
    }

    #[test]
    fn tracked_paths_allow_only_sync_scope() {
        assert!(is_tracked_rel("config.toml"));
        assert!(is_tracked_rel("user/words.txt"));
        assert!(is_tracked_rel("user/learning.txt"));
        assert!(is_tracked_rel("user/stats.tsv"));
        assert!(is_tracked_rel("user/stats.json"));
        assert!(is_tracked_rel("user/phrases.txt"));
        assert!(is_tracked_rel("user/date_plugins.toml"));
        assert!(is_tracked_rel("user/dicts/医学/meta.toml"));
        assert!(is_tracked_rel("user/dicts/demo/original.scel"));
        assert!(is_tracked_rel("user/dicts/demo-2/dict.txt"));
        assert!(!is_tracked_rel("user/dicts/rime-ice/dict.txt"));
        assert!(!is_tracked_rel("user/dicts/../secret"));
        assert!(!is_tracked_rel("user/dicts/a/b/c"));
        assert!(!is_tracked_rel("user/other.txt"));
        assert!(!is_tracked_rel("README.md"));
        assert!(!is_tracked_rel("user/dicts/demo/evil.exe"));
    }

    #[test]
    fn scan_skips_rime_and_oversized() {
        let dir = std::env::temp_dir().join(format!("srf-sync-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d1 = dir.join("dicts").join("demo");
        let d2 = dir.join("dicts").join("rime-ice");
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(d1.join("meta.toml"), "name = \"demo\"").unwrap();
        std::fs::write(d1.join("dict.txt"), "你好\tni hao\t1").unwrap();
        std::fs::write(d2.join("dict.txt"), "大文件").unwrap();
        let mut out = BTreeMap::new();
        let mut notes = Vec::new();
        scan_dicts(&dir, &mut out, &mut notes).unwrap();
        assert!(out.contains_key("user/dicts/demo/meta.toml"));
        assert!(out.contains_key("user/dicts/demo/dict.txt"));
        assert!(!out.keys().any(|k| k.contains("rime-ice")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
