//! 颜色与热键的字符串表示。
//!
//! 配置文件里出现的所有颜色都写成 `#RRGGBB` 或 `rgba(r,g,b,a)`，解析失败会带上是哪个字段，
//! 因为手改配置写错一个字符就静默回落成默认值，很难发现。

use std::fmt;
use std::str::FromStr;

/// 8 位 sRGB 颜色，alpha 为线性 0.0–1.0。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// 供 wgpu 直接使用的归一化浮点数组。
    pub fn to_array(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a,
        ]
    }

    /// 预乘 alpha 后的线性颜色，给 DWM tint 使用。
    pub fn premultiplied(self) -> [f32; 4] {
        let [r, g, b, a] = self.to_array();
        [r * a, g * a, b * a, a]
    }

    /// 亮度对比，用来决定候选文字用深色还是浅色。
    pub fn luminance(self) -> f32 {
        let f = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(self.r) + 0.7152 * f(self.g) + 0.0722 * f(self.b)
    }

    /// WCAG 相对对比度，1.0–21.0。文字相对背景一般要求至少 4.5。
    pub fn contrast_ratio(self, other: Color) -> f32 {
        let a = self.luminance();
        let b = other.luminance();
        let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// 保证前景色在 `bg` 上至少有 `min_ratio` 的对比度。
    ///
    /// 已经达标就原样返回；不达标时往底色对面那头调——深底向白、浅底向黑，
    /// 二分出刚好达标的最小偏移，尽量保住主题色相。带 alpha 的颜色先按底色
    /// 合成再判断，因为实际看到的就是合成后的颜色。
    pub fn ensure_contrast(self, bg: Color, min_ratio: f32) -> Color {
        let a = self.a.clamp(0.0, 1.0);
        let fg = if a >= 1.0 {
            Color::rgb(self.r, self.g, self.b)
        } else {
            let over = |x: u8, y: u8| (x as f32 * a + y as f32 * (1.0 - a)).round() as u8;
            Color::rgb(over(self.r, bg.r), over(self.g, bg.g), over(self.b, bg.b))
        };
        if fg.contrast_ratio(bg) >= min_ratio {
            return fg;
        }
        // 白、黑哪个在底色上对比度更高就往哪边调
        let toward_white =
            Color::rgb(255, 255, 255).contrast_ratio(bg) > Color::rgb(0, 0, 0).contrast_ratio(bg);
        let endpoint = if toward_white { 255.0 } else { 0.0 };
        let shade = |t: f32| {
            let ch = |v: u8| {
                (v as f32 + (endpoint - v as f32) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            Color::rgb(ch(fg.r), ch(fg.g), ch(fg.b))
        };
        if shade(1.0).contrast_ratio(bg) < min_ratio {
            return shade(1.0);
        }
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            if shade(mid).contrast_ratio(bg) >= min_ratio {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        shade(hi)
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix('#') {
            return parse_hex(hex);
        }
        if matches!(s.len(), 3 | 6 | 8) && s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return parse_hex(s);
        }
        let lower = s.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("rgba(")
            .or_else(|| lower.strip_prefix("rgb("))
            .and_then(|r| r.strip_suffix(')'))
        {
            return parse_rgba(inner);
        }
        if let Some(inner) = lower
            .strip_prefix("hsl(")
            .or_else(|| lower.strip_prefix("hsla("))
            .and_then(|r| r.strip_suffix(')'))
        {
            return parse_hsl(inner);
        }
        Err(format!(
            "无法识别的颜色 `{s}`，支持 HEX、rgb(r,g,b)、rgba(r,g,b,a)、hsl(h,s%,l%)"
        ))
    }
}

fn parse_hsl(inner: &str) -> Result<Color, String> {
    let parts: Vec<_> = inner
        .split([',', '/', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    if !(3..=4).contains(&parts.len()) {
        return Err("hsl() 需要色相、饱和度、亮度，可选 alpha".into());
    }
    let number = |s: &str| -> Result<f32, String> {
        s.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("颜色分量 `{s}` 应为有限数字"))
    };
    let percent = |s: &str| -> Result<f32, String> {
        let v = number(s.strip_suffix('%').ok_or("饱和度和亮度需要 %")?)?;
        if !(0.0..=100.0).contains(&v) {
            return Err("百分比超出 0–100%".into());
        }
        Ok(v / 100.0)
    };
    let h = number(parts[0].trim_end_matches("deg"))?.rem_euclid(360.0) / 60.0;
    let s = percent(parts[1])?;
    let l = percent(parts[2])?;
    let a = if parts.len() == 4 {
        let v = if parts[3].ends_with('%') {
            percent(parts[3])?
        } else {
            number(parts[3])?
        };
        if !(0.0..=1.0).contains(&v) {
            return Err("alpha 超出 0–1".into());
        }
        v
    } else {
        1.0
    };
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u8 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let ch = |v: f32| ((v + l - c * 0.5) * 255.0).round() as u8;
    Ok(Color::rgba(ch(r), ch(g), ch(b), a))
}

fn parse_hex(hex: &str) -> Result<Color, String> {
    let expand = |c: char| -> Result<u8, String> {
        c.to_digit(16)
            .map(|d| (d * 17) as u8)
            .ok_or_else(|| format!("十六进制颜色含非法字符 `{c}`"))
    };
    let bytes: Vec<char> = hex.chars().collect();
    match bytes.len() {
        3 => Ok(Color::rgb(
            expand(bytes[0])?,
            expand(bytes[1])?,
            expand(bytes[2])?,
        )),
        6 | 8 => {
            let pair = |i: usize| -> Result<u8, String> {
                let hi = bytes[i].to_digit(16).ok_or("非法十六进制")?;
                let lo = bytes[i + 1].to_digit(16).ok_or("非法十六进制")?;
                Ok((hi * 16 + lo) as u8)
            };
            let a = if bytes.len() == 8 {
                pair(6)? as f32 / 255.0
            } else {
                1.0
            };
            Ok(Color::rgba(pair(0)?, pair(2)?, pair(4)?, a))
        }
        n => Err(format!("十六进制颜色长度应为 3、6 或 8，实际 {n}")),
    }
}

fn parse_rgba(inner: &str) -> Result<Color, String> {
    let parts: Vec<&str> = inner.split(['/', ',']).map(str::trim).collect();
    if parts.len() < 3 || parts.len() > 4 {
        return Err("rgba() 需要 3 或 4 个分量".into());
    }
    let channel = |i: usize| -> Result<u8, String> {
        let raw = parts[i];
        let v: u32 = raw
            .parse()
            .map_err(|_| format!("rgba() 第 {} 个分量 `{raw}` 不是整数", i + 1))?;
        if v > 255 {
            return Err(format!("rgba() 第 {} 个分量 {v} 超出 0–255", i + 1));
        }
        Ok(v as u8)
    };
    let r = channel(0)?;
    let g = channel(1)?;
    let b = channel(2)?;
    let a = if parts.len() == 4 {
        let v: f32 = parts[3]
            .parse()
            .map_err(|_| format!("rgba() alpha `{}` 不是数字", parts[3]))?;
        if !(0.0..=1.0).contains(&v) {
            return Err(format!("rgba() alpha {v} 超出 0.0–1.0"));
        }
        v
    } else {
        1.0
    };
    Ok(Color::rgba(r, g, b, a))
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.a >= 1.0 {
            write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            write!(f, "rgba({}, {}, {}, {:.2})", self.r, self.g, self.b, self.a)
        }
    }
}

impl serde::Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// Windows 虚拟键码，只覆盖候选窗会用到的那些。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Vk(pub u16);

impl Vk {
    pub const fn from_char(c: char) -> Option<Self> {
        match c {
            'A'..='Z' => Some(Vk(c as u16)),
            '0'..='9' => Some(Vk(c as u16)),
            _ => None,
        }
    }
}

impl fmt::Display for Vk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = char::from_u32(self.0 as u32).unwrap_or('?');
        write!(f, "{c}")
    }
}

/// 修饰键。位值与 Win32 `MOD_ALT` / `MOD_CONTROL` / `MOD_SHIFT` / `MOD_WIN` 一致，
/// 可以直接传给 `RegisterHotKey`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Modifiers(pub u32);

impl Modifiers {
    pub const NONE: Self = Self(0);
    pub const ALT: Self = Self(0x0001);
    pub const CONTROL: Self = Self(0x0002);
    pub const SHIFT: Self = Self(0x0004);
    pub const WIN: Self = Self(0x0008);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl fmt::Display for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names = Vec::new();
        if self.contains(Self::CONTROL) {
            names.push("Ctrl");
        }
        if self.contains(Self::ALT) {
            names.push("Alt");
        }
        if self.contains(Self::SHIFT) {
            names.push("Shift");
        }
        if self.contains(Self::WIN) {
            names.push("Win");
        }
        write!(f, "{}", names.join("+"))
    }
}

impl serde::Serialize for Modifiers {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Modifiers {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        let mut m = Self::NONE;
        for part in raw.split('+') {
            match part.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => m |= Self::CONTROL,
                "alt" => m |= Self::ALT,
                "shift" => m |= Self::SHIFT,
                "win" | "super" | "meta" => m |= Self::WIN,
                "" => {}
                other => {
                    return Err(serde::de::Error::custom(format!(
                        "无法识别的修饰键 `{other}`"
                    )));
                }
            }
        }
        Ok(m)
    }
}

/// 全局热键，例如 `Ctrl+Alt+Space`。
///
/// 用 Win32 `RegisterHotKey` 语义：修饰键 + 单键。`F1`–`F24` 单独可用；字母数字必须有修饰键，
/// 否则会把普通打字吃掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: Modifiers,
    pub key: Vk,
}

impl Hotkey {
    /// 空绑定：配置里写成空串，界面上就是「未设置」，内置键位遇到它直接停用。
    pub const fn disabled() -> Self {
        Self {
            modifiers: Modifiers::NONE,
            key: Vk(0),
        }
    }

    pub const fn is_disabled(&self) -> bool {
        self.key.0 == 0
    }

    /// 只用于**全局**热键。全局裸键会吞掉普通打字，所以字母数字必须有修饰键。
    ///
    /// 输入法内部的按键（翻页 `-`/`=`、选词 `1`–`9`）走另一条路径，不经过这个检查——
    /// 它们只在 composition 激活时生效，不存在"吞打字"的问题。
    pub fn is_plausible_global(&self) -> bool {
        let is_function_key = (0x70..=0x87).contains(&self.key.0);
        !self.is_disabled() && (self.modifiers.bits() != 0 || is_function_key)
    }

    /// 当前按下的修饰键与虚拟键是否正好匹配这个绑定。空绑定永不匹配。
    pub fn matches(&self, modifiers: Modifiers, key: u16) -> bool {
        !self.is_disabled() && self.key.0 == key && self.modifiers == modifiers
    }
}

impl FromStr for Hotkey {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        // 空串表示停用；单独一个 "Shift" 是「Shift 单击」键位，不是修饰键前缀。
        if trimmed.is_empty() {
            return Ok(Self::disabled());
        }
        if trimmed.eq_ignore_ascii_case("shift") {
            return Ok(Self {
                modifiers: Modifiers::NONE,
                key: Vk(0x10),
            });
        }
        let mut modifiers = Modifiers::NONE;
        let mut key = None;
        for raw in s.split('+') {
            let part = raw.trim();
            if part.is_empty() {
                continue;
            }
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= Modifiers::CONTROL,
                "alt" => modifiers |= Modifiers::ALT,
                "shift" => modifiers |= Modifiers::SHIFT,
                "win" | "super" | "meta" => modifiers |= Modifiers::WIN,
                other => {
                    if key.is_some() {
                        return Err(format!("热键 `{s}` 含多个主键"));
                    }
                    key = Some(parse_key(other)?);
                }
            }
        }
        let key = key.ok_or_else(|| format!("热键 `{s}` 缺少主键"))?;
        Ok(Hotkey { modifiers, key })
    }
}

fn parse_key(part: &str) -> Result<Vk, String> {
    if part.len() == 1 {
        let c = part.chars().next().unwrap();
        if let Some(vk) = Vk::from_char(c.to_ascii_uppercase()) {
            return Ok(vk);
        }
    }
    let vk = match part {
        "space" | "空格" => 0x20,
        "enter" | "回车" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "backspace" => 0x08,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "`" | "backquote" => 0xC0,
        "-" | "minus" => 0xBD,
        "=" | "equal" => 0xBB,
        "[" | "bracketleft" => 0xDB,
        "]" | "bracketright" => 0xDD,
        ";" | "semicolon" => 0xBA,
        "'" | "quote" => 0xDE,
        "," | "comma" => 0xBC,
        "." | "period" => 0xBE,
        "/" | "slash" => 0xBF,
        "\\" | "backslash" => 0xDC,
        other => {
            if let Some(rest) = other.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u16>() {
                    if (1..=24).contains(&n) {
                        return Ok(Vk(0x70 + n - 1));
                    }
                }
            }
            return Err(format!("无法识别的键名 `{other}`"));
        }
    };
    Ok(Vk(vk))
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_disabled() {
            return Ok(());
        }
        let mut parts = Vec::new();
        if self.modifiers.contains(Modifiers::CONTROL) {
            parts.push("Ctrl".to_string());
        }
        if self.modifiers.contains(Modifiers::ALT) {
            parts.push("Alt".to_string());
        }
        if self.modifiers.contains(Modifiers::SHIFT) {
            parts.push("Shift".to_string());
        }
        if self.modifiers.contains(Modifiers::WIN) {
            parts.push("Win".to_string());
        }
        let name = match self.key.0 {
            0x10 => "Shift".to_string(),
            0x20 => "Space".to_string(),
            0x0D => "Enter".to_string(),
            0x09 => "Tab".to_string(),
            0x1B => "Esc".to_string(),
            0x08 => "Backspace".to_string(),
            0x25 => "Left".to_string(),
            0x26 => "Up".to_string(),
            0x27 => "Right".to_string(),
            0x28 => "Down".to_string(),
            0x24 => "Home".to_string(),
            0x23 => "End".to_string(),
            0x21 => "PageUp".to_string(),
            0x22 => "PageDown".to_string(),
            0x2D => "Insert".to_string(),
            0x2E => "Delete".to_string(),
            0xC0 => "Backquote".to_string(),
            0xBD => "Minus".to_string(),
            0xBB => "Equal".to_string(),
            0xDB => "BracketLeft".to_string(),
            0xDD => "BracketRight".to_string(),
            0xBA => "Semicolon".to_string(),
            0xDE => "Quote".to_string(),
            0xBC => "Comma".to_string(),
            0xBE => "Period".to_string(),
            0xBF => "Slash".to_string(),
            0xDC => "Backslash".to_string(),
            v @ 0x70..=0x87 => format!("F{}", v - 0x70 + 1),
            v => char::from_u32(v as u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| format!("0x{v:X}")),
        };
        parts.push(name);
        write!(f, "{}", parts.join("+"))
    }
}

impl serde::Serialize for Hotkey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Hotkey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            modifiers: Modifiers::CONTROL | Modifiers::ALT,
            key: Vk(0x20),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_colors() {
        for raw in ["f80", "FF8000", "ff800080", "  Ff8000  "] {
            let prefixed = format!("#{}", raw.trim());
            assert_eq!(raw.parse::<Color>(), prefixed.parse::<Color>());
        }
        for raw in ["", "12", "fffff", "zz8800", "颜色"] {
            assert!(raw.parse::<Color>().is_err());
        }
        assert_eq!("#007AFF".parse::<Color>().unwrap(), Color::rgb(0, 122, 255));
        assert_eq!("#FFF".parse::<Color>().unwrap(), Color::rgb(255, 255, 255));
        let c = "#1C1C1E80".parse::<Color>().unwrap();
        assert_eq!((c.r, c.g, c.b), (28, 28, 30));
        assert!((c.a - 0.502).abs() < 0.01);
    }

    #[test]
    fn parse_rgba_colors() {
        let c = "rgba(28, 28, 30, 0.85)".parse::<Color>().unwrap();
        assert_eq!((c.r, c.g, c.b), (28, 28, 30));
        assert!((c.a - 0.85).abs() < 1e-6);
        assert_eq!("rgb(1,2,3)".parse::<Color>().unwrap(), Color::rgb(1, 2, 3));
    }

    #[test]
    fn hsl_colors_and_validation() {
        for (raw, expected) in [
            ("hsl(0, 100%, 50%)", Color::rgb(255, 0, 0)),
            ("HSL(120, 100%, 50%)", Color::rgb(0, 255, 0)),
            ("hsl(-120deg 100% 50%)", Color::rgb(0, 0, 255)),
            ("hsl(720, 0%, 50%)", Color::rgb(128, 128, 128)),
        ] {
            assert_eq!(raw.parse::<Color>().unwrap(), expected, "{raw}");
        }
        assert_eq!(
            "hsla(30,100%,50%,0.5)".parse::<Color>().unwrap(),
            Color::rgba(255, 128, 0, 0.5)
        );
        for raw in [
            "hsl(NaN,50%,50%)",
            "hsl(0,101%,50%)",
            "hsl(0,50,50%)",
            "hsl(0,0%,0%,2)",
            "hsl(0,0%)",
        ] {
            assert!(raw.parse::<Color>().is_err(), "{raw}");
        }
    }

    #[test]
    fn reject_bad_colors() {
        assert!("rgba(300,0,0,1)".parse::<Color>().is_err());
        assert!("#GGG".parse::<Color>().is_err());
        assert!("blue".parse::<Color>().is_err());
    }

    #[test]
    fn color_roundtrip() {
        for s in ["#007AFF", "rgba(28, 28, 30, 0.85)"] {
            let c: Color = s.parse().unwrap();
            let back: Color = c.to_string().parse().unwrap();
            assert!((c.a - back.a).abs() < 0.01);
            assert_eq!((c.r, c.g, c.b), (back.r, back.g, back.b));
        }
    }

    #[test]
    fn parse_hotkeys() {
        let hk: Hotkey = "Ctrl+Alt+Space".parse().unwrap();
        assert_eq!(hk.modifiers, Modifiers::CONTROL | Modifiers::ALT);
        assert_eq!(hk.key.0, 0x20);
        assert_eq!(hk.to_string(), "Ctrl+Alt+Space");

        let f: Hotkey = "F12".parse().unwrap();
        assert_eq!(f.key.0, 0x7B);
        assert!(f.is_plausible_global(), "F 键不需要修饰键");

        // 解析本身是宽松的：翻页键 `-`/`=` 就是裸键，只在 composition 内生效
        let bare: Hotkey = "Minus".parse().unwrap();
        assert_eq!(bare.key.0, 0xBD);
        assert!(!bare.is_plausible_global(), "裸键不能用作全局热键");
        assert_eq!(bare.to_string(), "Minus");

        assert!("Ctrl+Nope".parse::<Hotkey>().is_err());
        assert!("Ctrl+Alt+A+B".parse::<Hotkey>().is_err(), "多个主键应报错");

        // 空串 = 停用；序列化回去还是空串，配置文件里不会留半截热键。
        let off: Hotkey = "  ".parse().unwrap();
        assert!(off.is_disabled());
        assert_eq!(off.to_string(), "");
        assert!(!off.is_plausible_global());

        // Shift 单击是合法的主键写法，能原样往返
        let shift: Hotkey = "Shift".parse().unwrap();
        assert_eq!(shift.modifiers, Modifiers::NONE);
        assert_eq!(shift.key.0, 0x10);
        assert_eq!(shift.to_string(), "Shift");
        assert_eq!(shift.to_string().parse::<Hotkey>().unwrap(), shift);
        assert!(!shift.is_plausible_global(), "裸 Shift 只在内置键位里用");
    }

    #[test]
    fn hotkey_display_roundtrips_for_every_key() {
        for (name, vk) in [
            ("Minus", 0xBDu16),
            ("Equal", 0xBB),
            ("Comma", 0xBC),
            ("Period", 0xBE),
            ("Slash", 0xBF),
            ("Backquote", 0xC0),
            ("BracketLeft", 0xDB),
            ("BracketRight", 0xDD),
            ("Semicolon", 0xBA),
            ("Quote", 0xDE),
            ("Backslash", 0xDC),
        ] {
            let hk = Hotkey {
                modifiers: Modifiers::CONTROL,
                key: Vk(vk),
            };
            assert_eq!(hk.to_string(), format!("Ctrl+{name}"));
            let back: Hotkey = hk.to_string().parse().unwrap();
            assert_eq!(back.key.0, vk, "{name} 应能 round-trip");
        }
    }

    #[test]
    fn luminance_picks_contrast() {
        assert!(Color::rgb(255, 255, 255).luminance() > 0.9);
        assert!(Color::rgb(0, 0, 0).luminance() < 0.01);
        let white = Color::rgb(255, 255, 255);
        let black = Color::rgb(0, 0, 0);
        assert!((white.contrast_ratio(black) - 21.0).abs() < 0.01);
        assert!((white.contrast_ratio(white) - 1.0).abs() < 0.01);
    }

    #[test]
    fn ensure_contrast_fixes_highlight_on_custom_backgrounds() {
        // 用户自定义深蓝灰底 + 默认 macOS 蓝：原本只有 ~2.9:1，字糊在底色里
        let bg: Color = "#303841".parse().unwrap();
        let accent: Color = "#007AFF".parse().unwrap();
        assert!(accent.contrast_ratio(bg) < 3.0);
        let fixed = accent.ensure_contrast(bg, 4.5);
        assert!(
            fixed.contrast_ratio(bg) >= 4.5,
            "调整后仍不够清晰：{fixed:?} ({:.2})",
            fixed.contrast_ratio(bg)
        );
        assert!(fixed.luminance() > accent.luminance(), "深底应向白调");
        assert!(
            fixed.b > fixed.g && fixed.g > fixed.r,
            "应保住蓝色色相：{fixed:?}"
        );

        // 浅底上同一个主题色要往黑调
        let light_bg: Color = "#FAFAFC".parse().unwrap();
        let on_light = accent.ensure_contrast(light_bg, 4.5);
        assert!(on_light.contrast_ratio(light_bg) >= 4.5);
        assert!(on_light.luminance() < accent.luminance(), "浅底应向黑调");

        // 本来就达标的不改
        let white = Color::rgb(255, 255, 255);
        assert_eq!(white.ensure_contrast(Color::rgb(0, 0, 0), 4.5), white);
    }
}
