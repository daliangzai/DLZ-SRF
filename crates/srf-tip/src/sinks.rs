//! 两个被动通知：组字被应用终止、文档焦点换了。
//!
//! 组字被应用终止时只把 TIP 的内存状态拉回和文档一致；文档焦点换了时如果还留着
//! 组字，主动把它从旧文档里撤掉——只清内存的话，多数应用会把失焦的组字固化成
//! 正文，刚打的拼音就留在文档里像上了屏。
//! 不做的话还会出现「文档里的拼音已经没了，TIP 还以为在组字」这种状态错位：
//! 下一个按键会去更新一个失效的组字对象，然后整条输入链断掉。

use windows::Win32::UI::TextServices::{
    ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfDocumentMgr,
    ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl,
};
use windows::core::{Ref, Result, implement};

use crate::state::Shared;

/// 文档侧结束了组字（焦点切走、应用自己清了输入）。
#[implement(ITfCompositionSink, Agile = false)]
pub struct CompositionSink {
    state: Shared,
}

impl CompositionSink {
    pub fn new(state: Shared) -> Self {
        Self { state }
    }
}

impl ITfCompositionSink_Impl for CompositionSink_Impl {
    fn OnCompositionTerminated(&self, _ec: u32, _composition: Ref<ITfComposition>) -> Result<()> {
        // 用 try_borrow：这个回调可能在 TIP 自己正在改状态时被同步调进来。
        // 硬取可变借用会 panic，而 panic 穿过 COM 边界会直接结束宿主进程。
        if let Ok(mut st) = self.state.try_borrow_mut() {
            crate::log::log("组字被应用终止");
            st.reset_composition();
        }
        Ok(())
    }
}

/// 文档管理器焦点变化。同一窗口里从输入框 A 点到输入框 B 时只有这里会响。
#[implement(ITfThreadMgrEventSink, Agile = false)]
pub struct DocumentSink {
    state: Shared,
}

impl DocumentSink {
    pub fn new(state: Shared) -> Self {
        Self { state }
    }
}

impl ITfThreadMgrEventSink_Impl for DocumentSink_Impl {
    fn OnInitDocumentMgr(&self, _dim: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _dim: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(&self, focus: Ref<ITfDocumentMgr>, _previous: Ref<ITfDocumentMgr>) -> Result<()> {
        crate::log::log(if focus.as_ref().is_some() {
            "文档焦点 → 新文档"
        } else {
            "文档焦点 → 清空（离开输入框）"
        });
        if let Ok(mut st) = self.state.try_borrow_mut() {
            // 文档焦点换了：旧文档里如果还留着组字，主动把它清掉再收状态。
            // 只清内存的话，多数应用会把失焦的组字直接固化成正文，刚打的
            // 拼音就留在文档里像上了屏。
            st.discard_composition();
        }
        Ok(())
    }

    fn OnPushContext(
        &self,
        _context: Ref<windows::Win32::UI::TextServices::ITfContext>,
    ) -> Result<()> {
        Ok(())
    }

    fn OnPopContext(
        &self,
        _context: Ref<windows::Win32::UI::TextServices::ITfContext>,
    ) -> Result<()> {
        Ok(())
    }
}
