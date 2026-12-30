//! 虚拟键码 → 输入语义：字面字符、全角转换、中文标点。
//!
//! TIP 和粘贴板面板共用这一份。同一个键在两边必须得到同一个字符，否则同一句话
//! 在文档里打出来和在面板里复制出去会不一样。
//!
//! 中文标点表照抄搜狗 13.10 的 `punctures.ini`
//! （`data/fixtures/system/punctures.ini`，34 条，含 Shift 组合）。旧版凭印象
//! 写的映射有三处明显错：反引号给成了右引号、Shift+, 给成了逗号、Shift+. 给成了
//! 句点。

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
        // Delete 只在组字中接住：改拼音时删插入点右边那个字母
        0x2E => Some(Key::Delete),
        // 物理 PageUp / PageDown；`-` / `=` 的翻页由可改绑的 page_prev / page_next 热键处理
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

/// Caps Lock 是否开着。全角字母的大小写靠它和 Shift 共同决定。
pub fn is_caps_on() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
    unsafe { (GetKeyState(VK_CAPITAL.0 as i32) as u16 & 1) != 0 }
}

/// 当前按着的修饰键，用来和用户配置的内置热键逐个比对。
pub fn current_modifiers() -> srf_config::Modifiers {
    use srf_config::Modifiers;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    unsafe {
        let down = |vk: i32| (GetKeyState(vk) as u16 & 0x8000) != 0;
        let mut mods = Modifiers::NONE;
        if down(VK_CONTROL.0 as i32) {
            mods |= Modifiers::CONTROL;
        }
        if down(VK_MENU.0 as i32) {
            mods |= Modifiers::ALT;
        }
        if down(VK_SHIFT.0 as i32) {
            mods |= Modifiers::SHIFT;
        }
        if down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32) {
            mods |= Modifiers::WIN;
        }
        mods
    }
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

/// 中文状态下一个键往文档里写什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chinese {
    /// 拼音音节分隔符（`xi'an`），交给引擎，不当标点
    Separator,
    /// 弯引号。开引号还是闭引号取决于光标前一个字符，由 [`smart_quote`] 决定
    Quote { single: bool },
    /// 直接插入这段文字
    Text(&'static str),
}

/// 中文标点：这个键在中文状态下该出什么。
///
/// `composing` 为真表示正在组字。`full_width` 选表的哪一列：搜狗把「中文标点
/// + 半角」和「中文标点 + 全角」分成 ChHalf / ChFull 两列，多数条目相同，
/// `~ \ [ ] { } @ # % & * =` 这些才不一样。
pub fn chinese_punct(vk: u32, shift: bool, composing: bool, full_width: bool) -> Option<Chinese> {
    // 组字时 `-` / `=` 是翻页键，不能当标点吃掉。按着 Shift 的两个（—— ＋）
    // 不是翻页，照常出符号。
    if composing && !shift && matches!(vk, 0xBD | 0xBB) {
        return None;
    }
    if vk == 0xDE {
        // 组字时的单引号是音节分隔符（xi'an）；Shift+单引号是双引号，照常出
        if composing && !shift {
            return Some(Chinese::Separator);
        }
        return Some(Chinese::Quote { single: !shift });
    }
    let (half, full) = punct_table(vk, shift)?;
    Some(Chinese::Text(if full_width { full } else { half }))
}

/// 搜狗 `punctures.ini` 那张表：(半角, 全角)。
fn punct_table(vk: u32, shift: bool) -> Option<(&'static str, &'static str)> {
    Some(match (vk, shift) {
        // 反引号：搜狗把它映射成间隔号 `·`，但中英文混排的代码里真正要打的是
        // 反引号本身（Markdown 代码块、Shell 变量）。这一条按实用性改，不照抄 ini。
        // Shift 照旧是波浪号。
        (0xC0, false) => ("`", "｀"),
        (0xC0, true) => ("~", "～"),
        (0x31, true) => ("！", "！"),
        (0x32, true) => ("@", "＠"),
        (0x33, true) => ("#", "＃"),
        (0x34, true) => ("￥", "￥"),
        (0x35, true) => ("%", "％"),
        (0x36, true) => ("……", "……"),
        (0x37, true) => ("&", "＆"),
        (0x38, true) => ("*", "×"),
        (0x39, true) => ("（", "（"),
        (0x30, true) => ("）", "）"),
        (0xBD, false) => ("-", "－"),
        (0xBD, true) => ("——", "——"),
        (0xBB, false) => ("=", "＝"),
        (0xBB, true) => ("+", "＋"),
        // 反斜杠：半角给顿号，全角才是 ＼
        (0xDC, false) => ("、", "＼"),
        (0xDC, true) => ("|", "｜"),
        (0xDB, false) => ("【", "【"),
        (0xDB, true) => ("{", "｛"),
        (0xDD, false) => ("】", "】"),
        (0xDD, true) => ("}", "｝"),
        (0xBA, false) => ("；", "；"),
        (0xBA, true) => ("：", "："),
        (0xBC, false) => ("，", "，"),
        (0xBC, true) => ("《", "《"),
        (0xBE, false) => ("。", "。"),
        (0xBE, true) => ("》", "》"),
        (0xBF, false) => ("/", "/"),
        (0xBF, true) => ("？", "？"),
        _ => return None,
    })
}

/// 中文标点该按「开 / 闭 / 普通」怎么处理。
///
/// 中文标点几乎都成对：`（）`、`【】`、`《》`、`“”`、`‘’`。用户按了开符号，
/// 闭符号就该跟着出来，插入点落在中间；再按一次同一个键（或按对应的闭符号键）
/// 就是把插入点挪过已经在那里的闭符号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Punct {
    /// 成对符号的开头，`close` 是它的闭符号
    Open {
        open: &'static str,
        close: &'static str,
    },
    /// 成对符号的结尾
    Close(&'static str),
    /// 弯引号：同一个键既开又闭，看光标上下文
    Quote { single: bool },
    /// 不成对的单个字符
    Plain(&'static str),
}

/// 把一个中文标点字符归类。
pub fn classify(text: &'static str) -> Punct {
    // 弯引号单独处理：开闭是同一个键
    match text {
        "“" | "”" => return Punct::Quote { single: false },
        "‘" | "’" => return Punct::Quote { single: true },
        _ => {}
    }
    if let Some(close) = pair_close(text) {
        return Punct::Open { open: text, close };
    }
    if let Some(open) = pair_open(text) {
        return Punct::Close(open);
    }
    Punct::Plain(text)
}

/// 中文标点里成对出现的那些：按下开符号时，闭符号一起补上。
///
/// 用户要的这一条：打 `“` 自动补 `”`，插入点落在中间，接着打的字就在引号里。
/// 方括号、圆括号、书名号同理；`Shift+[` 出的 `｛` 也补 `｝`。
pub fn pair_close(open: &str) -> Option<&'static str> {
    Some(match open {
        "“" => "”",
        "‘" => "’",
        "【" => "】",
        "（" => "）",
        "《" => "》",
        "〈" => "〉",
        "「" => "」",
        "『" => "』",
        "｛" => "｝",
        _ => return None,
    })
}

/// 反向查：这个闭符号属于哪个开符号。按闭符号键时用来配对。
pub fn pair_open(close: &str) -> Option<&'static str> {
    Some(match close {
        "”" => "“",
        "’" => "‘",
        "】" => "【",
        "）" => "（",
        "》" => "《",
        "〉" => "〈",
        "」" => "「",
        "』" => "『",
        "｝" => "｛",
        _ => return None,
    })
}

pub fn smart_quote(single: bool, prev: Option<char>) -> &'static str {
    let opening = match prev {
        None => true,
        // 紧跟开引号 → 该收；紧跟闭引号 → 该开
        Some('‘') => false,
        Some('’') => true,
        Some('“') => false,
        Some('”') => true,
        // 字母、数字、汉字后面是闭引号；空白和各种标点后面是开引号
        Some(c) if c.is_alphanumeric() => false,
        Some(_) => true,
    };
    match (single, opening) {
        (true, true) => "‘",
        (true, false) => "’",
        (false, true) => "“",
        (false, false) => "”",
    }
}

#[cfg(test)]
mod tests {
    use super::{Chinese, chinese_punct, full_width_char, smart_quote};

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

    #[test]
    fn slash_stays_ascii_in_chinese_mode() {
        for composing in [false, true] {
            for full_width in [false, true] {
                assert_eq!(
                    chinese_punct(0xBF, false, composing, full_width),
                    Some(Chinese::Text("/"))
                );
                assert_eq!(
                    chinese_punct(0xBF, true, composing, full_width),
                    Some(Chinese::Text("？"))
                );
            }
        }
        assert_eq!(
            chinese_punct(0xDC, false, false, false),
            Some(Chinese::Text("、"))
        );
    }

    #[test]
    fn backtick_types_the_backtick_itself() {
        // 搜狗 ini 把它映射成间隔号，代码里没法用；这里改成反引号本身
        assert_eq!(
            chinese_punct(0xC0, false, false, false),
            Some(Chinese::Text("`"))
        );
        assert_eq!(
            chinese_punct(0xC0, false, false, true),
            Some(Chinese::Text("｀"))
        );
        assert_eq!(
            chinese_punct(0xC0, true, false, false),
            Some(Chinese::Text("~"))
        );
        assert_eq!(
            chinese_punct(0xC0, true, false, true),
            Some(Chinese::Text("～"))
        );
    }

    #[test]
    fn shifted_comma_and_period_are_chinese_brackets() {
        assert_eq!(
            chinese_punct(0xBC, true, false, false),
            Some(Chinese::Text("《"))
        );
        assert_eq!(
            chinese_punct(0xBE, true, false, true),
            Some(Chinese::Text("》"))
        );
    }

    #[test]
    fn shifted_eight_is_a_cross_in_full_width() {
        assert_eq!(
            chinese_punct(0x38, true, false, false),
            Some(Chinese::Text("*"))
        );
        assert_eq!(
            chinese_punct(0x38, true, false, true),
            Some(Chinese::Text("×"))
        );
    }

    #[test]
    fn quote_is_a_separator_only_while_composing() {
        assert_eq!(
            chinese_punct(0xDE, false, true, false),
            Some(Chinese::Separator)
        );
        assert_eq!(
            chinese_punct(0xDE, false, false, false),
            Some(Chinese::Quote { single: true })
        );
        assert_eq!(
            chinese_punct(0xDE, true, true, false),
            Some(Chinese::Quote { single: false }),
            "组字时 Shift+引号是双引号，不是分隔符"
        );
    }

    #[test]
    fn page_keys_stay_page_keys_while_composing() {
        assert_eq!(chinese_punct(0xBD, false, true, false), None);
        assert_eq!(chinese_punct(0xBB, false, true, false), None);
        // 按着 Shift 就不是翻页了
        assert_eq!(
            chinese_punct(0xBD, true, true, false),
            Some(Chinese::Text("——"))
        );
    }

    #[test]
    fn bracket_pairs_are_classified_both_ways() {
        use super::{Punct, classify};
        assert_eq!(
            classify("【"),
            Punct::Open {
                open: "【",
                close: "】"
            }
        );
        assert_eq!(classify("】"), Punct::Close("【"));
        assert_eq!(
            classify("《"),
            Punct::Open {
                open: "《",
                close: "》"
            }
        );
        assert_eq!(classify("）"), Punct::Close("（"));
        assert_eq!(classify("。"), Punct::Plain("。"));
        assert_eq!(classify("，"), Punct::Plain("，"));
        // 弯引号单独归类，开闭取决于上下文
        assert_eq!(classify("“"), Punct::Quote { single: false });
        assert_eq!(classify("’"), Punct::Quote { single: true });
    }

    #[test]
    fn quotes_open_and_close_by_context() {
        assert_eq!(smart_quote(true, None), "‘");
        assert_eq!(smart_quote(true, Some(' ')), "‘");
        assert_eq!(smart_quote(true, Some('：')), "‘");
        assert_eq!(smart_quote(true, Some('你')), "’");
        assert_eq!(smart_quote(true, Some('‘')), "’");
        assert_eq!(smart_quote(true, Some('’')), "‘");
        assert_eq!(smart_quote(false, Some('好')), "”");
        assert_eq!(smart_quote(false, Some('“')), "”");
        assert_eq!(smart_quote(false, Some('”')), "“");
    }
}
