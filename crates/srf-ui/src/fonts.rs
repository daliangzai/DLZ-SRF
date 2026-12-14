//! 全产品一套字体。
//!
//! 候选窗、拼音条、粘贴板面板、设置窗、托盘图标都用这里建字体：
//! 同一个字族名、同一个粗细、同一个渲染质量。以前各窗口各写一遍
//! `CreateFontW`，结果是「候选窗里是雅黑，设置窗里是雅黑 UI，托盘又是另一个字号」，
//! 看起来像三个软件拼起来的。
//!
//! 字号一律用**逻辑像素**传入，调用方自己按窗口 DPI 换算成物理像素。
//! 这里不做缩放：不同窗口拿 DPI 的方式不一样（有的靠 `GetDpiForWindow`，
//! 有的靠系统 DPI），缩放藏在这一层只会让问题更难查。

use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_DONTCARE, FW_BOLD, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::core::PCWSTR;

/// 默认字族。系统自带的「Microsoft YaHei UI」比「Microsoft YaHei」在小字号上
/// 字面更紧，和 Windows 设置页一致；两者缺一个时 GDI 会自动选另一个。
pub const DEFAULT_FAMILY: &str = "Microsoft YaHei UI";
/// 正文粗细。
pub const NORMAL: i32 = FW_NORMAL.0 as i32;
/// 标题与分组名用的粗细。
pub const BOLD: i32 = FW_BOLD.0 as i32;

/// 把配置里的字族名转成宽字符。空名回退到默认字族。
pub fn family(name: &str) -> Vec<u16> {
    let name = if name.trim().is_empty() {
        DEFAULT_FAMILY
    } else {
        name.trim()
    };
    name.encode_utf16().collect()
}

/// 建一个正文颜色、正文粗细的字体。
pub fn create(size_px: i32, family: &[u16]) -> HFONT {
    create_weighted(size_px, family, NORMAL)
}

/// 建指定粗细的字体。`size_px` 是字符高度（正值）。
pub fn create_weighted(size_px: i32, family: &[u16], weight: i32) -> HFONT {
    let size = size_px.abs().max(1);
    unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
            PCWSTR(family.as_ptr()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_family_falls_back_to_default() {
        assert_eq!(
            String::from_utf16_lossy(&family("  ")),
            DEFAULT_FAMILY,
            "配置里字体名留空时不能建出一个没名字的字体"
        );
        assert_eq!(String::from_utf16_lossy(&family("SimSun")), "SimSun");
    }

    #[test]
    fn fonts_can_be_created_at_both_weights() {
        let f = family(DEFAULT_FAMILY);
        for weight in [NORMAL, BOLD] {
            let font = create_weighted(18, &f, weight);
            assert!(!font.is_invalid(), "粗细 {weight} 的字体建不出来");
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(
                    windows::Win32::Graphics::Gdi::HGDIOBJ(font.0),
                );
            }
        }
    }
}
