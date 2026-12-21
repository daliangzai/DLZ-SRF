//! 候选窗背景模糊：抓一次背后的桌面，自己在 CPU 上糊掉。
//!
//! 候选窗是 GDI 画的：没有逐像素 alpha，也没有合成器那一层。想让「窗口背后的
//! 内容」看起来是磨砂的，三条路：
//!
//! - DWM 磨砂（`SetWindowCompositionAttribute`）：系统来做，最省。但它只在窗口
//!   自己不涂底色时透得出来，GDI 窗口没有逐像素 alpha，底色一刷就把模糊盖死了。
//! - GPU 抓屏 + 高斯模糊：要建 D3D 设备、每帧抓桌面纹理搬进显存，掉一帧就直接掉在
//!   打字手感上，远程桌面里还会退化成黑屏。
//! - 自己 BitBlt 一次再软模糊：候选窗就几百像素宽，一兆像素都不到，抓屏几十微秒，
//!   三遍盒式模糊几百微秒，全在 CPU 上，不碰显卡。
//!
//! 这里走第三条。快照只在位置、尺寸、半径、底色变化时重抓——光标跟着字往后挪，
//! 也就是每按一个键抓一次，代价仍然可以忽略。代价是快照是静态的：窗口显示着的
//! 这段时间里背后的画面变了（视频、滚动），模糊层里看到的还是旧画面。候选窗每次
//! 按键都会重抓，实际感知不到。
//!
//! 抓屏前必须把自己从截图里排除掉，否则抓到的是上一帧的自己，一层层糊下去会糊成
//! 一团黑影。`WDA_EXCLUDEFROMCAPTURE` 就是干这个的（Win10 2004+）。拿不到这个
//! 能力时退回实色绘制：宁可没有模糊，也不要糊出鬼影。

use srf_config::BackdropMode;
use srf_config::color::Color;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

/// 三遍盒式模糊接近高斯：一遍是方框，三遍叠起来在视觉上已经分不出和真高斯的差别。
const PASSES: usize = 3;

/// 一个窗口的模糊层。位置没变的重复调用是空操作。
#[derive(Default)]
pub struct Backdrop {
    shot: Option<Shot>,
    /// 这台机器上抓屏不可用（远程桌面、截图被策略禁掉）。试过一次就不再试。
    unavailable: bool,
}

impl Backdrop {
    /// 模糊层此刻是否有内容可画。绘制层靠它决定「跳过底色填充」还是「刷实色」。
    pub fn is_active(&self) -> bool {
        self.shot.is_some()
    }

    /// 让这个窗口不出现在屏幕截图里。
    ///
    /// 失败时返回 `false`，调用方应当干脆不用模糊：不排除自己的话，每次重抓都会
    /// 把上一帧的模糊再糊一遍，几十个键之后就是一团黑影。
    pub fn exclude_from_capture(hwnd: HWND) -> bool {
        // 截图自检用：设了 `SRF_NO_CAPTURE_EXCLUDE=1` 就让窗口留在截图里，
        // 好让离屏截图能看到它（这时不能依赖重抓，图像会带上自己）。
        if std::env::var_os("SRF_NO_CAPTURE_EXCLUDE").is_some() {
            return true;
        }
        unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() }
    }

    /// 抓 `rect` 背后的桌面、模糊、再蒙上底色 `tint`。
    ///
    /// `radius` 是已经按 DPI 换算过的物理像素。位置、尺寸、半径、底色都没变时
    /// 复用上一张。
    pub fn refresh(
        &mut self,
        rect: &RECT,
        radius: i32,
        tint: Color,
        mode: BackdropMode,
        glass: (i32, i32, i32),
    ) -> bool {
        if self.unavailable {
            return false;
        }
        if let Some(shot) = &self.shot
            && shot.rect == *rect
            && shot.radius == radius
            && shot.tint == tint
            && shot.mode == mode
            && shot.glass == glass
        {
            return true;
        }
        // 先清掉旧图：抓失败时不能留着上一张还在别的位置的图
        self.shot = None;
        match Shot::grab(rect, radius, tint, mode, glass) {
            Some(shot) => {
                self.shot = Some(shot);
                true
            }
            None => {
                self.unavailable = true;
                false
            }
        }
    }

    /// 把模糊层画到 `hdc` 的左上角。没有快照时返回 `false`。
    ///
    /// 底色已经烘进快照，所以这里是 1:1 的不透明拷贝，`SRCCOPY` 就够——
    /// 不用 `AlphaBlend` 拉伸，那条路在某些驱动上会静默不画。
    pub fn draw(&self, hdc: HDC) -> bool {
        let Some(shot) = &self.shot else {
            return false;
        };
        unsafe {
            BitBlt(
                hdc,
                0,
                0,
                shot.width,
                shot.height,
                Some(shot.dc),
                0,
                0,
                SRCCOPY,
            )
            .is_ok()
        }
    }

    /// 丢掉快照。窗口藏起来之后没必要留着几兆像素的位图。
    pub fn release(&mut self) {
        self.shot = None;
    }

    /// 把快照的像素原样写出去（32 位 BGRA，无文件头），给 `examples/candidates`
    /// 做模糊自检用。模糊到底糊成什么样只能看图，比断言可靠。
    pub fn dump(&self, path: &std::path::Path) -> bool {
        let Some(shot) = &self.shot else {
            return false;
        };
        let len = (shot.width * shot.height) as usize * 4;
        // 快照自己握着 DIB 的位指针，这里直接从它那块内存读
        let bytes = unsafe { std::slice::from_raw_parts(shot.pixels, len) };
        if std::fs::write(path, bytes).is_ok() {
            // 顺手记一下尺寸，读的一方好还原
            let meta = format!("{} {}\n", shot.width, shot.height);
            let _ = std::fs::write(path.with_extension("size"), meta);
            true
        } else {
            false
        }
    }
}

/// 一张抓下来的桌面快照，已经糊好、底色也蒙好了，尺寸与抓取区域一致。
struct Shot {
    rect: RECT,
    radius: i32,
    tint: Color,
    mode: BackdropMode,
    glass: (i32, i32, i32),
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pixels: *const u8,
    width: i32,
    height: i32,
}

impl Shot {
    fn grab(
        rect: &RECT,
        radius: i32,
        tint: Color,
        mode: BackdropMode,
        glass: (i32, i32, i32),
    ) -> Option<Self> {
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // 负数 = 自上而下存，行序与屏幕一致，省掉一次翻转
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp =
                match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) => b,
                    Err(_) => {
                        let _ = ReleaseDC(None, screen);
                        return None;
                    }
                };
            let dc = CreateCompatibleDC(Some(screen));
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            // 源坐标是屏幕物理像素；窗口坐标与它同一坐标系，不用再换算
            let copied = BitBlt(
                dc,
                0,
                0,
                width,
                height,
                Some(screen),
                rect.left,
                rect.top,
                SRCCOPY,
            )
            .is_ok();
            let _ = ReleaseDC(None, screen);
            if !copied || bits.is_null() {
                let _ = SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(dc);
                return None;
            }
            let pixels =
                std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize);
            // 半径不能超过窗口短边的三分之一，否则糊得只剩一个平色，看不出是背景
            let r = radius.clamp(0, width.min(height) / 3);
            process_pixels(
                pixels,
                width as usize,
                height as usize,
                r,
                tint,
                mode,
                glass,
            );
            Some(Self {
                rect: *rect,
                radius,
                tint,
                mode,
                glass,
                dc,
                bmp,
                old,
                pixels: bits as *const u8,
                width,
                height,
            })
        }
    }
}

/// 候选窗和设置页预览共用一套材质处理。
pub(crate) fn process_pixels(
    pixels: &mut [u32],
    w: usize,
    h: usize,
    radius: i32,
    tint: Color,
    mode: BackdropMode,
    glass: (i32, i32, i32),
) {
    let blur_radius = if mode == BackdropMode::Refraction {
        glass.0.clamp(0, 16)
    } else {
        radius.max(0)
    };
    blur(pixels, w, h, blur_radius as usize);
    if mode == BackdropMode::Refraction {
        refract(pixels, w, h, glass.1.clamp(0, 40) as usize);
    }
    tint_over(pixels, tint);
    if mode == BackdropMode::Refraction {
        glass_highlight(pixels, w, h, glass.2.clamp(0, 100) as usize);
    }
}

/// 玻璃边缘的法线产生向内的背景位移，窗口中央保持原图。
fn refract(px: &mut [u32], w: usize, h: usize, strength: usize) {
    if w < 3 || h < 3 {
        return;
    }
    let original = px.to_vec();
    let band = (w.min(h) / 3).clamp(4, 28);
    let strength = strength.min(40);
    for y in 0..h {
        for x in 0..w {
            let left = x.min(band);
            let right = (w - 1 - x).min(band);
            let top = y.min(band);
            let bottom = (h - 1 - y).min(band);
            let shift = |d: usize| -> usize { strength * (band - d) / band };
            let sx = (x as isize + shift(left) as isize - shift(right) as isize)
                .clamp(0, (w - 1) as isize) as usize;
            let sy = (y as isize + shift(top) as isize - shift(bottom) as isize)
                .clamp(0, (h - 1) as isize) as usize;
            px[y * w + x] = original[sy * w + sx];
        }
    }
}

fn glass_highlight(px: &mut [u32], w: usize, h: usize, amount: usize) {
    if w < 3 || h < 3 {
        return;
    }
    let band = (w.min(h) / 7).clamp(2, 10);
    for y in 0..h {
        for x in 0..w {
            let top = band.saturating_sub(y);
            let left = band.saturating_sub(x);
            let bottom = band.saturating_sub(h - 1 - y);
            let right = band.saturating_sub(w - 1 - x);
            let light = (top.max(left) * 60 * amount / band / 100) as u32;
            let shade = (bottom.max(right) * 24 * amount / band / 100) as u32;
            if light == 0 && shade == 0 {
                continue;
            }
            let p = px[y * w + x];
            let channel = |shift: u32| -> u32 {
                (((p >> shift) & 255) + light)
                    .min(255)
                    .saturating_sub(shade)
            };
            px[y * w + x] = 0xFF00_0000 | channel(16) << 16 | channel(8) << 8 | channel(0);
        }
    }
}

impl Drop for Shot {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// 把底色 `tint` 按它自己的 alpha 蒙到已经糊好的像素上。
///
/// 整块铺一次比在绘制时用 `AlphaBlend` 拉伸 1×1 位图可靠：后者在部分驱动上
/// 会静默不画（看到的还是没蒙底色的原图），而且每帧多一次合成。
fn tint_over(px: &mut [u32], tint: Color) {
    let a = tint.a.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    // 用整数权重：浮点乘上百万次比这里慢一个量级
    let wa = (a * 256.0).round() as u32;
    let inv = 256 - wa;
    let tr = tint.r as u32 * wa;
    let tg = tint.g as u32 * wa;
    let tb = tint.b as u32 * wa;
    for p in px.iter_mut() {
        let r = ((*p >> 16) & 0xFF) * inv + tr;
        let g = ((*p >> 8) & 0xFF) * inv + tg;
        let b = (*p & 0xFF) * inv + tb;
        *p = 0xFF00_0000 | ((r >> 8) << 16) | ((g >> 8) << 8) | (b >> 8);
    }
}

/// 三遍盒式模糊，横竖交替。像素是 `0xAARRGGBB`。
fn blur(px: &mut [u32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    // GDI 拷 32 位图时会把 alpha 写成 0，这里自己补成不透明，
    // 否则后面按 alpha 合成出来是一片全透
    for p in px.iter_mut() {
        *p |= 0xFF00_0000;
    }
    if r == 0 {
        return;
    }
    let mut scratch = vec![0u32; px.len()];
    for _ in 0..PASSES {
        box_h(px, &mut scratch, w, h, r);
        box_v(&scratch, px, w, h, r);
    }
}

/// 横向滑动平均。
///
/// 累加量必须是**有符号**的：窗口往右滑时「离开」的像素可能比「进来」的亮，
/// 无符号相减会下溢（debug 里直接 panic，release 里静默回绕成巨大的数）。
/// 累加和也放不进 u8（一行的像素加起来轻松过千），所以整条链路都用 i32。
fn box_h(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as i32;
    let last = w as isize - 1;
    for y in 0..h {
        let row = &src[y * w..y * w + w];
        let out = &mut dst[y * w..y * w + w];
        // 边缘按最近的像素延拓，窗口贴边时不会糊出黑圈
        let at = |i: isize| row[i.clamp(0, last) as usize];
        let mut sr = 0i32;
        let mut sg = 0i32;
        let mut sb = 0i32;
        for i in -(r as isize)..=(r as isize) {
            let p = at(i);
            sr += ((p >> 16) & 0xFF) as i32;
            sg += ((p >> 8) & 0xFF) as i32;
            sb += (p & 0xFF) as i32;
        }
        for x in 0..w as isize {
            out[x as usize] = 0xFF00_0000
                | (((sr / n) as u32) << 16)
                | (((sg / n) as u32) << 8)
                | ((sb / n) as u32);
            let gone = at(x - r as isize);
            let came = at(x + r as isize + 1);
            sr += ((came >> 16) & 0xFF) as i32 - ((gone >> 16) & 0xFF) as i32;
            sg += ((came >> 8) & 0xFF) as i32 - ((gone >> 8) & 0xFF) as i32;
            sb += (came & 0xFF) as i32 - (gone & 0xFF) as i32;
        }
    }
}

fn box_v(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as i32;
    let last = h as isize - 1;
    for x in 0..w {
        let at = |i: isize| src[i.clamp(0, last) as usize * w + x];
        let mut sr = 0i32;
        let mut sg = 0i32;
        let mut sb = 0i32;
        for i in -(r as isize)..=(r as isize) {
            let p = at(i);
            sr += ((p >> 16) & 0xFF) as i32;
            sg += ((p >> 8) & 0xFF) as i32;
            sb += (p & 0xFF) as i32;
        }
        for y in 0..h as isize {
            dst[y as usize * w + x] = 0xFF00_0000
                | (((sr / n) as u32) << 16)
                | (((sg / n) as u32) << 8)
                | ((sb / n) as u32);
            let gone = at(y - r as isize);
            let came = at(y + r as isize + 1);
            sr += ((came >> 16) & 0xFF) as i32 - ((gone >> 16) & 0xFF) as i32;
            sg += ((came >> 8) & 0xFF) as i32 - ((gone >> 8) & 0xFF) as i32;
            sb += (came & 0xFF) as i32 - (gone & 0xFF) as i32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一张横条图：左半黑、右半白，边界在第 `edge` 列。
    fn stripes(w: usize, h: usize, edge: usize) -> Vec<u32> {
        let mut px = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                let v = if x < edge { 0x00u32 } else { 0xFF };
                px[y * w + x] = 0xFF00_0000 | (v << 16) | (v << 8) | v;
            }
        }
        px
    }

    fn r_of(p: u32) -> i32 {
        ((p >> 16) & 0xFF) as i32
    }

    #[test]
    fn blur_spreads_a_hard_edge() {
        // 半径 2 的模糊：边界两侧各 2 个像素被平均，第 0 列不该还是纯黑
        let (w, h) = (16, 4);
        let mut px = stripes(w, h, 8);
        blur(&mut px, w, h, 2);
        assert!(
            r_of(px[6]) > 0,
            "边界左边 2 像素内应被提亮: {}",
            r_of(px[6])
        );
        assert!(
            r_of(px[9]) < 255,
            "边界右边 2 像素内应被压暗: {}",
            r_of(px[9])
        );
        // 离边界够远的地方仍是原来的颜色
        assert_eq!(r_of(px[0]), 0);
        assert_eq!(r_of(px[15]), 255);
    }

    #[test]
    fn blur_keeps_everything_opaque() {
        let (w, h) = (8, 8);
        let mut px = stripes(w, h, 4);
        blur(&mut px, w, h, 3);
        assert!(
            px.iter().all(|p| p >> 24 == 0xFF),
            "模糊后 alpha 必须全是 255，否则合成出来是全透"
        );
    }

    #[test]
    fn radius_zero_is_a_no_op_apart_from_alpha() {
        let (w, h) = (4, 4);
        let original = stripes(w, h, 2);
        let mut px = original.clone();
        blur(&mut px, w, h, 0);
        assert_eq!(px, original, "半径 0 不该改动像素");
    }

    #[test]
    fn flat_image_stays_flat() {
        // 纯色图无论怎么糊都还是同一个颜色：颜色不能被模糊「漂移」，
        // 盒式滤波的累加量算错（无符号下溢）时这里会第一个炸
        let (w, h) = (12, 6);
        let mut px = vec![0xFF40_3020u32; w * h];
        blur(&mut px, w, h, 4);
        assert!(px.iter().all(|p| *p == 0xFF40_3020));
    }

    #[test]
    fn refraction_displaces_edges_but_preserves_center() {
        let (w, h) = (64, 40);
        let original: Vec<u32> = (0..w * h)
            .map(|idx| 0xFF00_0000 | ((idx % w) as u32) << 16 | ((idx / w) as u32) << 8)
            .collect();
        let mut refracted = original.clone();
        refract(&mut refracted, w, h, 24);
        assert_ne!(refracted[20 * w + 1], original[20 * w + 1]);
        assert_ne!(refracted[w + 30], original[w + 30]);
        assert_eq!(refracted[20 * w + 30], original[20 * w + 30]);
        assert!(refracted.iter().all(|pixel| pixel >> 24 == 0xFF));
    }

    #[test]
    fn glass_highlight_lights_top_and_shades_bottom() {
        let (w, h) = (64, 40);
        let mut px = vec![0xFF80_8080; w * h];
        glass_highlight(&mut px, w, h, 50);
        assert!(r_of(px[2 * w + 30]) > 128);
        assert!(r_of(px[(h - 3) * w + 30]) < 128);
        assert_eq!(px[20 * w + 30], 0xFF80_8080);
    }

    #[test]
    fn glass_parameters_change_material_independently_of_regular_blur() {
        let (w, h) = (96, 48);
        let base: Vec<u32> = (0..w * h)
            .map(|i| 0xFF00_0000 | ((i % w * 2) as u32) << 16 | ((i / w * 4) as u32) << 8)
            .collect();
        let tint = Color::rgba(28, 28, 30, 0.18);
        let mut regular = base.clone();
        process_pixels(&mut regular, w, h, 24, tint, BackdropMode::Blur, (2, 8, 50));
        let mut glass = base.clone();
        process_pixels(
            &mut glass,
            w,
            h,
            24,
            tint,
            BackdropMode::Refraction,
            (2, 8, 50),
        );
        assert_ne!(regular, glass);
        let mut stronger = base;
        process_pixels(
            &mut stronger,
            w,
            h,
            24,
            tint,
            BackdropMode::Refraction,
            (2, 16, 80),
        );
        assert_ne!(glass, stronger);
    }

    #[test]
    fn tint_alpha_controls_how_much_shows_through() {
        // 全不透明的底色应该把背后的内容彻底盖掉；半透则介于两者之间
        let base = vec![0xFF00_0000u32; 4]; // 纯黑

        let mut opaque = base.clone();
        tint_over(&mut opaque, Color::rgba(255, 255, 255, 1.0));
        assert_eq!(opaque[0], 0xFFFF_FFFF, "alpha=1 应当完全盖住");

        let mut half = base.clone();
        tint_over(&mut half, Color::rgba(255, 255, 255, 0.5));
        let half_r = r_of(half[0]);
        assert!(
            (120..=136).contains(&half_r),
            "alpha=0.5 的白底蒙纯黑应落在中灰附近，实际 {half_r}"
        );

        let mut clear = base.clone();
        tint_over(&mut clear, Color::rgba(255, 255, 255, 0.0));
        assert_eq!(clear[0], base[0], "alpha=0 不该改动像素");
    }

    #[test]
    fn tint_keeps_red_and_blue_apart() {
        // 通道搞反了，深色主题看不出，浅色主题会整体偏色
        let mut px = vec![0xFF00_0000u32; 1];
        tint_over(&mut px, Color::rgba(255, 0, 0, 1.0));
        assert_eq!(px[0] & 0xFF, 0, "蓝通道应保持 0");
        assert_eq!((px[0] >> 16) & 0xFF, 255, "红通道应到顶");
    }
}
