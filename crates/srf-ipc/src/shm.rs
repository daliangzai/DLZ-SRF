//! Windows 命名共享内存 + 事件握手。
//!
//! 两个进程（TIP 和引擎）各持一个视图指向同一块页文件内存，用两个命名事件做信号。
//! 协议是"写序号、发事件、等事件、比序号"：
//!
//! ```text
//! TIP:   写 Request{seq=n} → request_seq = n → SetEvent(req) → 等 resp 事件
//! 引擎:  Wait(req) → 读 request_seq → 算 → 写 Response{seq=n} → SetEvent(resp)
//! TIP:   resp 事件到达 → response_seq == n ? 采用 : 丢弃（过期结果）
//! ```
//!
//! 为什么用事件而不是轮询：候选窗要在按键后几毫秒出现，1 ms 轮询一圈就吃掉 100% 的
//! 单核，而 `WaitForSingleObject` 在这个量级上没有可测延迟。序号则解决"打得太快"：
//! 引擎算第 3 个键时用户已经在打第 5 个，旧结果必须丢掉而不是覆盖新结果。
//!
//! 对象放在 `Local\` 命名空间下：只对本会话可见，多用户登录互不干扰，也不需要提权。

use crate::{Request, Response};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

/// 对象名前缀。版本号写进名字：结构布局改了就不会和旧进程串台。
const NS: &str = r"Local\DLZSRF.v1";

/// 头部偏移 0，请求 64，响应 256，整块 4 KiB。
const HEADER_OFF: usize = 0;
const REQUEST_OFF: usize = 64;
const RESPONSE_OFF: usize = 256;
const MAPPING_SIZE: usize = 4096;

const MAGIC: u32 = u32::from_le_bytes(*b"SRFI");
const VERSION: u32 = 1;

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
}

/// 一端通道。持有映射视图和两个事件句柄，`Drop` 时全部关闭。
pub struct Channel {
    mapping: HANDLE,
    view: *mut u8,
    req_event: HANDLE,
    resp_event: HANDLE,
    /// 本端发出的最后一个序号。
    seq: AtomicU64,
}

// 句柄和视图跨线程使用是安全的：所有访问都通过原子字段和显式内存拷贝，
// 没有别名可变的 Rust 引用同时存在。
unsafe impl Send for Channel {}
unsafe impl Sync for Channel {}

impl Channel {
    /// 引擎侧：创建（或接管已存在的）命名对象。
    pub fn create() -> io::Result<Self> {
        Self::create_in(NS)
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
                seq: AtomicU64::new(0),
            };
            // 首次创建时写魔数与版本；已存在时只校验
            let header = ch.header();
            if (*header).magic != MAGIC {
                (*header).magic = MAGIC;
                (*header).version = VERSION;
                (*header).request_seq = AtomicU64::new(0);
                (*header).response_seq = AtomicU64::new(0);
                (*header).handled_seq = AtomicU64::new(0);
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
        Self::connect_in(NS)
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
                seq: AtomicU64::new(0),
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

    fn request_ptr(&self) -> *mut Request {
        unsafe { self.view.add(REQUEST_OFF) as *mut Request }
    }

    fn response_ptr(&self) -> *mut Response {
        unsafe { self.view.add(RESPONSE_OFF) as *mut Response }
    }

    /// TIP：提交一次请求并返回序号。调用方拿着序号去 `wait_response`。
    pub fn submit(&self, request: &Request) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut req = *request;
        req.seq = seq;
        unsafe {
            std::ptr::write(self.request_ptr(), req);
            let h = self.header();
            (*h).request_seq.store(seq, Ordering::Release);
            SetEvent(self.req_event);
        }
        seq
    }

    /// TIP：等引擎处理完。返回的响应序号与 `seq` 不等时丢弃（过期结果）。
    ///
    /// `timeout_ms` 建议 100 ms：超过这个时间说明引擎已经死了，UI 该退回"直接上字母"。
    pub fn wait_response(&self, seq: u64, timeout_ms: u32) -> Option<Response> {
        unsafe {
            if WaitForSingleObject(self.resp_event, timeout_ms) != WAIT_OBJECT_0 {
                return None;
            }
            let h = self.header();
            if (*h).response_seq.load(Ordering::Acquire) != seq {
                return None;
            }
            let resp = std::ptr::read(self.response_ptr());
            Some(resp)
        }
    }

    /// 引擎：等下一次请求。超时返回 `None`，让调用方能检查退出标志。
    pub fn wait_request(&self, timeout_ms: u32) -> Option<Request> {
        unsafe {
            if WaitForSingleObject(self.req_event, timeout_ms) != WAIT_OBJECT_0 {
                return None;
            }
            let h = self.header();
            let seq = (*h).request_seq.load(Ordering::Acquire);
            if seq == 0 {
                return None;
            }
            let req = std::ptr::read(self.request_ptr());
            (*h).handled_seq.store(seq, Ordering::Release);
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
        let name = wide(&format!("{NS}.engine"));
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
/// `CreateMutexW` 报告「同名对象已存在」的错误码。
const ERROR_ALREADY_EXISTS: u32 = 183;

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
    fn WaitForSingleObject(handle: HANDLE, millis: u32) -> u32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn CreateMutexW(attributes: *const std::ffi::c_void, owner: i32, name: *const u16) -> HANDLE;
    fn GetLastError() -> u32;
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
            client.wait_response(seq, 1000).is_none(),
            "序号不符必须丢弃，不能拿旧结果上屏"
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
}

