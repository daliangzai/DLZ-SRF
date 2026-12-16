//! 把 `assets/icon.ico` 嵌进 `DLZ-SRF.exe` 与 `srf-setup.exe` 的资源里。
//!
//! 安装向导的标题栏、任务栏和资源管理器里显示的图标来自 exe 资源；不发图标资源时
//! 系统会给一个通用的默认程序图标。和 `srf-tip` 的 build.rs 用同一枚图标。

use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC") {
        let p = PathBuf::from(rc);
        if p.is_file() {
            return Some(p);
        }
    }
    let kits = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&kits)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for v in versions {
        for sub in ["x64", "x86"] {
            let rc = v.join(sub).join("rc.exe");
            if rc.is_file() {
                return Some(rc);
            }
        }
    }
    None
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_path_buf();
    let assets = root.join("assets");
    let ico = assets.join("icon.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=找不到 rc.exe，DLZ-SRF.exe / srf-setup.exe 不嵌图标资源");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out.join("srf-cli-icon.res");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(format!("/I{}", assets.display()))
        .arg("icon.rc")
        .current_dir(&assets)
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", res.display());
        }
        Ok(s) => println!("cargo:warning=rc.exe 失败：{s}，exe 不嵌图标资源"),
        Err(e) => println!("cargo:warning=调用 rc.exe 失败：{e}，exe 不嵌图标资源"),
    }
}
