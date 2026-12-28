//! 登录自启：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 里的三条常驻命令。
//!
//! 引擎、粘贴板面板、托盘各占一条。引擎这条是输入法能不能「开机就能用」的关键：
//! TSF 只在某个宿主进程真正激活输入法时才拉起引擎，而登录后到用户第一次点进
//! 文本框之间可能隔很久；那段时间里语言栏看得见、Win+Space 也切得过去，按键却
//! 全落进应用。登录时先把引擎起好，这个问题就不存在。
//!
//! 用 `reg.exe` 而不是 Registry API：这里一年执行两三次，几十行 unsafe 不值当。
//! 只写 HKCU，不需要管理员。

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// 引擎常驻项的名字。
pub const ENGINE_VALUE: &str = "DLZ-SRF";
/// 粘贴板面板常驻项（全局热键需要独立进程）。
pub const PANEL_VALUE: &str = "DLZ-SRF-Panel";
/// 托盘常驻项。
pub const TRAY_VALUE: &str = "DLZ-SRF-Tray";

fn set(name: &str, value: &str) -> bool {
    Command::new("reg")
        .args(["add", RUN_KEY, "/v", name, "/t", "REG_SZ", "/d"])
        .arg(value)
        .arg("/f")
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn delete(name: &str) {
    let _ = Command::new("reg")
        .args(["delete", RUN_KEY, "/v", name, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// 写入/更新自启项。`panel`、`tray` 为 false 时把对应那条删掉，
/// 否则关掉开关后下次登录又会冒出来。
///
/// 返回引擎那条是否写成功。
pub fn enable(exe: &Path, panel: bool, tray: bool) -> bool {
    // 不写死 --dict：引擎启动时自己读配置里的主词库目录，换了位置无需重写自启项
    let command = if exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("srf-launcher.exe"))
    {
        "serve".to_string()
    } else {
        crate::engine_serve_args()
    };
    let engine = format!("\"{}\" {command}", exe.display());
    let ok = set(ENGINE_VALUE, &engine);
    if panel {
        set(PANEL_VALUE, &format!("\"{}\" panel", exe.display()));
    } else {
        delete(PANEL_VALUE);
    }
    if tray {
        set(TRAY_VALUE, &format!("\"{}\" tray", exe.display()));
    } else {
        delete(TRAY_VALUE);
    }
    ok
}

/// 撤掉全部三条。卸载、或设置里关掉开机自启时用。
pub fn disable() {
    for name in [ENGINE_VALUE, PANEL_VALUE, TRAY_VALUE] {
        delete(name);
    }
}

/// 引擎自启项是否已存在（`srf status` 用）。
pub fn is_enabled() -> bool {
    Command::new("reg")
        .args(["query", RUN_KEY, "/v", ENGINE_VALUE])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
