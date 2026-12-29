//! 输入法界面：候选窗、设置窗、粘贴板面板、托盘图标，都在这里。

pub mod backdrop;
pub mod candidate_window;
pub mod composition_window;
pub mod dpi;
pub mod fonts;
pub mod icon;
pub mod keys;
mod palette;
pub mod panel;
pub mod panel_host;
pub mod settings_window;
mod text_render;
pub mod tray;

pub use candidate_window::{
    CandidateWindow, set_dismiss_handler, set_pick_handler, set_weight_handler,
};
pub use composition_window::CompositionWindow;
pub use panel::{PastePanel, copy_to_clipboard};

/// 关掉所有常驻窗口（托盘、面板宿主、设置窗口）。
///
/// 卸载时用：这几个进程各自握着 `DLZ-SRF.exe` 的映像，不退出就删不掉文件。
/// 发 `WM_CLOSE` 让它们走正常的收尾路径（托盘图标会自己摘掉），比 `taskkill`
/// 温和，也不会把正在写的配置文件截成半个。
pub fn close_all_windows() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, PostMessageW, WM_CLOSE,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // 回调里不碰外部状态，直接判断类名
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return BOOL(1);
        }
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        let ours = matches!(
            name.as_str(),
            "DLZSRF.Tray" | "DLZSRF.PanelHost" | "DLZSRF.SettingsWindow"
        );
        if ours {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        let _ = lparam;
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(0));
    }
}
