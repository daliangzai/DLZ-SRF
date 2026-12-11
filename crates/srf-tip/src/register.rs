//! 安装与卸载：写 COM 类、注册显示属性、把输入法挂到简体中文下。
//!
//! 调用方是 `regsvr32`（`srf install` 会以管理员身份调它）。写完以后语言栏里就能
//! 选到「DLZ-SRF 中文输入法」。类注册写在 HKCU，不需要提权也能被本用户加载；
//! 语言配置文件必须写 HKLM，所以整个注册过程要求管理员。

use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfCategoryMgr,
    ITfInputProcessorProfiles,
};
use windows::core::{GUID, PCWSTR, Result};

use crate::display;
use crate::{CLSID_SRF, GUID_PROFILE};

/// 简体中文的语言 ID。
const LANGID_ZH_CN: u16 = 0x0804;

/// 注册整个输入法。`dll` 是 TIP 自己的路径。
pub fn register(dll: &Path) -> Result<()> {
    let base = clsid_key();
    let inproc = format!("{base}\\InprocServer32");
    let dll_s = dll.to_string_lossy();
    write_string(HKEY_CURRENT_USER, &base, None, "DLZ-SRF 中文输入法")?;
    write_string(HKEY_CURRENT_USER, &inproc, None, &dll_s)?;
    write_string(
        HKEY_CURRENT_USER,
        &inproc,
        Some("ThreadingModel"),
        "Apartment",
    )?;

    unsafe {
        let category: ITfCategoryMgr = CoCreateInstance(
            &windows::Win32::UI::TextServices::CLSID_TF_CategoryMgr,
            None,
            CLSCTX_INPROC_SERVER,
        )?;
        // 告诉 TSF 这个 CLSID 是键盘输入法
        category.RegisterCategory(&CLSID_SRF, &GUID_TFCAT_TIP_KEYBOARD, &CLSID_SRF)?;
    }
    display::register_category()?;

    unsafe {
        let profiles: ITfInputProcessorProfiles =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        let desc: Vec<u16> = "DLZ-SRF 中文输入法".encode_utf16().collect();
        // 图标文件传空宽字符串而不是空切片：空切片的指针是悬垂的，长度虽然为 0，
        // 但实现方如果没先看长度就会读野指针
        let no_icon = [0u16];
        // 先删再加，重复安装不会留下多条
        let _ = profiles.RemoveLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE);
        profiles.AddLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, &desc, &no_icon, 0)?;
        profiles.EnableLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, true)?;
    }
    Ok(())
}

/// 撤掉注册。文件删除是 `srf uninstall` 的事，这里只还原系统状态。
pub fn unregister() -> Result<()> {
    unsafe {
        if let Ok(profiles) = CoCreateInstance::<_, ITfInputProcessorProfiles>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = profiles.RemoveLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE);
        }
        if let Ok(category) = CoCreateInstance::<_, ITfCategoryMgr>(
            &windows::Win32::UI::TextServices::CLSID_TF_CategoryMgr,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = category.UnregisterCategory(&CLSID_SRF, &GUID_TFCAT_TIP_KEYBOARD, &CLSID_SRF);
        }
        display::unregister_category();
    }
    let path = wide(&clsid_key());
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) };
    Ok(())
}

/// 本 DLL 的完整路径。安装时写进注册表的就是它。
pub fn module_path() -> Option<PathBuf> {
    unsafe {
        let mut module = windows::Win32::Foundation::HMODULE::default();
        let addr = module_path as *const () as *const u16;
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(addr),
            &mut module,
        )
        .ok()?;
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(Some(module), &mut buf) as usize;
        if n == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

/// CLSID 的字符串形式，命令行查注册表时用。
pub fn clsid_string() -> String {
    guid_string(&CLSID_SRF)
}

/// CLSID 在注册表里的键路径，带大括号。
///
/// `format!` 里的大括号要写成 `{{` `}}` 才是字面量；写成 `\{` 会被当成格式占位符的
/// 起始，结果里的大括号直接消失，注册表里就会多出一个没有括号的键。系统按
/// `CLSID\{...}` 查找，找不到就等于没注册。
pub fn clsid_key() -> String {
    format!(r"Software\Classes\CLSID\{{{}}}", clsid_string())
}

fn guid_string(g: &GUID) -> String {
    let u = g.to_u128();
    let d1 = (u >> 96) as u32;
    let d2 = (u >> 80) as u16;
    let d3 = (u >> 64) as u16;
    let b = |shift: u32| ((u >> shift) & 0xFF) as u8;
    format!(
        "{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b(56),
        b(48),
        b(40),
        b(32),
        b(24),
        b(16),
        b(8),
        b(0)
    )
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_key(root: HKEY, path: &str) -> io::Result<HKEY> {
    let path_w = wide(path);
    let mut key = HKEY::default();
    let r: WIN32_ERROR = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(path_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if r.0 != 0 {
        return Err(io::Error::from_raw_os_error(r.0 as i32));
    }
    Ok(key)
}

fn write_string(root: HKEY, path: &str, name: Option<&str>, value: &str) -> Result<()> {
    let key = create_key(root, path).map_err(|e| {
        windows::core::Error::from_hresult(windows::core::HRESULT(e.raw_os_error().unwrap_or(0)))
    })?;
    let value_w = wide(value);
    let name_w = name.map(wide);
    let n = match &name_w {
        Some(w) => PCWSTR(w.as_ptr()),
        None => PCWSTR::null(),
    };
    let data = bytemuck::cast_slice(&value_w);
    let r = unsafe { RegSetValueExW(key, n, None, REG_SZ, Some(data)) };
    let _ = unsafe { RegCloseKey(key) };
    if r.0 != 0 {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            r.0 as i32,
        )));
    }
    Ok(())
}
