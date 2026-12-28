//! 引擎客户端：连引擎、拉起引擎、把候选当本地函数用。
//!
//! TIP 和粘贴板面板都需要「拿一串拼音换候选」，而且都需要在引擎还没起来时
//! 自己把它拉起来。这部分逻辑与 TSF 无关，放在这里两边共用：
//!
//! * TIP 每个宿主进程加载一份，词库进哪个进程都是白扔，所以只做代理；
//! * 面板进程同理，它自己也不持有词库。
//!
//! 引擎没起时这里负责拉起它。拉起只做一次，之后每次按键顺手重连一次——
//! `OpenFileMapping` 失败是微秒级，比开线程轮询省事。引擎还在读词库的那一秒里，
//! 候选是空的，但组字照常进行：拼音先出现，候选随后跟上。

pub mod autostart;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use srf_engine::session::CandidateSource;
use srf_engine::{Candidate, CandidateKind};
use srf_ipc::shm::Channel;

/// 引擎应答超时。超过就当作这次没有候选，绝不让按键卡住。
const RESPONSE_TIMEOUT_MS: u32 = 80;

/// 学习消息的超时。它在上屏之后才发，慢一点无所谓，但不能无限等。
const LEARN_TIMEOUT_MS: u32 = 40;

/// 引擎空闲多久自己退出（秒）。配置里读不到时的默认值。
const ENGINE_IDLE_EXIT_SECS: u64 = 1800;

/// 两次拉起引擎之间的最短间隔。引擎启动失败（词库缺失、路径不对）时
/// 别每次按键都起一个进程，那样会把系统拖垮。
const SPAWN_COOLDOWN: Duration = Duration::from_secs(5);

/// 死活探测的最短间隔。
const PROBE_INTERVAL: Duration = Duration::from_secs(3);

/// 两次尝试拉起托盘之间的最短间隔。托盘起不来时别每个宿主进程都试一遍。
const TRAY_SPAWN_COOLDOWN: Duration = Duration::from_secs(60);

/// 日志出口。TIP 想把日志写进自己的文件，面板想打到控制台，
/// 这里只留一个函数指针，不引入日志框架。
type Logger = fn(&str);

fn logger() -> &'static OnceLock<Logger> {
    static SLOT: OnceLock<Logger> = OnceLock::new();
    &SLOT
}

/// 装一个日志出口。不装就什么都不记。
pub fn set_logger(f: Logger) {
    let _ = logger().set(f);
}

fn log(msg: impl AsRef<str>) {
    if let Some(f) = logger().get() {
        f(msg.as_ref());
    }
}

/// 引擎连接槽。每个线程一份。
pub struct EngineHandle(Rc<RefCell<EngineSlot>>);

struct EngineSlot {
    channel: Option<Channel>,
    /// 上次尝试拉起引擎的时间
    last_spawn: Option<Instant>,
    /// 上次做过死活探测的时间。探测要 `OpenProcess` + `WaitForSingleObject`，
    /// 每个键都做纯属浪费：引擎死掉后 `wait_response` 超时也会把连接清掉。
    last_probe: Option<Instant>,
    dir: PathBuf,
}

impl Default for EngineSlot {
    fn default() -> Self {
        Self {
            channel: None,
            last_spawn: None,
            last_probe: None,
            dir: PathBuf::from("."),
        }
    }
}

impl EngineHandle {
    pub fn new(install_dir: PathBuf) -> Self {
        Self(Rc::new(RefCell::new(EngineSlot {
            dir: install_dir,
            ..EngineSlot::default()
        })))
    }

    /// 拿到一个候选来源。永远成功——连不上引擎时给空候选。
    pub fn source(&self) -> SourceRef {
        // 导入时就试着连一次，用户第一次按键时通常已经就绪
        self.ensure();
        SourceRef {
            slot: self.0.clone(),
        }
    }

    /// 连接（或拉起）引擎。已在连接状态时是空操作。
    pub fn ensure(&self) {
        let mut slot = self.0.borrow_mut();
        // 快路径：通道还在，且距离上次死活探测不到 3 秒，直接返回。
        // 引擎真的死了，下一次 `wait_response` 会超时并把连接清掉。
        if let Some(channel) = slot.channel.as_ref() {
            let fresh = slot
                .last_probe
                .is_some_and(|t| t.elapsed() < PROBE_INTERVAL);
            if fresh || channel.engine_alive() {
                slot.last_probe = Some(Instant::now());
                return;
            }
            log("共享内存还在但引擎已退出，重新拉起");
        }
        slot.channel = None;
        if let Ok(channel) = Channel::connect() {
            if channel.engine_alive() {
                slot.channel = Some(channel);
                slot.last_probe = Some(Instant::now());
                return;
            }
            log("共享内存还在但引擎已退出，重新拉起");
        }
        spawn_if_due(&mut slot);
    }

    /// 引擎是否已经可用。日志和诊断用。
    pub fn connected(&self) -> bool {
        self.0.borrow().channel.is_some()
    }

    /// 读全局全角开关。引擎没起时返回 `None`，调用方保持本地状态。
    pub fn full_width(&self) -> Option<bool> {
        self.ensure();
        let slot = self.0.borrow();
        slot.channel.as_ref().map(|c| c.full_width())
    }

    /// 只读已经建立的连接，不重连、不起进程。每次按键同步全局状态用。
    pub fn peek_full_width(&self) -> Option<bool> {
        let slot = self.0.borrow();
        slot.channel.as_ref().map(|c| c.full_width())
    }

    /// 写全局全角开关。没连上引擎时是空操作：下一次 `full_width()` 会重连。
    pub fn set_full_width(&self, on: bool) {
        self.ensure();
        let slot = self.0.borrow();
        if let Some(c) = slot.channel.as_ref() {
            c.set_full_width(on);
        }
    }

    /// 记一次上屏：上屏内容 + 这次组字用掉多少毫秒。
    ///
    /// 发完就走，不等应答。统计是背景信息，为了它让上屏多等一帧不值得；
    /// 引擎没在跑时这条记录直接丢掉，也不为了统计去拉一个引擎进程。
    pub fn record_stats(&self, text: &str, elapsed_ms: u32) {
        if text.is_empty() {
            return;
        }
        let slot = self.0.borrow();
        let Some(channel) = slot.channel.as_ref() else {
            return;
        };
        let _ = channel.submit(&srf_ipc::Request::stats(text, elapsed_ms));
    }

    /// 右键候选调权：让引擎记录候选文本的权重偏移。
    /// 返回是否收到应答；引擎不在时返回 false（不为此拉起新引擎）。
    pub fn adjust_weight(&self, text: &str, raise: bool) -> bool {
        if text.is_empty() {
            return false;
        }
        let slot = self.0.borrow();
        let Some(channel) = slot.channel.as_ref() else {
            return false;
        };
        let req = srf_ipc::Request::adjust_weight(text, raise);
        let seq = channel.submit(&req);
        channel.wait_response(seq, LEARN_TIMEOUT_MS).is_some()
    }

    /// 保证托盘图标在通知区里。TIP 每次激活调一次。
    ///
    /// 托盘是设置界面的常规入口，不能等用户手动敲命令；它常驻、跟引擎独立，
    /// 引擎闲置自退也不会把图标带走。`enabled` 来自配置的「显示托盘图标」：
    /// 关掉后设置入口改成右键候选窗，TIP 不该偷偷把它拉回来。
    pub fn ensure_tray(&self, enabled: bool) {
        if !enabled {
            return;
        }
        let dir = self.0.borrow().dir.clone();
        ensure_tray(&dir);
    }
}

impl Clone for EngineHandle {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// 会话要的 `&mut dyn CandidateSource`。持有连接槽而不是连接本身：
/// 引擎挂了以后下一次按键能自动重连。
pub struct SourceRef {
    slot: Rc<RefCell<EngineSlot>>,
}

impl CandidateSource for SourceRef {
    fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
        self.fetch(input, 0, limit)
    }

    fn candidates_page(&self, input: &str, start: usize, count: usize) -> Vec<Candidate> {
        self.fetch(input, start, count)
    }

    /// 上屏记录：一条 `Learn` 消息。超时或引擎不在就丢掉——学习是锦上添花，
    /// 绝不能因为引擎慢而让上屏卡住。
    fn observe(&mut self, text: &str, previous: Option<&str>) {
        if text.is_empty() {
            return;
        }
        let mut slot = self.slot.borrow_mut();
        let Some(channel) = slot.channel.as_ref() else {
            return;
        };
        let req = srf_ipc::Request::learn(text, previous);
        let seq = channel.submit(&req);
        if channel.wait_response(seq, LEARN_TIMEOUT_MS).is_none() {
            slot.channel = None;
        }
    }

    /// 上屏记录 + 自造词：两条消息，先记词频再记读音。
    ///
    /// 分两条是因为它们各自可关：`enable_learning` 关掉只丢词频，
    /// 自造词仍能学；`enable_auto_phrase` 关掉只丢读音，词频照常。
    fn observe_phrase(&mut self, text: &str, pinyin: &str, previous: Option<&str>) {
        if text.is_empty() {
            return;
        }
        let mut slot = self.slot.borrow_mut();
        // 拼音为空（标点、快捷短语）就不必发第二条
        let extra = if pinyin.is_empty() {
            None
        } else {
            Some(srf_ipc::Request::learn_phrase(text, pinyin))
        };
        let alive = {
            let Some(channel) = slot.channel.as_ref() else {
                return;
            };
            let mut ok = true;
            for req in
                std::iter::once(srf_ipc::Request::learn(text, previous)).chain(extra.into_iter())
            {
                let seq = channel.submit(&req);
                if channel.wait_response(seq, LEARN_TIMEOUT_MS).is_none() {
                    ok = false;
                    break;
                }
            }
            ok
        };
        if !alive {
            slot.channel = None;
        }
    }
}

impl SourceRef {
    fn fetch(&self, input: &str, start: usize, count: usize) -> Vec<Candidate> {
        if input.is_empty() {
            return Vec::new();
        }
        let mut slot = self.slot.borrow_mut();
        if slot.channel.is_none() {
            match Channel::connect() {
                Ok(channel) if channel.engine_alive() => {
                    slot.channel = Some(channel);
                    slot.last_probe = Some(Instant::now());
                }
                Ok(_) => {
                    log("候选请求发现残影通道，重新拉起引擎");
                    spawn_if_due(&mut slot);
                }
                Err(_) => {
                    spawn_if_due(&mut slot);
                }
            }
        }
        let Some(channel) = slot.channel.as_ref() else {
            return Vec::new();
        };
        let count = count.clamp(1, srf_ipc::MAX_CANDIDATES);
        let req = srf_ipc::Request::candidates(input, start, count);

        let seq = channel.submit(&req);
        let Some(resp) = channel.wait_response(seq, RESPONSE_TIMEOUT_MS) else {
            // 超时说明引擎没了（被结束、崩溃）。断开，下次按键重连。
            slot.channel = None;
            return Vec::new();
        };
        resp.items()
            .iter()
            .map(|c| Candidate {
                text: c.text().to_string(),
                score: c.score,
                kind: CandidateKind::from_code(c.kind),
                consumed: c.consumed as usize,
            })
            .collect()
    }
}

/// 托盘拉起的时间戳，防止同一台机器上每个宿主进程都去起一遍。
fn tray_slot() -> &'static Mutex<Option<Instant>> {
    static SLOT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 托盘是否已经在跑。判断依据是托盘自己启动时拿的那把单实例锁：
/// 能拿到说明没人持有，立刻放开，交给即将启动的进程。
fn tray_running() -> bool {
    match srf_ipc::shm::InstanceGuard::try_acquire_named("tray") {
        Some(guard) => {
            drop(guard);
            false
        }
        None => true,
    }
}

/// 保证托盘进程在跑。TIP 激活时调一次。
fn ensure_tray(install_dir: &Path) {
    if tray_running() {
        return;
    }
    let now = Instant::now();
    {
        let Ok(mut slot) = tray_slot().lock() else {
            return;
        };
        if let Some(last) = *slot
            && now.duration_since(last) < TRAY_SPAWN_COOLDOWN
        {
            return;
        }
        *slot = Some(now);
    }
    match find_engine_exe(install_dir) {
        Some(exe) => {
            log(format!("拉起托盘 {}", exe.display()));
            spawn_detached(&exe, "tray");
        }
        None => log(format!(
            "找不到 DLZ-SRF.exe，托盘起不来（安装目录 {}）",
            install_dir.display()
        )),
    }
}

/// 拉起引擎，遵守冷却时间：引擎起不来（词库缺失、路径不对）时
/// 不能每次按键都起一个进程。
fn spawn_if_due(slot: &mut EngineSlot) {
    let now = Instant::now();
    if let Some(last) = slot.last_spawn
        && now.duration_since(last) < SPAWN_COOLDOWN
    {
        return;
    }
    slot.last_spawn = Some(now);
    let dir = slot.dir.clone();
    match find_engine_exe(&dir) {
        Some(exe) => {
            log(format!("拉起引擎 {}", exe.display()));
            spawn_engine(&exe, &dir);
        }
        None => log(format!("找不到 DLZ-SRF.exe，安装目录 {}", dir.display())),
    }
}

/// 引擎可执行文件的位置。
///
/// 安装后是 `<安装目录>\bin\DLZ-SRF.exe`；开发时 DLL 在 `target\debug`，
/// 引擎也在同一个目录，两种都认。旧安装里叫 `srf.exe`，升级后新旧并存的那段时间
/// 仍然认得出来，不会因为改名把托盘和引擎一起弄丢。
fn find_engine_exe(install_dir: &Path) -> Option<PathBuf> {
    const NAMES: [&str; 2] = ["DLZ-SRF.exe", "srf.exe"];
    let mut candidates = Vec::new();
    if let Some(dir) = module_dir() {
        // 测试二进制在 `target\debug\deps` 里跑，引擎产出在上一级；
        // 那里可能还留着过期的 `deps\DLZ-SRF.exe`，先认正式目录。
        if dir.file_name().is_some_and(|n| n == "deps")
            && let Some(parent) = dir.parent()
        {
            candidates.extend(NAMES.map(|name| parent.join(name)));
        }
        candidates.extend(NAMES.map(|name| dir.join(name)));
        candidates.extend(NAMES.map(|name| {
            dir.join("..")
                .join("..")
                .join("target")
                .join("debug")
                .join(name)
        }));
    }
    candidates.extend(NAMES.map(|name| install_dir.join("bin").join(name)));
    candidates.into_iter().find(|p| p.is_file())
}

fn dict_path(install_dir: &Path) -> PathBuf {
    let installed = install_dir.join("data").join("lexicon.txt");
    if installed.is_file() {
        return installed;
    }
    // 开发布局：target\debug 往上两层是仓库根
    if let Some(dir) = module_dir() {
        let dev = dir.join("..").join("..").join("data").join("lexicon.txt");
        if dev.is_file() {
            return dev;
        }
    }
    installed
}

/// 词库文件的实际位置（安装目录优先，开发布局次之）。
///
/// 设置窗要显示词库大小、开机自启要拼 `--dict` 参数，都得指向引擎真正加载的那份。
/// 三处各写一遍「安装目录 + data」迟早有一处写歪，所以统一从这里取。
/// `install_dir` 传 `Settings::default_path()` 的父目录。
pub fn dict_for(install_dir: &Path) -> PathBuf {
    dict_path(install_dir)
}

/// 拉起引擎进程。
///
/// 用 `CreateProcessW` 而不是 `std::process::Command`：后者创建子进程时允许句柄继承，
/// 引擎会顺带拿到宿主进程的 stdout 管道和一堆 COM 相关句柄。管道握在引擎手里，
/// 宿主那边就永远等不到 EOF（命令行测试卡住、父进程退出变慢）。这里显式
/// `bInheritHandles = FALSE`，再加 `CREATE_NO_WINDOW`，引擎彻底独立。
fn spawn_engine(exe: &Path, install_dir: &Path) {
    let _ = install_dir;
    // 不传 --dict：引擎自己读配置文件里的 dict.dir / user_dir，
    // 这样设置界面改了存储位置后，重拉起来的引擎自然用新目录。
    let args = engine_serve_args();
    spawn_detached(exe, &args);
}

/// 引擎空闲退出的秒数：`SRF_IDLE_EXIT` 环境变量优先，其次配置里的
/// `engine.idle_exit_secs`；配置读不出来时用 30 分钟。0 表示常驻。
pub fn engine_idle_exit_secs() -> u64 {
    if let Some(v) = std::env::var("SRF_IDLE_EXIT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return v;
    }
    let path = srf_config::Settings::default_path();
    srf_config::Settings::load_or_create(&path)
        .map(|s| s.engine.idle_exit_secs)
        .unwrap_or(ENGINE_IDLE_EXIT_SECS)
}

/// 拉起引擎用的命令行参数。各入口（自启、启动器、设置窗重启、TIP 按需拉起）
/// 都走这里，保证空闲退出时长统一跟随配置。
pub fn engine_serve_args() -> String {
    format!("serve --idle-exit {}", engine_idle_exit_secs())
}

/// 拉起一个独立进程：不继承句柄、不显示窗口、不占当前进程的资源。
///
/// 用 `CreateProcessW` 而不是 `std::process::Command`：后者创建子进程时允许句柄继承，
/// 子进程会顺带拿到宿主进程的 stdout 管道和一堆 COM 相关句柄。管道握在子进程手里，
/// 宿主那边就永远等不到 EOF（命令行测试卡住、父进程退出变慢）。
pub fn spawn_detached(exe: &Path, args: &str) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW, STARTUPINFOW_FLAGS,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, PWSTR};

    let mut cmdline: Vec<u16> = format!("\"{}\" {}", exe.display(), args)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTUPINFOW_FLAGS(0x0000_0001), // STARTF_USESHOWWINDOW
        wShowWindow: SW_HIDE.0 as u16,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();

    unsafe {
        let ok = CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmdline.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut info,
        );
        if ok.is_ok() {
            // 子进程独立运行，句柄留着只会泄漏
            let _ = CloseHandle(info.hProcess);
            let _ = CloseHandle(info.hThread);
            true
        } else {
            log(format!("CreateProcessW 失败：{:?}", ok));
            false
        }
    }
}

/// 本模块所在文件（DLL 或 exe）的目录。
///
/// 用「从地址取模块」而不是 `GetModuleFileNameW(None)`：后者给的是**可执行文件**，
/// 而 TIP 跑在别人进程里，这个函数的宿主是 DLL 而不是那个 exe。
fn module_dir() -> Option<PathBuf> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    unsafe {
        let mut module = HMODULE::default();
        let addr = module_dir as *const () as *const u16;
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(addr),
            &mut module,
        )
        .ok()?;
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(Some(module), &mut buf) as usize;
        if n == 0 {
            return None;
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
        path.parent().map(|p| p.to_path_buf())
    }
}

/// 等引擎把词库读完。只在探针和测试里用，打字主路径不等。
pub fn wait_for_engine(install_dir: &Path, deadline: Duration) -> Option<Channel> {
    let handle = EngineHandle::new(install_dir.to_path_buf());
    let started = Instant::now();
    while started.elapsed() < deadline {
        handle.ensure();
        if let Ok(ch) = Channel::connect() {
            return Some(ch);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}
