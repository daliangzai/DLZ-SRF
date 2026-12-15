//! Windows 命名共享内存 + 事件握手。
//!
//! 两个进程（TIP 和引擎）各持一个视图指向同一块页文件内存，用两个命名事件做信号。
//! 协议是"写序号、发事件、等事件、比序号"：
//!
//! ```text
//! TIP:   申请序号 n（原子自增）→ 写 Request{seq=n} → SetEvent(req) → 等 resp 事件
//! 引擎:  Wait(req) → 读 Request → 算 → 写 Response{seq=n} → SetEvent(resp)
//! TIP:   resp 事件到达 → response_seq == n ? 采用 : 继续等（别拿别人的结果）
//! ```
//!
//! 序号必须在**共享区里**原子分配，不能各进程自己从 1 数起。曾经踩过这个坑：
//! 每个宿主进程新建通道时 `seq` 都归零，第一次请求都是 1，而应答区里正躺着
//! 上一轮的 `seq=1` 和还没消掉的信号灯——`wait_response` 一醒来就"序号对上了"，
//! 直接读走旧数据，候选永远慢一个键。同一台机器上还可能有多个宿主（浏览器、
//! 编辑器、终端）共用一个引擎，各自从 1 数起还会互相串答案。
//!
//! 为什么用事件而不是轮询：候选窗要在按键后几毫秒出现，1 ms 轮询一圈就吃掉 100% 的
//! 单核，而 `WaitForSingleObject` 在这个量级上没有可测延迟。
//!
//! 对象放在 `Local\` 命名空间下：只对本会话可见，多用户登录互不干扰，也不需要提权。

use crate::{Request, Response};
use std::io;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 对象名前缀。版本号写进名字：结构布局改了就不会和旧进程串台。
///
/// v2：头部多了引擎 PID。旧版残留的共享内存会被任何还活着的宿主进程续命，
/// 换名字才能让新 TIP 彻底不去碰那些「没有引擎的空壳」。
/// v4：候选结构多了 `consumed`（104 → 108 字节）。旧版 TIP 还活在各个宿主进程里，
/// 它们攥着 v3 的共享内存不放，新版引擎会读到「版本不匹配」的空壳。
/// 换名字让新旧两代彻底分家，不用逼用户把所有程序重开一遍。
const NS: &str = r"Local\DLZSRF.v4";

/// 运行时命名空间。默认就是 [`NS`]，测试可以用 `SRF_NS` 换成另一个名字。
///
/// 为什么需要：`cargo test` 会真的拉起一个引擎进程（引擎链路自检），它会一直
/// 占着单实例锁和共享内存。测试跑完这个调试版引擎还在后台，正式输入法的引擎
/// 反而起不来，剩下的请求全被那个旧二进制应答——表现就是「代码明明改了，行为没变」。
fn namespace() -> String {
    std::env::var("SRF_NS").unwrap_or_else(|_| NS.to_string())
}

/// 头部偏移 0，请求 64，响应 384，整块 16 KiB。
///
/// 响应区要放 64 个候选（64 × 108 + 16 = 6928 字节），所以映射区从 4 KiB
/// 扩到 16 KiB。请求区也从 64 起占 272 字节，必须落在响应区之前。
const HEADER_OFF: usize = 0;
const REQUEST_OFF: usize = 64;
const RESPONSE_OFF: usize = 384;
const MAPPING_SIZE: usize = 16384;

const MAGIC: u32 = u32::from_le_bytes(*b"SRFI");
const VERSION: u32 = 3;

/// 映射区头部。字段用原子类型，两个进程各自独立读写。
#[repr(C)]
struct Header {
    magic: u32,
    version: u32,
    /// 引擎最近一次处理完的序号，仅用于诊断。
    handled_seq: AtomicU64,
    /// TIP 最近一次写入的序号（release 写，引擎 acquire 读）。
    request_seq: AtomicU64,
    /// 引擎最近一次发布的序号。
    response_seq: AtomicU64,
    /// 引擎进程 PID。0 表示旧版引擎没写。
    ///
    /// TIP 靠它判断「共享内存还在、但引擎已经退出」：内核对象会被任何一个
    /// 还持有句柄的宿主进程续命，光 `OpenFileMapping` 成功并不能说明引擎活着。
    engine_pid: AtomicU32,
    /// 全角模式（0 半角 / 1 全角）。
    ///
    /// 放在共享区而不是每个 TIP 实例各存一份：浏览器、记事本、终端各自加载一个
    /// TIP，`Shift+Space` 切完全角，换到另一个窗口应该仍然是全角。搜狗就是这个
    /// 行为，用户按完切窗口发现又变回半角会觉得坏了。
    full_width: AtomicU32,
}

/// 一端通道。持有映射视图和两个事件句柄，`Drop` 时全部关闭。
pub struct Channel {
    mapping: HANDLE,
    view: *mut u8,
    req_event: HANDLE,
    resp_event: HANDLE,
}

// 句柄和视图跨线程使用是安全的：所有访问都通过原子字段和显式内存拷贝，
// 没有别名可变的 Rust 引用同时存在。
unsafe impl Send for Channel {}
unsafe impl Sync for Channel {}

impl Channel {
    /// 引擎侧：创建（或接管已存在的）命名对象。
    pub fn create() -> io::Result<Self> {
        Self::create_in(&namespace())
    }

    /// 指定命名空间创建。测试里每个用例用自己的名字，避免并行跑测试时互相踩。
    pub fn create_in(ns: &str) -> io::Result<Self> {
        unsafe {
            let name = wide(&format!("{ns}.map"));
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                MAPPING_SIZE as u32,
                name.as_ptr(),
            );
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, MAPPING_SIZE);
            if view.is_null() {
                let err = io::Error::last_os_error();
                CloseHandle(mapping);
                return Err(err);
            }
            let req_event = create_event(&format!("{ns}.req"), false, false)?;
            let resp_event = create_event(&format!("{ns}.resp"), false, false)?;

            let ch = Self {
                mapping,
                view: view as *mut u8,
                req_event,
                resp_event,
            };
            // 首次创建时写魔数与版本；已存在时只校验
            let header = ch.header();
            if (*header).magic != MAGIC {
                (*header).magic = MAGIC;
                (*header).version = VERSION;
                (*header).request_seq = AtomicU64::new(0);
                (*header).response_seq = AtomicU64::new(0);
                (*header).handled_seq = AtomicU64::new(0);
                (*header).engine_pid = AtomicU32::new(0);
            } else if (*header).version != VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "共享内存版本不匹配：旧版引擎还在跑",
                ));
            }
            Ok(ch)
        }
    }

    /// TIP 侧：连接已存在的命名对象。没有引擎在跑时返回 `NotFound`。
    pub fn connect() -> io::Result<Self> {
        Self::connect_in(&namespace())
    }

    /// 指定命名空间连接。
    pub fn connect_in(ns: &str) -> io::Result<Self> {
        unsafe {
            let name = wide(&format!("{ns}.map"));
            let mapping = OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr());
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, MAPPING_SIZE);
            if view.is_null() {
                let err = io::Error::last_os_error();
                CloseHandle(mapping);
                return Err(err);
            }
            let req_event = open_event(&format!("{ns}.req"))?;
            let resp_event = open_event(&format!("{ns}.resp"))?;
            let ch = Self {
                mapping,
                view: view as *mut u8,
                req_event,
                resp_event,
            };
            let header = ch.header();
            if (*header).magic != MAGIC || (*header).version != VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "共享内存魔数不匹配，可能连到了别的进程",
                ));
            }
            Ok(ch)
        }
    }

    fn header(&self) -> *mut Header {
        unsafe { self.view.add(HEADER_OFF) as *mut Header }
    }

    /// 引擎侧：登记自己的进程号，TIP 用它判断引擎是否还活着。
    pub fn publish_engine_pid(&self, pid: u32) {
        unsafe { (*self.header()).engine_pid.store(pid, Ordering::Release) };
    }

    /// 通道里登记的引擎 PID。0 表示对方没写（旧版引擎）。
    pub fn engine_pid(&self) -> u32 {
        unsafe { (*self.header()).engine_pid.load(Ordering::Acquire) }
    }

    /// 引擎是否还在运行。
    ///
    /// 命名共享内存会一直被「手里还握着句柄的宿主进程」续命，引擎退出后
    /// `connect()` 照样成功。只有按 PID 去看那个进程还在不在，才能区分
    /// 「引擎活着」和「只剩一块空壳」。
    pub fn engine_alive(&self) -> bool {
        let pid = self.engine_pid();
        if pid == 0 {
            // 旧版引擎不写 PID，只能按活着处理，免得每次按键都重复拉起
            return true;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return false;
            }
            let alive = WaitForSingleObject(handle, 0) != WAIT_OBJECT_0;
            CloseHandle(handle);
            alive
        }
    }

    /// 读全局全角开关。
    pub fn full_width(&self) -> bool {
        unsafe { (*self.header()).full_width.load(Ordering::Acquire) != 0 }
    }

    /// 写全局全角开关。任何 TIP 实例切了全角，其他窗口下一次按键就能看到。
    pub fn set_full_width(&self, on: bool) {
        unsafe {
            (*self.header())
                .full_width
                .store(u32::from(on), Ordering::Release)
        };
    }

    fn request_ptr(&self) -> *mut Request {
        unsafe { self.view.add(REQUEST_OFF) as *mut Request }
    }

    fn response_ptr(&self) -> *mut Response {
        unsafe { self.view.add(RESPONSE_OFF) as *mut Response }
    }

    /// TIP：提交一次请求并返回序号。调用方拿着序号去 `wait_response`。
    ///
    /// 序号在共享区里原子分配：多个宿主进程共用一个引擎时不会撞号，
    /// 进程重启后也不会重放上一轮用过的号。
    pub fn submit(&self, request: &Request) -> u64 {
        unsafe {
            let h = self.header();
            let seq = (*h).request_seq.fetch_add(1, Ordering::AcqRel) + 1;
            let mut req = *request;
            req.seq = seq;
            // 先清掉上一轮可能还亮着的应答灯：auto-reset 事件只要没被本进程消费，
            // 就会一直闪着，让下面的等待立刻返回并读到旧应答
            ResetEvent(self.resp_event);
            std::ptr::write(self.request_ptr(), req);
            SetEvent(self.req_event);
            seq
        }
    }

    /// TIP：等引擎处理完自己的那一号请求。
    ///
    /// 醒来发现序号不是自己的（别的宿主刚问过），继续等——不能用别人的结果，
    /// 那是另一个窗口的候选。`timeout_ms` 建议 100 ms：超过这个时间说明引擎已经死了，
    /// UI 该退回"直接上字母"。
    ///
    /// 先看序号再等信号：多个宿主共用一个引擎时，别人 `submit` 里的 `ResetEvent`
    /// 可能把已经为我点亮的信号清掉，只靠等事件会漏掉已经写好的应答。
    pub fn wait_response(&self, seq: u64, timeout_ms: u32) -> Option<Response> {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        loop {
            unsafe {
                let h = self.header();
                if (*h).response_seq.load(Ordering::Acquire) == seq {
                    return Some(std::ptr::read(self.response_ptr()));
                }
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let left_ms = left.as_millis().min(u32::MAX as u128) as u32;
                if WaitForSingleObject(self.resp_event, left_ms) != WAIT_OBJECT_0 {
                    // 超时前最后确认一次：信号可能刚好被别的宿主吃掉
                    if (*h).response_seq.load(Ordering::Acquire) == seq {
                        return Some(std::ptr::read(self.response_ptr()));
                    }
                    return None;
                }
            }
        }
    }

    /// 引擎：等下一次请求。超时返回 `None`，让调用方能检查退出标志。
    pub fn wait_request(&self, timeout_ms: u32) -> Option<Request> {
        unsafe {
            if WaitForSingleObject(self.req_event, timeout_ms) != WAIT_OBJECT_0 {
                return None;
            }
            let req: Request = std::ptr::read(self.request_ptr());
            if req.seq == 0 {
                return None;
            }
            // 以请求体里的序号为准：共享区里的 request_seq 只用来分配新号，
            // 而请求体才是这一次真正要算的东西
            (*self.header())
                .handled_seq
                .store(req.seq, Ordering::Release);
            Some(req)
        }
    }

    /// 引擎：发布结果。序号必须与收到的一致，TIP 才不会当成过期数据。
    pub fn publish(&self, response: &Response) {
        unsafe {
            std::ptr::write(self.response_ptr(), *response);
            let h = self.header();
            (*h).response_seq.store(response.seq, Ordering::Release);
            SetEvent(self.resp_event);
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        unsafe {
            if !self.view.is_null() {
                UnmapViewOfFile(self.view as *const _);
            }
            if !self.mapping.is_null() {
                CloseHandle(self.mapping);
            }
            close(self.req_event);
            close(self.resp_event);
        }
    }
}

/// 引擎进程的单实例锁。
///
/// TIP 可能在多个宿主进程里同时发现引擎没起（浏览器刚启动、输入法刚切过来），
/// 各自 `spawn` 一个。两个引擎读同一份请求，一个应答被另一个覆盖，排到一半的
/// 候选会莫名其妙变回上次的结果。用命名互斥量把后面那些挡在门外。
///
/// 拿不到锁说明已经有引擎在跑，调用方直接退出即可。
pub struct InstanceGuard {
    mutex: HANDLE,
}

impl InstanceGuard {
    /// 尝试成为唯一实例。已有实例在跑时返回 `None`。
    pub fn try_acquire() -> Option<Self> {
        Self::try_acquire_named("engine")
    }

    /// 按用途取锁。引擎与粘贴板面板各用一把，互不影响。
    pub fn try_acquire_named(role: &str) -> Option<Self> {
        let name = wide(&format!("{}.{role}", namespace()));
        // `CreateMutexW` 只在「已经存在」时把 last error 设成 `ERROR_ALREADY_EXISTS`，
        // 新建成功时**不动**它。不先清零，这个进程里更早某次失败调用留下的
        // 183 就会被当成「已有一份在跑」，于是 `srf tray`、`srf settings`
        // 静默退出，用户看到的是「点了没反应」。必须先 SetLastError(0)。
        unsafe { SetLastError(ERROR_SUCCESS) };
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if mutex.is_null() {
            return None;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            close(mutex);
            return None;
        }
        Some(Self { mutex })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        close(self.mutex);
    }
}

fn close(h: HANDLE) {
    if !h.is_null() {
        unsafe {
            CloseHandle(h);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// windows-sys 的最小封装。只用到这几个调用，直接写签名比引一个抽象层省事。
// ---------------------------------------------------------------------------

#[allow(clippy::upper_case_acronyms)]
type HANDLE = *mut std::ffi::c_void;

const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;
const WAIT_OBJECT_0: u32 = 0;
/// `OpenProcess` 的「同步等待」权限，只用来 `WaitForSingleObject(h, 0)` 探活。
const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;
/// `CreateMutexW` 报告「同名对象已存在」的错误码。
const ERROR_ALREADY_EXISTS: u32 = 183;
/// `SetLastError` 的清零值。用 `ERROR_SUCCESS` 这个名字，调用处读起来才不像魔法数。
const ERROR_SUCCESS: u32 = 0;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileMappingW(
        file: HANDLE,
        attributes: *const std::ffi::c_void,
        protect: u32,
        size_high: u32,
        size_low: u32,
        name: *const u16,
    ) -> HANDLE;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> HANDLE;
    fn MapViewOfFile(
        mapping: HANDLE,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        size: usize,
    ) -> *mut std::ffi::c_void;
    fn UnmapViewOfFile(base: *const std::ffi::c_void) -> i32;
    fn CreateEventW(
        attributes: *const std::ffi::c_void,
        manual: i32,
        initial: i32,
        name: *const u16,
    ) -> HANDLE;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> HANDLE;
    fn SetEvent(event: HANDLE) -> i32;
    fn ResetEvent(event: HANDLE) -> i32;
    fn WaitForSingleObject(handle: HANDLE, millis: u32) -> u32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn CreateMutexW(attributes: *const std::ffi::c_void, owner: i32, name: *const u16) -> HANDLE;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HANDLE;
    fn GetLastError() -> u32;
    fn SetLastError(code: u32);
}

fn create_event(name: &str, manual: bool, initial: bool) -> io::Result<HANDLE> {
    let name = wide(name);
    let h = unsafe {
        CreateEventW(
            std::ptr::null(),
            manual as i32,
            initial as i32,
            name.as_ptr(),
        )
    };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(h)
}

fn open_event(name: &str) -> io::Result<HANDLE> {
    let name = wide(name);
    let h = unsafe { OpenEventW(0x1F0003, 0, name.as_ptr()) }; // EVENT_ALL_ACCESS
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(h)
}

/// 引擎侧的「该退出了」事件。引擎启动时建一次，主循环里每轮看一眼。
///
/// 为什么不用 `taskkill`：设置界面改完配置要引擎重新读，但它可能正握着一个
/// 请求没答完。发个事件让它自己走完这一轮再退出，比强杀干净，也不用猜 PID。
pub fn create_shutdown_event() -> io::Result<HANDLE> {
    create_event(&format!("{}.shutdown", namespace()), true, false)
}

/// 引擎是否收到了退出请求。手动重置事件，读到一次就一直为真，直到引擎退出。
pub fn shutdown_requested(event: HANDLE) -> bool {
    unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
}

/// 让引擎退出（设置界面保存后调用）。引擎没在跑时是空操作。
pub fn request_shutdown() -> bool {
    match open_event(&format!("{}.shutdown", namespace())) {
        Ok(h) => {
            let ok = unsafe { SetEvent(h) } != 0;
            unsafe { CloseHandle(h) };
            ok
        }
        Err(_) => false,
    }
}

/// 引擎退出后清掉退出信号。下次启动的引擎不能被上一次的退出请求立刻打死。
pub fn clear_shutdown(event: HANDLE) {
    unsafe { ResetEvent(event) };
}

/// 请正在运行的引擎退出并等它真正结束（最多 `timeout`），返回是否停掉了一个引擎。
///
/// 同步词库/学习记录/统计之前必须先停引擎：它退出时会把内存里的学习计数与
/// 统计落盘，晚一步就会盖掉刚同步回来的文件。引擎退出前自己也会先保存一次。
pub fn request_shutdown_and_wait(timeout: std::time::Duration) -> bool {
    let shm = match Channel::connect() {
        Ok(shm) => shm,
        Err(_) => return false,
    };
    if !shm.engine_alive() {
        return false;
    }
    let pid = shm.engine_pid();
    drop(shm);
    if !request_shutdown() {
        return false;
    }
    if pid == 0 {
        // 旧版引擎不登记 PID，等一小会儿当作已退。
        std::thread::sleep(timeout.min(std::time::Duration::from_millis(500)));
        return true;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
        let r = WaitForSingleObject(handle, ms);
        CloseHandle(handle);
        r == WAIT_OBJECT_0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IpcCandidate;

    /// 每个用例一个独立命名空间：测试并行跑，同名对象会串台。
    fn ns(tag: &str) -> String {
        format!(r"Local\DLZSRF.test.{}.{}", std::process::id(), tag)
    }

    fn sample_request(n: u64) -> Request {
        let mut r: Request = bytemuck::Zeroable::zeroed();
        r.seq = n;
        r.page_size = 9;
        let text = b"nihao";
        r.composition[..text.len()].copy_from_slice(text);
        r.composition_len = text.len() as u16;
        r
    }

    #[test]
    fn roundtrip_between_two_views() {
        // 同一进程里两个视图模拟 TIP 与引擎：内核对象的语义和跨进程完全一致
        let ns = ns("roundtrip");
        let engine = Channel::create_in(&ns).expect("创建映射");
        let client = Channel::connect_in(&ns).expect("连接映射");

        let seq = client.submit(&sample_request(0));
        assert_eq!(seq, 1, "序号从 1 开始");

        let req = engine.wait_request(1000).expect("应收到请求");
        assert_eq!(req.seq, 1);
        assert_eq!(req.composition_text(), "nihao");

        let mut resp = Response::empty(req.seq);
        resp.count = 1;
        resp.total = 1;
        resp.candidates[0] = IpcCandidate::from_parts("你好", 1.0, 1);
        engine.publish(&resp);

        let got = client.wait_response(1, 1000).expect("应收到响应");
        assert_eq!(got.items().len(), 1);
        assert_eq!(got.items()[0].text(), "你好");
    }

    #[test]
    fn stale_sequence_is_dropped() {
        let ns = ns("stale");
        let engine = Channel::create_in(&ns).expect("创建映射");
        let client = Channel::connect_in(&ns).expect("连接映射");

        let seq = client.submit(&sample_request(0));
        let req = engine.wait_request(1000).expect("应收到请求");
        // 引擎先发布了一个别的序号（模拟更早的请求晚到）
        let mut stale = Response::empty(req.seq + 99);
        stale.count = 0;
        engine.publish(&stale);

        assert!(
            client.wait_response(seq, 200).is_none(),
            "序号不符必须丢弃，不能拿旧结果上屏"
        );
    }

    #[test]
    fn later_client_supersedes_the_earlier_one() {
        let ns = ns("two_clients");
        let engine = Channel::create_in(&ns).expect("创建映射");
        let a = Channel::connect_in(&ns).expect("连接映射");
        let b = Channel::connect_in(&ns).expect("连接映射");

        let seq_a = a.submit(&sample_request(0));
        let seq_b = b.submit(&sample_request(0));
        assert_ne!(seq_a, seq_b, "序号必须在共享区里分配，不能各进程从 1 数起");

        // 请求槽只有一个：连着提两个请求，引擎看到的是后一个（最新输入优先）
        let req = engine.wait_request(1000).expect("应收到请求");
        assert_eq!(req.seq, seq_b, "引擎应该算最新那次请求");
        let mut resp = Response::empty(req.seq);
        resp.count = 1;
        resp.total = 1;
        resp.candidates[0] = IpcCandidate::from_parts("B", 1.0, 0);
        engine.publish(&resp);
        // 再点一次应答灯，模拟引擎处理完第一批后循环回来看新请求
        engine.publish(&resp);

        assert_eq!(
            b.wait_response(seq_b, 300).expect("B 应拿到答案").items()[0].text(),
            "B"
        );
        assert!(
            a.wait_response(seq_a, 50).is_none(),
            "被后一个请求顶掉的客户端不能拿到别人的候选"
        );
    }

    #[test]
    fn sequence_survives_a_fresh_channel() {
        let ns = ns("fresh_channel");
        let engine = Channel::create_in(&ns).expect("创建映射");
        let first = Channel::connect_in(&ns).expect("连接映射");
        let seq1 = first.submit(&sample_request(0));
        let req = engine.wait_request(1000).expect("应收到请求");
        engine.publish(&Response::empty(req.seq));
        drop(first);

        // 重建通道（宿主进程重启 / 引擎重连）：新号必须比旧号大，
        // 否则应答区里那条 seq=1 的旧记录会被当成本次结果
        let second = Channel::connect_in(&ns).expect("连接映射");
        let seq2 = second.submit(&sample_request(0));
        assert!(
            seq2 > seq1,
            "新通道的序号必须接着共享区里的计数: {seq1} → {seq2}"
        );
    }

    #[test]
    fn wait_times_out_without_sender() {
        let client = Channel::create_in(&ns("timeout")).expect("创建映射");
        let started = std::time::Instant::now();
        assert!(client.wait_response(1, 30).is_none());
        assert!(
            started.elapsed().as_millis() >= 25,
            "应真的等待而不是立刻返回"
        );
    }

    #[test]
    fn connect_without_engine_fails_cleanly() {
        // 用一个不存在的名字直接调底层，确认错误路径不会崩
        let name = wide(r"Local\DLZSRF.v1.nonexistent.map");
        let h = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
        assert!(h.is_null(), "不存在的映射必须返回 NULL");
    }

    #[test]
    fn stale_last_error_does_not_block_first_instance() {
        // 进程里更早某次失败调用把 last error 留在 183 时，第一次取锁仍然要成功。
        // 这一条曾经让 `srf tray` / `srf settings` 静默退出：点了没反应，
        // 日志里也没有报错。
        unsafe { SetLastError(ERROR_ALREADY_EXISTS) };
        let first = InstanceGuard::try_acquire_named("last_error_probe");
        assert!(first.is_some(), "last error 残留不该挡住第一次取锁");

        // 真的第二份要挡住
        assert!(
            InstanceGuard::try_acquire_named("last_error_probe").is_none(),
            "同时只允许一份"
        );

        // 放掉之后又能取到，说明锁是跟着句柄走的
        drop(first);
        assert!(
            InstanceGuard::try_acquire_named("last_error_probe").is_some(),
            "释放后要能重新取锁"
        );
    }
}
