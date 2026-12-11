//! 组字的显示样式：拼音下面画一条线，颜色跟主题走。
//!
//! TSF 不直接认"下划线"这种说法，它认一个显示属性 GUID。流程是：
//! 安装时把 GUID 注册进类别管理器（以后靠这个 GUID 找到我们实现的提供者），
//! 运行时再把 GUID 换成一个原子号，写进文档属性 `GUID_PROP_ATTRIBUTE`。
//!
//! 注册拿不到原子号时所有调用都退化成"不设属性"，组字照样能打，只是没下划线。

use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, E_INVALIDARG, E_POINTER};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl,
    ITfCategoryMgr, ITfDisplayAttributeInfo, ITfDisplayAttributeInfo_Impl,
    ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl, TF_ATTR_INPUT, TF_CT_COLORREF,
    TF_CT_NONE, TF_DA_COLOR, TF_DA_COLOR_0, TF_DA_LINESTYLE, TF_DISPLAYATTRIBUTE, TF_LS_SOLID,
};
use windows::core::{BOOL, BSTR, Error, GUID, Result, implement};

/// 组字属性的 GUID。安装时注册，运行时用它换原子号。
pub const GUID_ATTR: GUID = GUID::from_u128(0x5c8a2e71_3f9b_42d6_8a4c_1b7d9e0f2a63);

static ATOM: AtomicU32 = AtomicU32::new(0);
static INIT: Once = Once::new();

/// 类别管理器分配的属性原子号。拿不到返回 `None`。
pub fn attribute_atom() -> Option<u32> {
    INIT.call_once(|| {
        let atom = register_atom().unwrap_or(0);
        ATOM.store(atom, Ordering::Relaxed);
    });
    match ATOM.load(Ordering::Relaxed) {
        0 => None,
        a => Some(a),
    }
}

fn register_atom() -> Result<u32> {
    unsafe {
        let cat: ITfCategoryMgr =
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
        cat.RegisterGUID(&GUID_ATTR)
    }
}

/// 把 GUID 注册进类别管理器。安装时调用一次。
pub fn register_category() -> Result<()> {
    unsafe {
        let cat: ITfCategoryMgr =
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
        cat.RegisterCategory(
            &crate::CLSID_SRF,
            &windows::Win32::UI::TextServices::GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
            &GUID_ATTR,
        )?;
        let desc: Vec<u16> = "DLZ-SRF 输入串".encode_utf16().collect();
        let _ = cat.RegisterGUIDDescription(&crate::CLSID_SRF, &GUID_ATTR, &desc);
    }
    Ok(())
}

/// 卸载时把注册撤掉。
pub fn unregister_category() {
    unsafe {
        if let Ok(cat) =
            CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)
        {
            let _ = cat.UnregisterCategory(
                &crate::CLSID_SRF,
                &windows::Win32::UI::TextServices::GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
                &GUID_ATTR,
            );
            let _ = cat.UnregisterGUIDDescription(&crate::CLSID_SRF, &GUID_ATTR);
        }
    }
}

/// 显示属性提供者。TSF 通过类别管理器找到我们的 CLSID，再 CoCreate 这个接口。
#[implement(ITfDisplayAttributeProvider, Agile = false)]
pub struct DisplayProvider;

impl ITfDisplayAttributeProvider_Impl for DisplayProvider_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(DisplayEnum { index: 0 }.into())
    }

    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        if guid.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        if unsafe { *guid } != GUID_ATTR {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        Ok(DisplayInfo.into())
    }
}

/// 只有一个元素的枚举器。
#[implement(IEnumTfDisplayAttributeInfo, Agile = false)]
pub struct DisplayEnum {
    index: u32,
}

impl IEnumTfDisplayAttributeInfo_Impl for DisplayEnum_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        Ok(DisplayEnum { index: 0 }.into())
    }

    fn Next(
        &self,
        ulcount: u32,
        rginfo: *mut Option<ITfDisplayAttributeInfo>,
        pcfetched: *mut u32,
    ) -> Result<()> {
        let mut fetched = 0u32;
        if ulcount > 0 && self.index == 0 && !rginfo.is_null() {
            unsafe {
                *rginfo = Some(DisplayInfo.into());
            }
            fetched = 1;
        }
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = fetched;
            }
        }
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        Ok(())
    }

    fn Skip(&self, _ulcount: u32) -> Result<()> {
        Ok(())
    }
}

/// 属性本体：文字不变色，只加一条实线下划线。
#[implement(ITfDisplayAttributeInfo, Agile = false)]
pub struct DisplayInfo;

impl ITfDisplayAttributeInfo_Impl for DisplayInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(GUID_ATTR)
    }

    fn GetDescription(&self) -> Result<BSTR> {
        Ok(BSTR::from("DLZ-SRF 输入串"))
    }

    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        if pda.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let none = TF_DA_COLOR {
            r#type: TF_CT_NONE,
            Anonymous: TF_DA_COLOR_0 { nIndex: 0 },
        };
        let line = TF_DA_COLOR {
            r#type: TF_CT_COLORREF,
            Anonymous: TF_DA_COLOR_0 {
                cr: COLORREF(0x00FF_840A),
            },
        };
        unsafe {
            *pda = TF_DISPLAYATTRIBUTE {
                crText: none,
                crBk: none,
                lsStyle: TF_LS_SOLID,
                fBoldLine: BOOL(0),
                crLine: line,
                bAttr: TF_ATTR_INPUT,
            };
        }
        Ok(())
    }

    fn SetAttributeInfo(&self, _pda: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        Ok(())
    }
}

/// 让 `TF_DA_LINESTYLE` 参与类型推导（部分 SDK 版本里它是裸 i32 的别名）。
const _: TF_DA_LINESTYLE = TF_LS_SOLID;
