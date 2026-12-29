//! 拼音条：开启「拼音与候选分窗显示」后，拼音不再写进文档，而是画在这个小窗里。
//!
//! 为什么单独一个窗口，而不是把拼音画在候选窗顶部：候选窗会跟着页数变宽变窄，
//! 拼音跟着它跑，眼睛每按一个键都要重新找一遍。分窗之后拼音条原地不动，
//! 候选在它下面换，和搜狗分窗显示的手感一致。
//!
//! 画法与候选窗共用一套：GDI、圆角区域、同一份配色、同一个字体缓存策略。

use srf_config::BackdropMode;
use srf_config::color::Color;
use srf_config::{AdvancedEffect, Appearance};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    GetDC, GetStockObject, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ, InvalidateRect, NULL_BRUSH,
    PAINTSTRUCT, PS_SOLID, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_MOUSEACTIVATE,
    WM_PAINT, WM_PRINTCLIENT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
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
    /// 与候选窗同一套背景效果：模糊 / 亚克力 / 液态玻璃。
    border: bool,
    backdrop: crate::backdrop::Backdrop,
    paint_buffer: crate::backdrop::PaintBuffer,
    blur_wanted: bool,
    blur_radius: i32,
    backdrop_mode: BackdropMode,
    glass: (i32, i32, i32),
    blur_allowed: bool,
    /// 蒙在模糊层上的底色，alpha 就是不透明度
    tint: Color,
    /// 「高级效果」档位：关为静态，其余档位在可见期间按定时器重算背景
    dynamic: AdvancedEffect,
    /// 当前动态背景定时器的间隔（毫秒），0 表示未启动
    timer_ms: u32,
    /// 下一次允许重算背景的时刻，按「高级效果」目标帧率节拍
    dynamic_due: Option<std::time::Instant>,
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
                border: true,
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
            // 和候选窗一样：抓屏前先把自己从截图里排除，否则会抓到上一帧的自己。
            // 拿不到这个能力就退回实色绘制，宁可没有模糊也不糊出鬼影。
            let blur_allowed = crate::backdrop::Backdrop::exclude_from_capture(hwnd);
            if !blur_allowed {
                tracing::info!("拼音条拿不到截图排除能力，背景模糊改成实色");
            }
            (*state).blur_allowed = blur_allowed;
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
            // 模糊层上的底色与候选窗同一公式：常规/亚克力按 0.7 比例，
            // 液态玻璃按 0.28 比例，把后面的模糊纹理留出来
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
            st.border = appearance.border;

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
            // 和候选窗同一把尺子：圆角、模糊半径、玻璃参数都按 DPI 放大
            st.corner = (appearance.corner_radius * dpi_scale).round() as i32;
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
            // 位置变了才重抓屏幕。窗口这时还没移动，抓的是「接下来要盖住的那块」
            // 背后原来的画面；因为窗口已把自己排除出截图，就算它此刻正压在那儿，
            // 抓到也不会是自己。和候选窗完全同一套刷新条件。
            if st.blur_wanted {
                st.backdrop
                    .refresh(&rect, st.blur_radius, st.tint, st.backdrop_mode, st.glass);
            } else if st.backdrop.is_active() {
                st.backdrop.release();
            }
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
                // 藏起来后快照没用了，和候选窗一样释放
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

impl Drop for CompositionWindow {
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
            // 动态背景：与候选窗共用「高级效果」档位，按定时器重算拼音条背后的画面。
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
            // 离屏渲染：排版自检、截图工具和任务栏预览都走这条
            WM_PRINTCLIENT => {
                paint_to(hwnd, HDC(wparam.0 as *mut _));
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
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let (width, height, mut buffer) = {
            let st = &mut *state_of(hwnd);
            (st.width, st.height, std::mem::take(&mut st.paint_buffer))
        };
        buffer.paint(hdc, width, height, |dc| paint_to(hwnd, dc));
        (*state_of(hwnd)).paint_buffer = buffer;
        let _ = EndPaint(hwnd, &ps);
    }
}

/// 把拼音条画到给定 DC 上。`WM_PAINT` 与 `WM_PRINTCLIENT` 共用这一份。
unsafe fn paint_to(hwnd: HWND, hdc: HDC) {
    unsafe {
        let st = &mut *state_of(hwnd);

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

        // 和候选窗一致：有模糊层就铺模糊层（底色已烘在里面），没有就刷实色。
        if !st.backdrop.draw(hdc) {
            let bg = CreateSolidBrush(colorref(st.bg));
            let rect = RECT {
                left: 0,
                top: 0,
                right: st.width,
                bottom: st.height,
            };
            FillRect(hdc, &rect, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
        }

        // 外边框与候选窗同样处理：模糊在浅色桌面上边界会糊，描一圈细线界定范围。
        if st.border {
            let pen = CreatePen(PS_SOLID, 1, colorref(crate::palette::window_border(st.bg)));
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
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
        crate::text_render::draw_text(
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
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut WindowState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState }
}
