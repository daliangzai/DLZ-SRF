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
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "settings.png".into());
    let path = out.clone();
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
