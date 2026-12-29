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
//! 这里走第三条。默认快照只在位置、尺寸、半径、底色变化时重抓——光标跟着字往后挪，
//! 也就是每按一个键抓一次，代价仍然可以忽略。代价是快照是静态的：窗口显示着的
//! 这段时间里背后的画面变了（视频、滚动），模糊层里看到的还是旧画面。候选窗每次
//! 按键都会重抓，实际感知不到。
//!
//! 设置里的「高级效果」打开后，候选窗和拼音条在可见期间按 30 / 60 / 180 次每秒的
//! 节拍重新抓屏并模糊，背后的画面就会实时透出来。抓到的原始帧与上一帧完全相同时
//! 直接跳过模糊和重绘；抓屏缓冲、显示缓冲与临时缓冲都按尺寸复用，不随帧率反复分配。
//!
//! 抓屏前必须把自己从截图里排除掉，否则抓到的是上一帧的自己，一层层糊下去会糊成
//! 一团黑影。`WDA_EXCLUDEFROMCAPTURE` 就是干这个的（Win10 2004+）。拿不到这个
//! 能力时退回实色绘制：宁可没有模糊，也不要糊出鬼影。

use srf_config::BackdropMode;
use srf_config::color::Color;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, SetTimer, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

/// 三遍盒式模糊接近高斯：一遍是方框，三遍叠起来在视觉上已经分不出和真高斯的差别。
const PASSES: usize = 3;

/// 候选窗与拼音条动态重算背景用的定时器 ID（定时器按窗口区分，互不冲突）。
pub(crate) const DYNAMIC_TIMER_ID: usize = 0x5352;
/// 动态重算要求 1 毫秒定时器精度，否则 `SetTimer` 实际只有约 15.6 毫秒。
const TIMER_PERIOD_MS: u32 = 1;

/// 动态背景节拍器：按目标帧率决定这一拍要不要真的重算背景。
///
/// 定时器请求间隔取整数毫秒（低 33 ms、高 16 ms、极致 5 ms），
/// 这里用「下一拍的理想时刻」做长期节拍表：允许提前 `period / 8` 触发，
/// 减少整数毫秒间隔与目标周期之间的误差导致的跳拍。
/// 界面卡顿时丢掉已经错过的节拍，不追补；实际频率还受系统定时器与负载限制。
pub(crate) fn dynamic_due(due: &mut Option<Instant>, fps: u32) -> bool {
    dynamic_due_at(due, fps, Instant::now())
}

/// 同 [`dynamic_due`]，时间由调用方给出，方便测试用假时钟验证节拍。
pub(crate) fn dynamic_due_at(due: &mut Option<Instant>, fps: u32, now: Instant) -> bool {
    if fps == 0 {
        return false;
    }
    let period = Duration::from_nanos(1_000_000_000 / u64::from(fps));
    let tolerance = period / 8;
    match due {
        None => {
            // 第一次只定节拍基准：候选窗刚显示时那一帧已经在 show 里算过了。
            *due = Some(now + period);
            false
        }
        Some(target) => {
            if now + tolerance < *target {
                return false;
            }
            let mut next = *target + period;
            // 落后超过一整拍说明中间卡住了：不追补欠下的帧，以当前时间为新基准
            if next + period < now {
                next = now + period;
            }
            *due = Some(next);
            true
        }
    }
}

/// 按需启动、停止或调整本窗口的动态背景定时器。
///
/// `want_ms == 0` 表示静态背景，停掉定时器；动态档位下用 `timeBeginPeriod(1)`
/// 把系统定时器精度提到 1 毫秒，否则高刷档位会被系统压到约 64 次/秒。
/// 每个窗口自己记录当前间隔，保证 `timeBeginPeriod` 与 `timeEndPeriod` 成对调用。
pub(crate) fn sync_dynamic_timer(hwnd: HWND, timer_ms: &mut u32, want_ms: u32) {
    if *timer_ms == want_ms {
        return;
    }
    unsafe {
        if *timer_ms != 0 {
            let _ = KillTimer(Some(hwnd), DYNAMIC_TIMER_ID);
            let _ = timeEndPeriod(TIMER_PERIOD_MS);
            *timer_ms = 0;
        }
        if want_ms != 0 {
            let _ = timeBeginPeriod(TIMER_PERIOD_MS);
            if SetTimer(Some(hwnd), DYNAMIC_TIMER_ID, want_ms, None) != 0 {
                *timer_ms = want_ms;
            } else {
                let _ = timeEndPeriod(TIMER_PERIOD_MS);
            }
        }
    }
}

/// 一个窗口的模糊层。位置没变的重复调用是空操作。
#[derive(Default)]
pub struct Backdrop {
    shot: Option<Shot>,
    /// 抓原始桌面帧的复用缓冲。动态刷新时同一块 DIB 反复用，不再每帧新建。
    frame: Option<Surface>,
    /// 上一帧参与处理的原始像素，画面没变时直接跳过模糊与重绘。
    last_raw: Vec<u32>,
    /// 三遍盒式模糊与折射共用的临时缓冲。
    scratch: Vec<u32>,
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
        self.refresh_impl(rect, radius, tint, mode, glass, false)
    }

    /// 强制重新抓屏并计算，跳过「位置与参数都没变」的复用判断。
    ///
    /// 动态背景档位用它在定时器里逐帧刷新，让候选窗背后的画面实时更新。
    /// 返回 `true` 表示这一帧有变化、调用方需要重绘；抓到的画面与上一帧
    /// 完全一致时返回 `false`，省掉一次模糊和重绘。
    pub fn refresh_forced(
        &mut self,
        rect: &RECT,
        radius: i32,
        tint: Color,
        mode: BackdropMode,
        glass: (i32, i32, i32),
    ) -> bool {
        self.refresh_impl(rect, radius, tint, mode, glass, true)
    }

    fn refresh_impl(
        &mut self,
        rect: &RECT,
        radius: i32,
        tint: Color,
        mode: BackdropMode,
        glass: (i32, i32, i32),
        force: bool,
    ) -> bool {
        let Backdrop {
            shot,
            frame,
            last_raw,
            scratch,
            unavailable,
        } = self;
        if *unavailable {
            return false;
        }
        let params_same = shot.as_ref().is_some_and(|s| {
            s.rect == *rect
                && s.radius == radius
                && s.tint == tint
                && s.mode == mode
                && s.glass == glass
        });
        // 静态路径：位置、尺寸、参数都没变时连抓屏都省掉，沿用上一张。
        if !force && params_same {
            return true;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return false;
        }
        // 抓屏缓冲按尺寸复用，抓到的原始桌面先放到这里。
        let frame_ready = match frame.as_ref() {
            Some(f) if f.width == width && f.height == height => true,
            _ => {
                *frame = Surface::new(width, height);
                frame.is_some()
            }
        };
        if !frame_ready {
            if !force {
                *shot = None;
                *unavailable = true;
            }
            return false;
        }
        let frame_ref = frame.as_ref().expect("frame 刚刚确认存在");
        let captured = frame_ref.capture(rect);
        if !captured {
            // 动态刷新失败多半是锁屏、切桌面这类瞬时情况：留着上一帧继续显示，
            // 下一拍再试，不把整台机器标成「抓屏不可用」。
            if !force {
                *shot = None;
                *unavailable = true;
            }
            return false;
        }
        // SAFETY: frame 在本函数返回前不会被释放，像素只读。
        let raw = unsafe { frame_ref.pixels() };
        let n = raw.len();
        if force && params_same && last_raw.len() == n && last_raw.as_slice() == raw {
            // 背后画面没变：不动模糊层，也不让调用方重绘。
            return false;
        }
        // 显示缓冲同样按尺寸复用，只有换尺寸时才重建 DIB。
        let reuse = matches!(
            shot.as_ref(),
            Some(s) if s.surface.width == width && s.surface.height == height
        );
        if !reuse {
            let Some(surface) = Surface::new(width, height) else {
                if !force {
                    *shot = None;
                    *unavailable = true;
                }
                return false;
            };
            *shot = Some(Shot {
                rect: *rect,
                radius,
                tint,
                mode,
                glass,
                surface,
            });
        }
        let s = shot.as_mut().expect("shot 刚刚确认存在");
        s.rect = *rect;
        s.radius = radius;
        s.tint = tint;
        s.mode = mode;
        s.glass = glass;
        last_raw.clear();
        last_raw.extend_from_slice(raw);
        // SAFETY: 显示缓冲不和 frame 共用内存；本函数内不会再读它的旧内容。
        let pixels = unsafe { s.surface.pixels_mut() };
        pixels.copy_from_slice(raw);
        // 半径不能超过窗口短边的三分之一，否则糊得只剩一个平色，看不出是背景
        let r = radius.clamp(0, width.min(height) / 3);
        process_pixels_with(
            pixels,
            width as usize,
            height as usize,
            r,
            tint,
            mode,
            glass,
            scratch,
        );
        true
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
                shot.surface.width,
                shot.surface.height,
                Some(shot.surface.dc),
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
        self.frame = None;
        self.last_raw = Vec::new();
        self.scratch = Vec::new();
    }

    /// 把快照的像素原样写出去（32 位 BGRA，无文件头），给 `examples/candidates`
    /// 做模糊自检用。模糊到底糊成什么样只能看图，比断言可靠。
    pub fn dump(&self, path: &std::path::Path) -> bool {
        let Some(shot) = &self.shot else {
            return false;
        };
        let surface = &shot.surface;
        let len = surface.width as usize * surface.height as usize * 4;
        // 快照自己握着 DIB 的位指针，这里直接从它那块内存读
        let bytes = unsafe { std::slice::from_raw_parts(surface.pixels, len) };
        if std::fs::write(path, bytes).is_ok() {
            // 顺手记一下尺寸，读的一方好还原
            let meta = format!("{} {}\n", surface.width, surface.height);
            let _ = std::fs::write(path.with_extension("size"), meta);
            true
        } else {
            false
        }
    }
}

/// 完整画面先在内存里合成，最后一次拷到目标 DC，避免背景已铺上、文字尚未画完。
/// 按尺寸复用，动态刷新时不会每帧申请 GDI 对象。
#[derive(Default)]
pub(crate) struct PaintBuffer {
    surface: Option<Surface>,
}

impl PaintBuffer {
    /// 原尺寸绘制文字，再给轮廓覆盖率和边框做逐像素合成，避免低 DPI 圆角硬裁切。
    pub(crate) fn paint_layered(
        &mut self,
        hwnd: HWND,
        width: i32,
        height: i32,
        radius: i32,
        border: Option<Color>,
        draw: impl FnOnce(HDC),
    ) -> bool {
        use windows::Win32::Foundation::{POINT, SIZE};
        use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
        use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
        if !self
            .surface
            .as_ref()
            .is_some_and(|s| s.width == width && s.height == height)
        {
            self.surface = Surface::new(width, height);
        }
        let Some(surface) = self.surface.as_ref() else {
            return false;
        };
        draw(surface.dc);
        unsafe {
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts_mut(surface.pixels as *mut u32, surface.len());
            round_pixels(pixels, width, height, radius, border);
            UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&SIZE {
                    cx: width,
                    cy: height,
                }),
                Some(surface.dc),
                Some(&POINT::default()),
                windows::Win32::Foundation::COLORREF(0),
                Some(&BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                }),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }

    pub(crate) fn paint(&mut self, target: HDC, width: i32, height: i32, draw: impl FnOnce(HDC)) {
        if width <= 0 || height <= 0 {
            return;
        }
        if !self
            .surface
            .as_ref()
            .is_some_and(|s| s.width == width && s.height == height)
        {
            self.surface = Surface::new(width, height);
        }
        let Some(surface) = self.surface.as_ref() else {
            // 资源不足时继续保留可用的直接绘制路径。
            draw(target);
            return;
        };
        draw(surface.dc);
        unsafe {
            let _ = BitBlt(target, 0, 0, width, height, Some(surface.dc), 0, 0, SRCCOPY);
            // 交付完整帧，也让下一次复用缓冲前本线程的 GDI 操作全部结束。
            let _ = GdiFlush();
        }
    }
}

/// 像素中心到圆角矩形的有符号距离；半径 0 保留完整矩形。
fn rounded_distance(x: f32, y: f32, width: f32, height: f32, radius: f32) -> f32 {
    let r = radius.clamp(0.0, width.min(height) * 0.5);
    let qx = (x - width * 0.5).abs() - (width * 0.5 - r);
    let qy = (y - height * 0.5).abs() - (height * 0.5 - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

pub(crate) fn round_pixels(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    radius: i32,
    border: Option<Color>,
) {
    for y in 0..height {
        for x in 0..width {
            let p = &mut pixels[(y * width + x) as usize];
            let r = radius.max(0).min(width.min(height) / 2);
            // 只有圆角和一像素边框需要距离计算，文字区域直接保留原像素。
            if x > 0
                && y > 0
                && x < width - 1
                && y < height - 1
                && ((x >= r && x < width - r) || (y >= r && y < height - r))
            {
                *p |= 0xFF000000;
                continue;
            }
            let d = rounded_distance(
                x as f32 + 0.5,
                y as f32 + 0.5,
                width as f32,
                height as f32,
                radius as f32,
            );
            let coverage = (0.5 - d).clamp(0.0, 1.0);
            let stroke = if border.is_some() {
                (d + 1.5).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let c = border.unwrap_or(Color::rgb(0, 0, 0));
            let channel = |shift: u32, ink: u8| {
                let raw = ((*p >> shift) & 255_u32) as f32;
                ((raw + (ink as f32 - raw) * stroke) * coverage).round() as u32
            };
            *p = ((coverage * 255.0).round() as u32) << 24
                | channel(16, c.r) << 16
                | channel(8, c.g) << 8
                | channel(0, c.b);
        }
    }
}

#[cfg(test)]
mod rounded_tests {
    use super::*;

    #[test]
    fn rounded_alpha_is_symmetric_premultiplied_and_preserves_text_interior() {
        let (w, h) = (100, 40);
        let mut pixels = vec![0x00F08040; (w * h) as usize];
        round_pixels(&mut pixels, w, h, 10, Some(Color::rgb(100, 110, 120)));
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[(20 * w + 50) as usize], 0xFFF08040);
        assert!(pixels.iter().any(|p| (1..255).contains(&(p >> 24))));
        for y in 0..h {
            for x in 0..w {
                let p = pixels[(y * w + x) as usize];
                assert_eq!(p, pixels[(y * w + w - 1 - x) as usize]);
                assert_eq!(p, pixels[((h - 1 - y) * w + x) as usize]);
                let alpha = p >> 24;
                assert!(
                    (p & 255) <= alpha && ((p >> 8) & 255) <= alpha && ((p >> 16) & 255) <= alpha
                );
            }
        }
    }

    #[test]
    fn zero_radius_and_oversized_radius_are_supported() {
        let mut pixels = vec![0x00123456; 16];
        round_pixels(&mut pixels, 4, 4, 0, None);
        assert!(pixels.iter().all(|p| *p == 0xFF123456));
        round_pixels(&mut pixels, 4, 4, 100, None);
        assert!(pixels.iter().any(|p| p >> 24 < 255));
    }
}

/// 一块与屏幕兼容的 32 位 DIB 及其内存 DC。抓原始帧和保存模糊结果都用它。
///
/// 尺寸不变的刷新复用同一块缓冲，避免动态档位每秒上百次新建、删除 DIB。
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pixels: *mut u8,
    width: i32,
    height: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Option<Self> {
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
            let _ = ReleaseDC(None, screen);
            if bits.is_null() {
                let _ = SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                bmp,
                old,
                pixels: bits as *mut u8,
                width,
                height,
            })
        }
    }

    fn len(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// 把屏幕 `rect` 区域拷进本缓冲区。源坐标是屏幕物理像素，和窗口坐标同一坐标系。
    fn capture(&self, rect: &RECT) -> bool {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return false;
            }
            let copied = BitBlt(
                self.dc,
                0,
                0,
                self.width,
                self.height,
                Some(screen),
                rect.left,
                rect.top,
                SRCCOPY,
            )
            .is_ok();
            // GDI 批处理可能尚未把 BitBlt 写入 DIB；CPU 读取像素前必须同步。
            // 同时结束上一帧从显示 DIB 读取像素的绘制，避免 CPU 改写仍在使用的位图。
            let flushed = GdiFlush().as_bool();
            let _ = ReleaseDC(None, screen);
            copied && flushed
        }
    }

    /// 读取 DIB 内的像素（`0xAARRGGBB`）。
    ///
    /// # Safety
    /// 调用期间这块缓冲不能被重新分配或释放，并且不能同时存在可写别名。
    unsafe fn pixels(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.pixels as *const u32, self.len()) }
    }

    /// # Safety
    /// 调用方保证没有别的引用同时指向这块内存。
    unsafe fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.pixels as *mut u32, self.len()) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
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
    surface: Surface,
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
    let mut scratch = Vec::new();
    process_pixels_with(pixels, w, h, radius, tint, mode, glass, &mut scratch);
}

/// 同 [`process_pixels`]，额外接收一块可复用的临时缓冲，动态刷新时免去每帧分配。
fn process_pixels_with(
    pixels: &mut [u32],
    w: usize,
    h: usize,
    radius: i32,
    tint: Color,
    mode: BackdropMode,
    glass: (i32, i32, i32),
    scratch: &mut Vec<u32>,
) {
    let blur_radius = if mode == BackdropMode::Refraction {
        glass.0.clamp(0, 16)
    } else {
        radius.max(0)
    };
    blur(pixels, w, h, blur_radius as usize, scratch);
    if mode == BackdropMode::Refraction {
        refract(pixels, w, h, glass.1.clamp(0, 40) as usize, scratch);
    }
    tint_over(pixels, tint);
    if mode == BackdropMode::Refraction {
        glass_highlight(pixels, w, h, glass.2.clamp(0, 100) as usize);
    }
}

/// 玻璃边缘的法线产生向内的背景位移，窗口中央保持原图。
fn refract(px: &mut [u32], w: usize, h: usize, strength: usize, scratch: &mut Vec<u32>) {
    if w < 3 || h < 3 {
        return;
    }
    scratch.clear();
    scratch.extend_from_slice(px);
    let original = &scratch[..px.len()];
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
fn blur(px: &mut [u32], w: usize, h: usize, r: usize, scratch: &mut Vec<u32>) {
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
    scratch.resize(px.len(), 0);
    let temp = &mut scratch[..px.len()];
    for _ in 0..PASSES {
        box_h(px, temp, w, h, r);
        box_v(temp, px, w, h, r);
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
    #[test]
    fn paint_buffer_presents_only_the_completed_frame_and_reuses_surface() {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::{CreateSolidBrush, FillRect};
        let target = Surface::new(32, 16).expect("目标位图");
        let mut buffer = PaintBuffer::default();
        let rect = RECT {
            left: 0,
            top: 0,
            right: 32,
            bottom: 16,
        };
        unsafe {
            let brush = CreateSolidBrush(COLORREF(0x000000ff));
            FillRect(target.dc, &rect, brush);
            let _ = GdiFlush();
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
        let before = unsafe { target.pixels()[0] };
        for frame in 0..2 {
            buffer.paint(target.dc, 32, 16, |dc| unsafe {
                assert_ne!(dc, target.dc, "绘制必须发生在离屏 DC");
                let brush = CreateSolidBrush(COLORREF(0x0000ff00));
                FillRect(dc, &rect, brush);
                let _ = GdiFlush();
                let _ = DeleteObject(HGDIOBJ(brush.0));
                if frame == 0 {
                    assert_eq!(target.pixels()[0], before, "提交前目标保留旧帧");
                }
            });
            assert_eq!(unsafe { target.pixels()[0] } & 0x00ffffff, 0x0000ff00);
        }
        let dc = buffer.surface.as_ref().unwrap().dc;
        buffer.paint(target.dc, 32, 16, |_| {});
        assert_eq!(buffer.surface.as_ref().unwrap().dc, dc);
    }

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
    fn dynamic_due_respects_fps_and_first_tick() {
        let mut due = None;
        let t0 = Instant::now();
        assert!(!dynamic_due(&mut due, 0), "关档不触发重算");
        assert!(due.is_none());
        // 第一次只是定节拍基准，展示时那一帧已经算过了
        assert!(!dynamic_due_at(&mut due, 180, t0));
        assert!(due.is_some());
        // 等到节拍点之后才会放行下一帧
        let mut due = Some(t0);
        assert!(dynamic_due_at(&mut due, 30, t0 + Duration::from_millis(1)));
        let next = due.unwrap();
        assert!(next > t0, "下一拍应排在未来");
    }

    #[test]
    fn dynamic_due_keeps_advertised_rate_with_integer_ms_timers() {
        // 定时器按整数毫秒触发：低 33 ms、高 16 ms、极致 5 ms。
        // 节拍器必须让长期平均帧率贴近 30 / 60 / 180，而不是每隔一拍漏掉一拍。
        for (fps, timer_ms) in [(30u32, 33u64), (60, 16), (180, 5)] {
            let t0 = Instant::now();
            let mut due = None;
            let mut now = t0;
            assert!(!dynamic_due_at(&mut due, fps, now));
            let mut fired = 0;
            let end = t0 + Duration::from_secs(3);
            let mut tick = 0u64;
            while now < end {
                tick += 1;
                now = t0 + Duration::from_millis(tick * timer_ms);
                if dynamic_due_at(&mut due, fps, now) {
                    fired += 1;
                }
            }
            let elapsed = tick as f64 * timer_ms as f64 / 1000.0;
            let actual = fired as f64 / elapsed;
            let target = fps as f64;
            assert!(
                (actual - target).abs() <= target * 0.12,
                "{fps} fps 档在 {timer_ms} ms 定时器下实际 {actual:.1} fps"
            );
        }
    }

    #[test]
    fn dynamic_due_drops_missed_ticks_without_catching_up() {
        let t0 = Instant::now();
        let mut due = Some(t0);
        // 卡了半秒：这一拍放行，但下一拍排到当前之后，不会连续补算几十帧
        let now = t0 + Duration::from_millis(500);
        assert!(dynamic_due_at(&mut due, 60, now));
        assert!(due.unwrap() > now + Duration::from_millis(10));
    }

    #[test]
    fn blur_spreads_a_hard_edge() {
        // 半径 2 的模糊：边界两侧各 2 个像素被平均，第 0 列不该还是纯黑
        let (w, h) = (16, 4);
        let mut px = stripes(w, h, 8);
        blur(&mut px, w, h, 2, &mut Vec::new());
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
        blur(&mut px, w, h, 3, &mut Vec::new());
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
        blur(&mut px, w, h, 0, &mut Vec::new());
        assert_eq!(px, original, "半径 0 不该改动像素");
    }

    #[test]
    fn flat_image_stays_flat() {
        // 纯色图无论怎么糊都还是同一个颜色：颜色不能被模糊「漂移」，
        // 盒式滤波的累加量算错（无符号下溢）时这里会第一个炸
        let (w, h) = (12, 6);
        let mut px = vec![0xFF40_3020u32; w * h];
        blur(&mut px, w, h, 4, &mut Vec::new());
        assert!(px.iter().all(|p| *p == 0xFF40_3020));
    }

    #[test]
    fn refraction_displaces_edges_but_preserves_center() {
        let (w, h) = (64, 40);
        let original: Vec<u32> = (0..w * h)
            .map(|idx| 0xFF00_0000 | ((idx % w) as u32) << 16 | ((idx / w) as u32) << 8)
            .collect();
        let mut refracted = original.clone();
        refract(&mut refracted, w, h, 24, &mut Vec::new());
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
