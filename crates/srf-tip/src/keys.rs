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
        // 搜狗习惯：组字时 `-` / `=` 翻页，比伸手去按 PageUp/PageDown 顺手
        0xBD => Some(Key::PageUp),
        0xBB => Some(Key::PageDown),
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

/// 中文标点：这个键在中文状态下该出哪个全角符号。
///
/// 跟搜狗 13.10 的中文标点一致（美式键盘）。`composing` 为真时单引号是
/// 拼音音节分隔符（`xi'an`），不能当标点吃掉，所以那里返回 `None`。
///
/// 只覆盖 OEM 那一排符号键：字母数字留给候选选择和原样透传。
pub fn chinese_punct(vk: u32, composing: bool) -> Option<&'static str> {
    let shift = is_shift_held();
    if shift {
        // Shift+数字：搜狗给的是全角符号，不是 ASCII 那个
        match vk {
            0x31 => return Some("！"),
            0x32 => return Some("＠"),
            0x33 => return Some("＃"),
            0x34 => return Some("￥"),
            0x35 => return Some("％"),
            0x36 => return Some("……"),
            0x37 => return Some("＆"),
            0x38 => return Some("＊"),
            0x39 => return Some("（"),
            0x30 => return Some("）"),
            _ => {}
        }
    }
    Some(match vk {
        // ,  →  ，            Shift+, →  ，
        0xBC => "，",
        // .  →  。            Shift+. →  ．
        0xBE if shift => "．",
        0xBE => "。",
        // ;  →  ；            Shift+; →  ：
        0xBA if shift => "：",
        0xBA => "；",
        // /  →  、            Shift+/ →  ？
        0xBF if shift => "？",
        0xBF => "、",
        // \  →  、            Shift+\ →  ｜
        0xDC if shift => "｜",
        0xDC => "、",
        // [ ] →  【 】        Shift+[ ] →  ｛ ｝
        0xDB if shift => "｛",
        0xDB => "【",
        0xDD if shift => "｝",
        0xDD => "】",
        // 单引号出弯引号；组字中它是音节分隔符，放行
        0xDE if composing => return None,
        0xDE if shift => "“",
        0xDE => "‘",
        // 反引号同样给弯引号
        0xC0 if composing => return None,
        0xC0 if shift => "”",
        0xC0 => "’",
        _ => return None,
    })
}
