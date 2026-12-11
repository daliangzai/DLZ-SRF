//! 悬浮状态栏：屏幕右下角一个不抢焦点的小方块，显示「中/英」和「全/半」。
//!
//! 窗口和候选窗一样直接开在 TIP 所在的进程里：不用服务进程、不用 IPC。
//! 代价是「哪个应用有焦点，就由哪个应用的 TIP 画」——所以焦点离开时把它藏起来
//! （`focus_changed` 里做），否则两个应用各留一个实例，位置完全重叠，
//! 点到的却是上一个应用的窗口。
//!
//! 位置固定在主屏工作区右下角，不记忆拖动：状态栏是「看一眼」的东西，
//! 每次换应用都回到同一个位置反而更好找。要自定义位置时再引入持久化。

use srf_config::Appearance;
use srf_config::color::Color;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    DrawTextW, EndPaint, FillRect, GetDC, GetMonitorInfoW, GetTextExtentPoint32W, HFONT, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HTCLIENT, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Result, w};

use crate::candidate_window::{blend_over, colorref, create_font, system_dark};

/// windows crate 没导出这个常量（WinUser.h 里是 0x02A3）。
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 点状态栏时做什么。参数是哪一格：`0` 中/英，`1` 全/半。
///
/// 两格各管各的，点左边切输入法、点右边切全角，不用先想「这块是干什么的」。
type ToggleHandler = fn(u32);

fn toggle_handler() -> &'static Mutex<Option<ToggleHandler>> {
    static HANDLER: OnceLock<Mutex<Option<ToggleHandler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

/// 注册点击回调。传 `None` 取消。
pub fn set_toggle_handler(handler: Option<ToggleHandler>) {
    if let Ok(mut slot) = toggle_handler().lock() {
        *slot = handler;
    }
}

pub struct StatusBar {
    hwnd: HWND,
    state: *mut BarState,
}

struct BarState {
    chinese: bool,
    full_width: bool,
    width: i32,
    height: i32,
    corner: i32,
    font_size: i32,
    font_family: Vec<u16>,
    /// 缓存字体：只在字号/字体名变化时重建
    font: HFONT,
    font_size_built: i32,
    /// 两个字的绘制区域：中/英、全/半
    rects: [RECT; 2],
    bg: Color,
    fg: Color,
    /// 未激活的那一半用的压暗颜色
    dim: Color,
    accent: Color,
    /// 圆角区域是按什么尺寸建的
    rgn_size: (i32, i32),
    /// 窗口当前矩形，位置没变就不调 SetWindowPos
    pos: RECT,
    visible: bool,
    /// 上次绘制时的那组状态。完全一致就不重排、不重绘：
    /// 每个按键都会走一次 `sync_status_bar`，白算一遍 GDI 文字宽度
    /// 就是每键多几十微秒，落在手感上没必要。
    drawn: Option<Drawn>,
    /// 鼠标停在哪一格。悬停时给一格浅底，表示「这里可以点」。
    hover: Option<u32>,
}

/// 影响外观的全部输入，用来判断能不能跳过重绘。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    chinese: bool,
    full_width: bool,
    corner: i32,
    font_size: i32,
    bg: Color,
    fg: Color,
    accent: Color,
}

impl StatusBar {
    /// 建窗。窗口先藏起来，等 `update` + `show`。
    pub fn new() -> Result<Self> {
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("DLZSRF.StatusBar");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // 同一进程里重复激活时类已经存在，失败无所谓
            let _ = RegisterClassW(&wc);

            let state = Box::into_raw(Box::new(BarState {
                chinese: true,
                full_width: false,
                width: 72,
                height: 30,
                corner: 9,
                font_size: 16,
                font_family: "Microsoft YaHei UI".encode_utf16().collect(),
                font: HFONT::default(),
                font_size_built: 0,
                rects: [RECT::default(); 2],
                bg: Color::rgba(28, 28, 30, 1.0),
                fg: Color::rgb(236, 236, 241),
                dim: Color::rgb(128, 128, 138),
                accent: Color::rgb(10, 132, 255),
                rgn_size: (0, 0),
                pos: RECT::default(),
                visible: false,
                drawn: None,
                hover: None,
            }));

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                72,
                30,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            Ok(Self { hwnd, state })
        }
    }

    /// 换状态并重排。`chinese` 中文模式，`full_width` 全角。
    ///
    /// 状态和配色全都没变就直接返回：每个按键都会调到这里，
    /// 没必要为「什么都没变」重算一遍字体和文字宽度。
    pub fn update(&mut self, chinese: bool, full_width: bool, appearance: &Appearance) {
        unsafe {
            let dark = system_dark();
            let theme = appearance.theme(dark);
            let base = if theme.is_dark() { 18 } else { 246 };
            // GDI 没有逐像素 alpha，和候选窗一样先把半透明底色压到假定背景上
            let bg = blend_over(appearance.background(dark), base);
            let fg = theme.foreground.unwrap_or_else(|| {
                if theme.is_dark() {
                    Color::rgb(236, 236, 241)
                } else {
                    Color::rgb(28, 28, 30)
                }
            });
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let font_size = (appearance.font_size * dpi as f32 / 96.0).round().max(9.0) as i32;
            let now = Drawn {
                chinese,
                full_width,
                corner: appearance.corner_radius.round() as i32,
                font_size,
                bg,
                fg,
                accent: theme.accent,
            };

            let st = &mut *self.state;
            if st.drawn == Some(now) && !st.font.is_invalid() {
                return;
            }
            st.drawn = Some(now);
            st.chinese = chinese;
            st.full_width = full_width;
            st.corner = now.corner;
            st.bg = bg;
            st.fg = fg;
            st.dim = mix(fg, bg, 0.45);
            st.accent = now.accent;

            let family: Vec<u16> = appearance.font_family.encode_utf16().collect();
            if st.font_family != family {
                st.font_family = family;
                st.font_size_built = 0;
            }
            if st.font_size != font_size {
                st.font_size = font_size;
            }
            layout(self.hwnd);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// 贴到主屏右下角并显示。坐标是屏幕物理像素。
    pub fn show(&mut self) {
        unsafe {
            let st = &mut *self.state;
            let work = primary_work_area();
            let dpi = GetDpiForWindow(self.hwnd).max(96) as i32;
            let margin = (10 * dpi / 96).max(4);
            let x = work.right - st.width - margin;
            let y = work.bottom - st.height - margin;
            let rect = RECT {
                left: x,
                top: y,
                right: x + st.width,
                bottom: y + st.height,
            };
            if rect != st.pos {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    y,
                    st.width,
                    st.height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                st.pos = rect;
            }
            if !st.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                st.visible = true;
            }
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn hide(&self) {
        unsafe {
            let st = &mut *self.state;
            if st.visible {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                st.visible = false;
            }
        }
    }
}

impl Drop for StatusBar {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.state.is_null() {
                let st = Box::from_raw(self.state);
                if !st.font.is_invalid() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(st.font.0));
                }
                drop(st);
                self.state = std::ptr::null_mut();
            }
        }
    }
}

/// 主显示器的可用区域（不含任务栏）。
fn primary_work_area() -> RECT {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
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

/// 按字体实际宽度排两个字，再把窗口收紧到内容大小。
unsafe fn layout(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        // 字体只在字号/字体名变化时重建，和候选窗同一个理由：每键建字体是几百微秒
        if st.font.is_invalid() || st.font_size_built != st.font_size {
            if !st.font.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(st.font.0));
            }
            st.font = create_font(st.font_size, &st.font_family);
            st.font_size_built = st.font_size;
        }

        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(st.font.0));
        // 汉字等宽，量一个「中」就够：「英」「全」「半」的字面宽度相同
        let probe: Vec<u16> = "中".encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &probe, &mut size);
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);

        let cell = size.cx.max(st.font_size / 2);
        let pad_x = (st.font_size as f32 * 0.5).round().max(4.0) as i32;
        let gap = (st.font_size as f32 * 0.2).round().max(2.0) as i32;
        let pad_y = (st.font_size as f32 * 0.32).round().max(3.0) as i32;
        st.width = pad_x * 2 + cell * 2 + gap;
        st.height = st.font_size + pad_y * 2;
        st.rects = [
            RECT {
                left: pad_x,
                top: pad_y,
                right: pad_x + cell,
                bottom: pad_y + st.font_size,
            },
            RECT {
                left: pad_x + cell + gap,
                top: pad_y,
                right: pad_x + cell * 2 + gap,
                bottom: pad_y + st.font_size,
            },
        ];
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            // 点状态栏不抢焦点，否则正在打字的窗口会断输入
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                let x = (lparam.0 as i32) & 0xFFFF;
                let st = &mut *state_of(hwnd);
                let cell = if x >= st.rects[1].left {
                    Some(1)
                } else {
                    Some(0)
                };
                if st.hover != cell {
                    st.hover = cell;
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                // 只订阅一次「鼠标离开」，否则每动一像素都要重新订阅
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut track);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let st = &mut *state_of(hwnd);
                if st.hover.is_some() {
                    st.hover = None;
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => LRESULT(0),
            WM_LBUTTONUP => {
                // 命中哪一格：两格之间的缝隙按中线劈开，点缝隙边缘也符合直觉
                let x = (lparam.0 as i32) & 0xFFFF;
                let st = &*state_of(hwnd);
                let split = (st.rects[0].right + st.rects[1].left) / 2;
                let cell = if x >= split { 1 } else { 0 };
                if let Ok(slot) = toggle_handler().lock()
                    && let Some(f) = *slot
                {
                    f(cell as u32);
                }
                LRESULT(0)
            }
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);

        // 圆角只在尺寸变化时重建
        if st.rgn_size != (st.width, st.height) {
            let rgn = CreateRoundRectRgn(
                0,
                0,
                st.width + 1,
                st.height + 1,
                st.corner * 2,
                st.corner * 2,
            );
            SetWindowRgn(hwnd, Some(rgn), true);
            st.rgn_size = (st.width, st.height);
        }

        let bg = CreateSolidBrush(colorref(st.bg));
        let full = RECT {
            left: 0,
            top: 0,
            right: st.width,
            bottom: st.height,
        };
        FillRect(hdc, &full, bg);
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(bg.0));

        let font = if st.font.is_invalid() || st.font_size_built != st.font_size {
            create_font(st.font_size, &st.font_family)
        } else {
            st.font
        };
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);

        // 悬停的那一格给个浅底：不抢眼，但能看出「这里能点」
        if let Some(cell) = st.hover {
            let hi = CreateSolidBrush(colorref(mix(st.accent, st.bg, 0.18)));
            let mut rc = st.rects[cell as usize];
            rc.left -= 2;
            rc.right += 2;
            FillRect(hdc, &rc, hi);
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(hi.0));
        }

        // 中英格：中文用强调色，英文用正常前景色——两格都不会同时压暗，
        // 「现在是中文还是英文」永远有一个明确的视觉锚点。
        // 全角格：开着才用强调色，半角压暗。
        let labels = [
            if st.chinese { "中" } else { "英" },
            if st.full_width { "全" } else { "半" },
        ];
        let colors = [
            if st.chinese { st.accent } else { st.fg },
            if st.full_width { st.accent } else { st.dim },
        ];
        for i in 0..2 {
            SetTextColor(hdc, colorref(colors[i]));
            let mut wide: Vec<u16> = labels[i].encode_utf16().collect();
            let mut rc = st.rects[i];
            DrawTextW(
                hdc,
                &mut wide,
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        SelectObject(hdc, old);
        if font != st.font {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(font.0));
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut BarState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState }
}

/// 把 `a` 按比例 `t` 混进 `b`。`t=1` 全是 `a`，`t=0` 全是 `b`。
fn mix(a: Color, b: Color, t: f32) -> Color {
    let f = |x: u8, y: u8| ((x as f32 * t) + (y as f32 * (1.0 - t))).round() as u8;
    Color::rgb(f(a.r, b.r), f(a.g, b.g), f(a.b, b.b))
}
