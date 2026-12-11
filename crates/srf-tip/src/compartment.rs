//! 中英文开关：TSF 的「键盘打开/关闭」隔间。
//!
//! 系统用 `GUID_COMPARTMENT_KEYBOARD_OPENCLOSE` 记录当前输入法是中文还是英文。
//! 用户按 Ctrl+Space 或点任务栏的「中/英」时，系统改的就是这个隔间；输入法必须
//! 跟着变，否则会出「任务栏显示中文、按键却全被当成英文放过去」的情况。
//!
//! 隔间挂在线程管理器上，所以同一窗口里的每个上下文看到的是同一个状态。

use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::TextServices::{
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, ITfCompartment, ITfCompartmentEventSink,
    ITfCompartmentEventSink_Impl, ITfCompartmentMgr, ITfSource, ITfThreadMgr,
};
use windows::core::{GUID, Interface, Result, implement};

/// 线程级的中英文隔间。
pub fn thread_compartment(tm: &ITfThreadMgr) -> Option<ITfCompartment> {
    let mgr: ITfCompartmentMgr = tm.cast().ok()?;
    unsafe { mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) }.ok()
}

/// 读当前值。没设置过返回 `None`。
pub fn is_open(comp: &ITfCompartment) -> Option<bool> {
    let value = unsafe { comp.GetValue() }.ok()?;
    unsafe {
        let v = &value.Anonymous.Anonymous;
        if v.vt == VT_I4 {
            Some(v.Anonymous.lVal != 0)
        } else {
            None
        }
    }
}

/// 写当前值。
pub fn set_open(comp: &ITfCompartment, open: bool) {
    let value = VARIANT::from(i32::from(open));
    let _ = unsafe { comp.SetValue(0, &value) };
}

/// 监听隔间变化，把新值写回状态。
#[implement(ITfCompartmentEventSink, Agile = false)]
pub struct OpenCloseSink {
    state: crate::state::Shared,
}

impl OpenCloseSink {
    pub fn new(state: crate::state::Shared) -> Self {
        Self { state }
    }
}

impl ITfCompartmentEventSink_Impl for OpenCloseSink_Impl {
    fn OnChange(&self, rguid: *const GUID) -> Result<()> {
        if rguid.is_null() || unsafe { *rguid } != GUID_COMPARTMENT_KEYBOARD_OPENCLOSE {
            return Ok(());
        }
        // try_borrow：隔间变化可能在 TIP 正改状态时同步回调进来，panic 会终止宿主进程
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.reload_open();
        }
        Ok(())
    }
}

/// 挂上监听，返回 cookie。卸载时用它解开。
pub fn advise(
    tm: &ITfThreadMgr,
    state: crate::state::Shared,
) -> Option<(ITfCompartmentEventSink, u32)> {
    let source: ITfSource = tm.cast().ok()?;
    let sink: ITfCompartmentEventSink = OpenCloseSink::new(state).into();
    let cookie = unsafe { source.AdviseSink(&ITfCompartmentEventSink::IID, &sink) }.ok()?;
    Some((sink, cookie))
}

/// 解开监听。
pub fn unadvise(tm: &ITfThreadMgr, cookie: u32) {
    if let Ok(source) = tm.cast::<ITfSource>() {
        let _ = unsafe { source.UnadviseSink(cookie) };
    }
}
