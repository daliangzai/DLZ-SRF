//! DLZ-SRF 的 TSF 文本服务（TIP）。
//!
//! 这个 DLL 只做三件事：接键、管组字、显示候选。分词、排序、词库都在引擎进程里，
//! 通过共享内存交换候选（见 `source`）。这样一来，记事本、浏览器、编辑器各自加载
//! 的只是几百 KB 的薄层，词库只占一份内存。
//!
//! 设计上刻意不做 IMM32 兼容：搜狗 13.10 本身也只有 TSF 条目，放弃 IMM32 不减少
//! 任何可用的应用。

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::ffi::c_void;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, FALSE, HINSTANCE, TRUE,
};
use windows::Win32::System::Com::IClassFactory;
use windows::Win32::System::Com::IClassFactory_Impl;
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows::Win32::UI::TextServices::{
    ITfCompositionSink, ITfContext, ITfDisplayAttributeProvider, ITfKeyEventSink,
    ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfSource, ITfTextInputProcessor,
    ITfTextInputProcessor_Impl, ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl,
    ITfThreadMgr, ITfThreadMgrEventSink,
};
use windows::core::{
    BOOL, Error, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, Ref, Result, implement,
};

mod compartment;
mod display;
mod edit;
pub(crate) use srf_ui::keys;
pub mod log;
mod register;
mod sinks;
pub mod source;
mod state;

pub use display::GUID_ATTR;
pub use register::{clsid_key, clsid_string, module_path, register, unregister};

/// TIP 的 CLSID。
pub const CLSID_SRF: GUID = GUID::from_u128(0x2f7c2a10_5b6d_4e8f_9a21_7c3d5e6f8a90);

/// 语言配置文件的 GUID（同一个 CLSID 可以挂多种输入方案）。
pub const GUID_PROFILE: GUID = GUID::from_u128(0x9d4e1b62_7c3a_4f58_b0d1_2e6a9c7b4f35);

thread_local! {
    /// 候选窗的点击回调是全局函数指针，靠这个线程局部量找到当前 TIP 状态。
    static CURRENT: RefCell<Option<state::Shared>> = const { RefCell::new(None) };
}

fn on_pick(index: usize) {
    CURRENT.with(|slot| {
        if let Some(shared) = slot.borrow().as_ref()
            && let Ok(mut st) = shared.try_borrow_mut()
        {
            // try_borrow 失败只可能是「正在处理别的按键」，点一下没反应比崩进程好
            st.pick(index);
        }
    });
}

fn on_weight(index: usize, raise: bool) {
    CURRENT.with(|slot| {
        if let Some(shared) = slot.borrow().as_ref()
            && let Ok(mut st) = shared.try_borrow_mut()
        {
            st.adjust_weight(index, raise);
        }
    });
}

/// 右键候选窗打开设置/关于前：把当前组字从文档里撤掉，不留拼音。
fn on_dismiss() {
    CURRENT.with(|slot| {
        if let Some(shared) = slot.borrow().as_ref()
            && let Ok(mut st) = shared.try_borrow_mut()
        {
            crate::log::log("打开设置前撤销组字");
            st.discard_composition();
        }
    });
}

/// 文本服务本体。
#[implement(ITfTextInputProcessor, ITfTextInputProcessorEx, Agile = false)]
pub struct TextService {
    state: state::Shared,
}

impl TextService {
    fn new() -> Self {
        Self {
            state: state::new_shared(),
        }
    }

    fn activate(&self, ptim: Ref<ITfThreadMgr>, tid: u32) -> Result<()> {
        // 引擎客户端的日志接到 TIP 的文件日志上：引擎拉不起来时那几行是唯一线索
        crate::source::install_logger();
        // 带上 DLL 路径：同一台机器上装过好几版，只有路径能说明宿主加载的是哪一版
        log::log(format!(
            "ActivateEx 进入 tid={tid} 模块={}",
            register::module_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "?".into())
        ));
        let tm = match ptim.ok() {
            Ok(tm) => tm.clone(),
            Err(e) => {
                log::log(format!("ActivateEx 拿不到线程管理器 {}", e.code()));
                return Err(e);
            }
        };
        {
            let mut st = self.state.borrow_mut();
            st.thread_mgr = Some(tm.clone());
            st.client_id = tid;
        }

        // 键盘回调是另一个 COM 对象，和 TIP 共享同一份状态
        let sink: ITfKeyEventSink = KeySink {
            state: self.state.clone(),
        }
        .into();
        let keystroke: ITfKeystrokeMgr = match tm.cast() {
            Ok(k) => k,
            Err(e) => {
                log::log(format!("ActivateEx 转 ITfKeystrokeMgr 失败 {}", e.code()));
                return Err(e);
            }
        };
        let advised = unsafe { keystroke.AdviseKeyEventSink(tid, &sink, true) };
        log::log_result("AdviseKeyEventSink", &advised);
        advised?;
        self.state.borrow_mut().key_sink = Some(sink);

        // 中英文状态：没设置过就按打开处理，和搜狗一样默认中文
        let comp = compartment::thread_compartment(&tm);
        match &comp {
            Some(comp) => {
                match compartment::is_open(comp) {
                    Some(open) => self.state.borrow_mut().open = open,
                    None => compartment::set_open(comp, true),
                }
                if let Some((_sink, cookie)) = compartment::advise(&tm, self.state.clone()) {
                    let mut st = self.state.borrow_mut();
                    st.compartment = Some(comp.clone());
                    st.sink_cookie = Some(cookie);
                }
                log::log("中英文隔间已接上");
            }
            None => log::log("拿不到中英文隔间（不影响打字）"),
        }

        // 全角状态跟着共享区走：别的窗口切过就是全局切过了
        {
            let mut st = self.state.borrow_mut();
            if let Some(on) = st.engine.full_width() {
                st.full_width = on;
                log::log(format!(
                    "全角状态同步为 {}",
                    if on { "全角" } else { "半角" }
                ));
            }
        }

        CURRENT.with(|slot| *slot.borrow_mut() = Some(self.state.clone()));
        srf_ui::set_pick_handler(Some(on_pick));
        srf_ui::set_weight_handler(Some(on_weight));
        srf_ui::set_dismiss_handler(Some(on_dismiss));

        // 组字被应用终止、文档焦点切换：两个被动通知，只用来同步内存状态
        {
            let comp_sink: ITfCompositionSink =
                sinks::CompositionSink::new(self.state.clone()).into();
            let doc_sink: ITfThreadMgrEventSink =
                sinks::DocumentSink::new(self.state.clone()).into();
            match tm.cast::<ITfSource>() {
                Ok(source) => {
                    match unsafe { source.AdviseSink(&ITfThreadMgrEventSink::IID, &doc_sink) } {
                        Ok(cookie) => {
                            let mut st = self.state.borrow_mut();
                            st.doc_cookie = Some(cookie);
                        }
                        Err(err) => log::log(format!("AdviseSink(文档焦点) 失败 {}", err.code())),
                    }
                }
                Err(err) => log::log(format!("线程管理器转 ITfSource 失败 {}", err.code())),
            }
            let mut st = self.state.borrow_mut();
            st.comp_sink = Some(comp_sink);
            st.doc_sink = Some(doc_sink);
        }

        // 提前把引擎拉起来，等用户真正开始打字时词库已经读完
        let engine = self.state.borrow().engine.clone();
        engine.ensure();
        // 托盘是设置界面的常规入口，跟着输入法一起起一份（单实例锁挡重复）。
        // 配置里关掉了图标就不拉——设置入口改成右键候选窗。
        let tray_icon = self.state.borrow().settings.app.tray_icon;
        engine.ensure_tray(tray_icon);
        Ok(())
    }

    fn deactivate(&self) -> Result<()> {
        log::log("Deactivate");
        let mut st = self.state.borrow_mut();
        if let Some(tm) = st.thread_mgr.clone() {
            if st.key_sink.is_some()
                && let Ok(keystroke) = tm.cast::<ITfKeystrokeMgr>()
            {
                unsafe {
                    let _ = keystroke.UnadviseKeyEventSink(st.client_id);
                }
            }
            if let Some(cookie) = st.sink_cookie.take() {
                compartment::unadvise(&tm, cookie);
            }
            if let Some(cookie) = st.doc_cookie.take()
                && let Ok(source) = tm.cast::<ITfSource>()
            {
                let _ = unsafe { source.UnadviseSink(cookie) };
            }
        }
        st.key_sink = None;
        st.doc_sink = None;
        st.comp_sink = None;
        // 卸载/切走前先把文档里的组字撤掉，别让拼音固化成正文
        st.discard_composition();
        st.thread_mgr = None;
        st.context = None;
        st.compartment = None;
        st.composition = None;
        st.caret = None;
        st.pending_pair = None;
        st.pending_caret_fix = None;
        st.synthetic_arrows.clear();
        st.committed_prefix.clear();
        drop(st);
        CURRENT.with(|slot| *slot.borrow_mut() = None);
        srf_ui::set_pick_handler(None);
        srf_ui::set_weight_handler(None);
        srf_ui::set_dismiss_handler(None);
        Ok(())
    }
}

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Ref<ITfThreadMgr>, tid: u32) -> Result<()> {
        self.get_impl().activate(ptim, tid)
    }

    fn Deactivate(&self) -> Result<()> {
        self.get_impl().deactivate()
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Ref<ITfThreadMgr>, tid: u32, _dwflags: u32) -> Result<()> {
        self.get_impl().activate(ptim, tid)
    }
}

/// 键盘事件接收器。状态和 TIP 共享。
#[implement(ITfKeyEventSink, Agile = false)]
pub struct KeySink {
    state: state::Shared,
}

impl ITfKeyEventSink_Impl for KeySink_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        // 回调里一律 try_borrow：万一状态正被占用，宁可这次不处理，
        // 也不能让 RefCell panic 穿过 COM 边界终止宿主进程
        if let Ok(mut st) = self.get_impl().state.try_borrow_mut() {
            if fforeground.as_bool() {
                crate::log::log("获得焦点（键事件通道已连通）");
            } else {
                crate::log::log("失去焦点");
            }
            st.focus_changed(fforeground.as_bool());
        }
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        _pic: Ref<ITfContext>,
        wparam: windows::Win32::Foundation::WPARAM,
        _lparam: windows::Win32::Foundation::LPARAM,
    ) -> Result<BOOL> {
        let vk = wparam.0 as u32;
        let eat = self
            .get_impl()
            .state
            .try_borrow_mut()
            .map(|mut st| {
                // 自己用 SendInput 注入的方向键：直接放行给宿主挪光标，
                // 不能落进组字逻辑（快打时可能刚好有组字在）。这里只检查不消费，
                // 留给 OnKeyDown 里的 handle_vk_inner 正式消费。
                if matches!(vk, 0x25 | 0x27) && st.has_synthetic_arrow(vk) {
                    return false;
                }
                st.would_eat(vk) || st.wants_key_down(vk)
            })
            .unwrap_or(false);
        Ok(BOOL::from(eat))
    }

    fn OnTestKeyUp(
        &self,
        _pic: Ref<ITfContext>,
        wparam: windows::Win32::Foundation::WPARAM,
        _lparam: windows::Win32::Foundation::LPARAM,
    ) -> Result<BOOL> {
        let vk = wparam.0 as u32;
        let want = self
            .get_impl()
            .state
            .try_borrow()
            .map(|st| st.wants_key_up(vk))
            .unwrap_or(false);
        Ok(BOOL::from(want))
    }

    fn OnKeyDown(
        &self,
        pic: Ref<ITfContext>,
        wparam: windows::Win32::Foundation::WPARAM,
        _lparam: windows::Win32::Foundation::LPARAM,
    ) -> Result<BOOL> {
        let Some(ctx) = pic.as_ref() else {
            crate::log::log(format!(
                "OnKeyDown 0x{:02X} 没有上下文，放行",
                wparam.0 as u32
            ));
            return Ok(FALSE);
        };
        let vk = wparam.0 as u32;
        let ate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match self.get_impl().state.try_borrow_mut() {
                Ok(mut st) => st.handle_vk(ctx, vk),
                Err(_) => false,
            }
        }))
        .unwrap_or(false);
        Ok(BOOL::from(ate))
    }

    fn OnKeyUp(
        &self,
        _pic: Ref<ITfContext>,
        wparam: windows::Win32::Foundation::WPARAM,
        _lparam: windows::Win32::Foundation::LPARAM,
    ) -> Result<BOOL> {
        let vk = wparam.0 as u32;
        let ate = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match self.get_impl().state.try_borrow_mut() {
                Ok(mut st) => st.handle_key_up(vk),
                Err(_) => false,
            }
        }))
        .unwrap_or(false);
        Ok(BOOL::from(ate))
    }

    fn OnPreservedKey(&self, _pic: Ref<ITfContext>, _rguid: *const GUID) -> Result<BOOL> {
        Ok(FALSE)
    }
}

/// 类工厂。同一个 CLSID 既提供输入法本体，也提供显示属性。
#[implement(IClassFactory, Agile = false)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        unsafe {
            if riid.is_null() || ppvobject.is_null() {
                return Err(Error::from_hresult(E_POINTER));
            }
            *ppvobject = std::ptr::null_mut();
            if !punkouter.is_null() {
                return Err(Error::from_hresult(CLASS_E_NOAGGREGATION));
            }
            if *riid == ITfDisplayAttributeProvider::IID {
                let provider: ITfDisplayAttributeProvider = display::DisplayProvider.into();
                provider.query(riid, ppvobject).ok()
            } else {
                // 这条日志和 ActivateEx 那条一起看：有这条、没那条，说明对象建出来了
                // 但 TSF 没走到激活（多半是配置文件或类别那边的问题）
                log::log("CreateInstance: 创建文本服务对象");
                let service: ITfTextInputProcessorEx = TextService::new().into();
                service.query(riid, ppvobject).ok()
            }
        }
    }

    fn LockServer(&self, _flock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// DLL 入口。系统加载/卸载时调用。
///
/// # Safety
///
/// 由 Windows 调用，参数由加载器提供；本函数只关闭线程通知，不碰其他全局状态。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    module: HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    // DLL_PROCESS_ATTACH
    if reason == 1 {
        let _ = unsafe { DisableThreadLibraryCalls(module.into()) };
    }
    TRUE
}

/// COM 类工厂入口。
///
/// # Safety
///
/// 三个指针都由 COM 传入：`rclsid`/`riid` 指向有效 GUID，`ppv` 指向可写的接口指针。
/// 调用方负责在成功时释放返回的引用。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    unsafe {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_POINTER;
        }
        if *rclsid != CLSID_SRF {
            log::log(format!("DllGetClassObject: 未知 CLSID {:?}", *rclsid));
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory.into();
        let hr = factory.query(riid, ppv);
        log::log(format!(
            "DllGetClassObject: IID {:?} -> 0x{:08X}",
            *riid, hr.0
        ));
        hr
    }
}

/// 始终保持加载状态。TIP 被卸载后再重新激活会丢掉全部状态，也没省下什么。
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    windows::Win32::Foundation::S_FALSE
}

/// COM 注册入口，`regsvr32` 调用。
///
/// # Safety
///
/// 由 `regsvr32` 在 COM 已初始化的线程上调用；本函数只写注册表和 TSF 类别。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    match register::module_path() {
        Some(path) => match register::register(&path) {
            Ok(()) => windows::Win32::Foundation::S_OK,
            Err(err) => err.code(),
        },
        None => windows::Win32::Foundation::E_FAIL,
    }
}

/// COM 反注册入口，`regsvr32 /u` 调用。
///
/// # Safety
///
/// 同 [`DllRegisterServer`]，只撤掉本输入法自己写的注册项。
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    match register::unregister() {
        Ok(()) => windows::Win32::Foundation::S_OK,
        Err(err) => err.code(),
    }
}
