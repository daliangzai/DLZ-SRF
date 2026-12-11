// 面板自检：建面板、喂几个按键、把窗口画到 PNG。
// 用法：panel_shot.exe <输出.png> [按键串]
//
// 按键通过 `SendMessageW(WM_KEYDOWN)` 直接送进窗口过程，不依赖前台焦点，
// 所以在非交互式会话里也能跑。默认键串是 `nihao`。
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
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: Hwnd) -> Hwnd;
    fn CreateCompatibleBitmap(hdc: Hwnd, w: i32, h: i32) -> Hwnd;
    fn SelectObject(hdc: Hwnd, obj: Hwnd) -> Hwnd;
    fn DeleteObject(obj: Hwnd) -> i32;
    fn DeleteDC(hdc: Hwnd) -> i32;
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
        .unwrap_or_else(|| "panel.png".into());
    let keys = std::env::args().nth(2).unwrap_or_else(|| "nihao".into());

    unsafe { SetProcessDPIAware() };

    // 和正式面板一样挂上关窗回调：回车时把文字写进剪贴板，
    // 这样自检能连「复制成功」一起验
    srf_ui::panel::set_close_handler(Some(|text: &str| {
        if text.is_empty() {
            println!("关窗：取消");
            return;
        }
        let ok = srf_ui::copy_to_clipboard(text);
        println!(
            "关窗：{} 字 → 剪贴板 {}",
            text.chars().count(),
            if ok { "成功" } else { "失败" }
        );
    }));

    let dir = std::env::var("LOCALAPPDATA")
        .map(|p| std::path::PathBuf::from(p).join("DLZ-SRF"))
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let engine = srf_client::EngineHandle::new(dir);
    // 等引擎把词库读完，否则打出来的候选是空的
    engine.ensure();
    for _ in 0..60 {
        if engine.connected() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    let mut panel = match srf_ui::PastePanel::new(engine, 9) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("建面板失败 {e}");
            std::process::exit(1);
        }
    };
    panel.open(&srf_config::Appearance::default(), 9);

    // 键串约定：普通字母直接打，`@` 当空格上屏首选，`!` 当回车（复制并关窗），
    // `<` / `>` 当左右方向键（挪组字区里的插入点），
    // 其余标点按 Windows 虚拟键码送（这样 `'`、`` ` ``、`,` 走的是真正的 OEM 键）
    for ch in keys.chars() {
        let msg = match ch {
            '@' => 0x20usize,
            '!' => 0x0D,
            '<' => 0x25,
            '>' => 0x27,
            c => vk_of(c) as usize,
        };
        unsafe { SendMessageW(panel.hwnd().0, 0x0100, msg, 0) };
        std::thread::sleep(std::time::Duration::from_millis(150));
        if ch == '!' {
            return;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));

    let mut rc = Rect::default();
    unsafe { GetWindowRect(panel.hwnd().0, &mut rc) };
    let (w, h) = (rc.r - rc.l, rc.b - rc.t);
    println!("面板窗口 ({},{})-({},{})  {w}x{h}", rc.l, rc.t, rc.r, rc.b);

    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        SelectObject(dc, bmp);
        PrintWindow(panel.hwnd().0, dc, 2);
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
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    println!("已保存 {out}");
    panel.close();
}

/// 字符 → Windows 虚拟键码。只有 OEM 那一排需要查表，字母数字直接用大写码。
fn vk_of(c: char) -> u32 {
    match c {
        '`' => 0xC0,
        '-' => 0xBD,
        '=' => 0xBB,
        '[' => 0xDB,
        ']' => 0xDD,
        '\\' => 0xDC,
        ';' => 0xBA,
        '\'' => 0xDE,
        ',' => 0xBC,
        '.' => 0xBE,
        '/' => 0xBF,
        c => c.to_ascii_uppercase() as u32,
    }
}

fn save_png(path: &str, w: u32, h: u32, bgra: &[u8]) {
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
