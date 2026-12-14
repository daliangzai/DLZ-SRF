//! 单个窗口的缩放比。
//!
//! TIP 跑在宿主进程里（Chrome、记事本、Sublime……），窗口的 DPI 意识由宿主决定，
//! 不同意识下窗口的坐标空间完全不一样：
//!
//! - **每显示器感知 / 系统感知且就在系统 DPI 那块屏上**：窗口坐标就是物理像素，
//!   `GetDpiForWindow` 给出真实 DPI。字号、圆角、模糊半径都得乘缩放比，
//!   不然 175% 下字只有一半大、圆角看起来像直角。
//! - **不感知 DPI**：系统把整块窗口位图按缩放比拉伸，窗口自己的坐标空间是
//!   「逻辑像素」。这种窗口里 `GetDpiForWindow` 照样返回 175% 对应的 168，
//!   再乘一遍就是 1.75 × 1.75（约三倍大）：候选窗比光标宽出半个屏幕，
//!   还被 DWM 又拉伸一次，边缘发虚。
//! - **系统感知但落在缩放不同的副屏上**：同样被拉伸，规则与不感知相同。
//!
//! 所以缩放比必须由「窗口的坐标会不会被系统拉伸」决定，光看 DPI 数值会算错。

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS, DPI_AWARENESS_SYSTEM_AWARE, DPI_AWARENESS_UNAWARE,
    GetAwarenessFromDpiAwarenessContext, GetDpiForSystem, GetDpiForWindow,
    GetWindowDpiAwarenessContext,
};

/// 这个窗口该乘多少。坐标会被系统拉伸的窗口返回 `1.0`——系统已经替我们放大过了。
pub fn scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let system_dpi = unsafe { GetDpiForSystem() };
    let awareness = awareness(hwnd);
    scale_of(dpi, system_dpi, awareness)
}

/// 窗口的 DPI 意识。拿不到时按「每显示器感知」处理：宁可字小一点，也不要三倍大。
pub fn awareness(hwnd: HWND) -> DPI_AWARENESS {
    unsafe {
        let ctx = GetWindowDpiAwarenessContext(hwnd);
        GetAwarenessFromDpiAwarenessContext(ctx)
    }
}

/// 这个窗口的坐标会不会被系统按缩放比拉伸。
fn stretched(dpi: u32, system_dpi: u32, awareness: DPI_AWARENESS) -> bool {
    if awareness == DPI_AWARENESS_UNAWARE {
        return true;
    }
    // 系统感知的窗口在「系统 DPI 那块屏」上是原生物理像素，换到缩放不同的
    // 屏就被拉伸了。看不清时就当没拉伸，多缩一档比三倍大好。
    awareness == DPI_AWARENESS_SYSTEM_AWARE && dpi.max(96) != system_dpi.max(96)
}

/// `scale()` 的纯函数部分，方便单元测试。
///
/// `dpi` 下限取 96：某些虚拟显示驱动会报 0，除出来是 0 的缩放比，整窗直接消失。
pub fn scale_of(dpi: u32, system_dpi: u32, awareness: DPI_AWARENESS) -> f32 {
    if stretched(dpi, system_dpi, awareness) {
        1.0
    } else {
        dpi.max(96) as f32 / 96.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::HiDpi::DPI_AWARENESS_PER_MONITOR_AWARE;

    const UNAWARE: DPI_AWARENESS = DPI_AWARENESS_UNAWARE;
    const SYSTEM: DPI_AWARENESS = DPI_AWARENESS_SYSTEM_AWARE;
    const PER_MONITOR: DPI_AWARENESS = DPI_AWARENESS_PER_MONITOR_AWARE;

    #[test]
    fn per_monitor_windows_follow_the_dpi() {
        assert_eq!(scale_of(96, 96, PER_MONITOR), 1.0);
        assert_eq!(scale_of(168, 96, PER_MONITOR), 1.75);
        assert_eq!(scale_of(192, 96, PER_MONITOR), 2.0);
    }

    #[test]
    fn unaware_windows_are_already_scaled_by_the_system() {
        // 不感知 DPI 的窗口在 175% 屏上 `GetDpiForWindow` 也给 168，但这个
        // 窗口的坐标是逻辑像素，再乘 1.75 就是「三倍大」的那个 bug。
        assert_eq!(scale_of(168, 168, UNAWARE), 1.0);
        assert_eq!(scale_of(96, 168, UNAWARE), 1.0);
    }

    #[test]
    fn system_aware_windows_scale_only_on_matching_monitors() {
        // 系统 DPI 那块屏：原生物理像素，该乘
        assert_eq!(scale_of(168, 168, SYSTEM), 1.75);
        // 缩放到别的屏：系统替我们拉伸，不能再乘
        assert_eq!(scale_of(144, 168, SYSTEM), 1.0);
    }

    #[test]
    fn zero_dpi_does_not_collapse_the_window() {
        assert_eq!(scale_of(0, 0, PER_MONITOR), 1.0);
    }
}
