//! 虚拟键码 → 输入会话的按键。TIP 只做翻译，语义全在 `srf_engine::session` 里。

use srf_engine::session::Key;

/// 能开始/继续中文输入的可打印键。
pub fn printable_from_vk(vk: u32) -> bool {
    matches!(vk, 0x30..=0x5A | 0xBA..=0xDF | 0xE2)
}

/// 映射成会话按键。`None` 表示这个键输入法不关心，原样交给应用。
pub fn key_from_vk(vk: u32) -> Option<Key> {
    match vk {
        // A–Z
        0x41..=0x5A => Some(Key::Char((b'a' + (vk - 0x41) as u8) as char)),
        // 数字主键盘
        0x30..=0x39 => Some(Key::Digit((vk - 0x30) as u8)),
        0x20 => Some(Key::Space),
        0x0D => Some(Key::Enter),
        0x1B => Some(Key::Escape),
        0x08 => Some(Key::Backspace),
        0x21 => Some(Key::PageUp),
        0x22 => Some(Key::PageDown),
        0x25 => Some(Key::Left),
        0x26 => Some(Key::Up),
        0x27 => Some(Key::Right),
        0x28 => Some(Key::Down),
        // 单引号是拼音音节分隔符（xi'an）
        0xDE => Some(Key::Char('\'')),
        _ => None,
    }
}

/// Ctrl / Alt 按着的时候一律不碰，留给应用（Ctrl+C、Alt+Tab、Alt+数字…）。
pub fn is_control_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU};
    unsafe {
        (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0
            || (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0
    }
}

/// Shift 是否按着。Shift+数字出的是符号，不能当候选选择用。
pub fn is_shift_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_SHIFT};
    unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}
