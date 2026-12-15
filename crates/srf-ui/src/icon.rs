//! 应用图标的唯一来源：仓库里的 `assets/icon.ico`。
//!
//! 图标内嵌在二进制里，不依赖安装目录旁边的文件。托盘、窗口类、任务栏、设置窗
//! 标题栏与关于页都用同一份多帧 ICO：按目标像素尺寸挑最接近的一帧，再交给系统
//! 缩放，避免每次都从 16px 的小图拉大。

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DI_NORMAL, DestroyIcon, DrawIconEx, GetSystemMetrics, HICON,
    ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
};

/// 与安装包、TIP 资源脚本用的是同一份文件。
pub const ICO_BYTES: &[u8] = include_bytes!("../../../assets/icon.ico");

#[derive(Clone, Copy, Debug)]
struct Frame {
    width: i32,
    height: i32,
    offset: usize,
    len: usize,
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// 读 ICO 目录。宽或高写 0 表示 256。
fn frames(bytes: &[u8]) -> Vec<Frame> {
    let mut out = Vec::new();
    let count = read_u16(bytes, 4).unwrap_or(0) as usize;
    for i in 0..count {
        let entry = 6 + i * 16;
        let Some(w) = bytes.get(entry).copied() else {
            break;
        };
        let Some(h) = bytes.get(entry + 1).copied() else {
            break;
        };
        let len = read_u32(bytes, entry + 8).unwrap_or(0) as usize;
        let offset = read_u32(bytes, entry + 12).unwrap_or(0) as usize;
        if len == 0 || offset.checked_add(len).is_none_or(|end| end > bytes.len()) {
            continue;
        }
        out.push(Frame {
            width: if w == 0 { 256 } else { w as i32 },
            height: if h == 0 { 256 } else { h as i32 },
            offset,
            len,
        });
    }
    out
}

/// 挑一帧：优先不小于 `px` 的最小帧，没有就取最大帧。
fn pick<'a>(frames: &'a [Frame], px: i32) -> Option<&'a Frame> {
    let want = px.max(1);
    let mut best: Option<&Frame> = None;
    let mut largest: Option<&Frame> = None;
    for f in frames {
        let side = f.width.max(f.height);
        if largest.is_none_or(|l| side > l.width.max(l.height)) {
            largest = Some(f);
        }
        if side >= want && best.is_none_or(|b| side < b.width.max(b.height)) {
            best = Some(f);
        }
    }
    best.or(largest)
}

/// 按目标像素尺寸创建一个 HICON。调用方负责 `DestroyIcon`。
fn hicon_at(px: i32) -> Option<HICON> {
    let all = frames(ICO_BYTES);
    let f = pick(&all, px)?;
    let data = ICO_BYTES.get(f.offset..f.offset + f.len)?;
    let px = px.max(1);
    unsafe { CreateIconFromResourceEx(data, true, 0x0003_0000, px, px, LR_DEFAULTCOLOR).ok() }
}

/// 通知区小图标：尺寸跟随系统 DPI。
pub fn tray_icon() -> HICON {
    unsafe {
        let px = GetSystemMetrics(SM_CXSMICON).max(16);
        hicon_at(px).unwrap_or_default()
    }
}

/// 窗口类图标（大图标，任务栏 / Alt-Tab 用）。类注册后由类一直持有，进程退出时由系统回收。
pub fn class_icon() -> HICON {
    unsafe { hicon_at(GetSystemMetrics(SM_CXICON).max(32)).unwrap_or_default() }
}

/// 给已经创建的窗口补上任务栏 / Alt-Tab 图标。
pub fn apply_window_icon(hwnd: HWND) {
    unsafe {
        let big = hicon_at(GetSystemMetrics(SM_CXICON).max(32)).unwrap_or_default();
        let small = hicon_at(GetSystemMetrics(SM_CXSMICON).max(16)).unwrap_or_default();
        if !big.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if !small.is_invalid() {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

/// 在设置窗的自绘内存 DC 上画图标。尺寸按矩形实际像素算。
pub fn draw(hdc: HDC, rect: RECT) {
    let px = (rect.right - rect.left).max(rect.bottom - rect.top).max(1);
    let Some(icon) = hicon_at(px) else {
        return;
    };
    unsafe {
        let _ = DrawIconEx(
            hdc,
            rect.left,
            rect.top,
            icon,
            (rect.right - rect.left).max(1),
            (rect.bottom - rect.top).max(1),
            0,
            None,
            DI_NORMAL,
        );
        let _ = DestroyIcon(icon);
    }
}

/// 托盘等只用一个尺寸的 HICON 时，用完由调用方释放。
pub fn destroy(icon: HICON) {
    if !icon.is_invalid() {
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_has_all_expected_frames() {
        let all = frames(ICO_BYTES);
        let mut sides: Vec<i32> = all.iter().map(|f| f.width.max(f.height)).collect();
        sides.sort();
        assert_eq!(sides, vec![16, 32, 64, 128, 256]);
    }

    #[test]
    fn picks_the_smallest_frame_covering_the_target() {
        let all = frames(ICO_BYTES);
        assert_eq!(pick(&all, 16).unwrap().width, 16);
        assert_eq!(pick(&all, 20).unwrap().width, 32);
        assert_eq!(pick(&all, 40).unwrap().width, 64);
        assert_eq!(pick(&all, 300).unwrap().width, 256);
    }

    #[test]
    fn creates_a_real_hicon() {
        let Some(icon) = hicon_at(32) else {
            panic!("图标帧创建失败");
        };
        assert!(!icon.is_invalid());
        destroy(icon);
    }
}
