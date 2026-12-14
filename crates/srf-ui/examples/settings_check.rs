// 设置窗的端到端自检：开窗 → 改控件值 → 发「保存」→ 读回 config.toml。
//
// 手点一遍也能验，但每次改布局都想点一遍太慢。这个用例把「控件 → 结构 →
// 文件 → 反序列化」整条链路跑一遍，漏接一个字段就会在这里露出来。
//
// 保存成功后会弹一个 MessageBox 阻塞 UI 线程，所以检查放在发消息之后、
// 进程退出之前做，最后直接 ExitProcess 收场。
use std::ffi::c_void;

type Hwnd = *mut c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, l: isize) -> i32;
    fn GetWindowThreadProcessId(h: Hwnd, pid: *mut u32) -> u32;
    fn IsWindowVisible(h: Hwnd) -> i32;
    fn GetWindowTextW(h: Hwnd, buf: *mut u16, n: i32) -> i32;
    fn GetDlgItem(h: Hwnd, id: i32) -> Hwnd;
    fn SendMessageW(h: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn SetWindowTextW(h: Hwnd, text: *const u16) -> i32;
    fn PostMessageW(h: Hwnd, msg: u32, w: usize, l: isize) -> i32;
}

const WM_COMMAND: u32 = 0x0111;
const BM_SETCHECK: u32 = 0x00F1;
const BM_GETCHECK: u32 = 0x00F0;

const ID_SAVE: i32 = 1001;
const ID_PAGE_SIZE: i32 = 2001;
const ID_FUZZY: i32 = 2002;
const ID_PUNCT: i32 = 2005;
const ID_TRAY: i32 = 4004;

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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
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

        unsafe {
            let h = GetDlgItem(hwnd, ID_PAGE_SIZE);
            if h.is_null() {
                println!("失败：找不到候选数输入框");
                std::process::exit(1);
            }
            let text = wide("7");
            SetWindowTextW(h, text.as_ptr());

            SendMessageW(GetDlgItem(hwnd, ID_FUZZY), BM_SETCHECK, 0, 0);
            SendMessageW(GetDlgItem(hwnd, ID_PUNCT), BM_SETCHECK, 1, 0);
            // 托盘开关：默认必须是勾上的（= 显示图标），再取消看看能不能存进文件
            let tray_before = SendMessageW(GetDlgItem(hwnd, ID_TRAY), BM_GETCHECK, 0, 0);
            SendMessageW(GetDlgItem(hwnd, ID_TRAY), BM_SETCHECK, 0, 0);

            // 保存是同步的：文件在 MessageBox 弹出前就已写好
            PostMessageW(hwnd, WM_COMMAND, ID_SAVE as usize, 0);
            std::thread::sleep(std::time::Duration::from_millis(800));

            let text = std::fs::read_to_string(&cfg_path).unwrap_or_default();
            let mut ok = true;
            let mut check = |cond: bool, name: &str| {
                println!("{} {}", if cond { "OK  " } else { "FAIL" }, name);
                if !cond {
                    ok = false;
                }
            };
            check(text.contains("page_size = 7"), "每页候选数写进 config.toml");
            check(!text.contains("enable_fuzzy = true"), "模糊音已关闭");
            check(text.contains("chinese_punct = true"), "中文标点是开");
            check(
                text.contains("tray_icon = false"),
                "托盘图标开关写进 config.toml",
            );
            check(tray_before == 1, "托盘开关默认是勾上的");
            check(text.contains("[appearance]"), "外观段存在");
            check(!text.is_empty(), "配置文件非空");

            match toml::from_str::<srf_config::Settings>(&text) {
                Ok(s) => {
                    check(s.engine.page_size == 7, "反序列化后 page_size == 7");
                    check(!s.engine.enable_fuzzy, "反序列化后 enable_fuzzy == false");
                    check(s.engine.chinese_punct, "反序列化后 chinese_punct == true");
                    check(!s.app.tray_icon, "反序列化后 tray_icon == false");
                    check(s.appearance.enable_blur, "反序列化后 enable_blur == true");
                    check(
                        s.appearance.font_family == "Microsoft YaHei UI",
                        "字体名保留",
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
            // MessageBox 还挂着，直接退，别等
            std::process::exit(if ok { 0 } else { 1 });
        }
    });

    let _ = srf_ui::settings_window::show();
    std::thread::sleep(std::time::Duration::from_millis(3000));
}
