//! 用本机假 Gitee / GitLab / Gitea API 跑通多 git 源同步：
//! 「空仓库/带 README 仓库首次推送 → 第二台设备拉取合并 → 返回第一台设备 → 删除传播」。
//!
//! 同时验证各家的鉴权头与提交请求格式：
//! - Gitee：`Authorization: Bearer <token>`，`POST /repos/{repo}/commits` 的 `actions[]`；
//! - GitLab：`PRIVATE-TOKEN: <token>`，项目路径 `owner%2Frepo`，`POST /projects/:id/repository/commits`；
//! - Gitea：`Authorization: token <token>`，`POST /repos/{repo}/contents` 批量 `files[]`（更新/删除带 blob sha）。

use serde_json::{Value, json};
use srf_config::SyncProvider;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Gitee,
    GitLab,
    Gitea,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Gitee, Kind::GitLab, Kind::Gitea];

    fn provider(self) -> SyncProvider {
        match self {
            Kind::Gitee => SyncProvider::Gitee,
            Kind::GitLab => SyncProvider::GitLab,
            Kind::Gitea => SyncProvider::Gitea,
        }
    }

    /// 客户端自定义 API 根地址时额外带上的路径（测试 `api_base` 带路径前缀的情况）。
    fn api_suffix(self) -> &'static str {
        match self {
            Kind::Gitee => "",
            Kind::GitLab => "",
            Kind::Gitea => "/api/v1",
        }
    }

    fn auth_header(self) -> &'static str {
        match self {
            Kind::Gitee => "authorization",
            Kind::GitLab => "private-token",
            Kind::Gitea => "authorization",
        }
    }

    fn auth_value(self) -> &'static str {
        match self {
            Kind::Gitee => "Bearer test-token",
            Kind::GitLab => "test-token",
            Kind::Gitea => "token test-token",
        }
    }
}

#[derive(Default)]
struct Repo {
    files: BTreeMap<String, Vec<u8>>,
    shas: BTreeMap<String, String>,
    blobs: HashMap<String, Vec<u8>>,
    head: Option<String>,
    /// commit sha -> parent。
    commits: HashMap<String, Option<String>>,
    next: u64,
}

impl Repo {
    fn new_blob(&mut self, bytes: &[u8]) -> String {
        self.next += 1;
        let sha = format!("b{:040x}", self.next);
        self.blobs.insert(sha.clone(), bytes.to_vec());
        sha
    }

    fn commit(&mut self) -> String {
        self.next += 1;
        let sha = format!("c{:040x}", self.next);
        let parent = self.head.clone();
        self.commits.insert(sha.clone(), parent);
        self.head = Some(sha.clone());
        sha
    }

    fn seed_file(&mut self, path: &str, content: &[u8]) {
        let sha = self.new_blob(content);
        self.files.insert(path.to_string(), content.to_vec());
        self.shas.insert(path.to_string(), sha);
        self.commit();
    }

    fn upsert(&mut self, path: &str, content: &[u8]) {
        let sha = self.new_blob(content);
        self.files.insert(path.to_string(), content.to_vec());
        self.shas.insert(path.to_string(), sha);
    }

    fn tree_items(&self) -> Vec<Value> {
        self.files
            .keys()
            .map(|path| {
                json!({
                    "path": path,
                    "mode": "100644",
                    "type": "blob",
                    "sha": self.shas[path],
                    "size": self.files[path].len(),
                })
            })
            .collect()
    }
}

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let mut lines = head.split("\r\n");
            let first = lines.next()?;
            let mut parts = first.split_whitespace();
            let method = parts.next()?.to_string();
            let target = parts.next()?.to_string();
            let (raw_path, raw_query) = match target.split_once('?') {
                Some((p, q)) => (p, Some(q)),
                None => (target.as_str(), None),
            };
            let path = percent_decode(raw_path);
            let mut query = BTreeMap::new();
            if let Some(q) = raw_query {
                for pair in q.split('&') {
                    let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                    query.insert(percent_decode(k), percent_decode(v));
                }
            }
            let mut content_length = 0usize;
            let mut expect_continue = false;
            let mut headers = HashMap::new();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    let v = v.trim();
                    match k.as_str() {
                        "content-length" => content_length = v.parse().unwrap_or(0),
                        "expect" if v.eq_ignore_ascii_case("100-continue") => {
                            expect_continue = true
                        }
                        _ => {
                            headers.insert(k, v.to_string());
                        }
                    }
                }
            }
            if expect_continue {
                let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                let _ = stream.flush();
            }
            let body_start = pos + 4;
            while buf.len() < body_start + content_length {
                let n = stream.read(&mut tmp).ok()?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let end = (body_start + content_length).min(buf.len());
            return Some(Request {
                method,
                path,
                query,
                headers,
                body: buf[body_start..end].to_vec(),
            });
        }
    }
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        _ => "Error",
    };
    let text = body.to_string();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

fn decode_content(raw: &str) -> Option<Vec<u8>> {
    let bytes = srf_sync::b64::decode(raw).ok()?;
    Some(bytes)
}

fn route(state: &Arc<Mutex<Repo>>, kind: Kind, req: &Request) -> (u16, Value) {
    let expected = kind.auth_value();
    if req.headers.get(kind.auth_header()).map(String::as_str) != Some(expected) {
        return (401, json!({ "message": "Bad credentials" }));
    }
    let path = req.path.as_str();
    let path = if kind == Kind::Gitea {
        path.strip_prefix("/api/v1").unwrap_or(path)
    } else {
        path
    };
    let method = req.method.as_str();
    let mut st = state.lock().unwrap();

    if method == "GET" && path == "/user" {
        return (200, json!({ "login": "mockuser", "username": "mockuser" }));
    }

    match kind {
        Kind::Gitee => route_gitee(&mut st, req, method, path),
        Kind::GitLab => route_gitlab(&mut st, req, method, path),
        Kind::Gitea => route_gitea(&mut st, req, method, path),
    }
}

fn body_json(req: &Request) -> Value {
    if req.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&req.body).unwrap_or(Value::Null)
    }
}

fn route_gitee(st: &mut Repo, req: &Request, method: &str, path: &str) -> (u16, Value) {
    let repo_prefix = "/repos/me/notes";
    if method == "GET" && path == repo_prefix {
        return (
            200,
            json!({
                "full_name": "me/notes",
                "empty_repo": st.head.is_none(),
                "default_branch": "main",
            }),
        );
    }
    let Some(rest) = path.strip_prefix(repo_prefix) else {
        return (404, json!({ "message": "Not Found" }));
    };
    if method == "GET" && rest == "/branches/main" {
        return match st.head.clone() {
            Some(head) => (200, json!({ "name": "main", "commit": { "sha": head } })),
            None => (404, json!({ "message": "Not Found" })),
        };
    }
    if method == "GET" && rest.starts_with("/git/trees/") {
        return (
            200,
            json!({ "sha": st.head, "tree": st.tree_items(), "truncated": false }),
        );
    }
    if method == "GET"
        && let Some(sha) = rest.strip_prefix("/git/blobs/")
    {
        return match st.blobs.get(sha) {
            Some(bytes) => (
                200,
                json!({
                    "sha": sha,
                    "encoding": "base64",
                    "content": srf_sync::b64::encode(bytes),
                    "size": bytes.len(),
                }),
            ),
            None => (404, json!({ "message": "Not Found" })),
        };
    }
    if method == "POST" && rest == "/commits" {
        let body = body_json(req);
        if body["branch"].as_str() != Some("main") {
            return (404, json!({ "message": "branch not found" }));
        }
        let mut prepared: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for action in body["actions"].as_array().into_iter().flatten() {
            let Some(p) = action["path"].as_str() else {
                continue;
            };
            let kind = action["action"].as_str().unwrap_or("");
            if kind == "delete" {
                if !st.files.contains_key(p) {
                    return (422, json!({ "message": format!("file not found: {p}") }));
                }
                prepared.push((p.to_string(), None));
            } else {
                let content = action["content"].as_str().and_then(decode_content);
                let Some(content) = content else {
                    return (422, json!({ "message": "content is not valid Base64" }));
                };
                if kind == "create" && st.files.contains_key(p) {
                    return (422, json!({ "message": format!("file exists: {p}") }));
                }
                if kind == "update" && !st.files.contains_key(p) {
                    return (422, json!({ "message": format!("file not found: {p}") }));
                }
                prepared.push((p.to_string(), Some(content)));
            }
        }
        for (p, content) in prepared {
            match content {
                Some(bytes) => st.upsert(&p, &bytes),
                None => {
                    st.files.remove(&p);
                    st.shas.remove(&p);
                }
            }
        }
        let sha = st.commit();
        return (201, json!({ "sha": sha, "commit": { "sha": sha } }));
    }
    (
        404,
        json!({ "message": format!("unhandled {method} {path}") }),
    )
}

fn route_gitlab(st: &mut Repo, req: &Request, method: &str, path: &str) -> (u16, Value) {
    let project_prefix = "/projects/me/notes";
    if method == "GET" && path == project_prefix {
        return (
            200,
            json!({
                "id": 1,
                "path_with_namespace": "me/notes",
                "empty_repo": st.head.is_none(),
                "default_branch": "main",
            }),
        );
    }
    let Some(rest) = path.strip_prefix(project_prefix) else {
        return (404, json!({ "message": "404 Project Not Found" }));
    };
    if method == "GET" && rest == "/repository/branches/main" {
        return match st.head.clone() {
            Some(head) => (200, json!({ "name": "main", "commit": { "id": head } })),
            None => (404, json!({ "message": "404 Branch Not Found" })),
        };
    }
    if method == "GET" && rest == "/repository/tree" {
        let page: usize = req
            .query
            .get("page")
            .and_then(|p| p.parse().ok())
            .unwrap_or(1);
        if page > 1 {
            return (200, json!([]));
        }
        let items: Vec<Value> = st
            .files
            .keys()
            .map(|p| {
                json!({
                    "id": st.shas[p],
                    "name": p.rsplit('/').next().unwrap_or(p),
                    "type": "blob",
                    "path": p,
                    "mode": "100644",
                })
            })
            .collect();
        return (200, Value::Array(items));
    }
    if method == "GET"
        && let Some(sha) = rest.strip_prefix("/repository/blobs/")
    {
        return match st.blobs.get(sha) {
            Some(bytes) => (
                200,
                json!({
                    "content": srf_sync::b64::encode(bytes),
                    "encoding": "base64",
                    "size": bytes.len(),
                    "sha": sha,
                }),
            ),
            None => (404, json!({ "message": "404 Blob Not Found" })),
        };
    }
    if method == "POST" && rest == "/repository/commits" {
        let body = body_json(req);
        if body["branch"].as_str() != Some("main") {
            return (404, json!({ "message": "404 Branch Not Found" }));
        }
        let mut prepared: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for action in body["actions"].as_array().into_iter().flatten() {
            let Some(p) = action["file_path"].as_str() else {
                continue;
            };
            let kind = action["action"].as_str().unwrap_or("");
            if kind == "delete" {
                if !st.files.contains_key(p) {
                    return (
                        400,
                        json!({ "message": format!("A file with this name doesn't exist: {p}") }),
                    );
                }
                prepared.push((p.to_string(), None));
            } else {
                let content = action["content"].as_str().and_then(decode_content);
                let Some(content) = content else {
                    return (400, json!({ "message": "content is not valid Base64" }));
                };
                if kind == "create" && st.files.contains_key(p) {
                    return (
                        400,
                        json!({ "message": format!("A file with this name already exists: {p}") }),
                    );
                }
                if kind == "update" && !st.files.contains_key(p) {
                    return (
                        400,
                        json!({ "message": format!("A file with this name doesn't exist: {p}") }),
                    );
                }
                prepared.push((p.to_string(), Some(content)));
            }
        }
        for (p, content) in prepared {
            match content {
                Some(bytes) => st.upsert(&p, &bytes),
                None => {
                    st.files.remove(&p);
                    st.shas.remove(&p);
                }
            }
        }
        let sha = st.commit();
        return (201, json!({ "id": sha, "short_id": &sha[..8] }));
    }
    (
        404,
        json!({ "message": format!("unhandled {method} {path}") }),
    )
}

fn route_gitea(st: &mut Repo, req: &Request, method: &str, path: &str) -> (u16, Value) {
    let repo_prefix = "/repos/me/notes";
    if method == "GET" && path == repo_prefix {
        return (
            200,
            json!({
                "full_name": "me/notes",
                "empty": st.head.is_none(),
                "default_branch": "main",
            }),
        );
    }
    let Some(rest) = path.strip_prefix(repo_prefix) else {
        return (404, json!({ "message": "Not Found" }));
    };
    if method == "GET" && rest == "/branches/main" {
        return match st.head.clone() {
            Some(head) => (200, json!({ "name": "main", "commit": { "id": head } })),
            None => (404, json!({ "message": "Git Repository is empty." })),
        };
    }
    if method == "GET" && rest.starts_with("/git/trees/") {
        let page: usize = req
            .query
            .get("page")
            .and_then(|p| p.parse().ok())
            .unwrap_or(1);
        let items = if page > 1 {
            Vec::new()
        } else {
            st.tree_items()
        };
        let count = items.len();
        return (
            200,
            json!({
                "sha": st.head,
                "tree": items,
                "truncated": false,
                "total_count": count,
            }),
        );
    }
    if method == "GET"
        && let Some(sha) = rest.strip_prefix("/git/blobs/")
    {
        return match st.blobs.get(sha) {
            Some(bytes) => (
                200,
                json!({
                    "sha": sha,
                    "encoding": "base64",
                    "content": srf_sync::b64::encode(bytes),
                    "size": bytes.len(),
                }),
            ),
            None => (404, json!({ "message": "Not Found" })),
        };
    }
    if method == "POST" && rest == "/contents" {
        let body = body_json(req);
        if body["branch"].as_str() != Some("main") {
            return (404, json!({ "message": "branch not found" }));
        }
        let mut prepared: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for file in body["files"].as_array().into_iter().flatten() {
            let Some(p) = file["path"].as_str() else {
                continue;
            };
            let operation = file["operation"].as_str().unwrap_or("");
            let sha = file["sha"].as_str();
            if operation == "delete" {
                if st.shas.get(p).map(String::as_str) != sha {
                    return (
                        422,
                        json!({ "message": format!("sha is required for deleting {p}") }),
                    );
                }
                prepared.push((p.to_string(), None));
            } else {
                let content = file["content"].as_str().and_then(decode_content);
                let Some(content) = content else {
                    return (422, json!({ "message": "content is not valid Base64" }));
                };
                if operation == "create" && st.files.contains_key(p) {
                    return (422, json!({ "message": format!("file exists: {p}") }));
                }
                if operation == "update" && st.shas.get(p).map(String::as_str) != sha {
                    return (
                        422,
                        json!({ "message": format!("sha is required for updating {p}") }),
                    );
                }
                prepared.push((p.to_string(), Some(content)));
            }
        }
        for (p, content) in prepared {
            match content {
                Some(bytes) => st.upsert(&p, &bytes),
                None => {
                    st.files.remove(&p);
                    st.shas.remove(&p);
                }
            }
        }
        let sha = st.commit();
        return (201, json!({ "commit": { "sha": sha }, "files": [] }));
    }
    (
        404,
        json!({ "message": format!("unhandled {method} {path}") }),
    )
}

fn start_mock(kind: Kind, seed: bool) -> (String, Arc<Mutex<Repo>>) {
    let state = Arc::new(Mutex::new(Repo::default()));
    if seed {
        state
            .lock()
            .unwrap()
            .seed_file("README.md", b"# my notes\n");
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let st = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                if let Some(req) = read_request(&mut stream) {
                    let (status, body) = route(&st, kind, &req);
                    respond(&mut stream, status, &body);
                }
            });
        }
    });
    (format!("http://{addr}"), state)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn setup_device(
    root: &Path,
    page_size: usize,
    kind: Kind,
    api: &str,
) -> (PathBuf, PathBuf, srf_config::Sync) {
    let api_base = format!("{}{}", api, kind.api_suffix());
    let dir = root.join("dev");
    let user_dir = root.join("user");
    std::fs::create_dir_all(user_dir.join("dicts").join("custom")).unwrap();
    std::fs::create_dir_all(user_dir.join("dicts").join("rime-ice")).unwrap();
    let config_path = dir.join("config.toml");
    let mut s = srf_config::Settings::default();
    s.engine.page_size = page_size;
    s.dict.dir = root.join("data");
    s.dict.user_dir = user_dir.clone();
    s.sync.provider = kind.provider();
    s.sync.api_base = api_base.clone();
    s.sync.repo = "me/notes".into();
    s.sync.branch = "main".into();
    s.sync.device = format!("pc-{page_size}");
    s.save(&config_path).unwrap();
    let cfg = srf_config::Sync {
        enabled: true,
        provider: kind.provider(),
        api_base: api_base,
        repo: "me/notes".into(),
        branch: "main".into(),
        auto: true,
        device: format!("pc-{page_size}"),
        token: "test-token".into(),
    };
    (config_path, user_dir, cfg)
}

fn roundtrip(kind: Kind, seed: bool) {
    let (api, state) = start_mock(kind, seed);
    let api_base = format!("{}{}", api, kind.api_suffix());
    let probe = srf_config::Sync {
        provider: kind.provider(),
        api_base: api_base.clone(),
        ..Default::default()
    };
    assert_eq!(
        srf_sync::verify_token("test-token", &probe).unwrap(),
        "mockuser",
        "{kind:?} 令牌校验"
    );
    assert!(
        srf_sync::verify_token("wrong", &probe).is_err(),
        "{kind:?} 错误令牌应校验失败"
    );

    let root = std::env::temp_dir().join(format!(
        "srf-sync-provider-{kind:?}-{seed}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);

    // 设备 A：首次同步（空仓库或已带 README 的仓库）。
    let a_root = root.join("a");
    let (a_cfg_path, a_user, a_cfg) = setup_device(&a_root, 7, kind, &api);
    std::fs::write(
        a_user.join("words.txt"),
        "# srf-words v1\n你好\tni hao\t100\n",
    )
    .unwrap();
    std::fs::write(
        a_user.join("learning.txt"),
        "# srf-learning v1\nw\t你好\t10\n",
    )
    .unwrap();
    std::fs::write(
        a_user.join("stats.tsv"),
        "# srf-stats v1\n2026-12-14\t100\t10\t1000\n",
    )
    .unwrap();
    std::fs::write(
        a_user.join("dicts/custom/meta.toml"),
        "id = \"custom\"\nname = \"自建\"\n",
    )
    .unwrap();
    std::fs::write(a_user.join("dicts/custom/dict.txt"), "词语\tsuan li\t1\n").unwrap();
    std::fs::write(a_user.join("dicts/custom/original.scel"), b"\x00\x01raw").unwrap();
    std::fs::write(a_user.join("dicts/custom/notes.md"), "不应同步").unwrap();
    std::fs::write(a_user.join("dicts/rime-ice/dict.txt"), "大词库").unwrap();

    let r1 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(r1.commit.is_some(), "{kind:?} 首次同步应产生提交");
    assert!(
        r1.pulled.is_empty(),
        "{kind:?} 首推不该改本机：{:?}",
        r1.pulled
    );
    assert!(r1.pushed.contains(&"config.toml".to_string()));
    assert!(r1.pushed.contains(&"user/words.txt".to_string()));
    assert!(
        r1.pushed
            .contains(&"user/dicts/custom/dict.txt".to_string())
    );
    assert!(!r1.pushed.iter().any(|p| p.contains("rime-ice")));
    assert!(!r1.pushed.iter().any(|p| p.ends_with("notes.md")));
    assert!(r1.backup.is_none());
    {
        let st = state.lock().unwrap();
        let head = st.head.clone().unwrap();
        assert_eq!(
            st.commits.get(&head).cloned().flatten().is_some(),
            seed,
            "{kind:?} 空仓库首个提交无父提交，带 README 的仓库有父提交"
        );
        assert!(st.files.contains_key("config.toml"));
        assert!(st.files.contains_key("user/words.txt"));
        assert!(st.files.contains_key("user/dicts/custom/meta.toml"));
        assert!(st.files.contains_key("user/dicts/custom/original.scel"));
        assert!(!st.files.contains_key("user/dicts/custom/notes.md"));
        assert!(!st.files.keys().any(|k| k.contains("rime-ice")));
        if seed {
            assert_eq!(
                st.files.get("README.md").map(Vec::as_slice),
                Some(b"# my notes\n".as_slice()),
                "{kind:?} 同步不能动同步范围之外的文件"
            );
        }
    }

    // 再同步一次：两边一致，不产生新提交。
    let r2 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(r2.pulled.is_empty(), "{kind:?} {:?}", r2.pulled);
    assert!(r2.pushed.is_empty(), "{kind:?} {:?}", r2.pushed);
    assert!(r2.commit.is_none(), "{kind:?} 无变化时不应产生提交");

    // 设备 B：合并远端配置并推送自己的词条与统计。
    let b_root = root.join("b");
    let (b_cfg_path, b_user, b_cfg) = setup_device(&b_root, 9, kind, &api);
    std::fs::write(
        b_user.join("words.txt"),
        "# srf-words v1\n你好\tni hao\t120\n远端词\tyuan duan ci\t40\n",
    )
    .unwrap();
    std::fs::write(
        b_user.join("learning.txt"),
        "# srf-learning v1\nw\t你好\t15\n",
    )
    .unwrap();
    std::fs::write(
        b_user.join("stats.tsv"),
        "# srf-stats v1\n2026-12-14\t50\t5\t500\n2026-12-15\t30\t3\t300\n",
    )
    .unwrap();
    let rb = srf_sync::sync(&b_cfg_path, &b_user, &b_cfg).unwrap();
    assert!(rb.pulled.contains(&"config.toml".to_string()));
    assert!(
        rb.pulled
            .contains(&"user/dicts/custom/dict.txt".to_string())
    );
    assert!(rb.pushed.contains(&"user/words.txt".to_string()));
    assert!(rb.commit.is_some());
    let b_words = read(&b_user.join("words.txt"));
    assert!(b_words.contains("你好\tni hao\t120"), "{b_words}");
    assert!(b_words.contains("远端词\tyuan duan ci\t40"), "{b_words}");
    assert_eq!(
        read(&b_user.join("dicts/custom/dict.txt")),
        "词语\tsuan li\t1\n"
    );
    assert!(rb.backup.is_some(), "{kind:?} 覆盖本机前应备份");
    let b_cfg_toml: toml::Table = toml::from_str(&read(&b_cfg_path)).unwrap();
    assert_eq!(b_cfg_toml["engine"]["page_size"].as_integer(), Some(7));
    let b_stats = read(&b_user.join("stats.tsv"));
    assert!(b_stats.contains("2026-12-14\t150\t15\t1500"), "{b_stats}");
    assert!(b_stats.contains("2026-12-15\t30\t3\t300"), "{b_stats}");
    let b_usage = srf_stats::Usage::parse(&read(&b_user.join("stats.json"))).unwrap();
    assert_eq!(b_usage.total_on("2026-12-14"), 150);
    assert_eq!(b_usage.total_on("2026-12-15"), 30);
    assert!(b_usage.has_device("pc-7") && b_usage.has_device("pc-9"));
    assert!(read(&b_user.join("learning.txt")).contains("w\t你好\t25"));

    // 设备 A 再同步拿到 B 的变化。
    let r3 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(r3.pulled.contains(&"user/words.txt".to_string()));
    assert!(read(&a_user.join("words.txt")).contains("远端词\tyuan duan ci\t40"));
    let a_usage = srf_stats::Usage::parse(&read(&a_user.join("stats.json"))).unwrap();
    assert_eq!(
        a_usage
            .days()
            .find(|(d, _)| *d == "2026-12-14")
            .unwrap()
            .1
            .get("pc-7"),
        Some(&100)
    );
    assert_eq!(
        a_usage
            .days()
            .find(|(d, _)| *d == "2026-12-14")
            .unwrap()
            .1
            .get("pc-9"),
        Some(&50)
    );
    assert_eq!(a_usage.total_on("2026-12-15"), 30);

    // A 删除自建词库文件，B 同步后跟着删。
    std::fs::remove_file(a_user.join("dicts/custom/dict.txt")).unwrap();
    std::fs::remove_file(a_user.join("dicts/custom/meta.toml")).unwrap();
    let r4 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(
        r4.pushed
            .contains(&"user/dicts/custom/dict.txt".to_string())
    );
    let rb2 = srf_sync::sync(&b_cfg_path, &b_user, &b_cfg).unwrap();
    assert!(
        rb2.pulled
            .contains(&"user/dicts/custom/dict.txt".to_string())
    );
    assert!(!b_user.join("dicts/custom/dict.txt").exists());
    assert!(!b_user.join("dicts/custom/meta.toml").exists());
    {
        let st = state.lock().unwrap();
        if seed {
            assert_eq!(
                st.files.get("README.md").map(Vec::as_slice),
                Some(b"# my notes\n".as_slice())
            );
        }
    }

    let status = srf_sync::local_status(&a_cfg_path, &a_cfg);
    assert_eq!(status.provider, kind.provider());
    assert_eq!(status.api_base, api_base);
    assert_eq!(status.repo, "me/notes");
    assert_eq!(status.branch, "main");
    assert!(status.last_sync.is_some());
    assert!(status.last_commit.is_some());
    let state_text = read(&srf_sync::state_path(&a_cfg_path));
    let state_json: Value = serde_json::from_str(&state_text).unwrap();
    assert_eq!(state_json["provider"].as_str(), Some(kind.provider().id()));
    assert_eq!(state_json["api_base"].as_str(), Some(api_base.as_str()));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn gitee_gitlab_gitea_roundtrip() {
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("no_proxy", "127.0.0.1,localhost");
    }
    for kind in Kind::ALL {
        roundtrip(kind, false);
        roundtrip(kind, true);
    }
}
