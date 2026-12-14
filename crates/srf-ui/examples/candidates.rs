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

    let appearance = Appearance::default();
    win.update(
        &items,
        "1/3",
        if vertical { 1 } else { 3 },
        !vertical,
        &appearance,
    );
    win.show_at(400, 260, 24);
    println!(
        "已显示{}候选窗，8 秒后退出",
        if vertical { "竖排" } else { "横排" }
    );

    unsafe {
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(win.hwnd(), &mut rc);
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(win.hwnd());
        println!(
            "窗口 {}x{} dpi={dpi}",
            rc.right - rc.left,
            rc.bottom - rc.top
        );
    }

    // 候选窗在 TIP 里由 TSF 的消息循环驱动，这里得自己跑一个
    let deadline = Instant::now() + Duration::from_secs(8);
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
