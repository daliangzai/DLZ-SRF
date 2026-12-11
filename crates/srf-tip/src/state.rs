//! 输入法在当前线程上的全部状态与按键语义。
//!
//! 一次按键的流程固定：按键 → 会话状态机 → 一次 TSF 编辑会话（改文档）→ 候选窗。
//! 这里不碰 COM 对象的生命周期，只操作传进来的上下文，所以逻辑能单独看清。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use srf_config::Settings;
use srf_engine::session::{Key, Outcome, Session};
use srf_ui::{CandidateWindow, StatusBar};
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
    /// 配置文件路径与上次读到的时间戳。设置界面保存后靠它热更新，
    /// 不必让用户为了改个字号把 Chrome 重启一遍。
    pub settings_path: PathBuf,
    pub settings_mtime: Option<std::time::SystemTime>,
    pub last_settings_check: std::time::Instant,
    pub window: Option<CandidateWindow>,
    /// 右下角的悬浮状态栏。开关在 `ui.floating_status`。
    pub status_bar: Option<StatusBar>,
    pub engine: EngineHandle,
    /// Shift 单独按下、还没被别的键"用掉"。松开时若仍为真就切换中英文。
    pub shift_alone: bool,
    /// 全角模式。`Shift+Space` 切换，和搜狗一致。
    pub full_width: bool,
    /// 上一键各阶段耗时（微秒），只用于诊断日志
    pub last_engine_us: u128,
    pub last_edit_us: u128,
    pub last_window_us: u128,
    pub last_log_us: u128,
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
        let full_width = settings.engine.full_width;
        let settings_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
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
            settings_path: path,
            settings_mtime,
            last_settings_check: std::time::Instant::now(),
            window: None,
            status_bar: None,
            engine: EngineHandle::new(install_dir),
            shift_alone: false,
            full_width,
            last_engine_us: 0,
            last_edit_us: 0,
            last_window_us: 0,
            last_log_us: 0,
        }
    }

    /// 按键入口，返回是否吃掉这个键。
    pub fn handle_vk(&mut self, ctx: &ITfContext, vk: u32) -> bool {
        let started = std::time::Instant::now();
        self.last_engine_us = 0;
        self.last_edit_us = 0;
        self.last_window_us = 0;
        let eat = self.handle_vk_inner(ctx, vk);
        let total = started.elapsed().as_micros();
        // 每个键一行：能一眼看出「键进没进 TIP」「输入串攒到哪」「时间花在哪一段」
        let line = format!(
            "键 0x{vk:02X} → {} 输入=[{}] 候选 {} 用时 {total}µs（引擎 {} 文档 {} 窗口 {}）",
            if eat { "吃掉" } else { "放行" },
            self.session.input(),
            self.session.candidates().len(),
            self.last_engine_us,
            self.last_edit_us,
            self.last_window_us,
        );
        let log_started = std::time::Instant::now();
        crate::log::log(line);
        self.last_log_us = log_started.elapsed().as_micros();
        eat
    }

    fn handle_vk_inner(&mut self, ctx: &ITfContext, vk: u32) -> bool {
        self.context = Some(ctx.clone());

        // 设置界面保存后配置会变。每秒最多查一次文件时间戳，变了就整份换掉：
        // 字号、每页候选数、中文标点这些设置按下一次键就生效，不用重启宿主。
        self.reload_settings_if_changed();

        // 全角状态是全局的（共享内存里那份），别的窗口刚切过就跟着变。
        // 一次原子读，不重连、不起进程。
        if let Some(on) = self.engine.peek_full_width()
            && on != self.full_width
        {
            self.full_width = on;
            self.sync_status_bar();
        }

        // Shift 单击切换中英文，是搜狗用户最根深蒂固的手感。
        // Shift 本身不能被吃掉（应用还要用 Shift 选字、组合快捷键），所以这里只记账：
        // 按下时标记「单独按下」，中间按了别的键就作废，松开时统一结算。
        if vk == 0x10 {
            if !self.session.is_active() && !keys::is_control_held() {
                self.shift_alone = true;
            }
            return false;
        }
        // 任何其他键都把这次 Shift 变成"组合键的一部分"
        if !matches!(vk, 0x11 | 0x12 | 0x5B | 0x5C) {
            self.shift_alone = false;
        }

        // Ctrl / Alt 组合留给应用
        if keys::is_control_held() {
            return false;
        }

        // Shift+Space 切换全角/半角，搜狗的默认组合。组字中按它先把首选上屏，
        // 免得一串拼音被吞在输入框里。
        if vk == 0x20 && keys::is_shift_held() {
            if self.session.is_active() {
                self.commit_best(ctx);
            }
            self.toggle_full_width();
            crate::log::log(format!(
                "Shift+Space 切换 → {}",
                if self.full_width { "全角" } else { "半角" }
            ));
            return true;
        }

        // 全角模式：英文状态的字母数字符号、中文状态空闲时的数字和 Shift+字母，
        // 都直接出全角字符。中文状态打普通字母仍然是拼音，这是搜狗的规矩。
        if let Some(ch) = self.width_char_for(vk) {
            if self.session.is_active() {
                self.commit_best(ctx);
            }
            self.insert_text(ctx, &ch.to_string());
            return true;
        }

        // 半角模式下，中文状态空闲时按 Shift+字母出大写英文，不开始组字
        if !self.session.is_active() && keys::is_shift_held() && matches!(vk, 0x41..=0x5A) {
            return false;
        }

        // 英文状态下只放行，不组字
        if !self.open {
            return false;
        }

        // 中文标点：组字中先上屏首选，再把全角符号插到光标处。
        // 搜狗就是这个顺序——打 `nihao` 再敲逗号，出的是「你好，」。
        if self.settings.engine.chinese_punct
            && let Some(punct) = keys::chinese_punct(vk, self.session.is_active())
        {
            if self.session.is_active() {
                self.commit_best(ctx);
            }
            self.insert_text(ctx, punct);
            return true;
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
        if !was_composing {
            // 每次开始组字记一行：这是「按键到底有没有进 TIP」的第一手证据
            crate::log::log(format!("开始组字 vk=0x{vk:02X}"));
        }
        let mut src = self.engine.source();
        let t = std::time::Instant::now();
        let outcome = self.session.handle(key, &mut src);
        self.last_engine_us += t.elapsed().as_micros();
        match outcome {
            Outcome::Updated => {
                if self.refresh(ctx) {
                    true
                } else {
                    // 文档改不了（只读区域、受限的应用）：把会话退回去，按键原样交给应用
                    crate::log::log(format!("组字写不进文档 vk=0x{vk:02X}"));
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
            Outcome::PassThrough => {
                // 翻页键到头了：键照样吃掉，别让 `-` 插进组字中间
                matches!(key, Key::PageUp | Key::PageDown)
            }
        }
    }

    /// 配置文件变了就重新加载。每秒最多 stat 一次：`GetFileAttributesEx`
    /// 级别的开销，落在每键路径上几乎测不出来。
    fn reload_settings_if_changed(&mut self) {
        const CHECK_EVERY: std::time::Duration = std::time::Duration::from_millis(1000);
        if self.last_settings_check.elapsed() < CHECK_EVERY {
            return;
        }
        self.last_settings_check = std::time::Instant::now();
        let Ok(meta) = std::fs::metadata(&self.settings_path) else {
            return;
        };
        let mtime = meta.modified().ok();
        if mtime == self.settings_mtime {
            return;
        }
        let Ok(mut fresh) = Settings::load_or_create(&self.settings_path) else {
            return;
        };
        fresh.sanitize();
        self.settings_mtime = mtime;
        // 页长只影响排版，不需要重查候选
        self.session.set_page_size(fresh.engine.page_size);
        self.settings = fresh;
        // 状态栏可能在设置界面里被关掉/打开，跟着重排一次
        self.sync_status_bar();
        crate::log::log("配置已更新（设置界面保存）");
    }

    /// 全角模式下这个键该出的字符。条件与 `handle_vk_inner` 里完全一致，
    /// 两处共用一份判断，否则会出现「测试时吃键、真正按下却放行」的双字。
    fn width_char_for(&self, vk: u32) -> Option<char> {
        if !self.full_width || !keys::is_width_key(vk) {
            return None;
        }
        let letter = matches!(vk, 0x41..=0x5A);
        let numeric = matches!(vk, 0x30..=0x39);
        let shift = keys::is_shift_held();
        let idle = !self.session.is_active();
        // 英文状态：一切都转全角；中文状态：只有空闲时的数字和 Shift+字母
        if self.open && !(idle && (numeric || (letter && shift))) {
            return None;
        }
        keys::full_width_char(vk, shift, keys::is_caps_on())
    }

    /// 这个键会不会被吃掉。`OnTestKeyDown` 用，不能有副作用。
    pub fn would_eat(&self, vk: u32) -> bool {
        if keys::is_control_held() {
            return false;
        }
        // Shift+Space 切全半角：必须提前声明「我要」，否则空格先被应用吃掉
        if vk == 0x20 && keys::is_shift_held() {
            return true;
        }
        if self.width_char_for(vk).is_some() {
            return true;
        }
        if !self.open {
            return false;
        }
        // 半角模式下中文状态空闲按 Shift+字母：交给应用出大写
        if !self.session.is_active() && keys::is_shift_held() && matches!(vk, 0x41..=0x5A) {
            return false;
        }
        // 中文标点会直接上屏，必须提前告诉应用「这个键我要了」，
        // 否则 Chrome / Electron 会先把它当输入字符处理掉，出现两个逗号
        if self.settings.engine.chinese_punct
            && keys::chinese_punct(vk, self.session.is_active()).is_some()
        {
            return true;
        }
        match keys::key_from_vk(vk) {
            Some(Key::Char(_)) => true,
            Some(_) => self.session.is_active(),
            None => self.session.is_active() && keys::printable_from_vk(vk),
        }
    }

    /// 这个键的按下事件要不要交给 TIP 处理。
    ///
    /// 与 `would_eat` 的区别：Shift 不会被吃掉，但 `shift_alone` 的记账必须看到
    /// 它的 key down。`OnTestKeyDown` 返回 false 时 TSF 根本不会调 `OnKeyDown`，
    /// 所以 Shift 必须在这里单独放行一个「要看一眼」的通道。
    pub fn wants_key_down(&self, vk: u32) -> bool {
        vk == 0x10 && !self.session.is_active() && !keys::is_control_held()
    }

    /// 这个键的松开事件要不要交给 TIP 处理。同理，Shift 的 key up 是切中英文的
    /// 结算点，`OnTestKeyUp` 不放行的话 `OnKeyUp` 永远收不到。
    pub fn wants_key_up(&self, vk: u32) -> bool {
        vk == 0x10 && self.shift_alone
    }

    /// 按键松开。只关心 Shift：单独按下再松开就切换中英文。
    ///
    /// 返回是否吃掉这个 key up。吃掉能让应用看不到"只按了一下 Shift"，
    /// 避免某些软件（比如 Photoshop）把空按 Shift 当成状态切换。
    pub fn handle_key_up(&mut self, vk: u32) -> bool {
        if vk != 0x10 {
            return false;
        }
        let alone = std::mem::take(&mut self.shift_alone);
        if !alone {
            return false;
        }
        self.toggle_open();
        crate::log::log(format!(
            "Shift 单击切换 → {}",
            if self.open { "中文" } else { "英文" }
        ));
        true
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
        let t = std::time::Instant::now();
        self.update_window();
        self.last_window_us += t.elapsed().as_micros();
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

    /// 直接往光标处插入一段文字（不走组字）。中文标点用。
    fn insert_text(&mut self, ctx: &ITfContext, text: &str) {
        let _ = self.apply(ctx, EditOp::End(None, Some(text.to_string())));
        self.caret = None;
        self.hide_window();
    }

    /// 跑一次编辑会话，拿回执行结果。
    fn apply(&mut self, ctx: &ITfContext, op: EditOp) -> Option<EditOutcome> {
        let t = std::time::Instant::now();
        let (session, slot) = EditSession::make(ctx, op);
        let session: ITfEditSession = session.into();
        let hr = unsafe {
            ctx.RequestEditSession(self.client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)
        };
        self.last_edit_us += t.elapsed().as_micros();
        if let Err(err) = hr {
            crate::log::log(format!("RequestEditSession 失败 {}", err.code()));
            return None;
        }
        // 同步会话在这里已经跑完；异步的话格子还是空的，本次就当没变化
        match slot.borrow_mut().take() {
            None => {
                crate::log::log("编辑会话没有同步执行（TF_ES_SYNC 未生效）");
                None
            }
            Some(Ok(outcome)) => Some(outcome),
            // 具体原因已经在 edit.rs 记过，这里只让上层知道「没改成」
            Some(Err(_)) => None,
        }
    }

    fn update_window(&mut self) {
        if !self.session.is_active() || self.session.page_candidates().is_empty() {
            if self.session.is_active() {
                crate::log::log("候选窗不显示：这次没有候选");
            }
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
            match CandidateWindow::new() {
                Ok(win) => self.window = Some(win),
                Err(err) => {
                    crate::log::log(format!("候选窗建不出来 {}", err.code()));
                    return;
                }
            }
        }
        let appearance = self.settings.appearance.clone();
        let Some(win) = self.window.as_mut() else {
            return;
        };
        win.update(&items, &hint, self.session.highlight(), &appearance);
        match self.caret {
            Some((x, y, h)) => {
                win.show_at(x, y, h);
                // 窗口是否真的可见、落在哪块屏幕上：候选窗「显示了却看不见」时靠这行定位
                let mut rc = windows::Win32::Foundation::RECT::default();
                let visible =
                    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(win.hwnd()) }
                        .as_bool();
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowRect(win.hwnd(), &mut rc)
                };
                crate::log::log(format!(
                    "候选窗显示 {} 个，锚点 ({x},{y}) 行高 {h}；窗口可见={visible} 实际 ({},{})-({},{})",
                    items.len(),
                    rc.left,
                    rc.top,
                    rc.right,
                    rc.bottom
                ));
            }
            None => crate::log::log("候选窗不显示：拿不到光标位置"),
        }
    }

    fn hide_window(&self) {
        if let Some(win) = &self.window {
            win.hide();
        }
    }

    /// 按设置和当前模式刷新悬浮状态栏。
    ///
    /// 关掉开关就直接丢掉窗口；开着就建一次、之后只改状态。所有会改中英文 /
    /// 全半角的入口（Shift 单击、Shift+Space、点状态栏、配置热更新、切回前台）
    /// 都走这里——状态栏是「看一眼」的东西，错了比没有更糟。
    ///
    /// `update` 里有状态比对，`show` 里有位置比对，两边都没变时的开销就是
    /// 两次内存读，可以放心在焦点切换这类路径上调。
    pub fn sync_status_bar(&mut self) {
        if !self.settings.ui.floating_status {
            self.status_bar = None;
            return;
        }
        if self.status_bar.is_none() {
            match StatusBar::new() {
                Ok(bar) => self.status_bar = Some(bar),
                Err(err) => {
                    crate::log::log(format!("状态栏建不出来 {}", err.code()));
                    return;
                }
            }
        }
        if let Some(bar) = self.status_bar.as_mut() {
            bar.update(self.open, self.full_width, &self.settings.appearance);
            bar.show();
        }
    }

    pub fn hide_status_bar(&self) {
        if let Some(bar) = &self.status_bar {
            bar.hide();
        }
    }

    /// 切换全角/半角。Shift+Space 和点状态栏右格走同一条路：全角状态是
    /// 全局的（存在共享内存头部），必须经引擎写一份，别的窗口才能跟着变。
    pub fn toggle_full_width(&mut self) {
        self.full_width = !self.full_width;
        self.engine.set_full_width(self.full_width);
        self.sync_status_bar();
    }

    /// 切换中英文。Shift 单击和点状态栏走同一条路，两处的副作用必须一致。
    pub fn toggle_open(&mut self) {
        let open = !self.open;
        if let Some(comp) = self.compartment.clone() {
            crate::compartment::set_open(&comp, open);
        }
        self.open = open;
        if !open {
            // 切到英文：没上屏的拼音撤掉
            if let Some(ctx) = self.context.clone() {
                self.end_composition(&ctx, None);
            }
            self.session.cancel();
            self.hide_window();
        }
        self.sync_status_bar();
    }

    /// 焦点变化。离开输入框时把组字撤掉，别把拼音留在文档里。
    pub fn focus_changed(&mut self, foreground: bool) {
        if foreground {
            // 每个应用各有一份 TIP 和状态栏，回到前台时把自己那份重新摆出来
            self.sync_status_bar();
            return;
        }
        if let Some(ctx) = self.context.clone() {
            self.end_composition(&ctx, None);
        }
        self.session.cancel();
        self.caret = None;
        self.hide_window();
        // 状态栏跟着一起藏：别人应用的 TIP 会在拿到焦点时显示自己那份
        self.hide_status_bar();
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
        if self.open != open {
            self.open = open;
            self.sync_status_bar();
        }
    }

    /// 文档里已经没有组字（应用自己结束了它），把内存状态清掉。
    pub fn reset_composition(&mut self) {
        self.composition = None;
        self.session.cancel();
        self.caret = None;
        self.hide_window();
    }
}
