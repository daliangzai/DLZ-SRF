// 设置窗的端到端自检：开窗 → 改字段 → 保存 → 读回 config.toml。
//
// 界面完全自绘之后没有子控件可按，所以走 `WM_TEST_SET` / `WM_TEST_SAVE` 这两条
// 只有 debug 构建才认的窗口消息。整条链路仍然是「界面状态 → 结构 → 文件 →
// 反序列化」，漏接一个字段照样会在这里露出来。
//
// 跑之前先确认没有别的 `srf settings` 在跑：设置窗有单实例锁，第二份会立刻退出。
use std::ffi::c_void;

use srf_ui::settings_window::spec::Id;
use srf_ui::settings_window::{WM_TEST_GET, WM_TEST_SAVE, WM_TEST_SET};

type Hwnd = *mut c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, l: isize) -> i32;
    fn GetWindowThreadProcessId(h: Hwnd, pid: *mut u32) -> u32;
    fn IsWindowVisible(h: Hwnd) -> i32;
    fn GetWindowTextW(h: Hwnd, buf: *mut u16, n: i32) -> i32;
    fn SendMessageW(h: Hwnd, msg: u32, w: usize, l: isize) -> isize;
}

unsafe extern "system" fn collect(h: Hwnd, l: isize) -> i32 {
    let found = unsafe { &mut *(l as *mut Option<Hwnd>) };
    if found.is_some() {
        return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    if pid != std::process::id() || unsafe { IsWindowVisible(h) } == 0 {
        return 1;
    }
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), 256) };
    let title = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
    if title.starts_with("DLZ-SRF") {
        *found = Some(h);
    }
    1
}

fn main() {
    let cfg_path = srf_config::Settings::default_path();
    let backup = std::fs::read_to_string(&cfg_path).ok();

    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(900));
        let mut found: Option<Hwnd> = None;
        unsafe { EnumWindows(collect, (&mut found as *mut Option<Hwnd>) as isize) };
        let Some(hwnd) = found else {
            println!("失败：没找到设置窗");
            std::process::exit(1);
        };

        let mut ok = true;
        let mut check = |cond: bool, name: &str| {
            println!("{} {}", if cond { "OK  " } else { "FAIL" }, name);
            if !cond {
                ok = false;
            }
        };

        unsafe {
            let get = |id: Id| SendMessageW(hwnd, WM_TEST_GET, id.index(), 0);
            let set = |id: Id, value: isize| SendMessageW(hwnd, WM_TEST_SET, id.index(), value);

            // 打开时读到的就是配置文件里的值（本机默认：9 个候选、中文标点开、托盘开）
            let defaults = srf_config::Settings::default();
            check(
                get(Id::PageSize) == defaults.engine.page_size as isize,
                "打开时读到的每页候选数等于配置值",
            );
            check(
                get(Id::TrayIcon) == defaults.app.tray_icon as isize,
                "打开时读到的托盘开关等于配置值",
            );
            check(
                get(Id::Punct) == defaults.engine.chinese_punct as isize,
                "打开时读到的中文标点等于配置值",
            );

            // 改四个不同类型：整数、开关、滑块、另一个开关
            set(Id::PageSize, 7);
            set(Id::Punct, 0);
            set(Id::Opacity, 55);
            set(Id::TrayIcon, 0);
            check(get(Id::PageSize) == 7, "改完立即读回每页候选数");
            check(get(Id::Punct) == 0, "改完立即读回中文标点");
            check(get(Id::Opacity) == 55, "改完立即读回不透明度");
            check(get(Id::TrayIcon) == 0, "改完立即读回托盘开关");
            // 候选窗外观新增的两项：外边框、候选分隔线
            set(Id::Border, 0);
            set(Id::Separator, 0);
            check(get(Id::Border) == 0, "改完立即读回外边框开关");
            check(get(Id::Separator) == 0, "改完立即读回候选分隔线开关");
            SendMessageW(hwnd, WM_TEST_SAVE, 0, 0);
        }

        // 保存是同步写文件，这里不用等
        std::thread::sleep(std::time::Duration::from_millis(200));
        let text = std::fs::read_to_string(&cfg_path).unwrap_or_default();
        check(text.contains("page_size = 7"), "每页候选数写进 config.toml");
        check(
            text.contains("chinese_punct = false"),
            "中文标点关闭写进 config.toml",
        );
        check(
            text.contains("tray_icon = false"),
            "托盘图标关闭写进配置文件",
        );
        check(text.contains("opacity = 0.55"), "不透明度写进配置文件");
        check(text.contains("border = false"), "外边框关闭写进配置文件");
        check(
            text.contains("separator = false"),
            "候选分隔线关闭写进配置文件",
        );

        match toml::from_str::<srf_config::Settings>(&text) {
            Ok(s) => {
                check(s.engine.page_size == 7, "反序列化后 page_size == 7");
                check(!s.engine.chinese_punct, "反序列化后 chinese_punct == false");
                check(!s.app.tray_icon, "反序列化后 tray_icon == false");
                check(!s.appearance.border, "反序列化后 border == false");
                check(!s.appearance.separator, "反序列化后 separator == false");
                check(
                    (s.appearance.opacity - 0.55).abs() < 1e-6,
                    "反序列化后 opacity == 0.55",
                );
            }
            Err(err) => {
                check(false, "读回来能反序列化");
                println!("解析错误：{err}");
            }
        }

        if let Some(b) = backup {
            let _ = std::fs::write(&cfg_path, b);
            println!("已还原原配置");
        }

        println!("{}", if ok { "全部通过" } else { "有失败项" });
        // 窗口还挂着，直接退，别等
        std::process::exit(if ok { 0 } else { 1 });
    });

    let _ = srf_ui::settings_window::show();
    std::thread::sleep(std::time::Duration::from_millis(3000));
}
