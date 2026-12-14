//! 设置界面：一个普通 Win32 窗口 + 原生控件。
//!
//! 为什么用原生控件而不是自绘：设置窗口不在打字路径上，一周打开一次，没有性能
//! 压力。原生按钮、复选框、编辑框自带键盘导航、高对比度主题、输入法友好，代码量
//! 也只有自绘方案的一半。
//!
//! 与运行中的输入法怎么同步：保存时写 `config.toml`，再给引擎发一个退出事件。
//! TIP 每次按键最多每秒 stat 一次配置文件，发现变了就整份换掉（字号、每页候选数、
//! 中文标点立刻生效）；引擎被重新拉起时读的是新配置（模糊音、纠错、词库路径）。

use std::path::PathBuf;

use srf_config::{BackdropMode, Settings};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteObject, FF_DONTCARE, FW_NORMAL, GET_STOCK_OBJECT_FLAGS, GetStockObject,
    HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, SetBkMode, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, FindWindowW, GWLP_USERDATA, GetDlgItem, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextW, HMENU, MB_ICONERROR, MB_ICONINFORMATION, MSG, MessageBoxW,
    PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_SETFONT,
    WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{PCWSTR, Result, w};

// ---- 控件风格常量 ----
// 直接写数值，省得为几个样式位引入 `Win32_UI_Controls` 这一整块 feature。
const WS_CHILD_BIT: u32 = 0x4000_0000;
const WS_VISIBLE_BIT: u32 = 0x1000_0000;
const WS_TABSTOP_BIT: u32 = 0x0001_0000;
const WS_GROUP_BIT: u32 = 0x0002_0000;
const WS_BORDER_BIT: u32 = 0x0080_0000;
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

const CLASS_NAME: PCWSTR = w!("DLZSRF.SettingsWindow");
const WINDOW_W: i32 = 640;
/// 客户区高度按最后一排按钮（y=446、高 30）加 12 像素留白，再补上标题栏与边框。
const WINDOW_H: i32 = 560;

struct WindowState {
    settings: Settings,
    path: PathBuf,
    font: HFONT,
}

/// 已经开着的那份设置窗口。托盘点第二次时把它顶到前面，不再开第二个。
pub fn existing() -> Option<HWND> {
    unsafe {
        FindWindowW(CLASS_NAME, PCWSTR::null())
            .ok()
            .filter(|hwnd| !hwnd.is_invalid())
    }
}

/// 打开设置窗口并阻塞到关闭。由 `srf settings` 调用。
pub fn show() -> Result<()> {
    unsafe {
        // 独立进程，可以随便改 DPI 意识；失败也无所谓，只是缩放不对
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(None)?;
        // 按主屏缩放铺窗口。不这么做，175% 缩放的笔记本上整个界面会挤成一小块。
        set_scale(GetDpiForSystem().max(96) as f32 / 96.0);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            // 和原生对话框同一个底色，静态控件才不会出现色块
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as isize as *mut core::ffi::c_void),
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
        }));

        let hwnd = CreateWindowExW(
            Default::default(),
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
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                WS_CHILD_BIT | WS_VISIBLE_BIT | style,
            ),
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

unsafe fn button(parent: HWND, text: &str, id: i32, x: i32, y: i32, width: i32) {
    unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            BS_PUSHBUTTON | WS_TABSTOP_BIT,
            id,
            x,
            y,
            width,
            30,
        );
    }
}

unsafe fn group(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            BS_GROUPBOX | WS_GROUP_BIT,
            0,
            x,
            y,
            w,
            h,
        );
    }
}

/// 把配置值灌进控件。初次建窗和「恢复默认」共用。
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
        return String::new();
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
unsafe fn build_controls(hwnd: HWND, state: &mut WindowState) {
    unsafe {
        // ---- 输入引擎 ----
        group(hwnd, "输入引擎", 16, 8, 592, 180);
        label(hwnd, "每页候选数", 32, 36, 90);
        edit(hwnd, ID_PAGE_SIZE, 126, 32, 52, true);
        checkbox(
            hwnd,
            "中英混输（候选末尾附原样英文）",
            ID_MIXED_EN,
            310,
            34,
            280,
        );

        checkbox(
            hwnd,
            "模糊音（zh=z / ch=c / ing=in…）",
            ID_FUZZY,
            32,
            64,
            270,
        );
        checkbox(
            hwnd,
            "智能纠错（打错一个字母也能猜对）",
            ID_CORRECTION,
            310,
            64,
            280,
        );
        checkbox(hwnd, "词频学习（记住选过的词）", ID_LEARNING, 32, 92, 270);
        checkbox(hwnd, "中文标点（，。；：？）", ID_PUNCT, 310, 92, 250);
        checkbox(
            hwnd,
            "默认全角（Shift+Space 可切换）",
            ID_WIDTH,
            32,
            120,
            340,
        );
        checkbox(hwnd, "整句搭配（语言模型）", ID_GRAMMAR, 380, 120, 210);
        checkbox(
            hwnd,
            "时间感知排序（早上先出「早上」）",
            ID_TIME_AWARE,
            32,
            148,
            300,
        );

        // ---- 外观 ----
        group(hwnd, "候选窗外观", 16, 196, 592, 158);
        checkbox(hwnd, "跟随系统深浅色", ID_FOLLOW, 32, 224, 170);
        checkbox(hwnd, "背景模糊", ID_BLUR, 212, 224, 140);
        checkbox(hwnd, "显示页码", ID_PAGE_HINT, 362, 224, 140);
        checkbox(hwnd, "横排候选", ID_HORIZONTAL, 32, 252, 140);
        checkbox(hwnd, "拼音与候选分窗显示", ID_SPLIT, 212, 252, 200);

        label(hwnd, "不透明度", 32, 284, 70);
        edit(hwnd, ID_OPACITY, 104, 280, 60, false);
        label(hwnd, "模糊半径", 190, 284, 70);
        edit(hwnd, ID_BLUR_RADIUS, 262, 280, 60, false);
        label(hwnd, "圆角", 346, 284, 40);
        edit(hwnd, ID_CORNER, 390, 280, 60, false);

        label(hwnd, "字体", 32, 316, 40);
        edit(hwnd, ID_FONT, 76, 312, 180, false);
        label(hwnd, "字号", 274, 316, 40);
        edit(hwnd, ID_FONT_SIZE, 318, 312, 60, false);

        // ---- 界面与启动 ----
        group(hwnd, "界面与启动", 16, 362, 592, 74);
        checkbox(
            hwnd,
            "开机自启（引擎、面板、托盘，首键不等加载）",
            ID_AUTOSTART,
            32,
            388,
            330,
        );
        checkbox(hwnd, "输入统计（只在本地）", ID_STATS, 372, 388, 230);
        create_child(
            hwnd,
            w!("STATIC"),
            &stats_summary(&state.settings),
            0,
            ID_STATS_LINE,
            372,
            414,
            230,
            20,
        );

        label(
            hwnd,
            &format!("配置文件：{}", state.path.display()),
            32,
            440,
            560,
        );

        button(hwnd, "保存并生效", ID_SAVE, 16, 474, 140);
        button(hwnd, "恢复默认", ID_RESET, 168, 474, 120);
        button(hwnd, "重启引擎", ID_RESTART, 300, 474, 120);
        button(hwnd, "打开配置文件", ID_OPEN, 432, 474, 160);

        // 统一字体。系统默认 GUI 字体在 4K 上偏小，用雅黑 14px。
        let family = wide("Microsoft YaHei UI");
        let font = CreateFontW(
            -((14.0 * scale()).round() as i32),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
            PCWSTR(family.as_ptr()),
        );
        if !font.0.is_null() {
            state.font = font;
            set_font_recursive(hwnd, font);
        }

        populate(hwnd, &state.settings);
    }
}

unsafe fn set_font_recursive(hwnd: HWND, font: HFONT) {
    let mut child = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindow(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GW_CHILD,
        )
        .unwrap_or_default()
    };
    while !child.0.is_null() {
        unsafe {
            SendMessageW(
                child,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            set_font_recursive(child, font);
            child = windows::Win32::UI::WindowsAndMessaging::GetWindow(
                child,
                windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT,
            )
            .unwrap_or_default();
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
            );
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
fn apply_autostart(on: bool, panel: bool) {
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

    // 托盘：设置界面唯一的常规入口，必须在登录时就已经在通知区里。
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
}

unsafe fn on_open_config(state: &WindowState) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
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
            WM_CTLCOLORSTATIC => {
                // 文字透明画在窗口底色上，否则每条标签后面都有一块浅色底
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                SetBkMode(hdc, TRANSPARENT);
                let brush = GetStockObject(GET_STOCK_OBJECT_FLAGS(COLOR_BTNFACE.0));
                LRESULT(brush.0 as isize)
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
                    if !state.font.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(state.font.0));
                    }
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 居中到主屏。构造时位置是 0,0，不挪一下会从左上角跳出来。
unsafe fn center(hwnd: HWND) {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let w = px(WINDOW_W);
        let h = px(WINDOW_H);
        let _ = SetWindowPos(
            hwnd,
            None,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _: COLORREF = COLORREF(0);
}
