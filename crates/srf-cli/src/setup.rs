//! 图形安装向导：单文件 `DLZ-SRF-Setup-v<版本>.exe`。
//!
//! 发布脚本把下面这段 stub 与一个 zip 载荷（`srf.exe`、`srf_tip.dll`、
//! `data\lexicon.txt`、`data\grammars\...gram`）拼成同一个 exe：zip 在末尾，
//! 最后 16 字节是 `u64 zip 长度 + "DLZSRF01"`。运行向导时先把自己解压到临时
//! 目录，再调载荷里的 `srf.exe install` 完成复制与注册。
//!
//! 不打包时直接 cargo 构建出来的是没载荷的 stub，运行会提示用
//! `scripts\package-release.ps1` 重新打包。
//!
//! 支持无界面参数（验收与自动化用）：
//!   `--silent --config-dir <目录> --dict-dir <目录> --user-dir <目录> [--stage-only]`
//! 日志写到 `%LOCALAPPDATA%\DLZ-SRF\logs\setup.log`，退出码 0/1。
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
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, DeleteObject, GetSysColorBrush, HDC, HFONT, HGDIOBJ, SetBkMode, TRANSPARENT,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::{
    BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, IsUserAnAdmin,
    SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextW, HMENU, IDC_ARROW, IDI_APPLICATION, LoadCursorW, LoadIconW,
    MB_ICONERROR, MB_OK, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
    WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_KEYDOWN, WM_NCDESTROY, WM_SETFONT,
    WNDCLASSW,
};
use windows::core::{PCWSTR, w};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CLASS_NAME: PCWSTR = w!("DLZSRF.SetupWindow");
const WM_NOTIFY_UI: u32 = 0x8000 + 1;

/// 创建子控件用的样式位（Win32 原值，避免不同 windows crate 版本的包装类型差异）。
const WS_CHILD_V: u32 = 0x4000_0000;
const WS_VISIBLE_V: u32 = 0x1000_0000;
const WS_TABSTOP_V: u32 = 0x0001_0000;
const WS_VSCROLL_V: u32 = 0x0020_0000;
const WS_CAPTION_V: u32 = 0x00C0_0000;
const WS_SYSMENU_V: u32 = 0x0008_0000;
const WS_MINIMIZEBOX_V: u32 = 0x0002_0000;
const WS_EX_CLIENTEDGE_V: u32 = 0x0000_0200;
const ES_AUTOHSCROLL_V: u32 = 0x0080;
const ES_MULTILINE_V: u32 = 0x0004;
const ES_AUTOVSCROLL_V: u32 = 0x0040;
const ES_READONLY_V: u32 = 0x0800;
const BS_DEFPUSHBUTTON_V: u32 = 0x0001;
const BN_CLICKED: u32 = 0;

const ID_BROWSE_CFG: i32 = 102;
const ID_BROWSE_DICT: i32 = 104;
const ID_BROWSE_USER: i32 = 106;
const ID_INSTALL: i32 = 110;
const ID_EXIT: i32 = 111;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PAYLOAD_MAGIC: &[u8; 8] = b"DLZSRF01";
/// 内嵌载荷的 zip：`[stub exe][zip][u64 zip_len][magic 8B]`。
const TRAILER_LEN: u64 = 16;

struct Args {
    silent: bool,
    stage_only: bool,
    config_dir: Option<PathBuf>,
    dict_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut out = Args {
        silent: false,
        stage_only: false,
        config_dir: None,
        dict_dir: None,
        user_dir: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--silent" => out.silent = true,
            "--stage-only" => out.stage_only = true,
            "--config-dir" => out.config_dir = it.next().map(PathBuf::from),
            "--dict-dir" => out.dict_dir = it.next().map(PathBuf::from),
            "--user-dir" => out.user_dir = it.next().map(PathBuf::from),
            _ => {}
        }
    }
    out
}

struct Job {
    config_dir: PathBuf,
    dict_dir: PathBuf,
    user_dir: PathBuf,
    stage_only: bool,
}

fn default_dirs(args: &Args) -> (PathBuf, PathBuf, PathBuf) {
    let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
    let cfg = args.config_dir.clone().unwrap_or_else(Settings::config_dir);
    let dict = args
        .dict_dir
        .clone()
        .unwrap_or_else(|| settings.dict.dir.clone());
    let user = args
        .user_dir
        .clone()
        .unwrap_or_else(|| settings.dict.user_dir.clone());
    (cfg, dict, user)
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
// 安装流程（GUI 线程与 silent 模式共用）
// ---------------------------------------------------------------------------

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

fn install_pipeline(job: &Job, log: &mut dyn FnMut(&str)) -> Result<String, String> {
    let temp_path = std::env::temp_dir().join(format!("DLZ-SRF-setup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_path);
    let temp = TempDir(temp_path);
    fs::create_dir_all(&temp.0).map_err(|e| format!("创建临时目录失败：{e}"))?;

    log("正在解压安装组件（约 65 MB）…");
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
    let srf = payload.join("srf.exe");
    let dict = payload.join("data").join("lexicon.txt");
    if !srf.is_file() || !dict.is_file() {
        return Err("安装包内容不完整（缺少 srf.exe 或词库），请重新下载。".into());
    }
    log("安装组件已解压");

    log(&format!("配置文件目录：{}", job.config_dir.display()));
    log(&format!("主词库目录：{}", job.dict_dir.display()));
    log(&format!("用户词库目录：{}", job.user_dir.display()));
    if job.stage_only {
        log("正在复制程序与词库（只复制，不注册）…");
    } else {
        log("正在复制程序与词库并注册输入法（可能需要几秒）…");
    }

    let mut cmd = Command::new(&srf);
    cmd.arg("install")
        .arg("--dict")
        .arg(&dict)
        .arg("--config-dir")
        .arg(&job.config_dir)
        .arg("--dict-dir")
        .arg(&job.dict_dir)
        .arg("--user-dir")
        .arg(&job.user_dir)
        .arg("--yes");
    if job.stage_only {
        cmd.arg("--stage-only");
    }
    let out = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 srf.exe install：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    for line in stdout.lines().chain(stderr.lines()) {
        let line = line.trim_end();
        if !line.is_empty() {
            log(line);
        }
    }
    if !out.status.success() {
        return Err(format!(
            "安装失败（srf.exe install 退出码 {}）",
            out.status.code().unwrap_or(-1)
        ));
    }

    if !job.stage_only {
        log("正在启动引擎…");
        let installed = Settings::root_dir().join("bin").join("srf.exe");
        let spawned = Command::new(&installed)
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        if let Err(e) = spawned {
            log(&format!(
                "引擎没有立即启动（切换到输入法时会自动拉起）：{e}"
            ));
        }
    }

    log("全部完成。");
    Ok(format!(
        "配置文件：{}；主词库：{}；用户词库：{}。{}",
        job.config_dir.display(),
        job.dict_dir.display(),
        job.user_dir.display(),
        if job.stage_only {
            "已复制文件，未注册（--stage-only）。"
        } else {
            "按 Win+Space（或点任务栏输入法图标）选择「DLZ-SRF 中文输入法」。"
        }
    ))
}

fn run_silent(args: &Args) -> i32 {
    let (cfg, dict, user) = default_dirs(args);
    let job = Job {
        config_dir: absolute(cfg),
        dict_dir: absolute(dict),
        user_dir: absolute(user),
        stage_only: args.stage_only,
    };
    let log_dir = Settings::root_dir().join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("setup.log");
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    let mut record = |line: &str| {
        if let Some(f) = file.as_mut() {
            use std::io::Write as _;
            let _ = writeln!(f, "{line}");
        }
    };
    record(&format!("=== DLZ-SRF 安装向导 v{VERSION}（silent）==="));
    let result = install_pipeline(&job, &mut |line| record(line));
    match result {
        Ok(summary) => {
            record(&summary);
            record("结果：成功");
            0
        }
        Err(err) => {
            record(&format!("结果：失败：{err}"));
            1
        }
    }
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
    let msg_w: Vec<u16> = msg.encode_utf16().chain(Some(0)).collect();
    let cap_w: Vec<u16> = "DLZ-SRF 安装向导".encode_utf16().chain(Some(0)).collect();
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

    if args.silent {
        if !args.stage_only && !unsafe { IsUserAnAdmin() }.as_bool() {
            if relaunch_elevated() {
                std::process::exit(0);
            }
            std::process::exit(1);
        }
        std::process::exit(run_silent(&args));
    }

    if !args.stage_only && !unsafe { IsUserAnAdmin() }.as_bool() && relaunch_elevated() {
        return;
    }

    if let Err(err) = run_gui(&args) {
        show_error(&format!("安装向导无法启动：{err}"));
    }
}

// ---------------------------------------------------------------------------
// 图形界面
// ---------------------------------------------------------------------------

struct Fonts {
    title: HFONT,
    body: HFONT,
    small: HFONT,
    bold: HFONT,
    mono: HFONT,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        let px = |v: f32| (v * scale).round().max(1.0) as i32;
        let fam = srf_ui::fonts::family(srf_ui::fonts::DEFAULT_FAMILY);
        let mono_fam = srf_ui::fonts::family("Consolas");
        Self {
            title: srf_ui::fonts::create_weighted(px(26.0), &fam, srf_ui::fonts::BOLD),
            body: srf_ui::fonts::create(px(14.0), &fam),
            small: srf_ui::fonts::create(px(12.5) as i32, &fam),
            bold: srf_ui::fonts::create_weighted(px(14.0), &fam, srf_ui::fonts::BOLD),
            mono: srf_ui::fonts::create(px(12.0), &mono_fam),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.body, self.small, self.bold, self.mono] {
            if !f.0.is_null() {
                let _ = unsafe { DeleteObject(HGDIOBJ(f.0)) };
            }
        }
    }
}

struct Shared {
    log: String,
    status: String,
    running: bool,
    finished: Option<Result<String, String>>,
}

struct Ui {
    hwnd: HWND,
    instance: HINSTANCE,
    scale: f32,
    fonts: Option<Fonts>,
    edit_cfg: HWND,
    edit_dict: HWND,
    edit_user: HWND,
    btn_browse_cfg: HWND,
    btn_browse_dict: HWND,
    btn_browse_user: HWND,
    btn_install: HWND,
    btn_exit: HWND,
    lbl_status: HWND,
    edit_log: HWND,
    shared: Arc<Mutex<Shared>>,
    done: bool,
    stage_only: bool,
    init_cfg: String,
    init_dict: String,
    init_user: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn set_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(w.as_ptr())) };
}

fn get_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 4096];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let n = n.max(0).min(buf.len() as i32) as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn state_of(hwnd: HWND) -> Option<&'static mut Ui> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Ui;
    unsafe { ptr.as_mut() }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_child(
    ui: &Ui,
    class: PCWSTR,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HFONT,
) -> windows::core::Result<HWND> {
    let text_w = wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(ex_style),
            class,
            PCWSTR(text_w.as_ptr()),
            WINDOW_STYLE(style),
            x,
            y,
            w,
            h,
            Some(ui.hwnd),
            Some(HMENU(id as isize as *mut c_void)),
            Some(ui.instance),
            None,
        )
    }?;
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    Ok(hwnd)
}

fn run_gui(args: &Args) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let scale = unsafe { GetDpiForSystem().max(96) } as f32 / 96.0;
    let (cfg, dict, user) = default_dirs(args);

    let shared = Arc::new(Mutex::new(Shared {
        log: String::new(),
        status: "准备就绪。点击「开始安装」写入文件并注册输入法。".into(),
        running: false,
        finished: None,
    }));
    let ui = Box::new(Ui {
        hwnd: HWND::default(),
        instance: HINSTANCE::default(),
        scale,
        fonts: None,
        edit_cfg: HWND::default(),
        edit_dict: HWND::default(),
        edit_user: HWND::default(),
        btn_browse_cfg: HWND::default(),
        btn_browse_dict: HWND::default(),
        btn_browse_user: HWND::default(),
        btn_install: HWND::default(),
        btn_exit: HWND::default(),
        lbl_status: HWND::default(),
        edit_log: HWND::default(),
        shared,
        done: false,
        stage_only: args.stage_only,
        init_cfg: cfg.display().to_string(),
        init_dict: dict.display().to_string(),
        init_user: user.display().to_string(),
    });
    let ui = Box::into_raw(ui);

    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }?.into();
    unsafe {
        (*ui).instance = instance;
    }

    let style = WINDOW_STYLE(WS_CAPTION_V | WS_SYSMENU_V | WS_MINIMIZEBOX_V);
    let ex_style = WINDOW_EX_STYLE(0);
    let p = |v: f32| (v * scale).round() as i32;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: p(640.0),
        bottom: p(588.0),
    };
    unsafe {
        let _ = AdjustWindowRectEx(&mut rc, style, false, ex_style);
    }
    let win_w = rc.right - rc.left;
    let win_h = rc.bottom - rc.top;
    let x = (unsafe { GetSystemMetrics(SM_CXSCREEN) } - win_w) / 2;
    let y = (unsafe { GetSystemMetrics(SM_CYSCREEN) } - win_h) / 2;

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        hIcon: unsafe { LoadIconW(Some(instance), PCWSTR(1 as *const u16)) }
            .or_else(|_| unsafe { LoadIconW(None, IDI_APPLICATION) })
            .unwrap_or_default(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    let _ = unsafe { RegisterClassW(&wc) };

    let title = format!("DLZ-SRF 安装向导 v{VERSION}");
    let title_w = wide(&title);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            CLASS_NAME,
            PCWSTR(title_w.as_ptr()),
            style,
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            Some(instance),
            Some(ui as *const c_void),
        )
    }?;
    unsafe {
        (*ui).hwnd = hwnd;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
    }
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn build_controls(ui: &mut Ui) -> windows::core::Result<()> {
    let scale = ui.scale;
    let p = |v: f32| (v * scale).round() as i32;
    ui.fonts = Some(Fonts::new(scale));
    let fonts = ui.fonts.as_ref().unwrap();
    let static_style = WS_CHILD_V | WS_VISIBLE_V;
    let edit_style = WS_CHILD_V | WS_VISIBLE_V | WS_TABSTOP_V | ES_AUTOHSCROLL_V;
    let button_style = WS_CHILD_V | WS_VISIBLE_V | WS_TABSTOP_V;
    let static_class = w!("STATIC");
    let edit_class = w!("EDIT");
    let button_class = w!("BUTTON");

    let left = p(28.0);
    let full_w = p(640.0 - 56.0);

    unsafe {
        create_child(
            ui,
            static_class,
            "DLZ-SRF 中文输入法",
            static_style,
            0,
            left,
            p(18.0),
            full_w,
            p(36.0),
            0,
            fonts.title,
        )?;
        create_child(
            ui,
            static_class,
            &format!("安装向导  ·  v{VERSION}  ·  个人自用 Windows 中文输入法"),
            static_style,
            0,
            left,
            p(56.0),
            full_w,
            p(20.0),
            0,
            fonts.small,
        )?;
        create_child(
            ui,
            static_class,
            "安装程序会把 srf.exe 与输入法组件装到 %LOCALAPPDATA%\\DLZ-SRF\\bin，并注册到系统输入法列表。\r\n下面三个位置可按需修改：直接输入，或点右侧「浏览…」选择文件夹。",
            static_style,
            0,
            left,
            p(84.0),
            full_w,
            p(54.0),
            0,
            fonts.body,
        )?;
    }

    let browse_w = p(84.0);
    let button_h = p(30.0);
    let edit_w = full_w - browse_w - p(8.0);
    let row_labels = [
        ("配置文件目录（config.toml）", ID_BROWSE_CFG),
        (
            "主词库目录（lexicon.txt 与 grammar.gram，约 64 MB）",
            ID_BROWSE_DICT,
        ),
        (
            "用户词库目录（自造词、学习记录、统计，建议备份）",
            ID_BROWSE_USER,
        ),
    ];
    let row_tops = [p(156.0), p(222.0), p(288.0)];
    let initial = [
        ui.init_cfg.as_str(),
        ui.init_dict.as_str(),
        ui.init_user.as_str(),
    ];
    let mut created: Vec<(HWND, HWND)> = Vec::new();
    for (((label, _id), top), init) in row_labels.iter().zip(row_tops.iter()).zip(initial.iter()) {
        unsafe {
            create_child(
                ui,
                static_class,
                label,
                static_style,
                0,
                left,
                *top,
                full_w,
                p(18.0),
                0,
                fonts.small,
            )?;
            let edit = create_child(
                ui,
                edit_class,
                init,
                edit_style,
                WS_EX_CLIENTEDGE_V,
                left,
                *top + p(20.0),
                edit_w,
                p(28.0),
                0,
                fonts.body,
            )?;
            let browse = create_child(
                ui,
                button_class,
                "浏览…",
                button_style,
                0,
                left + full_w - browse_w,
                *top + p(19.0),
                browse_w,
                button_h,
                *_id,
                fonts.body,
            )?;
            created.push((edit, browse));
        }
    }
    ui.edit_cfg = created[0].0;
    ui.btn_browse_cfg = created[0].1;
    ui.edit_dict = created[1].0;
    ui.btn_browse_dict = created[1].1;
    ui.edit_user = created[2].0;
    ui.btn_browse_user = created[2].1;

    let btn_w = p(124.0);
    let exit_w = p(96.0);
    let btn_y = p(358.0);
    let btn_h = p(34.0);
    unsafe {
        ui.btn_exit = create_child(
            ui,
            button_class,
            "退出",
            button_style,
            0,
            left + full_w - btn_w - p(10.0) - exit_w,
            btn_y,
            exit_w,
            btn_h,
            ID_EXIT,
            fonts.body,
        )?;
        ui.btn_install = create_child(
            ui,
            button_class,
            "开始安装",
            button_style | BS_DEFPUSHBUTTON_V,
            0,
            left + full_w - btn_w,
            btn_y,
            btn_w,
            btn_h,
            ID_INSTALL,
            fonts.bold,
        )?;
        ui.lbl_status = create_child(
            ui,
            static_class,
            &ui.shared.lock().unwrap().status.clone(),
            static_style,
            0,
            left,
            p(408.0),
            full_w,
            p(22.0),
            0,
            fonts.small,
        )?;
        ui.edit_log = create_child(
            ui,
            edit_class,
            "",
            WS_CHILD_V
                | WS_VISIBLE_V
                | WS_VSCROLL_V
                | ES_MULTILINE_V
                | ES_AUTOVSCROLL_V
                | ES_READONLY_V,
            WS_EX_CLIENTEDGE_V,
            left,
            p(436.0),
            full_w,
            p(136.0),
            0,
            fonts.mono,
        )?;
        let _ = SetFocus(Some(ui.btn_install));
    }
    Ok(())
}

unsafe fn browse_folder(hwnd: HWND, edit: HWND, title: &str) {
    let title_w = wide(title);
    let mut display = [0u16; 260];
    let bi = BROWSEINFOW {
        hwndOwner: hwnd,
        pszDisplayName: windows::core::PWSTR(display.as_mut_ptr()),
        lpszTitle: PCWSTR(title_w.as_ptr()),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        ..Default::default()
    };
    let pidl = unsafe { SHBrowseForFolderW(&bi) };
    if pidl.is_null() {
        return;
    }
    let ok = unsafe { SHGetPathFromIDListW(pidl, &mut display) }.as_bool();
    unsafe {
        CoTaskMemFree(Some(pidl as *const c_void));
    }
    if !ok {
        return;
    }
    let len = display.iter().position(|&c| c == 0).unwrap_or(0);
    let path = String::from_utf16_lossy(&display[..len]);
    set_text(edit, &path);
}

unsafe fn on_install_clicked(hwnd: HWND) {
    let Some(st) = state_of(hwnd) else {
        return;
    };
    {
        let s = st.shared.lock().unwrap();
        if s.running {
            return;
        }
    }
    if st.done {
        let _ = unsafe { DestroyWindow(hwnd) };
        return;
    }
    let cfg = get_text(st.edit_cfg).trim().to_string();
    let dict = get_text(st.edit_dict).trim().to_string();
    let user = get_text(st.edit_user).trim().to_string();
    if cfg.is_empty() || dict.is_empty() || user.is_empty() {
        set_text(
            st.lbl_status,
            "三个目录都不能为空，请填写或点「浏览…」选择。",
        );
        return;
    }
    let job = Job {
        config_dir: absolute(PathBuf::from(cfg)),
        dict_dir: absolute(PathBuf::from(dict)),
        user_dir: absolute(PathBuf::from(user)),
        stage_only: st.stage_only,
    };
    {
        let mut s = st.shared.lock().unwrap();
        s.log.clear();
        s.status = "正在安装，请稍候…".into();
        s.running = true;
        s.finished = None;
    }
    for h in [
        st.edit_cfg,
        st.edit_dict,
        st.edit_user,
        st.btn_browse_cfg,
        st.btn_browse_dict,
        st.btn_browse_user,
        st.btn_exit,
        st.btn_install,
    ] {
        unsafe {
            let _ = EnableWindow(h, false);
        }
    }
    set_text(st.btn_install, "安装中…");
    set_text(
        st.lbl_status,
        "正在安装，请稍候…（首次安装会复制约 64 MB 词库和语言模型）",
    );
    set_text(st.edit_log, "");

    let shared = st.shared.clone();
    let hwnd_val = hwnd.0 as isize;
    std::thread::spawn(move || {
        fn post(hwnd: isize, shared: &Arc<Mutex<Shared>>) {
            let _ = shared;
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd as *mut c_void)),
                    WM_NOTIFY_UI,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        let result = install_pipeline(&job, &mut |line| {
            {
                let mut s = shared.lock().unwrap();
                if !s.log.is_empty() {
                    s.log.push_str("\r\n");
                }
                s.log.push_str(line);
            }
            post(hwnd_val, &shared);
        });
        {
            let mut s = shared.lock().unwrap();
            s.running = false;
            match result {
                Ok(summary) => {
                    s.status = "安装完成！".into();
                    if !s.log.is_empty() {
                        s.log.push_str("\r\n\r\n");
                    }
                    s.log.push_str(&summary);
                    s.finished = Some(Ok(summary));
                }
                Err(err) => {
                    s.status = "安装失败".into();
                    if !s.log.is_empty() {
                        s.log.push_str("\r\n\r\n");
                    }
                    s.log.push_str(&format!("错误：{err}"));
                    s.finished = Some(Err(err));
                }
            }
        }
        post(hwnd_val, &shared);
    });
}

unsafe fn refresh_ui(hwnd: HWND) {
    let Some(st) = state_of(hwnd) else {
        return;
    };
    let (log, status, running, finished) = {
        let s = st.shared.lock().unwrap();
        (
            s.log.clone(),
            s.status.clone(),
            s.running,
            s.finished.clone(),
        )
    };
    set_text(st.edit_log, &log);
    // 让日志框停在最后一行
    unsafe {
        SendMessageW(
            st.edit_log,
            0x00B1, // EM_SETSEL
            Some(WPARAM(0x7FFF_FFFF)),
            Some(LPARAM(0x7FFF_FFFF)),
        );
        SendMessageW(st.edit_log, 0x00B7, Some(WPARAM(0)), Some(LPARAM(0))); // EM_SCROLLCARET
    }
    if running {
        return;
    }
    if let Some(result) = finished {
        for h in [
            st.edit_cfg,
            st.edit_dict,
            st.edit_user,
            st.btn_browse_cfg,
            st.btn_browse_dict,
            st.btn_browse_user,
            st.btn_exit,
            st.btn_install,
        ] {
            unsafe {
                let _ = EnableWindow(h, true);
            }
        }
        match result {
            Ok(_) => {
                st.done = true;
                set_text(
                    st.lbl_status,
                    "安装完成！按 Win+Space 选择「DLZ-SRF 中文输入法」。",
                );
                set_text(st.btn_install, "完成");
                set_text(st.btn_exit, "关闭");
            }
            Err(err) => {
                st.done = false;
                let brief: String = err.chars().take(70).collect();
                set_text(st.lbl_status, &format!("安装失败：{brief}"));
                set_text(st.btn_install, "重试安装");
                set_text(st.btn_exit, "退出");
            }
        }
    } else {
        set_text(st.lbl_status, &status);
    }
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
                        if let Err(err) = build_controls(st) {
                            show_error(&format!("创建向导界面失败：{err}"));
                            return LRESULT(-1);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as i32;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if code == BN_CLICKED {
                    let Some(st) = state_of(hwnd) else {
                        return LRESULT(0);
                    };
                    match id {
                        ID_BROWSE_CFG => browse_folder(hwnd, st.edit_cfg, "选择配置文件存放目录"),
                        ID_BROWSE_DICT => browse_folder(hwnd, st.edit_dict, "选择主词库目录"),
                        ID_BROWSE_USER => browse_folder(hwnd, st.edit_user, "选择用户词库目录"),
                        ID_INSTALL => on_install_clicked(hwnd),
                        ID_EXIT => {
                            let running = st.shared.lock().unwrap().running;
                            if !running {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut c_void);
                let is_log =
                    state_of(hwnd).is_some_and(|st| st.edit_log.0 == lparam.0 as *mut c_void);
                if !is_log {
                    SetBkMode(hdc, TRANSPARENT);
                }
                LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
            }
            WM_SETFONT => DefWindowProcW(hwnd, msg, wparam, lparam),
            WM_NOTIFY_UI => {
                refresh_ui(hwnd);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if wparam.0 == 0x1B {
                    let Some(st) = state_of(hwnd) else {
                        return LRESULT(0);
                    };
                    let running = st.shared.lock().unwrap().running;
                    if !running {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let Some(st) = state_of(hwnd) else {
                    return LRESULT(0);
                };
                let running = st.shared.lock().unwrap().running;
                if !running {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ui;
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = Box::from_raw(ptr);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
