//! 设置界面：一个完全自绘的窗口。
//!
//! 为什么自绘：设置页要的是「左侧导航 + 卡片 + 开关/滑块/分段」这种层级，原生控件
//! 做不到圆角卡片与统一配色，深色模式下还得为每个控件单独调 `WM_CTLCOLOR*`。
//! 自绘之后整窗外加一个 `Fonts` 与一套 `Palette` 就够，标题栏也能和系统那圈圆角
//! 连成一体。窗口里没有一个子窗口，命中测试、键盘输入、滚动全部自己处理。
//!
//! 与运行中的输入法怎么同步：保存时写 `config.toml`，再给引擎发退出事件。TIP 每秒
//! 最多 stat 一次配置，发现变了整份换掉（字号、每页候选数、中文标点立刻生效）；
//! 引擎被重新拉起时读新配置（模糊音、纠错、词库路径）。
//!
//! 高分屏：界面坐标全部按 96 DPI 写，运行时乘 `scale`；进程声明
//! `PER_MONITOR_AWARE_V2`，窗口坐标就是物理像素，所以缩放比直接取
//! `GetDpiForWindow / 96`。拖到另一块屏会按 `WM_DPICHANGED` 给的新矩形重排。

pub mod paint;
pub mod spec;
pub mod theme;

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use srf_config::{Hotkey, Modifiers, Settings, Vk};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, FindWindowW, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, GetWindowRect,
    HTCLIENT, IDC_ARROW, IsZoomed, KillTimer, LoadCursorW, MB_ICONWARNING, MB_YESNO, MSG,
    MessageBoxW, PostQuitMessage, RegisterClassW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_STYLE, WM_CHAR, WM_CLOSE,
    WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT,
    WM_PRINTCLIENT, WM_SETTINGCHANGE, WM_SIZE, WM_THEMECHANGED, WM_TIMER, WNDCLASSW,
    WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{PCWSTR, Result, w};

use spec::{Action, Id, Kind, Value};

const CLASS_NAME: PCWSTR = w!("DLZSRF.SettingsWindow");
/// 设计稿的窗口尺寸（逻辑像素）。175% 缩放下是 1960×1344 物理像素，
/// 本机 3200×2000 的屏放得下。
const WINDOW_W: f32 = 1120.0;
const WINDOW_H: f32 = 768.0;
/// 提示条计时器。
const TIMER_TOAST: usize = 1;
/// 后台词库/同步任务的状态轮询计时器（每 80 ms 收一次进度与结果）。
///
/// 后台线程不直接碰窗口也不 `PostMessage`：窗口随时可能被销毁，轮询只发生在
/// 窗口自己的消息循环里，收消息的通道随 `WindowState` 一起释放。
const TIMER_JOB: usize = 2;
/// 系统主题变化的兜底检查：部分 Windows 主题工具只改注册表，不广播设置消息。
const TIMER_SYSTEM_THEME: usize = 3;

/// 自检消息：`wparam` = `Id` 的序号，`lparam` = 新值（布尔取 0/1，整数直接用）。
///
/// 只有 debug 构建认这三条消息，正式二进制里没有这个入口。布局全自绘之后没有
/// 子控件可按，端到端自检只能从窗口消息进来；单独开一个「按控件 ID 改值」的
/// 正式接口又会在发布版里留一条没人用的写配置通道。
#[cfg(debug_assertions)]
pub const WM_TEST_SET: u32 = 0x8000 + 0x51;
/// 自检：立即保存，不弹对话框。
#[cfg(debug_assertions)]
pub const WM_TEST_SAVE: u32 = 0x8000 + 0x52;
/// 自检：读回当前值。
#[cfg(debug_assertions)]
pub const WM_TEST_GET: u32 = 0x8000 + 0x53;
/// 自检：切到第几页。
#[cfg(debug_assertions)]
pub const WM_TEST_PANE: u32 = 0x8000 + 0x54;
/// 自检：设置搜索词（`lparam` 是指向 `&str` 的指针，仅在进程内调试截图时使用）。
#[cfg(debug_assertions)]
pub const WM_TEST_SEARCH: u32 = 0x8000 + 0x55;
/// 自检：展开某个下拉列表（`wparam` = `Id` 的序号）。
#[cfg(debug_assertions)]
pub const WM_TEST_SELECT: u32 = 0x8000 + 0x56;

/// 自检：把悬停状态钉到客户区某一点。
#[cfg(debug_assertions)]
pub const WM_TEST_HOVER: u32 = 0x8000 + 0x57;

/// 自检：在某一组规则里展开「＋ 添加规则」的输入框（`wparam` = `Id` 序号，
/// `lparam` 指向一个 `&str` 作为已输入的内容）。行高会随输入框宽度变化，
/// 截图核对这段排版只能从这里进。
#[cfg(debug_assertions)]
pub const WM_TEST_CHIP: u32 = 0x8000 + 0x58;

/// 自检：把输入焦点放到某个单行文本框上（`wparam` = `Id` 序号），
/// 之后可以用 `WM_CHAR` / `WM_KEYDOWN` 模拟键入。
#[cfg(debug_assertions)]
pub const WM_TEST_FOCUS: u32 = 0x8000 + 0x59;

/// 自检：直接触发一个扩展页的动作（`wparam` = 0 新增插件 / 1 新增短语 / 2 保存草稿 / 3 放弃草稿）。
#[cfg(debug_assertions)]
pub const WM_TEST_DRAFT_ACTION: u32 = 0x8000 + 0x5A;

/// 自检：把输入焦点放到草稿编辑器的某个字段上（`wparam` = 0..6）。
#[cfg(debug_assertions)]
pub const WM_TEST_FOCUS_DRAFT: u32 = 0x8000 + 0x5B;

/// 自检：下拉列表是不是开着。
#[cfg(debug_assertions)]
pub fn is_select_open(hwnd: HWND) -> bool {
    unsafe { state_of(hwnd) }.is_some_and(|st| st.select.is_some())
}

/// 自检：展开中的列表里第 `n` 项的客户区矩形。
#[cfg(debug_assertions)]
pub fn debug_select_item(hwnd: HWND, n: usize) -> Option<RECT> {
    let st = unsafe { state_of(hwnd) }?;
    let layout = paint::Layout::build(st);
    let panel = layout.select.as_ref()?;
    panel.items.get(n).map(|(_, rect)| *rect)
}
/// WM_MOUSELEAVE 只有 Win32_UI_Controls 里有常量，这里省一个 feature。
const MSG_MOUSELEAVE: u32 = 0x02A3;

/// 当前正在输入的单行文本框：同步设置里的字段，或草稿编辑器里的字段。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextField {
    Id(Id),
    Draft(spec::DraftField),
}

/// 后台任务的最终结果。所有耗时步骤（下载、转换、解析、同步）都在工作线程里跑，
/// 主线程只在完成后做提示、刷新列表和让引擎重载。
enum JobOutcome {
    SaveReload {
        started: bool,
    },
    RimeIce {
        result: std::result::Result<
            (
                srf_engine::libraries::LibraryMeta,
                srf_engine::import::ImportStats,
            ),
            String,
        >,
        restarted: bool,
    },
    ImportDict {
        path: PathBuf,
        result: std::result::Result<srf_engine::libraries::LibraryMeta, String>,
        restarted: bool,
    },
    ImportFolder {
        folder: String,
        result: std::result::Result<srf_engine::libraries::BatchImport, String>,
        restarted: bool,
    },
    Sync(std::result::Result<srf_sync::Report, srf_sync::SyncError>),
    Crashed,
}

enum JobMsg {
    Progress(String),
    Done(JobOutcome),
}

/// 正在跑的后台任务：最新的进度文字 + 收结果的通道。
pub struct Job {
    pub status: String,
    rx: Receiver<JobMsg>,
}

/// 窗口的全部可变状态。窗口过程里拿到指针后直接改，绘制时整份读。
pub struct WindowState {
    pub hwnd: HWND,
    pub scale: f32,
    /// 当前 DPI 下的一组字体。DPI 变了整组重建，旧的在 `Drop` 里删。
    pub fonts: Option<theme::Fonts>,
    /// 界面上正在编辑的值。所有点击立即改这里，保存时才落盘。
    pub settings: Settings,
    /// 上一次保存下来的快照，用来算「改了哪几项」与撤销。
    pub saved: Settings,
    pub path: PathBuf,
    pub runtime: spec::Runtime,
    pub pane: usize,
    pub query: String,
    pub search_focus: bool,
    pub scroll: i32,
    /// 离线词库小框自己的滚动偏移（与整页滚动独立）。
    pub lib_scroll: i32,
    /// 是否正在拖动离线词库小框的滚动条。
    pub lib_drag: bool,
    pub dark: bool,
    pub hover: Option<paint::Hit>,
    /// 正在录制热键的字段，以及它是不是全局热键。
    pub recording: Option<(Id, bool)>,
    pub toast: Option<(String, Instant)>,
    /// 后台任务（词库更新/导入、同步）。有值时界面底部显示它的最新进度。
    pub job: Option<Job>,
    /// 鼠标所在的行的 top，绘制 hover 背景用。`i32::MIN` 表示不在任何行上。
    pub cursor_row: AtomicI32,
    /// 正在拖动的滑块。
    pub dragging: Option<Id>,
    /// 展开中的下拉列表。
    pub select: Option<paint::SelectState>,
    /// 正在录规则条的输入框（模糊音「＋ 添加规则」）。`None` 表示没在输入。
    pub chip_edit: Option<ChipEdit>,
    /// 正在编辑的单行文本框（同步仓库、分支、令牌；或短语/插件草稿字段）。
    pub text_edit: Option<TextField>,
    /// 日期 / 农历插件或自定义短语的编辑草稿。
    pub draft: Option<spec::Draft>,
    /// 上一帧用的界面字族名。改「全局字体」时据此判断要不要重建 `fonts`。
    pub ui_family: String,
    /// 「统计」仪表盘选中的区间标签页（0..4）。
    pub dash_tab: usize,
}

/// 规则输入框的内容：改哪个字段、已经敲了什么。
#[derive(Clone, Debug)]
pub struct ChipEdit {
    pub id: Id,
    pub text: String,
}

impl ChipEdit {
    /// 校验 `a=b` 形式的规则：两侧都是 1~5 个拉丁字母，且不相等。
    /// 返回规范化后的小写规则，或一句说明为什么不收。
    fn parse(text: &str) -> std::result::Result<String, &'static str> {
        let trimmed = text.trim();
        let Some((a, b)) = trimmed.split_once('=') else {
            return Err("规则要写成 源=目标，例如 zh=z");
        };
        let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
        let ok =
            |s: &str| !s.is_empty() && s.len() <= 5 && s.bytes().all(|c| c.is_ascii_lowercase());
        if !ok(&a) || !ok(&b) {
            return Err("两侧只能是小写字母，长度 1–5");
        }
        if a == b {
            return Err("两侧不能相同");
        }
        Ok(format!("{a}={b}"))
    }
}

impl WindowState {
    /// 当前配色，主题色取配置里那一档。
    pub fn palette(&self) -> theme::Palette {
        let mut pal = if self.dark {
            theme::Palette::dark()
        } else {
            theme::Palette::light()
        };
        let a = &self.settings.appearance;
        let accent = if self.dark {
            a.dark.accent
        } else {
            a.light.accent
        };
        let rgb = theme::Rgb(accent.r, accent.g, accent.b);
        pal.accent = rgb;
        pal.accent_soft = rgb.mix(pal.card, if self.dark { 0.20 } else { 0.12 });
        pal.accent_hover = if self.dark {
            rgb.lighten(0.18)
        } else {
            rgb.darken(0.16)
        };
        pal
    }

    fn recompute_dark(&mut self) {
        self.dark = resolve_dark(&self.settings.appearance, self.runtime.system_dark);
    }

    /// 系统颜色改变时更新快照；手动指定主题仍以用户设置为准。
    fn refresh_system_theme(&mut self) -> bool {
        self.runtime.system_dark = theme::system_dark();
        let previous = self.dark;
        self.recompute_dark();
        previous != self.dark
    }

    /// 全局字体改了就把整组界面字体重建一遍。
    ///
    /// 只在字族名真的变了才动手：创建十来个 HFONT 不算贵，但也别每次点击都做。
    fn sync_ui_font(&mut self) {
        let want = {
            let name = self.settings.appearance.ui_family.trim();
            if name.is_empty() {
                crate::fonts::DEFAULT_FAMILY.to_string()
            } else {
                name.to_string()
            }
        };
        if self.ui_family != want {
            self.ui_family = want.clone();
            self.fonts = Some(theme::Fonts::new(self.scale, &want));
        }
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_TOAST, 2600, None);
        }
    }
}

fn resolve_dark(appearance: &srf_config::Appearance, system_dark: bool) -> bool {
    if appearance.follow_system_theme {
        system_dark
    } else {
        // 没有显式选择时按深色处理：和旧版「不跟随就固定深色」一致
        appearance.fixed_dark.unwrap_or(true)
    }
}

/// 已经开着的那份设置窗口。托盘点第二次时把它顶到前面，不再开第二个。
pub fn existing() -> Option<HWND> {
    unsafe {
        FindWindowW(CLASS_NAME, PCWSTR::null())
            .ok()
            .filter(|hwnd| !hwnd.is_invalid())
    }
}

/// 从任何进程打开设置：已经开着就顶到前面，否则拉起 `srf settings`。
pub fn open() {
    if let Some(hwnd) = existing() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    srf_client::spawn_detached(&srf_exe(), "settings");
}

/// 主程序的位置：安装目录优先，开发时退回当前进程。
fn srf_exe() -> PathBuf {
    let bin = Settings::root_dir().join("bin");
    for name in ["DLZ-SRF.exe", "srf.exe"] {
        let installed = bin.join(name);
        if installed.is_file() {
            return installed;
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("DLZ-SRF.exe"))
}

/// 打开设置窗口并阻塞到关闭。由 `srf settings` 调用。
pub fn show() -> Result<()> {
    unsafe {
        // 独立进程，可以随便改 DPI 意识。先声明再建窗，否则窗口坐标是逻辑像素，
        // 乘 1.75 会变成三倍大。
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(None)?;
        let cursor = LoadCursorW(None, IDC_ARROW)?;
        let big_icon = crate::icon::class_icon();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: cursor,
            hIcon: big_icon,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let path = Settings::default_path();
        let mut settings = Settings::load_or_create(&path).unwrap_or_default();
        settings.sanitize();
        let saved = settings.clone();

        let runtime = spec::Runtime {
            system_dark: theme::system_dark(),
            ..spec::Runtime::load(&settings)
        };

        let scale = GetDpiForSystem().max(96) as f32 / 96.0;
        let ui_family = {
            let name = settings.appearance.ui_family.trim();
            if name.is_empty() {
                crate::fonts::DEFAULT_FAMILY.to_string()
            } else {
                name.to_string()
            }
        };
        let mut state = WindowState {
            hwnd: HWND::default(),
            scale,
            fonts: None,
            settings,
            saved,
            path,
            runtime,
            // 默认打开「统计」页（导航顺序第 7 项：输入、外观、快捷键、词库、扩展、云输入、统计）
            pane: 6,
            query: String::new(),
            search_focus: false,
            scroll: 0,
            lib_scroll: 0,
            lib_drag: false,
            dark: false,
            hover: None,
            recording: None,
            toast: None,
            job: None,
            cursor_row: AtomicI32::new(i32::MIN),
            dragging: None,
            select: None,
            chip_edit: None,
            text_edit: None,
            draft: None,
            ui_family,
            dash_tab: 0,
        };
        state.recompute_dark();
        let state = Box::into_raw(Box::new(state));

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            CLASS_NAME,
            w!("DLZ-SRF 设置"),
            WINDOW_STYLE(
                WS_POPUP.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_SYSMENU.0,
            ),
            0,
            0,
            px(WINDOW_W, scale),
            px(WINDOW_H, scale),
            None,
            None,
            Some(instance.into()),
            Some(state as *const core::ffi::c_void),
        )?;
        if hwnd.0.is_null() {
            let _ = Box::from_raw(state);
            return Err(windows::core::Error::from_thread());
        }
        // 类图标管任务栏大图标；再补一次小图标（标题栏 / Alt-Tab）
        crate::icon::apply_window_icon(hwnd);

        center(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

fn x_of(lparam: LPARAM) -> i32 {
    (lparam.0 & 0xFFFF) as u16 as i16 as i32
}

fn y_of(lparam: LPARAM) -> i32 {
    ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32
}

fn px(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

unsafe fn state_of(hwnd: HWND) -> Option<&'static mut WindowState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    unsafe { ptr.as_mut() }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let cs = lparam.0 as *const CREATESTRUCTW;
                if !cs.is_null() {
                    let ptr = (*cs).lpCreateParams as *mut WindowState;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
                    if let Some(st) = ptr.as_mut() {
                        st.hwnd = hwnd;
                        st.scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                        st.fonts = Some(theme::Fonts::new(
                            st.scale,
                            &st.settings.appearance.ui_family,
                        ));
                        st.recompute_dark();
                        style_caption(hwnd, st.dark);
                        let _ = SetTimer(Some(hwnd), TIMER_SYSTEM_THEME, 1500, None);
                    }
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Some(st) = state_of(hwnd) {
                    paint::paint(hdc, st);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            // 双击标题栏、PrintWindow、任务栏预览都走这条。少了它截图只有一片空白。
            WM_PRINTCLIENT => {
                if let Some(st) = state_of(hwnd) {
                    paint::paint(windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _), st);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                if let Some(st) = state_of(hwnd) {
                    if st.refresh_system_theme() {
                        style_caption(hwnd, st.dark);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_TOAST {
                    if let Some(st) = state_of(hwnd) {
                        st.toast = None;
                        let _ = KillTimer(Some(hwnd), TIMER_TOAST);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                } else if wparam.0 == TIMER_JOB {
                    poll_job(hwnd);
                } else if wparam.0 == TIMER_SYSTEM_THEME {
                    if let Some(st) = state_of(hwnd)
                        && st.settings.appearance.follow_system_theme
                        && st.refresh_system_theme()
                    {
                        style_caption(hwnd, st.dark);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let mmi =
                    &mut *(lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::MINMAXINFO);
                let scale = state_of(hwnd).map(|s| s.scale).unwrap_or(1.0);
                mmi.ptMinTrackSize.x = px(paint::MIN_W, scale);
                mmi.ptMinTrackSize.y = px(paint::MIN_H, scale);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let Some(st) = state_of(hwnd) else {
                    return LRESULT(0);
                };
                let dpi = (wparam.0 & 0xFFFF) as u32;
                st.scale = dpi.max(96) as f32 / 96.0;
                st.select = None;
                st.fonts = Some(theme::Fonts::new(
                    st.scale,
                    &st.settings.appearance.ui_family,
                ));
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
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            }
            // 窗口尺寸一变，浮层记录的锚点就是旧的坐标了，直接收起。
            WM_SIZE => {
                if let Some(st) = state_of(hwnd) {
                    if st.select.take().is_some() {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let result = DefWindowProcW(hwnd, msg, wparam, lparam);
                // 边框缩放留给系统；客户区上半条换成「标题」以便拖动窗口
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
                if pt.y < px(paint::TITLE_H, st.scale) {
                    let layout = paint::Layout::build(st);
                    // 标题栏上的按钮与搜索框仍然算客户区，否则点不到
                    if layout.hit(pt).is_none() {
                        return LRESULT(
                            windows::Win32::UI::WindowsAndMessaging::HTCAPTION as isize,
                        );
                    }
                    return LRESULT(HTCLIENT as isize);
                }
                result
            }
            WM_MOUSEMOVE => {
                let Some(st) = state_of(hwnd) else {
                    return LRESULT(0);
                };
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);

                let pt = POINT {
                    x: x_of(lparam),
                    y: y_of(lparam),
                };
                let layout = paint::Layout::build(st);
                if let Some(id) = st.dragging {
                    set_slider(st, &layout, id, pt.x);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                if st.lib_drag {
                    if let Some(b) = layout.lib_box.as_ref() {
                        let next = lib_scroll_for_y(b, pt.y);
                        if next != st.lib_scroll {
                            st.lib_scroll = next;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    return LRESULT(0);
                }
                let hover = layout.hit(pt);
                let row = layout.row_top_at(pt).unwrap_or(i32::MIN);
                let row_changed = st.cursor_row.swap(row, Ordering::Relaxed) != row;
                if hover != st.hover || row_changed {
                    st.hover = hover;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            MSG_MOUSELEAVE => {
                if let Some(st) = state_of(hwnd) {
                    st.hover = None;
                    st.cursor_row.store(i32::MIN, Ordering::Relaxed);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(st) = state_of(hwnd) {
                    let was_dragging = st.dragging.take().is_some();
                    if was_dragging || st.lib_drag {
                        st.lib_drag = false;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let pt = POINT {
                    x: x_of(lparam),
                    y: y_of(lparam),
                };
                on_click(hwnd, pt);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let Some(st) = state_of(hwnd) else {
                    return LRESULT(0);
                };
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let layout = paint::Layout::build(st);
                // 列表展开时滚的是列表，不是页面。按整行对齐：
                // 一格滚轮走三行，行高对齐后上下边缘不会切出半行字。
                if let (Some(sel), Some(panel)) = (st.select.as_mut(), layout.select.as_ref()) {
                    let item_h = px(paint::SELECT_ITEM_H, st.scale).max(1);
                    let lines = delta / 120 * 3;
                    let raw = sel.scroll - lines * item_h;
                    let snapped = raw.div_euclid(item_h) * item_h;
                    let next = snapped.clamp(0, panel.max_scroll);
                    if next != sel.scroll {
                        sel.scroll = next;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                // 离线词库小框：滚轮在框上时滚的是小框自己，不带动整页
                if let Some(b) = layout.lib_box.as_ref() {
                    let mut sp = POINT {
                        x: x_of(lparam),
                        y: y_of(lparam),
                    };
                    let _ = ScreenToClient(hwnd, &mut sp);
                    let r = b.rect;
                    if sp.x >= r.left && sp.x < r.right && sp.y >= r.top && sp.y < r.bottom {
                        let lines = delta / 120 * 3;
                        let row_h = b.row_h.max(1);
                        let next = (st.lib_scroll - lines * row_h).clamp(0, b.max_scroll);
                        if next != st.lib_scroll {
                            st.lib_scroll = next;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return LRESULT(0);
                    }
                }
                let step = px(72.0, st.scale);
                let next = (st.scroll - delta * step / 120).clamp(0, layout.max_scroll);
                if next != st.scroll {
                    st.scroll = next;
                    // 页面一动，浮层锚定的控件就跑到别处去了，顺手收起
                    st.select = None;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                on_keydown(hwnd, wparam.0 as usize);
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(st) = state_of(hwnd) {
                    let code = wparam.0 as u32;
                    if let Some(field) = st.text_edit {
                        if code >= 0x20
                            && code != 0x7F
                            && let Some(ch) = char::from_u32(code)
                        {
                            let mut one = String::new();
                            one.push(ch);
                            match field {
                                TextField::Id(id) => append_text(st, id, &one),
                                TextField::Draft(f) => append_draft_text(st, f, &one),
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    } else if let Some(edit) = st.chip_edit.as_mut() {
                        // 规则只收小写字母与等号，敲大写按小写算，省得来回切输入法。
                        if code >= 0x20
                            && code != 0x7F
                            && let Some(ch) = char::from_u32(code)
                        {
                            let ch = ch.to_ascii_lowercase();
                            if (ch.is_ascii_lowercase() || ch == '=') && edit.text.len() < 12 {
                                edit.text.push(ch);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    } else if st.search_focus {
                        if code >= 0x20 && code != 0x7F {
                            if let Some(ch) = char::from_u32(code) {
                                if st.query.chars().count() < 40 {
                                    st.query.push(ch);
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            // ---- 端到端自检专用，只有 debug 构建有这几条 ----
            #[cfg(debug_assertions)]
            WM_TEST_SET => {
                if let Some(st) = state_of(hwnd) {
                    if let Some(&id) = Id::ALL.get(wparam.0) {
                        let value = match spec::get(&st.settings, id) {
                            Value::Bool(_) => Value::Bool(lparam.0 != 0),
                            Value::Int(_) => Value::Int(lparam.0 as i64),
                            Value::Index(_) => Value::Index(lparam.0 as usize),
                            Value::Text(t) => {
                                let _ = t;
                                spec::get(&st.settings, id)
                            }
                            Value::List(_) | Value::Hotkey(_) | Value::None => {
                                spec::get(&st.settings, id)
                            }
                        };
                        spec::set(&mut st.settings, id, value);
                        st.settings.sanitize();
                        st.recompute_dark();
                        st.sync_ui_font();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_SAVE => {
                if let Some(st) = state_of(hwnd) {
                    st.settings.sanitize();
                    if st.settings.save(&st.path).is_ok() {
                        st.saved = st.settings.clone();
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_GET => {
                let mut out = -1;
                if let Some(st) = state_of(hwnd) {
                    if let Some(&id) = Id::ALL.get(wparam.0) {
                        out = match spec::get(&st.settings, id) {
                            Value::Bool(v) => v as isize,
                            Value::Int(v) => v as isize,
                            Value::Index(v) => v as isize,
                            Value::List(v) => v.len() as isize,
                            Value::Text(t) => t.chars().count() as isize,
                            Value::Hotkey(h) => h.to_string().chars().count() as isize,
                            Value::None => -1,
                        };
                    }
                }
                LRESULT(out)
            }
            #[cfg(debug_assertions)]
            WM_TEST_PANE => {
                if let Some(st) = state_of(hwnd) {
                    if wparam.0 < paint::NAV_TITLES.len() {
                        st.pane = wparam.0;
                        st.scroll = 0;
                        st.lib_scroll = 0;
                        st.query.clear();
                        st.select = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_SELECT => {
                if let Some(st) = state_of(hwnd) {
                    if let Some(&id) = Id::ALL.get(wparam.0) {
                        let anchor = paint::Layout::build(st).part(paint::Hit::Select(id));
                        if let Some(anchor) = anchor {
                            toggle_select(hwnd, st, id, anchor);
                        }
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_HOVER => {
                // `wparam` = 客户区 x，`lparam` = 客户区 y：把 hover 钉到该点上。
                // 真鼠标一移开，`TrackMouseEvent` 就会补一个 leave 把 hover 清掉，
                // 截图核对悬停样式只能从这里进。
                if let Some(st) = state_of(hwnd) {
                    let pt = POINT {
                        x: wparam.0 as i32,
                        y: lparam.0 as i32,
                    };
                    st.hover = paint::Layout::build(st).hit(pt);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_CHIP => {
                if let Some(st) = state_of(hwnd) {
                    if let Some(&id) = Id::ALL.get(wparam.0) {
                        let text = if lparam.0 == 0 {
                            String::new()
                        } else {
                            // 调用方传的是 `String` 的引用，消息是同步的，用完就丢
                            let s = &*(lparam.0 as *const String);
                            s.clone()
                        };
                        st.chip_edit = Some(ChipEdit { id, text });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_FOCUS => {
                if let Some(st) = state_of(hwnd) {
                    if let Some(&id) = Id::ALL.get(wparam.0)
                        && matches!(
                            id,
                            Id::SyncApiBase
                                | Id::SyncRepo
                                | Id::SyncBranch
                                | Id::SyncToken
                                | Id::SyncDevice
                        )
                    {
                        st.text_edit = Some(TextField::Id(id));
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_DRAFT_ACTION => {
                if let Some(st) = state_of(hwnd) {
                    let action = match wparam.0 {
                        0 => Some(Action::AddPlugin),
                        1 => Some(Action::AddPhrase),
                        2 => Some(Action::SaveDraft),
                        3 => Some(Action::CancelDraft),
                        _ => None,
                    };
                    if let Some(action) = action {
                        run_action(st, action);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_FOCUS_DRAFT => {
                if let Some(st) = state_of(hwnd) {
                    let field = match wparam.0 {
                        0 => Some(spec::DraftField::PluginName),
                        1 => Some(spec::DraftField::PluginTriggers),
                        2 => Some(spec::DraftField::PluginTemplate),
                        3 => Some(spec::DraftField::PluginVars),
                        4 => Some(spec::DraftField::PhraseText),
                        5 => Some(spec::DraftField::PhraseCode),
                        6 => Some(spec::DraftField::PhraseWeight),
                        _ => None,
                    };
                    if let Some(f) = field {
                        st.text_edit = Some(TextField::Draft(f));
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            #[cfg(debug_assertions)]
            WM_TEST_SEARCH => {
                if let Some(st) = state_of(hwnd) {
                    // 指针在调用方栈上活着：消息是同步的，用完就丢
                    let query = &*(lparam.0 as *const &str);
                    st.query = (*query).to_string();
                    st.scroll = 0;
                    st.search_focus = true;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                request_close(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
                let _ = KillTimer(Some(hwnd), TIMER_TOAST);
                let _ = KillTimer(Some(hwnd), TIMER_JOB);
                let _ = KillTimer(Some(hwnd), TIMER_SYSTEM_THEME);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

// ---------------------------------------------------------------- 交互

/// 离线词库小框滚动条：按鼠标纵坐标算滚动偏移（让滑块中心跟着光标）。
fn lib_scroll_for_y(b: &paint::LibBoxLayout, y: i32) -> i32 {
    if b.max_scroll <= 0 {
        return 0;
    }
    let track_h = (b.scrollbar.bottom - b.scrollbar.top).max(1);
    let thumb_h = (b.thumb.bottom - b.thumb.top).max(0);
    let travel = (track_h - thumb_h).max(1);
    let pos = (y - b.scrollbar.top) as f32 - thumb_h as f32 * 0.5;
    let frac = (pos / travel as f32).clamp(0.0, 1.0);
    (frac * b.max_scroll as f32).round() as i32
}

/// 选择「高级效果 → 极致」前的二次确认。返回 `true` 表示用户确认继续。
fn confirm_advanced_effect(hwnd: HWND) -> bool {
    let text: Vec<u16> = spec::ADVANCED_EFFECT_CONFIRM
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let answer = unsafe {
        MessageBoxW(
            Some(hwnd),
            PCWSTR(text.as_ptr()),
            w!("DLZ-SRF"),
            MB_YESNO | MB_ICONWARNING,
        )
    };
    answer == windows::Win32::UI::WindowsAndMessaging::IDYES
}

unsafe fn on_click(hwnd: HWND, pt: POINT) {
    unsafe {
        let Some(st) = state_of(hwnd) else {
            return;
        };
        st.lib_drag = false;
        let layout = paint::Layout::build(st);
        let hit = layout.hit(pt);
        // 下拉展开时先判它：点列表外就是收起，不把这一下也算成点到了别的东西。
        if let Some(sel) = st.select.clone() {
            match hit {
                Some(paint::Hit::SelectItem(id, index)) if id == sel.id => {
                    spec::set(&mut st.settings, id, Value::Index(index));
                    st.settings.sanitize();
                    st.recompute_dark();
                    style_caption(hwnd, st.dark);
                    st.select = None;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return;
                }
                Some(paint::Hit::Select(id)) if id == sel.id => {
                    st.select = None;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return;
                }
                _ => {
                    st.select = None;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return;
                }
            }
        }
        // 点空白处收起搜索焦点
        if hit != Some(paint::Hit::Search) {
            st.search_focus = false;
        }
        // 文本框失去焦点时不用额外保存：每次输入都已经写进 st.settings 或草稿。
        // 设备名离开输入框就要校验并迁移统计记录，不能等到点保存才发现名字非法。
        if !matches!(
            hit,
            Some(paint::Hit::Text(_)) | Some(paint::Hit::DraftText(_))
        ) {
            let device_edit = matches!(st.text_edit, Some(TextField::Id(Id::SyncDevice)));
            st.text_edit = None;
            if device_edit {
                commit_device_name(st);
            }
        }
        // 规则输入框开着时点了别处：能解析就顺手收下，解析不了就当放弃。
        if let Some(editing) = st.chip_edit.as_ref().map(|e| e.id) {
            if hit != Some(paint::Hit::ChipAdd(editing)) {
                // 点别处也算「收下」：规则写错要说一句，不能悄悄吞掉
                commit_chip(st, false);
            }
        }
        let Some(hit) = hit else {
            let _ = InvalidateRect(Some(hwnd), None, true);
            return;
        };
        match hit {
            paint::Hit::Nav(index) => {
                if st.pane != index {
                    st.pane = index;
                    st.scroll = 0;
                    st.lib_scroll = 0;
                    st.query.clear();
                    st.chip_edit = None;
                }
            }
            paint::Hit::Minimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            paint::Hit::Maximize => {
                let _ = ShowWindow(
                    hwnd,
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            }
            paint::Hit::Close => {
                request_close(hwnd);
                return;
            }
            paint::Hit::ThemeToggle => {
                let next = !st.dark;
                st.settings.appearance.follow_system_theme = false;
                st.settings.appearance.fixed_dark = Some(next);
                st.recompute_dark();
                style_caption(hwnd, st.dark);
            }
            paint::Hit::Search => {
                st.search_focus = true;
            }
            paint::Hit::Switch(id) => toggle(st, id),
            paint::Hit::Seg(id, index) | paint::Hit::Swatch(id, index) => {
                if id == Id::AdvancedEffect
                    && index == spec::ADVANCED_EFFECT_ULTRA
                    && spec::get(&st.settings, id) != Value::Index(index)
                    && !confirm_advanced_effect(hwnd)
                {
                    return;
                }
                spec::set(&mut st.settings, id, Value::Index(index));
            }
            paint::Hit::Step(id, delta) => bump(st, id, delta),
            paint::Hit::Slider(id) => {
                st.dragging = Some(id);
                set_slider(st, &layout, id, pt.x);
            }
            paint::Hit::Select(id) => {
                if let Some(rect) = layout.part(hit) {
                    toggle_select(hwnd, st, id, rect);
                }
            }
            paint::Hit::Text(id) => {
                st.text_edit = Some(TextField::Id(id));
                st.chip_edit = None;
            }
            paint::Hit::DraftText(field) => {
                st.text_edit = Some(TextField::Draft(field));
                st.chip_edit = None;
                st.search_focus = false;
            }
            paint::Hit::DashTab(index) => {
                st.dash_tab = index.min(spec::DASH_TABS.len() - 1);
            }
            paint::Hit::DashShare => {
                let text = spec::dash_share_text(&st.runtime, st.dash_tab, &srf_stats::today());
                if crate::panel::copy_to_clipboard(&text) {
                    st.toast("统计摘要已复制到剪贴板");
                } else {
                    st.toast("复制失败：剪贴板暂时不可用");
                }
            }
            paint::Hit::PluginToggle(index) => toggle_plugin(st, index),
            paint::Hit::PluginEdit(index) => edit_plugin(st, index),
            paint::Hit::PluginRemove(index) => remove_plugin(hwnd, st, index),
            paint::Hit::PhraseEdit(index) => edit_phrase(st, index),
            paint::Hit::PhraseRemove(index) => remove_phrase(hwnd, st, index),
            paint::Hit::SelectItem(..) => {}
            paint::Hit::Hotkey(id) => {
                let global = spec::row_of(&st.settings, &st.runtime, id)
                    .map(|r| matches!(r.kind, Kind::Hotkey { global: true }))
                    .unwrap_or(false);
                st.recording = Some((id, global));
            }
            paint::Hit::Revert(id) => {
                spec::set(&mut st.settings, id, spec::get(&st.saved, id));
            }
            paint::Hit::Chip(id, index) => {
                if let Value::List(mut items) = spec::get(&st.settings, id) {
                    if index < items.len() {
                        items.remove(index);
                        spec::set(&mut st.settings, id, Value::List(items));
                    }
                }
            }
            paint::Hit::ChipAdd(id) => {
                let same = st.chip_edit.as_ref().is_some_and(|e| e.id == id);
                if !same {
                    st.chip_edit = Some(ChipEdit {
                        id,
                        text: String::new(),
                    });
                    st.search_focus = false;
                }
            }
            paint::Hit::LibToggle(index) => toggle_library(st, index),
            paint::Hit::LibUpdate(index) => update_library(hwnd, st, index),
            paint::Hit::LibExport(index) => export_library(st, index),
            paint::Hit::LibRemove(index) => remove_library(st, index),
            paint::Hit::LibBoxScrollbar => {
                if let Some(b) = layout.lib_box.as_ref() {
                    st.lib_drag = true;
                    let next = lib_scroll_for_y(b, pt.y);
                    if next != st.lib_scroll {
                        st.lib_scroll = next;
                    }
                }
            }
            paint::Hit::Action(action) => run_action(st, action),
            paint::Hit::Save => save(hwnd, st),
            paint::Hit::Cancel => {
                request_close(hwnd);
                return;
            }
            paint::Hit::ResetAll => {
                let defaults = Settings::default();
                for id in Id::ALL {
                    spec::set(&mut st.settings, id, spec::get(&defaults, id));
                }
                st.settings.sanitize();
                st.recompute_dark();
                st.toast("已恢复默认值，保存后生效");
            }
            paint::Hit::Scrollbar => {
                let track = layout.scrollbar;
                let h = (track.bottom - track.top).max(1);
                let frac = ((pt.y - track.top) as f32 / h as f32).clamp(0.0, 1.0);
                st.scroll = (frac * layout.max_scroll as f32) as i32;
            }
        }
        // 任何点击都可能改变配色（主题、主题色）与布局（级联禁用）
        let old_dark = st.dark;
        st.recompute_dark();
        if st.dark != old_dark {
            style_caption(hwnd, st.dark);
        }
        // 「全局字体」换了要立刻重建设置窗自己的字体，所见即所得
        st.sync_ui_font();
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn toggle(st: &mut WindowState, id: Id) {
    if let Value::Bool(on) = spec::get(&st.settings, id) {
        spec::set(&mut st.settings, id, Value::Bool(!on));
        st.settings.sanitize();
    }
}

/// 收下规则输入框里的内容。`quiet` 为真时（点了别处、点保存）解析失败就直接放弃；
/// 为假（按了回车）则保留输入框并把原因告诉用户。
fn commit_chip(st: &mut WindowState, quiet: bool) {
    let Some(edit) = st.chip_edit.clone() else {
        return;
    };
    if edit.text.trim().is_empty() {
        st.chip_edit = None;
        return;
    }
    match ChipEdit::parse(&edit.text) {
        Ok(rule) => {
            if let Value::List(mut items) = spec::get(&st.settings, edit.id) {
                if items.iter().any(|x| x.eq_ignore_ascii_case(&rule)) {
                    st.toast("这条规则已经有了");
                } else {
                    items.push(rule);
                    spec::set(&mut st.settings, edit.id, Value::List(items));
                }
            }
            st.chip_edit = None;
        }
        Err(_) if quiet => st.chip_edit = None,
        Err(msg) => st.toast(msg),
    }
}

fn bump(st: &mut WindowState, id: Id, delta: i32) {
    let Some(row) = spec::row_of(&st.settings, &st.runtime, id) else {
        return;
    };
    let (min, max, step) = match row.kind {
        Kind::Spin { min, max, step, .. } => (min, max, step),
        _ => return,
    };
    let Value::Int(current) = spec::get(&st.settings, id) else {
        return;
    };
    let next = (current + delta as i64 * step.max(1)).clamp(min, max);
    if next != current {
        spec::set(&mut st.settings, id, Value::Int(next));
    }
}

fn set_slider(st: &mut WindowState, layout: &paint::Layout, id: Id, x: i32) {
    let Some(track) = layout.part(paint::Hit::Slider(id)) else {
        return;
    };
    let Some(row) = spec::row_of(&st.settings, &st.runtime, id) else {
        return;
    };
    let Kind::Slider { min, max, step, .. } = row.kind else {
        return;
    };
    let inset = px(8.0, st.scale);
    let x0 = track.left + inset;
    let x1 = track.right - inset;
    if x1 <= x0 {
        return;
    }
    let frac = ((x - x0) as f32 / (x1 - x0) as f32).clamp(0.0, 1.0);
    let span = (max - min).max(1) as f32;
    let raw = min as f32 + frac * span;
    let stepped = min + (((raw - min as f32) / step.max(1) as f32).round() as i64) * step.max(1);
    spec::set(&mut st.settings, id, Value::Int(stepped.clamp(min, max)));
}

/// 展开 / 收起下拉列表。
///
/// 不再用 `TrackPopupMenu`：系统菜单只能画统一字形，而「候选字体」这个下拉最有用
/// 的地方就是每一项用它自己的字体显示，好让人一眼看出选的是哪款字。
unsafe fn toggle_select(hwnd: HWND, st: &mut WindowState, id: Id, anchor: RECT) {
    if st.select.as_ref().is_some_and(|s| s.id == id) {
        st.select = None;
    } else {
        // 展开时把当前值滚到可见的第一行附近，别让人一开列表还得自己找
        let current = match spec::get(&st.settings, id) {
            Value::Index(i) => i,
            _ => 0,
        };
        let item_h = px(paint::SELECT_ITEM_H, st.scale);
        let visible = paint::SELECT_MAX_VISIBLE;
        let scroll = (current + 1).saturating_sub(visible).clamp(0, current) as i32 * item_h;
        st.select = Some(paint::SelectState { id, anchor, scroll });
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn on_keydown(hwnd: HWND, vk: usize) {
    unsafe {
        let Some(st) = state_of(hwnd) else {
            return;
        };
        let vk = vk as u16 & 0xFF;

        // 文本框编辑：回车/Esc/失焦前只收可见字符，退格删字，Ctrl+V 粘贴。
        if let Some(field) = st.text_edit {
            match vk {
                0x1B | 0x0D | 0x09 => {
                    st.text_edit = None;
                    if field == TextField::Id(Id::SyncDevice) {
                        commit_device_name(st);
                    }
                }
                0x08 => match field {
                    TextField::Id(id) => {
                        if let Value::Text(mut t) = spec::get(&st.settings, id) {
                            t.pop();
                            spec::set(&mut st.settings, id, Value::Text(t));
                        }
                    }
                    TextField::Draft(f) => pop_draft_char(st, f),
                },
                0x56 if key_down(0x11) => {
                    if let Some(text) = clipboard_text() {
                        match field {
                            TextField::Id(id) => append_text(st, id, text.trim()),
                            TextField::Draft(f) => append_draft_text(st, f, text.trim()),
                        }
                    }
                }
                _ => {}
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }

        // 规则输入框开着时先归它：回车收下，Esc 放弃，退格删字。
        // 其余按键吞掉，别让搜索、热键录制在背后跟着动。
        if st.chip_edit.is_some() {
            match vk {
                0x1B => st.chip_edit = None,
                0x0D => commit_chip(st, false),
                0x08 => {
                    if let Some(edit) = st.chip_edit.as_mut() {
                        edit.text.pop();
                    }
                }
                _ => {}
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }

        // 录制热键时吞掉所有按键
        if let Some((id, global)) = st.recording {
            // 当前按住的修饰键（以消息到达时的键盘状态为准）。
            let mut held = Modifiers::NONE;
            if key_down(0x11) {
                held |= Modifiers::CONTROL;
            }
            if key_down(0x12) {
                held |= Modifiers::ALT;
            }
            if vk != 0x10 && key_down(0x10) {
                held |= Modifiers::SHIFT;
            }
            if key_down(0x5B) || key_down(0x5C) {
                held |= Modifiers::WIN;
            }
            match record_action(vk, global, held) {
                RecordAction::Ignore => return,
                RecordAction::Cancel => {
                    st.recording = None;
                }
                RecordAction::Disable => {
                    spec::set(&mut st.settings, id, Value::Hotkey(Hotkey::disabled()));
                    st.recording = None;
                }
                RecordAction::Set(hotkey) => {
                    spec::set(&mut st.settings, id, Value::Hotkey(hotkey));
                    st.recording = None;
                }
                RecordAction::Rejected => {
                    st.recording = None;
                    st.toast("全局热键需要带 Ctrl / Alt / Shift / Win");
                }
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }

        match vk {
            0x1B => {
                if st.select.take().is_some() {
                    // Esc 先收列表，再收搜索框，最后才关窗
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else if st.search_focus || !st.query.is_empty() {
                    st.search_focus = false;
                    st.query.clear();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    request_close(hwnd);
                }
            }
            // 列表展开时上下键直接换选中项，并把它滚进可视范围
            0x26 | 0x28 if st.select.is_some() => {
                let Some(sel) = st.select.as_mut() else {
                    return;
                };
                let id = sel.id;
                let total = spec::row_of(&st.settings, &st.runtime, id)
                    .map(|r| match r.kind {
                        Kind::Select(o) => o.len(),
                        _ => 0,
                    })
                    .unwrap_or(0);
                if total == 0 {
                    return;
                }
                let current = match spec::get(&st.settings, id) {
                    Value::Index(i) => i,
                    _ => 0,
                };
                let next = if vk == 0x26 {
                    current.saturating_sub(1)
                } else {
                    (current + 1).min(total - 1)
                };
                spec::set(&mut st.settings, id, Value::Index(next));
                st.settings.sanitize();
                // 让选中项留在可视窗口里
                let item_h = px(paint::SELECT_ITEM_H, st.scale);
                let visible = paint::SELECT_MAX_VISIBLE as i32;
                let top = next as i32 * item_h;
                if top < sel.scroll {
                    sel.scroll = top;
                } else if top + item_h > sel.scroll + visible * item_h {
                    sel.scroll = top + item_h - visible * item_h;
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            0x0D | 0x09 if st.select.is_some() => {
                st.select = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            // Ctrl+F：跳到搜索
            0x46 if key_down(0x11) => {
                st.search_focus = true;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            // Ctrl+S：保存
            0x53 if key_down(0x11) => save(hwnd, st),
            0x08 => {
                if st.search_focus && st.query.pop().is_some() {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            0x21 | 0x22 => {
                let layout = paint::Layout::build(st);
                let page =
                    (layout.content.bottom - layout.content.top - px(60.0, st.scale)).max(80);
                let dir = if vk == 0x21 { -1 } else { 1 };
                st.scroll = (st.scroll + dir * page).clamp(0, layout.max_scroll);
                st.select = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            0x24 | 0x23 => {
                let layout = paint::Layout::build(st);
                st.scroll = if vk == 0x24 { 0 } else { layout.max_scroll };
                st.select = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            // Ctrl+V：往搜索框里粘中文
            0x56 if key_down(0x11) && st.search_focus => {
                if let Some(text) = clipboard_text() {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        st.query = trimmed.chars().take(40).collect();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            _ => {}
        }
    }
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

/// 录制热键时按下一个键的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
enum RecordAction {
    /// 只按了修饰键（或带修饰键的 Shift），继续等主键。
    Ignore,
    /// Esc 放弃录制，保留原绑定。
    Cancel,
    /// Backspace 清空绑定即停用。
    Disable,
    Set(Hotkey),
    /// 全局热键不接受裸字母数字等。
    Rejected,
}

/// 把录制时按下的键换算成一条绑定：Esc 取消、Backspace 停用、单按 Shift 允许
/// 录成「Shift 单击」（仅内置键位；全局热键不行，会吞掉正常打字）。
fn record_action(vk: u16, global: bool, held: Modifiers) -> RecordAction {
    match vk {
        0x1B => RecordAction::Cancel,
        0x08 => RecordAction::Disable,
        0x10 => {
            let non_shift = held.0 & (Modifiers::CONTROL.0 | Modifiers::ALT.0 | Modifiers::WIN.0);
            if !global && non_shift == 0 {
                RecordAction::Set(Hotkey {
                    modifiers: Modifiers::NONE,
                    key: Vk(0x10),
                })
            } else {
                RecordAction::Ignore
            }
        }
        0x11 | 0x12 | 0x5B | 0x5C => RecordAction::Ignore,
        _ => {
            let hotkey = Hotkey {
                modifiers: held,
                key: Vk(vk),
            };
            if global && !hotkey.is_plausible_global() {
                RecordAction::Rejected
            } else {
                RecordAction::Set(hotkey)
            }
        }
    }
}

/// 单行文本框的长度上限：令牌比仓库名/分支名长；设备名与校验规则一致取 32。
fn text_limit(id: Id) -> usize {
    match id {
        Id::SyncToken => 300,
        Id::SyncApiBase => 200,
        Id::SyncDevice => 32,
        _ => 120,
    }
}

/// 往文本框末尾追加字符：仓库名、分支名、令牌只收可见 ASCII；
/// 设备名允许中文、空格等键盘能敲出来的字符（上限 32 由 `text_limit` 控制）。
fn append_text(st: &mut WindowState, id: Id, s: &str) {
    let Value::Text(mut cur) = spec::get(&st.settings, id) else {
        return;
    };
    for ch in s.chars() {
        if ch < ' ' || ch == '\x7f' {
            continue;
        }
        if id != Id::SyncDevice && !ch.is_ascii_graphic() {
            continue;
        }
        if cur.chars().count() >= text_limit(id) {
            break;
        }
        cur.push(ch);
    }
    spec::set(&mut st.settings, id, Value::Text(cur));
}

/// 往草稿字段末尾追加字符。编码/权重只收可见 ASCII，其余字段允许中文与空格。
fn append_draft_text(st: &mut WindowState, field: spec::DraftField, s: &str) {
    let Some(draft) = st.draft.as_mut() else {
        return;
    };
    let mut cur = draft.value(field);
    let limit = field.limit();
    for ch in s.chars() {
        if ch < ' ' || ch == '\x7f' {
            continue;
        }
        if field.ascii_only() && !ch.is_ascii_graphic() {
            continue;
        }
        if cur.chars().count() >= limit {
            break;
        }
        cur.push(ch);
    }
    draft.set_value(field, cur);
}

/// 草稿字段退格删一个字。
fn pop_draft_char(st: &mut WindowState, field: spec::DraftField) {
    let Some(draft) = st.draft.as_mut() else {
        return;
    };
    let mut cur = draft.value(field);
    cur.pop();
    draft.set_value(field, cur);
}

unsafe fn clipboard_text() -> Option<String> {
    unsafe {
        const GMEM_LOCK: u32 = 0x0002;
        let _ = GMEM_LOCK;
        OpenClipboard(None).ok()?;
        let handle = GetClipboardData(CF_UNICODETEXT.0 as u32).ok();
        let text = handle.and_then(|h| {
            let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(h.0));
            if ptr.is_null() {
                return None;
            }
            let wide = ptr as *const u16;
            let mut len = 0usize;
            while *wide.add(len) != 0 && len < 4096 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(wide, len);
            let out = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(h.0));
            Some(out)
        });
        let _ = CloseClipboard();
        text
    }
}

fn run_action(st: &mut WindowState, action: Action) {
    match action {
        Action::ResetCandidateColor => st.settings.appearance.candidate_color = None,
        Action::EditCandidateColor => {
            let a = &st.settings.appearance;
            let color = a
                .candidate_color
                .or(a.theme(st.dark).foreground)
                .unwrap_or(srf_config::Color::rgb(128, 128, 128));
            open_draft(st, spec::Draft::Color(color.to_string()));
        }
        Action::PickCandidateColor => {
            use windows::Win32::UI::Controls::Dialogs::{
                CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
            };
            let a = &st.settings.appearance;
            let color = a
                .candidate_color
                .or(a.theme(st.dark).foreground)
                .unwrap_or(srf_config::Color::rgb(128, 128, 128));
            let mut custom = [windows::Win32::Foundation::COLORREF(0); 16];
            let mut dialog = CHOOSECOLORW {
                lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: st.hwnd,
                rgbResult: crate::candidate_window::colorref(color),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_FULLOPEN | CC_RGBINIT,
                ..Default::default()
            };
            if unsafe { ChooseColorW(&mut dialog) }.as_bool() {
                let c = dialog.rgbResult.0;
                st.settings.appearance.candidate_color = Some(srf_config::Color::rgb(
                    c as u8,
                    (c >> 8) as u8,
                    (c >> 16) as u8,
                ));
            }
        }
        Action::OpenDictDir => open_path(&st.runtime.dict_dir),
        Action::OpenUserDir => open_path(&st.runtime.user_dir),
        Action::OpenConfig => open_path(&st.path),
        Action::OpenStats => open_path(&st.runtime.stats_path),
        Action::OpenGitHub => open_path(std::path::Path::new(spec::GITHUB_URL)),
        Action::PickConfigDir => pick_config_dir(st),
        Action::PickDictDir => pick_dict_dir(st),
        Action::PickUserDir => pick_user_dir(st),
        Action::RestartEngine => {
            let ok = srf_ipc::shm::request_shutdown();
            st.toast(if ok {
                "已通知引擎退出，下一次按键会自动重启"
            } else {
                "引擎当前没在运行，不需要重启"
            });
        }
        Action::ResetFuzzy => {
            let defaults = Settings::default().engine.fuzzy;
            spec::set(&mut st.settings, Id::Fuzzy, Value::List(defaults));
        }
        Action::ResetCorrection => {
            let defaults = Settings::default().engine.correction;
            spec::set(&mut st.settings, Id::Correction, Value::List(defaults));
        }
        Action::ImportDict => import_dict(st.hwnd, st),
        Action::ImportDictFolder => import_dict_folder(st.hwnd, st),
        Action::UpdateRimeIce => update_rime_ice(st.hwnd, st),
        Action::SyncNow => sync_now(st.hwnd, st),
        Action::SyncLogout => sync_logout(st),
        Action::AddPlugin => open_draft(st, spec::Draft::Plugin(spec::PluginDraft::new_custom())),
        Action::AddPhrase => open_draft(st, spec::Draft::Phrase(spec::PhraseDraft::new_custom())),
        Action::SaveDraft => save_draft(st),
        Action::CancelDraft => {
            st.draft = None;
            st.text_edit = None;
            st.toast("已放弃这次编辑");
        }
        Action::EditPluginFile => {
            let _ = srf_engine::date::load(&st.runtime.user_dir);
            open_path(&srf_engine::date::path_in(&st.runtime.user_dir));
        }
        Action::EditPhrasesFile => match srf_engine::phrase::ensure_file(&st.runtime.user_dir) {
            Ok(path) => open_path(&path),
            Err(err) => st.toast(format!("创建短语文件失败：{err}")),
        },
    }
}

fn open_draft(st: &mut WindowState, draft: spec::Draft) {
    st.draft = Some(draft);
    st.text_edit = None;
    st.chip_edit = None;
    st.search_focus = false;
    st.scroll = 0;
}

fn toggle_plugin(st: &mut WindowState, index: usize) {
    let Some(p) = st.runtime.date_plugins.get(index).cloned() else {
        return;
    };
    match srf_engine::date::set_enabled(&st.runtime.user_dir, &p.id, !p.enabled) {
        Ok(()) => {
            let restarted = srf_ipc::shm::request_shutdown();
            refresh_runtime(st);
            st.toast(format!(
                "{}插件「{}」，{}",
                if p.enabled { "已禁用" } else { "已启用" },
                p.name,
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(err),
    }
}

fn edit_plugin(st: &mut WindowState, index: usize) {
    let Some(p) = st.runtime.date_plugins.get(index).cloned() else {
        return;
    };
    open_draft(st, spec::Draft::Plugin(spec::PluginDraft::from_plugin(&p)));
}

fn remove_plugin(hwnd: HWND, st: &mut WindowState, index: usize) {
    let Some(p) = st.runtime.date_plugins.get(index).cloned() else {
        return;
    };
    let text: Vec<u16> = format!(
        "确定删除日期插件「{}」？\n触发：{}",
        p.name,
        p.triggers.join(", ")
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect();
    let answer = unsafe { MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("DLZ-SRF"), MB_YESNO) };
    if answer != windows::Win32::UI::WindowsAndMessaging::IDYES {
        return;
    }
    match srf_engine::date::remove(&st.runtime.user_dir, &p.id) {
        Ok(removed) => {
            let restarted = srf_ipc::shm::request_shutdown();
            if st
                .draft
                .as_ref()
                .is_some_and(|d| matches!(d, spec::Draft::Plugin(pd) if pd.original_id.as_deref() == Some(removed.id.as_str())))
            {
                st.draft = None;
                st.text_edit = None;
            }
            refresh_runtime(st);
            st.toast(format!(
                "已删除插件「{}」，{}",
                removed.name,
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(err),
    }
}

fn edit_phrase(st: &mut WindowState, index: usize) {
    let Some(p) = st.runtime.phrases.get(index).cloned() else {
        return;
    };
    open_draft(st, spec::Draft::Phrase(spec::PhraseDraft::from_phrase(&p)));
}

fn remove_phrase(hwnd: HWND, st: &mut WindowState, index: usize) {
    let Some(p) = st.runtime.phrases.get(index).cloned() else {
        return;
    };
    let text: Vec<u16> = format!("确定删除自定义短语？\n{}（编码 {}）", p.text, p.code)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let answer = unsafe { MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("DLZ-SRF"), MB_YESNO) };
    if answer != windows::Win32::UI::WindowsAndMessaging::IDYES {
        return;
    }
    match srf_engine::phrase::remove_exact(&st.runtime.user_dir, &p.text, &p.code) {
        Ok(()) => {
            let restarted = srf_ipc::shm::request_shutdown();
            if st.draft.as_ref().is_some_and(|d| matches!(d, spec::Draft::Phrase(pd) if pd.original.as_ref() == Some(&(p.text.clone(), p.code.clone()))))
            {
                st.draft = None;
                st.text_edit = None;
            }
            refresh_runtime(st);
            st.toast(format!(
                "已删除短语「{}」，{}",
                p.text,
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(err),
    }
}

fn save_draft(st: &mut WindowState) {
    st.text_edit = None;
    let Some(draft) = st.draft.clone() else {
        return;
    };
    let user_dir = st.runtime.user_dir.clone();
    let result: std::result::Result<String, String> = match draft {
        spec::Draft::Color(raw) => {
            match raw.parse::<srf_config::Color>() {
                Ok(c) => {
                    st.settings.appearance.candidate_color = Some(c);
                    st.draft = None;
                    st.toast(format!("候选颜色已设为 {c}"));
                }
                Err(err) => st.toast(err),
            }
            return;
        }
        spec::Draft::Plugin(p) => {
            let triggers = p.split_triggers();
            let template = p.template.trim().to_string();
            if template.is_empty() {
                Err("插件模板不能为空".into())
            } else if triggers.is_empty() {
                Err("至少填一个触发串，例如 riqi".into())
            } else {
                let name = p.name.trim();
                let plugin = srf_engine::date::DatePlugin {
                    id: p.original_id.clone().unwrap_or_default(),
                    name: if name.is_empty() {
                        "自定义插件".into()
                    } else {
                        name.to_string()
                    },
                    enabled: p.enabled,
                    triggers,
                    template,
                    vars: match p.parse_vars() {
                        Ok(v) => v,
                        Err(err) => {
                            st.toast(err);
                            return;
                        }
                    },
                };
                match &p.original_id {
                    Some(id) => srf_engine::date::update(&user_dir, id, plugin)
                        .map(|()| format!("已更新插件「{id}」")),
                    None => srf_engine::date::add(&user_dir, plugin)
                        .map(|id| format!("已新增插件「{id}」")),
                }
            }
        }
        spec::Draft::Phrase(p) => {
            let text = p.text.trim();
            let code = p.code.trim();
            if text.is_empty() || code.is_empty() {
                Err("短语文本与编码都不能为空".into())
            } else {
                let weight = if p.weight.trim().is_empty() {
                    Ok(1.0)
                } else {
                    p.weight
                        .trim()
                        .parse::<f32>()
                        .map_err(|_| "权重要填数字".to_string())
                };
                match weight {
                    Ok(weight) if weight.is_finite() => match &p.original {
                        Some((old_text, old_code)) => srf_engine::phrase::replace(
                            &user_dir, old_text, old_code, text, code, weight,
                        )
                        .map(|()| format!("已更新短语「{text}」")),
                        None => srf_engine::phrase::add(&user_dir, text, code, weight)
                            .map(|()| format!("已新增短语「{text}」")),
                    },
                    Ok(_) => Err("权重要填有限数字".into()),
                    Err(err) => Err(err),
                }
            }
        }
    };
    match result {
        Ok(msg) => {
            let restarted = srf_ipc::shm::request_shutdown();
            st.draft = None;
            refresh_runtime(st);
            st.toast(format!(
                "{msg}，{}",
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(err),
    }
}

/// 把输入框里新填的令牌加密存到本机，然后清空内存字段。
/// 返回 `Err` 时还没有改动配置，调用方直接提示并中止。
/// 提交「设备名称」编辑：校验新名字，把 `stats.json` 里旧设备名下的记录迁到新名下
/// （每天取较大值合并，不产生重复设备），再把配置里的名字规范成校验后的结果。
/// 校验失败或统计文件来自更高版本时退回已保存的名字并说明原因。
fn commit_device_name(st: &mut WindowState) -> bool {
    let raw = st.settings.sync.device.clone();
    let saved = st.saved.sync.device.clone();
    if raw == saved {
        return false;
    }
    let old = srf_config::validate_device_name(&saved)
        .unwrap_or_else(|_| srf_config::default_device_name());
    let new = match srf_config::validate_device_name(&raw) {
        Ok(name) => name,
        Err(err) => {
            st.settings.sync.device = saved;
            st.toast(err);
            return false;
        }
    };
    if new == old {
        st.settings.sync.device = new;
        return true;
    }
    let usage_path = srf_stats::usage_path_in(&st.runtime.user_dir);
    let stats_path = srf_stats::path_in(&st.runtime.user_dir);
    let store = srf_stats::Store::load(&stats_path);
    let mut usage = match srf_stats::Usage::load(&usage_path) {
        Ok(usage) if usage.is_empty() && !store.is_empty() && !usage_path.exists() => {
            // 旧版只有 stats.tsv：先按旧设备名建出记录，再一起迁到新名字
            srf_stats::Usage::from_store(&store, &old)
        }
        Ok(usage) => usage,
        Err(err) => {
            // 更高版本或损坏的统计文件保持原样，不拿旧数据覆盖
            st.settings.sync.device = saved;
            st.toast(err);
            return false;
        }
    };
    let renamed = usage.rename_device(&old, &new);
    if renamed && let Err(err) = usage.save(&usage_path) {
        st.settings.sync.device = saved;
        st.toast(format!("迁移统计设备名失败：{err}"));
        return false;
    }
    st.settings.sync.device = new;
    refresh_runtime(st);
    true
}

fn consume_pending_token(st: &mut WindowState) -> std::result::Result<(), String> {
    let pending = st.settings.sync.token.trim().to_string();
    if pending.is_empty() {
        return Ok(());
    }
    srf_sync::token::save_token(&st.path, &pending).map_err(|e| e.to_string())?;
    st.settings.sync.token.clear();
    Ok(())
}

/// 设置窗「立即同步」：先保存当前表单与令牌，再在后台跑一次同步；拉取到变化时
/// 重读配置文件并让引擎退出重载。整个网络往返在工作线程里跑，界面保持能响应。
fn sync_now(hwnd: HWND, st: &mut WindowState) {
    if !ensure_idle(st) {
        return;
    }
    st.text_edit = None;
    commit_chip(st, true);
    commit_device_name(st);
    st.settings.sanitize();
    if let Err(err) = consume_pending_token(st) {
        st.toast(format!("保存访问令牌失败：{err}"));
        return;
    }
    if let Err(err) = srf_sync::validate_repo(&st.settings.sync.repo) {
        st.toast(err.to_string());
        return;
    }
    if let Err(err) = srf_sync::validate_branch(&st.settings.sync.branch) {
        st.toast(err.to_string());
        return;
    }
    if let Err(err) = srf_sync::resolved_api_base(&st.settings.sync) {
        st.toast(err.to_string());
        return;
    }
    if let Err(err) = st.settings.save(&st.path) {
        st.toast(format!("保存配置失败：{err}"));
        return;
    }
    st.saved = st.settings.clone();
    let provider_name = st.settings.sync.provider.label();
    let path = st.path.clone();
    let user_dir = st.runtime.user_dir.clone();
    let sync_cfg = st.settings.sync.clone();
    start_job(
        hwnd,
        st,
        format!("正在同步 {provider_name} 仓库…"),
        move |_tx| {
            // 先停引擎并等它退出（退出前会保存学习记录与统计），再同步，
            // 这样合并后的文件不会被旧引擎退出时盖回去；下一次打字 TIP 会拉起新引擎。
            let _stopped =
                srf_ipc::shm::request_shutdown_and_wait(std::time::Duration::from_secs(8));
            JobOutcome::Sync(srf_sync::sync(&path, &user_dir, &sync_cfg))
        },
    );
}

fn sync_logout(st: &mut WindowState) {
    match srf_sync::token::clear_token(&st.path) {
        Ok(()) => {
            st.settings.sync.token.clear();
            let provider_name = st.settings.sync.provider.label();
            refresh_runtime(st);
            st.toast(format!(
                "已删除本机保存的访问令牌；{provider_name} 仓库里的数据不受影响"
            ));
        }
        Err(err) => st.toast(format!("删除访问令牌失败：{err}")),
    }
}

/// 重新从磁盘算一遍运行信息（词库大小、已导入词库清单等）。
fn refresh_runtime(st: &mut WindowState) {
    st.runtime = spec::Runtime {
        system_dark: st.runtime.system_dark,
        ..spec::Runtime::load(&st.settings)
    };
}

/// 选文件 → 解析 → 保存为独立词库 → 让引擎退出重读。
///
/// 解析和落盘都在引擎库里（CLI 的 `srf dict import-scel` 走同一份代码），
/// 这里只负责选文件、报告结果。
fn import_dict(hwnd: HWND, st: &mut WindowState) {
    if !ensure_idle(st) {
        return;
    }
    let Some(path) = pick_dict_file(hwnd) else {
        return;
    };
    let path = PathBuf::from(path);
    let table = table_for(&st.settings);
    let user_dir = st.runtime.user_dir.clone();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("词库")
        .to_string();
    start_job(hwnd, st, format!("正在导入 {name}…"), move |_tx| {
        let result = srf_engine::libraries::import_file(&user_dir, &table, &path)
            .map(|(meta, _report)| meta);
        let restarted =
            result.as_ref().is_ok_and(|m| m.enabled) && srf_ipc::shm::request_shutdown();
        JobOutcome::ImportDict {
            path,
            result,
            restarted,
        }
    });
}

/// 选文件夹 → 递归收集词库文件逐个导入 → 让引擎退出重读。
///
/// 单个文件失败不影响其余文件；结果用一条提示汇总，失败详情写进日志。
fn import_dict_folder(hwnd: HWND, st: &mut WindowState) {
    if !ensure_idle(st) {
        return;
    }
    let Some(dir) = pick_folder(hwnd, "选择要批量导入的词库文件夹") else {
        return;
    };
    let table = table_for(&st.settings);
    let user_dir = st.runtime.user_dir.clone();
    let folder = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("文件夹")
        .to_string();
    start_job(
        hwnd,
        st,
        format!("正在批量导入「{folder}」…"),
        move |_tx| {
            let result = srf_engine::libraries::import_folder(&user_dir, &table, &dir);
            let restarted = result
                .as_ref()
                .is_ok_and(|b| b.imported.iter().any(|m| m.enabled))
                && srf_ipc::shm::request_shutdown();
            JobOutcome::ImportFolder {
                folder,
                result,
                restarted,
            }
        },
    );
}

fn library_at(st: &WindowState, index: usize) -> Option<srf_engine::libraries::LibraryMeta> {
    st.runtime.libraries.get(index).cloned()
}

fn toggle_library(st: &mut WindowState, index: usize) {
    if !ensure_idle(st) {
        return;
    }
    let Some(lib) = library_at(st, index) else {
        return;
    };
    match srf_engine::libraries::set_enabled(&st.runtime.user_dir, &lib.id, !lib.enabled) {
        Ok(meta) => {
            let restarted = srf_ipc::shm::request_shutdown();
            st.toast(format!(
                "{}词库「{}」，{}",
                if meta.enabled {
                    "已启用"
                } else {
                    "已禁用"
                },
                meta.name,
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
            refresh_runtime(st);
        }
        Err(err) => st.toast(err),
    }
}

fn remove_library(st: &mut WindowState, index: usize) {
    if !ensure_idle(st) {
        return;
    }
    let Some(lib) = library_at(st, index) else {
        return;
    };
    let text: Vec<u16> = format!("确定删除词库「{}」？\n{}", lib.name, lib.detail())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let answer = unsafe {
        MessageBoxW(
            Some(st.hwnd),
            PCWSTR(text.as_ptr()),
            w!("DLZ-SRF"),
            MB_YESNO,
        )
    };
    if answer != windows::Win32::UI::WindowsAndMessaging::IDYES {
        return;
    }
    match srf_engine::libraries::remove(&st.runtime.user_dir, &lib.id) {
        Ok(meta) => {
            let restarted = srf_ipc::shm::request_shutdown();
            st.toast(format!(
                "已删除词库「{}」，{}",
                meta.name,
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
            refresh_runtime(st);
        }
        Err(err) => st.toast(err),
    }
}

fn export_library(st: &mut WindowState, index: usize) {
    if !ensure_idle(st) {
        return;
    }
    let Some(lib) = library_at(st, index) else {
        return;
    };
    let default_name = format!("{}.txt", lib.id);
    let Some(target) = pick_save_file(st.hwnd, &default_name) else {
        return;
    };
    match srf_engine::libraries::export(
        &st.runtime.user_dir,
        &lib.id,
        std::path::Path::new(&target),
        false,
    ) {
        Ok(written) => st.toast(format!("已导出到 {}", written.display())),
        Err(err) => st.toast(err),
    }
}

fn table_for(s: &Settings) -> srf_engine::syllable::SyllableTable {
    srf_engine::syllable::SyllableTable::with_correction(
        &s.engine.fuzzy_pairs(),
        &s.engine.correction_pairs(),
    )
}

/// 开一个后台任务。同一时间只允许一个：词库读写、同步之间不能互相踩文件。
fn start_job(
    hwnd: HWND,
    st: &mut WindowState,
    status: impl Into<String>,
    run: impl FnOnce(mpsc::Sender<JobMsg>) -> JobOutcome + Send + 'static,
) {
    if !ensure_idle(st) {
        return;
    }
    let (tx, rx) = mpsc::channel();
    st.job = Some(Job {
        status: status.into(),
        rx,
    });
    st.toast = None;
    unsafe {
        let _ = SetTimer(Some(hwnd), TIMER_JOB, 80, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    let worker_tx = tx;
    let spawned = std::thread::Builder::new()
        .name("srf-settings-job".into())
        .spawn(move || {
            let outcome = run(worker_tx.clone());
            let _ = worker_tx.send(JobMsg::Done(outcome));
        });
    if let Err(err) = spawned {
        st.job = None;
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_JOB);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        st.toast(format!("启动后台任务失败：{err}"));
    }
}

/// 有任务在跑时挡住会改词库/配置的操作，并把原因提示给用户。
fn ensure_idle(st: &mut WindowState) -> bool {
    if st.job.is_some() {
        st.toast("后台任务还在进行，请等它完成");
        return false;
    }
    true
}

/// 窗口计时器轮询后台任务：收进度更新底部状态条，收到结果就回到主线程收尾。
unsafe fn poll_job(hwnd: HWND) {
    unsafe {
        let Some(st) = state_of(hwnd) else {
            return;
        };
        let mut done: Option<JobOutcome> = None;
        let mut changed = false;
        let mut finished = false;
        if let Some(job) = st.job.as_mut() {
            loop {
                match job.rx.try_recv() {
                    Ok(JobMsg::Progress(text)) => {
                        job.status = text;
                        changed = true;
                    }
                    Ok(JobMsg::Done(outcome)) => {
                        done = Some(outcome);
                        finished = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        done = Some(JobOutcome::Crashed);
                        finished = true;
                        break;
                    }
                }
            }
        }
        if finished {
            st.job = None;
            let _ = KillTimer(Some(hwnd), TIMER_JOB);
            if let Some(outcome) = done {
                finish_job(st, outcome);
            }
            changed = true;
        }
        if changed {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// 后台任务完成后的界面收尾：提示结果、刷新词库清单。后台线程在成功时已经
/// 通知引擎退出重载，所以这里不用再等或阻塞。
fn finish_job(st: &mut WindowState, outcome: JobOutcome) {
    match outcome {
        JobOutcome::SaveReload { started } => st.toast(if started {
            "已保存，引擎已自动重新启动"
        } else {
            "已保存，引擎未能自动重启；请手动启动后生效"
        }),
        JobOutcome::RimeIce { result, restarted } => match result {
            Ok((meta, _stats)) => {
                let short: String = meta.commit.chars().take(8).collect();
                st.toast(format!(
                    "雾凇拼音已更新：{} 条（{}），{}",
                    meta.entries,
                    short,
                    if restarted {
                        "引擎正在重启"
                    } else {
                        "下一次按键生效"
                    }
                ));
                refresh_runtime(st);
            }
            Err(err) => st.toast(format!("更新雾凇拼音失败：{err}")),
        },
        JobOutcome::ImportDict {
            path,
            result,
            restarted,
        } => match result {
            Ok(meta) => {
                st.toast(format!(
                    "{}：保存为词库「{}」{} 条{}；{}",
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("词库"),
                    meta.name,
                    meta.entries,
                    if meta.enabled {
                        "并已启用"
                    } else {
                        "（当前禁用）"
                    },
                    if meta.enabled && restarted {
                        "引擎重启后生效"
                    } else if meta.enabled {
                        "下一次按键生效"
                    } else {
                        "可在列表里启用"
                    }
                ));
                refresh_runtime(st);
            }
            Err(err) => st.toast(err),
        },
        JobOutcome::ImportFolder {
            folder,
            result,
            restarted,
        } => match result {
            Ok(batch) => {
                if batch.imported.is_empty() {
                    let reason = batch
                        .failed
                        .first()
                        .map(|(_, e)| e.as_str())
                        .unwrap_or("没有可导入的词库");
                    st.toast(format!(
                        "「{folder}」里 {} 个文件都没导入成功：{reason}",
                        batch.failed.len()
                    ));
                    return;
                }
                let enabled = batch.imported.iter().any(|m| m.enabled);
                let failed = if batch.failed.is_empty() {
                    String::new()
                } else {
                    let (path, err) = &batch.failed[0];
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("文件");
                    let reason: String = err.chars().take(36).collect();
                    format!("，{} 个文件失败（{name}：{reason}）", batch.failed.len())
                };
                let names: Vec<&str> = batch.imported.iter().map(|m| m.name.as_str()).collect();
                let names = if names.len() <= 3 {
                    names.join("、")
                } else {
                    format!("{} 等", names[..3].join("、"))
                };
                st.toast(format!(
                    "从「{folder}」导入 {} 本词库（{names}），共 {} 条{failed}；{}",
                    batch.imported.len(),
                    batch.total_entries,
                    if enabled && restarted {
                        "引擎重启后生效"
                    } else if enabled {
                        "下一次按键生效"
                    } else {
                        "可在列表里启用"
                    }
                ));
                refresh_runtime(st);
            }
            Err(err) => st.toast(err),
        },
        JobOutcome::Sync(result) => match result {
            Ok(report) => {
                if report.config_changed
                    && let Ok(loaded) = Settings::load_or_create(&st.path)
                {
                    st.settings = loaded;
                    st.settings.sanitize();
                    st.saved = st.settings.clone();
                    st.recompute_dark();
                    st.sync_ui_font();
                }
                refresh_runtime(st);
                let note = if report.notes.is_empty() {
                    String::new()
                } else {
                    format!("；{}", report.notes.join("；"))
                };
                let reload = if report.config_changed || report.user_data_changed {
                    "（下一次打字自动用新数据重新加载引擎）"
                } else {
                    ""
                };
                st.toast(format!("同步完成：{}{}{reload}", report.summary(), note));
            }
            Err(err) => st.toast(format!("同步失败：{err}")),
        },
        JobOutcome::Crashed => st.toast("后台任务意外退出，请重试"),
    }
}

fn update_rime_ice(hwnd: HWND, st: &mut WindowState) {
    if !ensure_idle(st) {
        return;
    }
    let table = table_for(&st.settings);
    let user_dir = st.runtime.user_dir.clone();
    start_job(
        hwnd,
        st,
        "正在从 GitHub 更新雾凇拼音词库…",
        move |tx| {
            let result = srf_engine::rime_ice::update_remote(
                &user_dir,
                &table,
                Some("main"),
                None,
                &mut |msg| {
                    let _ = tx.send(JobMsg::Progress(format!("雾凇拼音：{msg}")));
                },
            );
            // 更新成功后立刻通知旧引擎退出：不管设置窗是否还开着，下一次按键都会
            // 用新词库重新拉起引擎。
            let restarted = result.is_ok() && srf_ipc::shm::request_shutdown();
            JobOutcome::RimeIce { result, restarted }
        },
    );
}

fn update_library(hwnd: HWND, st: &mut WindowState, index: usize) {
    let Some(lib) = library_at(st, index) else {
        return;
    };
    if !lib.updatable() {
        return;
    }
    update_rime_ice(hwnd, st);
}

/// 系统目录选择框。用户取消时返回 `None`。
fn pick_folder(hwnd: HWND, title: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows::Win32::UI::Shell::{
        BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
        SHGetPathFromIDListW,
    };
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut display = [0u16; 260];
    unsafe {
        // 可能已经初始化过：返回值忽略（RPC_E_CHANGED_MODE 也不影响对话框）
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let bi = BROWSEINFOW {
            hwndOwner: hwnd,
            pszDisplayName: windows::core::PWSTR(display.as_mut_ptr()),
            lpszTitle: windows::core::PCWSTR(title_w.as_ptr()),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let ok = SHGetPathFromIDListW(pidl, &mut display).as_bool();
        CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
        if !ok {
            return None;
        }
        let len = display.iter().position(|&c| c == 0).unwrap_or(0);
        Some(PathBuf::from(String::from_utf16_lossy(&display[..len])))
    }
}

/// 目录里的用户数据文件（自造词、学习记录、统计）。
const USER_DATA_FILES: [&str; 6] = [
    "words.txt",
    "learning.txt",
    "stats.tsv",
    "stats.json",
    "phrases.txt",
    "date_plugins.toml",
];

/// 把旧目录里的文件复制到新目录（新目录已有同名文件就不动，不删旧文件）。
fn copy_missing(from: &PathBuf, to: &PathBuf, names: &[&str]) -> usize {
    if from == to {
        return 0;
    }
    let mut copied = 0;
    for name in names {
        let src = from.join(name);
        let dst = to.join(name);
        if src.is_file() && !dst.exists() {
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&src, &dst).is_ok() {
                copied += 1;
            }
        }
    }
    copied
}

/// 递归复制目录：目标里已有的文件不覆盖，也不删源目录。返回复制的文件数。
fn copy_dir_missing(from: &std::path::Path, to: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(from) else {
        return 0;
    };
    let mut copied = 0;
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copied += copy_dir_missing(&src, &dst);
        } else if src.is_file() && !dst.exists() {
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&src, &dst).is_ok() {
                copied += 1;
            }
        }
    }
    copied
}

fn pick_config_dir(st: &mut WindowState) {
    let Some(dir) = pick_folder(st.hwnd, "选择配置文件存放目录") else {
        return;
    };
    if dir
        == st
            .runtime
            .config_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default()
    {
        return;
    }
    // 只落盘已保存的那份配置，未保存的界面改动继续留在内存里等用户点「保存」
    let saved = st.saved.clone();
    match saved.save_config_in(&dir) {
        Ok(new_path) => {
            st.path = new_path.clone();
            st.runtime = spec::Runtime {
                system_dark: st.runtime.system_dark,
                ..spec::Runtime::load(&st.settings)
            };
            st.toast(format!("配置文件已移到 {}", new_path.display()));
        }
        Err(err) => st.toast(format!("迁移配置失败：{err}")),
    }
}

fn pick_dict_dir(st: &mut WindowState) {
    let Some(dir) = pick_folder(st.hwnd, "选择主词库目录") else {
        return;
    };
    if dir == st.settings.dict.dir {
        return;
    }
    // 新位置没有词库就把当前生效的 lexicon.txt 与 grammar.gram 搬一份过去，
    // 否则引擎会退回旧目录，界面显示的路径和实际加载的对不上。
    let old_file = st.settings.dict_file();
    let _ = std::fs::create_dir_all(&dir);
    let mut copied = 0;
    if old_file.is_file() && !dir.join("lexicon.txt").exists() {
        if std::fs::copy(&old_file, dir.join("lexicon.txt")).is_ok() {
            copied += 1;
        }
    }
    if let Some(old_dir) = old_file.parent() {
        let grammar = old_dir.join("grammar.gram");
        if grammar.is_file() && !dir.join("grammar.gram").exists() {
            if std::fs::copy(&grammar, dir.join("grammar.gram")).is_ok() {
                copied += 1;
            }
        }
    }
    st.settings.dict.dir = dir.clone();
    // 存储位置立刻落盘并重启引擎，不等「保存」；其余未保存改动不跟着落盘
    let mut saved = st.saved.clone();
    saved.dict.dir = dir.clone();
    match saved.save(&st.path.clone()) {
        Ok(()) => {
            st.saved.dict.dir = dir.clone();
            let restarted = srf_ipc::shm::request_shutdown();
            st.runtime = spec::Runtime {
                system_dark: st.runtime.system_dark,
                ..spec::Runtime::load(&st.settings)
            };
            st.toast(format!(
                "主词库目录已改为 {}（搬入 {copied} 个文件），{}",
                dir.display(),
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(format!("保存失败：{err}")),
    }
}

fn pick_user_dir(st: &mut WindowState) {
    let Some(dir) = pick_folder(st.hwnd, "选择用户词库目录") else {
        return;
    };
    if dir == st.settings.dict.user_dir {
        return;
    }
    let old = st.settings.dict.user_dir.clone();
    let _ = std::fs::create_dir_all(&dir);
    // 用户目录下的导入词库 <user_dir>\dicts\ 也要一起搬过去
    let copied = copy_missing(&old, &dir, &USER_DATA_FILES)
        + copy_dir_missing(
            &old.join(srf_engine::libraries::DICTS_DIR),
            &dir.join(srf_engine::libraries::DICTS_DIR),
        );
    st.settings.dict.user_dir = dir.clone();
    let mut saved = st.saved.clone();
    saved.dict.user_dir = dir.clone();
    match saved.save(&st.path.clone()) {
        Ok(()) => {
            st.saved.dict.user_dir = dir.clone();
            let restarted = srf_ipc::shm::request_shutdown();
            st.runtime = spec::Runtime {
                system_dark: st.runtime.system_dark,
                ..spec::Runtime::load(&st.settings)
            };
            st.toast(format!(
                "用户词库目录已改为 {}（复制 {copied} 个文件），{}",
                dir.display(),
                if restarted {
                    "引擎正在重启"
                } else {
                    "下一次按键生效"
                }
            ));
        }
        Err(err) => st.toast(format!("保存失败：{err}")),
    }
}

/// 系统文件选择框。用户取消时返回 `None`。
fn pick_dict_file(hwnd: HWND) -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let filter: Vec<u16> =
        "词库文件 (*.scel;*.txt;*.dict;*.bdict)\0*.scel;*.txt;*.dict;*.bdict\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
    let mut buf = [0u16; 4096];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY,
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// 系统另存为对话框；默认文件名放进 `buf`。用户取消时返回 `None`。
fn pick_save_file(hwnd: HWND, default_name: &str) -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_HIDEREADONLY, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let filter: Vec<u16> = "词库文本 (*.txt)\0*.txt\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut buf = [0u16; 4096];
    for (i, ch) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = ch;
    }
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_HIDEREADONLY,
        ..Default::default()
    };
    let ok = unsafe { GetSaveFileNameW(&mut ofn) }.as_bool();
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn open_path(path: &std::path::Path) {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn request_close(hwnd: HWND) {
    unsafe {
        let Some(st) = state_of(hwnd) else {
            return;
        };
        // 进程一退出后台线程就会被系统杀掉：更新写到一半的词库即使有原子替换兜底，
        // 同步也可能留下只合并了一半的文件，所以任务跑完前不让关窗。
        if st.job.is_some() {
            st.toast("后台任务还在进行，完成后再关闭设置");
            let _ = InvalidateRect(Some(hwnd), None, false);
            return;
        }
        let dirty = spec::dirty_count(&st.settings, &st.saved);
        if dirty > 0 {
            let text: Vec<u16> = format!("有 {dirty} 项更改还没保存，确定放弃？")
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let answer = MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("DLZ-SRF"), MB_YESNO);
            if answer != windows::Win32::UI::WindowsAndMessaging::IDYES {
                return;
            }
        }
        let _ = DestroyWindow(hwnd);
    }
}

fn save(hwnd: HWND, st: &mut WindowState) {
    if !ensure_idle(st) {
        return;
    }
    // 规则输入框里可能还留着没按回车的规则，保存前先收下。
    commit_chip(st, true);
    st.text_edit = None;
    commit_device_name(st);
    st.settings.sanitize();
    if let Err(err) = consume_pending_token(st) {
        st.toast(format!("保存访问令牌失败：{err}"));
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }
    match st.settings.save(&st.path) {
        Ok(()) => {
            st.saved = st.settings.clone();
            apply_autostart(
                st.settings.app.autostart,
                st.settings.hotkeys.paste_panel_enabled,
                st.settings.app.tray_icon,
            );
            apply_tray_icon(st.settings.app.tray_icon);
            st.runtime = spec::Runtime {
                system_dark: st.runtime.system_dark,
                ..spec::Runtime::load(&st.settings)
            };
            // 等旧引擎落盘退出后再启动，避免旧进程覆盖新状态或抢占 IPC。
            // 词库加载可能较慢，不能在设置窗 UI 线程上等待。
            start_job(hwnd, st, "正在重新启动引擎…", move |_tx| {
                let was_alive =
                    srf_ipc::shm::Channel::connect().is_ok_and(|channel| channel.engine_alive());
                let stopped =
                    srf_ipc::shm::request_shutdown_and_wait(std::time::Duration::from_secs(8));
                if was_alive && !stopped {
                    return JobOutcome::SaveReload { started: false };
                }
                if srf_ipc::shm::Channel::connect().is_ok_and(|channel| channel.engine_alive()) {
                    return JobOutcome::SaveReload { started: true };
                }
                if !srf_client::spawn_detached(&srf_exe(), &srf_client::engine_serve_args()) {
                    return JobOutcome::SaveReload { started: false };
                }
                let deadline = Instant::now() + std::time::Duration::from_secs(10);
                loop {
                    if srf_ipc::shm::Channel::connect().is_ok_and(|channel| channel.engine_alive())
                    {
                        return JobOutcome::SaveReload { started: true };
                    }
                    if Instant::now() >= deadline {
                        return JobOutcome::SaveReload { started: false };
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            });
        }
        Err(err) => {
            st.toast(format!("保存失败：{err}"));
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// 开机自启：写 `HKCU\...\Run` 里的常驻命令（引擎、面板、托盘）。
///
/// 只写 HKCU，不需要管理员。自启拉起引擎时按配置里的 `engine.idle_exit_secs`
/// 决定空闲多久退出（默认 1800 秒）；登录后引擎先在跑，第一次切到输入法不用等
/// 词库加载，长时间不用时再自动释放内存，下次按键由 TIP 重新拉起。
fn apply_autostart(on: bool, panel: bool, tray: bool) {
    let exe = srf_exe();
    if !on {
        srf_client::autostart::disable();
        return;
    }
    let launcher = exe.with_file_name("srf-launcher.exe");
    srf_client::autostart::enable(
        if launcher.is_file() { &launcher } else { &exe },
        panel,
        tray,
    );
    // 面板是独立进程：全局热键只能有一个主人，不能跟着某个宿主进程生死
    if panel {
        srf_client::spawn_detached(&exe, "panel");
    }
    // 托盘跟着「显示托盘图标」走。关掉图标时自启项也一并删掉，
    // 否则下次登录又冒出来，等于没关。
    if tray {
        srf_client::spawn_detached(&exe, "tray");
    }
}

/// 立刻生效的托盘图标开关：勾上拉起，取消撤掉。
fn apply_tray_icon(on: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if on {
        let _ = std::process::Command::new(srf_exe())
            .arg("tray")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        crate::tray::request_close();
    }
}

/// 圆角与深浅色：Win11 的圆角自动生效，深色标题栏要靠 DWM 属性。
///
/// 客户区整块是我们自己画的，系统标题栏不存在，所以这里只处理窗口边框与
/// 任务栏预览的配色。属性号在 `windows` 里只有一部分有具名常量，缺的写数值。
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
                value as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
        };
        let flag = i32::from(dark);
        set(USE_IMMERSIVE_DARK_MODE, &flag);
        let pal = if dark {
            theme::Palette::dark()
        } else {
            theme::Palette::light()
        };
        let bgr = pal.window.colorref().0 as i32;
        set(CAPTION_COLOR, &bgr);
        // 边框单独取一档更深的灰：窗口四周有 1 像素描边，贴着白色文档
        // 或桌面时才看得出窗口边界（Win10 会忽略这个属性，用系统边框）。
        let frame = pal.frame().colorref().0 as i32;
        set(BORDER_COLOR, &frame);
        set(TEXT_COLOR, &(pal.txt1.colorref().0 as i32));
    }
}

/// 居中到窗口所在显示器的工作区。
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
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = work.top + ((work.bottom - work.top) - h) / 2;
        // 必须带 `SWP_NOSIZE`：不带的话这里的 0×0 会把窗口缩没，
        // 再被 WM_GETMINMAXINFO 的最小尺寸夹成 900×600（正好是最小尺寸，
        // 一度被误读成「DPI 算错了」）。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_capture_rejects_bare_letters_for_global() {
        // 走的是 srf-config 的规则：字母必须有修饰键
        assert!(
            !Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(b'F' as u16)
            }
            .is_plausible_global()
        );
        assert!(
            Hotkey {
                modifiers: Modifiers::CONTROL | Modifiers::ALT,
                key: Vk(b'F' as u16)
            }
            .is_plausible_global()
        );
    }

    #[test]
    fn hotkey_recording_allows_bare_shift_clears_and_rejects() {
        // Backspace 清空即停用；Esc 取消录制
        assert_eq!(
            record_action(0x08, false, Modifiers::NONE),
            RecordAction::Disable
        );
        assert_eq!(
            record_action(0x1B, false, Modifiers::NONE),
            RecordAction::Cancel
        );
        // 单按 Shift 只有内置键位能录成「Shift 单击」
        assert_eq!(
            record_action(0x10, false, Modifiers::SHIFT),
            RecordAction::Set(Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x10),
            })
        );
        assert_eq!(
            record_action(0x10, true, Modifiers::SHIFT),
            RecordAction::Ignore
        );
        // 带 Ctrl 的 Shift 只是修饰键组合，继续等主键
        assert_eq!(
            record_action(0x10, false, Modifiers::CONTROL | Modifiers::SHIFT),
            RecordAction::Ignore
        );
        // 普通键带上当前按住的修饰键
        assert_eq!(
            record_action(0x20, false, Modifiers::SHIFT),
            RecordAction::Set(Hotkey {
                modifiers: Modifiers::SHIFT,
                key: Vk(0x20),
            })
        );
        // 全局热键不接受裸键，带修饰键可以
        assert_eq!(
            record_action(b'J' as u16, true, Modifiers::NONE),
            RecordAction::Rejected
        );
        assert_eq!(
            record_action(b'J' as u16, true, Modifiers::CONTROL),
            RecordAction::Set(Hotkey {
                modifiers: Modifiers::CONTROL,
                key: Vk(b'J' as u16),
            })
        );
    }

    #[test]
    fn px_scales_from_96_dpi() {
        assert_eq!(px(1120.0, 1.0), 1120);
        assert_eq!(px(1120.0, 1.75), 1960);
    }

    #[test]
    fn chip_rule_accepts_a_b_pair() {
        assert_eq!(ChipEdit::parse("zh=z"), Ok("zh=z".into()));
        // 大写、空格都归一化掉，省得用户为了加一条规则先去切输入法
        assert_eq!(ChipEdit::parse(" ZH = Z "), Ok("zh=z".into()));
        // 多字母对多字母也合法：`uang=ang` 这类规则同样能进等价类
        assert_eq!(ChipEdit::parse("uang=ang"), Ok("uang=ang".into()));
    }

    #[test]
    fn chip_rule_rejects_bad_input() {
        assert!(ChipEdit::parse("zh").is_err(), "缺等号");
        assert!(ChipEdit::parse("=z").is_err(), "左边空");
        assert!(ChipEdit::parse("zh=").is_err(), "右边空");
        assert!(ChipEdit::parse("zh=z1").is_err(), "含数字");
        assert!(ChipEdit::parse("z=z").is_err(), "两侧相同");
        assert!(ChipEdit::parse("abcdefg=z").is_err(), "超过 5 个字母");
    }

    #[test]
    fn follow_system_theme_uses_live_system_color_and_fixed_mode_stays_fixed() {
        let mut appearance = Settings::default().appearance;
        appearance.follow_system_theme = true;
        appearance.fixed_dark = Some(true);
        assert!(!resolve_dark(&appearance, false));
        assert!(resolve_dark(&appearance, true));
        appearance.follow_system_theme = false;
        assert!(resolve_dark(&appearance, false));
        appearance.fixed_dark = Some(false);
        assert!(!resolve_dark(&appearance, true));
    }
}
