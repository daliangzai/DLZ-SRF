//! 装好之后的自检：系统能不能按注册表把 TIP 创建出来。
//!
//! 和 `load.rs` 的区别：那边直接调 `DllGetClassObject`，这边走 `CoCreateInstance`，
//! 也就是系统真正用的路径——它要求 `HKCU\Software\Classes\CLSID\{...}\InprocServer32`
//! 存在且指向本 DLL。两个文件互补，一个管 DLL 内部，一个管安装环节。
//!
//! 没装（注册表里没有）时跳过，所以干净机器上 `cargo test` 仍然通过。

#![cfg(windows)]

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
};
use windows::Win32::UI::TextServices::ITfTextInputProcessorEx;
use windows::core::{GUID, Interface, PCWSTR};

const CLSID_SRF: GUID = GUID::from_u128(0x2f7c2a10_5b6d_4e8f_9a21_7c3d5e6f8a90);

/// 注册表里有没有这个 CLSID 的 InprocServer32。
fn installed() -> bool {
    let path = srf_tip::clsid_key() + r"\InprocServer32";
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if r == ERROR_SUCCESS {
        let _ = unsafe { RegCloseKey(key) };
        return true;
    }
    assert!(r == ERROR_FILE_NOT_FOUND || r.0 == 2, "读注册表出错：{r:?}");
    false
}

#[test]
fn 系统能按注册表创建_tip() {
    if !installed() {
        eprintln!("跳过：没装（HKCU 里没有 CLSID 的 InprocServer32）");
        return;
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        assert!(hr.is_ok(), "CoInitializeEx 失败：{hr:?}");

        let created: windows::core::Result<ITfTextInputProcessorEx> =
            CoCreateInstance(&CLSID_SRF, None, CLSCTX_INPROC_SERVER);
        match created {
            Ok(service) => {
                assert_ne!(
                    Interface::as_raw(&service),
                    std::ptr::null_mut(),
                    "返回了空接口"
                );
            }
            Err(err) => panic!("已安装但 CoCreateInstance 失败：{err:?}"),
        }
        CoUninitialize();
    }
}
