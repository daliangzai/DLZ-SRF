//! 不创建控制台的启动入口。登录自启/快捷方式走这里，命令行工具仍使用 DLZ-SRF.exe。

#![windows_subsystem = "windows"]

use std::path::{Path, PathBuf};

fn main() {
    let Ok(me) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = me.parent() else { return };
    let exe = engine_exe(dir);
    if !exe.is_file() {
        return;
    }
    let mode = std::env::args().nth(1);
    match mode.as_deref() {
        Some("serve") => {
            srf_client::spawn_detached(&exe, &srf_client::engine_serve_args());
        }
        Some("tray") | Some("panel") => {
            srf_client::spawn_detached(&exe, mode.as_deref().unwrap());
        }
        None => {
            srf_client::spawn_detached(&exe, &srf_client::engine_serve_args());
            srf_client::spawn_detached(&exe, "tray");
        }
        _ => {}
    }
}

fn engine_exe(dir: &Path) -> PathBuf {
    // 安装根目录里的快捷方式与 bin 内的开机自启入口共用这一份程序。
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        dir.join("DLZ-SRF.exe")
    } else {
        // 根目录的启动器也叫 DLZ-SRF.exe，绝不能回退到自己，否则会无限拉起进程。
        dir.join("bin").join("DLZ-SRF.exe")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_engine_for_root_and_bin_launcher() {
        let root = Path::new(r"C:\DLZ-SRF");
        assert_eq!(
            engine_exe(&root.join("bin")),
            root.join("bin").join("DLZ-SRF.exe")
        );
        assert_eq!(engine_exe(&root), root.join("bin").join("DLZ-SRF.exe"));
    }
}
