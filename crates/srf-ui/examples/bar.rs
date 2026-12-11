// 抓悬浮状态栏一张图，用于确认字形、配色与位置。
// 用法：bar.exe <输出.png> [zh|en] [full|half]
//
// 直接从桌面 DC 拷状态栏所在的一小块区域（连同周围 24 像素），
// 这样看到的是用户真正看到的合成结果，而不是窗口自己画的内容。
use std::ffi::c_void;

type Hwnd = *mut c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDPIAware() -> i32;
    fn GetDC(h: Hwnd) -> Hwnd;
    fn ReleaseDC(h: Hwnd, hdc: Hwnd) -> i32;
    fn GetWindowRect(h: Hwnd, r: *mut Rect) -> i32;
    fn SendMessageW(h: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
    fn PrintWindow(h: Hwnd, hdc: Hwnd, flags: u32) -> i32;
    fn GetSystemMetrics(i: i32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: Hwnd) -> Hwnd;
    fn CreateCompatibleBitmap(hdc: Hwnd, w: i32, h: i32) -> Hwnd;
    fn SelectObject(hdc: Hwnd, obj: Hwnd) -> Hwnd;
    fn DeleteObject(obj: Hwnd) -> i32;
    fn DeleteDC(hdc: Hwnd) -> i32;
    fn BitBlt(
        dst: Hwnd,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: Hwnd,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> i32;
    fn GetDIBits(
        hdc: Hwnd,
        bmp: Hwnd,
        start: u32,
        lines: u32,
        bits: *mut c_void,
        bi: *mut BitmapInfo,
        usage: u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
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
    x_ppm: i32,
    y_ppm: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
#[derive(Default)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 3],
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "status-bar.png".into());
    // `click` 作为第三参数：不截图，改成一格一格点一遍，验证命中判定
    let click = std::env::args().any(|a| a == "click");
    let chinese = std::env::args().nth(2).as_deref() != Some("en");
    let full = std::env::args().nth(3).as_deref() == Some("full");

    unsafe { SetProcessDPIAware() };

    if click {
        check_clicks();
        return;
    }

    let appearance = srf_config::Appearance::default();
    let mut bar = match srf_ui::StatusBar::new() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("建窗失败 {e}");
            std::process::exit(1);
        }
    };
    bar.update(chinese, full, &appearance);
    bar.show();

    // 等一帧合成。状态栏是 topmost，桌面 DC 拷下来就是最终外观。
    std::thread::sleep(std::time::Duration::from_millis(500));

    let mut rc = Rect::default();
    unsafe { GetWindowRect(bar.hwnd().0, &mut rc) };
    let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    println!(
        "屏幕 {sw}x{sh}，状态栏窗口 ({},{})-({},{})",
        rc.l, rc.t, rc.r, rc.b
    );
    let margin = 24;
    let (x, y) = (rc.l - margin, rc.t - margin);
    let (w, h) = (rc.r - rc.l + margin * 2, rc.b - rc.t + margin * 2);

    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(dc, bmp);
        if BitBlt(dc, 0, 0, w, h, screen, x, y, 0x00CC_0020) == 0 {
            eprintln!("BitBlt 失败");
            std::process::exit(1);
        }
        let mut bi = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: w,
                height: -h,
                planes: 1,
                bit_count: 32,
                ..Default::default()
            },
            ..Default::default()
        };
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
        save_png(&out, w as u32, h as u32, &pixels);

        // 同一窗口再用 PrintWindow 直接渲染一份：桌面合成拷不到内容时用它对照
        let (bw, bh) = (rc.r - rc.l, rc.b - rc.t);
        let bmp2 = CreateCompatibleBitmap(screen, bw, bh);
        SelectObject(dc, bmp2);
        PrintWindow(bar.hwnd().0, dc, 2);
        let mut bi2 = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: bw,
                height: -bh,
                planes: 1,
                bit_count: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px2 = vec![0u8; (bw * bh * 4) as usize];
        GetDIBits(
            dc,
            bmp2,
            0,
            bh as u32,
            px2.as_mut_ptr() as *mut c_void,
            &mut bi2,
            0,
        );
        save_png(&format!("{out}.print.png"), bw as u32, bh as u32, &px2);
        let _ = DeleteObject(bmp2);

        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    println!("已保存 {out}");
    bar.hide();
}

/// 一格一格点一遍，验证点左边是「中/英」、点右边是「全/半」。
///
/// 命中判定只靠鼠标 x 与两格矩形的关系，这里用 `SendMessageW` 送真实的
/// `WM_LBUTTONUP`（lparam 的低 16 位就是 x），所以测的是真正跑的那段代码。
fn check_clicks() {
    use std::sync::Mutex;
    use std::sync::OnceLock;

    static HITS: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
    let _ = HITS.get_or_init(|| Mutex::new(Vec::new()));

    srf_ui::set_toggle_handler(Some(|cell| {
        // 回调是 `fn` 指针，不能捕获局部变量，所以走静态槽
        if let Ok(mut v) = HITS.get().unwrap().lock() {
            v.push(cell);
        }
    }));

    let mut bar = match srf_ui::StatusBar::new() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("建窗失败 {e}");
            std::process::exit(1);
        }
    };
    bar.update(true, false, &srf_config::Appearance::default());
    bar.show();
    std::thread::sleep(std::time::Duration::from_millis(200));

    let mut rc = Rect::default();
    unsafe { GetWindowRect(bar.hwnd().0, &mut rc) };
    let width = rc.r - rc.l;
    println!("窗口宽 {width}");

    // 四个位置：两端、以及中线两侧各一处。窗口按字体实际宽度算，
    // 所以用百分比取样，不假设具体像素
    for (name, x, want) in [
        ("最左", 2, 0u32),
        ("左格", width * 3 / 10, 0),
        ("右格", width * 7 / 10, 1),
        ("最右", width - 2, 1),
    ] {
        unsafe { SendMessageW(bar.hwnd().0, 0x0202, 0, x as isize) };
        let got = HITS
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|v| v.last().copied());
        let ok = got == Some(want);
        println!(
            "{name} x={x} → 收到 {got:?}，期望 {want} {}",
            if ok { "OK" } else { "不合格" }
        );
        if !ok {
            std::process::exit(1);
        }
    }
    bar.hide();
    println!("点的命中判定通过");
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
    let mut a = 1u32;
    let mut b = 0u32;
    for &v in raw {
        a = (a + v as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}
