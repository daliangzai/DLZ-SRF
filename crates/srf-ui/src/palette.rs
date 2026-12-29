//! 可读性配色：把主题色、正文色、次要文字色按实际底色校正对比度。
//!
//! 主题里存的是用户选的原始颜色；用户把背景换成自定义深色（比如 `#303841`）
//! 以后，同一个蓝色强调色可能只剩 2–3:1 的对比度，选中的候选反而最难看清。
//! 这里统一按 WCAG 相对对比度做兜底：默认主题本来就达标时颜色不变，换了底色
//! 或换了主题色时再往白/黑方向挪到刚好达标，尽量保住色相。

use srf_config::color::Color;

/// 候选统一取色：显式输入保留原色，跟随主题时使用可读性校正后的强调色。
pub fn candidate(appearance: &srf_config::Appearance, dark: bool, bg: Color) -> Color {
    appearance
        .candidate_color
        .map(|c| mix(bg, c, c.a))
        .unwrap_or_else(|| accent(appearance.theme(dark).accent, bg))
}

/// 正文文字与底色的最低对比度（WCAG AA 正文）。
pub const TEXT_CONTRAST: f32 = 4.5;
/// 高亮候选、拼音串、光标等强调色与底色的最低对比度。
pub const HIGHLIGHT_CONTRAST: f32 = 4.5;
/// 页码、提示文字等次要文字与底色的最低对比度。
pub const HINT_CONTRAST: f32 = 4.5;

/// 正文颜色：在 `bg` 上保证可读。
pub fn foreground(fg: Color, bg: Color) -> Color {
    fg.ensure_contrast(bg, TEXT_CONTRAST)
}

/// 强调色：在 `bg` 上保证选中候选、拼音和光标清晰。
pub fn accent(accent: Color, bg: Color) -> Color {
    accent.ensure_contrast(bg, HIGHLIGHT_CONTRAST)
}

/// 次要文字：先把正文色向底色淡一档，再保证不低于可读阈值。
pub fn hint(fg: Color, bg: Color, fade: f32) -> Color {
    let mix = |a: u8, b: u8| (a as f32 * (1.0 - fade) + b as f32 * fade).round() as u8;
    Color::rgb(mix(fg.r, bg.r), mix(fg.g, bg.g), mix(fg.b, bg.b)).ensure_contrast(bg, HINT_CONTRAST)
}

/// 两色按 `t` 混（0 = 全 `a`，1 = 全 `b`）。GDI 没有 alpha，半透明色都预混成实色。
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let ch = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color::rgb(ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_follows_theme_accent_and_custom_color_can_be_cleared() {
        let mut a = srf_config::Appearance::default();
        let bg = Color::rgb(28, 28, 30);
        a.follow_system_theme = true;
        a.dark.accent = Color::rgb(255, 128, 0);
        a.light.accent = Color::rgb(0, 122, 255);
        assert_eq!(candidate(&a, true, bg), accent(a.dark.accent, bg));
        assert_eq!(candidate(&a, false, bg), accent(a.light.accent, bg));
        a.candidate_color = Some(Color::rgb(200, 90, 30));
        assert_eq!(candidate(&a, true, bg), a.candidate_color.unwrap());
        a.candidate_color = None;
        assert_eq!(candidate(&a, true, bg), accent(a.dark.accent, bg));
    }

    #[test]
    fn text_and_hint_stay_readable_on_custom_backgrounds() {
        let backgrounds = [
            Color::rgb(28, 28, 30),    // 默认深色
            Color::rgb(250, 250, 252), // 默认浅色
            Color::rgb(48, 56, 65),    // 自定义 #303841
            Color::rgb(120, 130, 140), // 中灰
        ];
        for bg in backgrounds {
            let fg = foreground(Color::rgb(236, 236, 241), bg);
            assert!(fg.contrast_ratio(bg) >= TEXT_CONTRAST, "{bg:?} -> {fg:?}");
            let accent = accent(Color::rgb(0, 122, 255), bg);
            assert!(accent.contrast_ratio(bg) >= HIGHLIGHT_CONTRAST, "{bg:?}");
            let hint = hint(fg, bg, 0.35);
            assert!(
                hint.contrast_ratio(bg) >= HINT_CONTRAST,
                "{bg:?} -> {hint:?}"
            );
        }
    }

    #[test]
    fn default_theme_colors_are_left_alone() {
        let bg = Color::rgb(28, 28, 30);
        let fg = Color::rgb(236, 236, 241);
        assert_eq!(foreground(fg, bg), fg);
        let raw_accent = Color::rgb(0, 122, 255);
        // 默认深色底上 #007AFF 原本离 4.5 差一点，会被轻微提亮
        let fixed = accent(raw_accent, bg);
        assert!(fixed.contrast_ratio(bg) >= HIGHLIGHT_CONTRAST);
    }
}
