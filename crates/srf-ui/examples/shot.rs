// 抓设置窗一张图，用于确认控件布局。
// 用 PrintWindow 拷到内存 DC，再用 GDI+ 存 PNG。
use std::ffi::c_void;

type Hwnd = *mut c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, l: isize) -> i32;
    fn GetWindowThreadProcessId(h: Hwnd, pid: *mut u32) -> u32;
    fn IsWindowVisible(h: Hwnd) -> i32;
    fn GetWindowRect(h: Hwnd, r: *mut Rect) -> i32;
    fn GetWindowTextW(h: Hwnd, buf: *mut u16, n: i32) -> i32;
    fn PrintWindow(h: Hwnd, hdc: *mut c_void, flags: u32) -> i32;
    fn GetDC(h: Hwnd) -> *mut c_void;
    fn ReleaseDC(h: Hwnd, hdc: *mut c_void) -> i32;
    fn SetProcessDPIAware() -> i32;
    fn SendMessageW(h: Hwnd, msg: u32, w: usize, l: isize) -> isize;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn CreateCompatibleBitmap(hdc: *mut c_void, w: i32, h: i32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn GetDIBits(
        hdc: *mut c_void,
        bmp: *mut c_void,
        start: u32,
        lines: u32,
        bits: *mut c_void,
        bi: *mut BitmapInfo,
        usage: u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

#[repr(C)]
#[derive(Default)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    xppm: i32,
    yppm: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
#[derive(Default)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 3],
}

struct Found {
    hwnd: Hwnd,
    title: String,
}

unsafe extern "system" fn collect(h: Hwnd, l: isize) -> i32 {
    let found = unsafe { &mut *(l as *mut Option<Found>) };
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
        *found = Some(Found { hwnd: h, title });
    }
    1
}

fn main() {
    // 直接把设置窗开在本进程里：srf-ui 的 show() 会阻塞到关闭，
    // 所以先起一个线程抓图，抓到就关窗。
    //
    // 参数 1 = 输出路径；环境变量 SRF_SHOT_PANE 指定第几页（0 起），
    // SRF_SHOT_DARK=1 时切到手动深色，方便同一个进程拍两套配色。
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "settings.png".into());
    let path = out.clone();
    let pane: usize = std::env::var("SRF_SHOT_PANE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let dark = std::env::var("SRF_SHOT_DARK").as_deref() == Ok("1");
    let scroll: i32 = std::env::var("SRF_SHOT_SCROLL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        unsafe { SetProcessDPIAware() };
        let mut found: Option<Found> = None;
        unsafe {
            EnumWindows(collect, (&mut found as *mut Option<Found>) as isize);
        }
        let Some(f) = found else {
            println!("没找到窗口");
            std::process::exit(1);
        };
        println!("窗口：{} 标题：{}", f.hwnd as usize, f.title);
        unsafe {
            use srf_ui::settings_window::spec::Id;
            use srf_ui::settings_window::{
                WM_TEST_HOVER, WM_TEST_PANE, WM_TEST_SEARCH, WM_TEST_SELECT, WM_TEST_SET,
            };
            SendMessageW(f.hwnd, WM_TEST_SET, Id::FollowTheme.index(), 0);
            SendMessageW(f.hwnd, WM_TEST_SET, Id::ManualTheme.index(), dark as isize);
            SendMessageW(f.hwnd, WM_TEST_PANE, pane, 0);
            if let Ok(query) = std::env::var("SRF_SHOT_QUERY") {
                // 字符串借用在这个块里活着，SendMessageW 是同步的
                let text: &str = &query;
                SendMessageW(f.hwnd, WM_TEST_SEARCH, 0, &text as *const &str as isize);
            }
            if scroll > 0 {
                // 滚轮：wparam 高 16 位是带符号的增量，一格是 120
                let delta = -scroll * 120;
                let wparam = ((delta as isize as usize) << 16) & 0xFFFF_0000;
                SendMessageW(f.hwnd, 0x020A, wparam, 0);
            }
            if let Ok(name) = std::env::var("SRF_SHOT_FONT") {
                // 按名字定位字体在列表里的下标；列表来自系统，位置不固定
                let settings =
                    srf_config::Settings::load_or_create(&srf_config::Settings::default_path())
                        .unwrap_or_default();
                let target = if std::env::var("SRF_SHOT_FONT_TARGET").as_deref() == Ok("ui") {
                    Id::UiFamily
                } else {
                    Id::FontFamily
                };
                let opts = if target == Id::UiFamily {
                    srf_ui::settings_window::spec::ui_font_options(&settings)
                } else {
                    srf_ui::settings_window::spec::candidate_font_options(&settings)
                };
                // 「跟随全局字体」用名字指定，方便截图核对首项的样子
                let index = opts
                    .iter()
                    .position(|o| *o == name)
                    .or_else(|| (name == "跟随全局字体").then_some(0));
                if let Some(index) = index {
                    SendMessageW(f.hwnd, WM_TEST_SET, target.index(), index as isize);
                } else {
                    println!("字体库里没有「{name}」");
                }
            }
            if std::env::var("SRF_SHOT_SELECT").is_ok() {
                // 展开「候选字体」下拉，好核对每一项是不是用它自己的字形画的。
                // 放在设值之后：展开时会把当前选中项滚进可视范围。
                SendMessageW(f.hwnd, WM_TEST_SELECT, Id::FontFamily.index(), 0);
                if let Ok(n) = std::env::var("SRF_SHOT_SELECT_SCROLL") {
                    // 列表展开时滚轮滚的是列表本身
                    let n: i32 = n.parse().unwrap_or(0);
                    for _ in 0..n {
                        let delta = -120;
                        let wparam = ((delta as isize as usize) << 16) & 0xFFFF_0000;
                        SendMessageW(f.hwnd, 0x020A, wparam, 0);
                    }
                }
            }
            if let Ok(spec) = std::env::var("SRF_SHOT_CHIP") {
                // `SRF_SHOT_CHIP=<Id 序号>,<已输入的内容>`：展开「＋ 添加规则」输入框。
                // 输入框宽度随内容变，行高跟着变，截图才能看出排版有没有被挤坏。
                let (n, text) = spec.split_once(',').unwrap_or((spec.as_str(), ""));
                let n: usize = n.trim().parse().unwrap_or(0);
                let text = text.to_string();
                SendMessageW(
                    f.hwnd,
                    srf_ui::settings_window::WM_TEST_CHIP,
                    n,
                    (&text as *const String) as isize,
                );
                println!("展开规则输入框：{n} 内容「{text}」");
            }
            if let Ok(spec) = std::env::var("SRF_SHOT_HOVER") {
                // 把悬停状态钉到某个命中区上：标题栏三个按钮的 hover 底色
                // 只有真的移动鼠标才会出现，截图核对时用这个代替人手。
                let (x, y) = spec.split_once(',').unwrap_or(("0", "0"));
                let (x, y): (usize, usize) =
                    (x.trim().parse().unwrap_or(0), y.trim().parse().unwrap_or(0));
                SendMessageW(f.hwnd, WM_TEST_HOVER, x, y as isize);
                println!("悬停在 {x},{y}");
            }
            if let Ok(spec) = std::env::var("SRF_SHOT_CLICK") {
                // 用真实鼠标消息点一下下拉列表里的第 N 项：验证「点选 → 值变化 → 收起」
                // 整条链路，而不只是命中区的数学对不对。
                let n: usize = spec.parse().unwrap_or(0);
                if srf_ui::settings_window::is_select_open(windows::Win32::Foundation::HWND(f.hwnd))
                {
                    if let Some(rect) = srf_ui::settings_window::debug_select_item(
                        windows::Win32::Foundation::HWND(f.hwnd),
                        n,
                    ) {
                        let x = (rect.left + rect.right) / 2;
                        let y = (rect.top + rect.bottom) / 2;
                        let lp = (((y as isize) & 0xFFFF) << 16) | (x as isize & 0xFFFF);
                        SendMessageW(f.hwnd, 0x0201, 1, lp); // WM_LBUTTONDOWN
                        SendMessageW(f.hwnd, 0x0202, 0, lp); // WM_LBUTTONUP
                        println!("点了第 {n} 项");
                    }
                }
            }
            if let Ok(spec) = std::env::var("SRF_SHOT_KEY") {
                // 往列表里发几次方向键：验证「上下键换选中项并滚进可视范围」
                let mut keys: Vec<u32> = spec
                    .split(',')
                    .filter_map(|k| match k.trim() {
                        "up" => Some(0x26),
                        "down" => Some(0x28),
                        "enter" => Some(0x0D),
                        "esc" => Some(0x1B),
                        _ => None,
                    })
                    .collect();
                keys.retain(|_| true);
                for key in keys {
                    SendMessageW(f.hwnd, 0x0100, key as usize, 0); // WM_KEYDOWN
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut rc = Rect::default();
        unsafe { GetWindowRect(f.hwnd, &mut rc) };
        let (w, h) = (rc.r - rc.l, rc.b - rc.t);
        println!("尺寸 {w}x{h}");
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(dc, bmp);
            PrintWindow(f.hwnd, dc, 2);
            let mut bi = BitmapInfo::default();
            bi.header.size = std::mem::size_of::<BitmapInfoHeader>() as u32;
            bi.header.width = w;
            bi.header.height = -h; // 负数 = 自上而下
            bi.header.planes = 1;
            bi.header.bit_count = 32;
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            GetDIBits(
                dc,
                bmp,
                0,
                h as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bi,
                0,
            );
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            save_png(&path, w as u32, h as u32, &pixels);
        }
        println!("已保存 {path}");
        std::process::exit(0);
    });
    let _ = srf_ui::settings_window::show();
    std::process::exit(0);
}

fn save_png(path: &str, w: u32, h: u32, bgra: &[u8]) {
    // 最小 PNG 编码：zlib 用 stored 块，避免引入第三方库
    let mut raw = Vec::with_capacity((w * h * 4 + h) as usize);
    for y in 0..h {
        raw.push(0);
        let row = &bgra[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
        for px in row.chunks(4) {
            raw.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
    }
    let zlib = deflate_stored(&raw);
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    let _ = std::fs::write(path, png);
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn deflate_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut pos = 0;
    while pos < raw.len() {
        let take = (raw.len() - pos).min(65535);
        let last = if pos + take >= raw.len() { 1 } else { 0 };
        out.push(last as u8);
        out.extend_from_slice(&(take as u16).to_le_bytes());
        out.extend_from_slice(&(!(take as u16)).to_le_bytes());
        out.extend_from_slice(&raw[pos..pos + take]);
        pos += take;
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}
