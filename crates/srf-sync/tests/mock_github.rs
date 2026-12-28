//! 用本机假 GitHub API 跑通「空仓库首次推送 → 第二台设备拉取合并 → 返回第一台设备」
//! 的完整往返，顺便验证：
//! - 令牌只走 stdin 的 curl 配置，请求头里是 `Bearer <token>`；
//! - 仓库里同步范围之外的文件（README）原样保留；
//! - rime-ice 不参与同步；
//! - 没有变化时不产生新提交；
//! - 一台设备删掉词库文件后，另一台设备跟着删。

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Mock {
    blobs: HashMap<String, Vec<u8>>,
    trees: HashMap<String, BTreeMap<String, String>>,
    /// commit sha -> (tree sha, parent)
    commits: HashMap<String, (String, Option<String>)>,
    /// 分支名 -> commit sha
    refs: HashMap<String, String>,
    next: u64,
}

impl Mock {
    fn sha(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{:040x}", self.next)
    }

    fn head(&self, branch: &str) -> Option<&String> {
        self.refs.get(branch)
    }

    /// 直接往仓库里放一个初始文件并建首个提交（模拟「带 README 初始化」的仓库）。
    fn seed_file(&mut self, branch: &str, path: &str, content: &[u8]) {
        let b = self.sha("b");
        self.blobs.insert(b.clone(), content.to_vec());
        let mut tree = BTreeMap::new();
        tree.insert(path.to_string(), b);
        let t = self.sha("t");
        self.trees.insert(t.clone(), tree);
        let c = self.sha("c");
        self.commits.insert(c.clone(), (t, None));
        self.refs.insert(branch.to_string(), c);
    }
}

struct Request {
    method: String,
    path: String,
    auth: String,
    body: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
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
            let path = parts.next()?.to_string();
            let mut content_length = 0usize;
            let mut expect_continue = false;
            let mut auth = String::new();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    let v = v.trim();
                    match k.as_str() {
                        "content-length" => content_length = v.parse().unwrap_or(0),
                        "expect" if v.eq_ignore_ascii_case("100-continue") => {
                            expect_continue = true
                        }
                        "authorization" => auth = v.to_string(),
                        _ => {}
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
                auth,
                body: buf[body_start..end].to_vec(),
            });
        }
    }
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) {
    let reason = match status {
        200 => "OK",
        201 => "Created",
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

fn route(state: &Arc<Mutex<Mock>>, req: &Request) -> (u16, Value) {
    if req.auth != "Bearer test-token" {
        return (401, json!({ "message": "Bad credentials" }));
    }
    let (path, _query) = match req.path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (req.path.as_str(), None),
    };
    let repo_prefix = "/repos/me/notes";
    let body: Value = if req.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&req.body).unwrap_or(Value::Null)
    };
    let method = req.method.as_str();
    let mut st = state.lock().unwrap();

    if method == "GET" && path == "/user" {
        return (200, json!({ "login": "mockuser" }));
    }
    if method == "GET" && path == repo_prefix {
        let size = if st.refs.is_empty() { 0 } else { 1 };
        return (
            200,
            json!({ "full_name": "me/notes", "size": size, "private": true }),
        );
    }
    let Some(rest) = path.strip_prefix(repo_prefix) else {
        return (404, json!({ "message": "Not Found" }));
    };

    if method == "GET" && rest == "/git/refs" {
        if st.refs.is_empty() {
            return (409, json!({ "message": "Git Repository is empty." }));
        }
        let arr: Vec<Value> = st
            .refs
            .iter()
            .map(|(b, c)| json!({ "ref": format!("refs/heads/{b}"), "object": { "sha": c } }))
            .collect();
        return (200, Value::Array(arr));
    }
    if method == "POST" && rest == "/git/refs" {
        let r = body["ref"].as_str().unwrap_or("");
        let Some(branch) = r.strip_prefix("refs/heads/") else {
            return (
                422,
                json!({ "message": "Reference name must start with refs/" }),
            );
        };
        let sha = body["sha"].as_str().unwrap_or("").to_string();
        if st.refs.contains_key(branch) {
            return (422, json!({ "message": "Reference already exists" }));
        }
        st.refs.insert(branch.to_string(), sha);
        return (201, json!({ "ref": r }));
    }
    if let Some(branch) = rest.strip_prefix("/git/ref/heads/") {
        if method == "GET" {
            return match st.head(branch) {
                Some(c) => (
                    200,
                    json!({ "ref": format!("refs/heads/{branch}"), "object": { "sha": c } }),
                ),
                None => (404, json!({ "message": "Not Found" })),
            };
        }
    }
    if let Some(branch) = rest.strip_prefix("/git/refs/heads/") {
        if method == "PATCH" {
            let sha = body["sha"].as_str().unwrap_or("").to_string();
            let force = body["force"].as_bool().unwrap_or(false);
            let cur = st.head(branch).cloned();
            if let Some(cur_commit) = &cur {
                if let Some((_, parent)) = st.commits.get(&sha) {
                    if !force && parent.as_deref() != Some(cur_commit.as_str()) {
                        return (422, json!({ "message": "Update is not a fast forward" }));
                    }
                }
            }
            st.refs.insert(branch.to_string(), sha);
            return (200, json!({ "ref": format!("refs/heads/{branch}") }));
        }
    }
    if let Some(sha) = rest.strip_prefix("/git/commits/") {
        if method == "GET" {
            return match st.commits.get(sha) {
                Some((tree, _)) => (200, json!({ "sha": sha, "tree": { "sha": tree } })),
                None => (404, json!({ "message": "Not Found" })),
            };
        }
    }
    if method == "POST" && rest == "/git/commits" {
        let tree = body["tree"].as_str().unwrap_or("").to_string();
        let parent = body["parents"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|p| p.as_str())
            .map(str::to_string);
        let sha = st.sha("c");
        st.commits.insert(sha.clone(), (tree, parent));
        return (201, json!({ "sha": sha }));
    }
    if let Some(sha) = rest.strip_prefix("/git/trees/") {
        if method == "GET" {
            return match st.trees.get(sha) {
                Some(tree) => {
                    let items: Vec<Value> = tree
                        .iter()
                        .map(|(p, b)| json!({ "path": p, "type": "blob", "mode": "100644", "sha": b }))
                        .collect();
                    (
                        200,
                        json!({ "sha": sha, "tree": items, "truncated": false }),
                    )
                }
                None => (404, json!({ "message": "Not Found" })),
            };
        }
    }
    if method == "POST" && rest == "/git/trees" {
        let mut tree = match body.get("base_tree").and_then(|b| b.as_str()) {
            Some(base) => match st.trees.get(base) {
                Some(t) => t.clone(),
                None => return (404, json!({ "message": "base_tree not found" })),
            },
            None => BTreeMap::new(),
        };
        for entry in body["tree"].as_array().into_iter().flatten() {
            let Some(p) = entry["path"].as_str() else {
                continue;
            };
            match entry.get("sha").and_then(|s| s.as_str()) {
                Some(sha) => {
                    tree.insert(p.to_string(), sha.to_string());
                }
                None => {
                    tree.remove(p);
                }
            }
        }
        let sha = st.sha("t");
        st.trees.insert(sha.clone(), tree);
        return (201, json!({ "sha": sha }));
    }
    if let Some(sha) = rest.strip_prefix("/git/blobs/") {
        if method == "GET" {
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
    }
    if method == "POST" && rest == "/git/blobs" {
        let content = body["content"].as_str().unwrap_or("");
        let Ok(bytes) = srf_sync::b64::decode(content) else {
            return (422, json!({ "message": "content is not valid Base64" }));
        };
        let sha = st.sha("b");
        st.blobs.insert(sha.clone(), bytes);
        return (201, json!({ "sha": sha }));
    }
    (
        404,
        json!({ "message": format!("unhandled {method} {path}") }),
    )
}

fn start_mock(seed: bool) -> (String, Arc<Mutex<Mock>>) {
    let state = Arc::new(Mutex::new(Mock::default()));
    if seed {
        state
            .lock()
            .unwrap()
            .seed_file("main", "README.md", b"# my notes\n");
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
                    let (status, body) = route(&st, &req);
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
    user_dir_name: &str,
) -> (PathBuf, PathBuf, srf_config::Sync) {
    let dir = root.join("dev");
    let user_dir = root.join(user_dir_name);
    std::fs::create_dir_all(user_dir.join("dicts").join("custom")).unwrap();
    std::fs::create_dir_all(user_dir.join("dicts").join("rime-ice")).unwrap();
    let config_path = dir.join("config.toml");
    let mut s = srf_config::Settings::default();
    s.engine.page_size = page_size;
    s.dict.dir = root.join("data");
    s.dict.user_dir = user_dir.clone();
    s.sync.repo = "me/notes".into();
    s.sync.branch = "main".into();
    s.sync.device = format!("pc-{page_size}");
    s.save(&config_path).unwrap();
    let cfg = srf_config::Sync {
        enabled: true,
        repo: "me/notes".into(),
        branch: "main".into(),
        auto: true,
        device: format!("pc-{page_size}"),
        token: "test-token".into(),
        ..Default::default()
    };
    (config_path, user_dir, cfg)
}

#[test]
fn full_roundtrip_against_mock_github() {
    let (api, state) = start_mock(false);
    unsafe {
        std::env::set_var("SRF_GITHUB_API", &api);
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("no_proxy", "127.0.0.1,localhost");
    }
    let github_cfg = srf_config::Sync::default();
    assert_eq!(
        srf_sync::verify_token("test-token", &github_cfg).unwrap(),
        "mockuser"
    );
    assert!(srf_sync::verify_token("wrong", &github_cfg).is_err());

    let root = std::env::temp_dir().join(format!("srf-sync-mock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    // 设备 A：首次同步到空仓库。
    let a_root = root.join("a");
    let (a_cfg_path, a_user, a_cfg) = setup_device(&a_root, 7, "user");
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
    assert!(r1.commit.is_some(), "首次同步应产生提交");
    assert!(r1.pulled.is_empty(), "首推不该改本机：{:?}", r1.pulled);
    assert!(r1.pushed.contains(&"config.toml".to_string()));
    assert!(r1.pushed.contains(&"user/words.txt".to_string()));
    assert!(
        r1.pushed
            .contains(&"user/dicts/custom/dict.txt".to_string())
    );
    assert!(!r1.pushed.iter().any(|p| p.contains("rime-ice")));
    assert!(!r1.pushed.iter().any(|p| p.ends_with("notes.md")));
    assert!(r1.backup.is_none());

    // 远端仓库里只有预期路径。
    {
        let st = state.lock().unwrap();
        let head = st.head("main").unwrap().clone();
        let (tree_sha, parent) = st.commits.get(&head).unwrap().clone();
        assert!(parent.is_none(), "首次提交没有父提交");
        assert!(!tree_sha.is_empty());
        let tree = st.trees.get(&tree_sha).unwrap();
        assert!(tree.contains_key("config.toml"));
        assert!(tree.contains_key("user/words.txt"));
        assert!(tree.contains_key("user/dicts/custom/meta.toml"));
        assert!(tree.contains_key("user/dicts/custom/original.scel"));
        assert!(!tree.contains_key("user/dicts/custom/notes.md"));
        assert!(!tree.keys().any(|k| k.contains("rime-ice")));
    }

    // 再同步一次：两边一致，不该有新提交，也不该改本机文件。
    let r2 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(r2.pulled.is_empty(), "{:?}", r2.pulled);
    assert!(r2.pushed.is_empty(), "{:?}", r2.pushed);
    assert!(r2.commit.is_none(), "无变化时不应产生提交");
    assert_eq!(
        read(&a_user.join("words.txt")),
        "# srf-words v1\n你好\tni hao\t100\n"
    );

    // 设备 B：不同的配置项 + 自己的词条和统计，首次同步应合并且保留 B 的路径。
    let b_root = root.join("b");
    let (b_cfg_path, b_user, b_cfg) = setup_device(&b_root, 9, "user");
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
    assert!(b_user.join("dicts/custom/original.scel").is_file());
    assert!(rb.backup.is_some(), "覆盖本机前应备份");
    let b_cfg_text = read(&b_cfg_path);
    let b_cfg_toml: toml::Table = toml::from_str(&b_cfg_text).unwrap();
    assert_eq!(
        b_cfg_toml["engine"]["page_size"].as_integer(),
        Some(7),
        "远端改过的配置项应拉下来"
    );
    assert_eq!(
        b_cfg_toml["dict"]["user_dir"].as_str(),
        Some(b_user.to_string_lossy().as_ref()),
        "本机路径不能被远端覆盖"
    );
    let b_stats = read(&b_user.join("stats.tsv"));
    assert!(b_stats.contains("2026-12-14\t150\t15\t1500"), "{b_stats}");
    assert!(b_stats.contains("2026-12-15\t30\t3\t300"), "{b_stats}");
    // 旧版 stats.tsv 已迁移成按设备统计的 stats.json 并随同步推上去
    let b_usage = srf_stats::Usage::parse(&read(&b_user.join("stats.json"))).unwrap();
    assert_eq!(
        b_usage.total_on("2026-12-14"),
        150,
        "两台设备各记各的：pc-7=100 + pc-9=50"
    );
    assert_eq!(b_usage.total_on("2026-12-15"), 30);
    assert!(b_usage.has_device("pc-7") && b_usage.has_device("pc-9"));
    {
        let st = state.lock().unwrap();
        let head = st.head("main").unwrap().clone();
        let (tree_sha, _) = st.commits.get(&head).unwrap().clone();
        let tree = st.trees.get(&tree_sha).unwrap();
        assert!(tree.contains_key("user/stats.json"), "远端应有按设备统计");
    }
    assert!(read(&b_user.join("learning.txt")).contains("w\t你好\t25"));

    // 设备 A 再同步：拿到 B 新增的词、统计与配置。
    let r3 = srf_sync::sync(&a_cfg_path, &a_user, &a_cfg).unwrap();
    assert!(r3.pulled.contains(&"user/words.txt".to_string()));
    let a_words = read(&a_user.join("words.txt"));
    assert!(a_words.contains("你好\tni hao\t120"), "{a_words}");
    assert!(a_words.contains("远端词\tyuan duan ci\t40"), "{a_words}");
    assert!(read(&a_user.join("stats.tsv")).contains("2026-12-15\t30\t3\t300"));
    // A 拉回 B 的统计：同设备没有翻倍，B 的记录也进了 A 的 stats.json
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
    let a_cfg_toml: toml::Table = toml::from_str(&read(&a_cfg_path)).unwrap();
    assert_eq!(
        a_cfg_toml["dict"]["user_dir"].as_str(),
        Some(a_user.to_string_lossy().as_ref()),
        "A 的本机路径保持不动"
    );

    // 设备 A 删掉自建词库的一个文件，B 同步后应跟着删。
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

    // 本地状态文件记录仓库、分支与上次提交。
    let status = srf_sync::local_status(&a_cfg_path, &a_cfg);
    assert_eq!(status.repo, "me/notes");
    assert_eq!(status.branch, "main");
    assert!(status.last_sync.is_some());
    assert!(status.last_commit.is_some());
    assert!(srf_sync::state_path(&a_cfg_path).is_file());

    // 预置了 README 的仓库：同步不能动同步范围之外的文件。
    let (api2, state2) = start_mock(true);
    unsafe {
        std::env::set_var("SRF_GITHUB_API", &api2);
    }
    let c_root = root.join("c");
    let (c_cfg_path, c_user, mut c_cfg) = setup_device(&c_root, 8, "user");
    c_cfg.branch = "main".into();
    std::fs::write(
        c_user.join("words.txt"),
        "# srf-words v1\n新词\txin ci\t1\n",
    )
    .unwrap();
    let rc = srf_sync::sync(&c_cfg_path, &c_user, &c_cfg).unwrap();
    assert!(rc.commit.is_some());
    {
        let st = state2.lock().unwrap();
        let head = st.head("main").unwrap().clone();
        let (tree_sha, parent) = st.commits.get(&head).unwrap();
        assert!(parent.is_some(), "预置仓库的新提交要有父提交");
        let tree = st.trees.get(tree_sha).unwrap();
        assert_eq!(
            st.blobs.get(tree.get("README.md").unwrap()).unwrap(),
            b"# my notes\n"
        );
        assert!(tree.contains_key("config.toml"));
    }

    let _ = std::fs::remove_dir_all(&root);
}
