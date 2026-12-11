//! 诊断：系统到底认不认这个语言配置文件。
//!
//! 把「注册表里有条目」和「系统认为它可用」分开看。`Enable` 值缺失、或者
//! 配置文件没进类别，都会让 Win+Space 列表里出现条目但切不过去。
//!
//! 用法：`cargo run -p srf-tip --example profile`（需要已安装）

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, ITfInputProcessorProfiles,
};
use windows::core::GUID;

const CLSID_SRF: GUID = GUID::from_u128(0x2f7c2a10_5b6d_4e8f_9a21_7c3d5e6f8a90);
const GUID_PROFILE: GUID = GUID::from_u128(0x9d4e1b62_7c3a_4f58_b0d1_2e6a9c7b4f35);
const LANGID_ZH_CN: u16 = 0x0804;

fn main() {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        println!("CoInitializeEx → {hr:?}");

        let profiles: ITfInputProcessorProfiles =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)
                .expect("拿不到 ITfInputProcessorProfiles");

        match profiles.GetLanguageProfileDescription(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE) {
            Ok(desc) => println!("描述           → {desc}"),
            Err(e) => println!("描述           → 失败 {e:?}"),
        }
        match profiles.IsEnabledLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE) {
            Ok(on) => println!("IsEnabled      → {}", on.as_bool()),
            Err(e) => println!("IsEnabled      → 失败 {e:?}"),
        }
        match profiles.GetCurrentLanguage() {
            Ok(lang) => println!("当前语言       → 0x{lang:04X}"),
            Err(e) => println!("当前语言       → 失败 {e:?}"),
        }

        // 枚举这个语言下系统认识的全部配置文件
        match profiles.EnumLanguageProfiles(LANGID_ZH_CN) {
            Ok(mut e) => {
                println!("已注册配置文件：");
                loop {
                    let mut buf = [Default::default(); 8];
                    let mut fetched = 0u32;
                    if e.Next(&mut buf, &mut fetched).is_err() || fetched == 0 {
                        break;
                    }
                    for p in buf.iter().take(fetched as usize) {
                        let mark = if p.clsid == CLSID_SRF {
                            " <== 本输入法"
                        } else {
                            ""
                        };
                        println!(
                            "    profile={:?} clsid={:?} lang=0x{:04X} active={}{}",
                            p.guidProfile,
                            p.clsid,
                            p.langid,
                            p.fActive.as_bool(),
                            mark
                        );
                    }
                }
            }
            Err(e) => println!("枚举失败：{e:?}"),
        }

        // 真正做一次切换，也就是 Win+Space 干的事
        let mgr: ITfInputProcessorProfileMgr =
            match CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) {
                Ok(m) => m,
                Err(e) => {
                    println!("拿不到 ITfInputProcessorProfileMgr：{e:?}");
                    CoUninitialize();
                    return;
                }
            };
        // TF_PROFILETYPE_INPUTPROCESSOR = 1
        match mgr.ActivateProfile(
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

        CoUninitialize();
    }
}
