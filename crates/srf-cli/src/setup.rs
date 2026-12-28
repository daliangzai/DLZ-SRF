//! 图形安装向导：单文件 `DLZ-SRF-Setup-v<版本>.exe`。
//!
//! 发布脚本把下面这段 stub 与一个 zip 载荷（`DLZ-SRF.exe`、`srf_tip.dll`、
//! `data\lexicon.txt`、`data\grammars\...gram`）拼成同一个 exe：zip 在末尾，
//! 最后 16 字节是 `u64 zip 长度 + "DLZSRF01"`。运行向导时先把自己解压到临时
//! 目录，再调载荷里的 `DLZ-SRF.exe install` / `DLZ-SRF.exe uninstall` 完成复制、注册
//! 或卸载、修复。
//!
//! 界面和设置窗口同源：完全自绘（无原生子控件），复用 `srf-ui` 的调色板、
//! 字体、图标与绘制方式：自绘标题栏 + 左侧任务导航 + 卡片 + 圆角 + 开关 +
//! 深浅色切换 + 每显示器 DPI v2。唯一例外是安装目录输入框，用无边框的原生
//! EDIT 叠在自绘底框上，这样中文路径输入、粘贴、选中和输入法都能正常工作。
//!
//! 不打包时直接 cargo 构建出来的是没载荷的 stub，运行会提示用
//! `scripts\package-release.ps1` 重新打包。
//!
//! 支持无界面参数（验收与自动化用）：
//!   `--silent [--install-dir <目录>] [--stage-only]`
//!   `--silent --repair [--stage-only]`
//!   `--silent --uninstall [--delete-data]`
//! 旧参数 `--config-dir` / `--dict-dir` / `--user-dir` 仍可作为单独覆盖使用。
//! 日志写到 `<安装目录>\logs\setup.log`，退出码 0/1。
//! `--stage-only` 只复制文件、不注册，也不需要管理员权限。

#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use srf_config::Settings;
use srf_ui::fonts::DEFAULT_FAMILY;
use srf_ui::settings_window::theme::{self, Fonts, Palette, Rgb};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, MAX_PATH, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, Ellipse, ExtSelectClipRgn, FillRect, GetMonitorInfoW, GetStockObject,
    GetTextExtentPoint32W, GetTextMetricsW, HBRUSH, HDC, HFONT, HGDIOBJ, IntersectClipRect, LineTo,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, MoveToEx, NULL_BRUSH, PS_SOLID,
    RGN_AND, RestoreDC, RoundRect, SRCCOPY, SaveDC, ScreenToClient, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT, TextOutW,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_READ, RegCloseKey, RegOpenKeyExW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::{
    BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IsUserAnAdmin,
    SHBrowseForFolderW, SHGetPathFromIDListW, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, HMENU, HTCAPTION, HTCLIENT, IDC_ARROW, IDYES, KillTimer,
    LoadCursorW, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO, MSG, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassW, SW_HIDE, SW_MINIMIZE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_PRINTCLIENT,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
};
use windows::core::{PCWSTR, w};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CLASS_NAME: PCWSTR = w!("DLZSRF.SetupWindow");
const WM_ASYNC_PROGRESS: u32 = 0x8000 + 1;
/// WM_MOUSELEAVE 只有 Win32_UI_Controls 里有常量，这里省一个 feature。
const MSG_MOUSELEAVE: u32 = 0x02A3;
const TIMER_ANIM: usize = 1;

const EDIT_ID_INSTALL: i32 = 101;
const EN_SETFOCUS_CODE: u32 = 0x0001;
const EN_KILLFOCUS_CODE: u32 = 0x0002;
const EN_CHANGE_CODE: u32 = 0x0300;

/// 创建 EDIT 用的样式位（Win32 原值，避免不同 windows crate 版本的包装类型差异）。
const WS_CHILD_V: u32 = 0x4000_0000;
const WS_TABSTOP_V: u32 = 0x0001_0000;
const ES_AUTOHSCROLL_V: u32 = 0x0080;

/// 逻辑布局尺寸（96 DPI 下的像素）。
const TITLE_H: f32 = 46.0;
const NAV_W: f32 = 204.0;
const FOOTER_H: f32 = 60.0;
const WINDOW_W: f32 = 920.0;
const WINDOW_H: f32 = 660.0;
const PAD_X: f32 = 32.0;
const HEAD_TOP: f32 = 24.0;
const HEAD_H: f32 = 76.0;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PAYLOAD_MAGIC: &[u8; 8] = b"DLZSRF01";
/// 内嵌载荷的 zip：`[stub exe][zip][u64 zip_len][magic 8B]`。
const TRAILER_LEN: u64 = 16;

// ---------------------------------------------------------------------------
// 参数与流程
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Install,
    Repair,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Nav {
    Install,
    Repair,
    Uninstall,
}

impl Nav {
    const ALL: [Nav; 3] = [Nav::Install, Nav::Repair, Nav::Uninstall];

    fn title(self) -> &'static str {
        match self {
            Nav::Install => "安装",
            Nav::Repair => "修复",
            Nav::Uninstall => "卸载",
        }
    }
}

fn nav_of_op(op: Op) -> Nav {
    match op {
        Op::Install => Nav::Install,
        Op::Repair => Nav::Repair,
        Op::Uninstall => Nav::Uninstall,
    }
}

#[derive(Default)]
struct Args {
    silent: bool,
    stage_only: bool,
    repair: bool,
    uninstall: bool,
    delete_data: bool,
    install_dir: Option<PathBuf>,
    /// 旧版参数：单独覆盖派生目录，保留给已有自动化脚本。
    config_dir: Option<PathBuf>,
    dict_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
}

impl Args {
    fn op(&self) -> Op {
        if self.uninstall {
            Op::Uninstall
        } else if self.repair {
            Op::Repair
        } else {
            Op::Install
        }
    }
}

fn parse_args() -> Args {
    let mut out = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--silent" => out.silent = true,
            "--stage-only" => out.stage_only = true,
            "--repair" => out.repair = true,
            "--uninstall" => out.uninstall = true,
            "--delete-data" => out.delete_data = true,
            "--install-dir" => out.install_dir = it.next().map(PathBuf::from),
            "--config-dir" => out.config_dir = it.next().map(PathBuf::from),
            "--dict-dir" => out.dict_dir = it.next().map(PathBuf::from),
            "--user-dir" => out.user_dir = it.next().map(PathBuf::from),
            _ => {}
        }
    }
    // 双击安装根目录里的 `Uninstall DLZ-SRF.exe`：文件名就是意图，默认进卸载页。
    let by_name = std::env::current_exe()
        .ok()
        .and_then(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with("Uninstall"))
        })
        .unwrap_or(false);
    if by_name && !out.uninstall && !out.repair {
        out.uninstall = true;
    }
    out
}

#[derive(Clone)]
struct Job {
    op: Op,
    /// 安装根目录：程序、配置、词库与用户数据都相对它派生。
    install_dir: PathBuf,
    /// 旧参数覆盖（仅无界面模式使用；None 表示按安装目录派生）。
    config_dir: Option<PathBuf>,
    dict_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
    stage_only: bool,
    start_engine: bool,
    /// 桌面快捷方式。
    desktop_shortcut: bool,
    /// 开始菜单快捷方式。
    start_menu_shortcut: bool,
    /// 登录自启。
    autostart: bool,
    keep_data: bool,
}

impl Job {
    fn config_dir(&self) -> PathBuf {
        self.config_dir.clone().unwrap_or_else(|| {
            if self.install_dir == Settings::root_dir() {
                Settings::default_path()
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| self.install_dir.clone())
            } else {
                self.install_dir.clone()
            }
        })
    }

    fn dict_dir(&self) -> PathBuf {
        self.dict_dir.clone().unwrap_or_else(|| {
            if self.install_dir == Settings::root_dir() {
                Settings::load_or_create(&Settings::default_path())
                    .map(|s| s.dict.dir)
                    .unwrap_or_else(|_| self.install_dir.join("data"))
            } else {
                self.install_dir.join("data")
            }
        })
    }

    fn user_dir(&self) -> PathBuf {
        self.user_dir.clone().unwrap_or_else(|| {
            if self.install_dir == Settings::root_dir() {
                Settings::load_or_create(&Settings::default_path())
                    .map(|s| s.dict.user_dir)
                    .unwrap_or_else(|_| self.install_dir.join("user"))
            } else {
                self.install_dir.join("user")
            }
        })
    }
}

#[derive(Clone, Debug)]
struct Report {
    /// 左侧标签 + 右侧值，例如「配置文件」+ 路径。
    rows: Vec<(String, String)>,
    note: String,
}

#[derive(Default)]
struct Shared {
    lines: Vec<String>,
    status: String,
    progress: f32,
    running: bool,
    finished: Option<Result<Report, String>>,
}

fn default_install_dir(args: &Args) -> PathBuf {
    args.install_dir.clone().unwrap_or_else(Settings::root_dir)
}

/// 升级时继承用户已经选过的安装选项；新安装沿用向导默认值。
fn install_options(installed: bool, settings: &Settings) -> (bool, bool, bool) {
    if !installed {
        return (true, true, true);
    }
    let desktop = shortcut_exists_in(true);
    let start_menu = shortcut_exists_in(false);
    (desktop, start_menu, settings.app.autostart)
}

fn shortcut_exists_in(desktop: bool) -> bool {
    let dir = if desktop {
        shortcut_dir_desktop()
    } else {
        shortcut_dir_start_menu()
    };
    dir.is_some_and(|path| path.join("DLZ-SRF 中文输入法.lnk").is_file())
}

fn shortcut_dir_desktop() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Desktop)
}

fn shortcut_dir_start_menu() -> Option<PathBuf> {
    known_folder_path(&windows::Win32::UI::Shell::FOLDERID_Programs)
}

fn known_folder_path(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
    let raw = unsafe { SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None) }.ok()?;
    let path = unsafe { raw.to_string() }.ok().map(PathBuf::from);
    unsafe { CoTaskMemFree(Some(raw.0 as *const c_void)) };
    path
}

fn absolute(p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    }
}

// ---------------------------------------------------------------------------
// 载荷与流程
// ---------------------------------------------------------------------------

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 解包目录由此对象持有；直到载荷程序运行结束后才清理临时文件。
struct PreparedPayload {
    _temp: TempDir,
    dir: PathBuf,
}

impl PreparedPayload {
    fn exe(&self) -> PathBuf {
        payload_exe(&self.dir)
    }
}

/// 把自己的 exe 尾巴上的 zip 载荷复制到 `dst`。
fn extract_embedded_zip(dst: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("找不到当前程序：{e}"))?;
    let mut f = File::open(&exe).map_err(|e| format!("打开 {} 失败：{e}", exe.display()))?;
    let len = f
        .metadata()
        .map_err(|e| format!("读取 {} 失败：{e}", exe.display()))?
        .len();
    let not_packaged =
        "这是开发构建，没有内嵌安装组件。请用 scripts\\package-release.ps1 打包后再运行。";
    if len < TRAILER_LEN {
        return Err(not_packaged.into());
    }
    f.seek(SeekFrom::End(-(TRAILER_LEN as i64)))
        .map_err(|e| format!("读取安装包头失败：{e}"))?;
    let mut trailer = [0u8; 16];
    f.read_exact(&mut trailer)
        .map_err(|e| format!("读取安装包头失败：{e}"))?;
    // 尾部布局：`[u64 zip 长度][magic 8 字节]`
    if &trailer[8..16] != PAYLOAD_MAGIC {
        return Err(not_packaged.into());
    }
    let zip_len = u64::from_le_bytes(trailer[0..8].try_into().unwrap());
    if zip_len == 0 || zip_len > len - TRAILER_LEN {
        return Err("安装包尾部数据损坏，请重新下载。".into());
    }
    f.seek(SeekFrom::Start(len - TRAILER_LEN - zip_len))
        .map_err(|e| format!("定位安装包失败：{e}"))?;
    let mut out = File::create(dst).map_err(|e| format!("创建临时文件失败：{e}"))?;
    let copied = std::io::copy(&mut f.take(zip_len), &mut out)
        .map_err(|e| format!("写出安装包失败：{e}"))?;
    if copied != zip_len {
        return Err("安装包不完整，请重新下载。".into());
    }
    Ok(())
}

/// 当前 exe 是不是打包好的安装程序（尾部带 zip 载荷）。
///
/// 安装根目录里的 `Uninstall DLZ-SRF.exe` 是同一份 stub，但没有载荷：卸载时它
/// 改用已安装的 `bin\DLZ-SRF.exe`，不用再解压一遍程序与词库。
fn has_payload() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(mut f) = File::open(&exe) else {
        return false;
    };
    let Ok(meta) = f.metadata() else {
        return false;
    };
    if meta.len() < TRAILER_LEN as u64 {
        return false;
    }
    if f.seek(SeekFrom::End(-(TRAILER_LEN as i64))).is_err() {
        return false;
    }
    let mut trailer = [0u8; 16];
    if f.read_exact(&mut trailer).is_err() {
        return false;
    }
    &trailer[8..16] == PAYLOAD_MAGIC && u64::from_le_bytes(trailer[0..8].try_into().unwrap()) > 0
}

/// 解出载荷并返回临时目录与 payload 路径。临时目录跟着返回值走，离开作用域自动删。
fn prepare_payload(
    log: &mut dyn FnMut(&str),
    progress: &mut dyn FnMut(f32, &str),
) -> Result<PreparedPayload, String> {
    progress(0.04, "正在解压安装组件（约 65 MB）…");
    log("正在解压安装组件（约 65 MB）…");
    let temp_path = std::env::temp_dir().join(format!("DLZ-SRF-setup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_path);
    let temp = TempDir(temp_path);
    fs::create_dir_all(&temp.0).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let zip = temp.0.join("payload.zip");
    extract_embedded_zip(&zip)?;
    let payload = temp.0.join("payload");
    fs::create_dir_all(&payload).map_err(|e| format!("创建解压目录失败：{e}"))?;

    let system_tar = PathBuf::from(r"C:\Windows\System32\tar.exe");
    let tar = if system_tar.is_file() {
        system_tar
    } else {
        PathBuf::from("tar.exe")
    };
    let out = Command::new(&tar)
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(&payload)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("无法启动 tar.exe 解压安装包：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "解压安装包失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let srf = payload_exe(&payload);
    let dict = payload.join("data").join("lexicon.txt");
    if !srf.is_file() || !payload.join("srf-launcher.exe").is_file() || !dict.is_file() {
        return Err(format!(
            "安装包内容不完整（缺少 {}、启动器或词库），请重新下载。",
            srf.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    log("安装组件已解压");
    progress(0.28, "安装组件已解压");
    Ok(PreparedPayload {
        _temp: temp,
        dir: payload,
    })
}

/// 载荷里的主程序：新包叫 `DLZ-SRF.exe`，旧包叫 `srf.exe`，两种都认。
fn payload_exe(payload: &Path) -> PathBuf {
    let new = payload.join("DLZ-SRF.exe");
    if new.is_file() {
        return new;
    }
    payload.join("srf.exe")
}

/// 跑载荷里的 `DLZ-SRF.exe`，把输出逐行转给日志。成功返回 Ok，否则带上退出码和最后一条输出。
fn run_srf(srf: &Path, args: &[&std::ffi::OsStr], log: &mut dyn FnMut(&str)) -> Result<(), String> {
    let out = Command::new(srf)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 {}：{e}", srf.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut last_line = String::new();
    for line in stdout.lines().chain(stderr.lines()) {
        let line = line.trim_end();
        if !line.is_empty() {
            log(line);
            last_line = line.to_string();
        }
    }
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let name = srf
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        return Err(if last_line.is_empty() {
            format!("{name} 退出码 {code}")
        } else {
            format!("{name} 退出码 {code}：{last_line}")
        });
    }
    Ok(())
}

fn run_job(
    job: &Job,
    log: &mut dyn FnMut(&str),
    progress: &mut dyn FnMut(f32, &str),
) -> Result<Report, String> {
    // 卸载不需要程序与词库，优先用安装包里带的那份；独立卸载器没有载荷，
    // 直接调安装目录里的 `bin\DLZ-SRF.exe uninstall`。
    if job.op == Op::Uninstall {
        return run_uninstall(job, log, progress);
    }

    let payload = prepare_payload(log, progress)?;
    let srf = payload.exe();
    let dict = payload.dir.join("data").join("lexicon.txt");

    match job.op {
        Op::Install | Op::Repair => {
            let verb = if job.op == Op::Install {
                "安装"
            } else {
                "修复"
            };
            let install_dir = job.install_dir.clone();
            log(&format!("安装目录：{}", install_dir.display()));
            log(&format!(
                "配置文件：{}",
                job.config_dir().join("config.toml").display()
            ));
            log(&format!("主词库目录：{}", job.dict_dir().display()));
            log(&format!("用户词库目录：{}", job.user_dir().display()));
            if job.stage_only {
                progress(0.34, "正在复制程序与词库（只复制，不注册）…");
            } else {
                progress(0.34, "正在复制程序与词库并注册输入法…");
            }
            log("正在复制程序与词库并注册输入法（可能需要几秒）…");
            let mut args: Vec<&std::ffi::OsStr> = vec![
                std::ffi::OsStr::new("install"),
                std::ffi::OsStr::new("--dict"),
                dict.as_os_str(),
                std::ffi::OsStr::new("--install-dir"),
                install_dir.as_os_str(),
                std::ffi::OsStr::new("--yes"),
            ];
            if let Some(dir) = job.config_dir.as_ref() {
                args.push(std::ffi::OsStr::new("--config-dir"));
                args.push(dir.as_os_str());
            }
            if let Some(dir) = job.dict_dir.as_ref() {
                args.push(std::ffi::OsStr::new("--dict-dir"));
                args.push(dir.as_os_str());
            }
            if let Some(dir) = job.user_dir.as_ref() {
                args.push(std::ffi::OsStr::new("--user-dir"));
                args.push(dir.as_os_str());
            }
            args.push(std::ffi::OsStr::new("--autostart"));
            args.push(std::ffi::OsStr::new(if job.autostart {
                "true"
            } else {
                "false"
            }));
            if job.desktop_shortcut {
                args.push(std::ffi::OsStr::new("--desktop-shortcut"));
            }
            if !job.start_menu_shortcut {
                args.push(std::ffi::OsStr::new("--no-start-menu-shortcut"));
            }
            if job.stage_only {
                args.push(std::ffi::OsStr::new("--stage-only"));
            }
            if let Err(err) = run_srf(&srf, &args, log) {
                return Err(format!("{verb}失败（{err}）"));
            }
            if !job.stage_only {
                progress(0.88, "正在启动引擎与托盘…");
                if job.start_engine {
                    // 引擎与托盘由 `install` 自己拉起（不继承句柄、不弹控制台），
                    // 这里只记一行，避免重复启动两份进程。
                    log("引擎与托盘已由安装程序拉起");
                }
            }
            progress(1.0, "全部完成。");
            log("全部完成。");
            let note = if job.stage_only {
                "已复制文件，未注册（--stage-only）。".to_string()
            } else {
                "按 Win+Space（或点任务栏输入法图标）选择「DLZ-SRF 中文输入法」。".to_string()
            };
            Ok(Report {
                rows: vec![
                    ("安装目录".into(), install_dir.display().to_string()),
                    (
                        "配置文件".into(),
                        job.config_dir().join("config.toml").display().to_string(),
                    ),
                    ("主词库".into(), job.dict_dir().display().to_string()),
                    ("用户词库".into(), job.user_dir().display().to_string()),
                ],
                note,
            })
        }
        // 上面已经提前分流到 run_uninstall
        Op::Uninstall => Err("内部错误：卸载流程没有分流".into()),
    }
}

/// 卸载：有载荷就用安装包里的主程序，没有就用安装目录里已经装好的那份。
fn run_uninstall(
    job: &Job,
    log: &mut dyn FnMut(&str),
    progress: &mut dyn FnMut(f32, &str),
) -> Result<Report, String> {
    let payload = if has_payload() {
        Some(prepare_payload(log, progress)?)
    } else {
        None
    };
    let srf = if let Some(payload) = &payload {
        payload.exe()
    } else {
        log("独立卸载器：使用安装目录里的 DLZ-SRF.exe");
        let exe = installed_exe();
        if !exe.is_file() {
            return Err(format!(
                "没有找到已安装的 DLZ-SRF.exe（{}），可能已经卸载过了。",
                Settings::root_dir().display()
            ));
        }
        exe
    };

    // 卸载前先记下当前实际的配置目录与用户目录，`--delete-data` 时用来删已知文件。
    let config_path = Settings::default_path();
    let settings = if config_path.is_file() {
        Settings::load_or_create(&config_path).unwrap_or_default()
    } else {
        Settings::default()
    };
    let root = Settings::root_dir();
    let cfg_dir = Settings::config_dir();
    let dict_dir = settings.dict.dir.clone();
    let user_dir = settings.dict.user_dir.clone();

    progress(0.34, "正在撤掉输入法注册与自启项…");
    log("正在退出引擎、托盘与设置窗口…");
    log("正在撤销输入法注册、开机自启与「应用和功能」条目…");
    run_srf(&srf, &[std::ffi::OsStr::new("uninstall")], log)
        .map_err(|err| format!("卸载失败（{err}）"))?;

    if !job.keep_data {
        progress(0.86, "正在删除配置文件与用户词库…");
        log("正在删除配置文件与用户词库…");
        remove_user_data(&root, &cfg_dir, &dict_dir, &user_dir, log);
    }
    progress(1.0, "卸载完成。");
    log("全部完成。");
    let data_note = if job.keep_data {
        "配置与用户词库已保留，重新安装后可继续使用。".to_string()
    } else {
        "配置、用户词库与学习记录已删除。".to_string()
    };
    Ok(Report {
        rows: vec![
            ("安装目录".into(), root.display().to_string()),
            (
                "配置与用户词库".into(),
                if job.keep_data {
                    "已保留".into()
                } else {
                    "已删除".into()
                },
            ),
        ],
        note: format!("{data_note}重新登录或重启输入法进程后语言栏里才会消失。"),
    })
}

/// 只删除安装程序自己创建的文件与目录里的已知内容，不整目录递归删除。
fn remove_user_data(
    root: &Path,
    cfg_dir: &Path,
    dict_dir: &Path,
    user_dir: &Path,
    log: &mut dyn FnMut(&str),
) {
    let ptr_path = Settings::pointer_path();
    let mut files: Vec<PathBuf> = vec![
        cfg_dir.join("config.toml"),
        root.join("paths.toml"),
        ptr_path,
        dict_dir.join("lexicon.txt"),
        dict_dir.join("grammar.gram"),
    ];
    for name in [
        "words.txt",
        "learning.txt",
        "stats.tsv",
        "stats.json",
        "phrases.txt",
        "date_plugins.toml",
        "rime-ice.txt",
    ] {
        files.push(user_dir.join(name));
    }
    for file in files {
        if !file.is_file() {
            continue;
        }
        match fs::remove_file(&file) {
            Ok(()) => log(&format!("已删除 {}", file.display())),
            Err(e) => log(&format!("未能删除 {}：{e}", file.display())),
        }
    }
    let dicts = user_dir.join("dicts");
    if dicts.is_dir() {
        match fs::remove_dir_all(&dicts) {
            Ok(()) => log(&format!("已删除 {}", dicts.display())),
            Err(e) => log(&format!("未能删除 {}：{e}", dicts.display())),
        }
    }
    // 只清空目录；目录里还有用户自己的文件就留着。
    for dir in [
        cfg_dir,
        dict_dir,
        user_dir,
        &root.join("data"),
        &root.join("user"),
        &root.join("bin"),
    ] {
        if dir != root && dir.is_dir() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn run_silent(args: &Args) -> i32 {
    let op = args.op();
    let installed = detect_installed().is_some();
    let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
    let (desktop, start_menu, autostart) = install_options(installed, &settings);
    let job = match op {
        Op::Install => Job {
            op,
            install_dir: absolute(default_install_dir(args)),
            config_dir: args.config_dir.clone().map(absolute),
            dict_dir: args.dict_dir.clone().map(absolute),
            user_dir: args.user_dir.clone().map(absolute),
            stage_only: args.stage_only,
            start_engine: true,
            desktop_shortcut: desktop,
            start_menu_shortcut: start_menu,
            autostart,
            keep_data: true,
        },
        Op::Repair => Job {
            op,
            install_dir: absolute(Settings::root_dir()),
            config_dir: None,
            dict_dir: None,
            user_dir: None,
            stage_only: args.stage_only,
            start_engine: true,
            desktop_shortcut: desktop,
            start_menu_shortcut: start_menu,
            autostart,
            keep_data: true,
        },
        Op::Uninstall => Job {
            op,
            install_dir: absolute(Settings::root_dir()),
            config_dir: None,
            dict_dir: None,
            user_dir: None,
            stage_only: false,
            start_engine: false,
            desktop_shortcut: false,
            start_menu_shortcut: false,
            autostart: false,
            keep_data: !args.delete_data,
        },
    };
    let log_root = match op {
        Op::Install => job.install_dir.clone(),
        _ => Settings::root_dir(),
    };
    let log_dir = log_root.join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("setup.log");
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let file = std::cell::RefCell::new(file);
    let record = |line: &str| {
        if let Some(f) = file.borrow_mut().as_mut() {
            use std::io::Write as _;
            let _ = writeln!(f, "{line}");
        }
    };
    let mode = match op {
        Op::Install => "silent",
        Op::Repair => "silent --repair",
        Op::Uninstall => "silent --uninstall",
    };
    record(&format!("=== DLZ-SRF 安装向导 v{VERSION}（{mode}）==="));
    let result = run_job(&job, &mut |line| record(line), &mut |_p, status| {
        // 状态变化就记一行，和日志里的明细放在一起
        record(status);
    });
    match result {
        Ok(report) => {
            for (k, v) in &report.rows {
                record(&format!("{k}：{v}"));
            }
            record(&report.note);
            record("结果：成功");
            0
        }
        Err(err) => {
            record(&format!("结果：失败：{err}"));
            1
        }
    }
}

fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() }.as_bool()
}

fn relaunch_elevated() -> bool {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            show_error(&format!("找不到当前程序：{e}"));
            return false;
        }
    };
    let params: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| {
            if a.contains(' ') || a.contains('\t') {
                format!("\"{a}\"")
            } else {
                a
            }
        })
        .collect();
    let params = params.join(" ");
    let exe_w: Vec<u16> = exe
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let params_w: Vec<u16> = params.encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        show_error("无法请求管理员权限。安装输入法需要在 UAC 弹窗里点「是」。");
        return false;
    }
    true
}

fn show_error(msg: &str) {
    let msg_w = wide(msg);
    let cap_w = wide("DLZ-SRF 安装向导");
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(cap_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn main() {
    let args = parse_args();
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let needs_admin = match args.op() {
        Op::Uninstall => true,
        _ => !args.stage_only,
    };
    if needs_admin && !is_admin() {
        if relaunch_elevated() {
            std::process::exit(0);
        }
        std::process::exit(1);
    }

    if args.silent {
        std::process::exit(run_silent(&args));
    }

    if let Err(err) = run_gui(&args) {
        show_error(&format!("安装向导无法启动：{err}"));
    }
}

// ---------------------------------------------------------------------------
// 界面状态与布局
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SwitchId {
    OpenSettings,
    DesktopShortcut,
    StartMenuShortcut,
    Autostart,
    KeepData,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Nav(Nav),
    Minimize,
    Close,
    ThemeToggle,
    Browse(usize),
    Switch(SwitchId),
    ResetDir,
    Primary,
    Secondary,
    Extra,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Setup(Nav),
    Progress(Op),
    Done(Op),
}

struct InstalledInfo {
    version: Option<String>,
    registered: bool,
}

struct Ui {
    hwnd: HWND,
    instance: HINSTANCE,
    scale: f32,
    fonts: Option<Fonts>,
    dark: bool,
    theme_override: Option<bool>,
    ui_family: String,
    page: Page,
    /// 独立卸载器（安装根目录里的 `Uninstall DLZ-SRF.exe`）：只显示卸载任务。
    only_uninstall: bool,
    hover: Option<Hit>,
    edit_install: HWND,
    edit_brush: HBRUSH,
    focus_field: Option<usize>,
    opt_open_settings: bool,
    opt_desktop: bool,
    opt_start_menu: bool,
    opt_autostart: bool,
    opt_keep_data: bool,
    installed: Option<InstalledInfo>,
    info_rows: Vec<(String, String)>,
    def_install: PathBuf,
    form_error: Option<String>,
    shared: Arc<Mutex<Shared>>,
    shown_progress: f32,
    target_progress: f32,
    stage_only: bool,
    last_job: Option<Job>,
}

impl Ui {
    /// 独立卸载器没有安装载荷，导航里只留「卸载」。
    fn nav_visible(&self, nav: Nav) -> bool {
        !self.only_uninstall || nav == Nav::Uninstall
    }

    fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn edits(&self) -> [HWND; 1] {
        [self.edit_install]
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        if !self.edit_brush.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.edit_brush.0));
            }
        }
    }
}

enum PageGeom {
    Install {
        banner: Option<RECT>,
        path_card: RECT,
        rows: [RECT; 1],
        fields: [RECT; 1],
        browse: [RECT; 1],
        opt_card: RECT,
        opt_rows: [RECT; 4],
    },
    Repair {
        warning: Option<RECT>,
        info_card: RECT,
        info_rows: Vec<RECT>,
        note_card: RECT,
    },
    Uninstall {
        info_card: RECT,
        remove_card: RECT,
        remove_rows: Vec<RECT>,
        opt_card: RECT,
        opt_row: RECT,
    },
    Progress {
        prog_card: RECT,
        log_card: RECT,
    },
    Done {
        hero_card: RECT,
        summary_card: Option<RECT>,
        summary_rows: Vec<RECT>,
    },
}

struct Layout {
    content: RECT,
    footer: RECT,
    theme_btn: RECT,
    minimize: RECT,
    close: RECT,
    parts: Vec<(Hit, RECT)>,
    edits: Option<[RECT; 1]>,
    geom: PageGeom,
}

fn px(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn measure(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut size = windows::Win32::Foundation::SIZE::default();
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
        SelectObject(hdc, old);
    }
    size.cx
}

fn text_height(hdc: HDC, font: HFONT) -> i32 {
    let mut tm = TEXTMETRICW::default();
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextMetricsW(hdc, &mut tm);
        SelectObject(hdc, old);
    }
    tm.tmHeight
}

fn wrap_lines(hdc: HDC, text: &str, font: HFONT, width: i32) -> Vec<String> {
    let mut out = Vec::new();
    if width <= 0 {
        return out;
    }
    for para in text.split('\n') {
        let mut line = String::new();
        let mut line_w = 0;
        for ch in para.chars() {
            let cw = measure(hdc, &ch.to_string(), font);
            if line_w + cw > width && !line.is_empty() {
                out.push(std::mem::take(&mut line));
                line_w = 0;
            }
            line.push(ch);
            line_w += cw;
        }
        out.push(line);
    }
    out
}

fn button_w(label: &str) -> f32 {
    match label {
        "取消" | "关闭" => 82.0,
        "打开设置" => 100.0,
        "开始安装" | "开始升级" | "开始修复" => 106.0,
        _ => 96.0,
    }
}

/// 底部按钮：(附加, 次要, 主要)。主要按钮在最右边。
fn footer_labels(
    st: &Ui,
) -> (
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
) {
    match st.page {
        Page::Setup(Nav::Install) => (
            None,
            Some("取消"),
            Some(if st.installed.is_some() {
                "开始升级"
            } else {
                "开始安装"
            }),
        ),
        Page::Setup(Nav::Repair) => (
            None,
            Some("取消"),
            Some(if st.installed.is_some() {
                "开始修复"
            } else {
                "去安装"
            }),
        ),
        Page::Setup(Nav::Uninstall) => (None, Some("取消"), Some("卸载")),
        Page::Progress(_) => (None, None, None),
        Page::Done(op) => {
            let ok = st
                .shared
                .lock()
                .unwrap()
                .finished
                .as_ref()
                .map(|r| r.is_ok())
                .unwrap_or(false);
            if ok {
                (
                    if op == Op::Uninstall {
                        None
                    } else {
                        Some("打开设置")
                    },
                    None,
                    Some("完成"),
                )
            } else {
                (None, Some("关闭"), Some("重试"))
            }
        }
    }
}

fn current_nav(st: &Ui) -> Nav {
    match st.page {
        Page::Setup(nav) => nav,
        Page::Progress(op) | Page::Done(op) => nav_of_op(op),
    }
}

impl Layout {
    fn build(st: &Ui) -> Self {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut client);
        }
        let scale = st.scale;
        let p = |v: f32| px(v, scale);
        let w = client.right.max(1);
        let h = client.bottom.max(1);

        let footer = rect(0, (h - p(FOOTER_H)).max(0), w, h);
        let content = rect(p(NAV_W), p(TITLE_H), w, footer.top);

        // 标题栏：主题切换 + 最小化 + 关闭（安装向导不需要最大化）
        let btn = p(34.0);
        let gap = p(4.0);
        let btn_top = (p(TITLE_H) - btn) / 2;
        let close = rect(w - p(12.0) - btn, btn_top, w - p(12.0), btn_top + btn);
        let minimize = rect(
            close.left - gap - btn,
            btn_top,
            close.left - gap,
            btn_top + btn,
        );
        let theme_btn = rect(
            minimize.left - p(14.0) - btn,
            btn_top,
            minimize.left - p(14.0),
            btn_top + btn,
        );
        let mut parts = vec![
            (Hit::Minimize, minimize),
            (Hit::Close, close),
            (Hit::ThemeToggle, theme_btn),
        ];

        // 左侧任务导航：进行中禁用
        let running = matches!(st.page, Page::Progress(_));
        if !running {
            let item_h = p(40.0);
            let mut y = p(TITLE_H) + p(48.0);
            for nav in Nav::ALL.into_iter().filter(|nav| st.nav_visible(*nav)) {
                let r = rect(p(10.0), y, p(NAV_W) - p(10.0), y + item_h);
                parts.push((Hit::Nav(nav), r));
                y += item_h + p(2.0);
            }
        }

        // 底部按钮：从右往左排，主要按钮在最右
        let (extra, secondary, primary) = footer_labels(st);
        let bh = p(32.0);
        let by = footer.top + (p(FOOTER_H) - bh) / 2;
        let mut right = w - p(20.0);
        for (hit, label) in [
            (Hit::Primary, primary),
            (Hit::Secondary, secondary),
            (Hit::Extra, extra),
        ] {
            let Some(label) = label else { continue };
            let bw = p(button_w(label));
            let r = rect(right - bw, by, right, by + bh);
            parts.push((hit, r));
            right = r.left - p(10.0);
        }

        // 内容卡片
        let pad = p(PAD_X);
        let card_left = content.left + pad;
        let card_right = content.right - pad;
        let card_w = (card_right - card_left).max(p(320.0));
        let head_y = content.top + p(HEAD_TOP);
        let mut y = head_y + p(HEAD_H);
        let mut edits: Option<[RECT; 1]> = None;

        let geom = match st.page {
            Page::Setup(Nav::Install) => {
                let banner = if st.installed.is_some() {
                    let r = rect(card_left, y, card_left + card_w, y + p(56.0));
                    y += p(56.0) + p(12.0);
                    Some(r)
                } else {
                    None
                };
                let row_h = p(88.0);
                let preview_h = p(78.0);
                let path_card = rect(card_left, y, card_left + card_w, y + row_h + preview_h);
                let mut rows = [RECT::default(); 1];
                let mut fields = [RECT::default(); 1];
                let mut browse = [RECT::default(); 1];
                let mut edit_rects = [RECT::default(); 1];
                let browse_w = p(80.0);
                let bh = p(34.0);
                let top = y;
                rows[0] = rect(card_left, top, card_left + card_w, top + row_h);
                let box_top = top + p(50.0);
                let b = rect(
                    card_left + card_w - p(18.0) - browse_w,
                    box_top,
                    card_left + card_w - p(18.0),
                    box_top + bh,
                );
                browse[0] = b;
                parts.push((Hit::Browse(0), b));
                let f = rect(card_left + p(18.0), box_top, b.left - p(8.0), box_top + bh);
                fields[0] = f;
                edit_rects[0] = rect(
                    f.left + p(10.0),
                    f.top + p(4.0),
                    f.right - p(10.0),
                    f.bottom - p(4.0),
                );
                edits = Some(edit_rects);
                y += row_h + preview_h + p(14.0);
                let opt_row_h = p(52.0);
                let opt_card = rect(card_left, y, card_left + card_w, y + 4 * opt_row_h);
                let mut opt_rows = [RECT::default(); 4];
                for i in 0..4 {
                    let top = y + i as i32 * opt_row_h;
                    opt_rows[i] = rect(card_left, top, card_left + card_w, top + opt_row_h);
                    let sw = p(40.0);
                    let sh = p(21.0);
                    let sw_right = card_left + card_w - p(18.0);
                    let sw_rect = rect(
                        sw_right - sw,
                        top + (opt_row_h - sh) / 2,
                        sw_right,
                        top + (opt_row_h - sh) / 2 + sh,
                    );
                    parts.push((Hit::Switch(opt_switch_id(i)), sw_rect));
                }
                parts.push((
                    Hit::ResetDir,
                    rect(
                        card_left + card_w - p(108.0),
                        head_y + p(6.0),
                        card_left + card_w,
                        head_y + p(30.0),
                    ),
                ));
                PageGeom::Install {
                    banner,
                    path_card,
                    rows,
                    fields,
                    browse,
                    opt_card,
                    opt_rows,
                }
            }
            Page::Setup(Nav::Repair) => {
                if st.installed.is_none() {
                    let warning = Some(rect(card_left, y, card_left + card_w, y + p(96.0)));
                    PageGeom::Repair {
                        warning,
                        info_card: RECT::default(),
                        info_rows: Vec::new(),
                        note_card: RECT::default(),
                    }
                } else {
                    let row_h = p(38.0);
                    let info_h = p(14.0) + 4 * row_h + p(8.0);
                    let info_card = rect(card_left, y, card_left + card_w, y + info_h);
                    let mut info_rows = Vec::new();
                    for i in 0..4 {
                        let top = y + p(10.0) + i as i32 * row_h;
                        info_rows.push(rect(
                            card_left + p(18.0),
                            top,
                            card_left + card_w - p(18.0),
                            top + row_h,
                        ));
                    }
                    y += info_h + p(14.0);
                    let note_card = rect(card_left, y, card_left + card_w, y + p(92.0));
                    PageGeom::Repair {
                        warning: None,
                        info_card,
                        info_rows,
                        note_card,
                    }
                }
            }
            Page::Setup(Nav::Uninstall) => {
                let info_card = rect(card_left, y, card_left + card_w, y + p(56.0));
                y += p(56.0) + p(12.0);
                let row_h = p(28.0);
                let remove_card = rect(card_left, y, card_left + card_w, y + p(18.0) + 4 * row_h);
                let mut remove_rows = Vec::new();
                for i in 0..4 {
                    let top = y + p(14.0) + i as i32 * row_h;
                    remove_rows.push(rect(
                        card_left + p(18.0),
                        top,
                        card_left + card_w - p(18.0),
                        top + row_h,
                    ));
                }
                y += p(18.0) + 4 * row_h + p(14.0);
                let opt_row_h = p(56.0);
                let opt_card = rect(card_left, y, card_left + card_w, y + opt_row_h);
                let opt_row = rect(card_left, y, card_left + card_w, y + opt_row_h);
                let sw = p(40.0);
                let sh = p(21.0);
                let sw_right = card_left + card_w - p(18.0);
                parts.push((
                    Hit::Switch(SwitchId::KeepData),
                    rect(
                        sw_right - sw,
                        y + (opt_row_h - sh) / 2,
                        sw_right,
                        y + (opt_row_h - sh) / 2 + sh,
                    ),
                ));
                PageGeom::Uninstall {
                    info_card,
                    remove_card,
                    remove_rows,
                    opt_card,
                    opt_row,
                }
            }
            Page::Progress(_) => {
                let prog_card = rect(card_left, y, card_left + card_w, y + p(92.0));
                y += p(92.0) + p(14.0);
                let log_card = rect(
                    card_left,
                    y,
                    card_left + card_w,
                    (content.bottom - p(24.0)).max(y + p(80.0)),
                );
                PageGeom::Progress {
                    prog_card,
                    log_card,
                }
            }
            Page::Done(_) => {
                let hero_card = rect(card_left, y, card_left + card_w, y + p(132.0));
                y += p(132.0) + p(14.0);
                let count = match st.shared.lock().unwrap().finished.as_ref() {
                    Some(Ok(report)) => report.rows.len(),
                    _ => 0,
                };
                let (summary_card, summary_rows) = if count > 0 {
                    let row_h = p(36.0);
                    let sc = rect(
                        card_left,
                        y,
                        card_left + card_w,
                        y + p(16.0) + count as i32 * row_h,
                    );
                    let mut rows = Vec::new();
                    for i in 0..count {
                        let top = y + p(8.0) + i as i32 * row_h;
                        rows.push(rect(
                            card_left + p(18.0),
                            top,
                            card_left + card_w - p(18.0),
                            top + row_h,
                        ));
                    }
                    (Some(sc), rows)
                } else {
                    (None, Vec::new())
                };
                PageGeom::Done {
                    hero_card,
                    summary_card,
                    summary_rows,
                }
            }
        };

        Self {
            content,
            footer,
            theme_btn,
            minimize,
            close,
            parts,
            edits,
            geom,
        }
    }

    fn hit(&self, pt: POINT) -> Option<Hit> {
        self.parts
            .iter()
            .rev()
            .find(|(_, r)| contains(r, pt))
            .map(|(h, _)| *h)
    }

    fn part(&self, hit: Hit) -> Option<RECT> {
        self.parts.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r)
    }
}

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

struct Painter<'a> {
    hdc: HDC,
    pal: &'a Palette,
    f: &'a Fonts,
    scale: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Center,
    Right,
}

impl<'a> Painter<'a> {
    fn p(&self, v: f32) -> i32 {
        px(v, self.scale)
    }

    unsafe fn fill(&self, r: &RECT, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        unsafe {
            FillRect(self.hdc, r, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    unsafe fn round(&self, r: &RECT, radius: i32, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        let pen = unsafe { CreatePen(PS_SOLID, 1, color.colorref()) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    /// 圆角矩形 + 1 像素描边。
    unsafe fn panel(&self, r: &RECT, radius: i32, fill: Rgb, border: Rgb) {
        let brush = unsafe { CreateSolidBrush(fill.colorref()) };
        let pen = unsafe { CreatePen(PS_SOLID, 1, border.colorref()) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn stroke(&self, r: &RECT, radius: i32, color: Rgb, width: i32) {
        let pen = unsafe { CreatePen(PS_SOLID, width.max(1), color.colorref()) };
        let null = unsafe { GetStockObject(NULL_BRUSH) };
        unsafe {
            let ob = SelectObject(self.hdc, null);
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn circle(&self, cx: i32, cy: i32, radius: i32, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        let pen = unsafe { CreatePen(PS_SOLID, 1, color.colorref()) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = Ellipse(self.hdc, cx - radius, cy - radius, cx + radius, cy + radius);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn ring(&self, cx: i32, cy: i32, radius: i32, color: Rgb, width: i32) {
        let pen = unsafe { CreatePen(PS_SOLID, width.max(1), color.colorref()) };
        let null = unsafe { GetStockObject(NULL_BRUSH) };
        unsafe {
            let ob = SelectObject(self.hdc, null);
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = Ellipse(self.hdc, cx - radius, cy - radius, cx + radius, cy + radius);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: Rgb, width: i32) {
        let pen = unsafe { CreatePen(PS_SOLID, width.max(1), color.colorref()) };
        unsafe {
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = MoveToEx(self.hdc, x1, y1, None);
            let _ = LineTo(self.hdc, x2, y2);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn text(&self, s: &str, x: i32, y: i32, font: HFONT, color: Rgb) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let old = SelectObject(self.hdc, HGDIOBJ(font.0));
            SetTextColor(self.hdc, color.colorref());
            let _ = TextOutW(self.hdc, x, y, &wide);
            SelectObject(self.hdc, old);
        }
        measure(self.hdc, s, font)
    }

    unsafe fn text_width(&self, s: &str, font: HFONT) -> i32 {
        measure(self.hdc, s, font)
    }

    unsafe fn line_height(&self, font: HFONT) -> i32 {
        text_height(self.hdc, font)
    }

    /// 单行文字，在 `r` 里垂直居中；超宽截断加省略号。
    unsafe fn text_in(
        &self,
        s: &str,
        r: &RECT,
        font: HFONT,
        color: Rgb,
        pad_left: i32,
        align: Align,
    ) {
        let width = r.right - r.left - pad_left * 2;
        if width <= 0 || s.is_empty() {
            return;
        }
        let mut draw = s.to_string();
        if unsafe { self.text_width(&draw, font) } > width {
            while !draw.is_empty() && unsafe { self.text_width(&format!("{draw}…"), font) } > width
            {
                draw.pop();
            }
            draw.push('…');
        }
        let tw = unsafe { self.text_width(&draw, font) };
        let x = match align {
            Align::Left => r.left + pad_left,
            Align::Right => r.right - pad_left - tw,
            Align::Center => (r.left + r.right - tw) / 2,
        };
        let y = r.top + (r.bottom - r.top - unsafe { self.line_height(font) }) / 2;
        unsafe {
            self.text(&draw, x, y, font, color);
        }
    }

    /// 裁到圆角卡片内，返回需要 `RestoreDC` 的层级。
    unsafe fn clip_card(&self, card: &RECT, radius: i32) -> i32 {
        unsafe {
            let saved = SaveDC(self.hdc);
            let rgn = CreateRoundRectRgn(
                card.left,
                card.top,
                card.right + 1,
                card.bottom + 1,
                radius.max(1) * 2,
                radius.max(1) * 2,
            );
            let _ = ExtSelectClipRgn(self.hdc, Some(rgn), RGN_AND);
            let _ = DeleteObject(HGDIOBJ(rgn.0));
            saved
        }
    }
}

unsafe fn paint(hdc: HDC, st: &Ui) {
    let l = Layout::build(st);
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(st.hwnd, &mut client);
    }
    let (w, h) = (client.right.max(1), client.bottom.max(1));
    let Some(fonts) = st.fonts.as_ref() else {
        return;
    };

    let mem = unsafe { CreateCompatibleDC(Some(hdc)) };
    // 和设置窗口一样用 32 位 top-down DIB section，GDI 才会真正走 ClearType。
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0 as u32,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
    let bmp = match dib {
        Ok(bmp) => bmp,
        Err(_) => unsafe { CreateCompatibleBitmap(hdc, w, h) },
    };
    let old_bmp = unsafe { SelectObject(mem, HGDIOBJ(bmp.0)) };

    let pal = st.palette();
    let pt = Painter {
        hdc: mem,
        pal: &pal,
        f: fonts,
        scale: st.scale,
    };
    unsafe {
        SetBkMode(mem, TRANSPARENT);
        pt.fill(&client, pal.window);
        draw_title(&pt, st, &l);
        draw_nav(&pt, st, &l);
        draw_footer(&pt, st, &l);
        draw_content(&pt, st, &l);
        // 最外圈 1 像素描边：无边框窗口贴着桌面或白色文档时，靠这条线分边界。
        // 圆角和 Win11 的 DWM 圆角对齐，Win10 上就是一圈方角细线。
        pt.stroke(&rect(0, 0, w, h), pt.p(8.0), pal.frame(), 1);
        let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
    }
}

unsafe fn draw_title(pt: &Painter, st: &Ui, l: &Layout) {
    let pal = pt.pal;
    let width = l.close.right + pt.p(12.0);
    let title_rect = rect(0, 0, width, pt.p(TITLE_H));
    unsafe {
        pt.fill(&title_rect, pal.window);
        pt.line(
            0,
            title_rect.bottom - 1,
            width,
            title_rect.bottom - 1,
            pal.line,
            1,
        );

        let logo = rect(pt.p(16.0), pt.p(13.0), pt.p(36.0), pt.p(33.0));
        srf_ui::icon::draw(pt.hdc, logo);
        let brand_x = logo.right + pt.p(9.0);
        let cell = pt.line_height(pt.f.brand);
        let y = (pt.p(TITLE_H) - cell) / 2;
        let tw = pt.text("DLZ-SRF", brand_x, y, pt.f.brand, pal.txt1);
        pt.text("安装向导", brand_x + tw + pt.p(8.0), y, pt.f.body, pal.txt3);

        // 主题开关：太阳 / 月亮
        let tb = &l.theme_btn;
        if st.hover == Some(Hit::ThemeToggle) {
            pt.round(tb, pt.p(6.0), pal.hover);
        }
        let cx = (tb.left + tb.right) / 2;
        let cy = (tb.top + tb.bottom) / 2;
        if st.dark {
            pt.circle(cx, cy, pt.p(7.0), pal.txt2);
            pt.circle(cx + pt.p(4.0), cy - pt.p(2.0), pt.p(6.0), pal.window);
        } else {
            pt.ring(cx, cy, pt.p(5.0), pal.txt2, pt.p(1.6));
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::PI / 4.0;
                let (sx, sy) = (angle.cos(), angle.sin());
                let r0 = pt.p(7.0) as f32;
                let r1 = pt.p(9.5) as f32;
                pt.line(
                    cx + (sx * r0) as i32,
                    cy + (sy * r0) as i32,
                    cx + (sx * r1) as i32,
                    cy + (sy * r1) as i32,
                    pal.txt2,
                    pt.p(1.4),
                );
            }
        }

        for (hit, r) in [(Hit::Minimize, l.minimize), (Hit::Close, l.close)] {
            let hovered = st.hover == Some(hit);
            if hovered {
                pt.round(
                    &r,
                    pt.p(8.0),
                    if hit == Hit::Close {
                        pal.danger
                    } else {
                        pal.danger_hover
                    },
                );
            }
            let glyph = if hovered && hit == Hit::Close {
                Rgb(255, 255, 255)
            } else if hovered {
                pal.txt1
            } else {
                pal.txt2
            };
            let gx = (r.left + r.right) / 2;
            let gy = (r.top + r.bottom) / 2;
            match hit {
                Hit::Minimize => pt.line(gx - pt.p(5.0), gy, gx + pt.p(5.0), gy, glyph, 1),
                _ => {
                    let d = pt.p(4.0);
                    pt.line(gx - d, gy - d, gx + d, gy + d, glyph, 1);
                    pt.line(gx + d, gy - d, gx - d, gy + d, glyph, 1);
                }
            }
        }
    }
}

unsafe fn draw_nav(pt: &Painter, st: &Ui, l: &Layout) {
    let pal = pt.pal;
    let nav = rect(0, pt.p(TITLE_H), pt.p(NAV_W), l.footer.top);
    let running = matches!(st.page, Page::Progress(_));
    let active_nav = current_nav(st);
    unsafe {
        pt.fill(&nav, pal.window);
        pt.line(
            nav.right - 1,
            nav.top,
            nav.right - 1,
            nav.bottom,
            pal.line,
            1,
        );
        pt.text(
            "安装任务",
            pt.p(22.0),
            nav.top + pt.p(16.0),
            pt.f.small,
            pal.txt3,
        );

        let item_h = pt.p(40.0);
        let mut y = nav.top + pt.p(40.0);
        for n in Nav::ALL.into_iter().filter(|n| st.nav_visible(*n)) {
            let r = rect(pt.p(10.0), y, pt.p(NAV_W) - pt.p(10.0), y + item_h);
            let active = n == active_nav;
            let hovered = !running && st.hover == Some(Hit::Nav(n));
            if active {
                pt.round(&r, pt.p(7.0), pal.nav_active);
                let bar = rect(
                    r.left,
                    r.top + pt.p(10.0),
                    r.left + pt.p(3.0),
                    r.bottom - pt.p(10.0),
                );
                pt.round(&bar, pt.p(2.0), pal.accent);
            } else if hovered {
                pt.round(&r, pt.p(7.0), pal.hover);
            }
            let color = if active {
                pal.accent
            } else if running {
                pal.txt3
            } else {
                pal.txt2
            };
            draw_nav_icon(pt, n, &r, color);
            let text_rect = rect(r.left + pt.p(40.0), r.top, r.right - pt.p(8.0), r.bottom);
            pt.text_in(
                n.title(),
                &text_rect,
                if active { pt.f.h2 } else { pt.f.body },
                if active {
                    pal.txt1
                } else if running {
                    pal.txt3
                } else {
                    pal.txt2
                },
                0,
                Align::Left,
            );
            y += item_h + pt.p(2.0);
        }

        // 导航底端：版本与安装状态
        let foot_top = l.footer.top - pt.p(48.0);
        pt.text(
            &format!("DLZ-SRF {VERSION}"),
            pt.p(22.0),
            foot_top,
            pt.f.small,
            pal.txt3,
        );
        let status_y = foot_top + pt.p(20.0);
        let cy = status_y + pt.line_height(pt.f.small) / 2;
        match &st.installed {
            Some(info) => {
                pt.circle(pt.p(25.0), cy, pt.p(3.0), pal.accent);
                let text = match (&info.version, info.registered) {
                    (Some(v), true) => format!("已安装 v{v}"),
                    (Some(v), false) => format!("已安装 v{v}（未注册）"),
                    (None, true) => "已安装".to_string(),
                    (None, false) => "已安装（未注册）".to_string(),
                };
                pt.text_in(
                    &text,
                    &rect(
                        pt.p(34.0),
                        status_y,
                        pt.p(NAV_W) - pt.p(10.0),
                        status_y + pt.p(20.0),
                    ),
                    pt.f.small,
                    pal.txt2,
                    0,
                    Align::Left,
                );
            }
            None => {
                pt.circle(pt.p(25.0), cy, pt.p(3.0), pal.txt3);
                pt.text("尚未安装", pt.p(34.0), status_y, pt.f.small, pal.txt3);
            }
        }
    }
}

unsafe fn draw_nav_icon(pt: &Painter, nav: Nav, r: &RECT, color: Rgb) {
    let x = r.left + pt.p(22.0);
    let y = (r.top + r.bottom) / 2;
    let s = pt.p(1.4);
    unsafe {
        match nav {
            // 箭头落入托盘：安装
            Nav::Install => {
                pt.line(x, y - pt.p(6.0), x, y + pt.p(2.0), color, s);
                pt.line(x - pt.p(4.0), y - pt.p(2.0), x, y + pt.p(2.0), color, s);
                pt.line(x + pt.p(4.0), y - pt.p(2.0), x, y + pt.p(2.0), color, s);
                pt.line(
                    x - pt.p(6.0),
                    y + pt.p(5.0),
                    x + pt.p(6.0),
                    y + pt.p(5.0),
                    color,
                    s,
                );
                pt.line(
                    x - pt.p(6.0),
                    y + pt.p(5.0),
                    x - pt.p(6.0),
                    y + pt.p(2.0),
                    color,
                    s,
                );
                pt.line(
                    x + pt.p(6.0),
                    y + pt.p(5.0),
                    x + pt.p(6.0),
                    y + pt.p(2.0),
                    color,
                    s,
                );
            }
            // 扳手：修复
            Nav::Repair => {
                pt.line(
                    x - pt.p(5.0),
                    y + pt.p(5.0),
                    x + pt.p(2.0),
                    y - pt.p(2.0),
                    color,
                    s + 1,
                );
                pt.ring(x + pt.p(4.0), y - pt.p(4.0), pt.p(3.0), color, s);
            }
            // 垃圾桶：卸载
            Nav::Uninstall => {
                pt.line(
                    x - pt.p(5.0),
                    y - pt.p(4.0),
                    x + pt.p(5.0),
                    y - pt.p(4.0),
                    color,
                    s,
                );
                pt.line(
                    x - pt.p(2.0),
                    y - pt.p(6.0),
                    x + pt.p(2.0),
                    y - pt.p(6.0),
                    color,
                    s,
                );
                pt.stroke(
                    &rect(x - pt.p(4.0), y - pt.p(2.0), x + pt.p(4.0), y + pt.p(6.0)),
                    pt.p(1.5),
                    color,
                    s,
                );
                pt.line(x - pt.p(1.0), y, x - pt.p(1.0), y + pt.p(3.0), color, s);
                pt.line(x + pt.p(1.0), y, x + pt.p(1.0), y + pt.p(3.0), color, s);
            }
        }
    }
}

unsafe fn draw_footer(pt: &Painter, st: &Ui, l: &Layout) {
    let pal = pt.pal;
    unsafe {
        pt.fill(&l.footer, pal.window);
        pt.line(0, l.footer.top, l.footer.right, l.footer.top, pal.line, 1);

        let (hint, danger) = if let Some(err) = st.form_error.as_ref() {
            (err.clone(), true)
        } else {
            match st.page {
                Page::Setup(Nav::Install) => (
                    "默认装到 %LOCALAPPDATA%\\DLZ-SRF，其余路径都相对安装目录".to_string(),
                    false,
                ),
                Page::Setup(Nav::Repair) => (
                    "修复不会改动配置文件、用户词库与学习记录".to_string(),
                    false,
                ),
                Page::Setup(Nav::Uninstall) => {
                    if st.opt_keep_data {
                        ("配置与用户词库会保留".to_string(), false)
                    } else {
                        ("配置与用户词库也会被删除，无法恢复".to_string(), true)
                    }
                }
                Page::Progress(op) => {
                    let verb = match op {
                        Op::Install => "安装",
                        Op::Repair => "修复",
                        Op::Uninstall => "卸载",
                    };
                    (format!("正在{verb}，请稍候，不要关闭窗口…"), false)
                }
                Page::Done(_) => (format!("DLZ-SRF 安装向导 v{VERSION}"), false),
            }
        };
        let hint_rect = rect(
            pt.p(22.0),
            l.footer.top,
            l.footer.right - pt.p(360.0),
            l.footer.bottom,
        );
        pt.text_in(
            &hint,
            &hint_rect,
            pt.f.desc,
            if danger { pal.danger } else { pal.txt3 },
            0,
            Align::Left,
        );

        let (extra, secondary, primary) = footer_labels(st);
        for (hit, label) in [
            (Hit::Primary, primary),
            (Hit::Secondary, secondary),
            (Hit::Extra, extra),
        ] {
            let (Some(label), Some(r)) = (label, l.part(hit)) else {
                continue;
            };
            let hovered = st.hover == Some(hit);
            if hit == Hit::Primary {
                let danger = label == "卸载";
                let bg = if danger {
                    if hovered {
                        pal.danger_hover
                    } else {
                        pal.danger
                    }
                } else if hovered {
                    pal.accent_hover
                } else {
                    pal.accent
                };
                pt.round(&r, pt.p(6.0), bg);
                pt.text_in(label, &r, pt.f.button, Rgb(255, 255, 255), 0, Align::Center);
            } else {
                pt.panel(
                    &r,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(label, &r, pt.f.button, pal.txt1, 0, Align::Center);
            }
        }
    }
}

unsafe fn draw_head(pt: &Painter, l: &Layout, title: &str, desc: &str) {
    let x = l.content.left + pt.p(PAD_X);
    let y = l.content.top + pt.p(HEAD_TOP);
    unsafe {
        pt.text(title, x, y, pt.f.h1, pt.pal.txt1);
        pt.text(desc, x, y + pt.p(36.0), pt.f.body, pt.pal.txt2);
    }
}

unsafe fn draw_switch(pt: &Painter, r: &RECT, on: bool, disabled: bool) {
    let pal = pt.pal;
    let radius = (r.bottom - r.top) / 2;
    let color = if disabled {
        pal.switch_off.mix(pal.card, 0.5)
    } else if on {
        pal.accent
    } else {
        pal.switch_off
    };
    unsafe {
        if on {
            pt.round(r, radius, color);
            pt.circle(
                r.right - radius,
                (r.top + r.bottom) / 2,
                radius - pt.p(3.0),
                if disabled {
                    pal.card
                } else {
                    Rgb(255, 255, 255)
                },
            );
        } else {
            pt.panel(r, radius, pal.card, color);
            pt.circle(
                r.left + radius,
                (r.top + r.bottom) / 2,
                radius - pt.p(4.0),
                color,
            );
        }
    }
}

/// 圆圈里的信息 / 警告图标。
unsafe fn draw_badge(pt: &Painter, cx: i32, cy: i32, color: Rgb, danger: bool) {
    unsafe {
        if danger {
            pt.circle(cx, cy, pt.p(15.0), color.mix(pt.pal.card, 0.16));
        } else {
            pt.circle(cx, cy, pt.p(15.0), color.mix(pt.pal.card, 0.14));
        }
        let r = pt.p(8.0);
        if danger {
            pt.ring(cx, cy, r, pt.pal.danger, pt.p(1.6));
            pt.line(
                cx,
                cy - pt.p(3.5),
                cx,
                cy + pt.p(1.0),
                pt.pal.danger,
                pt.p(1.8),
            );
            pt.line(
                cx,
                cy + pt.p(3.5),
                cx,
                cy + pt.p(3.5),
                pt.pal.danger,
                pt.p(2.2),
            );
        } else {
            pt.ring(cx, cy, r, pt.pal.accent, pt.p(1.6));
            pt.line(
                cx,
                cy - pt.p(3.5),
                cx,
                cy + pt.p(1.0),
                pt.pal.accent,
                pt.p(1.8),
            );
            pt.line(
                cx,
                cy + pt.p(3.5),
                cx,
                cy + pt.p(3.5),
                pt.pal.accent,
                pt.p(2.2),
            );
        }
    }
}

const INSTALL_LABEL: (&str, &str) = (
    "安装目录",
    "程序装在 bin\\，配置、主词库与用户词库按相对路径放在这个目录下",
);

const OPT_LABELS: [(&str, &str); 4] = [
    (
        "安装完成后打开设置",
        "安装成功后打开设置窗口，马上调整外观和快捷键；向导会随后自动关闭",
    ),
    (
        "创建桌面快捷方式",
        "在桌面放一个启动器，双击即启动引擎与托盘",
    ),
    ("添加到开始菜单", "开始菜单里放一份快捷方式，方便随时启动"),
    (
        "开机自动启动",
        "登录 Windows 后自动拉起引擎与托盘，开机就能直接打字",
    ),
];

fn opt_switch_id(i: usize) -> SwitchId {
    match i {
        0 => SwitchId::OpenSettings,
        1 => SwitchId::DesktopShortcut,
        2 => SwitchId::StartMenuShortcut,
        _ => SwitchId::Autostart,
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_install(
    pt: &Painter,
    st: &Ui,
    l: &Layout,
    banner: &Option<RECT>,
    path_card: &RECT,
    rows: &[RECT; 1],
    fields: &[RECT; 1],
    browse: &[RECT; 1],
    opt_card: &RECT,
    opt_rows: &[RECT; 4],
) {
    let pal = pt.pal;
    unsafe {
        draw_head(
            pt,
            l,
            if st.installed.is_some() {
                "升级 DLZ-SRF"
            } else {
                "安装 DLZ-SRF"
            },
            if st.installed.is_some() {
                "沿用现有安装目录，更新程序与词库并保留配置和用户数据。"
            } else {
                "指定一个安装目录，配置、词库与用户数据都按相对路径放在它下面。"
            },
        );
        if let Some(r) = l.part(Hit::ResetDir) {
            let hovered = st.hover == Some(Hit::ResetDir);
            pt.text_in(
                "恢复默认目录",
                &r,
                pt.f.small,
                if hovered {
                    pal.accent_hover
                } else {
                    pal.accent
                },
                0,
                Align::Right,
            );
        }

        if let Some(b) = banner {
            pt.panel(b, pt.p(8.0), pal.card, pal.card_border);
            let cy = (b.top + b.bottom) / 2;
            draw_badge(pt, b.left + pt.p(30.0), cy, pal.accent, false);
            let title = match st.installed.as_ref().and_then(|i| i.version.as_deref()) {
                Some(v) => format!("检测到已安装的 DLZ-SRF v{v}"),
                None => "检测到已安装的 DLZ-SRF".to_string(),
            };
            let tx = b.left + pt.p(56.0);
            pt.text(&title, tx, b.top + pt.p(9.0), pt.f.h2, pal.txt1);
            pt.text_in(
                "直接升级程序与词库，已有配置、学习记录和用户词库保持不变。",
                &rect(
                    tx,
                    b.top + pt.p(28.0),
                    b.right - pt.p(14.0),
                    b.bottom - pt.p(4.0),
                ),
                pt.f.small,
                pal.txt2,
                0,
                Align::Left,
            );
        }

        pt.panel(path_card, pt.p(9.0), pal.card, pal.card_border);
        {
            let row = &rows[0];
            let tx = row.left + pt.p(18.0);
            let (title, desc) = INSTALL_LABEL;
            pt.text(title, tx, row.top + pt.p(10.0), pt.f.h2, pal.txt1);
            pt.text(desc, tx, row.top + pt.p(31.0), pt.f.small, pal.txt2);
            let focused = st.focus_field == Some(0);
            pt.panel(
                &fields[0],
                pt.p(6.0),
                pal.ctl,
                if focused { pal.accent } else { pal.ctl_border },
            );
            let b = &browse[0];
            let hovered = st.hover == Some(Hit::Browse(0));
            pt.panel(
                b,
                pt.p(6.0),
                if hovered { pal.hover } else { pal.ctl },
                pal.ctl_border,
            );
            pt.text_in("浏览…", b, pt.f.button, pal.txt1, 0, Align::Center);

            // 相对路径预览：输入框里改了目录，这里实时跟着变。
            pt.line(
                row.left + pt.p(18.0),
                row.bottom,
                row.right - pt.p(18.0),
                row.bottom,
                pal.line,
                1,
            );
            let typed = edit_text(st.edit_install);
            let typed = typed.trim().trim_matches('"');
            let base = if typed.is_empty() {
                "<安装目录>".to_string()
            } else {
                typed.trim_end_matches(['\\', '/']).to_string()
            };
            let rows_preview = [
                ("配置文件", format!("{base}\\config.toml")),
                ("主词库", format!("{base}\\data")),
                ("用户词库", format!("{base}\\user")),
            ];
            let top = row.bottom + pt.p(10.0);
            let line_h = pt.p(20.0);
            for (i, (label, path)) in rows_preview.iter().enumerate() {
                let yy = top + i as i32 * line_h;
                let label_r = rect(
                    row.left + pt.p(18.0),
                    yy,
                    row.left + pt.p(86.0),
                    yy + line_h,
                );
                pt.text_in(label, &label_r, pt.f.small, pal.txt3, 0, Align::Left);
                let path_r = rect(
                    row.left + pt.p(90.0),
                    yy,
                    row.right - pt.p(18.0),
                    yy + line_h,
                );
                pt.text_in(path, &path_r, pt.f.small, pal.txt2, 0, Align::Left);
            }
        }

        pt.panel(opt_card, pt.p(9.0), pal.card, pal.card_border);
        for i in 0..4 {
            let row = &opt_rows[i];
            if i > 0 {
                pt.line(
                    row.left + pt.p(18.0),
                    row.top,
                    row.right - pt.p(18.0),
                    row.top,
                    pal.line,
                    1,
                );
            }
            let (title, desc) = OPT_LABELS[i];
            let tx = row.left + pt.p(18.0);
            pt.text(title, tx, row.top + pt.p(9.0), pt.f.h2, pal.txt1);
            pt.text(desc, tx, row.top + pt.p(29.0), pt.f.small, pal.txt2);
            let id = opt_switch_id(i);
            let on = match id {
                SwitchId::OpenSettings => st.opt_open_settings,
                SwitchId::DesktopShortcut => st.opt_desktop,
                SwitchId::StartMenuShortcut => st.opt_start_menu,
                SwitchId::Autostart => st.opt_autostart,
                SwitchId::KeepData => st.opt_keep_data,
            };
            if let Some(sw) = l.part(Hit::Switch(id)) {
                draw_switch(pt, &sw, on, false);
            }
        }
    }
}

unsafe fn draw_repair(
    pt: &Painter,
    st: &Ui,
    l: &Layout,
    warning: &Option<RECT>,
    info_card: &RECT,
    info_rows: &[RECT],
    note_card: &RECT,
) {
    let pal = pt.pal;
    unsafe {
        draw_head(
            pt,
            l,
            "修复安装",
            "重新复制程序与词库并注册输入法，保留已有配置与用户词库。",
        );
        if let Some(w) = warning {
            pt.panel(w, pt.p(9.0), pal.card, pal.card_border);
            draw_badge(
                pt,
                w.left + pt.p(34.0),
                (w.top + w.bottom) / 2,
                pal.accent,
                true,
            );
            let tx = w.left + pt.p(64.0);
            pt.text(
                "尚未检测到已安装的 DLZ-SRF",
                tx,
                w.top + pt.p(16.0),
                pt.f.h2,
                pal.txt1,
            );
            let lines = wrap_lines(
                pt.hdc,
                "修复需要先安装。点击右下角「去安装」会切换到安装页面。",
                pt.f.body,
                w.right - tx - pt.p(18.0),
            );
            for (i, line) in lines.iter().take(2).enumerate() {
                pt.text(
                    &lines[i],
                    tx,
                    w.top + pt.p(44.0) + i as i32 * pt.p(21.0),
                    pt.f.body,
                    pal.txt2,
                );
                let _ = line;
            }
        } else {
            let labels = ["安装位置", "配置文件", "主词库", "用户词库"];
            pt.panel(info_card, pt.p(9.0), pal.card, pal.card_border);
            for (i, row) in info_rows.iter().enumerate() {
                if i > 0 {
                    pt.line(row.left, row.top, row.right, row.top, pal.line, 1);
                }
                let label = labels.get(i).copied().unwrap_or("");
                let value = st.info_rows.get(i).map(|(_, v)| v.as_str()).unwrap_or("");
                pt.text_in(label, row, pt.f.desc, pal.txt2, 0, Align::Left);
                let value_rect = rect(row.left + pt.p(104.0), row.top, row.right, row.bottom);
                pt.text_in(value, &value_rect, pt.f.body, pal.txt1, 0, Align::Left);
            }

            pt.panel(note_card, pt.p(9.0), pal.card, pal.card_border);
            let cy = (note_card.top + note_card.bottom) / 2;
            draw_badge(pt, note_card.left + pt.p(32.0), cy, pal.accent, false);
            let tx = note_card.left + pt.p(60.0);
            pt.text(
                "修复会做什么",
                tx,
                note_card.top + pt.p(12.0),
                pt.f.h2,
                pal.txt1,
            );
            let lines = wrap_lines(
                pt.hdc,
                "重新复制 DLZ-SRF.exe、TIP DLL 与词库并重新注册输入法；配置、用户词库与学习记录保持不变，正在运行的引擎会先退出并在修复后重新启动。",
                pt.f.small,
                note_card.right - tx - pt.p(18.0),
            );
            for (i, line) in lines.iter().take(3).enumerate() {
                pt.text(
                    line,
                    tx,
                    note_card.top + pt.p(38.0) + i as i32 * pt.p(18.0),
                    pt.f.small,
                    pal.txt2,
                );
            }
        }
    }
}

const REMOVE_ITEMS: [&str; 4] = [
    "输入法注册项（TSF 语言配置与 COM 注册）",
    "开机自启项，以及后台引擎、托盘与设置窗口",
    "程序文件：DLZ-SRF.exe 与 srf-tip DLL",
    "已复制的词库与语言模型",
];

unsafe fn draw_uninstall(
    pt: &Painter,
    st: &Ui,
    l: &Layout,
    info_card: &RECT,
    remove_card: &RECT,
    remove_rows: &[RECT],
    opt_card: &RECT,
    opt_row: &RECT,
) {
    let pal = pt.pal;
    unsafe {
        draw_head(
            pt,
            l,
            "卸载 DLZ-SRF",
            "从系统输入法列表移除，并清理已安装的程序与词库文件。",
        );
        pt.panel(info_card, pt.p(8.0), pal.card, pal.card_border);
        let cy = (info_card.top + info_card.bottom) / 2;
        let installed = st.installed.is_some();
        draw_badge(pt, info_card.left + pt.p(30.0), cy, pal.accent, !installed);
        let tx = info_card.left + pt.p(56.0);
        let title = if installed {
            "检测到已安装的 DLZ-SRF"
        } else {
            "未检测到已安装的 DLZ-SRF"
        };
        let desc = if installed {
            "卸载会先退出正在运行的引擎、托盘与设置窗口。"
        } else {
            "仍可执行卸载来清理残留的注册项与文件。"
        };
        pt.text(title, tx, info_card.top + pt.p(9.0), pt.f.h2, pal.txt1);
        pt.text(desc, tx, info_card.top + pt.p(29.0), pt.f.small, pal.txt2);

        pt.panel(remove_card, pt.p(9.0), pal.card, pal.card_border);
        for (i, row) in remove_rows.iter().enumerate() {
            pt.circle(
                row.left + pt.p(4.0),
                (row.top + row.bottom) / 2,
                pt.p(2.0),
                pal.accent,
            );
            let text = REMOVE_ITEMS.get(i).copied().unwrap_or("");
            pt.text_in(
                text,
                &rect(row.left + pt.p(16.0), row.top, row.right, row.bottom),
                pt.f.body,
                pal.txt1,
                0,
                Align::Left,
            );
        }

        pt.panel(opt_card, pt.p(9.0), pal.card, pal.card_border);
        let tx = opt_row.left + pt.p(18.0);
        pt.text(
            "保留配置文件与用户词库",
            tx,
            opt_row.top + pt.p(9.0),
            pt.f.h2,
            pal.txt1,
        );
        pt.text_in(
            "保留 config.toml、自造词、学习记录、统计与导入词库，重装后继续使用",
            &rect(
                tx,
                opt_row.top + pt.p(29.0),
                opt_row.right - pt.p(70.0),
                opt_row.bottom - pt.p(4.0),
            ),
            pt.f.small,
            pal.txt2,
            0,
            Align::Left,
        );
        if let Some(sw) = l.part(Hit::Switch(SwitchId::KeepData)) {
            draw_switch(pt, &sw, st.opt_keep_data, false);
        }
    }
}

unsafe fn draw_progress(
    pt: &Painter,
    st: &Ui,
    l: &Layout,
    op: Op,
    prog_card: &RECT,
    log_card: &RECT,
) {
    let pal = pt.pal;
    let (status, lines) = {
        let s = st.shared.lock().unwrap();
        (s.status.clone(), s.lines.clone())
    };
    let shown = st.shown_progress.clamp(0.0, 1.0);
    let title = match op {
        Op::Install => "正在安装",
        Op::Repair => "正在修复",
        Op::Uninstall => "正在卸载",
    };
    unsafe {
        draw_head(
            pt,
            l,
            title,
            if status.is_empty() {
                "正在准备…"
            } else {
                &status
            },
        );
        pt.panel(prog_card, pt.p(9.0), pal.card, pal.card_border);
        let pct = format!("{}%", (shown * 100.0).round() as i32);
        pt.text_in(
            &pct,
            &rect(
                prog_card.right - pt.p(124.0),
                prog_card.top + pt.p(8.0),
                prog_card.right - pt.p(20.0),
                prog_card.top + pt.p(52.0),
            ),
            pt.f.num,
            pal.txt1,
            0,
            Align::Right,
        );
        pt.text_in(
            if status.is_empty() {
                "正在准备…"
            } else {
                &status
            },
            &rect(
                prog_card.left + pt.p(20.0),
                prog_card.top + pt.p(10.0),
                prog_card.right - pt.p(130.0),
                prog_card.top + pt.p(48.0),
            ),
            pt.f.body,
            pal.txt2,
            0,
            Align::Left,
        );
        let track = rect(
            prog_card.left + pt.p(20.0),
            prog_card.top + pt.p(60.0),
            prog_card.right - pt.p(20.0),
            prog_card.top + pt.p(68.0),
        );
        pt.round(&track, pt.p(4.0), pal.track);
        let track_w = track.right - track.left;
        let fill_w = (track_w as f32 * shown).round() as i32;
        if fill_w >= 2 {
            let radius = pt.p(4.0).min(fill_w / 2).max(1);
            let fill = rect(track.left, track.top, track.left + fill_w, track.bottom);
            pt.round(&fill, radius, pal.accent);
        }

        pt.panel(log_card, pt.p(9.0), pal.card, pal.card_border);
        pt.text(
            "日志",
            log_card.left + pt.p(16.0),
            log_card.top + pt.p(10.0),
            pt.f.small,
            pal.txt3,
        );
        let saved = pt.clip_card(log_card, pt.p(9.0));
        let start_y = log_card.top + pt.p(32.0);
        let line_h = pt.p(18.0).max(1);
        let avail = ((log_card.bottom - pt.p(10.0) - start_y) / line_h).max(0) as usize;
        if avail > 0 && !lines.is_empty() {
            let tail: Vec<&String> = lines.iter().rev().take(avail).collect();
            for (i, line) in tail.iter().rev().enumerate() {
                let y = start_y + i as i32 * line_h;
                let r = rect(
                    log_card.left + pt.p(16.0),
                    y,
                    log_card.right - pt.p(12.0),
                    y + line_h,
                );
                pt.text_in(line, &r, pt.f.small, pal.txt2, 0, Align::Left);
            }
        }
        let _ = RestoreDC(pt.hdc, saved);
    }
}

unsafe fn draw_done(
    pt: &Painter,
    st: &Ui,
    _l: &Layout,
    op: Op,
    hero_card: &RECT,
    summary_card: &Option<RECT>,
    summary_rows: &[RECT],
) {
    let pal = pt.pal;
    let finished = st.shared.lock().unwrap().finished.clone();
    let (ok, report, err) = match finished {
        Some(Ok(r)) => (true, Some(r), String::new()),
        Some(Err(e)) => (false, None, e),
        None => (false, None, "操作没有完成。".to_string()),
    };
    let title = match (op, ok) {
        (Op::Install, true) => "安装完成",
        (Op::Repair, true) => "修复完成",
        (Op::Uninstall, true) => "卸载完成",
        (Op::Install, false) => "安装失败",
        (Op::Repair, false) => "修复失败",
        (Op::Uninstall, false) => "卸载失败",
    };
    let desc = if ok {
        match op {
            Op::Install => {
                "DLZ-SRF 已安装并注册到系统输入法列表。如果刚完成升级，请重启已打开的应用或重新登录 Windows，让新版输入法界面生效。"
            }
            Op::Repair => "程序文件与输入法注册已经恢复。",
            Op::Uninstall => "DLZ-SRF 已从系统输入法列表移除。",
        }
        .to_string()
    } else {
        err
    };

    unsafe {
        pt.panel(hero_card, pt.p(9.0), pal.card, pal.card_border);
        let cx = hero_card.left + pt.p(48.0);
        let cy = (hero_card.top + hero_card.bottom) / 2;
        if ok {
            pt.circle(cx, cy, pt.p(22.0), pal.accent_soft);
            pt.line(
                cx - pt.p(9.0),
                cy,
                cx - pt.p(2.0),
                cy + pt.p(7.0),
                pal.accent,
                pt.p(2.4),
            );
            pt.line(
                cx - pt.p(2.0),
                cy + pt.p(7.0),
                cx + pt.p(10.0),
                cy - pt.p(8.0),
                pal.accent,
                pt.p(2.4),
            );
        } else {
            pt.circle(cx, cy, pt.p(22.0), pal.danger.mix(pal.card, 0.16));
            let d = pt.p(8.0);
            pt.line(cx - d, cy - d, cx + d, cy + d, pal.danger, pt.p(2.4));
            pt.line(cx + d, cy - d, cx - d, cy + d, pal.danger, pt.p(2.4));
        }
        let tx = hero_card.left + pt.p(88.0);
        pt.text(title, tx, hero_card.top + pt.p(20.0), pt.f.h1, pal.txt1);
        let width = hero_card.right - tx - pt.p(20.0);
        let lines = wrap_lines(pt.hdc, &desc, pt.f.body, width);
        let line_h = pt.p(21.0).max(1);
        let start_y = hero_card.top + pt.p(60.0);
        let avail = ((hero_card.bottom - pt.p(12.0) - start_y) / line_h).max(0) as usize;
        for (i, line) in lines.iter().take(avail).enumerate() {
            let mut text = line.clone();
            if i + 1 == avail && lines.len() > avail {
                text.push('…');
            }
            pt.text(&text, tx, start_y + i as i32 * line_h, pt.f.body, pal.txt2);
        }

        if let (Some(card), Some(report)) = (summary_card, report.as_ref()) {
            pt.panel(card, pt.p(9.0), pal.card, pal.card_border);
            for (i, row) in summary_rows.iter().enumerate() {
                if i > 0 {
                    pt.line(row.left, row.top, row.right, row.top, pal.line, 1);
                }
                let Some((label, value)) = report.rows.get(i) else {
                    continue;
                };
                pt.text_in(label, row, pt.f.desc, pal.txt2, 0, Align::Left);
                let vr = rect(row.left + pt.p(126.0), row.top, row.right, row.bottom);
                pt.text_in(value, &vr, pt.f.body, pal.txt1, 0, Align::Left);
            }
            let note_rect = rect(
                card.left + pt.p(2.0),
                card.bottom + pt.p(10.0),
                card.right,
                card.bottom + pt.p(32.0),
            );
            pt.text_in(
                &report.note,
                &note_rect,
                pt.f.small,
                pal.txt3,
                0,
                Align::Left,
            );
        }
    }
}

unsafe fn draw_content(pt: &Painter, st: &Ui, l: &Layout) {
    let pal = pt.pal;
    unsafe {
        let saved = SaveDC(pt.hdc);
        let _ = IntersectClipRect(
            pt.hdc,
            l.content.left,
            l.content.top,
            l.content.right,
            l.content.bottom,
        );
        pt.fill(&l.content, pal.canvas);
        match (&st.page, &l.geom) {
            (
                Page::Setup(Nav::Install),
                PageGeom::Install {
                    banner,
                    path_card,
                    rows,
                    fields,
                    browse,
                    opt_card,
                    opt_rows,
                },
            ) => draw_install(
                pt, st, l, banner, path_card, rows, fields, browse, opt_card, opt_rows,
            ),
            (
                Page::Setup(Nav::Repair),
                PageGeom::Repair {
                    warning,
                    info_card,
                    info_rows,
                    note_card,
                },
            ) => draw_repair(pt, st, l, warning, info_card, info_rows, note_card),
            (
                Page::Setup(Nav::Uninstall),
                PageGeom::Uninstall {
                    info_card,
                    remove_card,
                    remove_rows,
                    opt_card,
                    opt_row,
                },
            ) => draw_uninstall(
                pt,
                st,
                l,
                info_card,
                remove_card,
                remove_rows,
                opt_card,
                opt_row,
            ),
            (
                Page::Progress(op),
                PageGeom::Progress {
                    prog_card,
                    log_card,
                },
            ) => draw_progress(pt, st, l, *op, prog_card, log_card),
            (
                Page::Done(op),
                PageGeom::Done {
                    hero_card,
                    summary_card,
                    summary_rows,
                },
            ) => draw_done(pt, st, l, *op, hero_card, summary_card, summary_rows),
            _ => {}
        }
        let _ = RestoreDC(pt.hdc, saved);
    }
}

// ---------------------------------------------------------------------------
// 窗口过程与交互
// ---------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn x_of(lparam: LPARAM) -> i32 {
    (lparam.0 & 0xFFFF) as u16 as i16 as i32
}

fn y_of(lparam: LPARAM) -> i32 {
    ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32
}

unsafe fn state_of(hwnd: HWND) -> Option<&'static mut Ui> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ui;
    unsafe { ptr.as_mut() }
}

fn invalidate(st: &Ui) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
    }
}

unsafe fn style_caption(hwnd: HWND, dark: bool) {
    unsafe {
        const USE_IMMERSIVE_DARK_MODE: i32 = 20;
        const BORDER_COLOR: i32 = 34;
        const CAPTION_COLOR: i32 = 35;
        const TEXT_COLOR: i32 = 36;
        let set = |attr: i32, value: &i32| {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(attr),
                value as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
        };
        let flag = i32::from(dark);
        set(USE_IMMERSIVE_DARK_MODE, &flag);
        let pal = if dark {
            Palette::dark()
        } else {
            Palette::light()
        };
        let bgr = pal.window.colorref().0 as i32;
        set(CAPTION_COLOR, &bgr);
        // 边框比窗口底色深一档，和无边框窗口自己画的那圈描边同色。
        set(BORDER_COLOR, &(pal.frame().colorref().0 as i32));
        set(TEXT_COLOR, &(pal.txt1.colorref().0 as i32));
    }
}

fn recompute_dark(st: &mut Ui) {
    st.dark = match st.theme_override {
        Some(v) => v,
        None => theme::system_dark(),
    };
}

unsafe fn refresh_edit_brush(st: &mut Ui) {
    unsafe {
        let pal = st.palette();
        let new = CreateSolidBrush(pal.ctl.colorref());
        if !st.edit_brush.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(st.edit_brush.0));
        }
        st.edit_brush = HBRUSH(new.0);
        for edit in st.edits() {
            if !edit.0.is_null() {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(edit), None, true);
            }
        }
    }
}

fn edit_ids() -> [i32; 1] {
    [EDIT_ID_INSTALL]
}

unsafe fn create_edits(st: &mut Ui) {
    unsafe {
        let pal = st.palette();
        let brush = CreateSolidBrush(pal.ctl.colorref());
        st.edit_brush = HBRUSH(brush.0);
        let font = st.fonts.as_ref().map(|f| f.body);
        let text = st.def_install.to_string_lossy().to_string();
        let style = WINDOW_STYLE(WS_CHILD_V | WS_TABSTOP_V | ES_AUTOHSCROLL_V);
        let text_w = wide(&text);
        let id = edit_ids()[0];
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR(text_w.as_ptr()),
            style,
            0,
            0,
            10,
            10,
            Some(st.hwnd),
            Some(HMENU(id as isize as *mut c_void)),
            Some(st.instance),
            None,
        )
        .unwrap_or_default();
        if let Some(font) = font {
            let _ = SendMessageW(edit, 0x0030, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        st.edit_install = edit;
    }
}

unsafe fn sync_edits(st: &mut Ui) {
    unsafe {
        let l = Layout::build(st);
        let show = matches!(st.page, Page::Setup(Nav::Install));
        let rects = l.edits;
        for (i, edit) in st.edits().iter().enumerate() {
            if edit.0.is_null() {
                continue;
            }
            if show {
                if let Some(r) = rects {
                    let r = r[i];
                    let _ = SetWindowPos(
                        *edit,
                        None,
                        r.left,
                        r.top,
                        (r.right - r.left).max(1),
                        (r.bottom - r.top).max(1),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let _ = ShowWindow(*edit, SW_SHOW);
            } else {
                let _ = ShowWindow(*edit, SW_HIDE);
            }
        }
    }
}

fn edit_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 1024];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let n = n.clamp(0, buf.len() as i32) as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn set_edit_text(hwnd: HWND, text: &str) {
    if hwnd.0.is_null() {
        return;
    }
    let w = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn detect_registered() -> bool {
    unsafe {
        let path = format!(r"{}\InprocServer32", srf_tip::clsid_key());
        let path_w = wide(&path);
        let mut key = HKEY::default();
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path_w.as_ptr()),
            None,
            KEY_QUERY_VALUE | KEY_READ,
            &mut key,
        );
        if opened.0 != 0 {
            return false;
        }
        let _ = RegCloseKey(key);
        true
    }
}

fn version_of(exe: &Path) -> Option<String> {
    let out = Command::new(exe)
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    Some(line.split_whitespace().last().unwrap_or(line).to_string())
}

fn installed_exe() -> PathBuf {
    let bin = Settings::root_dir().join("bin");
    for name in ["DLZ-SRF.exe", "srf.exe"] {
        let path = bin.join(name);
        if path.is_file() {
            return path;
        }
    }
    bin.join("DLZ-SRF.exe")
}

fn detect_installed() -> Option<InstalledInfo> {
    let exe = installed_exe();
    if !exe.is_file() {
        return None;
    }
    Some(InstalledInfo {
        version: version_of(&exe),
        registered: detect_registered(),
    })
}

fn build_info_rows(settings: &Settings) -> Vec<(String, String)> {
    vec![
        (
            "安装位置".into(),
            Settings::root_dir().display().to_string(),
        ),
        (
            "配置文件".into(),
            Settings::default_path().display().to_string(),
        ),
        ("主词库".into(), settings.dict.dir.display().to_string()),
        (
            "用户词库".into(),
            settings.dict.user_dir.display().to_string(),
        ),
    ]
}

fn refresh_installed(st: &mut Ui) {
    st.installed = detect_installed();
    let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
    st.info_rows = build_info_rows(&settings);
}

/// 用系统文件夹选择对话框选目录；失败时退回老式树形浏览框。
fn pick_folder(owner: HWND, initial: &str) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(dialog) =
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        {
            let opts = dialog.GetOptions().unwrap_or_default();
            let _ =
                dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
            if !initial.is_empty() {
                let w = wide(initial);
                if let Ok(item) = windows::Win32::UI::Shell::SHCreateItemFromParsingName::<
                    _,
                    _,
                    windows::Win32::UI::Shell::IShellItem,
                >(PCWSTR(w.as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&item);
                }
            }
            if dialog.Show(Some(owner)).is_ok() {
                if let Ok(item) = dialog.GetResult() {
                    if let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                        let text = path.to_string().unwrap_or_default();
                        let s = text.trim().trim_matches('"').to_string();
                        if !s.is_empty() {
                            return Some(PathBuf::from(s));
                        }
                    }
                }
            } else {
                return None;
            }
        }
        let title_w = wide("选择目录");
        let bi = BROWSEINFOW {
            hwndOwner: owner,
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: windows::core::PWSTR(std::ptr::null_mut()),
            lpszTitle: PCWSTR(title_w.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: None,
            lParam: LPARAM(0),
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize];
        let ok = SHGetPathFromIDListW(pidl, &mut buf).as_bool();
        CoTaskMemFree(Some(pidl as *const c_void));
        if !ok {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

fn start_job(st: &mut Ui, job: Job) {
    let op = job.op;
    st.last_job = Some(job.clone());
    st.page = Page::Progress(op);
    st.form_error = None;
    st.hover = None;
    {
        let mut s = st.shared.lock().unwrap();
        s.lines.clear();
        s.status = "正在准备…".to_string();
        s.progress = 0.0;
        s.running = true;
        s.finished = None;
    }
    st.shown_progress = 0.0;
    st.target_progress = 0.0;
    unsafe {
        sync_edits(st);
        let _ = SetFocus(Some(st.hwnd));
        SetTimer(Some(st.hwnd), TIMER_ANIM, 16, None);
    }
    let shared = st.shared.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    let log_path = job.install_dir.join("logs").join("setup.log");
    let _ = fs::create_dir_all(
        log_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new(".")),
    );
    std::thread::spawn(move || {
        let mut log_file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();
        let write_log = |log_file: &mut Option<fs::File>, line: &str| {
            if let Some(f) = log_file.as_mut() {
                use std::io::Write as _;
                let _ = writeln!(f, "{line}");
            }
        };
        write_log(
            &mut log_file,
            &format!(
                "=== DLZ-SRF 安装向导 v{VERSION}（{}）===",
                match op {
                    Op::Install => "install",
                    Op::Repair => "repair",
                    Op::Uninstall => "uninstall",
                }
            ),
        );
        let s_log = shared.clone();
        let s_prog = shared.clone();
        let log_file_cell = std::cell::RefCell::new(log_file);
        let result = run_job(
            &job,
            &mut |line| {
                if let Ok(mut g) = s_log.lock() {
                    g.lines.push(line.to_string());
                    if g.lines.len() > 400 {
                        g.lines.remove(0);
                    }
                }
                write_log(&mut log_file_cell.borrow_mut(), line);
            },
            &mut |p, status| {
                if let Ok(mut g) = s_prog.lock() {
                    g.progress = p;
                    g.status = status.to_string();
                }
                write_log(&mut log_file_cell.borrow_mut(), status);
            },
        );
        {
            let mut lf = log_file_cell.borrow_mut();
            match &result {
                Ok(report) => {
                    for (k, v) in &report.rows {
                        write_log(&mut lf, &format!("{k}：{v}"));
                    }
                    write_log(&mut lf, &report.note);
                    write_log(&mut lf, "结果：成功");
                }
                Err(err) => write_log(&mut lf, &format!("结果：失败：{err}")),
            }
        }
        if let Ok(mut g) = shared.lock() {
            g.progress = 1.0;
            g.status = if result.is_ok() {
                "全部完成。".to_string()
            } else {
                "操作失败。".to_string()
            };
            g.running = false;
            g.finished = Some(result);
        }
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_ASYNC_PROGRESS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
    invalidate(st);
}

/// 独立卸载器卸载完把自己删掉。
///
/// `bin\DLZ-SRF.exe uninstall` 删不掉正在运行的卸载器（映像被占着），所以派一个
/// 后台 PowerShell 等本进程退出后再删。只有文件名以 `Uninstall` 开头时才这么做，
/// 避免把安装包本体删掉。
fn schedule_self_delete() {
    let Ok(me) = std::env::current_exe() else {
        return;
    };
    let name = me
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if !name.starts_with("Uninstall") {
        return;
    }
    let pid = std::process::id();
    let path = me.display().to_string().replace('\'', "''");
    let script = format!(
        "try {{ (Get-Process -Id {pid} -ErrorAction Stop).WaitForExit() }} catch {{}}; \
         Remove-Item -LiteralPath '{path}' -Force -ErrorAction SilentlyContinue"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn open_settings_window() {
    let exe = installed_exe();
    if !exe.is_file() {
        return;
    }
    let _ = Command::new(exe)
        .arg("settings")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn confirm(title: &str, text: &str) -> bool {
    let title_w = wide(title);
    let text_w = wide(text);
    unsafe {
        let r = MessageBoxW(
            None,
            PCWSTR(text_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONWARNING,
        );
        r.0 == IDYES.0
    }
}

fn primary_click(st: &mut Ui) {
    match st.page {
        Page::Setup(Nav::Install) => {
            let dir = edit_text(st.edit_install)
                .trim()
                .trim_matches('"')
                .to_string();
            if dir.is_empty() {
                st.form_error = Some("请填写安装目录".into());
                invalidate(st);
                return;
            }
            st.form_error = None;
            let job = Job {
                op: Op::Install,
                install_dir: absolute(PathBuf::from(dir)),
                config_dir: None,
                dict_dir: None,
                user_dir: None,
                stage_only: st.stage_only,
                start_engine: true,
                desktop_shortcut: st.opt_desktop,
                start_menu_shortcut: st.opt_start_menu,
                autostart: st.opt_autostart,
                keep_data: true,
            };
            start_job(st, job);
        }
        Page::Setup(Nav::Repair) => {
            if st.installed.is_none() {
                st.page = Page::Setup(Nav::Install);
                st.hover = None;
                unsafe {
                    sync_edits(st);
                }
                invalidate(st);
                return;
            }
            let job = Job {
                op: Op::Repair,
                install_dir: absolute(Settings::root_dir()),
                config_dir: None,
                dict_dir: None,
                user_dir: None,
                stage_only: st.stage_only,
                start_engine: true,
                desktop_shortcut: st.opt_desktop,
                start_menu_shortcut: st.opt_start_menu,
                autostart: st.opt_autostart,
                keep_data: true,
            };
            start_job(st, job);
        }
        Page::Setup(Nav::Uninstall) => {
            if !st.opt_keep_data
                && !confirm(
                    "卸载 DLZ-SRF",
                    "将删除配置文件、用户词库与学习记录，且无法恢复。确定继续卸载吗？",
                )
            {
                return;
            }
            let job = Job {
                op: Op::Uninstall,
                install_dir: absolute(Settings::root_dir()),
                config_dir: None,
                dict_dir: None,
                user_dir: None,
                stage_only: false,
                start_engine: false,
                desktop_shortcut: false,
                start_menu_shortcut: false,
                autostart: false,
                keep_data: st.opt_keep_data,
            };
            start_job(st, job);
        }
        Page::Done(op) => {
            let ok = st
                .shared
                .lock()
                .unwrap()
                .finished
                .as_ref()
                .map(|r| r.is_ok())
                .unwrap_or(false);
            if ok {
                unsafe {
                    let _ = PostMessageW(Some(st.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            } else {
                let _ = op;
                if let Some(job) = st.last_job.clone() {
                    start_job(st, job);
                } else {
                    st.page = Page::Setup(current_nav(st));
                    invalidate(st);
                }
            }
        }
        Page::Progress(_) => {}
    }
}

unsafe fn handle_hit(st: &mut Ui, hit: Hit) {
    match hit {
        Hit::Nav(nav) => {
            if matches!(st.page, Page::Progress(_)) {
                return;
            }
            st.page = Page::Setup(nav);
            st.form_error = None;
            st.hover = None;
            unsafe {
                sync_edits(st);
                let _ = SetFocus(Some(st.hwnd));
            }
            invalidate(st);
        }
        Hit::Minimize => unsafe {
            let _ = ShowWindow(st.hwnd, SW_MINIMIZE);
        },
        Hit::Close => unsafe {
            let _ = PostMessageW(Some(st.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        Hit::ThemeToggle => {
            st.dark = !st.dark;
            st.theme_override = Some(st.dark);
            unsafe {
                style_caption(st.hwnd, st.dark);
                refresh_edit_brush(st);
                sync_edits(st);
            }
            invalidate(st);
        }
        Hit::Browse(i) => {
            let edit = st.edits()[i];
            let current = edit_text(edit);
            if let Some(path) = pick_folder(st.hwnd, &current) {
                set_edit_text(edit, &path.to_string_lossy());
                st.form_error = None;
                invalidate(st);
            }
        }
        Hit::Switch(id) => {
            match id {
                SwitchId::OpenSettings => st.opt_open_settings = !st.opt_open_settings,
                SwitchId::DesktopShortcut => st.opt_desktop = !st.opt_desktop,
                SwitchId::StartMenuShortcut => st.opt_start_menu = !st.opt_start_menu,
                SwitchId::Autostart => st.opt_autostart = !st.opt_autostart,
                SwitchId::KeepData => st.opt_keep_data = !st.opt_keep_data,
            }
            invalidate(st);
        }
        Hit::ResetDir => {
            set_edit_text(st.edit_install, &st.def_install.to_string_lossy());
            st.form_error = None;
            invalidate(st);
        }
        Hit::Primary => primary_click(st),
        Hit::Secondary => unsafe {
            let _ = PostMessageW(Some(st.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        Hit::Extra => {
            open_settings_window();
            unsafe {
                let _ = PostMessageW(Some(st.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn key_is_ours(st: &Ui, hwnd: HWND) -> bool {
    hwnd == st.hwnd || st.edits().contains(&hwnd)
}

/// 返回 true 表示该按键已被向导消费，不再分发给编辑框。
fn handle_key(st: &mut Ui, vk: u32) -> bool {
    if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE.0 as u32 {
        if matches!(st.page, Page::Setup(_) | Page::Done(_)) {
            unsafe {
                let _ = PostMessageW(Some(st.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        return true;
    }
    if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 as u32 {
        if matches!(st.page, Page::Setup(_) | Page::Done(_)) {
            primary_click(st);
        }
        return true;
    }
    if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_TAB.0 as u32 {
        if matches!(st.page, Page::Setup(Nav::Install)) {
            let edit = st.edits()[0];
            if !edit.0.is_null() {
                unsafe {
                    let _ = SetFocus(Some(edit));
                }
            }
        }
        return true;
    }
    false
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let cs = lparam.0 as *const CREATESTRUCTW;
                if !cs.is_null() {
                    let ptr = (*cs).lpCreateParams as *mut Ui;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
                    if let Some(st) = ptr.as_mut() {
                        st.hwnd = hwnd;
                        st.scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                        st.fonts = Some(Fonts::new(st.scale, &st.ui_family));
                        recompute_dark(st);
                        style_caption(hwnd, st.dark);
                        create_edits(st);
                        sync_edits(st);
                    }
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                if let Some(st) = state_of(hwnd) {
                    paint(hdc, st);
                }
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                if let Some(st) = state_of(hwnd) {
                    paint(HDC(wparam.0 as *mut c_void), st);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_SIZE => {
                if state_of(hwnd).is_some() {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                if let Some(st) = state_of(hwnd) {
                    let dpi = (wparam.0 & 0xFFFF) as u32;
                    st.scale = dpi.max(96) as f32 / 96.0;
                    st.fonts = Some(Fonts::new(st.scale, &st.ui_family));
                    if let Some(font) = st.fonts.as_ref().map(|f| f.body) {
                        for edit in st.edits() {
                            if !edit.0.is_null() {
                                let _ = SendMessageW(
                                    edit,
                                    0x0030,
                                    Some(WPARAM(font.0 as usize)),
                                    Some(LPARAM(1)),
                                );
                            }
                        }
                    }
                    style_caption(hwnd, st.dark);
                    let suggested = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    sync_edits(st);
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
                }
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                if let Some(st) = state_of(hwnd) {
                    if st.theme_override.is_none() {
                        let old = st.dark;
                        recompute_dark(st);
                        if old != st.dark {
                            refresh_edit_brush(st);
                            style_caption(hwnd, st.dark);
                            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                                Some(hwnd),
                                None,
                                true,
                            );
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_ANIM {
                    let Some(st) = state_of(hwnd) else {
                        return LRESULT(0);
                    };
                    let (target, finished) = {
                        let g = st.shared.lock().unwrap();
                        (g.progress, g.finished.is_some() && !g.running)
                    };
                    st.target_progress = target.clamp(0.0, 1.0);
                    let diff = st.target_progress - st.shown_progress;
                    if diff.abs() < 0.002 {
                        st.shown_progress = st.target_progress;
                    } else {
                        st.shown_progress += diff * 0.18;
                    }
                    if matches!(st.page, Page::Progress(_)) && finished {
                        let op = match st.page {
                            Page::Progress(op) => op,
                            _ => Op::Install,
                        };
                        let ok = st
                            .shared
                            .lock()
                            .unwrap()
                            .finished
                            .as_ref()
                            .map(|r| r.is_ok())
                            .unwrap_or(false);
                        st.page = Page::Done(op);
                        st.shown_progress = 1.0;
                        st.target_progress = 1.0;
                        st.hover = None;
                        refresh_installed(st);
                        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                        sync_edits(st);
                        if ok && op == Op::Install && st.opt_open_settings {
                            open_settings_window();
                            // 设置窗已经起来了，向导自己退场，别让用户手动关两次。
                            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        if ok && op == Op::Uninstall {
                            schedule_self_delete();
                        }
                    }
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_ASYNC_PROGRESS => {
                if state_of(hwnd).is_some() {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as i32;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if let Some(st) = state_of(hwnd) {
                    let idx = match id {
                        EDIT_ID_INSTALL => Some(0),
                        _ => None,
                    };
                    if let Some(i) = idx {
                        match code {
                            EN_SETFOCUS_CODE => {
                                st.focus_field = Some(i);
                                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                                    Some(hwnd),
                                    None,
                                    false,
                                );
                            }
                            EN_KILLFOCUS_CODE => {
                                if st.focus_field == Some(i) {
                                    st.focus_field = None;
                                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                                        Some(hwnd),
                                        None,
                                        false,
                                    );
                                }
                            }
                            EN_CHANGE_CODE => {
                                if st.form_error.is_some() {
                                    st.form_error = None;
                                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                                        Some(hwnd),
                                        None,
                                        false,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => {
                if let Some(st) = state_of(hwnd) {
                    let pal = st.palette();
                    let hdc = HDC(wparam.0 as *mut c_void);
                    SetTextColor(hdc, pal.txt1.colorref());
                    SetBkColor(hdc, pal.ctl.colorref());
                    LRESULT(st.edit_brush.0 as isize)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            WM_MOUSEMOVE => {
                if let Some(st) = state_of(hwnd) {
                    let pt = POINT {
                        x: x_of(lparam),
                        y: y_of(lparam),
                    };
                    let l = Layout::build(st);
                    let hit = l.hit(pt);
                    if st.hover != hit {
                        st.hover = hit;
                        let _ =
                            windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                    }
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                LRESULT(0)
            }
            MSG_MOUSELEAVE => {
                if let Some(st) = state_of(hwnd) {
                    if st.hover.take().is_some() {
                        let _ =
                            windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let pt = POINT {
                    x: x_of(lparam),
                    y: y_of(lparam),
                };
                let Some(st) = state_of(hwnd) else {
                    return LRESULT(0);
                };
                let l = Layout::build(st);
                match l.hit(pt) {
                    Some(hit) => handle_hit(st, hit),
                    None => {
                        let _ = SetFocus(Some(hwnd));
                    }
                }
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let result = DefWindowProcW(hwnd, msg, wparam, lparam);
                if result.0 != HTCLIENT as isize {
                    return result;
                }
                let Some(st) = state_of(hwnd) else {
                    return result;
                };
                let mut pt = POINT {
                    x: x_of(lparam),
                    y: y_of(lparam),
                };
                let _ = ScreenToClient(hwnd, &mut pt);
                if pt.y < px(TITLE_H, st.scale) {
                    let l = Layout::build(st);
                    if l.hit(pt).is_none() {
                        return LRESULT(HTCAPTION as isize);
                    }
                    return LRESULT(HTCLIENT as isize);
                }
                result
            }
            WM_CLOSE => {
                let running = state_of(hwnd)
                    .map(|st| matches!(st.page, Page::Progress(_)))
                    .unwrap_or(false);
                if running {
                    // 安装/修复/卸载进行中，不响应关闭；操作完成后自动进入结果页。
                    return LRESULT(0);
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ui;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn center(hwnd: HWND) {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = work.top + ((work.bottom - work.top) - h) / 2;
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
        );
    }
}

fn run_gui(args: &Args) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
    let def_install = default_install_dir(args);
    let ui_family = {
        let name = settings.appearance.ui_family.trim();
        if name.is_empty() {
            DEFAULT_FAMILY.to_string()
        } else {
            name.to_string()
        }
    };
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("取模块句柄失败：{e}"))?;
    let hinst: HINSTANCE = instance.into();
    let cursor =
        unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(|e| format!("加载鼠标指针失败：{e}"))?;
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hCursor: cursor,
        hIcon: srf_ui::icon::class_icon(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let scale = unsafe { GetDpiForSystem().max(96) as f32 / 96.0 };
    let installed = detect_installed();
    let (opt_desktop, opt_start_menu, opt_autostart) =
        install_options(installed.is_some(), &settings);
    let info_rows = build_info_rows(&settings);
    let state = Ui {
        hwnd: HWND::default(),
        instance: hinst,
        scale,
        fonts: None,
        dark: theme::system_dark(),
        theme_override: None,
        ui_family,
        page: Page::Setup(nav_of_op(args.op())),
        // 独立卸载器没有安装载荷，导航只留卸载
        only_uninstall: !has_payload() && args.op() == Op::Uninstall,
        hover: None,
        edit_install: HWND::default(),
        edit_brush: HBRUSH::default(),
        focus_field: None,
        // 「打开设置」默认不勾：多数人装完就想直接打字；勾了就打开设置并关掉向导。
        opt_open_settings: false,
        // 新装用默认选项，已安装则沿用现有快捷方式和自启设置。
        opt_desktop,
        opt_start_menu,
        opt_autostart,
        opt_keep_data: true,
        installed,
        info_rows,
        def_install: absolute(def_install),
        form_error: None,
        shared: Arc::new(Mutex::new(Shared::default())),
        shown_progress: 0.0,
        target_progress: 0.0,
        stage_only: args.stage_only,
        last_job: None,
    };
    let state_ptr = Box::into_raw(Box::new(state));

    let hwnd = unsafe {
        let title = if args.op() == Op::Uninstall {
            w!("DLZ-SRF 卸载向导")
        } else {
            w!("DLZ-SRF 安装向导")
        };
        CreateWindowExW(
            WS_EX_APPWINDOW,
            CLASS_NAME,
            title,
            WINDOW_STYLE(WS_POPUP.0 | WS_MINIMIZEBOX.0 | WS_SYSMENU.0 | WS_CLIPCHILDREN.0),
            0,
            0,
            px(WINDOW_W, scale),
            px(WINDOW_H, scale),
            None,
            None,
            Some(hinst),
            Some(state_ptr as *const c_void),
        )
    };
    let hwnd = match hwnd {
        Ok(h) => h,
        Err(e) => {
            unsafe {
                let _ = Box::from_raw(state_ptr);
            }
            return Err(format!("创建窗口失败：{e}"));
        }
    };
    unsafe {
        // Windows 11 圆角窗口：旧系统会忽略这个属性。
        const CORNER_PREFERENCE: i32 = 33;
        let pref: i32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(CORNER_PREFERENCE),
            &pref as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        srf_ui::icon::apply_window_icon(hwnd);
        center(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0).as_bool() } {
        if msg.message == WM_KEYDOWN {
            let mut handled = false;
            if let Some(st) = unsafe { state_of(hwnd) } {
                if key_is_ours(st, msg.hwnd) {
                    handled = handle_key(st, msg.wParam.0 as u32);
                }
            }
            if handled {
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepared_payload_keeps_executable_until_command_finishes() {
        let path = std::env::temp_dir().join(format!(
            "DLZ-SRF-setup-lifetime-test-{}",
            std::process::id()
        ));
        let payload_dir = path.join("payload");
        fs::create_dir_all(&payload_dir).unwrap();
        let exe = payload_dir.join("DLZ-SRF.exe");
        fs::write(&exe, b"test executable").unwrap();
        let payload = PreparedPayload {
            _temp: TempDir(path.clone()),
            dir: payload_dir,
        };

        assert!(payload.exe().is_file(), "卸载时必须能访问解包后的主程序");
        drop(payload);
        assert!(!path.exists(), "卸载命令结束后应清理临时目录");
    }

    /// 测试程序本身没有尾部载荷；安装根目录里的 `Uninstall DLZ-SRF.exe` 就是这种
    /// 情况，卸载时据此改用已安装的 `bin\DLZ-SRF.exe`。
    #[test]
    fn plain_binary_has_no_payload() {
        assert!(!has_payload());
    }

    #[test]
    fn upgrade_keeps_autostart_choice() {
        let mut settings = Settings::default();
        settings.app.autostart = false;
        assert!(install_options(false, &settings).2);
        assert!(!install_options(true, &settings).2);
    }
}
