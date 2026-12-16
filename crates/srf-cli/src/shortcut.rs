//! 桌面与开始菜单快捷方式。
//!
//! 安装目录里有一份可以直接双击的启动器 `DLZ-SRF.exe`（无参数 = 起引擎与托盘），
//! 快捷方式指向它，图标用安装目录里的 `icon.ico`。写 `.lnk` 走 `IShellLinkW` +
//! `IPersistFile`，不依赖 PowerShell 或 WScript，安装向导在提权进程里也能用。

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath,
    ShellLink,
};
use windows::core::{HSTRING, Interface};

/// 快捷方式显示的名字。输入法在语言栏里也叫这个。
pub const SHORTCUT_NAME: &str = "DLZ-SRF 中文输入法.lnk";

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        // 已知文件夹按当前用户解析；OneDrive 把桌面重定向到别处时也跟着走。
        let raw = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0 as *const c_void));
        path
    }
}

/// `%USERPROFILE%\Desktop` 的真实位置。
pub fn desktop_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

/// 开始菜单里当前用户的「程序」目录。
pub fn start_menu_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

/// 建一个指向 `target` 的 `.lnk`。已存在就覆盖。
pub fn create(lnk: &Path, target: &Path, workdir: &Path, icon: &Path) -> Result<(), String> {
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    }
    unsafe {
        // 安装流程在控制台里跑，可能已经初始化过 COM；RPC_E_CHANGED_MODE 无所谓。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("创建快捷方式对象失败：{e}"))?;
        link.SetPath(&HSTRING::from(target))
            .map_err(|e| format!("设置快捷方式目标失败：{e}"))?;
        link.SetWorkingDirectory(&HSTRING::from(workdir))
            .map_err(|e| format!("设置快捷方式工作目录失败：{e}"))?;
        link.SetIconLocation(&HSTRING::from(icon), 0)
            .map_err(|e| format!("设置快捷方式图标失败：{e}"))?;
        link.SetDescription(&HSTRING::from("DLZ-SRF 中文输入法：启动引擎与托盘"))
            .map_err(|e| format!("设置快捷方式说明失败：{e}"))?;
        let file: IPersistFile = link.cast().map_err(|e| format!("保存快捷方式失败：{e}"))?;
        file.Save(&HSTRING::from(lnk), true)
            .map_err(|e| format!("写入 {} 失败：{e}", lnk.display()))?;
    }
    Ok(())
}

/// 桌面快捷方式。`desktop` 目录拿不到时返回 None（不视为失败）。
pub fn create_desktop(
    target: &Path,
    workdir: &Path,
    icon: &Path,
) -> Option<Result<PathBuf, String>> {
    let lnk = desktop_dir()?.join(SHORTCUT_NAME);
    Some(create(&lnk, target, workdir, icon).map(|()| lnk))
}

/// 开始菜单快捷方式。
pub fn create_start_menu(
    target: &Path,
    workdir: &Path,
    icon: &Path,
) -> Option<Result<PathBuf, String>> {
    let lnk = start_menu_dir()?.join(SHORTCUT_NAME);
    Some(create(&lnk, target, workdir, icon).map(|()| lnk))
}

/// 已存在的快捷方式路径，卸载时删。
pub fn existing() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in [desktop_dir(), start_menu_dir()].into_iter().flatten() {
        let lnk = dir.join(SHORTCUT_NAME);
        if lnk.is_file() {
            out.push(lnk);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::STGM_READ;

    /// 建出来的 `.lnk` 必须真的能读回目标路径：`IShellLinkW` 有几步容易漏
    /// （不调 `SetPath`、存盘时 `fremember` 传错），漏了在资源管理器里就是个双击没反应的图标。
    #[test]
    fn shortcut_roundtrips_target_path() {
        let dir = std::env::temp_dir().join(format!("dlz-srf-lnk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("DLZ-SRF.exe");
        let icon = dir.join("icon.ico");
        std::fs::write(&target, b"x").unwrap();
        std::fs::write(&icon, b"x").unwrap();
        let lnk = dir.join(SHORTCUT_NAME);

        create(&lnk, &target, &dir, &icon).expect("建快捷方式");
        assert!(lnk.is_file());

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).expect("创建 IShellLinkW");
            let file: IPersistFile = link.cast().expect("IPersistFile");
            file.Load(&HSTRING::from(lnk.as_path()), STGM_READ)
                .expect("读取 .lnk");
            let mut buf = [0u16; 520];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0)
                .expect("读目标路径");
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let got = String::from_utf16_lossy(&buf[..end]);
            // 8.3 短名与长名都算同一个位置：读回来的是长名，写进去的可能是短名。
            assert_eq!(
                std::fs::canonicalize(Path::new(&got)).expect("读回的目标路径存在"),
                std::fs::canonicalize(&target).expect("目标存在")
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
