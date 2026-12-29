//! 候选窗：一个不抢焦点的置顶小窗，先保证"看得见、跟得上光标"。
//!
//! 用 GDI 画，是因为这条路径零依赖、启动快，在任何进程里都不会因为没显卡而失败。
//! 背景模糊和液态玻璃通过排除自身后抓屏，再在 DIB 像素上合成；
//! 那时候换掉 `paint` 就够，窗口属性和布局逻辑不用动。
//!
//! 点击候选靠一个同线程回调：候选窗与 TIP 在同一个消息循环里，没必要为一次点击
//! 引入跨进程消息。UI 进程化时把回调换成 PostMessage 即可。
//!
//! 打字时每按一个键都要重排一次，所以这里所有能缓存的东西都缓存了：字体跟着
//! (字号, 字体名) 建一次，绘制缓冲按尺寸复用，位置没变就不调
//! `SetWindowPos`。一个键省下的几十微秒，落在手感上就是「跟不跟手」。

use srf_config::BackdropMode;
use srf_config::color::Color;
use srf_config::{AdvancedEffect, Appearance};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateCompatibleDC, CreateDIBSection,
    CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, FillRect, GetDC,
    GetMonitorInfoW, GetStockObject, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
    ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_HREDRAW, CS_VREDRAW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, GW_HWNDPREV, GWLP_USERDATA, GetCursorPos, GetWindow,
    GetWindowLongPtrW, GetWindowRect, HMENU, HTCLIENT, HWND_TOPMOST, IsWindowVisible,
    MA_NOACTIVATE, MB_ICONINFORMATION, MF_SEPARATOR, MF_STRING, MessageBoxW, PostMessageW,
    RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_NULL, WM_PAINT, WM_PRINTCLIENT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

use crate::fonts;

/// 右键菜单项。
const ID_MENU_SETTINGS: usize = 1;
const ID_MENU_ABOUT: usize = 2;
const ID_MENU_HIDE_TRAY: usize = 3;
const ID_MENU_WORD_RAISE: usize = 4;
const ID_MENU_WORD_LOWER: usize = 5;

/// 点击候选的回调。参数是候选在当前页里的下标（0 起）。
type PickHandler = fn(usize);

fn pick_handler() -> &'static Mutex<Option<PickHandler>> {
    static HANDLER: OnceLock<Mutex<Option<PickHandler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

/// 注册点击回调。传 `None` 取消。
///
/// 全局只保留一个：同一台机器同时只有一个输入法在打字，没必要做成多实例。
pub fn set_pick_handler(handler: Option<PickHandler>) {
    if let Ok(mut slot) = pick_handler().lock() {
        *slot = handler;
    }
}

/// 右键候选调权回调：参数是候选在当前页里的下标（0 起）+ 是否提升。
type WeightHandler = fn(usize, bool);

fn weight_handler() -> &'static Mutex<Option<WeightHandler>> {
    static HANDLER: OnceLock<Mutex<Option<WeightHandler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

/// 注册右键调权回调。传 `None` 取消。
pub fn set_weight_handler(handler: Option<WeightHandler>) {
    if let Ok(mut slot) = weight_handler().lock() {
        *slot = handler;
    }
}

fn request_weight(index: usize, raise: bool) {
    if let Ok(slot) = weight_handler().lock() {
        if let Some(f) = *slot {
            f(index, raise);
        }
    }
}

/// 打开会抢焦点的窗口（设置、关于）前的回调：让 TIP 先把当前组字从文档里撤掉。
type DismissHandler = fn();

fn dismiss_handler() -> &'static Mutex<Option<DismissHandler>> {
    static HANDLER: OnceLock<Mutex<Option<DismissHandler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

/// 注册「打开设置前收掉组字」回调。传 `None` 取消。
pub fn set_dismiss_handler(handler: Option<DismissHandler>) {
    if let Ok(mut slot) = dismiss_handler().lock() {
        *slot = handler;
    }
}

fn request_dismiss() {
    if let Ok(slot) = dismiss_handler().lock() {
        if let Some(f) = *slot {
            f();
        }
    }
}

/// 候选窗句柄。
pub struct CandidateWindow {
    hwnd: HWND,
    state: *mut WindowState,
}

struct WindowState {
    items: Vec<String>,
    rects: Vec<RECT>,
    hint: String,
    /// 本页里被高亮的候选下标，方向键移动它
    highlight: usize,
    selection_color_enabled: bool,
    /// 横排（一行排开）还是竖排（每个候选一行）
    horizontal: bool,
    width: i32,
    height: i32,
    corner: i32,
    font_size: i32,
    font_family: Vec<u16>,
    /// 缓存字体：只在字号/字体名变化时重建
    font: HFONT,
    font_size_built: i32,
    /// 页码用的字比候选小一档：页码是辅助信息，跟候选一样大就会抢视线。
    hint_font: HFONT,
    hint_size_built: i32,
    /// 排版时量出来的页码宽高，绘制时直接用，不再各算一遍
    hint_w: i32,
    hint_h: i32,
    /// 字号或字体名变了，下一帧要重建字体
    font_dirty: bool,
    bg: Color,
    fg: Color,
    accent: Color,
    /// 页码提示文字，按底色动态算，固定灰色在自定义底色上会看不清
    hint_color: Color,
    /// 外边框与候选之间的分隔线（配置项）
    border: bool,
    separator: bool,

    /// 窗口此刻是否可见，避免每次都 ShowWindow
    visible: bool,
    /// 窗口当前矩形，位置没变就不调 SetWindowPos
    pos: RECT,
    /// 模糊层。位置/尺寸变了才重抓，其余帧直接复用。
    backdrop: crate::backdrop::Backdrop,
    paint_buffer: crate::backdrop::PaintBuffer,
    /// 这台机器上能不能用模糊：配置开着 + 窗口能把自己排除出截图。
    /// 两个条件缺一个就老老实实刷实色。
    blur_wanted: bool,
    /// 按 DPI 换算过的模糊半径（物理像素）
    blur_radius: i32,
    backdrop_mode: BackdropMode,
    glass: (i32, i32, i32),
    /// 这台机器上模糊到底能不能用（截图排除成功与否），`update` 里再叠上配置开关
    blur_allowed: bool,
    /// 蒙在模糊层上的底色，alpha 就是不透明度
    tint: Color,
    /// 「高级效果」档位：关为静态，其余档位在可见期间按定时器重算背景
    dynamic: AdvancedEffect,
    /// 当前动态背景定时器的间隔（毫秒），0 表示定时器未启动
    timer_ms: u32,
    /// 下一次允许重算背景的时刻，按「高级效果」目标帧率节拍
    dynamic_due: Option<std::time::Instant>,
}

impl CandidateWindow {
    /// 建窗。窗口类只注册一次，窗口先藏起来，等有候选再显示。
    pub fn new() -> Result<Self> {
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("DLZSRF.CandidateWindow");
            let big_icon = crate::icon::class_icon();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                hIcon: big_icon,
                lpszClassName: class,
                ..Default::default()
            };
            // 同一进程里重复激活时类已经存在，失败无所谓
            let _ = RegisterClassW(&wc);

            let state = Box::into_raw(Box::new(WindowState {
                items: Vec::new(),
                rects: Vec::new(),
                hint: String::new(),
                highlight: 0,
                horizontal: true,
                width: 240,
                height: 40,
                corner: 10,
                font_size: 18,
                font_family: fonts::family(fonts::DEFAULT_FAMILY),
                font: HFONT::default(),
                font_size_built: 0,
                hint_font: HFONT::default(),
                hint_size_built: 0,
                hint_w: 0,
                hint_h: 0,
                font_dirty: true,
                bg: Color::rgba(28, 28, 30, 1.0),
                fg: Color::rgb(236, 236, 241),
                accent: Color::rgb(10, 132, 255),
                selection_color_enabled: false,
                hint_color: Color::rgb(128, 128, 138),
                border: true,
                separator: true,

                visible: false,
                pos: RECT::default(),
                backdrop: Default::default(),
                paint_buffer: Default::default(),
                blur_wanted: false,
                blur_radius: 0,
                backdrop_mode: BackdropMode::Solid,
                glass: (3, 8, 50),
                blur_allowed: false,
                tint: Color::rgba(28, 28, 30, 0.9),
                dynamic: AdvancedEffect::Off,
                timer_ms: 0,
                dynamic_due: None,
            }));

            // DPI 意识**跟随宿主**：宿主感知 DPI 时窗口也感知（字清、坐标就是
            // 物理像素）；宿主不感知时窗口也不感知（字被系统拉伸、略糊，但位置
            // 和尺寸都对）。不要在这里偷偷把线程切成「每显示器感知」——窗口和
            // 线程落在两个坐标空间里，SetWindowPos 会被系统再缩放一次，候选窗
            // 跑到离光标 1.75 倍远的地方去。
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                240,
                40,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            // 模糊要抓窗口背后的画面，必须先把这扇窗从截图里摘出去，
            // 否则每次重抓都把上一帧的自己再糊一遍。摘不出去就永远不糊。
            let blur_allowed = crate::backdrop::Backdrop::exclude_from_capture(hwnd);
            if !blur_allowed {
                tracing::info!("候选窗拿不到截图排除能力，背景模糊改成实色");
            }
            (*state).blur_allowed = blur_allowed;
            Ok(Self { hwnd, state })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 把模糊快照原样导出（32 位 BGRA），供 `examples/candidates` 做视觉自检。
    /// 返回是否真的写出了文件。
    pub fn dump_backdrop(&self, path: &std::path::Path) -> bool {
        unsafe { (*self.state).backdrop.dump(path) }
    }

    /// 把窗口按当前的绘制代码渲染到内存位图并导出（32 位 BGRA）。
    ///
    /// 这条路径完全绕开窗口合成：拿到的是 `paint_to` 的输出，也就是「窗口自己
    /// 到底画了什么」。用屏幕截图核对样式时会同时被 DWM、缩放、遮挡干扰，
    /// 这个入口没有那些变量。
    pub fn dump_render(&self, path: &std::path::Path) -> bool {
        unsafe {
            let st = &*self.state;
            let width = st.width.max(1);
            let height = st.height.max(1);
            let screen = GetDC(None);
            if screen.is_invalid() {
                return false;
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = ReleaseDC(None, screen);
                return false;
            };
            let dc = CreateCompatibleDC(Some(screen));
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            // 先刷黑：绘制代码里「没画到的地方」会留下这个颜色，
            // 一眼就能看出是不是有区域漏画了
            let black = CreateSolidBrush(colorref(Color::rgb(0, 0, 0)));
            let rect = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            FillRect(dc, &rect, black);
            let _ = DeleteObject(HGDIOBJ(black.0));

            paint_content(self.hwnd, dc, false);
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
            crate::backdrop::round_pixels(
                std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize),
                width,
                height,
                st.corner,
                st.border.then(|| crate::palette::window_border(st.bg)),
            );

            let len = (width * height) as usize * 4;
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, len);
            // 分层窗口使用预乘 alpha；导出转回普通 BGRA，便于 PNG 工具直接读取。
            for px in pixels.chunks_exact_mut(4) {
                let alpha = px[3] as u32;
                if alpha > 0 {
                    for channel in &mut px[..3] {
                        *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
            }
            let mut ok = std::fs::write(path, &*pixels).is_ok();
            if ok {
                let meta = format!("{width} {height}\n");
                ok = std::fs::write(path.with_extension("size"), meta).is_ok();
            }
            let _ = SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
            let _ = ReleaseDC(None, screen);
            ok
        }
    }

    /// 换一批候选并重新排版。窗口大小按实测文字宽度算，不会截断。
    ///
    /// `highlight` 是本页里要强调的那个，空格上屏的就是它。
    /// `horizontal` 决定横排还是竖排：横排一页一行，竖排每个候选占一行。
    pub fn set_candidate_selection(&mut self, enabled: bool) {
        unsafe {
            (*self.state).selection_color_enabled = enabled;
        }
    }

    pub fn update(
        &mut self,
        items: &[String],
        hint: &str,
        highlight: usize,
        horizontal: bool,
        appearance: &Appearance,
    ) {
        unsafe {
            let st = &mut *self.state;
            // 复用缓冲：每按一个键都重新分配一批 String,GC 压力全落在打字线程上
            st.items.clear();
            st.items.extend(items.iter().cloned());
            st.highlight = highlight.min(st.items.len().saturating_sub(1));
            st.horizontal = horizontal;
            if st.hint != hint {
                st.hint.clear();
                st.hint.push_str(hint);
            }
            // 系统深浅色查一次注册表，别在两个键之间反复查
            let dark = system_dark();
            let theme = appearance.theme(dark);
            let bg = appearance.background(dark);
            // GDI 没有逐像素 alpha：模糊层铺好之后，底色按 alpha 蒙在上面，
            // 拿不到模糊时退回「与假定背景混合」的实色。
            st.bg = blend_over(bg, if theme.is_dark() { 18 } else { 246 });
            // 模糊层上的底色：直接跟着用户在设置里调的不透明度走，不再压一个
            // 固定的下限——那样「调透明」就失效了。系数 0.7 是为了给背后的
            // 模糊留出可见的余地（主题里的 0.85 原本是给实色路径挡内容用的）。
            let mut tint = bg;
            tint.a = if appearance.effective_mode(st.blur_allowed) == BackdropMode::Refraction {
                (bg.a * 0.28).clamp(0.0, 0.35)
            } else {
                (bg.a * 0.7).clamp(0.0, 0.75)
            };
            st.tint = tint;
            st.fg = crate::palette::foreground(
                theme.foreground.unwrap_or_else(|| {
                    if theme.is_dark() {
                        Color::rgb(236, 236, 241)
                    } else {
                        Color::rgb(28, 28, 30)
                    }
                }),
                st.bg,
            );
            st.accent = crate::palette::accent(appearance.accent_color(dark), st.bg);
            st.fg = crate::palette::candidate(appearance, dark, st.bg);
            st.hint_color = crate::palette::hint(st.fg, st.bg, 0.35);
            st.border = appearance.border;
            st.separator = appearance.separator;
            let family = fonts::family(appearance.candidate_family());
            if st.font_family != family {
                st.font_family = family;
                st.font_dirty = true;
                // 页码字也用同一族，换了字族要一起重建
                st.hint_size_built = 0;
            }
            let dpi_scale = crate::dpi::scale(self.hwnd);
            // 圆角也要跟着 DPI 走，否则 175% 下 10px 圆角看起来像直角
            st.corner = (appearance.corner_radius * dpi_scale).round() as i32;
            let size = (appearance.font_size * dpi_scale).round().max(8.0) as i32;
            if st.font_size != size {
                st.font_size = size;
                st.font_dirty = true;
            }
            // 模糊开关：配置里开着、窗口又能把自己排除出截图，才真的糊。
            // 半径按 DPI 换算成物理像素——抓屏抓的是物理像素。
            st.backdrop_mode = appearance.effective_mode(st.blur_allowed);
            st.blur_wanted = st.backdrop_mode != BackdropMode::Solid && st.blur_allowed;
            st.blur_radius = (appearance.blur_radius * dpi_scale).round().max(0.0) as i32;
            st.glass = (
                (appearance.glass_blur_radius * dpi_scale).round() as i32,
                (appearance.glass_refraction * dpi_scale).round() as i32,
                appearance.glass_highlight.round() as i32,
            );
            st.dynamic = appearance.advanced_effect;
            layout(self.hwnd);
            sync_backdrop_timer(self.hwnd, st);
        }
    }

    /// 显示在光标下方。坐标与窗口同处一个坐标空间。
    pub fn show_at(&mut self, caret_x: i32, caret_y: i32, caret_h: i32) {
        // 留白跟着 DPI 走：175% 下固定 6 像素只有 3 个逻辑像素，候选框会贴着光标
        let gap = (6.0 * crate::dpi::scale(self.hwnd)).round() as i32;
        self.show_below(caret_x, caret_y, caret_h, gap);
    }

    /// 同 `show_at`，但可以指定离光标多远。
    ///
    /// 分窗显示时拼音条要先占住光标正下方那一块，候选得再往下让一个拼音条的高度。
    pub fn show_below(&mut self, caret_x: i32, caret_y: i32, caret_h: i32, gap: i32) {
        unsafe {
            let st = &mut *self.state;
            let mut x = caret_x;
            let mut y = caret_y.saturating_add(caret_h).saturating_add(gap);
            // 贴右边就左移，贴底就翻到光标上方。边界按**光标所在那块屏幕**算：
            // 多屏下用主屏尺寸会把副屏上的候选窗硬拽回主屏。
            let work = work_area(caret_x, caret_y);
            if y.saturating_add(st.height) > work.bottom {
                // 翻到光标上方，同样留一道缩放后的缝
                let above = (4.0 * crate::dpi::scale(self.hwnd)).round() as i32;
                y = caret_y.saturating_sub(st.height).saturating_sub(above);
            }
            (x, y) = clamp_to_work_area(x, y, st.width, st.height, &work);
            let rect = RECT {
                left: x,
                top: y,
                right: x + st.width,
                bottom: y + st.height,
            };
            // 位置变了才重抓屏幕。窗口这时还没移动，抓的是「接下来要盖住的那块」
            // 背后原来的画面；因为窗口已把自己排除出截图，就算它此刻正压在那儿，
            // 抓到也不会是自己。
            if st.blur_wanted {
                st.backdrop
                    .refresh(&rect, st.blur_radius, st.tint, st.backdrop_mode, st.glass);
            } else if st.backdrop.is_active() {
                st.backdrop.release();
            }
            if rect != st.pos || !st.visible {
                // 置顶窗之间也有先后：别的置顶窗后出现会排到前面，所以定位时显式
                // 插到置顶带最前（HWND_TOPMOST），不依赖 WS_EX_TOPMOST 的初始位置。
                // 没显示时无条件调一次：建窗用的是 240×40 的占位尺寸，
                // 必须保证「变成可见的那一帧」已经是排版后的尺寸。
                if let Err(err) = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    st.width,
                    st.height,
                    SWP_NOACTIVATE,
                ) {
                    tracing::warn!("候选窗定位失败：{err}");
                }
            }
            if !st.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                st.visible = true;
                // 第一次显示时窗口才真正落到目标显示器上：系统可能按
                // WM_DPICHANGED 的建议矩形改尺寸，或者沿用建窗时的 240×40。
                // 候选框「第一次展开不全、第二次正常」就是这一步留下的。
                // 以实际矩形为准纠正一次，后续每键都会走上面的正常分支。
                let mut actual = RECT::default();
                if GetWindowRect(self.hwnd, &mut actual).is_ok()
                    && ((actual.right - actual.left) != st.width
                        || (actual.bottom - actual.top) != st.height)
                {
                    if let Err(err) = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        x,
                        y,
                        st.width,
                        st.height,
                        SWP_NOACTIVATE,
                    ) {
                        tracing::warn!("候选窗纠正首次尺寸失败：{err}");
                    }
                }
            }
            // DPI 切换或 ShowWindow 后，系统可能把实际矩形调整成另一套尺寸。
            // 以当前线程看到的 GetWindowRect 和 MonitorFromPoint 为同一坐标系复核，
            // 避免缓存“应当在此处”却实际已离屏，后续每键跳过 SetWindowPos。
            let mut actual = RECT::default();
            if GetWindowRect(self.hwnd, &mut actual).is_ok() {
                let bounds = work_area(actual.left, actual.top);
                let (fixed_x, fixed_y) = clamp_to_work_area(
                    actual.left,
                    actual.top,
                    actual.right.saturating_sub(actual.left),
                    actual.bottom.saturating_sub(actual.top),
                    &bounds,
                );
                if fixed_x != actual.left || fixed_y != actual.top {
                    tracing::warn!(
                        "候选窗实际位置超出工作区：({},{})-({},{})，工作区 ({},{})-({},{})，纠正到 ({},{})",
                        actual.left,
                        actual.top,
                        actual.right,
                        actual.bottom,
                        bounds.left,
                        bounds.top,
                        bounds.right,
                        bounds.bottom,
                        fixed_x,
                        fixed_y
                    );
                    if let Err(err) = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        fixed_x,
                        fixed_y,
                        st.width,
                        st.height,
                        SWP_NOACTIVATE,
                    ) {
                        tracing::warn!("候选窗越界纠正失败：{err}");
                    }
                    let _ = GetWindowRect(self.hwnd, &mut actual);
                }
                st.pos = actual;
            } else {
                st.pos = rect;
            }
            // 位置没变时检查实际重叠的遮挡窗口，避免被无关窗口反复拉到顶层。
            ensure_topmost(self.hwnd);
            sync_backdrop_timer(self.hwnd, st);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let st = &mut *self.state;
            if st.visible {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                st.visible = false;
                // 藏起来之后这张快照没用了：一个候选窗宽几百、高一两百，
                // 留着就是几百 KB 白占着。下次显示会重抓。
                st.backdrop.release();
                sync_backdrop_timer(self.hwnd, st);
            }
        }
    }
}

/// 按当前可见状态与「高级效果」档位启动、停止或调整动态背景定时器。
fn sync_backdrop_timer(hwnd: HWND, st: &mut WindowState) {
    let want = if st.visible && st.blur_wanted {
        st.dynamic.interval_ms()
    } else {
        0
    };
    let before = st.timer_ms;
    crate::backdrop::sync_dynamic_timer(hwnd, &mut st.timer_ms, want);
    if st.timer_ms != before {
        st.dynamic_due = None;
    }
}

/// 只有可见窗口确实盖住了候选区域才提升 z 序；不重叠的置顶窗不会引发争抢。
pub(crate) fn ensure_topmost(hwnd: HWND) {
    unsafe {
        let mut area = RECT::default();
        if GetWindowRect(hwnd, &mut area).is_err() {
            return;
        }
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        let mut blocked = false;
        while let Ok(other) = above {
            if IsWindowVisible(other).as_bool() {
                let mut rect = RECT::default();
                if GetWindowRect(other, &mut rect).is_ok() && rects_overlap(&area, &rect) {
                    blocked = true;
                    break;
                }
            }
            above = GetWindow(other, GW_HWNDPREV);
        }
        if !blocked {
            return;
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
}

fn rects_overlap(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

#[cfg(test)]
mod z_order_tests {
    use super::*;

    #[test]
    fn overlap_requires_positive_area() {
        let a = RECT {
            left: 10,
            top: 10,
            right: 40,
            bottom: 40,
        };
        assert!(rects_overlap(
            &a,
            &RECT {
                left: 20,
                top: 20,
                right: 50,
                bottom: 50
            }
        ));
        assert!(!rects_overlap(
            &a,
            &RECT {
                left: 40,
                top: 10,
                right: 60,
                bottom: 30
            }
        ));
        assert!(!rects_overlap(
            &a,
            &RECT {
                left: 0,
                top: 40,
                right: 30,
                bottom: 60
            }
        ));
    }
}

/// 光标、候选窗和工作区必须在同一个调用线程的窗口坐标系中比较。
/// 候选窗比工作区宽时靠左对齐，至少保证前半部分可见。
fn clamp_to_work_area(x: i32, y: i32, width: i32, height: i32, work: &RECT) -> (i32, i32) {
    (
        x.clamp(work.left, work.right.saturating_sub(width).max(work.left)),
        y.clamp(work.top, work.bottom.saturating_sub(height).max(work.top)),
    )
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.state.is_null() {
                crate::backdrop::sync_dynamic_timer(self.hwnd, &mut (*self.state).timer_ms, 0);
            }
            let _ = DestroyWindow(self.hwnd);
            if !self.state.is_null() {
                let st = Box::from_raw(self.state);
                if !st.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(st.font.0));
                }
                if !st.hint_font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(st.hint_font.0));
                }
                drop(st);
                self.state = std::ptr::null_mut();
            }
        }
    }
}

/// 取光标所在显示器的可用区域（不含任务栏）。
pub(crate) fn work_area(x: i32, y: i32) -> RECT {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            return info.rcWork;
        }
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }
}

/// 按实测宽度排版，再把窗口收紧到内容大小。
///
/// 横排：一页一行，候选首尾相接；竖排：每个候选一行，序号与文字左对齐。
/// 两条路都不截断文字，宽度按最长的那一条算。
unsafe fn layout(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        // 字体只在字号/字体名变化时重建。每键 CreateFontW + DeleteObject 是几十到几百微秒，
        // 落在打字线程上就是可感的顿挫。
        if st.font_dirty || st.font.is_invalid() {
            if !st.font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(st.font.0));
            }
            st.font = fonts::create(st.font_size, &st.font_family);
            st.font_size_built = st.font_size;
            st.font_dirty = false;
        }
        // 页码小一档。字号取候选的 0.74，最少 9 像素——再小在高分屏上就糊了。
        let hint_size = (st.font_size as f32 * 0.74).round().max(9.0) as i32;
        if st.hint_font.is_invalid() || st.hint_size_built != hint_size {
            if !st.hint_font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(st.hint_font.0));
            }
            st.hint_font = fonts::create(hint_size, &st.font_family);
            st.hint_size_built = hint_size;
        }

        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(st.font.0));
        SetBkMode(hdc, TRANSPARENT);

        let pad = (st.font_size / 3).max(5);
        let gap = pad;
        st.rects.clear();
        let mut widest = 0;
        st.hint_w = 0;
        st.hint_h = 0;
        if !st.hint.is_empty() {
            let wide: Vec<u16> = st.hint.encode_utf16().collect();
            let mut size = SIZE::default();
            let old_hint = SelectObject(hdc, HGDIOBJ(st.hint_font.0));
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
            SelectObject(hdc, old_hint);
            st.hint_w = size.cx;
            st.hint_h = size.cy;
        }
        let hint_w = if st.hint_w > 0 { st.hint_w + gap } else { 0 };

        let mut content_w = 0;
        if st.horizontal {
            let mut x = pad;
            for (i, item) in st.items.iter().enumerate() {
                let label = format!("{}.{}", i + 1, item);
                let wide: Vec<u16> = label.encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
                st.rects.push(RECT {
                    left: x,
                    top: pad,
                    right: x + size.cx,
                    bottom: pad + size.cy,
                });
                widest = widest.max(size.cy);
                x += size.cx + gap;
            }
            content_w = x;
        } else {
            // 竖排：先量最长的一行，再按这个宽度排每一行，行与行之间留半个字高
            let line_h = st.font_size + st.font_size / 2;
            let mut widths = Vec::with_capacity(st.items.len());
            for (i, item) in st.items.iter().enumerate() {
                let wide: Vec<u16> = format!("{}.{}", i + 1, item).encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
                widths.push(size.cy);
                content_w = content_w.max(size.cx);
            }
            // 页码挤在右上角，别让它把每行都撑宽
            content_w = content_w.max(hint_w.saturating_sub(gap));
            let mut y = pad;
            for cy in widths {
                // 逐行的 rect 撑满整行宽度：点一行里任何位置都能选中它
                st.rects.push(RECT {
                    left: pad,
                    top: y,
                    right: pad + content_w,
                    bottom: y + cy,
                });
                widest = widest.max(cy);
                y += line_h;
            }
        }

        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);

        if st.horizontal {
            // 只有一两个候选时窗口会窄到几十像素，看着像闪一下。
            // 给个最小宽度，让它在拼音还没敲全的时候也稳得住。
            let min_width = st.font_size * 7;
            st.width = (content_w + hint_w + pad).max(min_width);
            st.height = (widest.max(st.font_size)).max(pad * 2) + pad * 2;
        } else {
            // 竖排的高度由行数决定，行距已经算进每个 rect 的 top；
            // 末行下面留一个 pad 的余量，别让文字贴着圆角
            let last_bottom = st.rects.last().map(|r| r.bottom).unwrap_or(pad);
            st.width = (content_w + hint_w + pad * 2).max(st.font_size * 6);
            st.height = last_bottom + pad * 2;
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            // 动态背景：按「高级效果」档位重算当前区域背后的画面并重绘。
            WM_TIMER if wparam.0 == crate::backdrop::DYNAMIC_TIMER_ID => {
                let st = &mut *state_of(hwnd);
                if st.visible
                    && st.blur_wanted
                    && crate::backdrop::dynamic_due(&mut st.dynamic_due, st.dynamic.fps())
                {
                    let rect = st.pos;
                    if st.backdrop.refresh_forced(
                        &rect,
                        st.blur_radius,
                        st.tint,
                        st.backdrop_mode,
                        st.glass,
                    ) {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                LRESULT(0)
            }
            // 点候选窗不抢焦点，否则正在打字的窗口会断输入
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let st = &*state_of(hwnd);
                let hit = st
                    .rects
                    .iter()
                    .position(|r| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
                if let Some(idx) = hit {
                    if let Ok(slot) = pick_handler().lock() {
                        if let Some(f) = *slot {
                            f(idx);
                        }
                    }
                }
                LRESULT(0)
            }
            // 右键：设置界面还开得出来的两条路之一（另一条是托盘图标）。
            // 用户把托盘图标藏了以后，这里是唯一入口，所以菜单必须一直可用。
            WM_RBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let st = &*state_of(hwnd);
                let hit = st
                    .rects
                    .iter()
                    .position(|r| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom);
                show_context_menu(hwnd, hit);
                LRESULT(0)
            }
            WM_MOUSEMOVE | WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            // 拖到另一块缩放不同的屏上：字号、圆角、模糊半径都要按新 DPI 重量。
            // 先记下系统建议的矩形（它已经按新 DPI 换算过），下一次 update
            // 会按新字号重新排版并把窗口尺寸改到实测值。
            WM_DPICHANGED => {
                let st = &mut *state_of(hwnd);
                let suggested = &*(lparam.0 as *const RECT);
                st.pos = *suggested;
                st.font_dirty = true;
                let _ = InvalidateRect(Some(hwnd), None, false);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            // 离屏渲染：截图工具、任务栏预览、以及本仓库的排版自检都会走这条。
            // 少了它这些工具只能拿到一片空白，看图验排版就没法做。
            WM_PRINTCLIENT => {
                paint_to(hwnd, HDC(wparam.0 as *mut _));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        // 暂时移出缓冲，paint_to 会重新访问窗口状态，避免持有重叠的可变引用。
        let (width, height, mut buffer) = {
            let st = &mut *state_of(hwnd);
            (st.width, st.height, std::mem::take(&mut st.paint_buffer))
        };
        let st = &*state_of(hwnd);
        let corner = st.corner;
        let border = st.border.then(|| crate::palette::window_border(st.bg));
        if !buffer.paint_layered(hwnd, width, height, corner, border, |dc| {
            paint_content(hwnd, dc, false)
        }) {
            buffer.paint(hdc, width, height, |dc| paint_to(hwnd, dc));
        }
        (*state_of(hwnd)).paint_buffer = buffer;
        let _ = EndPaint(hwnd, &ps);
    }
}

/// 候选窗右键菜单。
///
/// 三项：设置、隐藏托盘图标、关于。候选窗是输入法唯一「常驻可见」的界面，
/// 菜单越短越不会误点；翻页、选词这些高频操作都在键盘上。
unsafe fn show_context_menu(hwnd: HWND, hit: Option<usize>) {
    unsafe {
        let word = hit.and_then(|i| {
            let st = &*state_of(hwnd);
            st.items.get(i).cloned()
        });
        let Some(menu) = build_context_menu(tray_icon_visible(), word.as_deref()) else {
            return;
        };

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // 不设前台窗口，点菜单外面不会自动收起。候选窗是 NOACTIVATE 的，
        // 抢前台会打断正在打字的窗口，所以宁可接受这个小毛病。
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        // 不补这条空消息，下一次右键要连点两下才弹得出来
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        match cmd.0 as usize {
            ID_MENU_SETTINGS => {
                // 设置窗口会抢走焦点。先让 TIP 把文档里的组字撤掉，不然焦点切换
                // 时组字对象可能先被清掉，刚打的拼音就留在文档里像上了屏。
                request_dismiss();
                crate::settings_window::open();
            }
            ID_MENU_HIDE_TRAY => hide_tray_icon(),
            ID_MENU_ABOUT => {
                request_dismiss();
                show_about(hwnd);
            }
            ID_MENU_WORD_RAISE => {
                if let Some(idx) = hit {
                    request_weight(idx, true);
                }
            }
            ID_MENU_WORD_LOWER => {
                if let Some(idx) = hit {
                    request_weight(idx, false);
                }
            }
            _ => {}
        }
    }
}

/// 拼出右键菜单。抽成单独的函数是为了能在自检里数菜单项：
/// `TrackPopupMenu` 会阻塞到用户选完，自动化测不了，但「该有的项在不在」
/// 可以在它之前验证。
///
/// `show_tray` 为假时不再出现「隐藏托盘图标」：已经藏了还提供「隐藏」是废话。
unsafe fn build_context_menu(show_tray: bool, word: Option<&str>) -> Option<HMENU> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        // 右键点中的候选：允许就地提升/降低权重，作用于该候选
        if let Some(word) = word.filter(|w| !w.is_empty()) {
            let shown: String = word.chars().take(12).collect();
            let raise = format!("提升「{shown}」权重(&U)");
            let lower = format!("降低「{shown}」权重(&D)");
            append_menu(&menu, ID_MENU_WORD_RAISE, &raise);
            append_menu(&menu, ID_MENU_WORD_LOWER, &lower);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let _ = AppendMenuW(menu, MF_STRING, ID_MENU_SETTINGS, w!("设置(&S)..."));
        // 托盘图标只负责「打开设置」这一件事。这里给一条就地关掉的路，
        // 免得为了一件小事再进一趟设置窗。
        if show_tray {
            let _ = AppendMenuW(menu, MF_STRING, ID_MENU_HIDE_TRAY, w!("隐藏托盘图标(&T)"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_MENU_ABOUT, w!("关于 DLZ-SRF(&A)..."));
        Some(menu)
    }
}

unsafe fn append_menu(menu: &HMENU, id: usize, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = unsafe { AppendMenuW(*menu, MF_STRING, id, PCWSTR(wide.as_ptr())) };
}
/// 配置里「显示托盘图标」是否还开着。读不到配置时当作开着：多一个入口
/// 总比让用户找不到设置强。
fn tray_icon_visible() -> bool {
    srf_config::Settings::load_or_create(&srf_config::Settings::default_path())
        .map(|s| s.app.tray_icon)
        .unwrap_or(true)
}

/// 就地关掉托盘图标：改配置 + 让托盘进程撤图标退出。
///
/// 只动 `app.tray_icon` 这一个字段，其余配置原样写回。设置窗开着的话它
/// 下次保存会覆盖这一项，属于可接受的边界——两个入口同时动同一份配置本来
/// 就少见，而且都是「用户刚点的」。
fn hide_tray_icon() {
    let path = srf_config::Settings::default_path();
    if let Ok(mut settings) = srf_config::Settings::load_or_create(&path) {
        settings.app.tray_icon = false;
        if let Err(err) = settings.save(&path) {
            tracing::warn!("隐藏托盘图标时写配置失败：{err}");
            return;
        }
    }
    crate::tray::request_close();
}

unsafe fn show_about(hwnd: HWND) {
    unsafe {
        let text = format!(
            "DLZ-SRF 中文输入法 {}\n\n托盘图标被隐藏时，右键候选窗就能回到设置。\n配置文件：{}",
            env!("CARGO_PKG_VERSION"),
            srf_config::Settings::default_path().display()
        );
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        MessageBoxW(
            Some(hwnd),
            PCWSTR(wide.as_ptr()),
            w!("关于 DLZ-SRF"),
            MB_ICONINFORMATION,
        );
    }
}

/// 给 WM_PRINTCLIENT 与资源不足时的普通 GDI 路径提供不透明画面。
unsafe fn paint_to(hwnd: HWND, hdc: HDC) {
    unsafe { paint_content(hwnd, hdc, true) }
}

unsafe fn paint_content(hwnd: HWND, hdc: HDC, gdi_border: bool) {
    unsafe {
        let st = &mut *state_of(hwnd);

        let rect = RECT {
            left: 0,
            top: 0,
            right: st.width,
            bottom: st.height,
        };
        // 有模糊层就铺模糊层（底色已经烘在里面），没有就照老样子刷实色。
        if !st.backdrop.draw(hdc) {
            let bg = CreateSolidBrush(colorref(st.bg));
            FillRect(hdc, &rect, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
        }

        // 外边框：模糊层在浅色桌面上边界会糊掉，描一圈细线界定窗口范围。
        // 屏幕路径在 PaintBuffer 中合成平滑边框；普通 DC 路径使用 GDI 描边。
        if st.border && gdi_border {
            let pen = CreatePen(PS_SOLID, 1, colorref(crate::palette::window_border(st.bg)));
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            // 收进 1 像素：GDI 的线以坐标为中心，画到 `width` 上会被裁掉一半。
            let _ = RoundRect(
                hdc,
                0,
                0,
                st.width - 1,
                st.height - 1,
                st.corner * 2,
                st.corner * 2,
            );
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        // 候选之间的分隔线：只在横排时画竖线，上下各留 22%，不顶到边。
        // 竖排的每一行本身就是分隔，再加横线会显得表格式。
        if st.separator && st.horizontal {
            let color = mix(st.fg, st.bg, 0.84);
            for pair in st.rects.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let x = (a.right + b.left) / 2;
                let inset = (st.height as f32 * 0.22).round() as i32;
                let pen = CreatePen(PS_SOLID, 1, colorref(color));
                let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                let _ = windows::Win32::Graphics::Gdi::MoveToEx(hdc, x, inset, None);
                let _ = windows::Win32::Graphics::Gdi::LineTo(hdc, x, st.height - inset);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }

        let font = if st.font.is_invalid() || st.font_size_built != st.font_size {
            fonts::create(st.font_size, &st.font_family)
        } else {
            st.font
        };
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);

        for (i, item) in st.items.iter().enumerate() {
            let Some(rc) = st.rects.get(i) else { continue };
            // 保留方向键选词与空格上屏行为，所有候选统一着色。
            SetTextColor(
                hdc,
                colorref(crate::palette::candidate_item(
                    st.fg,
                    st.accent,
                    st.selection_color_enabled,
                    st.highlight,
                    i,
                )),
            );
            let label = format!("{}.{}", i + 1, item);
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            let mut r = *rc;
            crate::text_render::draw_text(
                hdc,
                &mut wide,
                &mut r,
                windows::Win32::Graphics::Gdi::DT_LEFT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
            );
        }

        if !st.hint.is_empty() {
            SetTextColor(hdc, colorref(st.hint_color));
            let mut wide: Vec<u16> = st.hint.encode_utf16().collect();
            // 页码用比候选小一档的字，宽度取排版时量好的那一份。
            let hint_font = st.hint_font;
            let old_hint = SelectObject(hdc, HGDIOBJ(hint_font.0));
            // 横排时页码靠右居中；竖排时窗口很高，页码要留在顶端那一行，
            // 不能让 DT_SINGLELINE 把它垂直居中到整窗中间。
            let (top, bottom) = if st.horizontal {
                (
                    st.rects.first().map(|x| x.top).unwrap_or(0),
                    st.rects.first().map(|x| x.bottom).unwrap_or(st.height),
                )
            } else {
                (
                    st.rects.first().map(|x| x.top).unwrap_or(0),
                    (st.hint_h + 8).max(st.hint_h),
                )
            };
            let mut r = RECT {
                left: (st.width - st.hint_w - 8).max(0),
                top,
                right: st.width - 6,
                bottom,
            };
            crate::text_render::draw_text(
                hdc,
                &mut wide,
                &mut r,
                windows::Win32::Graphics::Gdi::DT_RIGHT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                    | windows::Win32::Graphics::Gdi::DT_VCENTER,
            );
            SelectObject(hdc, old_hint);
        }

        SelectObject(hdc, old_font);
        if font != st.font {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut WindowState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState }
}

pub(crate) fn colorref(c: Color) -> COLORREF {
    COLORREF((c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16))
}

/// 两色按 `t` 混（0 = 全 `a`，1 = 全 `b`）。GDI 没有 alpha，半透明色都预混成实色。
pub(crate) fn mix(a: Color, b: Color, t: f32) -> Color {
    crate::palette::mix(a, b, t)
}

/// 把带 alpha 的颜色压到一个假定底色上，得到 GDI 能画的不透明颜色。
pub(crate) fn blend_over(c: Color, base: u8) -> Color {
    let a = c.a.clamp(0.0, 1.0);
    let mix = |v: u8| ((v as f32 * a) + (base as f32 * (1.0 - a))).round() as u8;
    Color::rgb(mix(c.r), mix(c.g), mix(c.b))
}

/// 读系统深浅色。结果缓存 3 秒：这个值只在用户手动切换主题时变，
/// 而每次按键都要用它算配色，每键两次开注册表太贵。
pub(crate) fn system_dark() -> bool {
    static CACHE: OnceLock<Mutex<(i64, bool)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new((0, false)));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if let Ok(mut slot) = cache.lock() {
        if slot.0 != 0 && now - slot.0 < 3 {
            return slot.1;
        }
        let dark = read_system_dark();
        *slot = (now, dark);
        return dark;
    }
    read_system_dark()
}

fn read_system_dark() -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    unsafe {
        let mut key = HKEY::default();
        let path = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, Some(0), KEY_QUERY_VALUE, &mut key).is_err() {
            return false;
        }
        let mut data = [0u8; 4];
        let mut size = 4u32;
        let mut kind = REG_DWORD;
        let ok = RegQueryValueExW(
            key,
            w!("AppsUseLightTheme"),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        ok && u32::from_le_bytes(data) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};

    #[test]
    fn layered_candidate_presents_with_custom_color() {
        let mut win = CandidateWindow::new().unwrap();
        let mut appearance = Appearance::default();
        appearance.enable_blur = false;
        appearance.candidate_color = Some(Color::rgb(255, 128, 0));
        win.set_candidate_selection(true);
        win.update(&["中国".into(), "中文".into()], "1/2", 1, true, &appearance);
        unsafe {
            let st = &*win.state;
            assert_ne!(st.fg, Color::rgb(255, 128, 0));
            assert_eq!(
                st.accent,
                crate::palette::accent(appearance.accent_color(system_dark()), st.bg)
            );
            assert!(st.selection_color_enabled);
            let mut buffer = crate::backdrop::PaintBuffer::default();
            assert!(buffer.paint_layered(
                win.hwnd,
                st.width,
                st.height,
                st.corner,
                Some(crate::palette::window_border(st.bg)),
                |dc| paint_content(win.hwnd, dc, false)
            ));
        }
    }

    /// 把菜单读成「命令 ID 序列」，分隔符记作 -1。
    unsafe fn ids(menu: HMENU) -> Vec<i32> {
        unsafe {
            let n = GetMenuItemCount(Some(menu));
            (0..n).map(|i| GetMenuItemID(menu, i) as i32).collect()
        }
    }

    #[test]
    fn menu_has_settings_and_about_always() {
        let menu = unsafe { build_context_menu(false, None) }.expect("建菜单");
        let items = unsafe { ids(menu) };
        let _ = unsafe { DestroyMenu(menu) };
        assert!(items.contains(&(ID_MENU_SETTINGS as i32)), "{items:?}");
        assert!(items.contains(&(ID_MENU_ABOUT as i32)), "{items:?}");
        assert!(
            !items.contains(&(ID_MENU_HIDE_TRAY as i32)),
            "托盘已经藏了还提供「隐藏」是废话: {items:?}"
        );
        assert!(!items.contains(&(ID_MENU_WORD_RAISE as i32)), "{items:?}");
        assert!(!items.contains(&(ID_MENU_WORD_LOWER as i32)), "{items:?}");
    }

    #[test]
    fn menu_offers_hiding_the_tray_only_when_it_is_visible() {
        let menu = unsafe { build_context_menu(true, None) }.expect("建菜单");
        let items = unsafe { ids(menu) };
        let _ = unsafe { DestroyMenu(menu) };
        assert!(items.contains(&(ID_MENU_HIDE_TRAY as i32)), "{items:?}");
    }

    #[test]
    fn menu_on_a_candidate_offers_raise_and_lower_weight() {
        let menu = unsafe { build_context_menu(false, Some("你好")) }.expect("建菜单");
        let items = unsafe { ids(menu) };
        let _ = unsafe { DestroyMenu(menu) };
        assert!(items.contains(&(ID_MENU_WORD_RAISE as i32)), "{items:?}");
        assert!(items.contains(&(ID_MENU_WORD_LOWER as i32)), "{items:?}");
        assert!(items.contains(&(ID_MENU_SETTINGS as i32)), "{items:?}");
        assert!(items.contains(&(ID_MENU_ABOUT as i32)), "{items:?}");
    }

    #[test]
    fn candidate_stays_on_screen_near_edges() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 3200,
            bottom: 1950,
        };
        assert_eq!(clamp_to_work_area(3000, 1900, 900, 54, &work), (2300, 1896));
        assert_eq!(clamp_to_work_area(-100, -20, 900, 54, &work), (0, 0));
        // 比工作区更宽时保留起始部分；负坐标的副屏不被拉回主屏。
        let secondary = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(
            clamp_to_work_area(-30, 1000, 2100, 100, &secondary),
            (-1920, 980)
        );
    }
}
