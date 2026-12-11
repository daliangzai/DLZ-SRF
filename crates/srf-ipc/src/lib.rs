//! 进程间通信：TIP ↔ 引擎 ↔ UI。
//!
//! 为什么不用管道传结构体：候选窗要在按键后 8 ms 内出现，一次往返里塞 JSON 解析
//! 就吃掉 2 ms。所以走两块共享内存：
//!
//! * **请求块**：TIP 写入当前输入串与光标位置，带一个自增序号。
//! * **响应块**：引擎写入候选列表，回写同一个序号。
//!
//! 两边都是定长结构，`bytemuck` 直接按字节映射，无序列化、无分配。序号用来丢弃过期响应：
//! 你打字快的时候引擎算完第 3 个键，用户已经在打第 5 个，旧结果不能上屏。
//!
//! P1 先用纯内存版本 + 文件后备，等 TIP 跑通再换成真正的 `CreateFileMapping`。
//! 接口保持不变，换实现不影响调用方。

use bytemuck::{Pod, Zeroable};

#[cfg(windows)]
pub mod shm;

/// 一个候选。文本定长，避免跨进程传指针。
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct IpcCandidate {
    /// UTF-8 文本，`len` 是有效字节数。
    pub text: [u8; 96],
    pub len: u16,
    /// 来源标记，与 `srf_engine::CandidateKind::as_str` 对应的稳定编号。
    pub kind: u8,
    pub _pad: u8,
    pub score: f32,
}

impl IpcCandidate {
    pub fn from_parts(text: &str, score: f32, kind: u8) -> Self {
        let mut buf = [0u8; 96];
        let bytes = text.as_bytes();
        let n = bytes.len().min(93);
        buf[..n].copy_from_slice(&bytes[..n]);
        Self {
            text: buf,
            len: n as u16,
            kind,
            _pad: 0,
            score,
        }
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.text[..self.len as usize]).unwrap_or("")
    }
}

pub const MAX_CANDIDATES: usize = 32;
pub const MAX_COMPOSITION: usize = 128;

/// TIP → 引擎。
///
/// 显式补 `_pad` 到 8 字节边界：`bytemuck::Pod` 不允许隐式填充，而隐式填充在不同编译器
/// 版本间可能变化，跨进程共享内存不能赌。
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct Request {
    /// 自增序号，响应必须带着同一个序号回来。
    pub seq: u64,
    /// 当前输入串（小写字母）。
    pub composition: [u8; MAX_COMPOSITION],
    pub composition_len: u16,
    /// 当前页起始候选下标。
    pub page_start: u16,
    /// 每页候选数。
    pub page_size: u16,
    pub _pad0: u16,
    /// 光标屏幕坐标（物理像素），候选窗据此定位。
    pub caret_x: i32,
    pub caret_y: i32,
    pub caret_h: i32,
    pub _pad1: u32,
    /// 前台窗口句柄。
    pub target_hwnd: u64,
}

impl Request {
    /// 当前输入串。
    pub fn composition_text(&self) -> &str {
        let n = (self.composition_len as usize).min(MAX_COMPOSITION);
        std::str::from_utf8(&self.composition[..n]).unwrap_or("")
    }

    /// 写入输入串。超过容量的部分截断在字符边界上，不会切出半个 UTF-8。
    pub fn set_composition(&mut self, text: &str) {
        let bytes = text.as_bytes();
        let mut n = bytes.len().min(MAX_COMPOSITION);
        while n > 0 && !text.is_char_boundary(n) {
            n -= 1;
        }
        self.composition[..n].copy_from_slice(&bytes[..n]);
        self.composition_len = n as u16;
    }
}

/// 引擎 → TIP。
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct Response {
    /// 与请求的 `seq` 相同；不等则说明是过期结果。
    pub seq: u64,
    pub count: u16,
    /// 总候选数（用于判断有没有下一页）。
    pub total: u16,
    pub _pad: u32,
    pub candidates: [IpcCandidate; MAX_CANDIDATES],
}

impl Response {
    pub fn empty(seq: u64) -> Self {
        Self {
            seq,
            count: 0,
            total: 0,
            _pad: 0,
            candidates: [IpcCandidate::zeroed(); MAX_CANDIDATES],
        }
    }

    pub fn items(&self) -> &[IpcCandidate] {
        &self.candidates[..self.count as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_roundtrip() {
        let c = IpcCandidate::from_parts("你好", 1.5, 1);
        assert_eq!(c.text(), "你好");
        assert_eq!(c.kind, 1);
        assert_eq!(c.score, 1.5);
    }

    #[test]
    fn long_text_is_truncated_not_corrupted() {
        let long = "字".repeat(100);
        let c = IpcCandidate::from_parts(&long, 0.0, 0);
        assert_eq!(c.text().chars().count(), 31, "截断落在字符边界上");
    }

    #[test]
    fn sizes_are_stable() {
        // 这两个结构在跨进程传，布局变化会静默错位
        assert_eq!(std::mem::size_of::<IpcCandidate>(), 104);
        assert_eq!(std::mem::size_of::<Response>(), 3344);
        assert_eq!(std::mem::size_of::<Request>(), 168);
        assert_eq!(std::mem::align_of::<Request>(), 8);
        assert_eq!(std::mem::size_of::<Request>() % 8, 0, "必须是 8 字节整数倍");
        assert_eq!(std::mem::size_of::<Response>() % 8, 0);
    }

    #[test]
    fn empty_response_has_no_items() {
        let r = Response::empty(7);
        assert_eq!(r.seq, 7);
        assert!(r.items().is_empty());
    }
}
