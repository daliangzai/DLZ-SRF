//! 加载自检：COM 能不能真的把这个 DLL 里的文本服务创建出来。
//!
//! 这个测试不注册、不激活，直接调 `DllGetClassObject`，再走
//! `IClassFactory::CreateInstance` → `QueryInterface`。它验证的是 vtbl 布局、
//! `#[implement]` 生成的类型、以及类工厂对两个 IID（文本服务、显示属性）的分派。
//! 这些错一处，系统装上去就加载不了。

#![cfg(windows)]

use std::ffi::c_void;

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IClassFactory,
};
use windows::Win32::UI::TextServices::{
    ITfDisplayAttributeProvider, ITfTextInputProcessor, ITfTextInputProcessorEx, ITfThreadMgr,
};
use windows::core::{GUID, IUnknown, Interface};

const CLSID_SRF: GUID = GUID::from_u128(0x2f7c2a10_5b6d_4e8f_9a21_7c3d5e6f8a90);

fn with_com(body: impl FnOnce()) {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        assert!(hr.is_ok(), "CoInitializeEx 失败：{hr:?}");
        body();
        CoUninitialize();
    }
}

/// 走 DLL 自己的入口拿类工厂，等价于系统加载 DLL 后做的事。
fn factory() -> IClassFactory {
    unsafe {
        let mut ppv: *mut c_void = std::ptr::null_mut();
        let hr = srf_tip::DllGetClassObject(&CLSID_SRF, &IClassFactory::IID, &mut ppv);
        assert!(hr.is_ok(), "DllGetClassObject 失败：{hr:?}");
        assert!(!ppv.is_null(), "DllGetClassObject 没有返回接口");
        IUnknown::from_raw(ppv).cast().expect("不是类工厂")
    }
}

#[test]
fn 类工厂创建文本服务() {
    with_com(|| {
        let factory = factory();
        let unknown: IUnknown =
            unsafe { factory.CreateInstance::<_, IUnknown>(None) }.expect("创建文本服务失败");
        // 两个接口都要能被查询到（系统走 ActivateEx，旧系统走 Activate）
        let processor: ITfTextInputProcessorEx =
            unknown.cast().expect("没有 ITfTextInputProcessorEx");
        let _basic: ITfTextInputProcessor = unknown.cast().expect("没有 ITfTextInputProcessor");

        // 给个空线程管理器：必须干净地报错，不能崩（崩了就是带崩宿主进程）
        let r = unsafe { processor.ActivateEx(None::<&ITfThreadMgr>, 0, 0) };
        assert!(r.is_err(), "空线程管理器应该报错");

        // 没激活就卸载，也不能崩
        let r = unsafe { processor.Deactivate() };
        assert!(r.is_ok() || r.is_err());
    });
}

#[test]
fn 类工厂创建显示属性提供者() {
    with_com(|| {
        let factory = factory();
        let provider: ITfDisplayAttributeProvider =
            unsafe { factory.CreateInstance::<_, ITfDisplayAttributeProvider>(None) }
                .expect("创建显示属性提供者失败");
        // 枚举器里必须正好有一个属性
        let enum_info = unsafe { provider.EnumDisplayAttributeInfo() }.expect("枚举失败");
        let mut slot = [None];
        let mut fetched = 0u32;
        unsafe { enum_info.Next(&mut slot, &mut fetched) }.expect("Next 失败");
        assert_eq!(fetched, 1);
        let info = slot[0].take().expect("Next 应该返回一个属性");
        let guid = unsafe { info.GetGUID() }.expect("GetGUID 失败");
        assert_eq!(guid, srf_tip::GUID_ATTR);
    });
}

#[test]
fn 别的_clsid_报类不可用() {
    with_com(|| {
        let bogus = GUID::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
        let mut ppv: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { srf_tip::DllGetClassObject(&bogus, &IClassFactory::IID, &mut ppv) };
        assert!(hr.is_err());
    });
}

#[test]
fn 显示属性是实线下划线() {
    use windows::Win32::UI::TextServices::{TF_CT_COLORREF, TF_LS_SOLID};
    with_com(|| {
        let factory = factory();
        let provider: ITfDisplayAttributeProvider =
            unsafe { factory.CreateInstance::<_, ITfDisplayAttributeProvider>(None) }.unwrap();
        let info =
            unsafe { provider.GetDisplayAttributeInfo(&srf_tip::GUID_ATTR) }.expect("取属性失败");
        let mut attr = Default::default();
        unsafe { info.GetAttributeInfo(&mut attr) }.expect("GetAttributeInfo 失败");
        assert_eq!(attr.lsStyle, TF_LS_SOLID);
        assert_eq!(attr.crLine.r#type, TF_CT_COLORREF);
    });
}

#[test]
fn 空指针被拒绝() {
    with_com(|| {
        let mut ppv: *mut c_void = std::ptr::null_mut();
        let hr = unsafe { srf_tip::DllGetClassObject(&CLSID_SRF, &IClassFactory::IID, &mut ppv) };
        assert!(hr.is_ok());
        // 已经拿到，显式释放
        if !ppv.is_null() {
            drop(unsafe { IUnknown::from_raw(ppv) });
        }
        // 空 ppv 必须报错而不是崩
        let hr = unsafe {
            srf_tip::DllGetClassObject(&CLSID_SRF, &IClassFactory::IID, std::ptr::null_mut())
        };
        assert!(hr.is_err());
    });
}
