//! 候选窗排版试验台：`cargo run -p srf-ui --example candidates -- --vertical`
//!
//! 竖排/横排是纯视觉的东西，编译通过不代表画得对。这个 example 把窗口摆出来，
//! 外面用 PrintWindow 截一张图就能看清行距、对齐、页码位置。
//! 不带参数跑横排，加 `--vertical` 跑竖排。

use srf_config::Appearance;
use srf_ui::CandidateWindow;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

fn main() {
    let vertical = std::env::args().any(|a| a == "--vertical");
    let with_stripes = std::env::args().any(|a| a == "--blur" || a == "--no-blur");
    // `--aware` 把本进程切成每显示器感知，模拟 Chrome / Sublime 这类宿主。
    // 不加时进程是不感知 DPI 的（Rust 二进制默认没有清单），模拟老程序。
    // 两条路的缩放比完全不同，排版和坐标都要各验一遍。
    if std::env::args().any(|a| a == "--aware") {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
    }
    // 先把彩虹底纹铺好、让它画上去，再建候选窗。
    // 反过来（先显示候选再摆底纹）模糊层抓的是「底纹还不存在」的那一帧，
    // 截出来就是一片纯色——这正是快照式模糊唯一的坑，测试顺序要绕开它。
    if with_stripes {
        spawn_stripes(300, 180, 900, 200);
        pump_for(Duration::from_millis(250));
    }
    let mut win = match CandidateWindow::new() {
        Ok(w) => w,
        Err(err) => {
            eprintln!("建窗失败：{err}");
            return;
        }
    };

    // 一页九条，长度差别很大：短词能看出行是否被拉齐，长词能看出宽度是否截断
    let items: Vec<String> = [
        "你好",
        "拟好",
        "你号",
        "你是一位学生",
        "妮好",
        "呢好",
        "泥嚎",
        "你耗",
        "逆好",
    ]
    .iter()
    .map(|s| String::from(*s))
    .collect();

    let mut appearance = Appearance::default();
    if std::env::args().any(|a| a == "--no-blur") {
        appearance.enable_blur = false;
    }
    win.update(
        &items,
        "1/3",
        if vertical { 1 } else { 3 },
        !vertical,
        &appearance,
    );
    win.show_at(400, 260, 24);
    // 底纹窗是置顶的，候选窗建得更早，得再抬一次才压在底纹上面。
    // 顺序反过来就是「底纹盖住候选」，截出来一片条纹什么也看不见。
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            win.hwnd(),
            Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
            0,
            0,
            0,
            0,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
    }
    println!(
        "已显示{}候选窗{}，8 秒后退出",
        if vertical { "竖排" } else { "横排" },
        if appearance.enable_blur {
            "（模糊）"
        } else {
            "（不糊）"
        }
    );
    // `SRF_DUMP_SHOT=<路径>` 把模糊快照原样导出来。截屏工具有延迟、有缩放、
    // 还会被别的窗口挡住，看快照本身才是「模糊层到底抓到了什么」的直接证据。
    if let Some(path) = std::env::var_os("SRF_DUMP_SHOT") {
        let ok = win.dump_backdrop(std::path::Path::new(&path));
        println!("dump_backdrop={ok} path={:?}", path);
    }
    // `SRF_DUMP_RENDER=<路径>` 走一遍窗口自己的绘制代码导成图，不看屏幕。
    if let Some(path) = std::env::var_os("SRF_DUMP_RENDER") {
        let ok = win.dump_render(std::path::Path::new(&path));
        println!("dump_render={ok} path={:?}", path);
    }

    unsafe {
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(win.hwnd(), &mut rc);
        let scale = srf_ui::dpi::scale(win.hwnd());
        let awareness = srf_ui::dpi::awareness(win.hwnd()).0;
        println!(
            "窗口 {}x{} at {},{} scale={scale:.2} awareness={awareness}",
            rc.right - rc.left,
            rc.bottom - rc.top,
            rc.left,
            rc.top
        );
    }

    // 候选窗在 TIP 里由 TSF 的消息循环驱动，这里得自己跑一个
    pump_for(Duration::from_secs(8));
}

/// 跑一会儿消息循环，让窗口把该画的都画上去。
fn pump_for(d: Duration) {
    let deadline = Instant::now() + d;
    unsafe {
        let mut msg = MSG::default();
        while Instant::now() < deadline {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

/// 一块彩虹竖条纹的窗口，纯 GDI，用来给模糊层当背景。
fn spawn_stripes(x: i32, y: i32, w: i32, h: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, RegisterClassW, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        WS_VISIBLE,
    };
    use windows::core::w;
    unsafe {
        let Ok(instance) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) else {
            return;
        };
        let class = w!("DLZSRF.TestStripes");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(stripes_wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let _ = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!(""),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        );
    }
}

unsafe extern "system" fn stripes_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HGDIOBJ, PAINTSTRUCT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetClientRect, WM_ERASEBKGND, WM_PAINT,
    };
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                const STRIPES: i32 = 48;
                let width = (rc.right - rc.left).max(1);
                for i in 0..STRIPES {
                    // 色相绕一圈：相邻两列颜色差得远，糊没糊一眼能看出来
                    let hue = i as f32 / STRIPES as f32 * 360.0;
                    let (r, g, b) = hue_to_rgb(hue);
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(
                        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16),
                    ));
                    let band = windows::Win32::Foundation::RECT {
                        left: width * i / STRIPES,
                        top: 0,
                        right: width * (i + 1) / STRIPES,
                        bottom: rc.bottom,
                    };
                    FillRect(hdc, &band, brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn hue_to_rgb(hue: f32) -> (u8, u8, u8) {
    let h = hue.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}
