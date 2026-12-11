//! 自动验证宿主：在自己进程里搭一个真正的 TSF 文本宿主（RichEdit），
//! 把按键直接交给 `ITfKeystrokeMgr`，不依赖前台窗口，也不需要人手动打字。
//!
//! 记事本验证的痛点是「抢不到前台」：在非交互式 shell 里 `SetForegroundWindow`
//! 被前台锁挡住，`SendInput` 的键全打给终端。这里换掉宿主——RichEdit 自带 TSF
//! 文本存储，应用（也就是本程序）按 TSF 的规矩在消息循环里调 `KeyDown`，
//! 被输入法吃掉就不再交给控件，否则补一条 WM_CHAR。整条链路和记事本里完全一样：
//! 同一个 TIP、同一套编辑会话、同一个引擎进程。
//!
//! 用法：`cargo run -p srf-tip --example host -- [拼音]`
//! 默认敲 `nihao` + 空格，最后打印控件里的文字。
//!
//! **当前状态：跑得通激活，但驱动不了按键。** RichEdit 只提供文本存储，不会自己
//! 建 TSF 文档管理器并设焦点——`ITfThreadMgr::GetFocus` 一直是空的，所以
//! `ITfKeystrokeMgr::KeyDown` 没有任何键事件接收器可路由，按键全部交还应用。
//! 要真跑起来，得应用侧自己 `CreateDocumentMgr` + `CreateContext`，把 RichEdit 的
//! 文本存储（`EM_GETOLEINTERFACE` → `ITextServices`）交给 TSF。留作骨架。

use std::ffi::c_void;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    KLF_SETFORPROCESS, LoadKeyboardLayoutW, MAPVK_VK_TO_VSC, MapVirtualKeyW, SetFocus,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, CLSID_TF_ThreadMgr, ITfInputProcessorProfileMgr,
    ITfKeystrokeMgr, ITfThreadMgr,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    RegisterClassW, SW_SHOW, ShowWindow, WM_CHAR, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{BOOL, GUID, Interface, Result, w};

const CLSID_SRF: GUID = GUID::from_u128(0x2f7c2a10_5b6d_4e8f_9a21_7c3d5e6f8a90);
const GUID_PROFILE: GUID = GUID::from_u128(0x9d4e1b62_7c3a_4f58_b0d1_2e6a9c7b4f35);
const LANGID_ZH_CN: u16 = 0x0804;

/// 拿本线程的 TSF 管理器。
///
/// 必须走 `msctf!TF_CreateThreadMgr`：`CoCreateInstance(CLSID_TF_ThreadMgr)` 会
/// 造出一个**独立**的管理器，和 RichEdit 自己用的那个互不相干——焦点、键事件
/// 接收器都不在同一个世界里，`KeyDown` 自然谁都调不到。试过，表现为
/// `GetFocus` 返回空、按键全部「交还应用」。
unsafe fn thread_mgr() -> Result<ITfThreadMgr> {
    use windows::core::{Error, HRESULT, PCSTR, Type};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let lib = unsafe { LoadLibraryW(w!("msctf.dll")) }?;
    let proc = unsafe { GetProcAddress(lib, PCSTR(c"TF_CreateThreadMgr".as_ptr() as *const u8)) }
        .ok_or_else(Error::from_thread)?;
    let create: unsafe extern "system" fn(*mut *mut c_void) -> i32 =
        unsafe { std::mem::transmute(proc) };
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { create(&mut raw) };
    if hr < 0 {
        return Err(Error::from_hresult(HRESULT(hr)));
    }
    unsafe { Type::from_abi(raw) }
}

unsafe extern "system" fn frame_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 抽消息队列，直到 `ms` 毫秒过去。
unsafe fn pump(ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let mut msg = MSG::default();
    while std::time::Instant::now() < deadline {
        loop {
            let more = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
            if !more.as_bool() {
                break;
            }
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
}

/// 调一次 `ITfKeystrokeMgr::KeyDown` / `KeyUp`。
unsafe fn key_raw(keystroke: &ITfKeystrokeMgr, _client_id: u32, vk: u16, down: bool) -> bool {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as i32;
    let lparam = if down {
        (scan << 16) as isize
    } else {
        ((scan << 16) | 1 | (1 << 30) | (1u32 << 31) as i32) as isize
    };
    let r = if down {
        unsafe { keystroke.KeyDown(WPARAM(vk as usize), LPARAM(lparam)) }
    } else {
        unsafe { keystroke.KeyUp(WPARAM(vk as usize), LPARAM(lparam)) }
    };
    match r {
        Ok(eaten) => eaten.as_bool(),
        Err(e) => {
            println!("  KeyDown/Up 失败 {e:?}");
            false
        }
    }
}

/// 敲一个键：先问输入法，被吃掉就到此为止，否则补一条 WM_CHAR 交给控件。
unsafe fn tap(keystroke: &ITfKeystrokeMgr, client_id: u32, edit: HWND, vk: u16, ch: char) -> bool {
    let eaten = unsafe { key_raw(keystroke, client_id, vk, true) };
    if !eaten {
        unsafe {
            let _ = PostMessageW(
                Some(edit),
                WM_CHAR,
                WPARAM(ch as usize),
                LPARAM(1),
            );
        }
    }
    unsafe { pump(70) };
    let _ = unsafe { key_raw(keystroke, client_id, vk, false) };
    unsafe { pump(30) };
    eaten
}

fn text_of(edit: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(edit, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn main() -> Result<()> {
    let input = std::env::args().nth(1).unwrap_or_else(|| "nihao".into());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = LoadLibraryW(w!("msftedit.dll"));
        // 中文键盘布局：没有它，TSF 会按 0x0409 挑别的输入法
        let _ = LoadKeyboardLayoutW(w!("00000804"), KLF_SETFORPROCESS);

        let tm: ITfThreadMgr = thread_mgr()?;
        let client_id = tm.Activate()?;
        println!("线程管理器 client_id = {client_id}");
        let keystroke: ITfKeystrokeMgr = tm.cast()?;

        let profiles: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        // 1 = TF_PROFILETYPE_INPUTPROCESSOR
        match profiles.ActivateProfile(
            1,
            LANGID_ZH_CN,
            &CLSID_SRF,
            &GUID_PROFILE,
            Default::default(),
            0,
        ) {
            Ok(()) => println!("ActivateProfile → 成功"),
            Err(e) => println!("ActivateProfile → 失败 {e:?}"),
        }

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("DLZSRF.HostFrame");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(frame_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let frame = CreateWindowExW(
            Default::default(),
            class,
            w!("DLZ-SRF 验证宿主"),
            WS_OVERLAPPEDWINDOW,
            120,
            120,
            720,
            460,
            None,
            None,
            Some(instance),
            None,
        )?;
        let edit = CreateWindowExW(
            Default::default(),
            w!("RICHEDIT50W"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_VSCROLL,
            8,
            8,
            690,
            400,
            Some(frame),
            None,
            Some(instance),
            None,
        )?;
        let _ = ShowWindow(frame, SW_SHOW);
        pump(120);
        let focus = unsafe { SetFocus(Some(edit)) };
        println!("SetFocus → {focus:?}");
        // 焦点给 TSF 一点时间建文档、激活 TIP
        pump(600);

        // RichEdit 自己会建文档管理器并设焦点，但那个焦点属于它自己的 TSF 客户端。
        // 我们要用**本线程的**客户端发按键，就得把这个文档重新认到本客户端名下，
        // 否则 `KeyDown` 找不到可路由的键事件接收器（表现是：谁都不吃键）。
        match tm.GetFocus() {
            Ok(doc) => {
                println!("焦点文档管理器 → 拿到");
                let _ = tm.SetFocus(&doc);
                let _ = tm.AssociateFocus(edit, &doc);
                pump(400);
            }
            Err(e) => println!("GetFocus → 失败 {e:?}"),
        }

        for ch in input.chars() {
            let vk = match ch.to_ascii_uppercase() {
                'A'..='Z' => ch.to_ascii_uppercase() as u16,
                _ => continue,
            };
            let eaten = tap(&keystroke, client_id, edit, vk, ch);
            println!(
                "  {ch} → {}   控件=[{}]",
                if eaten { "TP 吃掉" } else { "交还应用" },
                text_of(edit)
            );
        }
        println!("组字中控件内容：[{}]", text_of(edit));
        let _ = tap(&keystroke, client_id, edit, 0x20, ' ');
        pump(200);
        println!("上屏后控件内容：[{}]", text_of(edit));

        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(frame);
        CoUninitialize();
    }
    Ok(())
}
