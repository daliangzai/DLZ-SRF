//! 粘贴板面板的常驻宿主：注册全局热键，按一下弹面板，回车把文字送进剪贴板。
//!
//! 为什么不放进 TIP：TIP 活在别人的进程里，一个宿主一份，光标在哪个窗口就在
//! 哪个进程；全局热键只能有一个主人。所以这里单独跑一个进程，只做三件事：
//! 守着热键、弹出面板、把结果写进剪贴板。
//!
//! 面板本身（`crate::panel`）不持有词库，候选走 `srf-client` 问引擎，
//! 和 TIP 共用同一份排序与学习记录。

use std::path::PathBuf;

use srf_client::EngineHandle;
use srf_config::{Appearance, Settings};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, MSG, PostQuitMessage, RegisterClassW, SetWindowLongPtrW, TranslateMessage,
    WM_CLOSE, WM_DESTROY, WM_HOTKEY, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Result, w};

use crate::panel::{PastePanel, copy_to_clipboard};

const HOTKEY_ID: i32 = 0xD1;

struct HostState {
    /// 第一次按热键时才建窗：不当输入时这个进程只占几 MB
    panel: Option<PastePanel>,
    engine: EngineHandle,
    /// 当前注册的热键，配置热更新后要比较是否变了
    registered: Option<srf_config::Hotkey>,
}

/// 常驻。返回只可能是致命错误（建窗失败）。
pub fn run(install_dir: PathBuf) -> Result<()> {
    unsafe {
        // 面板是独立进程，可以按显示器声明 DPI 意识：不然 150% 缩放下窗口
        // 会被系统整块位图拉伸，字发虚，和候选窗的清晰度对不上
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
        let class = w!("DLZSRF.PanelHost");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        // 消息窗：不可见、不进任务栏，只用来收 WM_HOTKEY
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("DLZSRF.PanelHost"),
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

        let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
        let state = Box::into_raw(Box::new(HostState {
            panel: None,
            engine: EngineHandle::new(install_dir),
            registered: None,
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        // 面板关窗时把文字复制到剪贴板。回调是全局单槽，整个进程只有这一份
        crate::panel::set_close_handler(Some(on_panel_close));

        // 预热引擎：热键按下去的那一刻再读 16 MB 词库会有一秒空白
        (*state).engine.ensure();
        register(hwnd, &mut *state, &settings);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

/// 按配置注册（或换绑）全局热键。已经被别的程序占着就记一笔，不致命。
unsafe fn register(hwnd: HWND, state: &mut HostState, settings: &Settings) {
    unsafe {
        let want = settings.hotkeys.paste_panel;
        if state.registered == Some(want) {
            return;
        }
        if state.registered.is_some() {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            state.registered = None;
        }
        if !settings.hotkeys.paste_panel_enabled {
            return;
        }
        let mods = HOT_KEY_MODIFIERS(want.modifiers.bits() | MOD_NOREPEAT.0);
        match RegisterHotKey(Some(hwnd), HOTKEY_ID, mods, want.key.0 as u32) {
            Ok(()) => {
                state.registered = Some(want);
                crate::panel::log_line(format!("热键已注册：{}", want));
            }
            Err(e) => crate::panel::log_line(format!("热键 {} 注册失败：{}", want, e.code())),
        }
    }
}

/// 面板关闭时的回调：有字就进剪贴板，用户回游戏按 `Ctrl+V` 即可。
fn on_panel_close(text: &str) {
    if !text.is_empty() && copy_to_clipboard(text) {
        crate::panel::log_line(format!("已复制 {} 字到剪贴板", text.chars().count()));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        // 卸载时 `close_all_windows` 会发 WM_CLOSE：正常走销毁 → 退出消息循环
        if msg == WM_CLOSE {
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        if msg != WM_HOTKEY {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HostState;
        if ptr.is_null() {
            return LRESULT(0);
        }
        let state = &mut *ptr;

        // 每次按热键都重读配置：改过热键或外观后不用重启这个进程
        let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
        register(hwnd, state, &settings);
        if !settings.hotkeys.paste_panel_enabled {
            return LRESULT(0);
        }

        let visible = state.panel.as_ref().is_some_and(|p| p.is_visible());
        if visible {
            if let Some(panel) = state.panel.as_mut() {
                panel.close();
            }
            return LRESULT(0);
        }

        // 外观用配置里的那份；面板自己有底色和字号，和候选窗一致
        let appearance: &Appearance = &settings.appearance;
        let page_size = settings.engine.page_size;
        if state.panel.is_none() {
            match PastePanel::new(state.engine.clone(), page_size) {
                Ok(panel) => state.panel = Some(panel),
                Err(e) => {
                    crate::panel::log_line(format!("面板建不出来：{}", e.code()));
                    return LRESULT(0);
                }
            }
        }
        if let Some(panel) = state.panel.as_mut() {
            panel.open(appearance, page_size);
            panel.set_candidate_selection(settings.engine.arrows_select_candidate);
        }
        LRESULT(0)
    }
}
