//! GitHub 仓库同步：把配置、用户词库、学习记录、统计和自建导入词库存进
//! 用户自己的一个仓库里，多台机器之间双向合并。
//!
//! 传输只靠系统自带的 `curl.exe`（和 `rime_ice.rs` 同一思路，不引 HTTP 库），
//! 走 GitHub 的 Git Data API：一次同步最多一个提交，仓库里与输入法无关的文件
//! 原样保留。访问令牌用 DPAPI 加密存本机，不写进 `config.toml` 也不进命令行参数。
//!
//! 冲突处理见 `merge.rs`：按文件结构做三方合并，合并前把本机旧文件备份到
//! `<user_dir>\sync-backup\<时间>\`。

pub mod b64;
pub mod merge;
pub mod token;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// 单个导入词库文件参与同步的大小上限：超过的多半是原始大词库文件，
/// 让它在各台机器上各自导入更好，免得每次同步都搬几 MB。
pub const MAX_DICT_FILE: u64 = 8 * 1024 * 1024;

/// 同步资料根目录名（相对于 `user_dir`）。
pub const BACKUP_DIR: &str = "sync-backup";

static REQ_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("还没有保存 GitHub 访问令牌：先运行 `srf sync login` 或在设置里填入")]
    MissingToken,
    #[error("还没有填写同步仓库（格式 owner/repo）")]
    MissingRepo,
    #[error("{0}")]
    Message(String),
}

impl From<serde_json::Error> for SyncError {
    fn from(err: serde_json::Error) -> Self {
        SyncError::Message(format!("解析 GitHub 返回内容失败：{err}"))
    }
}

// ---------------------------------------------------------------- 本地状态

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct State {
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
    LocalStatus {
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

// ---------------------------------------------------------------- GitHub API

struct Client {
    token: String,
    repo: String,
    api: String,
    work_dir: PathBuf,
}

impl Client {
    fn new(token: String, repo: String, config_path: &Path) -> Self {
        let api = std::env::var("SRF_GITHUB_API")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://api.github.com".into());
        Self {
            token,
            repo,
            api: api.trim_end_matches('/').to_string(),
            work_dir: state_dir(config_path),
        }
    }

    /// 发一次请求，返回 (HTTP 状态码, 响应文本)。curl 自身失败（网络错误）才返回 Err。
    fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String), SyncError> {
        let url = format!("{}{}", self.api, path);
        let mut cmd = Command::new("curl.exe");
        cmd.arg("-sS")
            .arg("--connect-timeout")
            .arg("10")
            .arg("--max-time")
            .arg("120")
            .arg("-X")
            .arg(method)
            .arg("-K")
            .arg("-")
            .arg("-H")
            .arg("User-Agent: DLZ-SRF")
            .arg("-H")
            .arg("Accept: application/vnd.github+json")
            .arg("-H")
            .arg("X-GitHub-Api-Version: 2022-11-28")
            .arg("-w")
            .arg("\n%{http_code}");
        let mut body_path: Option<PathBuf> = None;
        if let Some(data) = body {
            std::fs::create_dir_all(&self.work_dir)?;
            let path = self.work_dir.join(format!(
                "req-{}-{}.json",
                std::process::id(),
                REQ_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, data)?;
            cmd.arg("-H")
                .arg("Content-Type: application/json")
                .arg("--data-binary")
                .arg(format!("@{}", path.display()));
            body_path = Some(path);
        }
        cmd.arg(&url);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            SyncError::Message(format!("启动 curl.exe 失败：{e}（本机缺少可用的 curl？）"))
        })?;
        if let Some(mut stdin) = child.stdin.take() {
            // 令牌走 stdin 的 curl 配置，不出现在进程命令行里。
            let auth = format!("header = \"Authorization: Bearer {}\"\n", self.token);
            let _ = stdin.write_all(auth.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|e| SyncError::Message(format!("等待 curl 请求失败：{e}")))?;
        if let Some(path) = body_path {
            let _ = std::fs::remove_file(path);
        }
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let brief: String = err.trim().chars().take(300).collect();
            return Err(SyncError::Message(format!("curl 请求失败：{brief}")));
        }
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let (body_text, status) = text
            .rsplit_once('\n')
            .ok_or_else(|| SyncError::Message("curl 没有返回 HTTP 状态码".into()))?;
        let status: u16 = status
            .trim()
            .parse()
            .map_err(|_| SyncError::Message(format!("curl 返回了无法识别的状态码：{status}")))?;
        Ok((status, body_text.to_string()))
    }

    fn json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), SyncError> {
        let encoded = match body {
            Some(v) => Some(serde_json::to_vec(v)?),
            None => None,
        };
        let (status, text) = self.raw(method, path, encoded.as_deref())?;
        let value: Value = if text.trim().is_empty() {
            Value::Null
        } else {
            match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => Value::String(text),
            }
        };
        Ok((status, value))
    }

    fn api_message(value: &Value) -> String {
        value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("未知错误")
            .to_string()
    }

    fn expect(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        ok: &[u16],
    ) -> Result<Value, SyncError> {
        let (status, value) = self.json(method, path, body)?;
        if ok.contains(&status) {
            return Ok(value);
        }
        let msg = Self::api_message(&value);
        let hint = match status {
            401 => "访问令牌无效或已过期，重新运行 `srf sync login` 或在设置里更新令牌",
            403 => "GitHub 拒绝访问：令牌权限不足或触发了速率限制",
            404 => "GitHub 找不到仓库、分支或对象：检查仓库名、分支名与令牌权限",
            409 => "仓库是空的或发生冲突",
            422 => "GitHub 拒绝了提交内容",
            _ => "GitHub 返回错误",
        };
        let hint = if msg.to_lowercase().contains("fast forward") {
            "同步期间远端有新提交，请重试一次"
        } else {
            hint
        };
        Err(SyncError::Message(format!(
            "{hint}（HTTP {status}）：{msg}"
        )))
    }

    fn whoami(&self) -> Result<String, SyncError> {
        let v = self.expect("GET", "/user", None, &[200])?;
        v.get("login")
            .and_then(|x| x.as_str())
            .map(str::to_string)
            .ok_or_else(|| SyncError::Message("GitHub 返回的用户信息里没有 login".into()))
    }

    fn ref_path(&self, branch: &str) -> String {
        format!("/repos/{}/git/ref/heads/{}", self.repo, branch)
    }

    /// 取分支头 commit；仓库为空返回 `Ok(None)`，分支不存在报错。
    fn head(&self, branch: &str) -> Result<Option<String>, SyncError> {
        let (status, value) = self.json("GET", &self.ref_path(branch), None)?;
        if status == 200 {
            let sha = value
                .get("object")
                .and_then(|o| o.get("sha"))
                .and_then(|s| s.as_str())
                .ok_or_else(|| SyncError::Message("分支引用里没有 commit sha".into()))?;
            return Ok(Some(sha.to_string()));
        }
        if matches!(status, 404 | 409) {
            // 先确认仓库本身可见：仓库名写错、私有仓库没给令牌权限也会是 404。
            let (rs, info) = self.json("GET", &format!("/repos/{}", self.repo), None)?;
            if rs != 200 {
                return Err(SyncError::Message(format!(
                    "找不到仓库 {} 或访问令牌没有权限（HTTP {rs}）：{}",
                    self.repo,
                    Self::api_message(&info)
                )));
            }
            // 空仓库：列出全部引用区分「空仓库」与「分支名不存在」。
            let (s2, refs) = self.json("GET", &format!("/repos/{}/git/refs", self.repo), None)?;
            if s2 == 200 && refs.as_array().map(|a| a.is_empty()).unwrap_or(false) {
                return Ok(None);
            }
            if s2 == 409 && Self::api_message(&refs).to_lowercase().contains("empty") {
                return Ok(None);
            }
            return Err(SyncError::Message(format!(
                "仓库 {} 里没有分支「{branch}」：检查分支名，或先用 GitHub 初始化仓库（带一个 README 即可）",
                self.repo
            )));
        }
        let msg = Self::api_message(&value);
        Err(SyncError::Message(format!(
            "读取分支「{branch}」失败（HTTP {status}）：{msg}"
        )))
    }

    fn commit_tree(&self, commit: &str) -> Result<String, SyncError> {
        let v = self.expect(
            "GET",
            &format!("/repos/{}/git/commits/{commit}", self.repo),
            None,
            &[200],
        )?;
        v.get("tree")
            .and_then(|t| t.get("sha"))
            .and_then(|s| s.as_str())
            .map(str::to_string)
            .ok_or_else(|| SyncError::Message("commit 里没有 tree sha".into()))
    }

    /// 递归树里的所有 blob：相对路径 → blob sha。
    fn tree_blobs(&self, tree: &str) -> Result<BTreeMap<String, String>, SyncError> {
        let v = self.expect(
            "GET",
            &format!("/repos/{}/git/trees/{tree}?recursive=1", self.repo),
            None,
            &[200],
        )?;
        if v.get("truncated").and_then(|x| x.as_bool()) == Some(true) {
            return Err(SyncError::Message(
                "仓库目录树太大，GitHub 的递归列表被截断了；请换一个专用的小仓库".into(),
            ));
        }
        let mut out = BTreeMap::new();
        if let Some(items) = v.get("tree").and_then(|t| t.as_array()) {
            for item in items {
                if item.get("type").and_then(|t| t.as_str()) != Some("blob") {
                    continue;
                }
                let (Some(path), Some(sha)) = (
                    item.get("path").and_then(|p| p.as_str()),
                    item.get("sha").and_then(|s| s.as_str()),
                ) else {
                    continue;
                };
                if is_tracked_rel(path) {
                    out.insert(path.to_string(), sha.to_string());
                }
            }
        }
        Ok(out)
    }

    fn blob(&self, sha: &str) -> Result<Vec<u8>, SyncError> {
        let v = self.expect(
            "GET",
            &format!("/repos/{}/git/blobs/{sha}", self.repo),
            None,
            &[200],
        )?;
        let encoding = v
            .get("encoding")
            .and_then(|e| e.as_str())
            .unwrap_or("base64");
        if encoding != "base64" {
            return Err(SyncError::Message(format!(
                "不支持的 blob 编码：{encoding}"
            )));
        }
        let content = v
            .get("content")
            .and_then(|c| c.as_str())
            .ok_or_else(|| SyncError::Message("blob 响应里没有 content".into()))?;
        b64::decode(content).map_err(SyncError::Message)
    }

    fn create_blob(&self, data: &[u8]) -> Result<String, SyncError> {
        let body = json!({
            "content": b64::encode(data),
            "encoding": "base64",
        });
        let v = self.expect(
            "POST",
            &format!("/repos/{}/git/blobs", self.repo),
            Some(&body),
            &[201, 200],
        )?;
        v.get("sha")
            .and_then(|s| s.as_str())
            .map(str::to_string)
            .ok_or_else(|| SyncError::Message("创建 blob 后没有拿到 sha".into()))
    }

    fn create_tree(&self, base_tree: Option<&str>, entries: &[Value]) -> Result<String, SyncError> {
        let mut body = json!({ "tree": entries });
        if let Some(base) = base_tree {
            body["base_tree"] = json!(base);
        }
        let v = self.expect(
            "POST",
            &format!("/repos/{}/git/trees", self.repo),
            Some(&body),
            &[201, 200],
        )?;
        v.get("sha")
            .and_then(|s| s.as_str())
            .map(str::to_string)
            .ok_or_else(|| SyncError::Message("创建 tree 后没有拿到 sha".into()))
    }

    fn create_commit(
        &self,
        message: &str,
        tree: &str,
        parent: Option<&str>,
    ) -> Result<String, SyncError> {
        let mut body = json!({
            "message": message,
            "tree": tree,
        });
        if let Some(parent) = parent {
            body["parents"] = json!([parent]);
        }
        let v = self.expect(
            "POST",
            &format!("/repos/{}/git/commits", self.repo),
            Some(&body),
            &[201, 200],
        )?;
        v.get("sha")
            .and_then(|s| s.as_str())
            .map(str::to_string)
            .ok_or_else(|| SyncError::Message("创建 commit 后没有拿到 sha".into()))
    }

    fn update_or_create_ref(&self, branch: &str, sha: &str, exists: bool) -> Result<(), SyncError> {
        if exists {
            let body = json!({ "sha": sha, "force": false });
            self.expect(
                "PATCH",
                &format!("/repos/{}/git/refs/heads/{branch}", self.repo),
                Some(&body),
                &[200],
            )?;
        } else {
            let body = json!({ "ref": format!("refs/heads/{branch}"), "sha": sha });
            self.expect(
                "POST",
                &format!("/repos/{}/git/refs", self.repo),
                Some(&body),
                &[201, 200],
            )?;
        }
        Ok(())
    }
}

/// 验证令牌并返回对应的 GitHub 用户名。
pub fn verify_token(token: &str) -> Result<String, SyncError> {
    let token = token::validate_token(token)?;
    // Client 只需要 base API 与临时工作目录；用系统临时目录即可。
    let tmp = std::env::temp_dir().join("srf-sync-verify-config.toml");
    let client = Client::new(token, String::new(), &tmp);
    client.whoami()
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

    // 换了仓库或分支：旧基线不再适用，清掉，按首次同步处理。
    let mut state = load_state(&config_path);
    if state.repo != repo || state.branch != branch {
        let _ = std::fs::remove_dir_all(base_dir(&config_path));
        state = State {
            repo: repo.clone(),
            branch: branch.clone(),
            ..State::default()
        };
    }

    let client = Client::new(token, repo.clone(), &config_path);
    let head = client.head(&branch)?;
    let (base_tree, tree_sha, remote_blobs) = match &head {
        Some(commit) => {
            let tree = client.commit_tree(commit)?;
            let blobs = client.tree_blobs(&tree)?;
            (Some(tree.clone()), Some(tree), blobs)
        }
        None => (None, None, BTreeMap::new()),
    };

    // 远端内容：只取同步范围内的 blob。
    let mut remote: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel, sha) in &remote_blobs {
        remote.insert(rel.clone(), client.blob(sha)?);
    }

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
        let notes_before = report.notes.len();
        let out = merge::merge_file(rel, b, l, r, &mut report.notes);
        if let Some(extra) = report.notes.get(notes_before..) {
            let _ = extra;
        }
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

    // 推远端：只有两边内容真的不同才写成新树
    let mut tree_entries: Vec<Value> = Vec::new();
    for rel in &remote_changed {
        let r = remote.get(rel).map(Vec::as_slice);
        match merged.get(rel).and_then(|x| x.as_deref()) {
            Some(bytes) => {
                let sha = client.create_blob(bytes)?;
                tree_entries.push(json!({
                    "path": rel,
                    "mode": "100644",
                    "type": "blob",
                    "sha": sha,
                }));
            }
            None => {
                if r.is_some() {
                    tree_entries.push(json!({
                        "path": rel,
                        "mode": "100644",
                        "type": "blob",
                        "sha": null,
                    }));
                }
            }
        }
    }

    let new_head = if !tree_entries.is_empty() {
        let new_tree = client.create_tree(base_tree.as_deref(), &tree_entries)?;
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
        let commit = client.create_commit(&message, &new_tree, head.as_deref())?;
        client.update_or_create_ref(&branch, &commit, head.is_some())?;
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
    if let Some(tree) = tree_sha {
        let _ = tree;
    }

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
    fn tracked_paths_allow_only_sync_scope() {
        assert!(is_tracked_rel("config.toml"));
        assert!(is_tracked_rel("user/words.txt"));
        assert!(is_tracked_rel("user/learning.txt"));
        assert!(is_tracked_rel("user/stats.tsv"));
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
