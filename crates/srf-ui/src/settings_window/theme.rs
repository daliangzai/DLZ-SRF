//! 设置窗自己的配色与字体。
//!
//! 设置窗是一个完全自绘的窗口：没有原生控件，所有卡片、开关、滑块的像素都由
//! `paint.rs` 画出来。好处是能做到和设计稿一致的层级、圆角、hover 状态；代价是
//! 颜色和字号必须集中在一个地方，不然几十处 `(r, g, b)` 会和深色模式对不上。
//!
//! 这里的两套调色板直接取自设计稿的 CSS 变量（浅色 / 深色各一套）。设计稿里
//! 那些半透明的 `rgba()` 在 GDI 里没有 alpha，统一在构造时按「叠在卡片上」的
//! 假设提前混好色——设置窗只有「窗口底 → 卡片 → 行」三层，这样混出来和浏览器
//! 里看到的一致。

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{DeleteObject, HFONT, HGDIOBJ};

use crate::fonts;

/// 一个 8 位 RGB。`COLORREF` 是 BGR 排列，转换只在这个文件里做一次。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b)
    }

    /// `self` 按 `t` 的比例混到 `other` 上（t=1 全取 self）。
    pub fn mix(self, other: Rgb, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let f = |a: u8, b: u8| (a as f32 * t + b as f32 * (1.0 - t)).round() as u8;
        Self(f(self.0, other.0), f(self.1, other.1), f(self.2, other.2))
    }

    /// 往黑色靠，`t` 是黑色的比例。等价于 CSS 的 `rgba(0,0,0,t)` 叠在上面。
    pub fn darken(self, t: f32) -> Self {
        self.mix(Self(0, 0, 0), t)
    }

    /// 往白色靠。
    pub fn lighten(self, t: f32) -> Self {
        self.mix(Self(255, 255, 255), t)
    }

    pub const fn colorref(self) -> COLORREF {
        COLORREF((self.0 as u32) | ((self.1 as u32) << 8) | ((self.2 as u32) << 16))
    }
}

/// 一整套界面颜色。
pub struct Palette {
    /// 标题栏、左侧导航、底部按钮条的底色。
    pub window: Rgb,
    /// 内容区底色（比窗口底亮一点，卡片才有地方浮起来）。
    pub canvas: Rgb,
    pub card: Rgb,
    pub card_border: Rgb,
    pub txt1: Rgb,
    pub txt2: Rgb,
    pub txt3: Rgb,
    pub line: Rgb,
    pub ctl: Rgb,
    pub ctl_border: Rgb,
    pub ctl_border_bottom: Rgb,
    pub accent: Rgb,
    pub accent_hover: Rgb,
    pub accent_soft: Rgb,
    pub nav_active: Rgb,
    pub switch_off: Rgb,
    pub track: Rgb,
    pub danger: Rgb,
    pub danger_hover: Rgb,
    pub preview_border: Rgb,
    /// 内容区背景上那条很淡的分隔（标题栏下缘、导航右边）。
    pub hover: Rgb,
    pub press: Rgb,
}

impl Palette {
    /// 窗口最外圈那条 1 像素描边。
    ///
    /// 取三级文字色往窗口底色里压一些：浅色主题是浅灰线，深色主题是深灰线，
    /// 两种主题下都比卡片边框深一档，贴着桌面看才分得出窗口边界。
    pub fn frame(&self) -> Rgb {
        self.txt3.mix(self.window, 0.45)
    }

    pub fn light() -> Self {
        let canvas = Rgb(249, 249, 249);
        let card = Rgb(255, 255, 255);
        let accent = Rgb(15, 108, 189);
        Self {
            window: Rgb(243, 243, 243),
            canvas,
            card,
            card_border: Rgb(0, 0, 0).mix(canvas, 0.058),
            txt1: Rgb(27, 27, 27),
            txt2: Rgb(93, 93, 93),
            txt3: Rgb(138, 138, 138),
            line: Rgb(0, 0, 0).mix(card, 0.075),
            ctl: Rgb(255, 255, 255),
            ctl_border: Rgb(0, 0, 0).mix(card, 0.10),
            ctl_border_bottom: Rgb(0, 0, 0).mix(card, 0.16),
            accent,
            accent_hover: Rgb(17, 94, 163),
            accent_soft: accent.mix(card, 0.10),
            nav_active: Rgb(0, 0, 0).mix(card, 0.045),
            switch_off: Rgb(0, 0, 0).mix(card, 0.30),
            track: Rgb(0, 0, 0).mix(card, 0.06),
            danger: Rgb(196, 43, 28),
            danger_hover: Rgb(196, 43, 28),
            preview_border: Rgb(0, 0, 0).mix(card, 0.11),
            hover: Rgb(0, 0, 0).mix(card, 0.037),
            press: Rgb(0, 0, 0).mix(card, 0.06),
        }
    }

    pub fn dark() -> Self {
        let canvas = Rgb(39, 39, 39);
        let card = Rgb(45, 45, 45);
        let accent = Rgb(96, 205, 255);
        Self {
            window: Rgb(32, 32, 32),
            canvas,
            card,
            card_border: Rgb(255, 255, 255).mix(canvas, 0.07),
            txt1: Rgb(242, 242, 242),
            txt2: Rgb(180, 180, 180),
            txt3: Rgb(141, 141, 141),
            line: Rgb(255, 255, 255).mix(card, 0.09),
            ctl: Rgb(45, 45, 45),
            ctl_border: Rgb(255, 255, 255).mix(card, 0.10),
            ctl_border_bottom: Rgb(255, 255, 255).mix(card, 0.16),
            accent,
            accent_hover: Rgb(127, 215, 255),
            accent_soft: accent.mix(canvas, 0.14),
            nav_active: Rgb(255, 255, 255).mix(card, 0.06),
            switch_off: Rgb(255, 255, 255).mix(card, 0.35),
            track: Rgb(255, 255, 255).mix(card, 0.07),
            danger: Rgb(196, 43, 28),
            danger_hover: Rgb(225, 65, 48),
            preview_border: Rgb(255, 255, 255).mix(card, 0.15),
            hover: Rgb(255, 255, 255).mix(card, 0.05),
            press: Rgb(255, 255, 255).mix(card, 0.08),
        }
    }
}

/// 热力图五档配色：0 = 没有记录，1..=4 由浅到深（GitHub 贡献图的绿阶）。
pub fn heat_color(level: u8, dark: bool) -> Rgb {
    if dark {
        match level {
            0 => Rgb(48, 54, 61),
            1 => Rgb(14, 68, 41),
            2 => Rgb(0, 109, 50),
            3 => Rgb(38, 166, 65),
            _ => Rgb(57, 211, 83),
        }
    } else {
        match level {
            0 => Rgb(235, 237, 240),
            1 => Rgb(155, 233, 168),
            2 => Rgb(64, 196, 99),
            3 => Rgb(48, 161, 78),
            _ => Rgb(33, 110, 57),
        }
    }
}

/// 仪表盘四张统计卡片的图标底色：字数、上屏次数、活跃天数、速度。
pub const DASH_CARD_COLORS: [Rgb; 4] = [
    Rgb(59, 130, 246),
    Rgb(34, 197, 94),
    Rgb(245, 158, 11),
    Rgb(139, 92, 246),
];

/// 主题色候选。第一个是默认值（和 `Theme::light()` 的 accent 一致）。
pub const ACCENT_SWATCHES: [(&str, Rgb); 6] = [
    ("蓝", Rgb(0, 122, 255)),
    ("紫", Rgb(139, 92, 246)),
    ("绿", Rgb(16, 185, 129)),
    ("橙", Rgb(245, 158, 11)),
    ("红", Rgb(239, 68, 68)),
    ("灰", Rgb(100, 116, 139)),
];

/// 系统当前是不是深色模式。读的是「个性化 → 颜色 → 应用模式」那一项。
pub fn system_dark() -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    use windows::core::w;

    unsafe {
        let mut key = HKEY::default();
        let path = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, Some(0), KEY_QUERY_VALUE, &mut key).is_err() {
            return false;
        }
        let mut data = [0u8; 4];
        let mut size = 4u32;
        let mut kind = REG_DWORD;
        let ok = RegQueryValueExW(
            key,
            w!("AppsUseLightTheme"),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        ok && u32::from_le_bytes(data) == 0
    }
}

/// 设置窗用到的全部字号。每个字号只建一次，DPI 变了整组重建。
pub struct Fonts {
    pub h1: HFONT,
    pub h2: HFONT,
    pub body: HFONT,
    pub desc: HFONT,
    pub small: HFONT,
    pub button: HFONT,
    pub brand: HFONT,
    pub num: HFONT,
    pub logo: HFONT,
    pub value: HFONT,
}

/// 逻辑像素 → 字符高度。GDI 的 `CreateFontW` 收的是高度，不是磅值。
fn fpx(v: f32, scale: f32) -> i32 {
    (v * scale).round().max(8.0) as i32
}

impl Fonts {
    pub fn new(scale: f32, family: &str) -> Self {
        let fam = fonts::family(family);
        let make = |px: f32, weight: i32| fonts::create_weighted(fpx(px, scale), &fam, weight);
        Self {
            h1: make(24.0, 600),
            h2: make(13.5, 600),
            body: make(13.5, fonts::NORMAL),
            desc: make(12.0, fonts::NORMAL),
            small: make(11.5, fonts::NORMAL),
            button: make(12.5, fonts::NORMAL),
            brand: make(12.5, 600),
            num: make(20.0, 600),
            logo: make(11.0, 600),
            value: make(12.0, fonts::NORMAL),
        }
    }

    fn all(&self) -> [HFONT; 10] {
        [
            self.h1,
            self.h2,
            self.body,
            self.desc,
            self.small,
            self.button,
            self.brand,
            self.num,
            self.logo,
            self.value,
        ]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in self.all() {
            if !f.is_invalid() {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(f.0));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_palette_is_darker_than_light_for_text_layers() {
        let light = Palette::light();
        let dark = Palette::dark();
        let lum = |c: Rgb| (c.0 as u32 * 3 + c.1 as u32 * 6 + c.2 as u32) as f32 / 10.0;
        assert!(lum(dark.canvas) < lum(light.canvas));
        assert!(lum(dark.txt1) > lum(light.txt1), "深色模式应换成浅色文字");
        assert!(lum(light.txt1) < lum(light.txt3), "次要文字要比正文浅一档");
    }

    #[test]
    fn mix_keeps_endpoints() {
        let a = Rgb(10, 20, 30);
        let b = Rgb(200, 210, 220);
        assert_eq!(a.mix(b, 1.0), a);
        assert_eq!(a.mix(b, 0.0), b);
    }

    #[test]
    fn every_accent_swatch_stays_readable_on_dark_light_and_custom_backgrounds() {
        let bgs = [
            ("dark", srf_config::Color::rgb(28, 28, 30)),
            ("light", srf_config::Color::rgb(250, 250, 252)),
            ("custom", srf_config::Color::rgb(48, 56, 65)),
        ];
        for (i, &(_, rgb)) in ACCENT_SWATCHES.iter().enumerate() {
            let raw = srf_config::Color::rgb(rgb.0, rgb.1, rgb.2);
            for (label, bg) in bgs {
                // 对比度校正后（即真实候选窗里画出来的）必须达标
                let fixed = crate::palette::accent(raw, bg);
                assert!(
                    fixed.contrast_ratio(bg) >= crate::palette::HIGHLIGHT_CONTRAST,
                    "swatch {i} on {label}: {:.2}",
                    fixed.contrast_ratio(bg)
                );
                // 亮色在高对比底色上要往底色对面调，不能仍糊在底色里
                assert!(
                    fixed.contrast_ratio(bg) >= raw.contrast_ratio(bg),
                    "swatch {i} on {label} 校正后反而更差"
                );
            }
        }
    }

    #[test]
    fn colorref_is_bgr() {
        // COLORREF 是 0x00BBGGRR：内存低字节是红
        let c = Rgb(0x12, 0x34, 0x56).colorref();
        assert_eq!(c.0 & 0xFF, 0x12);
        assert_eq!((c.0 >> 8) & 0xFF, 0x34);
        assert_eq!((c.0 >> 16) & 0xFF, 0x56);
    }
}
