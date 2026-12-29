//! 自绘输入框内嵌原生 EDIT：系统负责选区、光标、剪贴板、撤销与 IME。
use super::*;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, HBRUSH, HDC, HGDIOBJ, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Search,
    Chip(Id),
    Field(TextField),
}

pub(super) struct NativeInput {
    pub hwnd: HWND,
    pub target: Target,
    rect: RECT,
    brush: HBRUSH,
    background: u32,
    original: WNDPROC,
}

impl Drop for NativeInput {
    fn drop(&mut self) {
        unsafe {
            // 恢复 EDIT 原窗口过程，让系统完整释放编辑状态。
            if let Some(original) = self.original {
                SetWindowLongPtrW(self.hwnd, GWLP_WNDPROC, original as *const () as isize);
            }
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(HGDIOBJ(self.brush.0));
        }
    }
}

fn active(st: &WindowState) -> Option<Target> {
    st.text_edit
        .map(Target::Field)
        .or_else(|| st.chip_edit.as_ref().map(|c| Target::Chip(c.id)))
        .or_else(|| st.search_focus.then_some(Target::Search))
}

fn value(st: &WindowState, target: Target) -> String {
    match target {
        Target::Search => st.query.clone(),
        Target::Chip(_) => st
            .chip_edit
            .as_ref()
            .map(|e| e.text.clone())
            .unwrap_or_default(),
        Target::Field(TextField::Id(Id::CandidateColor)) => color_value(st),
        Target::Field(TextField::Id(id)) => match spec::get(&st.settings, id) {
            Value::Text(t) => t,
            _ => String::new(),
        },
        Target::Field(TextField::Draft(f)) => {
            st.draft.as_ref().map(|d| d.value(f)).unwrap_or_default()
        }
    }
}

pub(super) fn color_value(st: &WindowState) -> String {
    st.color_text.clone().unwrap_or_else(|| {
        st.settings
            .appearance
            .candidate_color
            .map(|c| c.to_string())
            .unwrap_or_default()
    })
}

pub(super) fn color_format(raw: &str) -> &'static str {
    let raw = raw.trim().to_ascii_lowercase();
    if raw.is_empty() {
        "自动"
    } else if raw.starts_with('#')
        || (matches!(raw.len(), 3 | 6 | 8) && raw.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        "HEX"
    } else if raw.starts_with("rgb(") || raw.starts_with("rgba(") {
        "RGB"
    } else if raw.starts_with("hsl(") || raw.starts_with("hsla(") {
        "HSL"
    } else {
        "HEX / RGB / HSL"
    }
}

pub(super) fn visible(st: &WindowState, target: Target) -> bool {
    st.input
        .as_ref()
        .is_some_and(|e| e.target == target && unsafe { IsWindowVisible(e.hwnd).as_bool() })
}

pub(super) fn sync(st: &mut WindowState) {
    let want = active(st);
    if st.input.as_ref().map(|i| i.target) != want {
        // 先移走引用：销毁 EDIT 可能同步发送焦点通知。
        drop(st.input.take());
    }
    let Some(target) = want else { return };
    let layout = paint::Layout::build(st);
    let hit = match target {
        Target::Search => paint::Hit::Search,
        Target::Chip(id) => paint::Hit::ChipAdd(id),
        Target::Field(TextField::Id(id)) => paint::Hit::Text(id),
        Target::Field(TextField::Draft(f)) => paint::Hit::DraftText(f),
    };
    let Some(mut rect) = layout.part(hit) else {
        if let Some(input) = &st.input {
            unsafe {
                let _ = ShowWindow(input.hwnd, SW_HIDE);
            }
        }
        return;
    };
    if target != Target::Search
        && (rect.top < layout.content.top || rect.bottom > layout.content.bottom)
    {
        if let Some(input) = &st.input {
            unsafe {
                let _ = ShowWindow(input.hwnd, SW_HIDE);
            }
        }
        return;
    }
    rect.left += px(if target == Target::Search { 27.0 } else { 10.0 }, st.scale);
    rect.right -= px(10.0, st.scale);
    let Some(fonts) = st.fonts.as_ref() else {
        return;
    };
    let hdc = unsafe { windows::Win32::Graphics::Gdi::GetDC(None) };
    let mut tm = windows::Win32::Graphics::Gdi::TEXTMETRICW::default();
    unsafe {
        use windows::Win32::Graphics::Gdi::*;
        let old = SelectObject(hdc, HGDIOBJ(fonts.value.0));
        let _ = GetTextMetricsW(hdc, &mut tm);
        SelectObject(hdc, old);
        ReleaseDC(None, hdc);
    }
    let line = tm.tmHeight.max(px(16.0, st.scale));
    rect.top += ((rect.bottom - rect.top - line) / 2).max(0);
    rect.bottom = rect.top + line;
    let pal = st.palette();
    let background = pal.hover.colorref().0;
    if st.input.is_none() {
        let text: Vec<u16> = value(st, target).encode_utf16().chain(Some(0)).collect();
        let secret = target == Target::Field(TextField::Id(Id::SyncToken));
        unsafe {
            let style = WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | if secret { ES_PASSWORD as u32 } else { 0 });
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                PCWSTR(text.as_ptr()),
                style,
                rect.left,
                rect.top,
                rect.right - rect.left,
                line,
                Some(st.hwnd),
                None,
                None,
                None,
            ) else {
                return;
            };
            let original = std::mem::transmute::<isize, WNDPROC>(SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                edit_proc as *const () as isize,
            ));
            let limit = match target {
                Target::Search => 40,
                Target::Chip(_) => 12,
                Target::Field(TextField::Id(id)) => super::text_limit(id),
                Target::Field(TextField::Draft(f)) => f.limit(),
            };
            SendMessageW(hwnd, EM_SETLIMITTEXT, Some(WPARAM(limit)), None);
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(fonts.value.0 as usize)),
                Some(LPARAM(1)),
            );
            st.input = Some(NativeInput {
                hwnd,
                target,
                rect,
                brush: CreateSolidBrush(pal.hover.colorref()),
                background,
                original,
            });
            let _ = SetFocus(Some(hwnd));
            SendMessageW(
                hwnd,
                EM_SETSEL,
                Some(WPARAM(text.len().saturating_sub(1))),
                Some(LPARAM(-1)),
            );
        }
    } else if let Some(input) = st.input.as_mut() {
        unsafe {
            if input.background != background {
                let _ = DeleteObject(HGDIOBJ(input.brush.0));
                input.brush = CreateSolidBrush(pal.hover.colorref());
                input.background = background;
                let _ = InvalidateRect(Some(input.hwnd), None, true);
            }
            if input.rect != rect {
                let _ = SetWindowPos(
                    input.hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    line,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                input.rect = rect;
            }
            SendMessageW(
                input.hwnd,
                WM_SETFONT,
                Some(WPARAM(fonts.value.0 as usize)),
                Some(LPARAM(0)),
            );
            let _ = ShowWindow(input.hwnd, SW_SHOWNA);
        }
    }
}

pub(super) fn changed(parent: HWND, wparam: WPARAM, lparam: LPARAM) {
    if (wparam.0 >> 16) as u32 != EN_CHANGE {
        return;
    }
    unsafe {
        let Some(st) = state_of(parent) else { return };
        let Some(input) = &st.input else { return };
        if input.hwnd.0 as isize != lparam.0 {
            return;
        }
        let target = input.target;
        let hwnd = input.hwnd;
        let mut wide = vec![0; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let n = GetWindowTextW(hwnd, &mut wide);
        let raw = String::from_utf16_lossy(&wide[..n.max(0) as usize]);
        apply(st, target, raw);
        let _ = InvalidateRect(Some(parent), None, false);
    }
}

pub(super) fn apply(st: &mut WindowState, target: Target, raw: String) {
    match target {
        Target::Search => {
            st.query = raw;
            st.scroll = 0;
        }
        Target::Chip(_) => {
            if let Some(edit) = st.chip_edit.as_mut() {
                edit.text = raw;
            }
        }
        Target::Field(TextField::Id(Id::CandidateColor)) => {
            if raw.trim().is_empty() {
                st.settings.appearance.candidate_color = None;
            } else if let Ok(c) = raw.parse() {
                st.settings.appearance.candidate_color = Some(c);
            }
            st.color_text = Some(raw);
        }
        Target::Field(TextField::Id(id)) => spec::set(&mut st.settings, id, Value::Text(raw)),
        Target::Field(TextField::Draft(f)) => {
            if let Some(draft) = st.draft.as_mut() {
                draft.set_value(f, raw);
            }
        }
    }
}

pub(super) fn color(parent: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    unsafe {
        let st = state_of(parent)?;
        let input = st.input.as_ref()?;
        if input.hwnd.0 as isize != lparam.0 {
            return None;
        }
        let hdc = HDC(wparam.0 as *mut _);
        SetTextColor(hdc, st.palette().txt1.colorref());
        SetBkColor(hdc, windows::Win32::Foundation::COLORREF(input.background));
        Some(LRESULT(input.brush.0 as isize))
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let Ok(parent) = GetParent(hwnd) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let Some(st) = state_of(parent) else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let Some(input) = &st.input else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        let original = input.original;
        let target = input.target;
        if msg == WM_CHAR && matches!(wparam.0, 9 | 13 | 27) {
            return LRESULT(0);
        }
        if msg == WM_KEYDOWN {
            let vk = wparam.0;
            if vk == 0x41 && key_down(0x11) {
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                return LRESULT(0);
            }
            if (vk == 0x53 || vk == 0x46) && key_down(0x11) {
                if vk == 0x53 {
                    save(parent, st);
                } else {
                    st.text_edit = None;
                    st.chip_edit = None;
                    st.search_focus = true;
                }
                PostMessageW(Some(parent), WM_NULL, WPARAM(0), LPARAM(0)).ok();
                let _ = InvalidateRect(Some(parent), None, false);
                return LRESULT(0);
            }
            if vk == 0x0D || vk == 0x1B || vk == 0x09 {
                match target {
                    Target::Chip(_) if vk == 0x0D => commit_chip(st, false),
                    Target::Chip(_) => st.chip_edit = None,
                    Target::Search => st.search_focus = false,
                    Target::Field(field) => {
                        st.text_edit = None;
                        if field == TextField::Id(Id::SyncDevice) {
                            commit_device_name(st);
                        }
                    }
                }
                let _ = SetFocus(Some(parent));
                let _ = InvalidateRect(Some(parent), None, false);
                return LRESULT(0);
            }
        }
        // Ctrl+A 的 WM_CHAR 由自定义全选处理，其余编辑命令交给系统。
        if msg == WM_CHAR && wparam.0 == 1 {
            return LRESULT(0);
        }
        if msg == WM_MOUSEWHEEL {
            return SendMessageW(parent, msg, Some(wparam), Some(lparam));
        }
        CallWindowProcW(original, hwnd, msg, wparam, lparam)
    }
}
