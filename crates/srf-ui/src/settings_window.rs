//! 设置界面：一个普通 Win32 窗口 + 原生控件。
//!
//! 为什么用原生控件而不是自绘：设置窗口不在打字路径上，一周打开一次，没有性能
//! 压力。原生按钮、复选框、编辑框自带键盘导航、高对比度主题、输入法友好，代码量
//! 也只有自绘方案的一半。
//!
//! 与运行中的输入法怎么同步：保存时写 `config.toml`，再给引擎发一个退出事件。
//! TIP 每次按键最多每秒 stat 一次配置文件，发现变了就整份换掉（字号、每页候选数、
//! 中文标点立刻生效）；引擎被重新拉起时读的是新配置（模糊音、纠错、词库路径）。
//!
//! 高分屏：布局坐标全部按 96 DPI 写，运行时乘 `scale()`；窗口跟着所在显示器的
//! DPI 走，拖到另一块屏（`WM_DPICHANGED`）会按新 DPI 重建一遍控件，而不是让
//! 系统把整窗位图拉伸成模糊的一团。

use std::path::PathBuf;

use srf_config::{BackdropMode, Settings};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW, HBRUSH, HDC,
    HFONT, HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    PAINTSTRUCT, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, FindWindowW, GW_CHILD, GW_HWNDNEXT, GWLP_USERDATA, GetClientRect,
    GetDlgCtrlID, GetDlgItem, GetMessageW, GetWindow, GetWindowLongPtrW, GetWindowTextW, HMENU,
    MB_ICONERROR, MB_ICONINFORMATION, MSG, MessageBoxW, PostQuitMessage, RegisterClassW,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_PAINT, WM_SETFONT, WNDCLASSW,
    WS_CAPTION, WS_EX_DLGMODALFRAME, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{PCWSTR, Result, w};

use crate::fonts;

// ---- 控件风格常量 ----
// 直接写数值，省得为几个样式位引入 `Win32_UI_Controls` 这一整块 feature。
const WS_CHILD_BIT: u32 = 0x4000_0000;
const WS_VISIBLE_BIT: u32 = 0x1000_0000;
const WS_TABSTOP_BIT: u32 = 0x0001_0000;
const WS_GROUP_BIT: u32 = 0x0002_0000;
const WS_BORDER_BIT: u32 = 0x0080_0000;
const SS_LEFT: u32 = 0x0000_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_PUSHBUTTON: u32 = 0x0000_0000;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_GROUPBOX: u32 = 0x0000_0007;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_NUMBER: u32 = 0x2000;
const BM_SETCHECK: u32 = 0x00F1;
const BM_GETCHECK: u32 = 0x00F0;
const BST_CHECKED: usize = 1;

// 控件 ID。前 1000 留给按钮，后面按分组排。
const ID_SAVE: i32 = 1001;
const ID_RESET: i32 = 1002;
const ID_RESTART: i32 = 1003;
const ID_OPEN: i32 = 1004;

const ID_PAGE_SIZE: i32 = 2001;
const ID_FUZZY: i32 = 2002;
const ID_CORRECTION: i32 = 2003;
const ID_LEARNING: i32 = 2004;
const ID_PUNCT: i32 = 2005;
const ID_WIDTH: i32 = 2006;
const ID_GRAMMAR: i32 = 2007;
const ID_MIXED_EN: i32 = 2008;
const ID_TIME_AWARE: i32 = 2009;
const ID_AUTO_PHRASE: i32 = 2010;

const ID_FOLLOW: i32 = 3001;
const ID_BLUR: i32 = 3002;
const ID_OPACITY: i32 = 3003;
const ID_BLUR_RADIUS: i32 = 3004;
const ID_FONT: i32 = 3005;
const ID_FONT_SIZE: i32 = 3006;
const ID_CORNER: i32 = 3007;
const ID_HORIZONTAL: i32 = 3008;
const ID_PAGE_HINT: i32 = 3009;
const ID_SPLIT: i32 = 3010;

const ID_AUTOSTART: i32 = 4001;
const ID_STATS: i32 = 4002;
const ID_STATS_LINE: i32 = 4003;
const ID_TRAY: i32 = 4004;
const ID_TRAY_HINT: i32 = 4005;

// 纯装饰/标题控件。要单独换字体和颜色，所以也得有 ID。
const ID_TITLE: i32 = 5001;
const ID_SUBTITLE: i32 = 5002;
const ID_PATH: i32 = 5003;
const ID_GROUP_INPUT: i32 = 5010;
const ID_GROUP_LOOK: i32 = 5011;
const ID_GROUP_START: i32 = 5012;

const CLASS_NAME: PCWSTR = w!("DLZSRF.SettingsWindow");
/// 逻辑像素宽。按 175% 缩放算是 1190 物理像素，1920 的屏放得下。
const WINDOW_W: i32 = 680;
/// 逻辑像素高（含标题栏与边框），客户区 537。
///
/// 内容最低一点是底部按钮的 528，加 9 像素白边。175% 缩放下整窗 1025 物理像素，
/// 1080p 减掉任务栏（约 1115）还留 90 像素，不会再出现「按钮藏到屏幕外」。
const WINDOW_H: i32 = 586;
/// 顶部色带高度。标题和副标题画在这条带子上，下面是原生控件区。
const HEADER_H: i32 = 56;
/// 底部操作区上方那条分隔线的 y（逻辑像素）。
const SEPARATOR_Y: i32 = 490;

/// 窗口底色。几乎白但不刺眼，编辑框的纯白才有一点点「凹进去」的层次。
///
/// 这个色必须**显式**画到每个子控件上：Windows 11 的 `COLOR_BTNFACE` 是纯白，
/// 主题化的复选框却拿 `#F0F0F0` 当背景，两者混用就出现一格一格的灰块——
/// 也就是「每个勾选项后面拖着一条灰条」的那个毛病。
const BG_RGB: (u8, u8, u8) = (250, 250, 251);
/// 标题带底色。比窗口底色沉一大截，标题才有「抬头」的感觉，又不会抢候选窗的视觉。
const HEADER_RGB: (u8, u8, u8) = (31, 35, 44);
const HEADER_SUB_RGB: (u8, u8, u8) = (168, 176, 194);
const DIM_RGB: (u8, u8, u8) = (108, 110, 118);
/// 底部分隔线。只比底色深一点点：它的作用是「划界」，不是装饰。
const SEP_RGB: (u8, u8, u8) = (226, 226, 232);

struct WindowState {
    settings: Settings,
    path: PathBuf,
    /// 正文、分区标题、大标题、小字各一份。DPI 变化时整组重建。
    ///
    /// 分四档是为了让层级一眼看出来：标题 21 粗 / 分区 13 粗 / 正文 14 常规 /
    /// 注释 12 常规。全部用同一个字号只靠粗细区分，看起来像没排过版。
    font: HFONT,
    section_font: HFONT,
    title_font: HFONT,
    small_font: HFONT,
    /// 标题带画刷。每帧新建一个 HBRUSH 会被 GDI 记成泄漏。
    header_brush: HBRUSH,
    /// 窗口与所有子控件共用的底色刷子。见 `BG_RGB` 的注释。
    bg_brush: HBRUSH,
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
///
/// 候选窗、托盘都走这一条。TIP 里的 `current_exe()` 是宿主程序（Chrome、终端），
/// 不能拿它当 srf.exe 用，所以这里按安装目录找。
pub fn open() {
    if let Some(hwnd) = existing() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    let exe = srf_exe();
    srf_client::spawn_detached(&exe, "settings");
}

/// `srf.exe` 的位置：安装目录优先，开发时退回当前进程。
fn srf_exe() -> PathBuf {
    if let Some(dir) = Settings::default_path().parent() {
        let installed = dir.join("bin").join("srf.exe");
        if installed.is_file() {
            return installed;
        }
    }
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("srf.exe"))
}

/// 打开设置窗口并阻塞到关闭。由 `srf settings` 调用。
pub fn show() -> Result<()> {
    unsafe {
        // 独立进程，可以随便改 DPI 意识；失败也无所谓，只是缩放不对
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(None)?;
        // 先按主屏缩放建窗，窗口挪到位之后再按它实际所在的显示器校正一次
        set_scale(GetDpiForSystem().max(96) as f32 / 96.0);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            // 窗口类底色和 state 里的刷子是同一个颜色，首次擦除与后续重绘才对得上
            hbrBackground: CreateSolidBrush(rgb(BG_RGB)),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let path = Settings::default_path();
        let mut settings = Settings::load_or_create(&path).unwrap_or_default();
        settings.sanitize();

        let state = Box::into_raw(Box::new(WindowState {
            settings,
            path,
            font: HFONT::default(),
            section_font: HFONT::default(),
            title_font: HFONT::default(),
            small_font: HFONT::default(),
            header_brush: HBRUSH::default(),
            bg_brush: CreateSolidBrush(rgb(BG_RGB)),
        }));

        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            CLASS_NAME,
            w!("DLZ-SRF 设置"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            0,
            px(WINDOW_W),
            px(WINDOW_H),
            None,
            None,
            Some(instance.into()),
            Some(state as *const core::ffi::c_void),
        )?;
        if hwnd.0.is_null() {
            return Err(windows::core::Error::from_thread());
        }

        center(hwnd);
        // 深色系统标题栏：和标题带同色，两块连成一片
        style_caption(hwnd);
        // 窗口落在哪块屏，就按哪块屏的 DPI 重排一次。主屏和副屏缩放不同时，
        // 上面那次 `GetDpiForSystem` 会是错的。
        let dpi = GetDpiForWindow(hwnd).max(96);
        if (dpi as f32 / 96.0 - scale()).abs() > 0.01 {
            set_scale(dpi as f32 / 96.0);
            center(hwnd);
            rebuild(hwnd, &mut *state, dpi);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);

        // 这个进程只干这一件事，WM_QUIT 就返回
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// 布局坐标按 96 DPI 写，运行时乘上屏幕缩放。全是单线程 UI，用 thread_local 就够了。
thread_local! {
    static SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

fn set_scale(v: f32) {
    SCALE.with(|c| c.set(v));
}

fn scale() -> f32 {
    SCALE.with(|c| c.get())
}

/// 逻辑像素 → 物理像素。
fn px(v: i32) -> i32 {
    (v as f32 * scale()).round() as i32
}

unsafe fn create_child(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: u32,
    id: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> HWND {
    let text = wide(text);
    unsafe {
        CreateWindowExW(
            Default::default(),
            class,
            PCWSTR(text.as_ptr()),
            WINDOW_STYLE(WS_CHILD_BIT | WS_VISIBLE_BIT | style),
            px(x),
            px(y),
            px(width),
            px(height),
            Some(parent),
            Some(HMENU(id as isize as *mut core::ffi::c_void)),
            None,
            None,
        )
        .unwrap_or_default()
    }
}

unsafe fn label(parent: HWND, text: &str, x: i32, y: i32, w: i32) {
    unsafe { create_child(parent, w!("STATIC"), text, 0, 0, x, y, w, 20) };
}

/// 需要单独换字体/颜色的静态文字。
unsafe fn note(parent: HWND, text: &str, id: i32, x: i32, y: i32, w: i32, h: i32) {
    unsafe { create_child(parent, w!("STATIC"), text, SS_LEFT, id, x, y, w, h) };
}

unsafe fn checkbox(parent: HWND, text: &str, id: i32, x: i32, y: i32, width: i32) -> HWND {
    unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            BS_AUTOCHECKBOX | WS_TABSTOP_BIT,
            id,
            x,
            y,
            width,
            22,
        )
    }
}

unsafe fn edit(parent: HWND, id: i32, x: i32, y: i32, width: i32, numeric: bool) -> HWND {
    let style =
        ES_AUTOHSCROLL | WS_BORDER_BIT | WS_TABSTOP_BIT | if numeric { ES_NUMBER } else { 0 };
    unsafe { create_child(parent, w!("EDIT"), "", style, id, x, y, width, 22) }
}

unsafe fn button(parent: HWND, text: &str, id: i32, x: i32, y: i32, width: i32, default: bool) {
    unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            if default {
                BS_DEFPUSHBUTTON
            } else {
                BS_PUSHBUTTON
            } | WS_TABSTOP_BIT,
            id,
            x,
            y,
            width,
            30,
        );
    }
}

unsafe fn group(parent: HWND, text: &str, id: i32, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            BS_GROUPBOX | WS_GROUP_BIT,
            id,
            x,
            y,
            w,
            h,
        );
    }
}

/// 把配置值灌进控件。初次建窗、恢复默认、DPI 重建共用。
unsafe fn populate(hwnd: HWND, s: &Settings) {
    unsafe {
        let _ = set_edit(hwnd, ID_PAGE_SIZE, &s.engine.page_size.to_string());
        let _ = set_edit(hwnd, ID_OPACITY, &format!("{:.2}", s.appearance.opacity));
        let _ = set_edit(
            hwnd,
            ID_BLUR_RADIUS,
            &format!("{:.0}", s.appearance.blur_radius),
        );
        let _ = set_edit(
            hwnd,
            ID_CORNER,
            &format!("{:.0}", s.appearance.corner_radius),
        );
        let _ = set_edit(hwnd, ID_FONT, &s.appearance.font_family);
        let _ = set_edit(
            hwnd,
            ID_FONT_SIZE,
            &format!("{:.0}", s.appearance.font_size),
        );

        check(hwnd, ID_FUZZY, s.engine.enable_fuzzy);
        check(hwnd, ID_CORRECTION, s.engine.enable_correction);
        check(hwnd, ID_LEARNING, s.engine.enable_learning);
        check(hwnd, ID_AUTO_PHRASE, s.engine.enable_auto_phrase);
        check(hwnd, ID_PUNCT, s.engine.chinese_punct);
        check(hwnd, ID_WIDTH, s.engine.full_width);
        check(hwnd, ID_GRAMMAR, s.engine.grammar_weight > 0.0);
        check(hwnd, ID_MIXED_EN, s.engine.enable_mixed_en);
        check(hwnd, ID_TIME_AWARE, s.rank.time_aware);

        check(hwnd, ID_FOLLOW, s.appearance.follow_system_theme);
        check(hwnd, ID_BLUR, s.appearance.enable_blur);
        check(hwnd, ID_PAGE_HINT, s.ui.show_page_hint);
        check(hwnd, ID_HORIZONTAL, s.ui.horizontal);
        check(hwnd, ID_SPLIT, s.ui.split_composition);

        check(hwnd, ID_AUTOSTART, s.app.autostart);
        check(hwnd, ID_TRAY, s.app.tray_icon);
        check(hwnd, ID_STATS, s.stats.enabled);
        let _ = set_edit(hwnd, ID_STATS_LINE, &stats_summary(s));
    }
}

/// 统计摘要那一行：`今日 1234 字 · 45 字/分`。开关关着时留空。
///
/// 直接读 `stats.tsv`，不走 IPC：设置窗口一年打开几次，多读一个几 KB 的文本文件
/// 比为此再加一条进程间消息划算。
fn stats_summary(settings: &Settings) -> String {
    if !settings.stats.enabled {
        return String::from("统计已关闭");
    }
    let store = srf_stats::Store::load(&srf_stats::path_in(&settings.dict.user_dir));
    let today = store.on(&srf_stats::today());
    if today.chars == 0 {
        return String::from("今天还没有记录");
    }
    let speed = match today.speed() {
        Some(v) => format!("{v:.0} 字/分"),
        None => String::from("速度样本不足"),
    };
    format!("今日 {} 字 · {speed}", today.chars)
}

/// 窗口创建后把控件摆上去。
///
/// 所有坐标都是 96 DPI 的逻辑像素。改布局时只改这一处。栅格：
///
/// - 窗口宽 680、高 586，左右各留 16；三个分组框 x=16、宽 648，右边缘对称
/// - 分组内左边距 16（绝对 32），两列起点 32 / 330
/// - 行距 24，复选框高 22，标签与输入框垂直居中差 2 像素
/// - 分隔线 y=490，底部一排按钮 y=498、高 28，最后一个像素在 526
///
/// 这些数字是照 175% 缩放、1080p 屏反推的：整窗 586 逻辑像素乘 1.75 是 1026
/// 物理像素，减掉任务栏（约 105 逻辑像素）还放得下。再加一行就会被切在屏幕外面。
unsafe fn build_controls(hwnd: HWND, state: &mut WindowState) {
    unsafe {
        // ---- 标题带：整条深色带子，标题和副标题都画在上面 ----
        note(hwnd, "DLZ-SRF 中文输入法", ID_TITLE, 28, 6, 420, 28);
        note(
            hwnd,
            "打字优先。其余都是可选项，随时可以关。",
            ID_SUBTITLE,
            30,
            32,
            520,
            16,
        );

        // ---- 输入 ----
        group(hwnd, "输入", ID_GROUP_INPUT, 16, 64, 648, 150);
        label(hwnd, "每页候选数", 32, 88, 90);
        edit(hwnd, ID_PAGE_SIZE, 126, 86, 52, true);
        checkbox(
            hwnd,
            "中英混输（候选末尾附原样英文）",
            ID_MIXED_EN,
            200,
            88,
            300,
        );

        checkbox(
            hwnd,
            "模糊音（zh=z / ch=c / ing=in…）",
            ID_FUZZY,
            32,
            112,
            280,
        );
        checkbox(
            hwnd,
            "智能纠错（打错一个字母也能猜对）",
            ID_CORRECTION,
            330,
            112,
            300,
        );
        checkbox(hwnd, "词频学习（记住选过的词）", ID_LEARNING, 32, 136, 260);
        checkbox(hwnd, "中文标点（，。；：？）", ID_PUNCT, 330, 136, 260);
        checkbox(
            hwnd,
            "默认全角（Shift+Space 可切换）",
            ID_WIDTH,
            32,
            160,
            300,
        );
        checkbox(hwnd, "整句搭配（语言模型）", ID_GRAMMAR, 330, 160, 230);
        checkbox(
            hwnd,
            "时间感知排序（早上先出「早上」）",
            ID_TIME_AWARE,
            32,
            184,
            300,
        );
        checkbox(
            hwnd,
            "自造词（选过的生词下次进候选）",
            ID_AUTO_PHRASE,
            330,
            184,
            300,
        );

        // ---- 候选窗外观 ----
        group(hwnd, "候选窗外观", ID_GROUP_LOOK, 16, 222, 648, 134);
        checkbox(hwnd, "跟随系统深浅色", ID_FOLLOW, 32, 246, 150);
        checkbox(hwnd, "背景模糊", ID_BLUR, 190, 246, 110);
        checkbox(hwnd, "显示页码", ID_PAGE_HINT, 310, 246, 110);
        checkbox(hwnd, "横排候选", ID_HORIZONTAL, 430, 246, 120);
        checkbox(hwnd, "拼音与候选分窗显示", ID_SPLIT, 32, 270, 220);

        // 数字输入三连：标签在左、输入框在右、整组从左往右排
        label(hwnd, "不透明度", 32, 296, 66);
        edit(hwnd, ID_OPACITY, 102, 292, 54, false);
        label(hwnd, "模糊半径", 174, 296, 66);
        edit(hwnd, ID_BLUR_RADIUS, 244, 292, 54, false);
        label(hwnd, "圆角", 316, 296, 40);
        edit(hwnd, ID_CORNER, 358, 292, 54, false);

        label(hwnd, "字体", 32, 324, 36);
        edit(hwnd, ID_FONT, 72, 320, 196, false);
        label(hwnd, "字号", 286, 324, 36);
        edit(hwnd, ID_FONT_SIZE, 326, 320, 54, false);

        // ---- 启动与统计 ----
        group(hwnd, "启动与统计", ID_GROUP_START, 16, 364, 648, 100);
        checkbox(
            hwnd,
            "开机自启（引擎、面板、托盘）",
            ID_AUTOSTART,
            32,
            386,
            300,
        );
        checkbox(hwnd, "输入统计（只存本地）", ID_STATS, 330, 386, 240);
        checkbox(hwnd, "显示托盘图标", ID_TRAY, 32, 410, 180);
        // 统计摘要挂在「输入统计」正下方那一列：它是那个勾选项的结果，
        // 排在托盘开关右边会被误读成「托盘图标的说明」。
        note(
            hwnd,
            &stats_summary(&state.settings),
            ID_STATS_LINE,
            330,
            412,
            400,
            18,
        );
        note(
            hwnd,
            "隐藏托盘图标后：右键候选窗 →「设置」",
            ID_TRAY_HINT,
            32,
            434,
            420,
            16,
        );

        note(
            hwnd,
            &format!("配置文件：{}", state.path.display()),
            ID_PATH,
            32,
            468,
            616,
            16,
        );

        // 分隔线之上的「内容区」与之下的「操作区」分开，按钮才不会被当成
        // 最后一个设置项的一部分
        button(hwnd, "保存并生效", ID_SAVE, 16, 498, 140, true);
        button(hwnd, "恢复默认", ID_RESET, 168, 498, 120, false);
        button(hwnd, "重启引擎", ID_RESTART, 300, 498, 120, false);
        button(hwnd, "打开配置文件", ID_OPEN, 432, 498, 160, false);

        build_fonts(state);
        apply_fonts(hwnd, state);
        populate(hwnd, &state.settings);
    }
}

/// 按当前 DPI 与配置里的字族建四份字体。旧的要先删，否则每次改 DPI 漏一组。
unsafe fn build_fonts(state: &mut WindowState) {
    unsafe {
        for f in [
            &mut state.font,
            &mut state.section_font,
            &mut state.title_font,
            &mut state.small_font,
        ] {
            if !f.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
            *f = HFONT::default();
        }
        let family = fonts::family(&state.settings.appearance.font_family);
        let base = (14.0 * scale()).round().max(10.0) as i32;
        state.font = fonts::create(base, &family);
        // 分区标题比正文小一号、粗一档：既有层级感，又不跟内容抢位置
        state.section_font = fonts::create_weighted(
            (13.0 * scale()).round().max(9.0) as i32,
            &family,
            fonts::BOLD,
        );

        state.title_font =
            fonts::create_weighted((21.0 * scale()).round() as i32, &family, fonts::BOLD);
        state.small_font = fonts::create((12.0 * scale()).round().max(9.0) as i32, &family);
    }
}

/// 给控件分配字体：正文一份，分组标题与主标题用粗体，副标题/路径用细一号。
unsafe fn apply_fonts(hwnd: HWND, state: &WindowState) {
    unsafe {
        set_font_recursive(hwnd, state.font);
        for id in [ID_TITLE] {
            set_font(hwnd, id, state.title_font);
        }
        for id in [ID_GROUP_INPUT, ID_GROUP_LOOK, ID_GROUP_START] {
            set_font(hwnd, id, state.section_font);
        }
        for id in [ID_SUBTITLE, ID_TRAY_HINT, ID_PATH, ID_STATS_LINE] {
            set_font(hwnd, id, state.small_font);
        }
    }
}

unsafe fn set_font(hwnd: HWND, id: i32, font: HFONT) {
    unsafe {
        if let Ok(h) = GetDlgItem(Some(hwnd), id) {
            SendMessageW(
                h,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
}

unsafe fn set_font_recursive(hwnd: HWND, font: HFONT) {
    let mut child = unsafe { GetWindow(hwnd, GW_CHILD).unwrap_or_default() };
    while !child.0.is_null() {
        unsafe {
            SendMessageW(
                child,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            set_font_recursive(child, font);
            child = GetWindow(child, GW_HWNDNEXT).unwrap_or_default();
        }
    }
}

unsafe fn set_edit(parent: HWND, id: i32, text: &str) -> Result<()> {
    unsafe {
        let h = GetDlgItem(Some(parent), id)?;
        let text = wide(text);
        SetWindowTextW(h, PCWSTR(text.as_ptr()))
    }
}

unsafe fn edit_text(parent: HWND, id: i32) -> String {
    unsafe {
        let Ok(h) = GetDlgItem(Some(parent), id) else {
            return String::new();
        };
        let mut buf = [0u16; 260];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

unsafe fn check(parent: HWND, id: i32, on: bool) {
    if let Ok(h) = unsafe { GetDlgItem(Some(parent), id) } {
        unsafe {
            SendMessageW(
                h,
                BM_SETCHECK,
                Some(WPARAM(if on { BST_CHECKED } else { 0 })),
                Some(LPARAM(0)),
            );
        }
    }
}

unsafe fn is_checked(parent: HWND, id: i32) -> bool {
    match unsafe { GetDlgItem(Some(parent), id) } {
        Ok(h) => {
            unsafe { SendMessageW(h, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))) }.0 as usize
                == BST_CHECKED
        }
        Err(_) => false,
    }
}

/// 从控件读回全部值，写进 `state.settings`。
unsafe fn collect(hwnd: HWND, state: &mut WindowState) {
    unsafe {
        let s = &mut state.settings;
        if let Ok(v) = edit_text(hwnd, ID_PAGE_SIZE).parse::<usize>() {
            s.engine.page_size = v;
        }
        if let Ok(v) = edit_text(hwnd, ID_OPACITY).parse::<f32>() {
            s.appearance.opacity = v;
        }
        if let Ok(v) = edit_text(hwnd, ID_BLUR_RADIUS).parse::<f32>() {
            s.appearance.blur_radius = v;
        }
        if let Ok(v) = edit_text(hwnd, ID_CORNER).parse::<f32>() {
            s.appearance.corner_radius = v;
        }
        if let Ok(v) = edit_text(hwnd, ID_FONT_SIZE).parse::<f32>() {
            s.appearance.font_size = v;
        }
        let font = edit_text(hwnd, ID_FONT);
        if !font.trim().is_empty() {
            s.appearance.font_family = font.trim().to_string();
        }

        s.engine.enable_fuzzy = is_checked(hwnd, ID_FUZZY);
        s.engine.enable_correction = is_checked(hwnd, ID_CORRECTION);
        s.engine.enable_learning = is_checked(hwnd, ID_LEARNING);
        s.engine.enable_auto_phrase = is_checked(hwnd, ID_AUTO_PHRASE);
        s.engine.enable_mixed_en = is_checked(hwnd, ID_MIXED_EN);
        s.rank.time_aware = is_checked(hwnd, ID_TIME_AWARE);
        s.engine.chinese_punct = is_checked(hwnd, ID_PUNCT);
        s.engine.full_width = is_checked(hwnd, ID_WIDTH);
        // 勾上就是 1.0（与 Rime 默认一致），取消就是 0（彻底关掉语言模型）
        s.engine.grammar_weight = if is_checked(hwnd, ID_GRAMMAR) {
            1.0
        } else {
            0.0
        };

        s.appearance.follow_system_theme = is_checked(hwnd, ID_FOLLOW);
        s.appearance.enable_blur = is_checked(hwnd, ID_BLUR);
        s.ui.show_page_hint = is_checked(hwnd, ID_PAGE_HINT);
        s.ui.horizontal = is_checked(hwnd, ID_HORIZONTAL);
        s.ui.split_composition = is_checked(hwnd, ID_SPLIT);

        s.app.autostart = is_checked(hwnd, ID_AUTOSTART);
        s.app.tray_icon = is_checked(hwnd, ID_TRAY);
        s.stats.enabled = is_checked(hwnd, ID_STATS);
    }
    // `sanitize` 会把「关了模糊却还留着 blur 模式」这类组合纠正掉
    state.settings.sanitize();
    // 重新打开模糊时把模式从 solid 拉回 blur，否则用户会觉得勾了没反应
    if state.settings.appearance.enable_blur
        && state.settings.appearance.mode == BackdropMode::Solid
    {
        state.settings.appearance.mode = BackdropMode::Blur;
    }
}

unsafe fn on_save(hwnd: HWND, state: &mut WindowState) {
    unsafe { collect(hwnd, state) };
    let result = state.settings.save(&state.path);
    match result {
        Ok(()) => {
            // 引擎在跑就让它退出，下次按键会用新配置重新拉起
            let restarted = srf_ipc::shm::request_shutdown();
            apply_autostart(
                state.settings.app.autostart,
                state.settings.hotkeys.paste_panel_enabled,
                state.settings.app.tray_icon,
            );
            // 托盘图标：勾上就立刻拉起来，取消就立刻撤掉，不用等下次登录
            apply_tray_icon(state.settings.app.tray_icon);
            // 刚勾上统计时摘要还空着，这里顺手补上（引擎要到下一次落盘才有新数字）
            let _ = unsafe { set_edit(hwnd, ID_STATS_LINE, &stats_summary(&state.settings)) };
            let detail = if restarted {
                "引擎会重启，下一次按键起生效。"
            } else {
                "下一次按键拉起引擎时生效。"
            };
            unsafe {
                let text = wide(&format!("配置已保存。\n\n{detail}"));
                MessageBoxW(
                    Some(hwnd),
                    PCWSTR(text.as_ptr()),
                    w!("DLZ-SRF"),
                    MB_ICONINFORMATION,
                );
            }
        }
        Err(err) => unsafe {
            let text = wide(&format!("保存失败：{err}"));
            MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                w!("DLZ-SRF"),
                MB_ICONERROR,
            );
        },
    }
}

/// 开机自启：在 `HKCU\...\Run` 里放常驻命令（引擎、面板、托盘）。
///
/// 只写 HKCU，不需要管理员。引擎常驻（`--idle-exit 0`）意味着开机后第一次切到
/// 输入法就能立刻出候选，不必等那 1 秒的词库加载。用 `reg.exe` 而不是 Registry API，
/// 是因为这里一年执行两次，省下几十行 unsafe 更划算。
fn apply_autostart(on: bool, panel: bool, tray: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if !on {
        for name in ["DLZ-SRF", "DLZ-SRF-Panel", "DLZ-SRF-Tray"] {
            let _ = std::process::Command::new("reg")
                .args(["delete", RUN_KEY, "/v", name, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        return;
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("srf.exe"));
    let dict = Settings::default_path()
        .parent()
        .map(|d| d.join("data").join("lexicon.txt"))
        .unwrap_or_else(|| PathBuf::from("data/lexicon.txt"));
    let value = format!(
        "\"{}\" serve --dict \"{}\" --idle-exit 0",
        exe.display(),
        dict.display()
    );
    let _ = std::process::Command::new("reg")
        .args(["add", RUN_KEY, "/v", "DLZ-SRF", "/t", "REG_SZ", "/d"])
        .arg(&value)
        .arg("/f")
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    // 粘贴板面板是另一个进程：全局热键只能有一个主人，不能跟着某个宿主进程生死
    let panel_value = format!("\"{}\" panel", exe.display());
    if panel {
        let _ = std::process::Command::new("reg")
            .args(["add", RUN_KEY, "/v", "DLZ-SRF-Panel", "/t", "REG_SZ", "/d"])
            .arg(&panel_value)
            .arg("/f")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        // 这次登录里已经开过机了：现在就把面板拉起来，不用等到下次登录。
        // 已经有一份在跑时新进程会撞上单实例锁自己退出。
        let _ = std::process::Command::new(&exe)
            .arg("panel")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        let _ = std::process::Command::new("reg")
            .args(["delete", RUN_KEY, "/v", "DLZ-SRF-Panel", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    // 托盘：跟着「显示托盘图标」走。用户关掉图标时连自启项一起删，否则
    // 下次登录又冒出来，等于没关。
    if tray {
        let tray_value = format!("\"{}\" tray", exe.display());
        let _ = std::process::Command::new("reg")
            .args(["add", RUN_KEY, "/v", "DLZ-SRF-Tray", "/t", "REG_SZ", "/d"])
            .arg(&tray_value)
            .arg("/f")
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = std::process::Command::new(&exe)
            .arg("tray")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        let _ = std::process::Command::new("reg")
            .args(["delete", RUN_KEY, "/v", "DLZ-SRF-Tray", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

/// 立刻生效的托盘图标开关：勾上拉起，取消撤掉。
fn apply_tray_icon(on: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if on {
        // 已经有一份在跑时会撞单实例锁自己退出
        let exe = srf_exe();
        let _ = std::process::Command::new(exe)
            .arg("tray")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else {
        crate::tray::request_close();
    }
}

unsafe fn on_open_config(state: &WindowState) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    let path = state.path.to_string_lossy().to_string();
    let file = wide(&path);
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// DPI 变了：保住还没保存的编辑，按新缩放重建整窗控件。
unsafe fn rebuild(hwnd: HWND, state: &mut WindowState, dpi: u32) {
    unsafe {
        // 先读回控件里的值：拖到另一块屏不该把刚改的设置丢掉
        collect(hwnd, state);
        set_scale(dpi as f32 / 96.0);

        // 逐个销毁直接子控件。字体跟着控件走，所以 rebuild 里重新建。
        loop {
            let child = GetWindow(hwnd, GW_CHILD).unwrap_or_default();
            if child.0.is_null() {
                break;
            }
            let _ = DestroyWindow(child);
        }
        if !state.header_brush.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(state.header_brush.0));
            state.header_brush = HBRUSH::default();
        }

        build_controls(hwnd, state);
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

/// 标题带的画刷。懒建：只有真的要画的时候才分配。
unsafe fn header_brush(state: &mut WindowState) -> HBRUSH {
    unsafe {
        if state.header_brush.is_invalid() {
            state.header_brush = CreateSolidBrush(rgb(HEADER_RGB));
        }
        state.header_brush
    }
}

fn rgb((r, g, b): (u8, u8, u8)) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

unsafe fn paint_header(hwnd: HWND, hdc: HDC, state: &mut WindowState) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let band = RECT {
            left: 0,
            top: 0,
            right: rc.right,
            bottom: px(HEADER_H),
        };
        let brush = header_brush(state);
        FillRect(hdc, &band, brush);

        // 底部分隔线：把「内容」和「按钮」分开。每帧新建再删一把刷子，
        // 一帧一次的量级，比在 state 里多存一把只用一次的画刷省事。
        let line = RECT {
            left: px(16),
            top: px(SEPARATOR_Y),
            right: rc.right - px(16),
            bottom: px(SEPARATOR_Y) + (scale() * 1.0).round().max(1.0) as i32,
        };
        let sep = CreateSolidBrush(rgb(SEP_RGB));
        FillRect(hdc, &line, sep);
        let _ = DeleteObject(HGDIOBJ(sep.0));
    }
}

/// 让系统标题栏跟着我们的深色走。
///
/// 靠的是深色沉浸模式（`DWMWA_USE_IMMERSIVE_DARK_MODE`，Win10 1809 起）：
/// 打开之后系统把标题栏画成深色底、白字，和我们下面那条标题带是同一个色调。
/// 这一步在 Win11 上有额外收益——自定义的 `CAPTION_COLOR` 只在深色模式下
/// 才被采纳，先开深色再调色，才真的生效。
///
/// 更早的系统上这几条属性不存在，`DwmSetWindowAttribute` 返回错误，什么也
/// 不会坏：标题栏保持系统默认。
unsafe fn style_caption(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
    unsafe {
        // 属性号在 `windows` 里只有一部分有具名常量，缺的直接写数值：
        // 20 = USE_IMMERSIVE_DARK_MODE、34 = BORDER_COLOR、
        // 35 = CAPTION_COLOR、36 = TEXT_COLOR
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
        set(USE_IMMERSIVE_DARK_MODE, &1);
        let to_bgr = |c: COLORREF| c.0 as i32;
        set(CAPTION_COLOR, &to_bgr(rgb(HEADER_RGB)));
        set(BORDER_COLOR, &to_bgr(rgb(HEADER_RGB)));
        set(TEXT_COLOR, &to_bgr(rgb((255, 255, 255))));
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let cs = lparam.0 as *const CREATESTRUCTW;
                if !cs.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
                    let state = &mut *((*cs).lpCreateParams as *mut WindowState);
                    build_controls(hwnd, state);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => {
                // 先铺底色再盖标题带：不这么写，拖动窗口时标题带会闪成灰块
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if ptr.is_null() {
                    return LRESULT(0);
                }
                FillRect(hdc, &rc, (*ptr).bg_brush);
                paint_header(hwnd, hdc, &mut *ptr);
                LRESULT(1)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if !ptr.is_null() {
                    paint_header(hwnd, hdc, &mut *ptr);
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CTLCOLORBTN => {
                // 复选框、分组框都从这里取背景。返回同一把底色刷子，
                // 才不会有「勾选项后面拖一条灰带」和「分组名后面一条灰带」。
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if ptr.is_null() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                // 主题化的按钮会用自己的前景色，但背景仍按 BkColor 填
                SetBkColor(hdc, rgb(BG_RGB));
                LRESULT((*ptr).bg_brush.0 as isize)
            }
            WM_CTLCOLORSTATIC => {
                // 文字透明画在窗口底色上，否则每条标签后面都有一块浅色底。
                // 标题带上的字要反过来：底色取带的颜色，文字用白/浅灰。
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                SetBkMode(hdc, TRANSPARENT);
                let id = GetDlgCtrlID(HWND(lparam.0 as *mut core::ffi::c_void));
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                match id {
                    ID_TITLE => {
                        SetTextColor(hdc, rgb((255, 255, 255)));
                        let brush = if ptr.is_null() {
                            HBRUSH::default()
                        } else {
                            header_brush(&mut *ptr)
                        };
                        return LRESULT(brush.0 as isize);
                    }
                    ID_SUBTITLE => {
                        SetTextColor(hdc, rgb(HEADER_SUB_RGB));
                        let brush = if ptr.is_null() {
                            HBRUSH::default()
                        } else {
                            header_brush(&mut *ptr)
                        };
                        return LRESULT(brush.0 as isize);
                    }
                    ID_TRAY_HINT | ID_PATH | ID_STATS_LINE => {
                        SetTextColor(hdc, rgb(DIM_RGB));
                    }
                    _ => {}
                }
                if ptr.is_null() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                LRESULT((*ptr).bg_brush.0 as isize)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if !ptr.is_null() && dpi >= 96 {
                    rebuild(hwnd, &mut *ptr, dpi);
                }
                // 推荐的窗口矩形已经按新 DPI 算好，跟着它走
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
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as i32;
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                if ptr.is_null() {
                    return LRESULT(0);
                }
                let state = &mut *ptr;
                match id {
                    ID_SAVE => on_save(hwnd, state),
                    ID_RESET => {
                        state.settings = Settings::default();
                        state.settings.sanitize();
                        populate(hwnd, &state.settings);
                    }
                    ID_RESTART => {
                        let ok = srf_ipc::shm::request_shutdown();
                        let text = wide(if ok {
                            "已通知引擎退出，下一次按键会自动重启。"
                        } else {
                            "引擎当前没在运行，不需要重启。"
                        });
                        MessageBoxW(
                            Some(hwnd),
                            PCWSTR(text.as_ptr()),
                            w!("DLZ-SRF"),
                            MB_ICONINFORMATION,
                        );
                    }
                    ID_OPEN => on_open_config(state),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !ptr.is_null() {
                    let state = Box::from_raw(ptr);
                    for f in [
                        state.font,
                        state.section_font,
                        state.title_font,
                        state.small_font,
                    ] {
                        if !f.is_invalid() {
                            let _ = DeleteObject(HGDIOBJ(f.0));
                        }
                    }
                    if !state.header_brush.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(state.header_brush.0));
                    }
                    if !state.bg_brush.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(state.bg_brush.0));
                    }
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 居中到主屏的工作区。构造时位置是 0,0，不挪一下会从左上角跳出来。
unsafe fn center(hwnd: HWND) {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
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
        let w = px(WINDOW_W);
        let h = px(WINDOW_H);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}
