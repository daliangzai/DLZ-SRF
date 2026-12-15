//! 把 `assets/icon.ico` 编进 TSF TIP DLL 的资源表。
//!
//! 系统语言栏和输入法列表里的图标由 TSF 从 DLL 的图标资源里按 `IconIndex` 取，
//! 只把 `IconFile` 指向 DLL 而没有资源，显示出来就是空白默认图。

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

    // 只给 MSVC 目标嵌资源；其他工具链没有 rc.exe 和 link.exe 这套约定
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=找不到 rc.exe，TIP DLL 不嵌图标资源");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res = out.join("srf-tip-icon.res");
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
        Ok(s) => println!("cargo:warning=rc.exe 失败（{s}），TIP DLL 不嵌图标资源"),
        Err(e) => println!("cargo:warning=启动 rc.exe 失败：{e}，TIP DLL 不嵌图标资源"),
    }
}
