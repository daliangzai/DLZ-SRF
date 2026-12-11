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

/// Caps Lock 是否开着。全角字母的大小写靠它和 Shift 共同决定。
pub fn is_caps_on() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
    unsafe { (GetKeyState(VK_CAPITAL.0 as i32) as u16 & 1) != 0 }
}

/// 全角模式下这个键该出哪个字符。`None` 表示这个键不受全角影响。
///
/// 映射规则和 Windows 自带的全角输入一致：ASCII 可见字符整体偏移 `0xFEE0`，
/// 空格换成表意空格 `U+3000`。字母大小写由 Shift / Caps Lock 决定。
pub fn full_width_char(vk: u32, shift: bool, caps: bool) -> Option<char> {
    // 先归一化成「如果不按 Shift 会出哪个 ASCII 字符」，再按上档表替换
    let half = match vk {
        // 字母：大小写 = Shift XOR Caps
        0x41..=0x5A => {
            let upper = shift ^ caps;
            let c = if upper {
                vk as u8 as char
            } else {
                (vk as u8 + 0x20) as char
            };
            return Some(wide(c));
        }
        // 主键盘数字与上档符号
        0x30..=0x39 => {
            if shift {
                [')', '!', '@', '#', '$', '%', '^', '&', '*', '('][(vk - 0x30) as usize]
            } else {
                (vk as u8) as char
            }
        }
        // OEM 符号键：不按 Shift 的那个字符；按 Shift 时换成上档
        0xBA => {
            if shift {
                ':'
            } else {
                ';'
            }
        }
        0xBB => {
            if shift {
                '+'
            } else {
                '='
            }
        }
        0xBC => {
            if shift {
                '<'
            } else {
                ','
            }
        }
        0xBD => {
            if shift {
                '_'
            } else {
                '-'
            }
        }
        0xBE => {
            if shift {
                '>'
            } else {
                '.'
            }
        }
        0xBF => {
            if shift {
                '?'
            } else {
                '/'
            }
        }
        0xC0 => {
            if shift {
                '~'
            } else {
                '`'
            }
        }
        0xDB => {
            if shift {
                '{'
            } else {
                '['
            }
        }
        0xDC => {
            if shift {
                '|'
            } else {
                '\\'
            }
        }
        0xDD => {
            if shift {
                '}'
            } else {
                ']'
            }
        }
        0xDE => {
            if shift {
                '"'
            } else {
                '\''
            }
        }
        0x20 => ' ',
        _ => return None,
    };
    Some(wide(half))
}

/// ASCII → 全角。
fn wide(c: char) -> char {
    match c {
        ' ' => '\u{3000}',
        '\u{21}'..='\u{7E}' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

/// 全角模式下会被输入法接手的键：英文状态的字母数字符号，以及数字符号。
pub fn is_width_key(vk: u32) -> bool {
    printable_from_vk(vk) && vk != 0xE2
}

#[cfg(test)]
mod tests {
    use super::full_width_char;

    #[test]
    fn letters_follow_shift_and_caps() {
        assert_eq!(full_width_char(0x41, false, false), Some('ａ'));
        assert_eq!(full_width_char(0x41, true, false), Some('Ａ'));
        // Caps 开着、Shift 没按 → 大写
        assert_eq!(full_width_char(0x41, false, true), Some('Ａ'));
        // Caps 开着、Shift 按下 → 小写（和普通键盘一致）
        assert_eq!(full_width_char(0x41, true, true), Some('ａ'));
    }

    #[test]
    fn digits_map_to_fullwidth_and_symbols() {
        assert_eq!(full_width_char(0x30, false, false), Some('０'));
        assert_eq!(full_width_char(0x39, false, false), Some('９'));
        assert_eq!(full_width_char(0x31, true, false), Some('！'));
        assert_eq!(full_width_char(0x39, true, false), Some('（'));
    }

    #[test]
    fn punctuation_and_space_go_wide() {
        assert_eq!(full_width_char(0xBC, false, false), Some('，'));
        assert_eq!(full_width_char(0xBF, true, false), Some('？'));
        assert_eq!(full_width_char(0xBD, false, false), Some('－'));
        assert_eq!(full_width_char(0x20, false, false), Some('\u{3000}'));
        assert_eq!(
            full_width_char(0x1B, false, false),
            None,
            "Esc 不该被全角化"
        );
    }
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
