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
    pub score: f32,
    pub len: u16,
    /// 这个候选吃掉了输入前缀的多少字节。等于输入长度是正常候选；
    /// 小于就是段落候选，选中它只上屏这一段。
    pub consumed: u16,
    /// 来源标记，与 `srf_engine::CandidateKind::as_str` 对应的稳定编号。
    pub kind: u8,
    pub _pad: [u8; 3],
}

impl IpcCandidate {
    pub fn from_parts(text: &str, score: f32, kind: u8) -> Self {
        Self::with_consumed(text, score, kind, 0)
    }

    pub fn with_consumed(text: &str, score: f32, kind: u8, consumed: usize) -> Self {
        let mut buf = [0u8; 96];
        let bytes = text.as_bytes();
        let n = bytes.len().min(93);
        buf[..n].copy_from_slice(&bytes[..n]);
        Self {
            text: buf,
            score,
            len: n as u16,
            consumed: consumed.min(u16::MAX as usize) as u16,
            kind,
            _pad: [0; 3],
        }
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.text[..self.len as usize]).unwrap_or("")
    }
}

pub const MAX_CANDIDATES: usize = 64;
pub const MAX_COMPOSITION: usize = 128;
/// 学习消息里「上一个词」的最大字节数。
pub const MAX_PREVIOUS: usize = 96;

/// 请求类型。
///
/// 一个共享区同时承载两种消息，靠 `op` 区分。好处是学习不需要第二条通道，
/// 坏处是共享区布局改了就得升版本号——跨进程结构没有向后兼容的余地。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// 查候选。
    Candidates = 0,
    /// 记录一次上屏，供引擎更新词频。
    Learn = 1,
    /// 记录一次上屏的用时，供引擎累加输入统计。
    ///
    /// 与 `Learn` 分开是因为两者不同步：学习可以关，统计可以关，
    /// 关掉其中一个不该顺手带走另一个。
    Stats = 2,
    /// 记录「这串字是用哪段拼音打的」，供引擎自造词。
    ///
    /// 单独一条消息而不是塞进 `Learn`：`Learn` 已经占了 `composition`（上屏文本）
    /// 和 `previous`（上一个词）两个缓冲，再往里塞拼音就得改共享区布局、升版本号。
    /// 拆成两条消息则一份布局都不用动—— `Learn` 照旧学词频，这一条只学读音。
    LearnPhrase = 3,
    /// 候选手动调权：右键候选窗提升/降低某个词的权重。
    ///
    /// `composition` 放候选文本，`page_start` 当方向（1 提升，0 降低）。
    AdjustWeight = 4,
}

impl Op {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Learn,
            2 => Self::Stats,
            3 => Self::LearnPhrase,
            4 => Self::AdjustWeight,
            _ => Self::Candidates,
        }
    }
}

/// TIP → 引擎。
///
/// 显式补齐到 8 字节边界：`bytemuck::Pod` 不允许隐式填充，而隐式填充在不同编译器
/// 版本间可能变化，跨进程共享内存不能赌。
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct Request {
    /// 自增序号，响应必须带着同一个序号回来。
    pub seq: u64,
    /// 请求类型，见 [`Op`]。
    pub op: u8,
    pub _pad0: [u8; 7],
    /// 当前输入串长度（字节）。
    pub composition_len: u16,
    /// 上一个上屏词的字节数，只有 `Learn` 用。
    pub previous_len: u16,
    /// 当前页起始候选下标。
    pub page_start: u16,
    /// 每页候选数。
    pub page_size: u16,
    /// 光标屏幕坐标（物理像素），候选窗据此定位。
    pub caret_x: i32,
    pub caret_y: i32,
    pub caret_h: i32,
    /// 这次组字从第一个字母到上屏花了多少毫秒，只有 `Stats` 用。
    pub elapsed_ms: u16,
    pub _pad1: [u8; 2],
    /// 前台窗口句柄。
    pub target_hwnd: u64,
    /// 当前输入串（小写字母）。
    pub composition: [u8; MAX_COMPOSITION],
    /// 上一个上屏的词，`Learn` 用它算搭配。
    pub previous: [u8; MAX_PREVIOUS],
}

impl Request {
    /// 当前输入串。
    pub fn composition_text(&self) -> &str {
        let n = (self.composition_len as usize).min(MAX_COMPOSITION);
        std::str::from_utf8(&self.composition[..n]).unwrap_or("")
    }

    /// 写入输入串。超过容量的部分截断在字符边界上，不会切出半个 UTF-8。
    pub fn set_composition(&mut self, text: &str) {
        let (n, bytes) = fit_bytes(text, MAX_COMPOSITION);
        self.composition[..n].copy_from_slice(&bytes[..n]);
        self.composition_len = n as u16;
    }

    /// 上一个上屏的词。
    pub fn previous_text(&self) -> Option<&str> {
        let n = (self.previous_len as usize).min(MAX_PREVIOUS);
        if n == 0 {
            return None;
        }
        std::str::from_utf8(&self.previous[..n]).ok()
    }

    pub fn set_previous(&mut self, text: &str) {
        let (n, bytes) = fit_bytes(text, MAX_PREVIOUS);
        self.previous[..n].copy_from_slice(&bytes[..n]);
        self.previous_len = n as u16;
    }

    /// 造一条候选请求。序号由 `Channel::submit` 填。
    pub fn candidates(input: &str, page_start: usize, page_size: usize) -> Self {
        let mut req = Request::zeroed();
        req.op = Op::Candidates as u8;
        req.set_composition(input);
        req.page_start = page_start.min(u16::MAX as usize) as u16;
        req.page_size = page_size.min(u16::MAX as usize) as u16;
        req
    }

    /// 造一条学习消息。序号由 `Channel::submit` 填。
    pub fn learn(chosen: &str, previous: Option<&str>) -> Self {
        let mut req = Request::zeroed();
        req.op = Op::Learn as u8;
        req.set_composition(chosen);
        if let Some(prev) = previous {
            req.set_previous(prev);
        }
        req
    }

    /// 造一条统计消息：这次上屏的内容与用时。序号由 `Channel::submit` 填。
    ///
    /// 字数不在这里数：引擎拿到的就是上屏文本，由它决定怎么算，
    /// 这样「TIP 数 4 个、引擎记 3 个」的错位不会发生。
    pub fn stats(text: &str, elapsed_ms: u32) -> Self {
        let mut req = Request::zeroed();
        req.op = Op::Stats as u8;
        req.set_composition(text);
        req.elapsed_ms = elapsed_ms.min(u16::MAX as u32) as u16;
        req
    }

    /// 造一条自造词消息：上屏的字 + 打它的拼音。
    ///
    /// 缓冲是复用的：`composition` 放拼音，`previous` 放上屏文本。拼音最长
    /// 128 字节（约 21 个音节），上屏文本最长 96 字节（32 个汉字），都够用。
    pub fn learn_phrase(text: &str, pinyin: &str) -> Self {
        let mut req = Request::zeroed();
        req.op = Op::LearnPhrase as u8;
        req.set_composition(pinyin);
        req.set_previous(text);
        req
    }

    /// 造一条调权消息：候选文本 + 提升/降低。
    pub fn adjust_weight(text: &str, raise: bool) -> Self {
        let mut req = Request::zeroed();
        req.op = Op::AdjustWeight as u8;
        req.set_composition(text);
        req.page_start = u16::from(raise);
        req
    }

    /// 调权消息里的候选文本。
    pub fn adjust_word(&self) -> &str {
        self.composition_text()
    }

    /// 调权方向：true 提升，false 降低。与 [`Request::adjust_weight`] 对应。
    pub fn adjust_raise(&self) -> bool {
        self.op == Op::AdjustWeight as u8 && self.page_start != 0
    }

    /// 自造词消息里的拼音。
    pub fn phrase_pinyin(&self) -> &str {
        self.composition_text()
    }

    /// 自造词消息里上屏的字。
    pub fn phrase_text(&self) -> &str {
        self.previous_text().unwrap_or("")
    }
}

/// 把字符串截到 `cap` 字节以内存进定长缓冲，切点落在字符边界上。
fn fit_bytes(text: &str, cap: usize) -> (usize, &[u8]) {
    let bytes = text.as_bytes();
    let mut n = bytes.len().min(cap);
    while n > 0 && !text.is_char_boundary(n) {
        n -= 1;
    }
    (n, bytes)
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
        assert_eq!(std::mem::size_of::<IpcCandidate>(), 108);
        assert_eq!(std::mem::size_of::<Response>(), 6928);
        assert_eq!(std::mem::size_of::<Request>(), 272);
        assert_eq!(std::mem::align_of::<Request>(), 8);
        assert_eq!(std::mem::size_of::<Request>() % 8, 0, "必须是 8 字节整数倍");
        assert_eq!(std::mem::size_of::<Response>() % 8, 0);
        // 请求区（64 起）不能压到响应区（384 起）
        assert!(64 + std::mem::size_of::<Request>() <= 384);
        // 响应区必须落在映射区（16 KiB）内
        assert!(384 + std::mem::size_of::<Response>() <= 16384);
    }

    #[test]
    fn learn_message_carries_both_words() {
        let req = Request::learn("你好", Some("说"));
        assert_eq!(req.op, Op::Learn as u8);
        assert_eq!(req.composition_text(), "你好");
        assert_eq!(req.previous_text(), Some("说"));
        let req = Request::learn("世界", None);
        assert_eq!(req.previous_text(), None);
    }

    #[test]
    fn candidate_message_carries_paging() {
        let req = Request::candidates("nihao", 9, 9);
        assert_eq!(req.op, Op::Candidates as u8);
        assert_eq!(req.composition_text(), "nihao");
        assert_eq!(req.page_start, 9);
        assert_eq!(req.page_size, 9);
    }

    #[test]
    fn stats_message_carries_text_and_time() {
        let req = Request::stats("你好", 4321);
        assert_eq!(req.op, Op::Stats as u8);
        assert_eq!(req.composition_text(), "你好");
        assert_eq!(req.elapsed_ms, 4321);
        // 超过 u16 的用时截断，不让它回绕成一个很小的值
        assert_eq!(Request::stats("你好", 90_000).elapsed_ms, u16::MAX);
    }

    #[test]
    fn phrase_message_carries_text_and_pinyin() {
        let req = Request::learn_phrase("张三丰", "zhangsanfeng");
        assert_eq!(req.op, Op::LearnPhrase as u8);
        assert_eq!(req.phrase_pinyin(), "zhangsanfeng");
        assert_eq!(req.phrase_text(), "张三丰");
        // 两条学习消息共用一块缓冲，不能互相踩
        assert_eq!(req.composition_text(), "zhangsanfeng");
    }

    #[test]
    fn empty_response_has_no_items() {
        let r = Response::empty(7);
        assert_eq!(r.seq, 7);
        assert!(r.items().is_empty());
    }

    #[test]
    fn adjust_weight_message_roundtrips() {
        let up = Request::adjust_weight("你好", true);
        assert_eq!(up.op, Op::AdjustWeight as u8);
        assert_eq!(Op::from_u8(up.op), Op::AdjustWeight);
        assert_eq!(up.adjust_word(), "你好");
        assert!(up.adjust_raise());
        let down = Request::adjust_weight("你好", false);
        assert_eq!(down.adjust_word(), "你好");
        assert!(!down.adjust_raise());
    }
}
