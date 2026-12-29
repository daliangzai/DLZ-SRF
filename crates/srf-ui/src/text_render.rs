//! 以 3× 轮廓覆盖率生成灰度文字掩码，再按原尺寸合成；不缩放窗口或布局。
//! 掩码不含颜色，可复用于主题切换和动态背景；线程内有界缓存避免每键重建。
use std::cell::RefCell;
use std::collections::VecDeque;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;

const SCALE: i32 = 3;
const MAX_CACHE_BYTES: usize = 8 * 1024 * 1024;

#[derive(PartialEq, Eq)]
struct Key {
    font: Vec<u8>,
    text: Vec<u16>,
    width: i32,
    height: i32,
    flags: u32,
}

struct Mask {
    key: Key,
    coverage: Vec<u8>,
}

thread_local! {
    static CACHE: RefCell<VecDeque<Mask>> = const { RefCell::new(VecDeque::new()) };
    static OUTLINE_FONTS: RefCell<VecDeque<OutlineFont>> = const { RefCell::new(VecDeque::new()) };
}

struct OutlineFont {
    key: Vec<u8>,
    font: HFONT,
}

impl Drop for OutlineFont {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}

/// 高分辨率目标只栅格化一次轮廓；禁用 ClearType，避免缩小时混入彩色子像素。
unsafe fn outline_text_out(dc: HDC, x: i32, y: i32, text: &[u16]) {
    unsafe {
        let mut lf = LOGFONTW::default();
        if GetObjectW(
            GetCurrentObject(dc, OBJ_FONT),
            size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        ) == 0
        {
            let _ = TextOutW(dc, x, y, text);
            return;
        }
        lf.lfQuality = NONANTIALIASED_QUALITY;
        lf.lfOutPrecision = OUT_TT_ONLY_PRECIS;
        let key = std::slice::from_raw_parts(
            (&lf as *const LOGFONTW).cast::<u8>(),
            size_of::<LOGFONTW>(),
        )
        .to_vec();
        OUTLINE_FONTS.with(|fonts| {
            let mut fonts = fonts.borrow_mut();
            let item = if let Some(i) = fonts.iter().position(|f| f.key == key) {
                fonts.remove(i).unwrap()
            } else {
                OutlineFont {
                    key,
                    font: CreateFontIndirectW(&lf),
                }
            };
            if !item.font.is_invalid() {
                let old = SelectObject(dc, HGDIOBJ(item.font.0));
                let _ = TextOutW(dc, x, y, text);
                SelectObject(dc, old);
                fonts.push_front(item);
                fonts.truncate(64);
            } else {
                let _ = TextOutW(dc, x, y, text);
            }
        });
    }
}

struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Surface {
    unsafe fn new(dc: HDC, w: i32, h: i32) -> Option<Self> {
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap =
                CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let mem = CreateCompatibleDC(Some(dc));
            if mem.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                return None;
            }
            let old = SelectObject(mem, HGDIOBJ(bitmap.0));
            Some(Self {
                dc: mem,
                bitmap,
                old,
                bits: bits.cast(),
            })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

fn downsample(pixels: &[u32], w: usize, h: usize) -> Vec<u8> {
    let scale = SCALE as usize;
    let stride = w * scale;
    let mut out = vec![0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0;
            for sy in 0..scale {
                for sx in 0..scale {
                    sum += pixels[(y * scale + sy) * stride + x * scale + sx] & 255;
                }
            }
            // 轻微提升部分覆盖笔画，避免小字号缩采样后过细；端点保持黑/白。
            out[y * w + x] = (((sum as f32 / (9.0 * 255.0)).powf(0.85)) * 255.0).round() as u8;
        }
    }
    out
}

unsafe fn render(dc: HDC, text: &[u16], rect: &RECT, flags: DRAW_TEXT_FORMAT) -> bool {
    unsafe {
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        // 限制单次分配；超大文本回退到 GDI。
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 2_000_000 {
            return false;
        }
        let mut lf = LOGFONTW::default();
        if GetObjectW(
            GetCurrentObject(dc, OBJ_FONT),
            size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        ) == 0
        {
            return false;
        }
        let font = std::slice::from_raw_parts(
            (&lf as *const LOGFONTW).cast::<u8>(),
            size_of::<LOGFONTW>(),
        )
        .to_vec();
        let key = Key {
            font,
            text: text.to_vec(),
            width: w,
            height: h,
            flags: flags.0,
        };
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            let mask = if let Some(i) = cache.iter().position(|m| m.key == key) {
                cache.remove(i).unwrap()
            } else {
                let Some(high) = Surface::new(dc, w * SCALE, h * SCALE) else {
                    return false;
                };
                std::ptr::write_bytes(high.bits, 0, (w * h * SCALE * SCALE) as usize);
                lf.lfHeight *= SCALE;
                lf.lfWidth *= SCALE;
                lf.lfQuality = NONANTIALIASED_QUALITY;
                lf.lfOutPrecision = OUT_TT_ONLY_PRECIS;
                let font = CreateFontIndirectW(&lf);
                if font.is_invalid() {
                    return false;
                }
                let old = SelectObject(high.dc, HGDIOBJ(font.0));
                SetTextColor(high.dc, COLORREF(0xFFFFFF));
                SetBkMode(high.dc, TRANSPARENT);
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: w * SCALE,
                    bottom: h * SCALE,
                };
                let mut wide = text.to_vec();
                DrawTextW(high.dc, &mut wide, &mut r, flags);
                let _ = GdiFlush();
                let coverage = downsample(
                    std::slice::from_raw_parts(high.bits, (w * h * SCALE * SCALE) as usize),
                    w as usize,
                    h as usize,
                );
                SelectObject(high.dc, old);
                let _ = DeleteObject(HGDIOBJ(font.0));
                Mask { key, coverage }
            };
            let Some(low) = Surface::new(dc, w, h) else {
                return false;
            };
            let color = GetTextColor(dc).0;
            let (r, g, b) = (color & 255, (color >> 8) & 255, (color >> 16) & 255);
            for (pixel, &a) in std::slice::from_raw_parts_mut(low.bits, (w * h) as usize)
                .iter_mut()
                .zip(&mask.coverage)
            {
                let a = u32::from(a);
                *pixel = (a << 24)
                    | (((r * a + 127) / 255) << 16)
                    | (((g * a + 127) / 255) << 8)
                    | ((b * a + 127) / 255);
            }
            let ok = GdiAlphaBlend(
                dc,
                rect.left,
                rect.top,
                w,
                h,
                low.dc,
                0,
                0,
                w,
                h,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            )
            .as_bool();
            cache.push_front(mask);
            let mut bytes: usize = cache
                .iter()
                .map(|m| m.coverage.len() + m.key.text.len() * 2 + m.key.font.len())
                .sum();
            while bytes > MAX_CACHE_BYTES || cache.len() > 256 {
                if let Some(m) = cache.pop_back() {
                    bytes -= m.coverage.len() + m.key.text.len() * 2 + m.key.font.len();
                } else {
                    break;
                }
            }
            ok
        })
    }
}

/// DrawTextW 的单行绘制替代；度量与异常情况保留原生行为。
pub(crate) unsafe fn draw_text(
    dc: HDC,
    text: &mut [u16],
    rect: &mut RECT,
    flags: DRAW_TEXT_FORMAT,
) -> i32 {
    unsafe {
        if text.is_empty() {
            return 0;
        }
        if flags.contains(DT_CALCRECT)
            || !flags.contains(DT_SINGLELINE)
            || !render(dc, text, rect, flags)
        {
            return DrawTextW(dc, text, rect, flags);
        }
        let mut tm = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut tm);
        tm.tmHeight
    }
}

pub(crate) unsafe fn text_out(dc: HDC, x: i32, y: i32, text: &[u16]) {
    unsafe {
        // 整页超采样时直接在高分辨率目标上画轮廓，避免二次缩采样。
        let mut transform = XFORM::default();
        if GetGraphicsMode(dc) == GM_ADVANCED.0
            && GetWorldTransform(dc, &mut transform).as_bool()
            && transform.eM11 >= 2.0
            && transform.eM22 >= 2.0
        {
            outline_text_out(dc, x, y, text);
            return;
        }
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, text, &mut size);
        let rect = RECT {
            left: x,
            top: y,
            right: x + size.cx + 2,
            bottom: y + size.cy,
        };
        if !render(dc, text, &rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX) {
            let _ = TextOutW(dc, x, y, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supersampled_text_uses_monochrome_outline_and_preserves_selected_font() {
        unsafe {
            let dc = GetDC(None);
            let surface = Surface::new(dc, 600, 120).unwrap();
            std::ptr::write_bytes(surface.bits, 0, 600 * 120);
            SetGraphicsMode(surface.dc, GM_ADVANCED);
            let transform = XFORM {
                eM11: 3.0,
                eM22: 3.0,
                ..Default::default()
            };
            assert!(SetWorldTransform(surface.dc, &transform).as_bool());
            let font = crate::fonts::create(14, &crate::fonts::family("Microsoft YaHei UI"));
            let old = SelectObject(surface.dc, HGDIOBJ(font.0));
            SetBkMode(surface.dc, TRANSPARENT);
            SetTextColor(surface.dc, COLORREF(0xFFFFFF));
            text_out(
                surface.dc,
                2,
                2,
                &"设置 ABC".encode_utf16().collect::<Vec<_>>(),
            );
            assert_eq!(GetCurrentObject(surface.dc, OBJ_FONT), HGDIOBJ(font.0));
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(surface.bits, 600 * 120);
            assert!(pixels.iter().any(|p| p & 0xFFFFFF == 0xFFFFFF));
            assert!(
                pixels
                    .iter()
                    .all(|p| p & 0xFFFFFF == 0 || p & 0xFFFFFF == 0xFFFFFF)
            );
            SelectObject(surface.dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = ReleaseDC(None, dc);
        }
    }

    #[test]
    fn low_ppi_text_has_gray_coverage_and_cache_keeps_font_size_separate() {
        unsafe {
            let dc = GetDC(None);
            let surface = Surface::new(dc, 400, 64).unwrap();
            let family = crate::fonts::family("Microsoft YaHei UI");
            for size in [12, 16, 24] {
                let font = crate::fonts::create(size, &family);
                let old = SelectObject(surface.dc, HGDIOBJ(font.0));
                SetTextColor(surface.dc, COLORREF(0xFFFFFF));
                std::ptr::write_bytes(surface.bits, 0, 400 * 64);
                let mut text: Vec<u16> = "候选字体 ABC 123".encode_utf16().collect();
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: 400,
                    bottom: 64,
                };
                assert!(draw_text(surface.dc, &mut text, &mut r, DT_SINGLELINE | DT_LEFT) > 0);
                let _ = GdiFlush();
                let pixels = std::slice::from_raw_parts(surface.bits, 400 * 64);
                assert!(pixels.iter().any(|p| (p & 255) > 0 && (p & 255) < 255));
                assert!(
                    pixels
                        .iter()
                        .all(|p| (p & 255) == ((p >> 8) & 255) && (p & 255) == ((p >> 16) & 255))
                );
                SelectObject(surface.dc, old);
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            let _ = ReleaseDC(None, dc);
        }
    }

    #[test]
    fn coverage_keeps_solid_pixels_and_smooths_partial_edges() {
        assert_eq!(downsample(&[0xFFFFFF; 9], 1, 1), [255]);
        assert_eq!(downsample(&[0; 9], 1, 1), [0]);
        let mut edge = [0; 9];
        edge[..4].fill(0xFFFFFF);
        let coverage = downsample(&edge, 1, 1)[0];
        assert!(coverage > 113 && coverage < 140);
    }
}
