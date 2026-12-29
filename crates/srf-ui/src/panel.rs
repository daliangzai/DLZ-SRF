//! 粘贴板输入面板：给游戏、远程桌面、反作弊环境用的兜底输入。
//!
//! 那些地方 TSF 常常进不去（独占全屏、DirectInput 直接把按键拿走），但
//! `Ctrl+V` 仍然能用。所以这里的做法是：全局热键呼出面板 → 在面板里正常打字 →
//! 回车把整段文字写进剪贴板 → 回游戏按一次 `Ctrl+V`。
//!
//! 面板自己不持有词库：候选同样走 `srf-client` 问引擎，和 TIP 用同一份排
//! 序、同一份学习记录。交互状态机也是 `srf_engine::session::Session`，
//! 所以选词、翻页、退格的手感和正常打字完全一致。
//!
//! 窗口**需要**焦点（否则收不到按键），这点和候选窗相反。

use std::sync::{Mutex, OnceLock};

use crate::text_render::draw_text as DrawTextW;
use srf_client::EngineHandle;
use srf_config::Appearance;
use srf_config::color::Color;
use srf_engine::session::{Key, Outcome, Session};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, CreateSolidBrush, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    EndPaint, FillRect, GetDC, GetMonitorInfoW, GetTextExtentPoint32W, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, VK_BACK, VK_ESCAPE, VK_RETURN, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, RegisterClassW, SW_SHOW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_PAINT, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::{Result, w};

use crate::candidate_window::{blend_over, colorref, system_dark};
use crate::fonts;
use crate::keys;

/// 关窗回调。参数是被复制到剪贴板的文字（为空表示取消）。
type CloseHandler = fn(&str);

fn close_handler() -> &'static Mutex<Option<CloseHandler>> {
    static HANDLER: OnceLock<Mutex<Option<CloseHandler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

pub fn set_close_handler(handler: Option<CloseHandler>) {
    if let Ok(mut slot) = close_handler().lock() {
        *slot = handler;
    }
}

pub struct PastePanel {
    hwnd: HWND,
    state: *mut PanelState,
}

struct PanelState {
    session: Session,
    engine: EngineHandle,
    /// 已经上屏、等着一起复制的文字
    committed: String,
    /// 成对标点的闭符号，从内到外压在这里。面板没有文档光标可挪，所以闭符号
    /// 先欠着，最后拼到 `committed` 后面——中间打的字自然落在两个符号之间。
    pending_close: Vec<&'static str>,
    width: i32,
    height: i32,
    corner: i32,
    font_size: i32,
    small_size: i32,
    font_family: Vec<u16>,
    /// 三行文字的竖直位置
    text_top: i32,
    row_gap: i32,
    /// 提示行 y
    hint_y: i32,
    bg: Color,
    fg: Color,
    dim: Color,
    accent: Color,
    font: windows::Win32::Graphics::Gdi::HFONT,
    small_font: windows::Win32::Graphics::Gdi::HFONT,
    font_key: (i32, usize),
    /// 每个候选的 (x, 行号, 宽度)，由 `layout` 算好，`paint` 直接用
    cells: Vec<(i32, i32, i32)>,
    rows: i32,
    rgn_size: (i32, i32),
    visible: bool,
    /// 音节表，只用来在拼音里插显示分隔符（`zhe'ge'ci`）
    display_table: srf_engine::syllable::SyllableTable,
}

impl PanelState {
    /// 落一个开符号，闭符号压进栈里欠着；同一个开符号再按一次就把最内层收掉。
    fn push_pair(&mut self, open: &'static str, close: &'static str) {
        if self.pending_close.last() == Some(&close) {
            self.pending_close.pop();
            self.committed.push_str(close);
            return;
        }
        self.committed.push_str(open);
        self.pending_close.push(close);
    }

    /// 落一个闭符号：栈顶正好欠着它就收尾，否则直接追加。
    fn push_close(&mut self, close: &'static str) {
        if self.pending_close.last() == Some(&close) {
            self.pending_close.pop();
        }
        self.committed.push_str(close);
    }

    /// 最终要交给剪贴板的文字：已上屏 + 欠着的闭符号（从内到外）。
    fn text(&self) -> String {
        let mut out = self.committed.clone();
        for c in self.pending_close.iter().rev() {
            out.push_str(c);
        }
        out
    }
}

impl PastePanel {
    pub fn new(engine: EngineHandle, page_size: usize) -> Result<Self> {
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("DLZSRF.PastePanel");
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

            let state = Box::into_raw(Box::new(PanelState {
                session: Session::new(page_size),
                engine,
                committed: String::new(),
                pending_close: Vec::new(),
                width: 420,
                height: 160,
                corner: 12,
                font_size: 20,
                small_size: 13,
                font_family: fonts::family(fonts::DEFAULT_FAMILY),
                text_top: 0,
                row_gap: 0,
                hint_y: 0,
                bg: Color::rgb(28, 28, 30),
                fg: Color::rgb(236, 236, 241),
                dim: Color::rgb(140, 140, 148),
                accent: Color::rgb(10, 132, 255),
                font: Default::default(),
                small_font: Default::default(),
                font_key: (0, 0),
                cells: Vec::new(),
                rows: 1,
                rgn_size: (0, 0),
                visible: false,
                display_table: srf_engine::syllable::SyllableTable::new(&[]),
            }));

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                w!("DLZ-SRF 输入面板"),
                WS_POPUP,
                0,
                0,
                420,
                160,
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

    pub fn is_visible(&self) -> bool {
        unsafe {
            let st = &*self.state;
            st.visible
        }
    }

    /// 每次呼出都从空状态开始：上一次残留的拼音留在面板里只会让人误上屏。
    pub fn set_candidate_selection(&mut self, enabled: bool) {
        unsafe {
            (*self.state).session.set_arrows_select_candidate(enabled);
        }
    }

    pub fn open(&mut self, appearance: &Appearance, page_size: usize) {
        unsafe {
            let st = &mut *self.state;
            st.session = Session::new(page_size);
            st.committed.clear();
            st.pending_close.clear();
            // 两遍排版：第一遍按窗口当前所在屏的 DPI 算字号，`place` 把窗口挪到
            // 鼠标那块屏之后，再按新 DPI 重算一次。多屏缩放不同时，只做一遍会
            // 让面板在副屏上字大一圈或小一圈。
            apply_theme(self.hwnd, st, appearance);
            layout(self.hwnd);
            place(self.hwnd);
            apply_theme(self.hwnd, st, appearance);
            layout(self.hwnd);
            place(self.hwnd);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            st.visible = true;
            // 热键触发的窗口通常可以直接抢到前台；抢不到也不影响，
            // 只是用户得先点一下面板才能打字
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    pub fn close(&mut self) {
        unsafe {
            let st = &mut *self.state;
            let _ = ShowWindow(self.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
            st.visible = false;
        }
    }
}

impl Drop for PastePanel {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.state.is_null() {
                let st = Box::from_raw(self.state);
                for f in [st.font, st.small_font] {
                    if !f.is_invalid() {
                        let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(f.0));
                    }
                }
                drop(st);
                self.state = std::ptr::null_mut();
            }
        }
    }
}

fn apply_theme(hwnd: HWND, st: &mut PanelState, appearance: &Appearance) {
    let dark = system_dark();
    let theme = appearance.theme(dark);
    st.bg = blend_over(
        appearance.background(dark),
        if theme.is_dark() { 18 } else { 246 },
    );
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
    st.dim = crate::palette::hint(st.fg, st.bg, 0.35);
    // 拼音和光标保留主题色；候选区统一使用候选文字颜色。
    st.fg = crate::palette::candidate(appearance, dark, st.bg);
    st.accent = crate::palette::accent(appearance.accent_color(dark), st.bg);

    let dpi_scale = crate::dpi::scale(hwnd);
    // 圆角和候选窗同一把尺子：不按 DPI 放大，150% 下就成了直角
    st.corner = (appearance.corner_radius * dpi_scale).round() as i32;

    let family = fonts::family(&appearance.ui_family);
    if st.font_family != family {
        st.font_family = family;
        st.font_key = (0, 0);
    }
    let size = (appearance.font_size * dpi_scale).round().max(10.0) as i32;
    st.font_size = size;
    st.small_size = (size as f32 * 0.62).round().max(9.0) as i32;
}

/// 重新量字、定尺寸。
///
/// 宽度按「一屏候选分两行」来定：单行 9 个双字词在 4K 上是 890 px 宽，
/// 比游戏里的小地图还宽，看着就是个怪东西。固定一个约 22 个字宽的面板，
/// 放不下就折行，行数变化时高度跟着长。
unsafe fn layout(hwnd: HWND) {
    unsafe {
        let st = &mut *state_of(hwnd);
        let key = (st.font_size, st.font_family.len());
        if st.font.is_invalid() || st.font_key != key {
            if !st.font.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(st.font.0));
            }
            if !st.small_font.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(st.small_font.0));
            }
            st.font = fonts::create(st.font_size, &st.font_family);
            st.small_font = fonts::create(st.small_size, &st.font_family);
            st.font_key = key;
        }

        let pad = (st.font_size as f32 * 0.7).round() as i32;
        let line = (st.font_size as f32 * 1.5).round() as i32;
        let gap = (st.font_size as f32 * 0.55).round() as i32;
        let hint_line = (st.small_size as f32 * 1.7).round() as i32;
        st.width = (st.font_size as f32 * 22.0).round() as i32;
        st.text_top = pad;
        st.row_gap = line;

        // 量每个候选的宽度，然后按可用宽度排成若干行
        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(st.font.0));
        let mut widths = Vec::with_capacity(st.session.page_candidates().len());
        for (i, c) in st.session.page_candidates().iter().enumerate() {
            let label = format!("{}.{}", i + 1, c.text);
            let wide: Vec<u16> = label.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
            widths.push(size.cx);
        }
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);

        st.cells.clear();
        let mut x = pad;
        let mut row = 0;
        for w in widths {
            // 一行至少要放得下一个候选，否则窄面板会每格换一行
            if x > pad && x + w > st.width - pad {
                x = pad;
                row += 1;
            }
            st.cells.push((x, row, w));
            x += w + gap;
        }
        st.rows = row + 1;
        // 纵向：上下留白 + 拼音行 + 候选行 + 提示行
        st.height = pad * 2 + line * (st.rows + 1) + hint_line;
        st.hint_y = pad + line * (st.rows + 1);
    }
}

/// 摆到鼠标所在屏幕的中间偏上，离任务栏远一点。
unsafe fn place(hwnd: HWND) {
    unsafe {
        let st = &*state_of(hwnd);
        // 用鼠标位置而不是主屏：多屏时热键多半是在当前那块屏上按的
        let mut cursor = windows::Win32::Foundation::POINT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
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
        let x = work.left + (work.right - work.left - st.width) / 2;
        let y = work.top + (work.bottom - work.top) / 5;
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            st.width,
            st.height,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
    }
}

/// 一次按键的处理结果。
enum Handled {
    /// 面板内容变了，重排重绘
    Redraw,
    /// 用户要关窗，带着这段文字（可能为空）
    Close(String),
    /// 与输入无关
    Ignore,
}

unsafe fn handle_key(hwnd: HWND, vk: u32) -> Handled {
    unsafe {
        let st = &mut *state_of(hwnd);
        match vk {
            v if v == VK_ESCAPE.0 as u32 => return Handled::Close(String::new()),
            v if v == VK_RETURN.0 as u32 => {
                // 还没上屏的拼音先按首选上屏，再整段复制：用户按回车时的心理预期是
                // 「我现在看到的这些」
                let mut src = st.engine.source();
                if st.session.is_active()
                    && let Outcome::Commit(text) = st
                        .session
                        .commit_candidate(st.session.highlight(), &mut src)
                {
                    st.committed.push_str(&text);
                }
                return Handled::Close(st.text());
            }
            v if v == VK_BACK.0 as u32 => {
                if st.session.is_active() {
                    let mut src = st.engine.source();
                    if let Outcome::Cancelled = st.session.handle(Key::Backspace, &mut src) {
                        // 退到空了就回退一格已上屏的文字，整句输入里这是最顺手的行为
                        if st.committed.pop().is_none() && st.pending_close.pop().is_none() {
                            return Handled::Redraw;
                        }
                    }
                    return Handled::Redraw;
                }
                if st.committed.pop().is_none() && st.pending_close.pop().is_none() {
                    return Handled::Ignore;
                }
                return Handled::Redraw;
            }
            v if v == VK_SPACE.0 as u32 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                return self_commit(st);
            }
            _ => {}
        }

        // 中文标点：和 TIP 共用同一张表（搜狗 punctures.ini）。面板固定按中文
        // 半角标点走，所以 `'` 是弯引号、反引号是间隔号、Shift+, 是《。
        // 组字时单引号是音节分隔符（`xi'an`），其余标点先上屏首选再插符号。
        let composing = st.session.is_active();
        if let Some(p) = keys::chinese_punct(vk, keys::is_shift_held(), composing, false) {
            match p {
                keys::Chinese::Separator => {
                    let mut src = st.engine.source();
                    let _ = st.session.handle(Key::Char('\''), &mut src);
                }
                keys::Chinese::Quote { single } => {
                    if composing {
                        let _ = self_commit(st);
                    }
                    // 面板没有文档光标，闭符号先欠在 `pending_close` 里。
                    // 前一个字是字母/汉字时这是闭引号，否则是开引号。
                    let prev = st.committed.chars().last();
                    let (open, close) = if single {
                        ("‘", "’")
                    } else {
                        ("“", "”")
                    };
                    if matches!(prev, Some(c) if c.is_alphanumeric()) {
                        st.push_close(close);
                    } else if st.pending_close.last() == Some(&close) {
                        // 引号还空着：再按一次就是收尾
                        st.push_close(close);
                    } else {
                        st.push_pair(open, close);
                    }
                }
                keys::Chinese::Text(text) => {
                    if composing {
                        let _ = self_commit(st);
                    }
                    match keys::classify(text) {
                        keys::Punct::Open { open, close } => st.push_pair(open, close),
                        keys::Punct::Close(open) => {
                            st.push_close(keys::pair_close(open).unwrap_or(text))
                        }
                        _ => st.committed.push_str(text),
                    }
                }
            }
            return Handled::Redraw;
        }

        // 字母与数字
        let ch = match vk {
            0x41..=0x5A => Some((vk as u8 as char).to_ascii_lowercase()),
            0x30..=0x39 => {
                let d = (vk - 0x30) as u8;
                if st.session.is_active() {
                    if d == 0 {
                        return Handled::Ignore;
                    }
                    let mut src = st.engine.source();
                    match st.session.handle(Key::Digit(d), &mut src) {
                        Outcome::Commit(text) => {
                            st.committed.push_str(&text);
                            return Handled::Redraw;
                        }
                        Outcome::CommitPartial { text, .. } => {
                            st.committed.push_str(&text);
                            return Handled::Redraw;
                        }
                        Outcome::Cancelled => return Handled::Redraw,
                        _ => return Handled::Redraw,
                    }
                }
                None
            }
            // -= 与方向键，和候选窗一致
            0xBD | 0x21 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::PageUp, &mut src);
                return Handled::Redraw;
            }
            0xBB | 0x22 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::PageDown, &mut src);
                return Handled::Redraw;
            }
            0x25 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::Left, &mut src);
                return Handled::Redraw;
            }
            0x27 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::Right, &mut src);
                return Handled::Redraw;
            }
            0x26 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::Up, &mut src);
                return Handled::Redraw;
            }
            0x28 => {
                if !st.session.is_active() {
                    return Handled::Ignore;
                }
                let mut src = st.engine.source();
                let _ = st.session.handle(Key::Down, &mut src);
                return Handled::Redraw;
            }
            _ => None,
        };

        let Some(c) = ch else {
            return Handled::Ignore;
        };
        let mut src = st.engine.source();
        match st.session.handle(Key::Char(c), &mut src) {
            Outcome::Commit(text) => {
                st.committed.push_str(&text);
                Handled::Redraw
            }
            Outcome::CommitPartial { text, .. } => {
                st.committed.push_str(&text);
                Handled::Redraw
            }
            Outcome::Cancelled => Handled::Redraw,
            _ => Handled::Redraw,
        }
    }
}

/// 空格上屏首选，文字留在面板里继续打。
unsafe fn self_commit(st: &mut PanelState) -> Handled {
    let mut src = st.engine.source();
    match st.session.handle(Key::Space, &mut src) {
        Outcome::Commit(text) => st.committed.push_str(&text),
        Outcome::CommitPartial { text, .. } => st.committed.push_str(&text),
        _ => {}
    }
    // 上屏后候选变了，但面板高度不变：交给重排时一起刷新
    Handled::Redraw
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_KEYDOWN => {
                match handle_key(hwnd, wparam.0 as u32) {
                    Handled::Redraw => {
                        layout(hwnd);
                        place(hwnd);
                        let _ =
                            windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
                    }
                    Handled::Close(text) => {
                        let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
                        (*state_of(hwnd)).visible = false;
                        if let Ok(slot) = close_handler().lock()
                            && let Some(f) = *slot
                        {
                            f(&text);
                        }
                    }
                    Handled::Ignore => {}
                }
                LRESULT(0)
            }
            // 点到别处就收起来，别留一个抢键盘的窗口在屏幕上
            WM_KILLFOCUS => {
                let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
                (*state_of(hwnd)).visible = false;
                LRESULT(0)
            }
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
        FillRect(
            hdc,
            &RECT {
                left: 0,
                top: 0,
                right: st.width,
                bottom: st.height,
            },
            bg,
        );
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(bg.0));

        let pad = (st.font_size as f32 * 0.8).round() as i32;
        SetBkMode(hdc, TRANSPARENT);

        // 第一行：已经上屏的文字 + 正在打的拼音。拼音用强调色，位置紧跟在上屏文字后面，
        // 这样眼睛能一直盯着同一个地方
        let old = SelectObject(hdc, HGDIOBJ(st.font.0));
        let mut x = pad;
        let mut r = RECT {
            left: x,
            top: st.text_top,
            right: st.width - pad,
            bottom: st.text_top + st.row_gap,
        };
        let composed = st.text();
        if !composed.is_empty() {
            let mut wide: Vec<u16> = composed.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
            SetTextColor(hdc, colorref(st.fg));
            DrawTextW(hdc, &mut wide, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
            x += size.cx;
        }
        if !st.session.input().is_empty() {
            // 拼音按音节插上分隔符（`zhe'ge'ci`），光标位置画成一根竖线：
            // 左右键挪的就是它，用户能看清自己在改哪一段
            let (disp, disp_caret) = st
                .display_table
                .segment_display(st.session.input(), st.session.caret());
            let left = x + st.font_size / 4;
            let mut px = left;
            let top = st.text_top;
            let bottom = st.text_top + st.row_gap;
            let (head, tail) = disp.split_at(disp_caret.min(disp.len()));
            if !head.is_empty() {
                let mut wide: Vec<u16> = head.encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
                let mut r2 = RECT {
                    left: px,
                    top,
                    right: st.width - pad,
                    bottom,
                };
                SetTextColor(hdc, colorref(st.accent));
                DrawTextW(
                    hdc,
                    &mut wide,
                    &mut r2,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                );
                px += size.cx;
            }
            let bar_h = (st.font_size as f32 * 1.05).round() as i32;
            let bar = CreateSolidBrush(colorref(st.accent));
            FillRect(
                hdc,
                &RECT {
                    left: px,
                    top: top + (st.row_gap - bar_h) / 2,
                    right: px + 2,
                    bottom: top + (st.row_gap + bar_h) / 2,
                },
                bar,
            );
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(HGDIOBJ(bar.0));
            if !tail.is_empty() {
                let mut wide: Vec<u16> = tail.encode_utf16().collect();
                let mut r2 = RECT {
                    left: px + 2,
                    top,
                    right: st.width - pad,
                    bottom,
                };
                SetTextColor(hdc, colorref(st.accent));
                DrawTextW(
                    hdc,
                    &mut wide,
                    &mut r2,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                );
            }
        }
        if composed.is_empty() && st.session.input().is_empty() {
            let mut wide: Vec<u16> = "输入拼音，回车把文字放进剪贴板".encode_utf16().collect();
            SetTextColor(hdc, colorref(st.dim));
            DrawTextW(hdc, &mut wide, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        }

        // 候选区：位置在 `layout` 里算好，这里只管按格画。高亮那个用强调色，
        // 序号跟着一起变色
        let row_y = st.text_top + st.row_gap;
        for (i, c) in st.session.page_candidates().iter().enumerate() {
            let Some(&(x, row, w)) = st.cells.get(i) else {
                continue;
            };
            let mut wide: Vec<u16> = format!("{}.{}", i + 1, c.text).encode_utf16().collect();
            let top = row_y + row * st.row_gap;
            let mut rc = RECT {
                left: x,
                top,
                right: x + w,
                bottom: top + st.row_gap,
            };
            SetTextColor(
                hdc,
                colorref(crate::palette::candidate_item(
                    st.fg,
                    st.accent,
                    st.session.arrows_select_candidate(),
                    st.session.highlight(),
                    i,
                )),
            );
            DrawTextW(
                hdc,
                &mut wide,
                &mut rc,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );
        }
        SelectObject(hdc, old);

        // 第三行：提示。页码和「上屏几个字」都在这里，不用另开状态栏
        let old_small = SelectObject(hdc, HGDIOBJ(st.small_font.0));
        let hint = if st.session.page_count() > 1 {
            format!(
                "第 {}/{} 页 · 回车复制并关闭 · Esc 取消",
                st.session.page() + 1,
                st.session.page_count()
            )
        } else {
            "回车复制并关闭 · Esc 取消".to_string()
        };
        let mut wide: Vec<u16> = hint.encode_utf16().collect();
        let mut rc = RECT {
            left: pad,
            top: st.hint_y,
            right: st.width - pad,
            bottom: st.height,
        };
        SetTextColor(hdc, colorref(st.dim));
        DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        if !composed.is_empty() {
            let mut wide: Vec<u16> = format!("{} 字", composed.chars().count())
                .encode_utf16()
                .collect();
            SetTextColor(hdc, colorref(st.accent));
            let mut rc2 = RECT {
                left: st.width / 2,
                top: st.hint_y,
                right: st.width - pad,
                bottom: st.height,
            };
            DrawTextW(
                hdc,
                &mut wide,
                &mut rc2,
                DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
            );
        }
        SelectObject(hdc, old_small);

        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe fn state_of(hwnd: HWND) -> *mut PanelState {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PanelState }
}

/// 把文字写进剪贴板。面板关掉之后再调用也安全。
pub fn copy_to_clipboard(text: &str) -> bool {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    if text.is_empty() {
        return false;
    }
    unsafe {
        // 剪贴板是全局独占资源，别的进程正握着就退让，不用重试逻辑拖住界面
        if OpenClipboard(None).is_err() {
            return false;
        }
        let mut ok = false;
        if EmptyClipboard().is_ok() {
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = wide.len() * 2;
            if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
                let ptr = GlobalLock(mem) as *mut u16;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                    let _ = GlobalUnlock(mem);
                    if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_ok() {
                        ok = true;
                    }
                }
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// 当前是否有面板在跑。用来保证只开一个。
pub fn panel_visible(hwnd: HWND) -> bool {
    unsafe {
        let st = state_of(hwnd);
        !st.is_null() && (*st).visible
    }
}

/// 面板日志：`<安装目录>\logs\panel.log`。
///
/// 热键被占用、面板建不出来这些事都发生在一个没有控制台的后台进程里，
/// 不落盘就只能靠猜。呼出频率是「人按一次写一行」，单独开句柄的开销无所谓。
pub fn log_line(msg: impl AsRef<str>) {
    use std::io::Write as _;

    let logs = srf_config::Settings::root_dir().join("logs");
    if std::fs::create_dir_all(&logs).is_err() {
        return;
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("{} [{:>6}] {}\r\n", secs, std::process::id(), msg.as_ref());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("panel.log"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}
