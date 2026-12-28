//! 三方合并：把远端、本机和上次同步时的快照（base）合成一份。
//!
//! 每种文件按自己的结构合并，而不是整文件二选一：
//! - `config.toml`：按配置项字段合并，本机路径类字段（词库目录、设备名）不参与；
//! - `words.txt`：按「词 + 音节」合并，权重冲突取大；
//! - `learning.txt`：学习计数在 base 之上累加两边的增量，自造词/调权冲突保留本机；
//! - `stats.tsv`：按日期累加两边新增的字数、次数与用时；
//! - `stats.json`：按「日期 → 设备 → 字数」取每格最大值，多台设备互不覆盖；
//! - `phrases.txt`、`date_plugins.toml`：与导入词库一样能快进就快进，两边都改了保留本机；
//! - 其余（导入词库文件）：能快进就快进，两边都改了就保留本机。

use std::collections::{BTreeSet, HashMap, HashSet};
use toml::{Table, Value};

/// `config.toml` 里属于具体机器、不跟着账号走的字段。
const LOCAL_KEYS: [&[&str]; 3] = [&["dict", "dir"], &["dict", "user_dir"], &["sync", "device"]];

pub fn merge_file(
    rel: &str,
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> Option<Vec<u8>> {
    // config.toml 含各机器自己的路径字段，不能整文件快进到远端。
    if rel != "config.toml" {
        // 只有一边变了（或两边已经一致）：原样快进，不重新序列化，避免无谓改写本机文件。
        if local == remote {
            return local.map(|b| b.to_vec());
        }
        if local == base {
            return remote.map(|b| b.to_vec());
        }
        if remote == base {
            return local.map(|b| b.to_vec());
        }
    }
    match rel {
        "config.toml" => merge_config(base, local, remote, notes),
        "user/words.txt" => merge_words(base, local, remote, notes),
        "user/learning.txt" => merge_learning(base, local, remote, notes),
        "user/stats.tsv" => merge_stats(base, local, remote, notes),
        _ => {
            let merged = merge_bytes_generic(base, local, remote);
            // 两边都改了同一个文件且内容不同：合并器保留了本机版本，留个记录。
            let both_changed = local != base && remote != base && local != remote;
            if both_changed && notes.iter().all(|n| !n.contains(rel)) {
                notes.push(format!("{rel}：远端与本机同时修改，保留本机版本"));
            }
            merged
        }
    }
}

/// 按字节三方合并：没有文本结构可用时的兜底。
pub fn merge_bytes_generic(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
) -> Option<Vec<u8>> {
    if local == remote {
        return local.map(|b| b.to_vec());
    }
    if local == base {
        return remote.map(|b| b.to_vec());
    }
    if remote == base {
        return local.map(|b| b.to_vec());
    }
    // 两边都改了：保留有内容的一边，都有内容则保留本机。
    match (local, remote) {
        (Some(l), _) => Some(l.to_vec()),
        (None, Some(r)) => Some(r.to_vec()),
        (None, None) => None,
    }
}

// ------------------------------------------------------------------ config.toml

fn default_config_table() -> Table {
    let text = toml::to_string_pretty(&srf_config::Settings::default()).unwrap_or_default();
    toml::from_str::<Table>(&text).unwrap_or_default()
}

fn parse_table(bytes: &[u8]) -> Option<Table> {
    let text = std::str::from_utf8(bytes).ok()?;
    toml::from_str::<Table>(text).ok()
}

fn take_path(table: &mut Table, path: &[&str]) -> Option<Value> {
    let (last, prefix) = path.split_last()?;
    let mut cur = table;
    for key in prefix {
        cur = cur.get_mut(*key)?.as_table_mut()?;
    }
    cur.remove(*last)
}

fn put_path(table: &mut Table, path: &[&str], value: Value) {
    let Some((last, prefix)) = path.split_last() else {
        return;
    };
    let mut cur = table;
    for key in prefix {
        let entry = cur
            .entry((*key).to_string())
            .or_insert_with(|| Value::Table(Table::new()));
        if !entry.is_table() {
            *entry = Value::Table(Table::new());
        }
        cur = entry.as_table_mut().unwrap();
    }
    cur.insert((*last).to_string(), value);
}

pub fn merge_config(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> Option<Vec<u8>> {
    if local == remote {
        return local.map(|b| b.to_vec());
    }
    let defaults = default_config_table();
    let (local, remote) = match (local, remote) {
        (None, None) => return None,
        // 本机还没有配置文件：采用远端内容，但路径类字段换成本机默认值。
        (None, Some(r)) => {
            let Some(mut rt) = parse_table(r) else {
                return Some(r.to_vec());
            };
            for path in LOCAL_KEYS {
                let _ = take_path(&mut rt, path);
                let mut d = defaults.clone();
                if let Some(v) = take_path(&mut d, path) {
                    put_path(&mut rt, path, v);
                }
            }
            return toml::to_string_pretty(&Value::Table(rt))
                .ok()
                .map(String::into_bytes)
                .or_else(|| Some(r.to_vec()));
        }
        // 远端还没有：把本机配置原样推上去，不做字段裁剪。
        (Some(l), None) => return Some(l.to_vec()),
        (Some(l), Some(r)) => (l, r),
    };
    let (Some(mut lb), Some(mut rb)) = (parse_table(local), parse_table(remote)) else {
        notes.push("config.toml：有一边不是合法 TOML，按整文件合并".into());
        return merge_bytes_generic(base, Some(local), Some(remote));
    };
    // 首次同步（没有 base）：拿默认配置当共同祖先，这样新设备只改过的项保留本机，
    // 远端改过的项照样能拉下来。
    let mut bb = match base.and_then(parse_table) {
        Some(t) => t,
        None => default_config_table(),
    };
    let mut local_kept = Vec::new();
    for path in LOCAL_KEYS {
        // base 里的本机字段统一用默认值占位，免得它影响 diff 判断
        let _ = take_path(&mut bb, path);
        let _ = take_path(&mut rb, path);
        let local_val = take_path(&mut lb, path);
        let default_val = {
            let mut d = defaults.clone();
            take_path(&mut d, path)
        };
        if let Some(v) = default_val {
            put_path(&mut bb, path, v.clone());
            put_path(&mut rb, path, v);
        }
        local_kept.push((path, local_val));
    }
    let merged = merge_table(&bb, &lb, &rb, "", notes);
    let mut merged = merged;
    for (path, val) in local_kept {
        if let Some(v) = val {
            put_path(&mut merged, path, v);
        }
    }
    // 合并结果与本机配置语义一致：保留本机原文与格式。
    if parse_table(local).as_ref() == Some(&merged) {
        return Some(local.to_vec());
    }
    let text = toml::to_string_pretty(&Value::Table(merged)).ok()?;
    Some(text.into_bytes())
}

fn key_order(local: &Table, remote: &Table, base: &Table) -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for k in local.keys().chain(remote.keys()).chain(base.keys()) {
        if seen.insert(k.clone()) {
            keys.push(k.clone());
        }
    }
    keys
}

fn merge_table(
    base: &Table,
    local: &Table,
    remote: &Table,
    path: &str,
    notes: &mut Vec<String>,
) -> Table {
    let mut out = Table::new();
    for key in key_order(local, remote, base) {
        let b = base.get(&key);
        let l = local.get(&key);
        let r = remote.get(&key);
        let full = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if l == r {
            if let Some(v) = l {
                out.insert(key, v.clone());
            }
            continue;
        }
        if l == b {
            if let Some(v) = r {
                out.insert(key, v.clone());
            }
            continue;
        }
        if r == b {
            if let Some(v) = l {
                out.insert(key, v.clone());
            }
            continue;
        }
        match (l, r) {
            (Some(Value::Table(lt)), Some(Value::Table(rt))) => {
                let empty = Table::new();
                let bt = match b {
                    Some(Value::Table(t)) => t,
                    _ => &empty,
                };
                let sub = merge_table(bt, lt, rt, &full, notes);
                out.insert(key, Value::Table(sub));
            }
            (Some(lv), _) => {
                notes.push(format!("config.toml：{full} 两边都改了，保留本机值"));
                out.insert(key, lv.clone());
            }
            (None, Some(_)) => {
                notes.push(format!(
                    "config.toml：{full} 本机已删除、远端有改动，沿用删除"
                ));
            }
            (None, None) => {}
        }
    }
    out
}

// ------------------------------------------------------------------ 文本行小工具

/// 逐行扫描的结果：注释头 + 顺序 + key → value。
#[derive(Default)]
struct TextMap {
    header: Vec<String>,
    order: Vec<String>,
    map: HashMap<String, String>,
    seen: HashSet<String>,
}

impl TextMap {
    fn add(&mut self, key: String, value: String) {
        if self.seen.insert(key.clone()) {
            self.order.push(key.clone());
        }
        self.map.insert(key, value);
    }

    fn header_lines(text: &str) -> Vec<String> {
        text.lines()
            .take_while(|l| l.trim_start().starts_with('#') || l.trim().is_empty())
            .filter(|l| l.trim_start().starts_with('#'))
            .map(|l| l.trim_end().to_string())
            .collect()
    }
}

fn pick_header(
    local: Option<&TextMap>,
    remote: Option<&TextMap>,
    base: Option<&TextMap>,
) -> Vec<String> {
    for m in [local, remote, base].into_iter().flatten() {
        if !m.header.is_empty() {
            return m.header.clone();
        }
    }
    Vec::new()
}

fn parse_word_lines(text: &str) -> TextMap {
    let mut m = TextMap {
        header: TextMap::header_lines(text),
        ..Default::default()
    };
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 && !parts[0].trim().is_empty() {
            let key = format!("{}\t{}", parts[0].trim(), parts[1].trim());
            let weight = parts[2].trim().to_string();
            m.add(key, weight);
        } else {
            m.add(format!("?{line}"), String::new());
        }
    }
    m
}

// ------------------------------------------------------------------ user/words.txt

pub fn merge_words(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> Option<Vec<u8>> {
    let b = base
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_word_lines);
    let l = local
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_word_lines);
    let r = remote
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_word_lines);
    if local.is_some() && l.is_none()
        || remote.is_some() && r.is_none()
        || base.is_some() && b.is_none()
    {
        notes.push("user/words.txt：不是 UTF-8 文本，按整文件合并".into());
        return merge_bytes_generic(base, local, remote);
    }
    if l.is_none() && r.is_none() && b.is_none() {
        return None;
    }
    let empty = TextMap::default();
    let lm = l.as_ref().unwrap_or(&empty);
    let rm = r.as_ref().unwrap_or(&empty);
    let bm = b.as_ref().unwrap_or(&empty);
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for k in lm
        .order
        .iter()
        .chain(rm.order.iter())
        .chain(bm.order.iter())
    {
        if seen.insert(k.clone()) {
            keys.push(k.clone());
        }
    }
    let mut lines = Vec::new();
    let mut conflicts = 0usize;
    for k in keys {
        let bv = bm.map.get(&k).map(String::as_str);
        let lv = lm.map.get(&k).map(String::as_str);
        let rv = rm.map.get(&k).map(String::as_str);
        let picked: Option<String> = if lv == rv {
            lv.map(str::to_string)
        } else if lv == bv {
            rv.map(str::to_string)
        } else if rv == bv {
            lv.map(str::to_string)
        } else {
            match (lv, rv) {
                (Some(a), Some(c)) => {
                    let wa = a.parse::<f32>().ok();
                    let wc = c.parse::<f32>().ok();
                    conflicts += 1;
                    match (wa, wc) {
                        (Some(x), Some(y)) if y > x => Some(c.to_string()),
                        (Some(_), Some(_)) => Some(a.to_string()),
                        _ => Some(a.to_string()),
                    }
                }
                (Some(a), None) => Some(a.to_string()),
                (None, Some(c)) => Some(c.to_string()),
                (None, None) => continue,
            }
        };
        if let Some(v) = picked {
            if let Some(raw) = k.strip_prefix('?') {
                lines.push(raw.to_string());
            } else {
                lines.push(format!("{k}\t{v}"));
            }
        }
    }
    if conflicts > 0 {
        notes.push(format!(
            "user/words.txt：{conflicts} 个词两边权重不同，取较大权重"
        ));
    }
    let header = pick_header(l.as_ref(), r.as_ref(), b.as_ref());
    let mut out = String::new();
    if header.is_empty() && (l.is_some() || r.is_some()) {
        out.push_str("# DLZ-SRF 用户词库\n");
    } else {
        for h in header {
            out.push_str(&h);
            out.push('\n');
        }
    }
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    Some(out.into_bytes())
}

// ------------------------------------------------------------------ user/learning.txt

fn parse_learning(text: &str) -> TextMap {
    let mut m = TextMap {
        header: TextMap::header_lines(text),
        ..Default::default()
    };
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        match parts.as_slice() {
            ["w", word, count] => m.add(format!("w\t{word}"), count.trim().to_string()),
            ["p", a, b, count] => {
                m.add(format!("p\t{a}\t{b}"), count.trim().to_string());
            }
            ["u", word, syl] => m.add(format!("u\t{word}"), syl.trim().to_string()),
            ["o", word, delta] => m.add(format!("o\t{word}"), delta.trim().to_string()),
            _ => m.add(format!("?{line}"), String::new()),
        }
    }
    m
}

fn learning_key_kind(key: &str) -> Option<u8> {
    let first = key.as_bytes().first().copied()?;
    if key.as_bytes().get(1) == Some(&b'\t') && matches!(first, b'w' | b'p' | b'u' | b'o') {
        Some(first)
    } else {
        None
    }
}

fn parse_u64(s: Option<&str>) -> Option<u64> {
    s?.trim().parse().ok()
}

pub fn merge_learning(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> Option<Vec<u8>> {
    let b = base
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_learning);
    let l = local
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_learning);
    let r = remote
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_learning);
    if local.is_some() && l.is_none()
        || remote.is_some() && r.is_none()
        || base.is_some() && b.is_none()
    {
        notes.push("user/learning.txt：不是 UTF-8 文本，按整文件合并".into());
        return merge_bytes_generic(base, local, remote);
    }
    if l.is_none() && r.is_none() && b.is_none() {
        return None;
    }
    let empty = TextMap::default();
    let lm = l.as_ref().unwrap_or(&empty);
    let rm = r.as_ref().unwrap_or(&empty);
    let bm = b.as_ref().unwrap_or(&empty);
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for k in lm
        .order
        .iter()
        .chain(rm.order.iter())
        .chain(bm.order.iter())
    {
        if seen.insert(k.clone()) {
            keys.push(k.clone());
        }
    }
    let mut lines = Vec::new();
    let mut merged_count = 0usize;
    for k in keys {
        let bv = bm.map.get(&k).map(String::as_str);
        let lv = lm.map.get(&k).map(String::as_str);
        let rv = rm.map.get(&k).map(String::as_str);
        let picked: Option<String> = if lv == rv {
            lv.map(str::to_string)
        } else if lv == bv {
            rv.map(str::to_string)
        } else if rv == bv {
            lv.map(str::to_string)
        } else {
            match (lv, rv) {
                (Some(a), Some(c)) => {
                    let kind = learning_key_kind(&k);
                    if matches!(kind, Some(b'w') | Some(b'p'))
                        && let (Some(la), Some(lc)) = (parse_u64(Some(a)), parse_u64(Some(c)))
                    {
                        let lb = parse_u64(bv).unwrap_or(0);
                        // 两边各自从 base 往上加了若干次：增量相加，不丢另一台设备的练习。
                        let merged = lb
                            .saturating_add(la.saturating_sub(lb))
                            .saturating_add(lc.saturating_sub(lb));
                        merged_count += 1;
                        Some(merged.to_string())
                    } else {
                        notes.push(format!("user/learning.txt：{k} 两边都改了，保留本机"));
                        Some(a.to_string())
                    }
                }
                (Some(a), None) => Some(a.to_string()),
                (None, Some(c)) => Some(c.to_string()),
                (None, None) => continue,
            }
        };
        if let Some(v) = picked {
            if let Some(raw) = k.strip_prefix('?') {
                lines.push(raw.to_string());
            } else if k.starts_with("u\t") {
                if !v.is_empty() {
                    lines.push(format!("{k}\t{v}"));
                }
            } else if k.starts_with("o\t") {
                if let Ok(d) = v.parse::<f32>() {
                    lines.push(format!("{k}\t{d:+.2}"));
                } else {
                    lines.push(format!("{k}\t{v}"));
                }
            } else {
                lines.push(format!("{k}\t{v}"));
            }
        }
    }
    if merged_count > 0 {
        notes.push(format!(
            "user/learning.txt：{merged_count} 条学习计数合并了多台设备的增量"
        ));
    }
    let header = pick_header(l.as_ref(), r.as_ref(), b.as_ref());
    let mut out = String::new();
    if header.is_empty() {
        out.push_str("# srf-learning v1\n");
    } else {
        for h in header {
            out.push_str(&h);
            out.push('\n');
        }
    }
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    Some(out.into_bytes())
}

// ------------------------------------------------------------------ user/stats.tsv

fn parse_stats(text: &str) -> TextMap {
    let mut m = TextMap {
        header: TextMap::header_lines(text),
        ..Default::default()
    };
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 4 && parts[0].len() == 10 {
            let valid = parts[1..].iter().all(|p| p.trim().parse::<u64>().is_ok());
            if valid {
                m.add(
                    parts[0].to_string(),
                    format!(
                        "{}\t{}\t{}",
                        parts[1].trim(),
                        parts[2].trim(),
                        parts[3].trim()
                    ),
                );
                continue;
            }
        }
        m.add(format!("?{line}"), String::new());
    }
    m
}

fn stats_nums(s: &str) -> Option<[u64; 3]> {
    let mut it = s.split('\t');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some([a, b, c])
}

pub fn merge_stats(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
    notes: &mut Vec<String>,
) -> Option<Vec<u8>> {
    let b = base
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_stats);
    let l = local
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_stats);
    let r = remote
        .and_then(|x| std::str::from_utf8(x).ok())
        .map(parse_stats);
    if local.is_some() && l.is_none()
        || remote.is_some() && r.is_none()
        || base.is_some() && b.is_none()
    {
        notes.push("user/stats.tsv：不是 UTF-8 文本，按整文件合并".into());
        return merge_bytes_generic(base, local, remote);
    }
    if l.is_none() && r.is_none() && b.is_none() {
        return None;
    }
    let empty = TextMap::default();
    let lm = l.as_ref().unwrap_or(&empty);
    let rm = r.as_ref().unwrap_or(&empty);
    let bm = b.as_ref().unwrap_or(&empty);
    let dates: BTreeSet<String> = lm
        .map
        .keys()
        .chain(rm.map.keys())
        .chain(bm.map.keys())
        .cloned()
        .collect();
    let mut lines = Vec::new();
    for date in dates {
        if date.starts_with('?') {
            // 原样保留的坏行，任一边有就留着
            if let Some(v) = lm.map.get(&date).or_else(|| rm.map.get(&date)) {
                let _ = v;
                lines.push(date[1..].to_string());
            }
            continue;
        }
        let bv = bm.map.get(&date).map(String::as_str);
        let lv = lm.map.get(&date).map(String::as_str);
        let rv = rm.map.get(&date).map(String::as_str);
        let picked: Option<String> = if lv == rv {
            lv.map(str::to_string)
        } else if lv == bv {
            rv.map(str::to_string)
        } else if rv == bv {
            lv.map(str::to_string)
        } else {
            match (lv, rv) {
                (Some(a), Some(c)) => match (stats_nums(a), stats_nums(c)) {
                    (Some(la), Some(lc)) => {
                        let lb = bv.and_then(stats_nums).unwrap_or([0, 0, 0]);
                        let out: Vec<String> = (0..3)
                            .map(|i| {
                                lb[i]
                                    .saturating_add(la[i].saturating_sub(lb[i]))
                                    .saturating_add(lc[i].saturating_sub(lb[i]))
                                    .to_string()
                            })
                            .collect();
                        Some(out.join("\t"))
                    }
                    _ => Some(a.to_string()),
                },
                (Some(a), None) => Some(a.to_string()),
                (None, Some(c)) => Some(c.to_string()),
                (None, None) => continue,
            }
        };
        if let Some(v) = picked {
            lines.push(format!("{date}\t{v}"));
        }
    }
    let header = pick_header(l.as_ref(), r.as_ref(), b.as_ref());
    let mut out = String::new();
    if header.is_empty() {
        out.push_str("# srf-stats v1\n");
    } else {
        for h in header {
            out.push_str(&h);
            out.push('\n');
        }
    }
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    let _ = notes;
    Some(out.into_bytes())
}

// ------------------------------------------------------------------ user/stats.json

/// 合并按设备的同步统计。同一格取最大值，反复同步不会翻倍。
/// 远端或本机文件来自更高版本时返回错误文本，让上层直接把「需要重新安装新版本」告诉用户。
pub fn merge_usage(
    base: Option<&[u8]>,
    local: Option<&[u8]>,
    remote: Option<&[u8]>,
) -> Result<Option<Vec<u8>>, String> {
    let parse = |bytes: Option<&[u8]>, side: &str| -> Result<Option<srf_stats::Usage>, String> {
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let text =
            std::str::from_utf8(bytes).map_err(|_| format!("{side}的统计文件不是 UTF-8 文本"))?;
        srf_stats::Usage::parse(text)
            .map(Some)
            .map_err(|err| format!("{side}：{err}"))
    };
    let l = parse(local, "本机")?;
    let r = parse(remote, "远端")?;
    // 基线只用来判断是否真有变化；统计只增不减，取并集即可。
    let _ = base;
    if l.is_none() && r.is_none() {
        return Ok(None);
    }
    let merged = match (l, r) {
        (Some(a), Some(b)) => srf_stats::Usage::merge_max(&a, &b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => return Ok(None),
    };
    Ok(Some(merged.to_json().into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> &[u8] {
        v.as_bytes()
    }

    #[test]
    fn words_merge_additions_and_keep_higher_weight() {
        let base = "你好\tsuan li\t100\n";
        let local = "你好\tsuan li\t110\n本机词\tben ji ci\t50\n";
        let remote = "你好\tsuan li\t120\n远端词\tyuan duan ci\t40\n";
        let mut notes = Vec::new();
        let out = merge_words(Some(s(base)), Some(s(local)), Some(s(remote)), &mut notes).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("你好\tsuan li\t120"), "{text}");
        assert!(text.contains("本机词\tben ji ci\t50"));
        assert!(text.contains("远端词\tyuan duan ci\t40"));
        assert!(notes.iter().any(|n| n.contains("取较大权重")));
    }

    #[test]
    fn words_deletion_propagates_if_other_side_unchanged() {
        let base = "a\ta\t1\nb\tb\t2\n";
        let local = "b\tb\t2\n"; // 删了 a
        let remote = "a\ta\t1\nb\tb\t2\n";
        let mut notes = Vec::new();
        let out = merge_words(Some(s(base)), Some(s(local)), Some(s(remote)), &mut notes).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("a\ta\t1"), "{text}");
        assert!(text.contains("b\tb\t2"));
    }

    #[test]
    fn learning_counts_add_deltas_from_two_devices() {
        let base = "w\t你好\t10\np\t说\t你好\t2\n";
        let local = "w\t你好\t12\np\t说\t你好\t2\nu\t张三丰\tzhang san feng\n";
        let remote = "w\t你好\t15\np\t说\t你好\t4\n";
        let mut notes = Vec::new();
        let out =
            merge_learning(Some(s(base)), Some(s(local)), Some(s(remote)), &mut notes).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("w\t你好\t17"), "{text}"); // 10 + 2 + 5
        assert!(text.contains("p\t说\t你好\t4"), "{text}"); // 2 + 0 + 2
        assert!(text.contains("u\t张三丰\tzhang san feng"), "{text}");
    }

    #[test]
    fn stats_add_new_counts_per_date() {
        let base = "# srf-stats v1\n2026-12-14\t100\t10\t1000\n";
        let local = "# srf-stats v1\n2026-12-14\t120\t12\t1400\n";
        let remote = "# srf-stats v1\n2026-12-14\t110\t11\t1200\n2026-12-15\t50\t5\t500\n";
        let mut notes = Vec::new();
        let out = merge_stats(Some(s(base)), Some(s(local)), Some(s(remote)), &mut notes).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("2026-12-14\t130\t13\t1600"), "{text}");
        assert!(text.contains("2026-12-15\t50\t5\t500"), "{text}");
    }

    #[test]
    fn usage_json_merges_devices_by_max() {
        let local = r#"{"2026-12-14":{"pc-a":100,"pc-b":20}}"#;
        let remote = r#"{"2026-12-14":{"pc-a":80,"pc-c":50},"2026-12-15":{"pc-c":30}}"#;
        let out = merge_usage(None, Some(s(local)), Some(s(remote)))
            .unwrap()
            .unwrap();
        let merged = srf_stats::Usage::parse(std::str::from_utf8(&out).unwrap()).unwrap();
        assert_eq!(merged.total_on("2026-12-14"), 100 + 20 + 50);
        assert_eq!(merged.total_on("2026-12-15"), 30);
        // 第一次同步（只有远端）与只有本机
        assert!(merge_usage(None, None, None).unwrap().is_none());
        let only_remote = merge_usage(None, None, Some(s(remote))).unwrap().unwrap();
        assert!(srf_stats::Usage::parse(std::str::from_utf8(&only_remote).unwrap()).is_ok());
    }

    #[test]
    fn usage_json_from_newer_version_is_rejected() {
        let newer = r#"{"_meta":{"format":99,"version":"9.9.9"},"2026-12-14":{"pc-a":1}}"#;
        let err = merge_usage(None, None, Some(s(newer))).unwrap_err();
        assert!(err.contains("9.9.9") && err.contains("重新安装"), "{err}");
    }

    #[test]
    fn config_merges_fields_and_keeps_local_paths() {
        let base = "[engine]\npage_size = 9\nenable_mixed_en = true\n\n[dict]\ndir = \"C:\\\\a\\\\data\"\nuser_dir = \"C:\\\\a\\\\user\"\n";
        let local = "[engine]\npage_size = 9\nenable_mixed_en = false\n\n[dict]\ndir = \"C:\\\\local\\\\data\"\nuser_dir = \"C:\\\\local\\\\user\"\n";
        let remote = "[engine]\npage_size = 7\nenable_mixed_en = true\n\n[dict]\ndir = \"C:\\\\remote\\\\data\"\nuser_dir = \"C:\\\\remote\\\\user\"\n";
        let mut notes = Vec::new();
        let out = merge_config(Some(s(base)), Some(s(local)), Some(s(remote)), &mut notes).unwrap();
        let v: Table = toml::from_str(std::str::from_utf8(&out).unwrap()).unwrap();
        assert_eq!(v["engine"]["page_size"].as_integer(), Some(7));
        assert_eq!(v["engine"]["enable_mixed_en"].as_bool(), Some(false));
        assert_eq!(v["dict"]["dir"].as_str(), Some("C:\\local\\data"));
        assert_eq!(v["dict"]["user_dir"].as_str(), Some("C:\\local\\user"));
    }

    #[test]
    fn config_first_sync_uses_defaults_as_base() {
        let mut local = srf_config::Settings::default();
        local.engine.page_size = 8;
        let local_text = toml::to_string_pretty(&local).unwrap();
        let mut remote = srf_config::Settings::default();
        remote.engine.page_size = 7;
        remote.ui.horizontal = false;
        let remote_text = toml::to_string_pretty(&remote).unwrap();
        // 本机改了 page_size(8)，远端改了 page_size(7) 与 horizontal：同字段冲突保留本机，
        // 远端别的字段要拉下来。
        let mut notes = Vec::new();
        let out = merge_config(
            None,
            Some(local_text.as_bytes()),
            Some(remote_text.as_bytes()),
            &mut notes,
        )
        .unwrap();
        let v: Table = toml::from_str(std::str::from_utf8(&out).unwrap()).unwrap();
        assert_eq!(v["engine"]["page_size"].as_integer(), Some(8));
        assert_eq!(v["ui"]["horizontal"].as_bool(), Some(false));
    }
}
