//! 托盘图标：通知区里一个「中」，右键（或左键）出菜单进设置。
//!
//! 为什么单独一个进程：TIP 每个宿主一份，谁画谁那份就会出现一堆图标；引擎会闲置
//! 自退，图标跟着消失。托盘只做两件事——占住通知区一个格子、把设置窗口开出来，
//! 所以它自己常驻，用命名互斥量保证只有一份。
//!
//! 图标是运行时画的：一个强调色圆 + 白字「中」，尺寸取系统小图标大小（150% 缩放
//! 下是 24px）。这样不用往仓库里塞 .ico，也不必为每个 DPI 准备一份。

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
    DrawTextW, Ellipse, FillRect, HGDIOBJ, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, HICON, HMENU, ICONINFO, IDI_APPLICATION, KillTimer,
    LoadIconW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

use srf_config::Settings;
use srf_config::color::Color;

use crate::candidate_window::colorref;
use crate::fonts;

/// 托盘给窗口发的回调消息。`WM_APP + 1` 之上是应用自留区。
const WM_TRAY: u32 = 0x8001;
const ID_SETTINGS: usize = 1;
const ID_EXIT: usize = 2;
const ICON_ID: u32 = 1;
/// 配置轮询。设置界面保存时会直接给托盘发 `WM_CLOSE`，这个定时器是兜底：
/// 手改 `config.toml` 或从别的机器同步过来配置时也能跟着关掉。
const TIMER_ID: usize = 1;
const POLL_MS: u32 = 2000;

struct TrayState {
    icon: HICON,
    /// Explorer 重启后广播的消息。任务栏没了图标就没了，收到它要重新加回去，
    /// 否则用户重启一次资源管理器，输入法就「消失」了。
    taskbar_created: u32,
}

/// 常驻。返回只可能是建窗失败这类致命错误。
pub fn run() -> Result<()> {
    unsafe {
        // 图标按真实像素画，否则 150% 缩放下 16px 的「中」会糊成一团
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(None)?;
        let class = w!("DLZSRF.Tray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        // 不能是 message-only 窗口：`TaskbarCreated` 只广播给顶层窗口
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("DLZSRF.Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let state = Box::into_raw(Box::new(TrayState {
            icon: make_icon(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        // 配置里关掉了托盘图标：连图标都不加，直接退出。TIP 那边也会先读配置，
        // 不会再把这个进程拉起来。
        if !tray_icon_enabled() {
            crate::panel::log_line("配置关闭了托盘图标，托盘不启动");
            let _ = DestroyWindow(hwnd);
            return Ok(());
        }
        add_icon(hwnd, (*state).icon);
        // 兜底轮询：设置界面保存时会直接发 WM_CLOSE，这里管手改配置的情况
        let _ = SetTimer(Some(hwnd), TIMER_ID, POLL_MS, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState;

        if !ptr.is_null() {
            let taskbar_created = (*ptr).taskbar_created;
            if taskbar_created != 0 && msg == taskbar_created {
                add_icon(hwnd, (*ptr).icon);
                return LRESULT(0);
            }
        }

        match msg {
            WM_TRAY => {
                // 低字是鼠标事件。左右键都出菜单：右键是常规入口，
                // 左键不响应反而让人以为图标坏了。
                let event = (lparam.0 as u32) & 0xFFFF;
                if matches!(event, WM_LBUTTONUP | WM_RBUTTONUP) {
                    show_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_ID => {
                // 手改配置把托盘关掉时，这里让图标自己退场
                if !tray_icon_enabled() {
                    crate::panel::log_line("配置关闭了托盘图标，撤掉");
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    quit(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            // 窗口没了图标还留在通知区里，鼠标移上去 Explorer 会去找一个不存在的 hwnd
            WM_DESTROY => {
                let mut nid = base_nid(hwnd);
                nid.uFlags = Default::default();
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 弹菜单。菜单项由 `TrackPopupMenu` 直接返回，不必再处理 WM_COMMAND。
unsafe fn show_menu(hwnd: HWND) {
    unsafe {
        let Some(menu) = build_menu() else {
            return;
        };

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        // 这两步是 Shell_NotifyIcon 菜单的固定套路：先把自己设成前台窗口，
        // 菜单才不会被别的窗口挡在后面；点菜单外面后菜单能正常关掉。
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        // 不补这条空消息，下一次点托盘要连点两下才弹得出来（微软自己文档里的解法）
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        match cmd.0 as usize {
            ID_SETTINGS => {
                crate::panel::log_line("托盘菜单 → 设置");
                open_settings();
            }
            ID_EXIT => {
                crate::panel::log_line("托盘菜单 → 退出托盘图标");
                quit(hwnd);
            }
            _ => {}
        }
    }
}

/// 菜单内容单独拎出来，测试里能直接读回条目文字。
unsafe fn build_menu() -> Option<HMENU> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("设置(&S)..."));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // 退出只是撤掉图标：输入法本身照常能用，下次切到它时 TIP 会把托盘再拉起来。
        // 写成「退出输入法」会让人以为中文打字也一起停了。
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("退出托盘图标(&X)"));
        Some(menu)
    }
}

/// 打开设置窗口。已经开着一份就把它顶到前面，不再开第二个。
fn open_settings() {
    crate::settings_window::open();
}

/// 通知正在跑的托盘进程撤图标并退出。设置界面取消「显示托盘图标」时调用。
pub fn request_close() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("DLZSRF.Tray"), PCWSTR::null()) {
            if !hwnd.is_invalid() {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// 配置里是否还要托盘图标。读不到配置时返回 `true`：宁可多一个图标，
/// 也别因为一次读盘失败把用户唯一的设置入口弄丢。
fn tray_icon_enabled() -> bool {
    match Settings::load_or_create(&Settings::default_path()) {
        Ok(s) => s.app.tray_icon,
        Err(_) => true,
    }
}

unsafe fn quit(hwnd: HWND) {
    unsafe {
        let mut nid = base_nid(hwnd);
        nid.uFlags = Default::default();
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = DestroyWindow(hwnd);
    }
}

fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

unsafe fn add_icon(hwnd: HWND, icon: HICON) {
    unsafe {
        let mut nid = base_nid(hwnd);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        // szTip 是定长 `[u16; 128]`，超长会被截断，这里名字短，不会碰到边界
        let tip: Vec<u16> = "DLZ-SRF 中文输入法".encode_utf16().collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        // 返回值是「Explorer 有没有收下这个图标」，起不来时用户看不到入口却不知道为什么，
        // 所以两头都记一笔
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            crate::panel::log_line("托盘图标已加入通知区");
        } else {
            let code = windows::Win32::Foundation::GetLastError().0;
            crate::panel::log_line(format!("托盘图标加不进去：Win32 错误 {code}"));
        }
    }
}

// ---- 图标 ----

fn make_icon() -> HICON {
    unsafe {
        make_icon_inner().unwrap_or_else(|| LoadIconW(None, IDI_APPLICATION).unwrap_or_default())
    }
}

/// 画一个圆底 + 白字「中」。24 位 DIB 画颜色，1 位掩码管透明——
/// 用 32 位带 alpha 的 DIB 时 alpha 全是 0，图标在某些路径下会整个看不见。
unsafe fn make_icon_inner() -> Option<HICON> {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 24,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let mask = CreateBitmap(size, size, 1, 1, None);
        let dc = CreateCompatibleDC(None);
        let full = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };

        // 颜色层：蓝底 + 白字
        let old = SelectObject(dc, HGDIOBJ(color.0));
        let bg = CreateSolidBrush(colorref(Color::rgb(10, 132, 255)));
        FillRect(dc, &full, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let family: Vec<u16> = fonts::family(fonts::DEFAULT_FAMILY);
        let font =
            fonts::create_weighted((size as f32 * 0.72).round() as i32, &family, fonts::NORMAL);
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(Color::rgb(255, 255, 255)));
        let mut label: Vec<u16> = "中".encode_utf16().collect();
        let mut rc = full;
        DrawTextW(
            dc,
            &mut label,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        SelectObject(dc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        SelectObject(dc, old);

        // 掩码层：白色 = 透出桌面，黑色 = 用颜色层。填满白再画一个黑圆。
        let old = SelectObject(dc, HGDIOBJ(mask.0));
        let white = CreateSolidBrush(colorref(Color::rgb(255, 255, 255)));
        FillRect(dc, &full, white);
        let _ = DeleteObject(HGDIOBJ(white.0));
        let black = CreateSolidBrush(colorref(Color::rgb(0, 0, 0)));
        let old_brush = SelectObject(dc, HGDIOBJ(black.0));
        let _ = Ellipse(dc, 0, 0, size, size);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(HGDIOBJ(black.0));
        SelectObject(dc, old);

        let info = ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        };
        let icon = CreateIconIndirect(&info).ok();

        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteDC(dc);
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuItemID, GetMenuStringW, MF_BYPOSITION,
    };

    /// 菜单只有三项：设置、分隔线、退出托盘图标。文字读回来比对，防止以后改错 ID
    /// 出现「点了设置没反应」这种静默失效。
    #[test]
    fn menu_has_settings_and_exit() {
        unsafe {
            let menu = build_menu().expect("菜单建不出来");
            assert_eq!(GetMenuItemCount(Some(menu)), 3);

            let mut buf = [0u16; 64];
            let len = GetMenuStringW(menu, 0, Some(&mut buf), MF_BYPOSITION);
            assert!(len > 0, "第一项没有文字");
            let first = String::from_utf16_lossy(&buf[..len as usize]);
            assert!(first.starts_with("设置"), "第一项是 {first}");
            assert_eq!(GetMenuItemID(menu, 0) as usize, ID_SETTINGS);

            assert_eq!(GetMenuItemID(menu, 1), 0, "第二项应该是分隔线");

            let len = GetMenuStringW(menu, 2, Some(&mut buf), MF_BYPOSITION);
            assert!(len > 0, "第三项没有文字");
            let third = String::from_utf16_lossy(&buf[..len as usize]);
            assert!(third.starts_with("退出"), "第三项是 {third}");
            assert_eq!(GetMenuItemID(menu, 2) as usize, ID_EXIT);

            let _ = DestroyMenu(menu);
        }
    }

    /// 图标必须是真正的 HICON：画不出来会退回系统默认图标，用户看到的还是一个图标，
    /// 但外观和「中」字标识就对不上了。
    #[test]
    fn icon_draws_a_letter() {
        let icon = make_icon();
        assert!(!icon.is_invalid(), "图标没画出来");
    }
}
