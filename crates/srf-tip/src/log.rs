//! 最小诊断日志。
//!
//! TIP 出问题时的表现都很安静：语言栏选得到、切过去没反应、候选不出现。
//! 这些失败都发生在宿主进程里，没有控制台、没有窗口，看不着也抓不到。
//! 所以把关键事件写进一个文件，出事时直接翻。
//!
//! 句柄在本进程里缓存着不关，靠 `FILE_APPEND_DATA` 的原子追加写：
//! 每个键都要写一行，一次打开+关闭比这一行本身还贵。

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::SystemInformation::GetLocalTime;

/// 日志文件：`<安装目录>\logs\tip.log`。
fn log_path() -> Option<PathBuf> {
    let dir = srf_config::Settings::default_path().parent()?.to_path_buf();
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).ok()?;
    Some(logs.join("tip.log"))
}

/// 缓存的只追加句柄。整个进程一份，复用到底。
fn file() -> Option<&'static Mutex<std::fs::File>> {
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let path = log_path()?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// 当前进程的可执行文件名，用来分辨是谁加载了 TIP。
fn exe_name() -> String {
    let mut buf = [0u16; 260];
    let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    if n == 0 {
        return "?".into();
    }
    let full = String::from_utf16_lossy(&buf[..n]);
    full.rsplit('\\').next().unwrap_or(&full).to_string()
}

fn stamp() -> String {
    let t: SYSTEMTIME = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// 写一行日志。
///
/// 每行一次 `write_all`：句柄是缓存的、以追加方式打开的，多进程并发写时
/// 一次写出的整行不会和别人的行交错。
pub fn log(msg: impl AsRef<str>) {
    let Some(handle) = file() else {
        return;
    };
    let line = format!(
        "{} [{:>6}] {} — {}\r\n",
        stamp(),
        std::process::id(),
        exe_name(),
        msg.as_ref()
    );
    // 整行一次写：多个宿主进程同时写同一个文件时，分几次写会让两行互相插进对方中间
    if let Ok(mut f) = handle.lock() {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 写一行日志并带上 `Result` 的错误信息，成功时只记「ok」。
pub fn log_result<T>(what: &str, r: &windows::core::Result<T>) {
    match r {
        Ok(_) => log(format!("{what}: ok")),
        Err(e) => log(format!("{what}: 失败 {}", e.code())),
    }
}
