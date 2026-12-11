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
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfCategoryMgr,
    ITfInputProcessorProfileMgr, ITfInputProcessorProfiles,
};
use windows::core::{GUID, PCWSTR, Result};

use crate::display;
use crate::log;
use crate::{CLSID_SRF, GUID_PROFILE};

/// 简体中文的语言 ID。
const LANGID_ZH_CN: u16 = 0x0804;

/// 注册整个输入法。`dll` 是 TIP 自己的路径。
pub fn register(dll: &Path) -> Result<()> {
    // CLSID 两处都写。HKCU 是「本用户能用」，HKLM 是「系统级注册」：打包应用
    // （Win11 记事本、商店应用）和提权进程看不到用户级的 CLSID，只写 HKCU 时
    // 它们会认为这个输入法不存在，切过去按键直通成英文字母。没有管理员权限时
    // HKLM 那一步会失败，退化成原来的 HKCU-only 行为。
    let mut last_error = None;
    let mut wrote_any = false;
    for (label, root) in [
        ("HKLM", windows::Win32::System::Registry::HKEY_LOCAL_MACHINE),
        ("HKCU", HKEY_CURRENT_USER),
    ] {
        match write_class_registration(root, dll) {
            Ok(()) => {
                wrote_any = true;
                log::log(format!("CLSID 已写入 {label}"));
            }
            Err(err) => {
                log::log(format!("CLSID 写入 {label} 失败：{:?}", err.code()));
                last_error = Some(err);
            }
        }
    }
    if !wrote_any {
        return Err(last_error.unwrap_or_else(|| {
            windows::core::Error::from_hresult(windows::core::HRESULT(
                windows::Win32::Foundation::E_FAIL.0,
            ))
        }));
    }

    unsafe {
        let category: ITfCategoryMgr = CoCreateInstance(
            &windows::Win32::UI::TextServices::CLSID_TF_CategoryMgr,
            None,
            CLSCTX_INPROC_SERVER,
        )?;
        // 类别是「这个 CLSID 能干什么」的声明。只注册 TIP_KEYBOARD 时，输入法在
        // 语言列表里看得见、却可能在部分宿主里不被当成可用的键盘输入法：
        // IMMERSIVESUPPORT 决定能不能用在商店/打包应用，UIELEMENTENABLED 决定
        // 能不能弹候选窗，IMMERSIVE/COMLESS/TSF3 决定沙箱进程里能不能加载。
        // 这份清单照抄 Weasel（开源 TSF 输入法）在用的集合。
        for catid in SUPPORT_CATEGORIES {
            category.RegisterCategory(&CLSID_SRF, catid, &CLSID_SRF)?;
        }
    }
    display::register_category()?;

    unsafe {
        // RegisterProfile 是比 AddLanguageProfile 更完整的入口：它一并写入
        // 描述、图标、默认启用标记，Win11 的输入法列表读的就是这些。
        let mgr: ITfInputProcessorProfileMgr =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        let desc: Vec<u16> = "DLZ-SRF 中文输入法".encode_utf16().collect();
        // 图标用自己的 DLL 路径：空图标在部分宿主里会让条目渲染失败
        let icon: Vec<u16> = dll.to_string_lossy().encode_utf16().collect();
        // 先撤再注册，重复安装不会留下多余条目
        let _ = mgr.UnregisterProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, 0);
        mgr.RegisterProfile(
            &CLSID_SRF,
            LANGID_ZH_CN,
            &GUID_PROFILE,
            &desc,
            &icon,
            0,
            Default::default(),
            0,
            true,
            0,
        )?;

        let profiles: ITfInputProcessorProfiles =
            CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
        // 这两步失败不能让整个注册中止：下一步 `enable_for_user` 才是决定
        // 「按键能不能进 TIP」的那一项，它缺了的表现是「能切过去、只出英文字母」。
        // 踩过：`regsvr32` 明明返回成功，HKCU 的 Enable 却没写，就是这里 `?` 提前返回了。
        if let Err(err) =
            profiles.EnableLanguageProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, true)
        {
            log::log(format!("EnableLanguageProfile 失败 {:?}", err.code()));
        }
        // 「默认启用」和「启用」是两件事：前者决定这个输入法是不是该语言的默认
        // 键盘，缺了它，Win+Space 能显示条目但激活时会回落到别的输入法
        if let Err(err) =
            profiles.EnableLanguageProfileByDefault(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, true)
        {
            log::log(format!(
                "EnableLanguageProfileByDefault 失败 {:?}",
                err.code()
            ));
        }
    }
    enable_for_user(dll)?;
    add_to_user_input_list(true);
    Ok(())
}

/// `CTF\TIP\<CLSID>`：TSF 找语言配置文件、能力类别和用户启用状态的地方。
fn tip_key() -> String {
    format!(r"Software\Microsoft\CTF\TIP\{}", clsid_string())
}

/// 把「当前用户启用了这个输入法」写进 HKCU。
///
/// 提权安装时 `ITfInputProcessorProfiles::EnableLanguageProfile` 只写 HKLM，
/// 而 TSF 判断某个配置文件对当前用户是否可用，读的是
/// `HKCU\Software\Microsoft\CTF\TIP\<CLSID>\LanguageProfile\<lang>\<profile>\Enable`。
/// 这一项缺失时表现很有迷惑性：输入法在语言列表里显示正常，Win+Space 也切得过去，
/// 但 TSF 不会实例化 TIP，按键原样落到应用里变成英文字母。
fn enable_for_user(dll: &Path) -> Result<()> {
    let key = format!(
        r"{}\LanguageProfile\0x{LANGID_ZH_CN:08X}\{{{}}}",
        tip_key(),
        guid_string(&GUID_PROFILE)
    );
    write_string(
        HKEY_CURRENT_USER,
        &key,
        Some("Description"),
        "DLZ-SRF 中文输入法",
    )?;
    write_string(
        HKEY_CURRENT_USER,
        &key,
        Some("IconFile"),
        &dll.to_string_lossy(),
    )?;
    write_dword(HKEY_CURRENT_USER, &key, "IconIndex", 0)?;
    write_dword(HKEY_CURRENT_USER, &key, "Enable", 1)?;
    Ok(())
}

/// 注册在 TSF 里的能力类别。参考 Weasel 的 `SupportCategories0`。
const SUPPORT_CATEGORIES: &[windows::core::GUID] = &[
    windows::Win32::UI::TextServices::GUID_TFCAT_CATEGORY_OF_TIP,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIP_KEYBOARD,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_SECUREMODE,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_COMLESS,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_WOW16,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    windows::Win32::UI::TextServices::GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
];

/// 写一个根键下的 CLSID 注册：默认值给个可读名，`InprocServer32` 指向 DLL。
fn write_class_registration(root: HKEY, dll: &Path) -> Result<()> {
    let base = clsid_key();
    let inproc = format!("{base}\\InprocServer32");
    write_string(root, &base, None, "DLZ-SRF 中文输入法")?;
    write_string(root, &inproc, None, &dll.to_string_lossy())?;
    write_string(root, &inproc, Some("ThreadingModel"), "Apartment")?;
    Ok(())
}

/// 撤掉注册。文件删除是 `srf uninstall` 的事，这里只还原系统状态。
pub fn unregister() -> Result<()> {
    unsafe {
        if let Ok(mgr) = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = mgr.UnregisterProfile(&CLSID_SRF, LANGID_ZH_CN, &GUID_PROFILE, 0);
        }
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
            for catid in SUPPORT_CATEGORIES {
                let _ = category.UnregisterCategory(&CLSID_SRF, catid, &CLSID_SRF);
            }
        }
        display::unregister_category();
    }
    let path = wide(&clsid_key());
    for root in [
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        HKEY_CURRENT_USER,
    ] {
        let _ = unsafe { RegDeleteTreeW(root, PCWSTR(path.as_ptr())) };
    }
    // HKCU 下的启用状态也一起撤掉，否则语言列表里还会留下一个切不动的条目
    let tip = wide(&tip_key());
    for root in [
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        HKEY_CURRENT_USER,
    ] {
        let _ = unsafe { RegDeleteTreeW(root, PCWSTR(tip.as_ptr())) };
    }
    add_to_user_input_list(false);
    Ok(())
}

/// 输入法在「当前用户的输入法清单」里的标识。
///
/// 形如 `0804:{2F7C2A10-...}{9D4E1B62-...}`：语言 ID 加 TIP 的 CLSID 加语言配置文件
/// 的 GUID。`User Profile` 注册表项、`InstallLayoutOrTip` 参数、设置里的输入法列表
/// 用的都是这同一个字符串。
fn profile_string() -> String {
    format!(
        "{LANGID_ZH_CN:04X}:{{{}}}{{{}}}",
        clsid_string(),
        guid_string(&GUID_PROFILE)
    )
}

/// 简体中文在 `User Profile` 下的语言标签。
const USER_PROFILE_LANG: &str = "zh-Hans-CN";

/// `SortOrder\AssemblyItem\<langid>\<TIP_KEYBOARD>` 下每个语言里输入法的排序槽。
/// Win+Space 与任务栏语言栏读的就是这一份顺序表。
fn sort_order_root() -> String {
    format!(
        r"Software\Microsoft\CTF\SortOrder\AssemblyItem\0x{LANGID_ZH_CN:08X}\{{{}}}",
        guid_string(&GUID_TFCAT_TIP_KEYBOARD)
    )
}

/// 把输入法加进（或移出）当前用户可切换的输入法清单。
///
/// 光调 `ITfInputProcessorProfiles::AddLanguageProfile` 不够。它只写 `CTF\TIP`，
/// 含义是「系统里注册了这么一个输入法」。用户实际能切换的那份清单在另外两处：
///
/// - `HKCU\Control Panel\International\User Profile\<语言标签>`：语言和输入法的
///   启用列表，设置里的「键盘」列表读它；
/// - `HKCU\Software\Microsoft\CTF\SortOrder\AssemblyItem\<langid>\<TIP_KEYBOARD>`：
///   每语言内输入法的顺序槽，Win+Space 与语言栏读它。
///
/// 只写第一处，表现正是「列表里看得到、点下去切不动」。两处都补齐才能真的切换过去。
fn add_to_user_input_list(enable: bool) {
    // 官方入口，顺手把 HKLM 的系统清单和输入法名称缓存一起更新
    let s = wide(&profile_string());
    let flags = if enable { 0 } else { ILOT_UNINSTALL };
    let via_api = install_layout_or_tip(&s, flags);
    crate::log::log(format!(
        "InstallLayoutOrTip({}, flags={flags}) -> {}",
        profile_string(),
        if via_api {
            "ok"
        } else {
            "失败，退回直接写注册表"
        }
    ));

    // 直接写清单做兜底：没有提权、或者 API 因为系统状态拒绝时，这一步仍然能生效
    let name = profile_string();
    for path in [
        format!(r"Control Panel\International\User Profile\{USER_PROFILE_LANG}"),
        format!(r"Control Panel\International\User Profile System Backup\{USER_PROFILE_LANG}"),
    ] {
        if enable {
            let r = write_dword(HKEY_CURRENT_USER, &path, &name, 1);
            if r.is_err() {
                crate::log::log(format!("写 {path}\\{name} 失败"));
            }
        } else {
            let _ = delete_value(HKEY_CURRENT_USER, &path, &name);
        }
    }

    if enable {
        write_sort_slot();
    } else {
        clear_sort_slot();
    }
}

/// 在顺序表里占一个槽，让 Win+Space 能轮到本输入法。
///
/// 槽位编号是 8 位十进制字符串（`00000000`、`00000001`……），从 0 往上找第一个空的。
/// 已经存在（重复安装）就原地不动。
fn write_sort_slot() {
    let root = sort_order_root();
    let clsid = format!("{{{}}}", clsid_string());
    let profile = format!("{{{}}}", guid_string(&GUID_PROFILE));
    for i in 0..64u32 {
        let slot = format!("{root}\\{i:08}");
        let existing = read_string(HKEY_CURRENT_USER, &slot, "CLSID");
        match existing {
            Some(found) if found.eq_ignore_ascii_case(&clsid) => {
                // 已经在表里，刷新一下 Profile 免得对不上
                let _ = write_string(HKEY_CURRENT_USER, &slot, Some("Profile"), &profile);
                return;
            }
            Some(_) => continue,
            None => {
                if write_string(HKEY_CURRENT_USER, &slot, Some("CLSID"), &clsid).is_err() {
                    crate::log::log(format!("写顺序槽 {slot} 失败"));
                    return;
                }
                let _ = write_string(HKEY_CURRENT_USER, &slot, Some("Profile"), &profile);
                let _ = write_dword(HKEY_CURRENT_USER, &slot, "KeyboardLayout", 0);
                crate::log::log(format!("顺序槽 {slot} 已登记"));
                return;
            }
        }
    }
}

/// 卸载时把自己的顺序槽删掉，别在别人的输入法列表里留空位。
fn clear_sort_slot() {
    let root = sort_order_root();
    let clsid = format!("{{{}}}", clsid_string());
    for i in 0..64u32 {
        let slot = format!("{root}\\{i:08}");
        if let Some(found) = read_string(HKEY_CURRENT_USER, &slot, "CLSID")
            && found.eq_ignore_ascii_case(&clsid)
        {
            delete_tree(HKEY_CURRENT_USER, &slot);
            return;
        }
    }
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

/// 写一个 DWORD 值。`User Profile` 里的启用标记就是 DWORD 1。
fn write_dword(root: HKEY, path: &str, name: &str, value: u32) -> Result<()> {
    let key = create_key(root, path).map_err(|e| {
        windows::core::Error::from_hresult(windows::core::HRESULT(e.raw_os_error().unwrap_or(0)))
    })?;
    let name_w = wide(name);
    let r = unsafe {
        RegSetValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            REG_DWORD,
            Some(&value.to_le_bytes()),
        )
    };
    let _ = unsafe { RegCloseKey(key) };
    if r.0 != 0 {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            r.0 as i32,
        )));
    }
    Ok(())
}

fn delete_value(root: HKEY, path: &str, name: &str) -> Result<()> {
    let key = create_key(root, path).map_err(|e| {
        windows::core::Error::from_hresult(windows::core::HRESULT(e.raw_os_error().unwrap_or(0)))
    })?;
    let name_w = wide(name);
    let r = unsafe { RegDeleteValueW(key, PCWSTR(name_w.as_ptr())) };
    let _ = unsafe { RegCloseKey(key) };
    // 值本来就不存在时返回 ERROR_FILE_NOT_FOUND，卸载时不用当错误
    let _ = r;
    Ok(())
}

fn delete_tree(root: HKEY, path: &str) {
    let path_w = wide(path);
    let _ = unsafe { RegDeleteTreeW(root, PCWSTR(path_w.as_ptr())) };
}

/// 读一个字符串值。键或值不存在时返回 `None`。
fn read_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    let path_w = wide(path);
    let mut key = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, PCWSTR(path_w.as_ptr()), None, KEY_READ, &mut key) };
    if r.0 != 0 {
        return None;
    }
    let name_w = wide(name);
    let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
    let mut size = 0u32;
    // 先问长度，再取内容：输入法名最长也就几十个字符，一次读够
    let r = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
    };
    if r.0 != 0 || size == 0 {
        let _ = unsafe { RegCloseKey(key) };
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let r = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    let _ = unsafe { RegCloseKey(key) };
    if r.0 != 0 {
        return None;
    }
    let units: Vec<u16> = bytemuck::cast_slice::<u8, u16>(&buf[..size as usize]).to_vec();
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// `InstallLayoutOrTip` 的 `ILOT_UNINSTALL`：把输入法从清单里撤掉。
const ILOT_UNINSTALL: u32 = 0x0000_0001;

/// `input.dll` 里的 `InstallLayoutOrTip`：把 `0804:{CLSID}{GUID}` 形式的输入法加进
/// 系统输入法清单。这是 Windows 自己的安装入口（设置里「添加输入法」走的就是它），
/// 比直接拼注册表多做了名称缓存与变更通知。
///
/// SDK 不带 `input.lib`，只能运行时取地址。返回 `false` 表示拿不到或调用失败。
fn install_layout_or_tip(psz: &[u16], flags: u32) -> bool {
    type FnInstall = unsafe extern "system" fn(*const u16, u32) -> i32;
    static PROC: std::sync::OnceLock<Option<FnInstall>> = std::sync::OnceLock::new();

    let proc = *PROC.get_or_init(|| unsafe {
        let name = wide("input.dll");
        let module =
            windows::Win32::System::LibraryLoader::LoadLibraryW(PCWSTR(name.as_ptr())).ok()?;
        let addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            module,
            windows::core::s!("InstallLayoutOrTip"),
        )?;
        // 签名与 input.h 一致：BOOL InstallLayoutOrTip(PCWSTR, DWORD)
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            FnInstall,
        >(addr))
    });
    match proc {
        Some(f) => unsafe { f(psz.as_ptr(), flags) != 0 },
        None => false,
    }
}
