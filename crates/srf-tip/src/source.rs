//! 候选来源：走共享内存问引擎进程，而不是把 55 万词条塞进每个正在打字的进程。
//!
//! TIP 会被记事本、浏览器、编辑器各自加载一份；词库 147 MB，进哪个进程都是白扔。
//! 引擎只管算候选，TIP 只管交互，两边靠 `srf-ipc` 的通道说话，一次往返不到 1 ms。
//!
//! 引擎没起时这里负责拉起它。拉起只做一次，之后每次按键顺手重连一次——
//! `OpenFileMapping` 失败是微秒级，比开线程轮询省事。引擎还在读词库的那一秒里，
//! 候选是空的，但组字照常进行：拼音先出现在文档里，候选随后跟上。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use srf_engine::session::CandidateSource;
use srf_engine::{Candidate, CandidateKind};
use srf_ipc::shm::Channel;

/// 引擎应答超时。超过就当作这次没有候选，绝不让按键卡住。
const RESPONSE_TIMEOUT_MS: u32 = 80;

/// 引擎连接槽。整个 TIP 每线程一份。
pub struct EngineHandle(Rc<RefCell<EngineSlot>>);

struct EngineSlot {
    channel: Option<Channel>,
    /// 已经尝试拉起过引擎，别每次按键都 spawn 一个进程
    spawned: bool,
    dir: PathBuf,
}

impl Default for EngineSlot {
    fn default() -> Self {
        Self {
            channel: None,
            spawned: false,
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
        if slot.channel.is_some() {
            return;
        }
        if let Ok(ch) = Channel::connect() {
            slot.channel = Some(ch);
            return;
        }
        if !slot.spawned {
            slot.spawned = true;
            let dir = slot.dir.clone();
            if let Some(exe) = find_engine_exe(&dir) {
                spawn_engine(&exe, &dir);
            }
        }
    }

    /// 引擎是否已经可用。状态栏和日志用。
    #[allow(dead_code)]
    pub fn connected(&self) -> bool {
        self.0.borrow().channel.is_some()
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
        if input.is_empty() {
            return Vec::new();
        }
        let mut slot = self.slot.borrow_mut();
        if slot.channel.is_none() {
            match Channel::connect() {
                Ok(ch) => slot.channel = Some(ch),
                Err(_) => return Vec::new(),
            }
        }
        let limit = limit.clamp(1, srf_ipc::MAX_CANDIDATES);
        let mut req: srf_ipc::Request = bytemuck::Zeroable::zeroed();
        req.set_composition(input);
        req.page_start = 0;
        req.page_size = limit as u16;

        let Some(ch) = slot.channel.as_ref() else {
            return Vec::new();
        };
        let seq = ch.submit(&req);
        let Some(resp) = ch.wait_response(seq, RESPONSE_TIMEOUT_MS) else {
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
            })
            .collect()
    }

    /// 上屏记录先不发：学习是引擎自己的事，等 IPC 加上学习消息再接。
    fn observe(&mut self, _text: &str, _previous: Option<&str>) {}
}

/// 引擎可执行文件的位置。
///
/// 安装后是 `<安装目录>\bin\srf.exe`；开发时 DLL 在 `target\debug`，
/// 引擎也在同一个目录，两种都认。
fn find_engine_exe(install_dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = dll_dir() {
        candidates.push(dir.join("srf.exe"));
        candidates.push(
            dir.join("..")
                .join("..")
                .join("target")
                .join("debug")
                .join("srf.exe"),
        );
    }
    candidates.push(install_dir.join("bin").join("srf.exe"));
    candidates.into_iter().find(|p| p.is_file())
}

fn dict_path(install_dir: &Path) -> PathBuf {
    let installed = install_dir.join("data").join("lexicon.txt");
    if installed.is_file() {
        return installed;
    }
    // 开发布局：target\debug 往上两层是仓库根
    if let Some(dir) = dll_dir() {
        let dev = dir.join("..").join("..").join("data").join("lexicon.txt");
        if dev.is_file() {
            return dev;
        }
    }
    installed
}

fn spawn_engine(exe: &Path, install_dir: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dict = dict_path(install_dir);
    let mut cmd = std::process::Command::new(exe);
    cmd.args([
        "serve",
        "--dict",
        &dict.to_string_lossy(),
        "--idle-exit",
        "0",
    ])
    .creation_flags(CREATE_NO_WINDOW)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    let _ = cmd.spawn();
}

/// 本 DLL 所在目录。
fn dll_dir() -> Option<PathBuf> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    unsafe {
        let mut module = HMODULE::default();
        let addr = dll_dir as *const () as *const u16;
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

/// 等引擎把词库读完。只在探针和测试里用，TIP 主路径不等。
#[allow(dead_code)]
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
