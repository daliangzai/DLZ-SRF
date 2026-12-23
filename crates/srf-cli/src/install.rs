//! 安装、卸载、状态检查。
//!
//! 安装做四件事：把 `DLZ-SRF.exe`、TIP 的 DLL、词库复制到安装目录，
//! 再让 `regsvr32` 调 TIP 的 `DllRegisterServer` 写注册表，然后按用户选择建
//! 快捷方式、写登录自启。注册要管理员权限，没提权时用 `runas` 拉起一个提权的
//! regsvr32，然后轮询注册表确认结果。
//!
//! 先复制再注册：注册表里记的是安装目录里的 DLL，开发目录随时可以删。

use std::fs;
use std::io::{BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use srf_config::Settings;
use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{PCWSTR, w};

/// 主程序文件名。
///
/// 旧版本叫 `srf.exe`。改名后仍然要能认出旧文件：升级时它可能还被某个旧引擎
/// 或旧托盘进程占着，删不掉就下次再说。
pub const EXE_NAME: &str = "DLZ-SRF.exe";
/// 旧版主程序名，只用于清理。
const LEGACY_EXE_NAME: &str = "srf.exe";
/// 安装根目录里可直接双击的启动器。
pub const LAUNCHER_NAME: &str = "DLZ-SRF.exe";
/// 无控制台的启动器源文件；安装后放在 bin 内，并复制到安装根目录供双击使用。
pub const GUI_LAUNCHER_NAME: &str = "srf-launcher.exe";
/// 安装根目录里的图标，快捷方式用它。
pub const ICON_NAME: &str = "icon.ico";
/// 安装根目录里的卸载向导，也是「应用和功能」里的卸载入口。
pub const UNINSTALLER_NAME: &str = "Uninstall DLZ-SRF.exe";
/// 「应用和功能」注册表键名，Geek Uninstaller 之类按这个枚举。
const ARP_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DLZ-SRF";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 随 exe 一起发出去的图标文件，安装时写到安装目录。
const ICON_BYTES: &[u8] = include_bytes!("../../../assets/icon.ico");

/// 安装根目录：默认 `%LOCALAPPDATA%\DLZ-SRF`，安装时可选别的位置（记在指针里）。
/// 程序、配置、词库、用户数据与日志都相对它派生。
pub fn install_dir() -> PathBuf {
    Settings::root_dir()
}

/// 当前生效的 TIP DLL：注册表里指哪个就是哪个；还没注册过就取安装目录里最新的。
pub fn dll_path() -> PathBuf {
    if let Some(path) = registered_path() {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    newest_staged().unwrap_or_else(|| install_dir().join("bin").join("srf-tip.dll"))
}

/// 安装目录里最新的那个 TIP DLL。
fn newest_staged() -> Option<PathBuf> {
    let bin = install_dir().join("bin");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(bin).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_staged_dll(&name) {
            continue;
        }
        if let Ok(mtime) = entry.metadata().and_then(|m| m.modified())
            && best.as_ref().is_none_or(|(newest, _)| mtime > *newest)
        {
            best = Some((mtime, entry.path()));
        }
    }
    best.map(|(_, path)| path)
}

/// 复制的二进制文件名带内容指纹。
///
/// Windows 的加载器会一直占着已经映射的 DLL，覆盖同名文件会失败
/// （「另一个程序正在使用此文件」）。换个名字就能一边跑旧版一边装新版，
/// 每个宿主进程各自用自己加载时的那个映像，互不打断。
fn dll_fingerprint(bytes: &[u8]) -> u64 {
    // FNV-1a：够短、稳定、不需要额外依赖
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 上一版按「时分」命名的 DLL，一起清掉。
fn is_staged_dll(name: &str) -> bool {
    name.starts_with("srf-tip") && name.ends_with(".dll")
}

/// 只保留 `keep` 个最新的 DLL，被进程占用的删不掉就跳过。
fn prune_old_dlls(bin: &Path, current: &Path) {
    let Ok(entries) = fs::read_dir(bin) else {
        return;
    };
    let mut old: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            is_staged_dll(&name) && e.path() != current
        })
        .filter_map(|e| {
            let mtime = e.metadata().ok()?.modified().ok()?;
            Some((mtime, e.path()))
        })
        .collect();
    old.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in old.into_iter().skip(3) {
        let _ = fs::remove_file(path);
    }
}

/// 复制文件。词库和语言模型内容不变时跳过，升级时即使大小相同也会更新。
/// 返回这次装进去的 TIP DLL 路径（`register` 注册的就是它）。
pub fn stage(dict: &Path, dict_dir: &Path) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("找不到当前可执行文件")?;
    let src_dir = exe.parent().context("可执行文件没有父目录")?.to_path_buf();
    let dir = install_dir();
    fs::create_dir_all(dir.join("bin"))
        .with_context(|| format!("创建 {}", dir.join("bin").display()))?;
    fs::create_dir_all(dict_dir).with_context(|| format!("创建词库目录 {}", dict_dir.display()))?;

    let dst_exe = dir.join("bin").join(EXE_NAME);
    if !same_path(&exe, &dst_exe) {
        // 上一版的引擎/托盘/面板还在跑时会锁住这个文件（os error 32）。
        // 先请它们退出，等映像释放再复制；copy_with_retry 兜住剩下的尾巴。
        stop_running();
        copy_with_retry(&exe, &dst_exe).with_context(|| {
            format!(
                "复制 {EXE_NAME} 到 {} 失败（可能有旧版 DLZ-SRF 仍在运行，例如设置窗口、托盘或命令行 `DLZ-SRF sync`；请先退出后重试）",
                dst_exe.display()
            )
        })?;
        // 旧版的 bin\srf.exe 留着只会让用户和脚本点到旧程序。占着删不掉也无妨，
        // 下面 find_engine_exe 优先认新名字。
        let legacy = dir.join("bin").join(LEGACY_EXE_NAME);
        if legacy != exe {
            remove_with_retry(&legacy);
        }
    }

    // GUI 启动器进程从创建时就没有控制台；bin 内用于登录自启，根目录用于快捷方式。
    let launcher_src = src_dir.join(GUI_LAUNCHER_NAME);
    if !launcher_src.is_file() {
        bail!(
            "缺少 {}，请使用包含完整载荷的安装包",
            launcher_src.display()
        );
    }
    if same_path(&exe, &launcher_src) {
        bail!("请从同目录的 {EXE_NAME} 运行安装命令");
    }
    let bin_launcher = dir.join("bin").join(GUI_LAUNCHER_NAME);
    if !same_path(&launcher_src, &bin_launcher) {
        copy_with_retry(&launcher_src, &bin_launcher).context("复制无控制台启动器")?;
    }
    // 安装根目录放一份可直接双击的启动器：无参数 = 起引擎 + 托盘。
    // 快捷方式指向它而不是 bin\ 里的那份，免得用户以为 bin\ 是临时目录。
    let launcher = dir.join(LAUNCHER_NAME);
    if !same_path(&exe, &launcher)
        && !same_path(&dst_exe, &launcher)
        && !same_path(&launcher_src, &launcher)
    {
        match copy_with_retry(&launcher_src, &launcher) {
            Ok(()) => println!("启动器：{}", launcher.display()),
            Err(err) => println!(
                "启动器没有复制成功（{err}），可以直接用 {}",
                dst_exe.display()
            ),
        }
    }
    // 图标单独存一份：快捷方式、资源管理器里都能用，改图标不用重新打包。
    let icon = dir.join(ICON_NAME);
    if let Err(err) = fs::write(&icon, ICON_BYTES) {
        println!("图标没有写入成功（{err}）：{}", icon.display());
    }

    // 卸载向导也放一份到安装根目录：Windows 的「应用和功能」与 Geek Uninstaller
    // 都按 UninstallString 拉起它，界面和安装向导是同一个。
    let setup_src = src_dir.join("srf-setup.exe");
    let uninstaller = dir.join(UNINSTALLER_NAME);
    if setup_src.is_file() && !same_path(&setup_src, &uninstaller) {
        match copy_with_retry(&setup_src, &uninstaller) {
            Ok(()) => println!("卸载向导：{}", uninstaller.display()),
            Err(err) => println!("卸载向导没有复制成功（{err}），可以重新运行安装包里的卸载页面"),
        }
    }

    let src_dll = src_dir.join("srf_tip.dll");
    if !src_dll.is_file() {
        bail!(
            "找不到 {}。先 cargo build -p srf-tip，或从已经构建好的目录运行 install。",
            src_dll.display()
        );
    }
    let bytes = fs::read(&src_dll).context("读 TIP DLL")?;
    let dst_dll = dir
        .join("bin")
        .join(format!("srf-tip-{:016x}.dll", dll_fingerprint(&bytes)));
    if !file_matches_bytes(&dst_dll, &bytes).context("检查已安装的 TIP DLL")? {
        fs::write(&dst_dll, &bytes).context("写 TIP DLL")?;
    }
    prune_old_dlls(&dir.join("bin"), &dst_dll);

    if dict.is_file() {
        let dst_dict = dict_dir.join("lexicon.txt");
        if !same_path(dict, &dst_dict) && !files_match(dict, &dst_dict).context("检查词库版本")?
        {
            copy_with_retry(dict, &dst_dict).context("更新词库")?;
        }
    }

    // 词级语言模型：引擎按「词库同目录的 grammar.gram」找它，所以这里只负责改名搬过去。
    // 内容一致就跳过；仅比较大小会让同大小的新模型无法升级。
    if let Some(src) = grammar_source() {
        let dst = dict_dir.join("grammar.gram");
        if !same_path(&src, &dst) && !files_match(&src, &dst).context("检查语言模型版本")? {
            copy_with_retry(&src, &dst).context("更新语言模型")?;
            println!("语言模型已复制（{}）", src.display());
        }
    } else {
        println!("没找到语言模型，引擎会只用词频打分");
    }

    println!("程序已复制到 {}", dir.display());
    println!("词库目录：{}", dict_dir.display());
    Ok(dst_dll)
}

/// 顺序比较文件内容；等长的新版词库/模型也必须更新，不整文件读入内存。
fn files_match(source: &Path, installed: &Path) -> Result<bool> {
    let dst_meta = match fs::metadata(installed) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if fs::metadata(source)?.len() != dst_meta.len() {
        return Ok(false);
    }
    let mut src = BufReader::new(fs::File::open(source)?);
    let mut dst = BufReader::new(fs::File::open(installed)?);
    let mut a = [0u8; 64 * 1024];
    let mut b = [0u8; 64 * 1024];
    loop {
        let n = src.read(&mut a)?;
        if n == 0 {
            return Ok(true);
        }
        dst.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
    }
}

fn file_matches_bytes(path: &Path, bytes: &[u8]) -> Result<bool> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if meta.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut file = BufReader::new(fs::File::open(path)?);
    let mut buf = [0u8; 64 * 1024];
    for chunk in bytes.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if buf[..chunk.len()] != *chunk {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 词级语言模型在哪。
///
/// 模型不进仓库（39 MB，可用 `scripts/fetch-grammar.ps1` 重新拉），所以安装时
/// 从开发目录找：优先当前工作目录下的 `data/grammars/`，再从可执行文件往上两级找
/// 仓库根——`cargo run` 和直接跑 `target/release/DLZ-SRF.exe` 两种情况都能覆盖。
pub fn grammar_source() -> Option<PathBuf> {
    const NAME: &str = "zh-hans-t-essay-bgw.gram";
    let mut candidates = vec![PathBuf::from("data/grammars").join(NAME)];
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        candidates.push(bin.join("data").join("grammars").join(NAME));
        candidates.push(
            bin.join("..")
                .join("..")
                .join("data")
                .join("grammars")
                .join(NAME),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 调 regsvr32 注册。需要提权时会弹 UAC。`dll` 是 `stage` 刚装进去的那个。
pub fn register(dll: &Path) -> Result<()> {
    if !dll.is_file() {
        bail!("{} 不存在，先运行 srf install 复制文件", dll.display());
    }
    run_regsvr32(dll, false)?;
    // 提权的 regsvr32 是异步启动的，轮询到注册表出现为止
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Some(value) = registered_path() {
            // 升级前已有注册项；必须等它指向本次新 DLL 才算注册成功。
            if !same_path(Path::new(&value), dll) {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            println!("已注册：{value}");
            // regsvr32 走 DllRegisterServer 时 HKCU 的「当前用户启用」那一项
            // 会被清掉（注册过程内部先撤后建，最后留下的空壳）。缺了它，
            // 输入法在语言列表里正常、Win+Space 也切得过去，但按键全部原样
            // 落进应用变成英文字母——很难往注册表上想。所以注册完立刻补回。
            ensure_user_enabled(dll)?;
            println!("已写回当前用户的启用标记");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    bail!(
        "注册没有生效。可以手动用管理员权限运行：regsvr32 \"{}\"",
        dll.display()
    )
}

/// 反注册并删掉安装的文件。配置和用户词库保留。
pub fn unregister(keep_files: bool) -> Result<()> {
    // 先让引擎与几个常驻窗口干净退出：它们握着 DLZ-SRF.exe 映像与共享内存，不退出文件删不掉
    stop_running();
    srf_client::autostart::disable();
    unregister_arp();
    let dll = dll_path();
    if dll.is_file() {
        run_regsvr32(&dll, true)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if registered_path().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    if !keep_files {
        let dir = install_dir();
        let me = std::env::current_exe().ok();
        let mut files = vec![
            dir.join("bin").join(EXE_NAME),
            dir.join("bin").join(LEGACY_EXE_NAME),
            dir.join("bin").join(GUI_LAUNCHER_NAME),
            dir.join(LAUNCHER_NAME),
            dir.join(UNINSTALLER_NAME),
            dir.join(ICON_NAME),
            dir.join("data").join("lexicon.txt"),
            dir.join("data").join("grammar.gram"),
        ];
        // 快捷方式在安装目录外，单独删
        for lnk in crate::shortcut::existing() {
            remove_with_retry(&lnk);
        }
        // 带指纹的 DLL 可能有多个，全删
        if let Ok(entries) = fs::read_dir(dir.join("bin")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_staged_dll(&name) {
                    files.push(entry.path());
                }
            }
        }
        for file in files {
            if Some(&file) == me.as_ref() {
                continue;
            }
            remove_with_retry(&file);
        }
        println!(
            "已删除安装文件，配置保留在 {}",
            Settings::default_path().display()
        );
    }
    Ok(())
}

/// 请正在跑的引擎、托盘、面板、设置窗口退出。
///
/// 它们都握着自己那份 `DLZ-SRF.exe` 映像：不退出就没法覆盖安装目录里的 exe。
/// 引擎走命名事件（会自己收尾），其余三个走 `WM_CLOSE`。
pub fn stop_running() {
    srf_ipc::shm::request_shutdown();
    srf_ui::close_all_windows();
    // 消息投递是异步的，给它们一点时间释放映像再继续
    for _ in 0..20 {
        if !exe_in_use() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 安装目录里的主程序是否还被进程占着。能独占打开就说明没人在用。
fn exe_in_use() -> bool {
    let bin = install_dir().join("bin");
    [EXE_NAME, LEGACY_EXE_NAME].iter().any(|name| {
        let path = bin.join(name);
        match fs::OpenOptions::new().read(true).write(true).open(&path) {
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    })
}

/// 复制文件，目标被占用时重试几秒（进程退出与释放映像之间有一点延迟）。
fn copy_with_retry(src: &Path, dst: &Path) -> Result<()> {
    let mut last = None;
    for _ in 0..30 {
        match fs::copy(src, dst) {
            Ok(_) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    match last {
        Some(e) => Err(e.into()),
        None => Ok(()),
    }
}

/// 删一个文件，进程抽身需要一点时间：托盘 / 面板 / 设置窗口收到 `WM_CLOSE`
/// 之后还要走完消息循环才放开 exe 映像。这里最多等 3 秒，别删不掉就放弃。
fn remove_with_retry(path: &Path) {
    for _ in 0..30 {
        match fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// 打印当前状态：文件、注册表、引擎、托盘。
pub fn status() -> Result<()> {
    let dir = install_dir();
    let settings = Settings::load_or_create(&Settings::default_path()).unwrap_or_default();
    let config = Settings::default_path();
    let dict_file = settings.dict_file();
    println!("安装目录：{}", dir.display());
    println!("TIP DLL ：{}", dll_path().display());
    println!("配置文件：{}", config.display());
    println!("词库    ：{}", dict_file.display());
    println!("用户词库：{}", settings.dict.user_dir.display());
    let grammar = dict_file
        .parent()
        .map(|d| d.join("grammar.gram"))
        .unwrap_or_else(|| dir.join("data").join("grammar.gram"));
    match fs::metadata(&grammar) {
        Ok(m) => println!(
            "语言模型：{}（{:.1} MB）",
            grammar.display(),
            m.len() as f64 / 1048576.0
        ),
        Err(_) => println!("语言模型：未安装（只用词频排序）"),
    }
    match registered_path() {
        Some(path) => println!("注册表  ：已注册 → {path}"),
        None => println!("注册表  ：未注册（运行 srf install）"),
    }
    match srf_ipc::shm::Channel::connect() {
        Ok(_) => println!("引擎进程：在运行"),
        Err(_) => println!("引擎进程：未启动（切到输入法或双击启动器会自动拉起）"),
    }
    // 托盘自己拿着单实例锁：能拿到说明没在跑，放开即可
    match srf_ipc::shm::InstanceGuard::try_acquire_named("tray") {
        Some(guard) => {
            drop(guard);
            println!("托盘    ：未运行（跑 `DLZ-SRF tray`，或切到输入法后自动拉起）");
        }
        None => println!("托盘    ：在运行（右键「设置」）"),
    }
    println!(
        "开机自启：{}",
        if srf_client::autostart::is_enabled() {
            "已开启（登录时拉起引擎、托盘与面板）"
        } else {
            "未开启（设置 → 常规 → 开机自动启动）"
        }
    );
    let launcher = dir.join(LAUNCHER_NAME);
    println!(
        "启动器  ：{}",
        if launcher.is_file() {
            launcher.display().to_string()
        } else {
            "未安装（双击 bin 里的程序）".to_string()
        }
    );
    let uninstaller = dir.join(UNINSTALLER_NAME);
    println!(
        "卸载向导：{}",
        if uninstaller.is_file() {
            uninstaller.display().to_string()
        } else {
            "未安装（在安装包向导里切到「卸载」）".to_string()
        }
    );
    Ok(())
}

/// 按当前配置写登录自启。安装/修复完成时调用。
///
/// 引擎那条最要紧：没有它，登录后直到某个程序真正激活输入法之前都没有引擎，
/// 语言栏看得见却打不了字。
pub fn apply_autostart(settings: &Settings) {
    if settings.app.autostart {
        let exe = install_dir().join("bin").join(GUI_LAUNCHER_NAME);
        if !srf_client::autostart::enable(
            &exe,
            settings.hotkeys.paste_panel_enabled,
            settings.app.tray_icon,
        ) {
            eprintln!("写登录自启失败（不影响本次使用，设置里重新打开即可）");
        }
    } else {
        srf_client::autostart::disable();
    }
}

/// 按用户选择建桌面 / 开始菜单快捷方式。返回实际创建的路径，便于日志。
pub fn apply_shortcuts(root: &Path, desktop: bool, start_menu: bool) -> Vec<PathBuf> {
    let target = root.join(LAUNCHER_NAME);
    let icon = root.join(ICON_NAME);
    if !target.is_file() {
        return Vec::new();
    }
    let mut made = Vec::new();
    if desktop {
        match crate::shortcut::create_desktop(&target, root, &icon) {
            Some(Ok(path)) => made.push(path),
            Some(Err(err)) => eprintln!("桌面快捷方式没有建成：{err}"),
            None => eprintln!("找不到桌面目录，跳过桌面快捷方式"),
        }
    }
    if start_menu {
        match crate::shortcut::create_start_menu(&target, root, &icon) {
            Some(Ok(path)) => made.push(path),
            Some(Err(err)) => eprintln!("开始菜单快捷方式没有建成：{err}"),
            None => eprintln!("找不到开始菜单目录，跳过快捷方式"),
        }
    }
    made
}

/// 在「应用和功能」里登记这个程序。
///
/// Windows 设置 → 应用，以及 Geek Uninstaller 这类工具，都按
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\<键>` 枚举：
/// `DisplayName` 决定看不看得见，`UninstallString` 决定点卸载时跑什么。
/// 这里只写当前用户的键，和程序装在 `%LOCALAPPDATA%` 下保持一致，不需要管理员。
pub fn register_arp(root: &Path) {
    let icon = root.join(ICON_NAME);
    let uninstaller = root.join(UNINSTALLER_NAME);
    reg_add("DisplayName", "REG_SZ", "DLZ-SRF 中文输入法");
    reg_add("DisplayVersion", "REG_SZ", env!("CARGO_PKG_VERSION"));
    reg_add("Publisher", "REG_SZ", "DLZ-SRF");
    reg_add("DisplayIcon", "REG_SZ", &icon.display().to_string());
    reg_add("InstallLocation", "REG_SZ", &root.display().to_string());
    reg_add(
        "UninstallString",
        "REG_SZ",
        &format!("\"{}\" --uninstall", uninstaller.display()),
    );
    reg_add(
        "QuietUninstallString",
        "REG_SZ",
        &format!("\"{}\" --silent --uninstall", uninstaller.display()),
    );
    // 没有 MSI 的 Modify/Repair 页面，交给系统别显示这两个按钮
    reg_add("NoModify", "REG_DWORD", "1");
    reg_add("NoRepair", "REG_DWORD", "1");
    reg_add("EstimatedSize", "REG_DWORD", &dir_size_kb(root).to_string());
    reg_add("InstallDate", "REG_SZ", &today_ymd());
    println!("已登记到「应用和功能」：DLZ-SRF 中文输入法");
}

/// 卸载时删掉「应用和功能」里的条目。
pub fn unregister_arp() {
    let _ = Command::new("reg")
        .args(["delete", ARP_KEY, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn reg_add(name: &str, kind: &str, value: &str) {
    let _ = Command::new("reg")
        .args(["add", ARP_KEY, "/v", name, "/t", kind, "/d"])
        .arg(value)
        .arg("/f")
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

/// 安装目录总大小（KB），写给「应用和功能」的「大小」列。
fn dir_size_kb(root: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(&entry.path(), total);
            } else {
                *total += meta.len();
            }
        }
    }
    let mut bytes = 0u64;
    walk(root, &mut bytes);
    bytes / 1024
}

/// 安装日期，`YYYYMMDD`，这是注册表里 `InstallDate` 的约定格式。
fn today_ymd() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay)
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;

    #[test]
    fn same_size_files_are_replaced_when_content_changes() {
        let base = std::env::temp_dir().join(format!("srf-upgrade-files-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let src = base.join("new.txt");
        let dst = base.join("installed.txt");
        fs::write(&src, b"new1").unwrap();
        fs::write(&dst, b"old1").unwrap();
        assert!(!files_match(&src, &dst).unwrap());
        assert!(!file_matches_bytes(&dst, b"new1").unwrap());
        copy_with_retry(&src, &dst).unwrap();
        assert!(files_match(&src, &dst).unwrap());
        assert!(file_matches_bytes(&dst, b"new1").unwrap());
        fs::remove_dir_all(base).unwrap();
    }
}

/// 写回「当前用户启用了这个输入法」。
///
/// `DllRegisterServer` 内部先 `UnregisterProfile` 再 `RegisterProfile`，
/// 而 `ITfInputProcessorProfiles::EnableLanguageProfile` 在提权进程里只写 HKLM。
/// 结果是 HKCU 下这条 profile 只剩空壳，`Enable` 没了。TSF 判断某个输入法
/// 对本用户是否可用，读的正是这个值：缺了它，语言列表正常、Win+Space 也能
/// 切过去，但按键全部原样进应用，看起来像「输入法没生效」。
fn ensure_user_enabled(dll: &Path) -> Result<()> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };

    let clsid = srf_tip::clsid_string();
    let key = format!(
        r"Software\Microsoft\CTF\TIP\{{{clsid}}}\LanguageProfile\0x00000804\{}",
        guid_braced(srf_tip::GUID_PROFILE)
    );
    let wide: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey = Default::default();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            windows::Win32::System::Registry::KEY_WRITE,
            None,
            &mut hkey,
            None,
        );
        if rc.is_err() {
            bail!("打开 HKCU 的 profile 键失败：{rc:?}");
        }
        let set = |name: &str, data: &[u8], kind| -> Result<()> {
            let n: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let rc = RegSetValueExW(
                hkey,
                windows::core::PCWSTR(n.as_ptr()),
                None,
                kind,
                Some(data),
            );
            if rc.is_err() {
                bail!("写 {name} 失败：{rc:?}");
            }
            Ok(())
        };
        set("Enable", &1u32.to_le_bytes(), REG_DWORD)?;
        set("IconIndex", &0u32.to_le_bytes(), REG_DWORD)?;
        let desc: Vec<u16> = "DLZ-SRF 中文输入法"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        set(
            "Description",
            bytemuck::cast_slice::<u16, u8>(&desc),
            REG_SZ,
        )?;
        let icon: Vec<u16> = dll
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        set("IconFile", bytemuck::cast_slice::<u16, u8>(&icon), REG_SZ)?;
        let _ = RegCloseKey(hkey);
    }
    Ok(())
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`，注册表键名用。
fn guid_braced(g: windows::core::GUID) -> String {
    let u = g.to_u128();
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        (u >> 96) as u32,
        (u >> 80) as u16,
        (u >> 64) as u16,
        (u >> 56) as u8,
        (u >> 48) as u8,
        (u >> 40) as u8,
        (u >> 32) as u8,
        (u >> 24) as u8,
        (u >> 16) as u8,
        (u >> 8) as u8,
        u as u8
    )
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn run_regsvr32(dll: &Path, unregister: bool) -> Result<()> {
    let args = if unregister {
        format!("/u /s \"{}\"", dll.display())
    } else {
        format!("/s \"{}\"", dll.display())
    };
    if unsafe { IsUserAnAdmin() }.as_bool() {
        let mut cmd = std::process::Command::new("regsvr32");
        if unregister {
            cmd.arg("/u");
        }
        let status = cmd
            .arg("/s")
            .arg(dll)
            .status()
            .context("启动 regsvr32 失败")?;
        if !status.success() && !unregister {
            bail!("regsvr32 返回 {status}，注册失败");
        }
        return Ok(());
    }

    // 没提权：用 runas 拉起提权的 regsvr32，结果靠注册表确认
    let verb = w!("runas");
    let file = w!("regsvr32.exe");
    let params: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            verb,
            file,
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    // ShellExecuteW 返回 <= 32 表示失败
    if result.0 as isize <= 32 {
        bail!("无法提权运行 regsvr32（错误码 {}）", result.0 as isize);
    }
    Ok(())
}

/// 从 HKCU 读回注册的 DLL 路径。
fn registered_path() -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        let path = format!(r"{}\InprocServer32", srf_tip::clsid_key());
        let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path_w.as_ptr()),
            None,
            KEY_QUERY_VALUE | KEY_READ,
            &mut key,
        )
        .0 != 0
        {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = (buf.len() * 2) as u32;
        let mut kind = REG_SZ;
        let r = RegQueryValueExW(
            key,
            PCWSTR::null(),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(key);
        if r.0 != 0 {
            return None;
        }
        let n = (len as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..n]);
        Some(text.trim_end_matches('\0').to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试结束一定把 ARP 键删掉，断言失败也一样。
    struct ArpGuard;
    impl Drop for ArpGuard {
        fn drop(&mut self) {
            unregister_arp();
        }
    }

    #[test]
    fn arp_entry_has_display_name_and_uninstall_command() {
        let _guard = ArpGuard;
        let root = std::env::temp_dir().join("dlz-srf-arp-test");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(ICON_NAME), b"x").unwrap();
        std::fs::write(root.join(UNINSTALLER_NAME), b"x").unwrap();
        register_arp(&root);

        let out = Command::new("reg")
            .args(["query", ARP_KEY, "/v", "UninstallString"])
            .output()
            .expect("运行 reg query");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "查不到 UninstallString：{text}");
        assert!(text.contains("Uninstall DLZ-SRF.exe"), "{text}");
        assert!(text.contains("--uninstall"), "{text}");
    }

    #[test]
    fn install_date_is_eight_digits() {
        let d = today_ymd();
        assert_eq!(d.len(), 8, "{d}");
        assert!(d.chars().all(|c| c.is_ascii_digit()), "{d}");
    }
}
