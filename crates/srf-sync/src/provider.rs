//! 各 git 源（GitHub / Gitee / GitLab / Gitea）的远端读写封装。
//!
//! 传输统一走系统自带的 `curl.exe`，令牌通过 stdin 的 curl 配置传入，
//! 不出现在命令行参数里。对外只暴露四种操作：校验令牌、读当前分支快照、
//! 一次批量提交、读取生效的 API 根地址。

use crate::{SyncError, b64, is_tracked_rel};
use serde_json::{Value, json};
use srf_config::{Sync as SyncConfig, SyncProvider};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static REQ_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 列目录树时最多翻的页数，防止异常响应把同步卡死。
const MAX_TREE_PAGES: usize = 100;
/// 每页拿多少条目录项（GitLab / Gitea）。
const TREE_PAGE_SIZE: usize = 100;

/// 校验并规范化自定义 API 根地址（去掉尾部斜杠）。
pub fn validate_api_base(raw: &str) -> Result<String, SyncError> {
    let base = raw.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(SyncError::Message("API 地址不能为空".into()));
    }
    let rest = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Err(SyncError::Message(format!(
            "API 地址要以 https:// 或 http:// 开头：{base}"
        )));
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(SyncError::Message(format!("API 地址不完整：{base}")));
    }
    if base
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\\')
    {
        return Err(SyncError::Message(format!(
            "API 地址里不能有空格、引号或控制字符：{base}"
        )));
    }
    Ok(base.to_string())
}

/// 这次同步实际要用的 API 根地址：自定义地址优先；GitHub 仍兼容
/// `SRF_GITHUB_API` 环境变量（测试与高级用法）；其余用服务商默认地址。
pub fn resolve_api(cfg: &SyncConfig) -> Result<String, SyncError> {
    let custom = cfg.api_base.trim();
    let raw = if !custom.is_empty() {
        custom.to_string()
    } else if cfg.provider == SyncProvider::GitHub {
        std::env::var("SRF_GITHUB_API")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cfg.provider.default_api().to_string())
    } else {
        cfg.provider.default_api().to_string()
    };
    validate_api_base(&raw)
}

/// 一次同步要写进远端的单个文件变化。
#[derive(Debug, Clone)]
pub struct Change {
    pub path: String,
    /// `Some` 新建或更新；`None` 删除。
    pub content: Option<Vec<u8>>,
    /// 远端当前该文件的 blob sha；新建时为 `None`，Gitea 更新/删除时必需。
    pub remote_sha: Option<String>,
}

/// 远端当前分支的快照：只含参与同步的路径。
pub struct RemoteSnapshot {
    /// 分支头 commit；空仓库为 `None`。
    pub head: Option<String>,
    /// 相对路径 → 文件内容（仅同步范围内的文件）。
    pub files: BTreeMap<String, Vec<u8>>,
    /// 相对路径 → 远端 blob sha（与 `files` 的键一致）。
    pub shas: BTreeMap<String, String>,
    /// GitHub 的 tree sha，提交新树时作 `base_tree`。
    pub tree: Option<String>,
}

impl RemoteSnapshot {
    fn empty() -> Self {
        Self {
            head: None,
            files: BTreeMap::new(),
            shas: BTreeMap::new(),
            tree: None,
        }
    }
}

/// 访问远端的路由。系统代理下的大请求在部分代理节点上会被改成 401，
/// 直连常常又快又稳；所以代理存在时按「直连 → DoH 直连（绕过被 hosts 指到
/// 127.0.0.1 的域名）→ 系统代理」探测一次并记住可用的那条。
#[derive(Debug, Clone, PartialEq)]
enum Route {
    /// 不走代理，走系统 DNS（含 hosts）。
    Direct,
    /// 不走代理，用 DoH 解析域名（curl `--doh-url`）。
    DirectDoh(String),
    /// 不走代理，把域名固定解析到探测到的 IP（`--resolve`），后续请求不再重复 DoH。
    Resolve(String),
    /// 走系统代理。
    Proxy(String),
}

const DOH_URL: &str = "https://doh.pub/dns-query";

enum RouteChoice {
    Route(Route),
    Response(u16, String),
}

pub struct Client {
    provider: SyncProvider,
    token: String,
    repo: String,
    api: String,
    work_dir: PathBuf,
    route: std::sync::Mutex<Option<Route>>,
}

impl Client {
    pub fn new(
        token: String,
        repo: String,
        cfg: &SyncConfig,
        work_dir: PathBuf,
    ) -> Result<Self, SyncError> {
        let api = resolve_api(cfg)?;
        Ok(Self {
            provider: cfg.provider,
            token,
            repo,
            api,
            work_dir,
            route: std::sync::Mutex::new(None),
        })
    }

    pub fn provider(&self) -> SyncProvider {
        self.provider
    }

    pub fn api(&self) -> &str {
        &self.api
    }

    /// 构造 curl `-K -` 用的鉴权配置行。
    fn auth_config(&self) -> String {
        match self.provider {
            SyncProvider::GitHub | SyncProvider::Gitee => {
                format!("header = \"Authorization: Bearer {}\"\n", self.token)
            }
            SyncProvider::GitLab => format!("header = \"PRIVATE-TOKEN: {}\"\n", self.token),
            SyncProvider::Gitea => format!("header = \"Authorization: token {}\"\n", self.token),
        }
    }

    fn is_loopback_api(&self) -> bool {
        ["http://127.", "http://localhost", "http://[::1]"]
            .iter()
            .any(|prefix| self.api.starts_with(prefix))
    }

    /// 从 API 根地址取 host 与端口（给 `curl --resolve` 用）。
    fn api_host_port(&self) -> (String, u16) {
        let rest = self.api.split("://").nth(1).unwrap_or("");
        let authority = rest.split('/').next().unwrap_or("");
        match authority.rsplit_once(':') {
            Some((host, port)) => (
                host.to_string(),
                port.parse::<u16>()
                    .unwrap_or(if self.api.starts_with("https://") {
                        443
                    } else {
                        80
                    }),
            ),
            None => (
                authority.to_string(),
                if self.api.starts_with("https://") {
                    443
                } else {
                    80
                },
            ),
        }
    }

    /// 发一次请求，返回 (HTTP 状态码, 响应文本)。curl 自身失败（网络错误）才返回 Err。
    /// 对网络抖动、401/429/5xx 做几次短暂重试，避免一次同步中途被代理掉线打断。
    fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String), SyncError> {
        let route = match self.resolve_route(method, path, body)? {
            RouteChoice::Route(route) => route,
            // 所有路由都给出可重试状态（多半是令牌无效/限流），交回上层统一报错。
            RouteChoice::Response(status, text) => return Ok((status, text)),
        };
        let result = self.raw_with_retry(&route, method, path, body);
        if result.is_err() && !self.is_loopback_api() {
            // 缓存的路由彻底失效(比如代理节点挂了)：清掉，下次请求重新探测。
            if let Ok(mut guard) = self.route.lock() {
                *guard = None;
            }
        }
        result
    }

    /// 首次请求时按可用性挑一条路由并记住；本机回环地址(测试 mock)始终直连。
    fn resolve_route(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<RouteChoice, SyncError> {
        if self.is_loopback_api() {
            return Ok(RouteChoice::Route(Route::Direct));
        }
        let mut guard = match self.route.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if let Some(route) = guard.clone() {
            return Ok(RouteChoice::Route(route));
        }
        let mut candidates = vec![Route::Direct, Route::DirectDoh(DOH_URL.to_string())];
        if let Some(proxy) = system_proxy() {
            candidates.push(Route::Proxy(proxy));
        }
        let mut last_response: Option<(u16, String)> = None;
        let mut last_err: Option<SyncError> = None;
        for route in candidates {
            match self.raw_once(&route, method, path, body) {
                Ok((status, text, remote_ip)) => {
                    if !Self::is_retryable_status(status, &text) {
                        let chosen = match &route {
                            // 记住探测到的 IP，后续请求不再每次做 DoH 解析。
                            Route::DirectDoh(_) if !remote_ip.is_empty() && remote_ip != "::1" => {
                                Route::Resolve(remote_ip)
                            }
                            other => other.clone(),
                        };
                        *guard = Some(chosen.clone());
                        return Ok(RouteChoice::Route(chosen));
                    }
                    last_response = Some((status, text));
                }
                Err(e) => last_err = Some(e),
            }
        }
        if let Some((status, text)) = last_response {
            return Ok(RouteChoice::Response(status, text));
        }
        Err(last_err.unwrap_or_else(|| SyncError::Message("网络请求失败".into())))
    }

    fn is_retryable_status(status: u16, text: &str) -> bool {
        let limited = status == 403 && {
            let lower = text.to_ascii_lowercase();
            lower.contains("rate limit") || lower.contains("abuse")
        };
        matches!(status, 401 | 429 | 500 | 502 | 503 | 504) || limited
    }

    fn raw_with_retry(
        &self,
        route: &Route,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String), SyncError> {
        let mut last_err: Option<SyncError> = None;
        const ATTEMPTS: u32 = 5;
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                // 指数退避：偶发的 401、限流与断连通常过一两秒就恢复。
                let backoff = 800u64 << attempt.min(4);
                std::thread::sleep(std::time::Duration::from_millis(backoff));
            }
            match self.raw_once(route, method, path, body) {
                Ok((status, text, _)) => {
                    if Self::is_retryable_status(status, &text) && attempt + 1 < ATTEMPTS {
                        // GitHub 次级速率限制要求「等几分钟」，普通抖动一两秒就够。
                        let wait = if matches!(status, 403 | 429) {
                            15_000u64 << attempt.min(2)
                        } else {
                            800u64 << attempt.min(4)
                        };
                        std::thread::sleep(std::time::Duration::from_millis(wait));
                        last_err = Some(SyncError::Message(format!("HTTP {status}")));
                        continue;
                    }
                    return Ok((status, text));
                }
                Err(e) if attempt + 1 < ATTEMPTS => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| SyncError::Message("网络请求失败".into())))
    }

    fn raw_once(
        &self,
        route: &Route,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String, String), SyncError> {
        let url = format!("{}{}", self.api, path);
        let mut cmd = Command::new("curl.exe");
        cmd.arg("-sS")
            .arg("--connect-timeout")
            .arg("10")
            .arg("--max-time")
            .arg(if body.is_some() { "600" } else { "120" });
        // 环境变量没设代理时沿用 Windows 当前用户的系统代理，从资源管理器/托盘启动的程序也能联网。
        // 本机回环地址（测试用的 mock 服务）不走代理。
        let loopback = self.is_loopback_api();
        if !loopback {
            match route {
                Route::Direct => {
                    cmd.arg("--noproxy").arg("*");
                }
                Route::DirectDoh(doh) => {
                    cmd.arg("--noproxy").arg("*").arg("--doh-url").arg(doh);
                }
                Route::Resolve(ip) => {
                    let (host, port) = self.api_host_port();
                    cmd.arg("--noproxy")
                        .arg("*")
                        .arg("--resolve")
                        .arg(format!("{host}:{port}:{ip}"));
                }
                Route::Proxy(proxy) => {
                    cmd.arg("--proxy").arg(proxy);
                }
            }
        }
        cmd.arg("-X")
            .arg(method)
            .arg("-K")
            .arg("-")
            .arg("-H")
            .arg("User-Agent: DLZ-SRF")
            .arg("-H");
        match self.provider {
            SyncProvider::GitHub => {
                cmd.arg("Accept: application/vnd.github+json")
                    .arg("-H")
                    .arg("X-GitHub-Api-Version: 2022-11-28");
            }
            _ => {
                cmd.arg("Accept: application/json");
            }
        }
        cmd.arg("-w").arg("\n%{http_code}\n%{remote_ip}");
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
                .arg("-H")
                .arg("Expect:")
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
            let _ = stdin.write_all(self.auth_config().as_bytes());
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
        let (text, remote_ip) = text
            .rsplit_once('\n')
            .ok_or_else(|| SyncError::Message("curl 没有返回远端地址".into()))?;
        let (body_text, status) = text
            .rsplit_once('\n')
            .ok_or_else(|| SyncError::Message("curl 没有返回 HTTP 状态码".into()))?;
        let status: u16 = status
            .trim()
            .parse()
            .map_err(|_| SyncError::Message(format!("curl 返回了无法识别的状态码：{status}")))?;
        Ok((status, body_text.to_string(), remote_ip.trim().to_string()))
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
        if let Some(msg) = value.get("message").and_then(|v| v.as_str()) {
            return msg.to_string();
        }
        if let Some(err) = value.get("error") {
            if let Some(msg) = err.as_str() {
                return msg.to_string();
            }
            if let Some(msg) = err.get("message").and_then(|v| v.as_str()) {
                return msg.to_string();
            }
        }
        "未知错误".to_string()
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
        let name = self.provider.label();
        let hint = match status {
            401 => "访问令牌无效或已过期，重新运行 `srf sync login` 或在设置里更新令牌".to_string(),
            403 => format!("{name} 拒绝访问：令牌权限不足或触发了速率限制"),
            404 => format!("{name} 找不到仓库、分支或对象：检查仓库名、分支名与令牌权限"),
            409 => format!("{name} 仓库是空的或发生冲突"),
            422 => format!("{name} 拒绝了提交内容"),
            _ => format!("{name} 返回错误"),
        };
        let hint = if msg.to_lowercase().contains("fast forward") {
            "同步期间远端有新提交，请重试一次".to_string()
        } else {
            hint
        };
        Err(SyncError::Message(format!(
            "{hint}（HTTP {status}，{method} {path}）：{msg}"
        )))
    }

    /// 验证令牌并返回远端用户名。
    pub fn verify(&self) -> Result<String, SyncError> {
        let v = self.expect("GET", "/user", None, &[200])?;
        v.get("login")
            .or_else(|| v.get("username"))
            .or_else(|| v.get("name"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                SyncError::Message(format!(
                    "{} 返回的用户信息里没有用户名",
                    self.provider.label()
                ))
            })
    }

    /// 读当前分支快照。空仓库返回 `head = None`；分支不存在报错。
    pub fn fetch(&self, branch: &str) -> Result<RemoteSnapshot, SyncError> {
        match self.provider {
            SyncProvider::GitHub => self.fetch_github(branch),
            SyncProvider::Gitee => self.fetch_gitee(branch),
            SyncProvider::GitLab => self.fetch_gitlab(branch),
            SyncProvider::Gitea => self.fetch_gitea(branch),
        }
    }

    /// 把一批文件变化写成远端一次提交，返回新提交 sha。
    pub fn commit(
        &self,
        branch: &str,
        snapshot: &RemoteSnapshot,
        message: &str,
        changes: &[Change],
    ) -> Result<String, SyncError> {
        match self.provider {
            SyncProvider::GitHub => self.commit_github(branch, snapshot, message, changes),
            SyncProvider::Gitee => self.commit_gitee(branch, message, changes),
            SyncProvider::GitLab => self.commit_gitlab(branch, message, changes),
            SyncProvider::Gitea => self.commit_gitea(branch, message, changes),
        }
    }

    /// 读一个 base64 编码的 blob JSON（四种源的响应结构一致）。
    fn blob(&self, path: &str) -> Result<Vec<u8>, SyncError> {
        let v = self.expect("GET", path, None, &[200])?;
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

    fn load_files(
        &self,
        shas: BTreeMap<String, String>,
        blob_path: impl Fn(&str) -> String + Sync,
    ) -> Result<(BTreeMap<String, Vec<u8>>, BTreeMap<String, String>), SyncError> {
        let items: Vec<(&String, &String)> = shas.iter().collect();
        let results = parallel_map(&items, 8, |(_, sha)| self.blob(&blob_path(sha)));
        let mut files = BTreeMap::new();
        for ((rel, _), result) in items.into_iter().zip(results) {
            files.insert(rel.clone(), result?);
        }
        Ok((files, shas))
    }

    // ------------------------------------------------------------ GitHub

    fn github_ref_path(&self, branch: &str) -> String {
        format!("/repos/{}/git/ref/heads/{}", self.repo, branch)
    }

    fn fetch_github(&self, branch: &str) -> Result<RemoteSnapshot, SyncError> {
        let (status, value) = self.json("GET", &self.github_ref_path(branch), None)?;
        let head = if status == 200 {
            let sha = value
                .get("object")
                .and_then(|o| o.get("sha"))
                .and_then(|s| s.as_str())
                .ok_or_else(|| SyncError::Message("分支引用里没有 commit sha".into()))?;
            Some(sha.to_string())
        } else if matches!(status, 404 | 409) {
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
                None
            } else if s2 == 409 && Self::api_message(&refs).to_lowercase().contains("empty") {
                None
            } else {
                return Err(SyncError::Message(format!(
                    "仓库 {} 里没有分支「{branch}」：检查分支名，或先用 GitHub 初始化仓库（带一个 README 即可）",
                    self.repo
                )));
            }
        } else {
            let msg = Self::api_message(&value);
            return Err(SyncError::Message(format!(
                "读取分支「{branch}」失败（HTTP {status}）：{msg}"
            )));
        };

        let Some(commit) = head else {
            return Ok(RemoteSnapshot::empty());
        };
        let v = self.expect(
            "GET",
            &format!("/repos/{}/git/commits/{commit}", self.repo),
            None,
            &[200],
        )?;
        let tree = v
            .get("tree")
            .and_then(|t| t.get("sha"))
            .and_then(|s| s.as_str())
            .ok_or_else(|| SyncError::Message("commit 里没有 tree sha".into()))?;
        let tree_value = self.expect(
            "GET",
            &format!("/repos/{}/git/trees/{tree}?recursive=1", self.repo),
            None,
            &[200],
        )?;
        if tree_value.get("truncated").and_then(|x| x.as_bool()) == Some(true) {
            return Err(SyncError::Message(
                "仓库目录树太大，GitHub 的递归列表被截断了；请换一个专用的小仓库".into(),
            ));
        }
        let mut shas = BTreeMap::new();
        collect_flat_tree(&tree_value, &mut shas);
        let (files, shas) =
            self.load_files(shas, |sha| format!("/repos/{}/git/blobs/{sha}", self.repo))?;
        Ok(RemoteSnapshot {
            head: Some(commit),
            files,
            shas,
            tree: Some(tree.to_string()),
        })
    }

    fn commit_github(
        &self,
        branch: &str,
        snapshot: &RemoteSnapshot,
        message: &str,
        changes: &[Change],
    ) -> Result<String, SyncError> {
        let repo_path = format!("/repos/{}", self.repo);
        // 先把所有要新建的 blob 并发上传（每批最多 4 个），减少代理下逐个等待的时间。
        // 创建 blob 属于 GitHub 的「内容生成」请求，短时间超过约 80 次/分钟会触发
        // 次级速率限制（403），所以按 0.9 秒一个的节奏限速。
        let pace = std::sync::Mutex::new(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now),
        );
        let uploads: Vec<(usize, &[u8])> = changes
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.content.as_deref().map(|b| (i, b)))
            .collect();
        let results = parallel_map(&uploads, 4, |(_, bytes)| {
            {
                let mut next = pace.lock().unwrap_or_else(|e| e.into_inner());
                let now = std::time::Instant::now();
                if *next > now {
                    std::thread::sleep(*next - now);
                }
                *next = std::time::Instant::now() + std::time::Duration::from_millis(900);
            }
            let body = json!({
                "content": b64::encode(bytes),
                "encoding": "base64",
            });
            let v = self.expect(
                "POST",
                &format!("{repo_path}/git/blobs"),
                Some(&body),
                &[201, 200],
            )?;
            v.get("sha")
                .and_then(|s| s.as_str())
                .map(str::to_string)
                .ok_or_else(|| SyncError::Message("创建 blob 后没有拿到 sha".into()))
        });
        let mut blob_shas: Vec<Option<String>> = vec![None; changes.len()];
        for (item, result) in uploads.iter().zip(results) {
            let sha = result.map_err(|e| {
                SyncError::Message(format!(
                    "上传 {}（{} 字节）失败：{e}",
                    changes[item.0].path,
                    changes[item.0].content.as_ref().map(Vec::len).unwrap_or(0)
                ))
            })?;
            blob_shas[item.0] = Some(sha);
        }
        let mut entries: Vec<Value> = Vec::new();
        for (i, change) in changes.iter().enumerate() {
            match &change.content {
                Some(_) => {
                    let sha = blob_shas[i]
                        .as_deref()
                        .ok_or_else(|| SyncError::Message("缺少已上传 blob 的 sha".into()))?;
                    entries.push(json!({
                        "path": change.path,
                        "mode": "100644",
                        "type": "blob",
                        "sha": sha,
                    }));
                }
                None => {
                    if change.remote_sha.is_some() {
                        entries.push(json!({
                            "path": change.path,
                            "mode": "100644",
                            "type": "blob",
                            "sha": null,
                        }));
                    }
                }
            }
        }
        let mut tree_body = json!({ "tree": entries });
        if let Some(base) = &snapshot.tree {
            tree_body["base_tree"] = json!(base);
        }
        let tree_value = self.expect(
            "POST",
            &format!("{repo_path}/git/trees"),
            Some(&tree_body),
            &[201, 200],
        )?;
        let tree_sha = tree_value
            .get("sha")
            .and_then(|s| s.as_str())
            .ok_or_else(|| SyncError::Message("创建 tree 后没有拿到 sha".into()))?;
        let mut commit_body = json!({
            "message": message,
            "tree": tree_sha,
        });
        if let Some(parent) = &snapshot.head {
            commit_body["parents"] = json!([parent]);
        }
        let commit_value = self.expect(
            "POST",
            &format!("{repo_path}/git/commits"),
            Some(&commit_body),
            &[201, 200],
        )?;
        let commit = commit_value
            .get("sha")
            .and_then(|s| s.as_str())
            .ok_or_else(|| SyncError::Message("创建 commit 后没有拿到 sha".into()))?;
        if snapshot.head.is_some() {
            let body = json!({ "sha": commit, "force": false });
            self.expect(
                "PATCH",
                &format!("{repo_path}/git/refs/heads/{branch}"),
                Some(&body),
                &[200],
            )?;
        } else {
            let body = json!({ "ref": format!("refs/heads/{branch}"), "sha": commit });
            self.expect(
                "POST",
                &format!("{repo_path}/git/refs"),
                Some(&body),
                &[201, 200],
            )?;
        }
        Ok(commit.to_string())
    }

    // ------------------------------------------------------------ Gitee

    fn fetch_gitee(&self, branch: &str) -> Result<RemoteSnapshot, SyncError> {
        let (status, value) = self.json(
            "GET",
            &format!("/repos/{}/branches/{}", self.repo, url_encode(branch)),
            None,
        )?;
        let head = if status == 200 {
            let sha = value
                .get("commit")
                .and_then(|c| c.get("sha").and_then(Value::as_str).or_else(|| c.as_str()))
                .or_else(|| value.get("sha").and_then(Value::as_str))
                .ok_or_else(|| SyncError::Message("Gitee 分支信息里没有 commit sha".into()))?;
            Some(sha.to_string())
        } else if status == 404 {
            let (rs, info) = self.json("GET", &format!("/repos/{}", self.repo), None)?;
            if rs != 200 {
                return Err(SyncError::Message(format!(
                    "找不到仓库 {} 或访问令牌没有权限（HTTP {rs}）：{}",
                    self.repo,
                    Self::api_message(&info)
                )));
            }
            let empty = info.get("empty_repo").and_then(Value::as_bool) == Some(true)
                || info
                    .get("default_branch")
                    .map(|b| b.as_str().map(str::is_empty).unwrap_or(true))
                    .unwrap_or(false);
            if empty {
                None
            } else {
                return Err(SyncError::Message(format!(
                    "仓库 {} 里没有分支「{branch}」：检查分支名，或先在 Gitee 初始化仓库（带一个 README 即可）",
                    self.repo
                )));
            }
        } else {
            let msg = Self::api_message(&value);
            return Err(SyncError::Message(format!(
                "读取分支「{branch}」失败（HTTP {status}）：{msg}"
            )));
        };

        let Some(commit) = head else {
            return Ok(RemoteSnapshot::empty());
        };
        let tree_value = self.expect(
            "GET",
            &format!("/repos/{}/git/trees/{commit}?recursive=1", self.repo),
            None,
            &[200],
        )?;
        if tree_value.get("truncated").and_then(|x| x.as_bool()) == Some(true) {
            return Err(SyncError::Message(
                "仓库目录树太大，Gitee 的递归列表被截断了；请换一个专用的小仓库".into(),
            ));
        }
        let mut shas = BTreeMap::new();
        collect_flat_tree(&tree_value, &mut shas);
        let (files, shas) =
            self.load_files(shas, |sha| format!("/repos/{}/git/blobs/{sha}", self.repo))?;
        Ok(RemoteSnapshot {
            head: Some(commit),
            files,
            shas,
            tree: None,
        })
    }

    fn commit_gitee(
        &self,
        branch: &str,
        message: &str,
        changes: &[Change],
    ) -> Result<String, SyncError> {
        let mut actions = Vec::new();
        for change in changes {
            match &change.content {
                Some(bytes) => {
                    actions.push(json!({
                        "action": if change.remote_sha.is_some() { "update" } else { "create" },
                        "path": change.path,
                        "content": b64::encode(bytes),
                        "encoding": "base64",
                    }));
                }
                None => {
                    if change.remote_sha.is_some() {
                        actions.push(json!({
                            "action": "delete",
                            "path": change.path,
                        }));
                    }
                }
            }
        }
        let body = json!({
            "branch": branch,
            "message": message,
            "actions": actions,
        });
        let v = self.expect(
            "POST",
            &format!("/repos/{}/commits", self.repo),
            Some(&body),
            &[201, 200],
        )?;
        commit_sha_from(&v)
            .ok_or_else(|| SyncError::Message("Gitee 创建提交后没有返回 commit sha".into()))
    }

    // ------------------------------------------------------------ GitLab

    fn gitlab_project(&self) -> String {
        url_encode(&self.repo)
    }

    fn fetch_gitlab(&self, branch: &str) -> Result<RemoteSnapshot, SyncError> {
        let pid = self.gitlab_project();
        let (ps, info) = self.json("GET", &format!("/projects/{pid}"), None)?;
        if ps != 200 {
            return Err(SyncError::Message(format!(
                "找不到 GitLab 项目 {} 或访问令牌没有权限（HTTP {ps}）：{}",
                self.repo,
                Self::api_message(&info)
            )));
        }
        if info.get("empty_repo").and_then(Value::as_bool) == Some(true) {
            return Ok(RemoteSnapshot::empty());
        }
        let (bs, binfo) = self.json(
            "GET",
            &format!("/projects/{pid}/repository/branches/{}", url_encode(branch)),
            None,
        )?;
        let head = if bs == 200 {
            let sha = binfo
                .get("commit")
                .and_then(|c| {
                    c.get("id")
                        .and_then(Value::as_str)
                        .or_else(|| c.get("sha").and_then(Value::as_str))
                })
                .or_else(|| binfo.get("commit").and_then(Value::as_str))
                .ok_or_else(|| SyncError::Message("GitLab 分支信息里没有 commit sha".into()))?;
            sha.to_string()
        } else if bs == 404 {
            return Err(SyncError::Message(format!(
                "GitLab 项目 {} 里没有分支「{branch}」：检查分支名，或先初始化仓库（带一个 README 即可）",
                self.repo
            )));
        } else {
            let msg = Self::api_message(&binfo);
            return Err(SyncError::Message(format!(
                "读取分支「{branch}」失败（HTTP {bs}）：{msg}"
            )));
        };

        let mut shas = BTreeMap::new();
        for page in 1..=MAX_TREE_PAGES {
            let path = format!(
                "/projects/{pid}/repository/tree?ref={}&recursive=true&per_page={TREE_PAGE_SIZE}&page={page}",
                url_encode(branch)
            );
            let v = self.expect("GET", &path, None, &[200])?;
            let items = v.as_array().cloned().unwrap_or_default();
            let count = items.len();
            for item in &items {
                if item.get("type").and_then(Value::as_str) != Some("blob") {
                    continue;
                }
                let Some(path) = item.get("path").and_then(Value::as_str) else {
                    continue;
                };
                let Some(sha) = item
                    .get("id")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("sha").and_then(Value::as_str))
                else {
                    continue;
                };
                if is_tracked_rel(path) {
                    shas.insert(path.to_string(), sha.to_string());
                }
            }
            if count < TREE_PAGE_SIZE {
                break;
            }
            if page == MAX_TREE_PAGES {
                return Err(SyncError::Message(
                    "仓库目录树太大，GitLab 的分页列表拿不完；请换一个专用的小仓库".into(),
                ));
            }
        }
        let (files, shas) = self.load_files(shas, |sha| {
            format!("/projects/{pid}/repository/blobs/{sha}")
        })?;
        Ok(RemoteSnapshot {
            head: Some(head),
            files,
            shas,
            tree: None,
        })
    }

    fn commit_gitlab(
        &self,
        branch: &str,
        message: &str,
        changes: &[Change],
    ) -> Result<String, SyncError> {
        let pid = self.gitlab_project();
        let mut actions = Vec::new();
        for change in changes {
            match &change.content {
                Some(bytes) => {
                    actions.push(json!({
                        "action": if change.remote_sha.is_some() { "update" } else { "create" },
                        "file_path": change.path,
                        "content": b64::encode(bytes),
                        "encoding": "base64",
                    }));
                }
                None => {
                    if change.remote_sha.is_some() {
                        actions.push(json!({
                            "action": "delete",
                            "file_path": change.path,
                        }));
                    }
                }
            }
        }
        let body = json!({
            "branch": branch,
            "commit_message": message,
            "actions": actions,
        });
        let v = self.expect(
            "POST",
            &format!("/projects/{pid}/repository/commits"),
            Some(&body),
            &[201, 200],
        )?;
        commit_sha_from(&v)
            .ok_or_else(|| SyncError::Message("GitLab 创建提交后没有返回 commit sha".into()))
    }

    // ------------------------------------------------------------ Gitea

    fn fetch_gitea(&self, branch: &str) -> Result<RemoteSnapshot, SyncError> {
        let (rs, info) = self.json("GET", &format!("/repos/{}", self.repo), None)?;
        if rs != 200 {
            return Err(SyncError::Message(format!(
                "找不到 Gitea 仓库 {} 或访问令牌没有权限（HTTP {rs}）：{}",
                self.repo,
                Self::api_message(&info)
            )));
        }
        if info.get("empty").and_then(Value::as_bool) == Some(true) {
            return Ok(RemoteSnapshot::empty());
        }
        let (bs, binfo) = self.json(
            "GET",
            &format!("/repos/{}/branches/{}", self.repo, url_encode(branch)),
            None,
        )?;
        let head = if bs == 200 {
            let sha = binfo
                .get("commit")
                .and_then(|c| {
                    c.get("id")
                        .and_then(Value::as_str)
                        .or_else(|| c.get("sha").and_then(Value::as_str))
                        .or_else(|| c.as_str())
                })
                .or_else(|| binfo.get("sha").and_then(Value::as_str))
                .ok_or_else(|| SyncError::Message("Gitea 分支信息里没有 commit sha".into()))?;
            sha.to_string()
        } else if bs == 404 {
            let msg = Self::api_message(&binfo);
            if msg.to_lowercase().contains("empty") {
                return Ok(RemoteSnapshot::empty());
            }
            return Err(SyncError::Message(format!(
                "Gitea 仓库 {} 里没有分支「{branch}」：检查分支名，或先初始化仓库（带一个 README 即可）",
                self.repo
            )));
        } else {
            let msg = Self::api_message(&binfo);
            return Err(SyncError::Message(format!(
                "读取分支「{branch}」失败（HTTP {bs}）：{msg}"
            )));
        };

        let mut shas = BTreeMap::new();
        for page in 1..=MAX_TREE_PAGES {
            let path = format!(
                "/repos/{}/git/trees/{head}?recursive=true&per_page={TREE_PAGE_SIZE}&page={page}",
                self.repo
            );
            let v = self.expect("GET", &path, None, &[200])?;
            let truncated = v.get("truncated").and_then(Value::as_bool);
            let items = v
                .get("tree")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let count = items.len();
            for item in &items {
                if item.get("type").and_then(Value::as_str) != Some("blob") {
                    continue;
                }
                let (Some(path), Some(sha)) = (
                    item.get("path").and_then(Value::as_str),
                    item.get("sha").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if is_tracked_rel(path) {
                    shas.insert(path.to_string(), sha.to_string());
                }
            }
            // Gitea 会在响应里带 `truncated` 表明后面还有；没有该字段时按
            // 「本页没满」判断最后一页。不按条数提前停，避免实例把 per_page
            // 调小后悄悄漏掉后面的文件。
            match truncated {
                Some(true) => {}
                Some(false) => break,
                None if count < TREE_PAGE_SIZE => break,
                None => {}
            }
            if page == MAX_TREE_PAGES {
                return Err(SyncError::Message(
                    "仓库目录树太大，Gitea 的分页列表拿不完；请换一个专用的小仓库".into(),
                ));
            }
        }
        let (files, shas) =
            self.load_files(shas, |sha| format!("/repos/{}/git/blobs/{sha}", self.repo))?;
        Ok(RemoteSnapshot {
            head: Some(head),
            files,
            shas,
            tree: None,
        })
    }

    fn commit_gitea(
        &self,
        branch: &str,
        message: &str,
        changes: &[Change],
    ) -> Result<String, SyncError> {
        let mut files = Vec::new();
        for change in changes {
            match &change.content {
                Some(bytes) => {
                    let mut file = json!({
                        "operation": if change.remote_sha.is_some() { "update" } else { "create" },
                        "path": change.path,
                        "content": b64::encode(bytes),
                    });
                    if let Some(sha) = &change.remote_sha {
                        file["sha"] = json!(sha);
                    }
                    files.push(file);
                }
                None => {
                    if let Some(sha) = &change.remote_sha {
                        files.push(json!({
                            "operation": "delete",
                            "path": change.path,
                            "sha": sha,
                        }));
                    }
                }
            }
        }
        let body = json!({
            "branch": branch,
            "message": message,
            "files": files,
        });
        let v = self.expect(
            "POST",
            &format!("/repos/{}/contents", self.repo),
            Some(&body),
            &[201, 200],
        )?;
        commit_sha_from(&v)
            .ok_or_else(|| SyncError::Message("Gitea 创建提交后没有返回 commit sha".into()))
    }
}

/// 用固定数量的工作线程把 `items` 并发映射一遍，结果按原顺序返回。
fn parallel_map<T, R, F>(items: &[T], workers: usize, f: F) -> Vec<Result<R, SyncError>>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R, SyncError> + Sync,
{
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }
    let workers = workers.max(1).min(n);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<Result<R, SyncError>>>> =
        std::sync::Mutex::new((0..n).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let res = f(&items[i]);
                    let mut guard = results.lock().unwrap();
                    guard[i] = Some(res);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.unwrap_or_else(|| Err(SyncError::Message("并发任务未返回结果".into()))))
        .collect()
}

/// 代理地址：优先用环境变量（curl 自己会读）；环境变量没配时读 Windows
/// 当前用户的系统代理（WinINET），这样从资源管理器或托盘启动、没有代理
/// 环境变量的进程也能连上 GitHub。
fn system_proxy() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if std::env::var(key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            return None;
        }
    }
    #[cfg(windows)]
    {
        windows_system_proxy()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
fn windows_system_proxy() -> Option<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::PCWSTR;

    const SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let subkey = wide(SUBKEY);
    let name_enable = wide("ProxyEnable");
    let mut enabled: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(name_enable.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut enabled as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || enabled == 0 {
        return None;
    }
    let name_server = wide("ProxyServer");
    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(name_server.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = ((size as usize) / 2).min(buf.len());
    let raw = String::from_utf16_lossy(&buf[..len]);
    let raw = raw.trim_matches('\0').trim();
    if raw.is_empty() {
        return None;
    }
    let server = if raw.contains('=') {
        let pick = |scheme: &str| {
            raw.split(';')
                .filter_map(|part| part.split_once('='))
                .find(|(s, _)| s.trim().eq_ignore_ascii_case(scheme))
                .map(|(_, addr)| addr.trim().to_string())
        };
        pick("https").or_else(|| pick("http"))?
    } else {
        raw.to_string()
    };
    if server.is_empty() {
        return None;
    }
    Some(if server.contains("://") {
        server
    } else {
        format!("http://{server}")
    })
}

/// 在 URL 路径/查询里安全编码一段文本（保留 RFC 3986 非保留字符）。
pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 从 GitHub 风格的 `{ "tree": [{path,type,sha}...] }` 里收集 tracked blob。
fn collect_flat_tree(value: &Value, out: &mut BTreeMap<String, String>) {
    let Some(items) = value.get("tree").and_then(Value::as_array) else {
        return;
    };
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("blob") {
            continue;
        }
        let (Some(path), Some(sha)) = (
            item.get("path").and_then(Value::as_str),
            item.get("sha").and_then(Value::as_str),
        ) else {
            continue;
        };
        if is_tracked_rel(path) {
            out.insert(path.to_string(), sha.to_string());
        }
    }
}

/// 不同来源的提交响应字段名不一样：GitHub/Gitee 常用 `sha`，GitLab 用 `id`，
/// Gitea 用 `commit.sha`。
fn commit_sha_from(value: &Value) -> Option<String> {
    let pick = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    value
        .get("sha")
        .and_then(pick)
        .or_else(|| value.get("id").and_then(pick))
        .or_else(|| {
            value
                .get("commit")
                .and_then(|c| c.get("sha"))
                .and_then(pick)
        })
        .or_else(|| value.get("commit").and_then(|c| c.get("id")).and_then(pick))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encode_keeps_unreserved_and_encodes_slash() {
        assert_eq!(url_encode("me/notes"), "me%2Fnotes");
        assert_eq!(url_encode("sync/data"), "sync%2Fdata");
        assert_eq!(url_encode("a_b-c.d~e"), "a_b-c.d~e");
        assert_eq!(url_encode("分支"), "%E5%88%86%E6%94%AF");
    }

    #[test]
    fn api_base_validation() {
        assert_eq!(
            validate_api_base("https://gitea.example.com/api/v1/").unwrap(),
            "https://gitea.example.com/api/v1"
        );
        assert!(validate_api_base("").is_err());
        assert!(validate_api_base("ftp://example.com").is_err());
        assert!(validate_api_base("https://").is_err());
        assert!(validate_api_base("https://bad host/api").is_err());
    }

    #[test]
    fn commit_sha_shapes() {
        assert_eq!(
            commit_sha_from(&json!({"sha": "abc"})).as_deref(),
            Some("abc")
        );
        assert_eq!(
            commit_sha_from(&json!({"id": "def"})).as_deref(),
            Some("def")
        );
        assert_eq!(
            commit_sha_from(&json!({"commit": {"sha": "ghi"}})).as_deref(),
            Some("ghi")
        );
        assert_eq!(commit_sha_from(&json!({})), None);
    }
}
