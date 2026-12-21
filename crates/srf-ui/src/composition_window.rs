//! 拼音条：开启「拼音与候选分窗显示」后，拼音不再写进文档，而是画在这个小窗里。
//!
//! 为什么单独一个窗口，而不是把拼音画在候选窗顶部：候选窗会跟着页数变宽变窄，
//! 拼音跟着它跑，眼睛每按一个键都要重新找一遍。分窗之后拼音条原地不动，
//! 候选在它下面换，和搜狗分窗显示的手感一致。
//!
//! 画法与候选窗共用一套：GDI、圆角区域、同一份配色、同一个字体缓存策略。

use srf_config::Appearance;
use srf_config::color::Color;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetDC, GetTextExtentPoint32W, HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_MOUSEACTIVATE,
    WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Result, w};

use crate::candidate_window::{blend_over, colorref, ensure_topmost, system_dark, work_area};
use crate::fonts;

/// 拼音条窗口句柄。
pub struct CompositionWindow {
    hwnd: HWND,
    state: *mut WindowState,
}

struct WindowState {
    /// 要显示的拼音，已经带音节分隔符（`zhe'ge'ci`）
    text: String,
    /// 插入点在 `text` 里的字符下标
    caret: usize,
    /// 排版后算出的插入点像素位置
    caret_x: i32,
    /// 排版后整串拼音的像素宽度
    text_w: i32,
    width: i32,
    height: i32,
    corner: i32,
    font_size: i32,
    font_family: Vec<u16>,
    font: HFONT,
    font_size_built: i32,
    font_dirty: bool,
    bg: Color,
    fg: Color,
    accent: Color,
    visible: bool,
    rgn_size: (i32, i32),
    pos: RECT,
}

impl CompositionWindow {
    pub fn new() -> Result<Self> {
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("DLZSRF.CompositionWindow");
            let big_icon = crate::icon::class_icon();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                hIcon: big_icon,
                lpszClassName: class,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let state = Box::into_raw(Box::new(WindowState {
                text: String::new(),
                caret: 0,
                caret_x: 0,
                text_w: 0,
                width: 120,
                height: 30,
                corner: 8,
                font_size: 18,
                font_family: fonts::family(fonts::DEFAULT_FAMILY),
                font: HFONT::default(),
                font_size_built: 0,
                font_dirty: true,
                bg: Color::rgba(28, 28, 30, 1.0),
                fg: Color::rgb(236, 236, 241),
                accent: Color::rgb(10, 132, 255),
                visible: false,
                rgn_size: (0, 0),
                pos: RECT::default(),
            }));

            // DPI 意识跟随宿主，理由见 `candidate_window.rs` 建窗处那段注释
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                120,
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

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 排版后的窗口高度。候选窗要按它的高度往下让位。
    pub fn height(&self) -> i32 {
        unsafe { (*self.state).height }
    }

    /// 换拼音串并重新排版。
    pub fn update(&mut self, text: &str, caret: usize, appearance: &Appearance) {
        unsafe {
            let st = &mut *self.state;
            st.text.clear();
            st.text.push_str(text);
            st.caret = caret.min(st.text.chars().count());

            let dark = system_dark();
            let theme = appearance.theme(dark);
            let bg = appearance.background(dark);
            st.bg = blend_over(bg, if theme.is_dark() { 18 } else { 246 });
            st.fg = theme.foreground.unwrap_or_else(|| {
                if theme.is_dark() {
                    Color::rgb(236, 236, 241)
                } else {
                    Color::rgb(28, 28, 30)
                }
            });
            st.accent = theme.accent;

            let family = fonts::family(&appearance.ui_family);
            if st.font_family != family {
                st.font_family = family;
                st.font_dirty = true;
            }
            let dpi_scale = crate::dpi::scale(self.hwnd);
            let size = (appearance.font_size * dpi_scale).round().max(8.0) as i32;
            if st.font_size != size {
                st.font_size = size;
                st.font_dirty = true;
            }
            // 和候选窗同一把尺子：圆角也按 DPI 放大
            st.corner = (appearance.corner_radius * dpi_scale).round() as i32;
            layout(self.hwnd);
        }
    }

    /// 贴着光标显示。坐标与窗口同处一个坐标空间。
    pub fn show_at(&mut self, caret_x: i32, caret_y: i32, caret_h: i32) {
        unsafe {
            let st = &mut *self.state;
            let work = work_area(caret_x, caret_y);
            // 拼音条和候选窗用同一把尺子算留白
            let gap = (4.0 * crate::dpi::scale(self.hwnd)).round() as i32;
            let mut x = caret_x;
            let mut y = caret_y + caret_h + gap;
            if x + st.width > work.right {
                x = (work.right - st.width).max(work.left);
            }
            if y + st.height > work.bottom {
                // 光标在屏幕最下面：拼音条翻到光标上方
                y = (caret_y - st.height - gap).max(work.top);
            }
            let rect = RECT {
                left: x,
                top: y,
                right: x + st.width,
                bottom: y + st.height,
            };
            if rect != st.pos {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    st.width,
                    st.height,
                    SWP_NOACTIVATE,
                );
                st.pos = rect;
            }
            if !st.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                st.visible = true;
            }
            // 候选窗在它下面，但其他置顶窗可能插到两者之间；和候选窗一样复查 z 序
            ensure_topmost(self.hwnd);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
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

impl Drop for CompositionWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.state.is_null() {
                let st = Box::from_raw(self.state);
                if !st.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(st.font.0));
                }
                drop(st);
                self.state = std::ptr::null_mut();
            }
        }
    }
}

/// 按实测宽度收紧窗口，顺带算出插入点的像素位置。
unsafe fn layout(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        if st.font_dirty || st.font.is_invalid() {
            if !st.font.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(st.font.0));
            }
            st.font = fonts::create(st.font_size, &st.font_family);
            st.font_size_built = st.font_size;
            st.font_dirty = false;
        }

        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(st.font.0));
        SetBkMode(hdc, TRANSPARENT);

        let pad = (st.font_size / 3).max(5);
        let wide: Vec<u16> = st.text.encode_utf16().collect();
        let mut size = SIZE::default();
        if !wide.is_empty() {
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
        }
        // 插入点左边的宽度：按字符边界切出来的前缀量一遍
        let head: String = st.text.chars().take(st.caret).collect();
        let head_wide: Vec<u16> = head.encode_utf16().collect();
        let mut head_size = SIZE::default();
        if !head_wide.is_empty() {
            let _ = GetTextExtentPoint32W(hdc, &head_wide, &mut head_size);
        }
        st.caret_x = pad + head_size.cx;
        st.text_w = size.cx;

        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);

        let min_width = st.font_size * 4;
        st.width = (size.cx + pad * 2).max(min_width);
        st.height = size.cy.max(st.font_size) + pad * 2;
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            // 点拼音条不该把焦点从正在打字的窗口抢走
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);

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
        let rect = RECT {
            left: 0,
            top: 0,
            right: st.width,
            bottom: st.height,
        };
        FillRect(hdc, &rect, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let font = if st.font.is_invalid() || st.font_size_built != st.font_size {
            fonts::create(st.font_size, &st.font_family)
        } else {
            st.font
        };
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetBkMode(hdc, TRANSPARENT);

        let pad = (st.font_size / 3).max(5);
        SetTextColor(hdc, colorref(st.fg));
        let mut wide: Vec<u16> = st.text.encode_utf16().collect();
        let mut r = RECT {
            left: pad,
            top: pad,
            right: st.width - pad,
            bottom: st.height - pad,
        };
        DrawTextW(
            hdc,
            &mut wide,
            &mut r,
            windows::Win32::Graphics::Gdi::DT_LEFT | windows::Win32::Graphics::Gdi::DT_SINGLELINE,
        );

        // 下划线：和组字写进文档时那条线一个意思，告诉用户「这段还没上屏」
        let line = CreateSolidBrush(colorref(st.accent));
        let underline = RECT {
            left: pad,
            top: st.height - pad + 1,
            right: pad + st.text_w,
            bottom: st.height - pad + 3,
        };
        FillRect(hdc, &underline, line);

        // 插入点：左右键在拼音串里挪它，敲字插在它前面
        let caret = RECT {
            left: st.caret_x,
            top: pad,
            right: st.caret_x + 2,
            bottom: st.height - pad,
        };
        FillRect(hdc, &caret, line);
        let _ = DeleteObject(HGDIOBJ(line.0));

        SelectObject(hdc, old_font);
        if font != st.font {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut WindowState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState }
}
