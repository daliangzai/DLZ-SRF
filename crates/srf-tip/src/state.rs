//! 输入法在当前线程上的全部状态与按键语义。
//!
//! 一次按键的流程固定：按键 → 会话状态机 → 一次 TSF 编辑会话（改文档）→ 候选窗。
//! 这里不碰 COM 对象的生命周期，只操作传进来的上下文，所以逻辑能单独看清。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use srf_config::Settings;
use srf_engine::session::{Key, Outcome, Session};
use srf_ui::CandidateWindow;
use windows::Win32::UI::TextServices::{
    ITfCompartment, ITfComposition, ITfCompositionSink, ITfContext, ITfEditSession,
    ITfKeyEventSink, ITfThreadMgr, ITfThreadMgrEventSink, TF_ES_READWRITE, TF_ES_SYNC,
};

use crate::edit::{EditOp, EditOutcome, EditSession};
use crate::keys;
use crate::source::EngineHandle;

/// TIP 各对象共享的状态。TIP 的所有回调都在同一个线程上，用 `Rc<RefCell>` 就够。
pub type Shared = Rc<RefCell<TipState>>;

pub fn new_shared() -> Shared {
    Rc::new(RefCell::new(TipState::new()))
}

pub struct TipState {
    pub thread_mgr: Option<ITfThreadMgr>,
    pub client_id: u32,
    pub key_sink: Option<ITfKeyEventSink>,
    /// 最近一次按键所在的上下文，点候选时要用
    pub context: Option<ITfContext>,
    pub session: Session,
    /// 正在组字时持有的组字对象
    pub composition: Option<ITfComposition>,
    /// 组字末尾的屏幕坐标
    pub caret: Option<(i32, i32, i32)>,
    /// 中英文状态：隔间里的值，`true` 表示中文
    pub open: bool,
    /// 线程级中英文隔间
    pub compartment: Option<ITfCompartment>,
    /// 隔间监听的 cookie
    pub sink_cookie: Option<u32>,
    /// 组字被应用终止时回调
    pub comp_sink: Option<ITfCompositionSink>,
    /// 文档焦点监听
    pub doc_sink: Option<ITfThreadMgrEventSink>,
    pub doc_cookie: Option<u32>,
    pub settings: Settings,
    pub window: Option<CandidateWindow>,
    pub engine: EngineHandle,
}

impl TipState {
    fn new() -> Self {
        let path = Settings::default_path();
        let install_dir = path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut settings = Settings::load_or_create(&path).unwrap_or_default();
        settings.sanitize();
        Self {
            thread_mgr: None,
            client_id: 0,
            key_sink: None,
            context: None,
            session: Session::new(settings.engine.page_size),
            composition: None,
            caret: None,
            open: true,
            compartment: None,
            sink_cookie: None,
            comp_sink: None,
            doc_sink: None,
            doc_cookie: None,
            settings,
            window: None,
            engine: EngineHandle::new(install_dir),
        }
    }

    /// 按键入口，返回是否吃掉这个键。
    pub fn handle_vk(&mut self, ctx: &ITfContext, vk: u32) -> bool {
        self.context = Some(ctx.clone());

        // Ctrl / Alt 组合留给应用
        if keys::is_control_held() {
            return false;
        }
        // 英文状态下只放行，不组字
        if !self.open {
            return false;
        }

        // 组字中敲了标点、或 Shift+数字（出符号）：先把首选上屏，按键本身交还应用
        if self.session.is_active()
            && keys::printable_from_vk(vk)
            && (keys::key_from_vk(vk).is_none() || keys::is_shift_held())
        {
            self.commit_best(ctx);
            return false;
        }

        let Some(key) = keys::key_from_vk(vk) else {
            return false;
        };
        // 没在组字时，只有字母能开始输入
        if !matches!(key, Key::Char(_)) && !self.session.is_active() {
            return false;
        }

        let was_composing = self.session.is_active();
        let mut src = self.engine.source();
        match self.session.handle(key, &mut src) {
            Outcome::Updated => {
                if self.refresh(ctx) {
                    true
                } else {
                    // 文档改不了（只读区域、受限的应用）：把会话退回去，按键原样交给应用
                    if !was_composing {
                        self.session.cancel();
                    }
                    false
                }
            }
            Outcome::Commit(text) => {
                self.end_composition(ctx, Some(&text));
                true
            }
            Outcome::Cancelled => {
                self.end_composition(ctx, None);
                true
            }
            Outcome::PassThrough => false,
        }
    }

    /// 这个键会不会被吃掉。`OnTestKeyDown` 用，不能有副作用。
    pub fn would_eat(&self, vk: u32) -> bool {
        if keys::is_control_held() || !self.open {
            return false;
        }
        match keys::key_from_vk(vk) {
            Some(Key::Char(_)) => true,
            Some(_) => self.session.is_active(),
            None => self.session.is_active() && keys::printable_from_vk(vk),
        }
    }

    /// 点击候选窗。
    pub fn pick(&mut self, page_index: usize) {
        let Some(ctx) = self.context.clone() else {
            return;
        };
        let mut src = self.engine.source();
        match self.session.commit_candidate(page_index, &mut src) {
            Outcome::Commit(text) => self.end_composition(&ctx, Some(&text)),
            Outcome::Cancelled => self.end_composition(&ctx, None),
            _ => {}
        }
    }

    /// 当前组字内容变化后：更新文档里的拼音、刷新候选窗。返回文档是否改成功。
    fn refresh(&mut self, ctx: &ITfContext) -> bool {
        let input = self.session.input().to_string();
        let op = match self.composition.clone() {
            Some(comp) => EditOp::Update(comp, input),
            None => EditOp::Start(input, self.comp_sink.clone()),
        };
        let Some(outcome) = self.apply(ctx, op) else {
            return false;
        };
        self.composition = outcome.composition.or(self.composition.take());
        self.caret = outcome.caret.or(self.caret);
        self.update_window();
        true
    }

    /// 结束组字。`text` 为上屏内容，`None` 表示撤销。
    fn end_composition(&mut self, ctx: &ITfContext, text: Option<&str>) {
        let comp = self.composition.take();
        let _ = self.apply(ctx, EditOp::End(comp, text.map(str::to_string)));
        self.caret = None;
        self.hide_window();
    }

    /// 上屏当前首选。组字中敲标点、按空格都走这里。
    fn commit_best(&mut self, ctx: &ITfContext) {
        let mut src = self.engine.source();
        if let Outcome::Commit(text) = self.session.handle(Key::Space, &mut src) {
            self.end_composition(ctx, Some(&text));
        }
    }

    /// 跑一次编辑会话，拿回执行结果。
    fn apply(&mut self, ctx: &ITfContext, op: EditOp) -> Option<EditOutcome> {
        let (session, slot) = EditSession::make(ctx, op);
        let session: ITfEditSession = session.into();
        let hr = unsafe {
            ctx.RequestEditSession(self.client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)
        };
        if hr.is_err() {
            return None;
        }
        // 同步会话在这里已经跑完；异步的话格子还是空的，本次就当没变化
        slot.borrow_mut().take()
    }

    fn update_window(&mut self) {
        if !self.session.is_active() || self.session.page_candidates().is_empty() {
            self.hide_window();
            return;
        }
        let items: Vec<String> = self
            .session
            .page_candidates()
            .iter()
            .map(|c| c.text.clone())
            .collect();
        let hint = if self.settings.ui.show_page_hint && self.session.page_count() > 1 {
            format!("{}/{}", self.session.page() + 1, self.session.page_count())
        } else {
            String::new()
        };

        if self.window.is_none() {
            self.window = CandidateWindow::new().ok();
        }
        let appearance = self.settings.appearance.clone();
        let Some(win) = self.window.as_mut() else {
            return;
        };
        win.update(&items, &hint, &appearance);
        if let Some((x, y, h)) = self.caret {
            win.show_at(x, y, h);
        }
    }

    fn hide_window(&self) {
        if let Some(win) = &self.window {
            win.hide();
        }
    }

    /// 焦点变化。离开输入框时把组字撤掉，别把拼音留在文档里。
    pub fn focus_changed(&mut self, foreground: bool) {
        if foreground {
            return;
        }
        if let Some(ctx) = self.context.clone() {
            self.end_composition(&ctx, None);
        }
        self.session.cancel();
        self.caret = None;
        self.hide_window();
    }

    /// 重新读中英文隔间。用户按 Ctrl+Space 或点任务栏图标后由监听回调触达。
    pub fn reload_open(&mut self) {
        let Some(comp) = self.compartment.clone() else {
            return;
        };
        let Some(open) = crate::compartment::is_open(&comp) else {
            return;
        };
        if self.open && !open {
            // 切到英文：没上屏的拼音撤掉，别留在文档里
            if let Some(ctx) = self.context.clone() {
                self.end_composition(&ctx, None);
            }
            self.session.cancel();
            self.hide_window();
        }
        self.open = open;
    }

    /// 文档里已经没有组字（应用自己结束了它），把内存状态清掉。
    pub fn reset_composition(&mut self) {
        self.composition = None;
        self.session.cancel();
        self.caret = None;
        self.hide_window();
    }
}
