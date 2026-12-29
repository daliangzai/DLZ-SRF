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

use std::sync::OnceLock;

use windows::Win32::Foundation::LPARAM;
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteObject, EnumFontFamiliesExW, FF_DONTCARE, FONTENUMPROCW, FW_BOLD, FW_NORMAL,
    GGI_MARK_NONEXISTING_GLYPHS, GetDC, GetGlyphIndicesW, HFONT, HGDIOBJ, LOGFONTW,
    OUT_TT_ONLY_PRECIS, ReleaseDC, SelectObject, TEXTMETRICW,
};
use windows::core::PCWSTR;

/// 默认字族。装机自带的 MiSans 笔形干净，中英混排不突兀；没装时 GDI 会挑
/// 一个相近的替代字体，界面不会变成方框。
pub const DEFAULT_FAMILY: &str = "MiSans";
/// 正文粗细。
pub const NORMAL: i32 = FW_NORMAL.0 as i32;
/// 标题与分组名用的粗细。
pub const BOLD: i32 = FW_BOLD.0 as i32;

/// 把配置里的字族名转成宽字符。空名回退到默认字族。
///
/// 结果**带 NUL 结尾**：`CreateFontW` 收的是 `PCWSTR`，它靠 NUL 判断字族名在哪
/// 结束。少了这个 0，GDI 会顺着堆往后读，读到的内容取决于那块内存之前放了什么——
/// 偶尔恰好是 0 就能正常工作，一旦不是就把字面名读成一串垃圾，然后回退到系统
/// 默认字体。这种间歇性失败极难排查，所以在这里一次补好。
pub fn family(name: &str) -> Vec<u16> {
    let name = if name.trim().is_empty() {
        DEFAULT_FAMILY
    } else {
        name.trim()
    };
    let mut out: Vec<u16> = name.encode_utf16().collect();
    out.push(0);
    out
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
            // 小字号也选轮廓字体，避免字体内嵌位图让 ClearType 退化成硬像素。
            OUT_TT_ONLY_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
            PCWSTR(family.as_ptr()),
        )
    }
}

/// 系统里装的全部字族名，按名字排好序。
///
/// 用 `DEFAULT_CHARSET` 枚举：Windows 的字体选择器就是这么拿完整清单的。同一个
/// 字族每种字形都会回调一次（常规/粗体/斜体），按名字去重；`@` 开头的是竖排变体，
/// 跳过——选中它会得到一列躺倒的字，而候选窗永远不竖排。
///
/// 结果缓存：一次枚举要几十毫秒，设置窗每次重绘都枚举一遍就没法用了。
pub fn installed_families() -> &'static [String] {
    static CACHE: OnceLock<Vec<String>> = OnceLock::new();
    CACHE.get_or_init(|| unsafe { enumerate_families() })
}

unsafe extern "system" fn collect_family(
    lf: *const LOGFONTW,
    _tm: *const TEXTMETRICW,
    _kind: u32,
    lparam: LPARAM,
) -> i32 {
    let seen = unsafe { &mut *(lparam.0 as *mut Vec<String>) };
    if lf.is_null() {
        return 1;
    }
    let name = unsafe { &(*lf).lfFaceName };
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    let text = String::from_utf16_lossy(&name[..end]);
    let text = text.trim();
    if !text.is_empty() && !text.starts_with('@') && !seen.iter().any(|x| x == text) {
        seen.push(text.to_string());
    }
    1
}

unsafe fn enumerate_families() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return vec![DEFAULT_FAMILY.to_string()];
        }
        // 第一遍用 DEFAULT_CHARSET：文档说它会把所有字符集的字族都交回来，
        // 相当于 Windows 字体选择器里的完整清单。
        let lf = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        let proc: FONTENUMPROCW = Some(collect_family);
        let _ = EnumFontFamiliesExW(
            dc,
            &lf,
            proc,
            LPARAM((&mut out as *mut Vec<String>) as isize),
            0,
        );
        let _ = ReleaseDC(None, dc);
    }
    out.sort_by_key(|a| a.to_lowercase());
    if out.is_empty() {
        // 枚举失败时至少保证默认字族在列表里，否则下拉框是空的
        out.push(DEFAULT_FAMILY.to_string());
    }
    out
}

/// 能显示中文的字族，用来把下拉列表里的中文字体排到前面。
///
/// `DEFAULT_CHARSET` 那一遍拿到的是系统全部字体（含 Arial、Consolas 这类西文字体），
/// 而候选窗绝大多数时候显示的是汉字，常用的那批应该出现在打开列表的第一屏。
///
/// 判定方法是**直接问字体有没有汉字字形**：挑几个字建一遍字体，用
/// `GetGlyphIndicesW` 查。用 `GB2312_CHARSET` 枚举是不行的——Windows 对大量
/// 西文字体也报这个字符集（靠字体链接补汉字），实测会把 Ebrima、Gadugi、
/// Fixedsys 都算成中文字体，排序等于没排。
pub fn chinese_families() -> &'static [String] {
    static CACHE: OnceLock<Vec<String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let cjk_assets = installed_families()
            .iter()
            .filter(|name| has_hanzi(name))
            .cloned()
            .collect::<Vec<_>>();
        cjk_assets
    })
}

/// 标题里挑来探路的几个字，都是各档常用字，覆盖简体、繁体写法差异。
const HANZI_PROBE: [u16; 4] = [0x6C38, 0x5B57, 0x4F53, 0x9F99]; // 永 字 体 龙

/// 这个字族有没有汉字字形。
///
/// `GGI_MARK_NONEXISTING_GLYPHS` 让缺字返回 0xFFFF，只要有一个探路字缺字形就
/// 判为西文字体。个别字体只收了部分汉字（老式位图字体），够用的字都在就行，
/// 所以判据是「全都有」而不是「有一个」。
fn has_hanzi(name: &str) -> bool {
    unsafe {
        let dc = GetDC(None);
        if dc.is_invalid() {
            return false;
        }
        let family = family(name);
        // 字号用 16：足够让 GDI 选到真实字形，又不至于慢
        let font = create(16, &family);
        if font.is_invalid() {
            let _ = ReleaseDC(None, dc);
            return false;
        }
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut indices = [0u16; HANZI_PROBE.len()];
        let got = GetGlyphIndicesW(
            dc,
            PCWSTR(HANZI_PROBE.as_ptr()),
            HANZI_PROBE.len() as i32,
            indices.as_mut_ptr(),
            GGI_MARK_NONEXISTING_GLYPHS,
        );
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = ReleaseDC(None, dc);
        got != u32::MAX && indices.iter().all(|i| *i != 0xFFFF && *i != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_family_falls_back_to_default() {
        // 返回值带 NUL 结尾，比对时先去掉
        let name = |s: &str| {
            let wide = family(s);
            String::from_utf16_lossy(&wide[..wide.len() - 1])
        };
        assert_eq!(
            name("  "),
            DEFAULT_FAMILY,
            "配置里字体名留空时不能建出一个没名字的字体"
        );
        assert_eq!(name("SimSun"), "SimSun");
    }

    #[test]
    fn family_buffer_is_nul_terminated() {
        // `CreateFontW` 收 PCWSTR，靠 NUL 找字族名的结尾。少了这个 0，GDI 会顺着
        // 堆往后读，读到什么取决于那块内存之前的内容——排查起来非常痛苦。
        for name in ["MiSans", "Microsoft YaHei UI", "宋体", ""] {
            let wide = family(name);
            assert_eq!(
                *wide.last().unwrap(),
                0,
                "「{name}」的宽字符缓冲区没有以 0 结尾"
            );
            assert!(
                !wide[..wide.len() - 1].contains(&0),
                "「{name}」只有末尾那一个 0"
            );
        }
    }

    #[test]
    fn chinese_families_are_the_ones_with_hanzi_glyphs() {
        let cjk = chinese_families();
        assert!(
            cjk.iter().any(|f| f == "MiSans"),
            "MiSans 有汉字字形，应算中文字体"
        );
        assert!(
            cjk.iter()
                .any(|f| f.contains("YaHei") || f.contains("宋体")),
            "系统中文界面字体应在列表里"
        );
        assert!(
            !cjk.iter().any(|f| f == "Arial"),
            "Arial 没有汉字字形，不该被算成中文字体"
        );
        assert!(
            !cjk.iter().any(|f| f == "Consolas"),
            "Consolas 没有汉字字形，不该被算成中文字体"
        );
        assert!(
            cjk.len() < installed_families().len(),
            "中文字体应该是全部字体的子集，实际 {} / {}",
            cjk.len(),
            installed_families().len()
        );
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
