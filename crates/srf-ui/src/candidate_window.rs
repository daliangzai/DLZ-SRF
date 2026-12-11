//! 候选窗：一个不抢焦点的置顶小窗，先保证"看得见、跟得上光标"。
//!
//! 用 GDI 画，是因为这条路径零依赖、启动快，在任何进程里都不会因为没显卡而失败。
//! 模糊、液态玻璃这类效果需要 GPU 和逐像素合成，留给后面的独立 UI 进程；
//! 那时候换掉 `paint` 就够，窗口属性和布局逻辑不用动。
//!
//! 点击候选靠一个同线程回调：候选窗与 TIP 在同一个消息循环里，没必要为一次点击
//! 引入跨进程消息。UI 进程化时把回调换成 PostMessage 即可。

use srf_config::Appearance;
use srf_config::color::Color;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateRoundRectRgn,
    CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, DrawTextW, EndPaint,
    FF_DONTCARE, FW_NORMAL, FillRect, GetDC, GetTextExtentPoint32W, HFONT, HGDIOBJ, InvalidateRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HTCLIENT, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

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

/// 候选窗句柄。
pub struct CandidateWindow {
    hwnd: HWND,
    state: *mut WindowState,
}

struct WindowState {
    items: Vec<String>,
    rects: Vec<RECT>,
    hint: String,
    width: i32,
    height: i32,
    corner: i32,
    font_size: i32,
    font_family: Vec<u16>,
    bg: Color,
    fg: Color,
    accent: Color,
    /// 当前光标在屏幕上的高度，翻到光标上方时要用
    caret_h: i32,
}

impl CandidateWindow {
    /// 建窗。窗口类只注册一次，窗口先藏起来，等有候选再显示。
    pub fn new() -> Result<Self> {
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("DLZSRF.CandidateWindow");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // 同一进程里重复激活时类已经存在，失败无所谓
            let _ = RegisterClassW(&wc);

            let state = Box::into_raw(Box::new(WindowState {
                items: Vec::new(),
                rects: Vec::new(),
                hint: String::new(),
                width: 240,
                height: 40,
                corner: 10,
                font_size: 18,
                font_family: "Microsoft YaHei UI".encode_utf16().collect(),
                bg: Color::rgba(28, 28, 30, 1.0),
                fg: Color::rgb(236, 236, 241),
                accent: Color::rgb(10, 132, 255),
                caret_h: 0,
            }));

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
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
            Ok(Self { hwnd, state })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 换一批候选并重新排版。窗口大小按实测文字宽度算，不会截断。
    pub fn update(&mut self, items: &[String], hint: &str, appearance: &Appearance) {
        unsafe {
            let st = &mut *self.state;
            st.items = items.to_vec();
            st.hint = hint.to_string();
            st.corner = appearance.corner_radius.round() as i32;
            let theme = appearance.theme(is_system_dark());
            let bg = appearance.background(is_system_dark());
            // GDI 没有逐像素 alpha。底色按 alpha 与假定背景混合，视觉上接近半透明，
            // 真正的模糊/透明要等 GPU 那条路。
            st.bg = blend_over(bg, if theme.is_dark() { 18 } else { 246 });
            st.fg = theme.foreground.unwrap_or_else(|| {
                if theme.is_dark() {
                    Color::rgb(236, 236, 241)
                } else {
                    Color::rgb(28, 28, 30)
                }
            });
            st.accent = theme.accent;
            st.font_family = appearance.font_family.encode_utf16().collect();
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            st.font_size = (appearance.font_size * dpi as f32 / 96.0).round() as i32;
            layout(self.hwnd);
        }
    }

    /// 显示在光标下方。坐标是屏幕物理像素。
    pub fn show_at(&mut self, caret_x: i32, caret_y: i32, caret_h: i32) {
        unsafe {
            let st = &mut *self.state;
            st.caret_h = caret_h;
            let mut x = caret_x;
            let mut y = caret_y + caret_h + 6;
            let screen_w = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN,
            );
            let screen_h = windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN,
            );
            // 贴右边就左移，贴底就翻到光标上方
            if x + st.width > screen_w {
                x = (screen_w - st.width).max(0);
            }
            if y + st.height > screen_h {
                y = (caret_y - st.height - 4).max(0);
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                st.width,
                st.height,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(Some(self.hwnd), None, true);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.state.is_null() {
                drop(Box::from_raw(self.state));
                self.state = std::ptr::null_mut();
            }
        }
    }
}

/// 按实测宽度排一行，再把窗口收紧到内容大小。
unsafe fn layout(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        let hdc = GetDC(Some(hwnd));
        let font = create_font(st.font_size, &st.font_family);
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);

        let pad = (st.font_size / 3).max(5);
        let gap = pad;
        let mut x = pad;
        st.rects.clear();
        for (i, item) in st.items.iter().enumerate() {
            let label = format!("{}.{}", i + 1, item);
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, wide.as_slice(), &mut size);
            st.rects.push(RECT {
                left: x,
                top: pad,
                right: x + size.cx,
                bottom: pad + size.cy,
            });
            x += size.cx + gap;
            wide.clear();
        }
        let mut hint_w = 0;
        if !st.hint.is_empty() {
            let mut wide: Vec<u16> = st.hint.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, wide.as_slice(), &mut size);
            hint_w = size.cx + gap;
            wide.clear();
        }

        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
        let _ = DeleteObject(HGDIOBJ(font.0));

        st.width = (x + hint_w + pad).max(st.font_size * 4);
        st.height = (st.font_size * 5 / 3).max(pad * 2 + st.font_size) + pad;
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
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
            WM_MOUSEMOVE | WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);

        let rgn = CreateRoundRectRgn(
            0,
            0,
            st.width + 1,
            st.height + 1,
            st.corner * 2,
            st.corner * 2,
        );
        SetWindowRgn(hwnd, Some(rgn), true);

        let bg = CreateSolidBrush(colorref(st.bg));
        let rect = RECT {
            left: 0,
            top: 0,
            right: st.width,
            bottom: st.height,
        };
        FillRect(hdc, &rect, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let font = create_font(st.font_size, &st.font_family);
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);

        for (i, item) in st.items.iter().enumerate() {
            let Some(rc) = st.rects.get(i) else { continue };
            // 首选是空格会上的那个，给它强调色
            SetTextColor(hdc, colorref(if i == 0 { st.accent } else { st.fg }));
            let label = format!("{}.{}", i + 1, item);
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            let mut r = *rc;
            DrawTextW(
                hdc,
                &mut wide,
                &mut r,
                windows::Win32::Graphics::Gdi::DT_LEFT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
            );
        }

        if !st.hint.is_empty() {
            SetTextColor(hdc, colorref(Color::rgb(128, 128, 138)));
            let mut wide: Vec<u16> = st.hint.encode_utf16().collect();
            let mut r = RECT {
                left: (st.width - st.font_size * 4).max(0),
                top: st.rects.first().map(|x| x.top).unwrap_or(0),
                right: st.width - 6,
                bottom: st.height,
            };
            DrawTextW(
                hdc,
                &mut wide,
                &mut r,
                windows::Win32::Graphics::Gdi::DT_RIGHT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
            );
        }

        SelectObject(hdc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut WindowState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState }
}

unsafe fn create_font(size: i32, family: &[u16]) -> HFONT {
    unsafe {
        CreateFontW(
            -size,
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
        )
    }
}

fn colorref(c: Color) -> COLORREF {
    COLORREF((c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16))
}

/// 把带 alpha 的颜色压到一个假定底色上，得到 GDI 能画的不透明颜色。
fn blend_over(c: Color, base: u8) -> Color {
    let a = c.a.clamp(0.0, 1.0);
    let mix = |v: u8| ((v as f32 * a) + (base as f32 * (1.0 - a))).round() as u8;
    Color::rgb(mix(c.r), mix(c.g), mix(c.b))
}

/// 读系统深浅色。读不到按浅色处理。
fn is_system_dark() -> bool {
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
