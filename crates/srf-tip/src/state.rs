//! 输入法在当前线程上的全部状态与按键语义。
//!
//! 一次按键的流程固定：按键 → 会话状态机 → 一次 TSF 编辑会话（改文档）→ 候选窗。
//! 这里不碰 COM 对象的生命周期，只操作传进来的上下文，所以逻辑能单独看清。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use srf_config::{Modifiers, Settings};
use srf_engine::session::{Key, Outcome, Session};
use srf_engine::syllable::SyllableTable;
use srf_ui::{CandidateWindow, CompositionWindow};
use windows::Win32::UI::TextServices::{
    ITfCompartment, ITfComposition, ITfCompositionSink, ITfContext, ITfEditSession,
    ITfKeyEventSink, ITfThreadMgr, ITfThreadMgrEventSink, TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC,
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
    /// 分窗显示时的拼音条。同窗显示时不建这个窗口。
    pub comp_window: Option<CompositionWindow>,
    /// 这一次组字是不是走的分窗显示。探不到光标位置时为 `false`，退回写文档。
    pub split_active: bool,
    /// 这一次组字已经探过光标位置。探失败也只探一次，别每键一次 IPC 往返。
    pub split_probed: bool,
    /// 这次组字的第一个键按下的时间，用来算打字速度。
    pub compose_start: Option<std::time::Instant>,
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
    /// 音节表，只用来算组字区的显示分隔（`zhe'ge'ci`）。
    /// 候选打分在引擎进程里，这张表不参与。
    pub display_table: SyllableTable,
    /// 上一键刚补出的成对符号的闭符号，以及补出的时刻。个别宿主读不到
    /// 光标右侧字符，靠这条记账判断「再按一次闭符号是收尾，不是又打一个」。
    /// 中间按过任何别的键就作废。
    pub pending_pair: Option<(char, std::time::Instant)>,
    /// 因为修饰键还按着（例如打 `（` 的 Shift）而延后注入的方向键。
    /// Shift 没松就注入会变成 Shift+方向键（选中文字），所以等修饰键松开再发。
    pub pending_caret_fix: Option<PendingCaretFix>,
    /// 刚由 SendInput 注入、还没回流到本 TIP 的方向键。回流时要放行且不动状态。
    pub synthetic_arrows: Vec<(u32, std::time::Instant)>,
    /// 已经逐段选定、但还留在当前组字对象里的前缀文字。
    ///
    /// 段落候选（长句先选前一个词）以前是把组字结束掉再立刻开一个新的，
    /// 微信这类宿主会在旧组字结束后的清理里把新组字一起终止，剩下的拼音
    /// 就变成普通文字留在文档里。现在不结束组字，把选中的前缀并进同一个
    /// 组字对象：用户看到「前缀 + 剩余拼音」，候选窗只按剩余拼音出候选。
    /// 分窗显示时不写文档，前缀直接上屏，所以这里只记同窗显示用。
    pub committed_prefix: String,
}

/// 延后执行的方向键注入。后来者整条覆盖：只有最后一次配对/收尾的光标定位有意义。
#[derive(Debug, Clone)]
pub struct PendingCaretFix {
    vk: u16,
    count: usize,
    tag: String,
}

/// 是不是修饰键。延后的方向键补正要等这些键松开。
fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5)
}

/// 修饰键是否还按着。用 `GetAsyncKeyState` 而不是 `GetKeyState`：
/// 后者是当前线程消息队列的状态，不一定及时反映刚松开的物理键。
fn modifiers_held() -> bool {
    modifiers_held_except(0)
}

/// 除 `released` 以外的修饰键是否还按着。
///
/// `handle_key_up` 处理某个修饰键的松开时，这个键在 `GetAsyncKeyState` 里
/// 可能还没翻成抬起，把自己排除掉以免延后的补正永远发不出去。
fn modifiers_held_except(released: u32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    // 通用虚拟键（16/17/18）和左右具体虚拟键（0xA0..0xA5）
    let ignored: &[i32] = match released {
        0x10 | 0xA0 | 0xA1 => &[VK_SHIFT.0 as i32, 0xA0, 0xA1],
        0x11 | 0xA2 | 0xA3 => &[VK_CONTROL.0 as i32, 0xA2, 0xA3],
        0x12 | 0xA4 | 0xA5 => &[VK_MENU.0 as i32, 0xA4, 0xA5],
        _ => &[],
    };
    unsafe {
        [VK_SHIFT, VK_CONTROL, VK_MENU].iter().any(|k| {
            let code = k.0 as i32;
            !ignored.contains(&code) && (GetAsyncKeyState(code) as u16 & 0x8000) != 0
        })
    }
}

/// 修饰键松开时，延后的光标补正该不该现在发出去。
///
/// 只有松开的是修饰键、并且其他修饰键都没按着时才发。按住 Shift 打符号的场景
/// 里，`Shift` 的 key up 就是结算点；`Ctrl` 还按着（例如 Ctrl+Shift 组合）就再等。
fn should_flush_caret_fix(vk: u32, has_pending: bool, others_held: bool) -> bool {
    has_pending && is_modifier_vk(vk) && !others_held
}

/// 记账的有效期。超过这个时间就不敢再假定光标还停在闭符号左边。
const PENDING_PAIR_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// 光标右侧的字符：优先用 TSF 读到的结果；读不到（个别宿主不给 range 文本）
/// 时，若上一键刚补的正是这个闭符号且没过期，就按它算。
fn right_char(
    ahead: Option<char>,
    pending: Option<(char, std::time::Instant)>,
    close: Option<char>,
) -> Option<char> {
    let close = close?;
    ahead.or_else(|| {
        pending
            .filter(|(c, at)| *c == close && at.elapsed() < PENDING_PAIR_TTL)
            .map(|(c, _)| c)
    })
}

/// 标点这一键该怎么落地。和 `insert_punct` 拆开，纯逻辑好写单测。
#[derive(Debug, PartialEq, Eq)]
enum PunctAction {
    /// 直接插入一个字符（或一串）
    InsertText(&'static str),
    /// 右边已经是闭符号：跳过它收尾
    Skip { close: &'static str },
    /// 补一整对，插入点放中间
    Pair {
        open: &'static str,
        close: &'static str,
    },
}

fn decide_punct(
    punct: keys::Punct,
    prev: Option<char>,
    ahead: Option<char>,
    pending: Option<(char, std::time::Instant)>,
) -> PunctAction {
    let skip_if_close = |close: &'static str| {
        close
            .chars()
            .next()
            .is_some_and(|c| right_char(ahead, pending, Some(c)) == Some(c))
    };
    match punct {
        keys::Punct::Plain(text) => PunctAction::InsertText(text),
        keys::Punct::Open { open, close } => {
            if skip_if_close(close) {
                PunctAction::Skip { close }
            } else {
                PunctAction::Pair { open, close }
            }
        }
        keys::Punct::Close(open) => {
            let close = keys::pair_close(open).unwrap_or("");
            if !close.is_empty() && skip_if_close(close) {
                PunctAction::Skip { close }
            } else {
                PunctAction::InsertText(close)
            }
        }
        keys::Punct::Quote { single } => {
            let (open, close) = if single {
                ("‘", "’")
            } else {
                ("“", "”")
            };
            if skip_if_close(close) {
                PunctAction::Skip { close }
            } else if keys::smart_quote(single, prev) == close {
                PunctAction::InsertText(close)
            } else {
                PunctAction::Pair { open, close }
            }
        }
    }
}

/// 一个键的处置方式。
///
/// `would_eat`（`OnTestKeyDown`）和真正按键走同一份判断。两处一旦分叉，
/// 症状就是「按键被应用先吃掉一个字符、输入法又补一个」的双标点，
/// 或者「键被吃掉却什么都不输出」。
#[derive(Debug, PartialEq)]
enum Plan {
    /// 原样交给应用
    Pass,
    /// 先把组字里的首选上屏，再把这个键交给应用
    CommitAndPass,
    /// 切全角/半角
    Width,
    /// 切换中英文
    ToggleLanguage,
    /// 插入全角字符
    Char(char),
    /// 中文标点：成对符号自动补全，弯引号看上下文
    Punct(keys::Punct),
    /// 交给引擎会话
    Key(Key),
}

/// 快捷键页里可改绑的内置动作（数字选词单独按候选序号解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuiltinAction {
    ToggleLanguage,
    ToggleWidth,
    PagePrev,
    PageNext,
    CommitFirst,
    CommitRaw,
    CancelComposition,
}

/// 单独一个 `Shift` 的绑定走 key up 结算，不参与普通组合匹配。
fn is_shift_click_binding(hk: &srf_config::Hotkey) -> bool {
    hk.matches(Modifiers::NONE, 0x10)
}

/// 单击 Shift 切中英是否启用（`shift_language` 或 `toggle_language` 绑成裸 Shift 都算）。
fn shift_click_enabled_in(h: &srf_config::Hotkeys) -> bool {
    is_shift_click_binding(&h.shift_language) || is_shift_click_binding(&h.toggle_language)
}

/// 检查这个按键是否命中用户配置的内置键位。组合键精确匹配修饰键。
fn configured_action(
    h: &srf_config::Hotkeys,
    vk: u32,
    mods: Modifiers,
    composing: bool,
) -> Option<BuiltinAction> {
    let vk = u16::try_from(vk).ok()?;
    if h.toggle_width.matches(mods, vk) {
        return Some(BuiltinAction::ToggleWidth);
    }
    for hk in [&h.toggle_language, &h.shift_language] {
        if !is_shift_click_binding(hk) && hk.matches(mods, vk) {
            return Some(BuiltinAction::ToggleLanguage);
        }
    }
    if !composing {
        return None;
    }
    if h.page_prev.matches(mods, vk) {
        return Some(BuiltinAction::PagePrev);
    }
    if h.page_next.matches(mods, vk) {
        return Some(BuiltinAction::PageNext);
    }
    if h.commit_first.matches(mods, vk) {
        return Some(BuiltinAction::CommitFirst);
    }
    if h.commit_raw.matches(mods, vk) {
        return Some(BuiltinAction::CommitRaw);
    }
    if h.cancel_composition.matches(mods, vk) {
        return Some(BuiltinAction::CancelComposition);
    }
    None
}

/// 数字选词：绑定的主键选第 1 个候选；主键是 `1`–`9` 时往后的数字依次选后面的候选，
/// 默认绑定下按 `0` 仍是第 10 个候选。停用或修饰键不符时返回 `None`。
fn digit_pick_for(h: &srf_config::Hotkeys, vk: u32, mods: Modifiers) -> Option<u8> {
    let hk = &h.digit_pick;
    if hk.is_disabled() || hk.modifiers != mods {
        return None;
    }
    let base = hk.key.0;
    if base == 0x31 && vk == 0x30 {
        return Some(0);
    }
    let vk = u16::try_from(vk).ok()?;
    if vk == base {
        return Some(1);
    }
    if (0x31..=0x39).contains(&base) && vk > base && vk <= 0x39 {
        return Some((vk - base + 1) as u8);
    }
    None
}

/// 全角模式下这个键该出的字符。条件与 `plan_key` 里完全一致。
fn width_char_for(
    settings: &Settings,
    open: bool,
    composing: bool,
    full_width: bool,
    vk: u32,
    shift: bool,
    caps: bool,
) -> Option<char> {
    if !full_width || !keys::is_width_key(vk) {
        return None;
    }
    // 半角数字与符号：全角模式只让字母转全角，其余按键保持系统原有的半角输出。
    if settings.engine.half_width_digits && !matches!(vk, 0x41..=0x5A) {
        return None;
    }
    let letter = matches!(vk, 0x41..=0x5A);
    let numeric = matches!(vk, 0x30..=0x39);
    let idle = !composing;
    // 英文状态：一切都转全角；中文状态：只有空闲时的数字和 Shift+字母
    if open && !(idle && (numeric || (letter && shift))) {
        return None;
    }
    keys::full_width_char(vk, shift, caps)
}

/// 一个按键的完整处置判断。独立成纯函数，方便用不同配置直接测。
fn plan_key(
    settings: &Settings,
    open: bool,
    composing: bool,
    full_width: bool,
    vk: u32,
    mods: Modifiers,
    caps: bool,
) -> Plan {
    let shift = mods.contains(Modifiers::SHIFT);
    let h = &settings.hotkeys;

    // 用户在快捷键里改绑过的内置键位优先；默认值与原固定键位完全一致。
    if let Some(action) = configured_action(h, vk, mods, composing) {
        return match action {
            BuiltinAction::ToggleWidth => Plan::Width,
            BuiltinAction::ToggleLanguage => Plan::ToggleLanguage,
            BuiltinAction::PagePrev => Plan::Key(Key::PageUp),
            BuiltinAction::PageNext => Plan::Key(Key::PageDown),
            BuiltinAction::CommitFirst => Plan::Key(Key::Space),
            BuiltinAction::CommitRaw => Plan::Key(Key::Enter),
            BuiltinAction::CancelComposition => Plan::Key(Key::Escape),
        };
    }

    // Ctrl / Alt / Win 组合留给应用；只有上面显式配置的内置键位例外。
    let app_mods = Modifiers::CONTROL.bits() | Modifiers::ALT.bits() | Modifiers::WIN.bits();
    if mods.bits() & app_mods != 0 {
        return Plan::Pass;
    }

    // 数字选词键位：组字中命中就选词；改绑到字母上时同样优先于组字。
    if composing && let Some(n) = digit_pick_for(h, vk, mods) {
        return Plan::Key(Key::Digit(n));
    }

    // 组字中 `[` / `]` 是以词定字，不按标点处理
    if composing && !shift && matches!(vk, 0xDB | 0xDD) {
        return Plan::Key(if vk == 0xDB {
            Key::PickFirst
        } else {
            Key::PickLast
        });
    }

    // 中文标点：搜狗 `punctures.ini` 那张表。组字中按标点先上屏首选，
    // 再插符号——打 `nihao` 再敲逗号，出的是「你好，」。
    if open
        && settings.engine.chinese_punct
        && let Some(p) = keys::chinese_punct(vk, shift, composing, full_width)
    {
        return match p {
            keys::Chinese::Separator => Plan::Key(Key::Char('\'')),
            keys::Chinese::Quote { single } => Plan::Punct(keys::Punct::Quote { single }),
            keys::Chinese::Text(text) => Plan::Punct(keys::classify(text)),
        };
    }

    // 全角模式：英文状态的字母数字符号、中文状态空闲时的数字和 Shift+字母，
    // 都直接出全角字符。中文状态打普通字母仍然是拼音，这是搜狗的规矩。
    if let Some(ch) = width_char_for(settings, open, composing, full_width, vk, shift, caps) {
        return Plan::Char(ch);
    }

    // 半角模式下，中文状态空闲时按 Shift+字母出大写英文，不开始组字
    if !composing && shift && matches!(vk, 0x41..=0x5A) {
        return Plan::Pass;
    }

    // 英文状态下只放行，不组字
    if !open {
        return Plan::Pass;
    }

    // 主键盘数字：组字时按数字选词键位上屏，没启用就上屏首选后把数字交给应用。
    if matches!(vk, 0x30..=0x39) {
        if !composing {
            return Plan::Pass;
        }
        return match digit_pick_for(h, vk, mods) {
            Some(n) => Plan::Key(Key::Digit(n)),
            None => Plan::CommitAndPass,
        };
    }

    // 空格 / 回车 / Esc 在组字里只有命中对应键位才执行动作（上面已处理）；
    // 没命中或已停用时，空格、回车先上屏当前首选再交给应用，Esc 原样放行。
    if matches!(vk, 0x20 | 0x0D | 0x1B) {
        return if composing && matches!(vk, 0x20 | 0x0D) {
            Plan::CommitAndPass
        } else {
            Plan::Pass
        };
    }

    match keys::key_from_vk(vk) {
        // 分隔符只在组字时有意义；空闲时按 `'` 就是普通的单引号，
        // 别让它开出一段只含分隔符的组字
        Some(Key::Char('\'')) => {
            if composing {
                Plan::Key(Key::Char('\''))
            } else {
                Plan::Pass
            }
        }
        Some(key @ Key::Char(_)) => Plan::Key(key),
        // 方向键、物理 PageUp/PageDown 等只在组字时有意义；空闲时就是普通按键
        Some(key) => {
            if composing {
                Plan::Key(key)
            } else {
                Plan::Pass
            }
        }
        None => {
            // 组字中碰到没映射的可打印键（ISO 键盘的 0xE2 之类）：
            // 先上屏再放行，否则那个字符会插进拼音中间
            if composing && keys::printable_from_vk(vk) {
                Plan::CommitAndPass
            } else {
                Plan::Pass
            }
        }
    }
}

impl TipState {
    fn new() -> Self {
        let path = Settings::default_path();
        // 引擎与托盘的安装位置固定在根目录，配置可以搬到别处
        let install_dir = Settings::root_dir();
        let mut settings = Settings::load_or_create(&path).unwrap_or_default();
        settings.sanitize();
        let full_width = settings.engine.full_width;
        let settings_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let display_table = SyllableTable::new(&settings.engine.fuzzy_pairs());
        let mut session = Session::new(settings.engine.page_size);
        session.set_arrows_select_candidate(settings.engine.arrows_select_candidate);
        session.set_syllable_table(display_table.clone());
        Self {
            thread_mgr: None,
            client_id: 0,
            key_sink: None,
            context: None,
            session,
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
            comp_window: None,
            split_active: false,
            split_probed: false,
            compose_start: None,
            engine: EngineHandle::new(install_dir),
            shift_alone: false,
            full_width,
            last_engine_us: 0,
            last_edit_us: 0,
            last_window_us: 0,
            last_log_us: 0,
            display_table,
            pending_pair: None,
            pending_caret_fix: None,
            synthetic_arrows: Vec::new(),
            committed_prefix: String::new(),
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
        // 刚注入的方向键回流：原样放行，且不能消费 pending_pair（下一步收尾还要用）。
        if matches!(vk, 0x25 | 0x27) && self.take_synthetic_arrow(vk) {
            return false;
        }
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
        }

        // Shift 单击切换中英文，是搜狗用户最根深蒂固的手感。
        // Shift 本身不能被吃掉（应用还要用 Shift 选字、组合快捷键），所以这里只记账：
        // 按下时标记「单独按下」，中间按了别的键就作废，松开时统一结算。
        // 组字中也要记账：那时单击 Shift 会把已打出的拼音原样上屏再切英文。
        if vk == 0x10 {
            if !keys::is_control_held() && self.shift_click_enabled() {
                self.shift_alone = true;
            }
            return false;
        }
        // 任何其他键都把这次 Shift 变成"组合键的一部分"
        if !matches!(vk, 0x11 | 0x12 | 0x5B | 0x5C) {
            self.shift_alone = false;
        }

        // 一个键怎么处置全由 `plan` 决定。这里只负责执行，`would_eat` 用的是
        // 同一份判断，所以「吃掉但没输出」和「输出两次」都不会发生。
        // Ctrl / Alt 组合在 `plan` 里默认放行，只有用户显式改绑的内置键位会命中。
        let composing = self.session.is_active();
        let plan = self.plan(vk);
        if matches!(plan, Plan::Pass) && keys::is_control_held() {
            return false;
        }

        // 上一键补出的成对符号记账：这一键若不是那个闭符号，就作废。
        // 取出来在 Punct 分支里用，其余分支直接丢掉。
        let pending_pair = self.pending_pair.take();
        match plan {
            Plan::Pass => false,
            Plan::CommitAndPass => {
                self.commit_best(ctx);
                false
            }
            Plan::Width => {
                if composing {
                    self.commit_best(ctx);
                }
                self.toggle_full_width();
                crate::log::log(format!(
                    "切换全角/半角 → {}",
                    if self.full_width { "全角" } else { "半角" }
                ));
                true
            }
            Plan::ToggleLanguage => {
                self.toggle_open();
                crate::log::log(format!(
                    "切换中英文 → {}",
                    if self.open { "中文" } else { "英文" }
                ));
                true
            }
            Plan::Char(ch) => {
                if composing {
                    self.commit_best(ctx);
                }
                self.insert_text(ctx, &ch.to_string());
                true
            }
            Plan::Punct(punct) => {
                // 先上屏首选：这时光标前一个字符就是刚上屏的字，后面的引号
                // 正好落在它右边
                if composing {
                    self.commit_best(ctx);
                }
                self.insert_punct(ctx, punct, pending_pair);
                true
            }
            Plan::Key(key) => {
                let was_composing = composing;
                if !was_composing {
                    // 每次开始组字记一行：这是「按键到底有没有进 TIP」的第一手证据
                    crate::log::log(format!("开始组字 vk=0x{vk:02X}"));
                }
                if self.compose_start.is_none() {
                    self.compose_start = Some(std::time::Instant::now());
                    // 新的一次组字：光标可能已经不在原处了，分窗显示要重新定位
                    self.split_probed = false;
                }
                let mut src = self.engine.source();
                let t = std::time::Instant::now();
                let before = if key == Key::Backspace {
                    Some(self.session.clone())
                } else {
                    None
                };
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
                                self.compose_start = None;
                            }
                            false
                        }
                    }
                    Outcome::Commit(text) => {
                        let full = self.take_commit_text(&text);
                        self.end_composition(ctx, Some(&full));
                        true
                    }
                    Outcome::CommitPartial { text, rest } => {
                        if !self.handle_partial(ctx, &text) {
                            crate::log::log(format!(
                                "段落上屏后无法继续组字，丢弃剩余拼音 {rest:?}"
                            ));
                            self.session.cancel();
                            self.hide_window();
                        }
                        true
                    }
                    Outcome::RestorePrefix { text } => {
                        if self.composition.is_some() {
                            self.committed_prefix.clear();
                            if self.refresh(ctx) {
                                true
                            } else {
                                if let Some(before) = before {
                                    self.session = before;
                                }
                                self.committed_prefix = text;
                                false
                            }
                        } else if self.apply(ctx, EditOp::RemovePrefix(text)).is_some() {
                            self.refresh(ctx)
                        } else {
                            if let Some(before) = before {
                                self.session = before;
                            }
                            true
                        }
                    }
                    Outcome::Cancelled => {
                        self.cancel_keeping_prefix(ctx);
                        true
                    }
                    Outcome::PassThrough => {
                        // 翻页键到头了：键照样吃掉，别让 `-` 插进组字中间
                        matches!(key, Key::PageUp | Key::PageDown)
                    }
                }
            }
        }
    }

    /// 判断这个键该怎么办。不能有副作用。
    fn plan(&self, vk: u32) -> Plan {
        plan_key(
            &self.settings,
            self.open,
            self.session.is_active(),
            self.full_width,
            vk,
            keys::current_modifiers(),
            keys::is_caps_on(),
        )
    }

    /// 用户在快捷键设置里启用了「单击 Shift 切中英」。
    fn shift_click_enabled(&self) -> bool {
        shift_click_enabled_in(&self.settings.hotkeys)
    }

    /// 配置文件变了就重新加载。每秒最多 stat 一次：`GetFileAttributesEx`
    /// 级别的开销，落在每键路径上几乎测不出来。
    fn reload_settings_if_changed(&mut self) {
        const CHECK_EVERY: std::time::Duration = std::time::Duration::from_millis(1000);
        if self.last_settings_check.elapsed() < CHECK_EVERY {
            return;
        }
        self.last_settings_check = std::time::Instant::now();
        // 配置可能被设置窗或安装向导搬到别的目录：每次检查都重新解析指针
        let current = Settings::default_path();
        if current != self.settings_path {
            self.settings_path = current;
            self.settings_mtime = None;
        }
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
        self.session
            .set_arrows_select_candidate(fresh.engine.arrows_select_candidate);
        let display_table = SyllableTable::new(&fresh.engine.fuzzy_pairs());
        self.session.set_syllable_table(display_table.clone());
        self.display_table = display_table;
        self.settings = fresh;
        crate::log::log("配置已更新（设置界面保存）");
    }

    /// 这个键会不会被吃掉。`OnTestKeyDown` 用，不能有副作用。
    ///
    /// 与真正按键共用 [`TipState::plan`]：中文标点、全角字符、分隔符这些
    /// 「输入法自己产出字符」的键必须提前声明要了，否则 Chrome / Electron
    /// 会先把它当普通输入处理掉，出现两个逗号。
    pub fn would_eat(&self, vk: u32) -> bool {
        !matches!(self.plan(vk), Plan::Pass | Plan::CommitAndPass)
    }

    /// 这个键的按下事件要不要交给 TIP 处理。
    ///
    /// 与 `would_eat` 的区别：Shift 不会被吃掉，但 `shift_alone` 的记账必须看到
    /// 它的 key down。`OnTestKeyDown` 返回 false 时 TSF 根本不会调 `OnKeyDown`，
    /// 所以 Shift 必须在这里单独放行一个「要看一眼」的通道。
    ///
    /// 组字中也要放行：这时单击 Shift 要把已经打出来的拼音原样上屏再切英文，
    /// 拦掉 key down 就收不到「单独按了一下」这个信息。
    pub fn wants_key_down(&self, vk: u32) -> bool {
        vk == 0x10 && !keys::is_control_held() && self.shift_click_enabled()
    }

    /// 这个键的松开事件要不要交给 TIP 处理。同理，Shift 的 key up 是切中英文的
    /// 结算点，`OnTestKeyUp` 不放行的话 `OnKeyUp` 永远收不到。
    ///
    /// 有延后的光标补正时也要看修饰键松开：补正方向键必须等 Shift/Ctrl/Alt
    /// 全部松开后再注入，否则会被宿主当成 Shift+方向键（选中文字）。
    pub fn wants_key_up(&self, vk: u32) -> bool {
        if vk == 0x10 && self.shift_alone {
            return true;
        }
        self.pending_caret_fix.is_some() && is_modifier_vk(vk)
    }

    /// 按键松开。只关心 Shift：单独按下再松开就切换中英文；修饰键松开后
    /// 把延后的方向键补正发出去。
    ///
    /// 返回是否吃掉这个 key up。吃掉能让应用看不到"只按了一下 Shift"，
    /// 避免某些软件（比如 Photoshop）把空按 Shift 当成状态切换。
    pub fn handle_key_up(&mut self, vk: u32) -> bool {
        if vk == 0x10 {
            let alone = std::mem::take(&mut self.shift_alone);
            if alone && self.shift_click_enabled() {
                self.toggle_open();
                crate::log::log(format!(
                    "Shift 单击切换 → {}",
                    if self.open { "中文" } else { "英文" }
                ));
                return true;
            }
        }
        if should_flush_caret_fix(
            vk,
            self.pending_caret_fix.is_some(),
            modifiers_held_except(vk),
        ) {
            self.flush_pending_caret_fix();
        }
        false
    }

    /// 右键候选窗：提升/降低该候选的权重，然后按同一串输入刷新候选。
    pub fn adjust_weight(&mut self, page_index: usize, raise: bool) {
        let text = self
            .session
            .page_candidates()
            .get(page_index)
            .map(|c| c.text.clone());
        let Some(text) = text else {
            return;
        };
        if !self.engine.adjust_weight(&text, raise) {
            crate::log::log(format!("调权失败：引擎未连接（{text}）"));
            return;
        }
        let src = self.engine.source();
        self.session.requery(&src);
        self.update_window();
        crate::log::log(format!(
            "候选「{text}」权重{}",
            if raise { "提升" } else { "降低" }
        ));
    }

    /// 点击候选窗。
    pub fn pick(&mut self, page_index: usize) {
        let Some(ctx) = self.context.clone() else {
            return;
        };
        let mut src = self.engine.source();
        let outcome = self.session.commit_candidate(page_index, &mut src);
        match outcome {
            Outcome::Updated => {
                let _ = self.refresh(&ctx);
            }
            Outcome::Commit(text) => {
                let full = self.take_commit_text(&text);
                self.end_composition(&ctx, Some(&full));
            }
            Outcome::CommitPartial { text, rest } => {
                if !self.handle_partial(&ctx, &text) {
                    crate::log::log(format!("点击段落候选后无法继续组字，丢弃剩余拼音 {rest:?}"));
                    self.session.cancel();
                    self.hide_window();
                }
            }
            Outcome::RestorePrefix { text } => {
                if self.composition.is_some() {
                    self.committed_prefix.clear();
                    let _ = self.refresh(&ctx);
                } else if self.apply(&ctx, EditOp::RemovePrefix(text)).is_some() {
                    let _ = self.refresh(&ctx);
                }
            }
            Outcome::Cancelled => self.cancel_keeping_prefix(&ctx),
            Outcome::PassThrough => {}
        }
    }

    /// 段落候选上屏了一段：把前缀并进当前组字对象并刷新候选。
    ///
    /// 同窗显示时组字对象一直活着（不 End + Start），避免宿主把刚开的新组字
    /// 当成旧组字的清理对象一起终止。分窗显示时文档里本来就没有组字对象，
    /// 前缀直接插进文档，再按光标新位置摆拼音条和候选窗。
    fn handle_partial(&mut self, ctx: &ITfContext, text: &str) -> bool {
        if self.composition.is_some() {
            self.committed_prefix.push_str(text);
            if self.refresh(ctx) {
                return true;
            }
            // 写不回文档（只读区域等）：把组字撤掉，别留半截前缀
            self.end_composition(ctx, None);
            return false;
        }
        if self
            .apply(ctx, EditOp::End(None, Some(text.to_string())))
            .is_none()
        {
            return false;
        }
        // 光标跟着前缀往右挪了；重读一次，让拼音条和候选窗贴到新位置
        let _ = self.probe_caret(ctx);
        if self.refresh(ctx) {
            return true;
        }
        self.hide_window();
        false
    }

    /// 整段上屏时把「已经逐段选定的前缀」拼回最终文字。
    fn take_commit_text(&mut self, tail: &str) -> String {
        if self.committed_prefix.is_empty() {
            return tail.to_string();
        }
        let mut full = std::mem::take(&mut self.committed_prefix);
        full.push_str(tail);
        full
    }

    /// Esc 取消时保留已经选定的前缀，只丢掉还没上屏的剩余拼音。
    fn cancel_keeping_prefix(&mut self, ctx: &ITfContext) {
        let prefix = std::mem::take(&mut self.committed_prefix);
        if self.composition.is_some() && !prefix.is_empty() {
            self.end_composition(ctx, Some(&prefix));
        } else {
            self.end_composition(ctx, None);
        }
    }

    /// 当前组字内容变化后：更新文档里的拼音、刷新候选窗。返回文档是否改成功。
    fn refresh(&mut self, ctx: &ITfContext) -> bool {
        let input = self.session.input().to_string();
        let caret = self.session.caret();
        // 组字区显示按音节加了分隔符（`zhe'ge'ci`），用户能看到音节边界；
        // 候选仍按原始输入算。
        let (display, display_caret) = self.display_input(&input, caret);

        if self.settings.ui.split_composition {
            // 分窗显示：拼音不写进文档，画在自己的小窗里。这里先探一次光标位置——
            // 探不到（某些应用不给选区矩形）就这一次退回同窗，拼音照旧写进文档，
            // 不能让候选窗落在屏幕角上。
            if !self.split_probed {
                self.split_probed = true;
                self.split_active = self.probe_caret(ctx);
                if self.split_active {
                    crate::log::log("分窗显示：拼音走独立窗口，文档里不留组字");
                } else {
                    crate::log::log("分窗显示开启，但拿不到光标位置，这次仍写进文档");
                }
            }
            if self.split_active {
                if self.update_comp_window(&display, display_caret) {
                    let t = std::time::Instant::now();
                    self.update_window();
                    self.last_window_us += t.elapsed().as_micros();
                    return true;
                }
                // 拼音条建不出来：这一次退回同窗显示，拼音照旧写进文档，
                // 至少候选还能用。下次组字再试。
                self.split_active = false;
                self.split_probed = true;
            }
        } else if self.split_active {
            self.split_active = false;
        }

        // 同窗显示时，已经逐段选定的前缀也在这个组字对象里：文档里写
        // 「前缀 + 剩下的拼音」，插入点跟着往后挪前缀的长度（UTF-16 单位）。
        let (doc_text, doc_caret) = if self.committed_prefix.is_empty() {
            (display, display_caret)
        } else {
            let offset = self.committed_prefix.encode_utf16().count();
            (
                format!("{}{}", self.committed_prefix, display),
                display_caret + offset,
            )
        };
        let op = match self.composition.clone() {
            Some(comp) => EditOp::Update(comp, doc_text, doc_caret),
            None => EditOp::Start(doc_text, self.comp_sink.clone()),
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

    /// 只读一次光标位置，不改文档。分窗显示靠它定位。
    fn probe_caret(&mut self, ctx: &ITfContext) -> bool {
        let Some(outcome) = self.apply_read(ctx, EditOp::Caret) else {
            return false;
        };
        match outcome.caret {
            Some((x, y, h)) => {
                self.caret = Some((x, y, h));
                true
            }
            None => false,
        }
    }

    /// 组字区里显示的拼音：按音节插 `'`（`zhegeci` → `zhe'ge'ci`），
    /// 并把插入点换算到显示串里的位置。
    ///
    /// 用户手打的分隔符原样保留，不会重复插入。
    fn display_input(&self, input: &str, caret: usize) -> (String, usize) {
        self.display_table.segment_display(input, caret)
    }

    /// 结束组字。`text` 为上屏内容，`None` 表示撤销。
    fn end_composition(&mut self, ctx: &ITfContext, text: Option<&str>) {
        let comp = self.composition.take();
        let _ = self.apply(ctx, EditOp::End(comp, text.map(str::to_string)));
        self.committed_prefix.clear();
        self.split_active = false;
        self.split_probed = false;
        self.record_stats(text);
        self.caret = None;
        self.hide_window();
    }

    /// 记一次上屏的耗时，交给引擎累加。
    ///
    /// 统计开关关着时只把计时清掉、不发消息：模式切换后不该把上一段的时间
    /// 攒到下一段上。
    fn record_stats(&mut self, text: Option<&str>) {
        let elapsed = self
            .compose_start
            .take()
            .map(|t| t.elapsed().as_millis().min(u32::MAX as u128) as u32)
            .unwrap_or(0);
        let Some(text) = text else {
            return;
        };
        if !self.settings.stats.enabled || text.is_empty() {
            return;
        }
        self.engine.record_stats(text, elapsed);
    }

    /// 上屏首选。组字中敲标点、按空格都走这里。
    ///
    /// 首选可能是只吃前几个音节的段落候选（例如整串没有词条时），这时
    /// 继续把剩下的拼音整串选完，别让标点卡在还没上屏的拼音中间。
    fn commit_best(&mut self, ctx: &ITfContext) {
        loop {
            let mut src = self.engine.source();
            // 光标停在中间时也要整串上屏：标点不能插进还没上屏的拼音中间
            match self.session.commit_whole(&mut src) {
                Outcome::Commit(text) => {
                    let full = self.take_commit_text(&text);
                    self.end_composition(ctx, Some(&full));
                    return;
                }
                Outcome::CommitPartial { text, rest } => {
                    if !self.handle_partial(ctx, &text) {
                        crate::log::log(format!("上屏首选时无法继续组字，丢弃剩余拼音 {rest:?}"));
                        self.session.cancel();
                        self.hide_window();
                        return;
                    }
                }
                Outcome::Cancelled => {
                    self.cancel_keeping_prefix(ctx);
                    return;
                }
                _ => return,
            }
        }
    }

    /// 处理一个中文标点：成对符号补全，弯引号看上下文。
    ///
    /// 三条规则：
    /// - 右边紧邻的字符已经是配对的闭符号：只把插入点挪过去收尾，不再补一对。
    /// - 弯引号看前一个字符：前一个是字母、汉字或开引号就出闭引号，否则补一对。
    /// - 其余开符号时把闭符号一起补上，插入点退回两个符号之间。
    ///
    /// `pending` 是「上一键刚补了一对」的记账，用于 TSF 读不到右侧字符的宿主
    /// （个别应用对外发的 range 不给文本）。
    fn insert_punct(
        &mut self,
        ctx: &ITfContext,
        punct: keys::Punct,
        pending: Option<(char, std::time::Instant)>,
    ) {
        // 一次只读会话同时拿左右两侧的字符：弯引号要判前一个字，
        // 每键跑两次编辑会话在大文档里是白扔的开销。
        let peek = self.apply_read(ctx, EditOp::Peek);
        let ahead = peek.as_ref().and_then(|o| o.next_char);
        let prev = peek.as_ref().and_then(|o| o.prev_char);
        match decide_punct(punct, prev, ahead, pending) {
            PunctAction::InsertText(text) => self.insert_text(ctx, text),
            PunctAction::Skip { close } => self.skip_right(ctx, close),
            PunctAction::Pair { open, close } => self.insert_pair(ctx, open, close, ahead),
        }
    }

    /// 补一对符号并把插入点退到中间。
    ///
    /// 不依赖 TSF 的 `SetSelection`：Chromium/Electron 在非组字会话里只改自己
    /// 的选区缓存，不同步回 Blink，光标实际留在整段之后。这里按普通文本插入
    /// （所有宿主插入后光标都在末尾），再始终注入真实左方向键退回闭符号前面。
    /// 修饰键还按着时延后到松开再发，避免变成 Shift+方向键选中文字。
    fn insert_pair(&mut self, ctx: &ITfContext, open: &str, close: &str, ahead: Option<char>) {
        let close_chars = close.chars().count().max(1);
        let mut text = String::with_capacity(open.len() + close.len());
        text.push_str(open);
        text.push_str(close);
        if self
            .apply(ctx, EditOp::End(None, Some(text.clone())))
            .is_none()
        {
            crate::log::log(format!("成对标点插入失败 {text}"));
            return;
        }
        // 记下这对的闭符号：下一次按同一个键，即使读不到右侧字符也能认出「这是收尾」。
        self.pending_pair = close.chars().next().map(|c| (c, std::time::Instant::now()));
        self.caret = None;
        self.hide_window();
        crate::log::log(format!(
            "补全配对 {text}（右边是 {ahead:?}，回退 {close_chars} 格）"
        ));
        self.inject_arrows(0x25, close_chars, &format!("补全配对 {text} 回退"));
    }

    /// 收尾：把插入点挪过右边已经存在的闭符号。
    ///
    /// 不用 TSF 的 `SetSelection`：Chromium 在非组字会话里会先接受选区修改、
    /// 又不把它同步回 Blink，造成 TSF 缓存和真实光标错位。直接注入真实右方向键，
    /// 让宿主自己的光标逻辑去挪，所有宿主行为一致。
    fn skip_right(&mut self, ctx: &ITfContext, close: &str) {
        let n = close.chars().count().max(1);
        if !self.inject_arrows(0x27, n, &format!("跳过闭符号 {close}")) {
            // 注入被拦（UIPI 等）时的退路：只改 TSF 选区。部分宿主会忽略它，
            // 但至少比什么都不做好，失败原因已在上一条日志里。
            let _ = self.apply(ctx, EditOp::SkipRight(n));
        }
        // 插入点动过了，上次记的光标位置作废；候选窗这会儿也该收起来
        self.caret = None;
        self.hide_window();
    }

    /// 注入 `count` 次方向键（按下+松开）。光标补正和收尾跳过都靠它。
    ///
    /// 修饰键还按着就先记账，等 `handle_key_up` 在修饰键松开后补发。
    /// 不在这里临时松开 Shift：系统会多生成 Shift keydown，物理 Shift 松开时
    /// 容易把「打符号用的 Shift」误判成单击切中英文。
    fn inject_arrows(&mut self, vk: u16, count: usize, tag: &str) -> bool {
        if count == 0 {
            return true;
        }
        if modifiers_held() {
            self.pending_caret_fix = Some(PendingCaretFix {
                vk,
                count,
                tag: tag.to_string(),
            });
            crate::log::log(format!(
                "光标补正延后 vk=0x{vk:02X}×{count}（{tag}）：等修饰键松开"
            ));
            return true;
        }
        self.pending_caret_fix = None;
        self.send_arrows(vk, count, tag)
    }

    /// 修饰键松开后，把延后的方向键补正发出去。
    fn flush_pending_caret_fix(&mut self) {
        let Some(fix) = self.pending_caret_fix.take() else {
            return;
        };
        crate::log::log(format!(
            "修饰键已松开，补发光标补正 vk=0x{:02X}×{}（{}）",
            fix.vk, fix.count, fix.tag
        ));
        self.send_arrows(fix.vk, fix.count, &fix.tag);
    }

    /// 真正调用 `SendInput` 注入方向键。
    fn send_arrows(&mut self, vk: u16, count: usize, tag: &str) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
            SendInput, VIRTUAL_KEY,
        };
        if count == 0 {
            return true;
        }
        let mut inputs = Vec::with_capacity(count * 2);
        for _ in 0..count {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != inputs.len() as u32 {
            crate::log::log(format!(
                "光标补正注入方向键失败（vk=0x{vk:02X}×{count}，{tag}）：SendInput 只送入 {sent}/{}",
                inputs.len()
            ));
            false
        } else {
            let now = std::time::Instant::now();
            self.synthetic_arrows
                .retain(|(_, t)| now.duration_since(*t) < std::time::Duration::from_secs(2));
            self.synthetic_arrows
                .extend(std::iter::repeat_n((vk as u32, now), count));
            if self.synthetic_arrows.len() > 64 {
                let cut = self.synthetic_arrows.len() - 64;
                self.synthetic_arrows.drain(..cut);
            }
            crate::log::log(format!("注入方向键 vk=0x{vk:02X}×{count}（{tag}）"));
            true
        }
    }

    /// 这个方向键是不是我们刚注入、还没回流的。只看不消费：`OnTestKeyDown`
    /// 放行后宿主会再调 `OnKeyDown`，由 `handle_vk_inner` 消费并跳过后续状态。
    pub fn has_synthetic_arrow(&mut self, vk: u32) -> bool {
        let now = std::time::Instant::now();
        self.synthetic_arrows
            .retain(|(_, t)| now.duration_since(*t) < std::time::Duration::from_secs(2));
        self.synthetic_arrows.iter().any(|(v, _)| *v == vk)
    }

    /// 这个方向键是不是我们刚注入的。注入的箭头会经 TSF 回流到本 TIP，
    /// 要原样放行且不能清掉 `pending_pair`（用户下一键还要靠它判断收尾）。
    pub fn take_synthetic_arrow(&mut self, vk: u32) -> bool {
        let now = std::time::Instant::now();
        let Some(pos) = self.synthetic_arrows.iter().position(|(v, t)| {
            *v == vk && now.duration_since(*t) < std::time::Duration::from_secs(2)
        }) else {
            return false;
        };
        self.synthetic_arrows.remove(pos);
        true
    }

    /// 直接往光标处插入一段文字（不走组字）。中文标点用。
    fn insert_text(&mut self, ctx: &ITfContext, text: &str) {
        let _ = self.apply(ctx, EditOp::End(None, Some(text.to_string())));
        self.caret = None;
        self.hide_window();
    }

    /// 跑一次编辑会话，拿回执行结果。
    fn apply(&mut self, ctx: &ITfContext, op: EditOp) -> Option<EditOutcome> {
        self.apply_with(ctx, op, TF_ES_READWRITE)
    }

    /// 只读的编辑会话。读光标前的字符用，拿写锁没有意义，
    /// 有些应用（只读文档、受限视图）会干脆不给。
    fn apply_read(&mut self, ctx: &ITfContext, op: EditOp) -> Option<EditOutcome> {
        self.apply_with(ctx, op, TF_ES_READ)
    }

    fn apply_with(
        &mut self,
        ctx: &ITfContext,
        op: EditOp,
        flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    ) -> Option<EditOutcome> {
        let t = std::time::Instant::now();
        let (session, slot) = EditSession::make(ctx, op);
        let session: ITfEditSession = session.into();
        let hr = unsafe { ctx.RequestEditSession(self.client_id, &session, TF_ES_SYNC | flags) };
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
        win.set_candidate_selection(self.settings.engine.arrows_select_candidate);
        win.update(
            &items,
            &hint,
            self.session.highlight(),
            self.settings.ui.horizontal,
            &appearance,
        );
        // 分窗显示时拼音条占住光标正下方，候选要再往下让一个拼音条的高度。
        // 两者之间那道缝按缩放比放大：拼音条的高度已经是缩放后的像素了。
        let seam = (10.0 * srf_ui::dpi::scale(win.hwnd())).round() as i32;
        let gap = if self.split_active {
            self.comp_window.as_ref().map(|w| w.height()).unwrap_or(0) + seam
        } else {
            seam
        };
        match self.caret {
            Some((x, y, h)) => {
                win.show_below(x, y, h, gap);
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
        if let Some(win) = &self.comp_window {
            win.hide();
        }
    }

    /// 刷新拼音条。分窗显示时每键都调，和候选窗一样吃同一份外观设置。
    /// 返回窗口是否可用：建不出来就返回 `false`，让调用方退回同窗显示。
    fn update_comp_window(&mut self, display: &str, caret: usize) -> bool {
        if self.comp_window.is_none() {
            match CompositionWindow::new() {
                Ok(win) => self.comp_window = Some(win),
                Err(err) => {
                    crate::log::log(format!("拼音条建不出来：{}", err.code()));
                    return false;
                }
            }
        }
        let appearance = self.settings.appearance.clone();
        let caret_pos = self.caret;
        let Some(win) = self.comp_window.as_mut() else {
            return false;
        };
        win.update(display, caret, &appearance);
        if let Some((x, y, h)) = caret_pos {
            win.show_at(x, y, h);
        }
        true
    }

    /// 切换全角/半角。Shift+Space 走这条路：全角状态是全局的（存在共享内存头部），
    /// 必须经引擎写一份，别的窗口才能跟着变。
    pub fn toggle_full_width(&mut self) {
        self.full_width = !self.full_width;
        self.engine.set_full_width(self.full_width);
    }

    /// 切换中英文。Shift 单击走这条路。
    pub fn toggle_open(&mut self) {
        let open = !self.open;
        if let Some(comp) = self.compartment.clone() {
            crate::compartment::set_open(&comp, open);
        }
        self.open = open;
        if !open {
            // 切到英文：已经打出来的拼音按原样上屏，英文方式落到文档里。
            // 搜狗就是这个行为——打一半拼音单击 Shift，拼音字母直接变成文本，
            // 不会凭空消失；要不想要它，切英文前后按 Esc 即可（Esc 仍是撤销）。
            let input = self.session.input().to_string();
            let prefix = std::mem::take(&mut self.committed_prefix);
            let full = format!("{prefix}{input}");
            if let Some(ctx) = self.context.clone() {
                if full.is_empty() {
                    self.end_composition(&ctx, None);
                } else {
                    crate::log::log(format!("Shift 切英文 → 原样上屏 {full}"));
                    self.end_composition(&ctx, Some(&full));
                }
            }
            self.session.cancel();
            self.hide_window();
        }
    }

    /// 焦点变化。离开输入框时把组字撤掉，别把拼音留在文档里。
    pub fn focus_changed(&mut self, foreground: bool) {
        if foreground {
            return;
        }
        // 离开输入框和右键进设置是同一种收尾：趁上下文还在手里，
        // 主动把文档里的组字撤掉（已选定的中文前缀保留）。
        self.discard_composition();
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
            // 切到英文：没上屏的拼音撤掉，已逐段选定的前缀保留
            if let Some(ctx) = self.context.clone() {
                self.cancel_keeping_prefix(&ctx);
            }
            self.session.cancel();
            self.hide_window();
        }
        if self.open != open {
            self.open = open;
        }
    }

    /// 主动放弃当前组字：把文档里的拼音撤掉，已经逐段选定的中文前缀保留。
    ///
    /// 右键候选窗打开设置/关于之前调用：设置窗口会抢走焦点，等系统按「失去焦点」
    /// 通知过来时组字可能已被应用或文档焦点回调清掉，文档里刚打进去的拼音就会
    /// 留在原地像上了屏。趁文档还拿着焦点、组字对象还在手里，先走一次
    /// `End(None)` 把组字区清空再收起输入法状态。
    pub fn discard_composition(&mut self) {
        if self.composition.is_none()
            && !self.session.is_active()
            && self.committed_prefix.is_empty()
        {
            self.hide_window();
            return;
        }
        if let Some(ctx) = self.context.clone() {
            if self.composition.is_some() && !self.committed_prefix.is_empty() {
                // 已经逐段选定的前缀是用户明确要的字，保留它、只撤剩余拼音
                self.cancel_keeping_prefix(&ctx);
            } else {
                self.end_composition(&ctx, None);
            }
        } else {
            self.composition = None;
            self.hide_window();
        }
        self.session.cancel();
        self.committed_prefix.clear();
        self.caret = None;
        self.pending_caret_fix = None;
        self.synthetic_arrows.clear();
    }

    /// 文档里已经没有组字（应用自己结束了它），把内存状态清掉。
    pub fn reset_composition(&mut self) {
        self.composition = None;
        self.committed_prefix.clear();
        self.session.cancel();
        self.caret = None;
        self.hide_window();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use srf_config::Hotkey;

    #[test]
    fn right_char_prefers_what_the_document_says() {
        let now = std::time::Instant::now();
        // 文档读得到：说了算，记账不起作用
        assert_eq!(
            right_char(Some('a'), Some(('）', now)), Some('）')),
            Some('a')
        );
    }

    #[test]
    fn right_char_falls_back_to_the_pair_just_inserted() {
        let now = std::time::Instant::now();
        // 宿主读不到右侧字符，但上一键刚补的正是「）」
        assert_eq!(right_char(None, Some(('）', now)), Some('）')), Some('）'));
        // 记账里是别的闭符号：不能拿它冒充
        assert_eq!(right_char(None, Some(('」', now)), Some('）')), None);
        // 没有记账
        assert_eq!(right_char(None, None, Some('）')), None);
        // 没有闭符号（Plain 标点走不到这里）
        assert_eq!(right_char(Some('a'), Some(('）', now)), None), None);
    }

    #[test]
    fn stale_pair_memory_expires() {
        let old = std::time::Instant::now() - PENDING_PAIR_TTL - std::time::Duration::from_secs(1);
        assert_eq!(right_char(None, Some(('）', old)), Some('）')), None);
    }

    #[test]
    fn deferred_caret_fix_waits_for_modifier_release() {
        // Shift 松开且没有别的修饰键按着：补发
        assert!(should_flush_caret_fix(0x10, true, false));
        // 左右 Shift 的具体虚拟键也算
        assert!(should_flush_caret_fix(0xA0, true, false));
        assert!(should_flush_caret_fix(0xA1, true, false));
        // Ctrl 或 Alt 还按着：继续等
        assert!(!should_flush_caret_fix(0x10, true, true));
        // 松开的是普通键：不归它结算
        assert!(!should_flush_caret_fix(0x41, true, false));
        // 没有待办：什么都不做
        assert!(!should_flush_caret_fix(0x10, false, false));
    }

    #[test]
    fn open_punct_skips_only_when_the_close_is_really_next() {
        let now = std::time::Instant::now();
        let paren = keys::classify("（");
        // 右边就是闭符号：收尾，不再补一对
        assert_eq!(
            decide_punct(paren, None, Some('）'), None),
            PunctAction::Skip { close: "）" }
        );
        // 右边读不到，但上一键刚补的正是这个闭符号
        assert_eq!(
            decide_punct(paren, None, None, Some(('）', now))),
            PunctAction::Skip { close: "）" }
        );
        // 右边是换行/空格/别的字符：不跳过，正常补一对
        for ahead in [Some('\n'), Some(' '), Some('a')] {
            assert_eq!(
                decide_punct(paren, None, ahead, Some(('）', now))),
                PunctAction::Pair {
                    open: "（",
                    close: "）"
                }
            );
        }
        // 没有记账也不能跳过
        assert_eq!(
            decide_punct(paren, None, None, None),
            PunctAction::Pair {
                open: "（",
                close: "）"
            }
        );
        // 记账里是别的闭符号：不能冒充
        assert_eq!(
            decide_punct(paren, None, None, Some(('】', now))),
            PunctAction::Pair {
                open: "（",
                close: "）"
            }
        );
    }

    #[test]
    fn close_punct_skips_when_same_close_is_next() {
        let bracket = keys::classify("】");
        assert_eq!(
            decide_punct(bracket, None, Some('】'), None),
            PunctAction::Skip { close: "】" }
        );
        assert_eq!(
            decide_punct(bracket, None, Some('a'), None),
            PunctAction::InsertText("】")
        );
    }

    #[test]
    fn quotes_open_and_close_by_previous_character() {
        let single = keys::Punct::Quote { single: true };
        let double = keys::Punct::Quote { single: false };
        // 字母、汉字后面是闭引号
        assert_eq!(
            decide_punct(single, Some('你'), None, None),
            PunctAction::InsertText("’")
        );
        assert_eq!(
            decide_punct(double, Some('a'), None, None),
            PunctAction::InsertText("”")
        );
        // 空处、空白、普通标点后面补一对
        for prev in [None, Some(' '), Some('，')] {
            assert_eq!(
                decide_punct(double, prev, None, None),
                PunctAction::Pair {
                    open: "“",
                    close: "”"
                }
            );
            assert_eq!(
                decide_punct(single, prev, None, None),
                PunctAction::Pair {
                    open: "‘",
                    close: "’"
                }
            );
        }
        // 紧跟开引号 → 补闭引号（不是再开一对）
        assert_eq!(
            decide_punct(double, Some('“'), None, None),
            PunctAction::InsertText("”")
        );
        // 紧跟闭引号 → 开新的一对
        assert_eq!(
            decide_punct(double, Some('”'), None, None),
            PunctAction::Pair {
                open: "“",
                close: "”"
            }
        );
        // 右边就是这个闭引号 → 先收尾
        assert_eq!(
            decide_punct(double, Some('你'), Some('”'), None),
            PunctAction::Skip { close: "”" }
        );
    }

    fn defaults() -> Settings {
        Settings::default()
    }

    #[test]
    fn default_builtin_hotkeys_match_the_fixed_behaviour() {
        let s = defaults();
        let idle = plan_key(&s, true, false, false, 0x41, Modifiers::NONE, false);
        assert!(matches!(idle, Plan::Key(Key::Char('a'))));

        // Shift+空格 切全半角；执行前不依赖是否在组字
        let width = plan_key(&s, true, false, false, 0x20, Modifiers::SHIFT, false);
        assert_eq!(width, Plan::Width);

        // 组字中：减号/等号翻页、空格首选上屏、回车原样上屏、Esc 取消、数字选词
        let composing = |vk, mods| plan_key(&s, true, true, false, vk, mods, false);
        assert_eq!(composing(0xBD, Modifiers::NONE), Plan::Key(Key::PageUp));
        assert_eq!(composing(0xBB, Modifiers::NONE), Plan::Key(Key::PageDown));
        assert_eq!(composing(0x20, Modifiers::NONE), Plan::Key(Key::Space));
        assert_eq!(composing(0x0D, Modifiers::NONE), Plan::Key(Key::Enter));
        assert_eq!(composing(0x1B, Modifiers::NONE), Plan::Key(Key::Escape));
        assert_eq!(composing(0x31, Modifiers::NONE), Plan::Key(Key::Digit(1)));
        assert_eq!(composing(0x39, Modifiers::NONE), Plan::Key(Key::Digit(9)));
        assert_eq!(composing(0x30, Modifiers::NONE), Plan::Key(Key::Digit(0)));
        // 空闲时这些键都放行给应用（英文状态，避开中文标点的减号/等号改写）
        let idle = |vk, mods| plan_key(&s, false, false, false, vk, mods, false);
        assert_eq!(idle(0xBD, Modifiers::NONE), Plan::Pass);
        assert_eq!(idle(0xBB, Modifiers::NONE), Plan::Pass);
        assert_eq!(idle(0x31, Modifiers::NONE), Plan::Pass);
        assert_eq!(idle(0x20, Modifiers::NONE), Plan::Pass);
        assert_eq!(idle(0x1B, Modifiers::NONE), Plan::Pass);
    }

    #[test]
    fn disabled_hotkeys_stop_handling_their_keys() {
        let mut s = defaults();
        s.hotkeys.toggle_width = Hotkey::disabled();
        s.hotkeys.page_prev = Hotkey::disabled();
        s.hotkeys.page_next = Hotkey::disabled();
        s.hotkeys.digit_pick = Hotkey::disabled();
        s.hotkeys.commit_first = Hotkey::disabled();
        s.hotkeys.commit_raw = Hotkey::disabled();
        s.hotkeys.cancel_composition = Hotkey::disabled();
        s.hotkeys.shift_language = Hotkey::disabled();

        // 切全角停用：Shift+空格空闲时就是普通空格
        assert_eq!(
            plan_key(&s, true, false, false, 0x20, Modifiers::SHIFT, false),
            Plan::Pass
        );
        // 翻页停用：组字中减号不再翻页，先上屏首选再把键交给应用
        assert_eq!(
            plan_key(&s, true, true, false, 0xBD, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        // 数字选词停用：数字不再是选词键，同样先上屏首选
        assert_eq!(
            plan_key(&s, true, true, false, 0x31, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        // 空格/回车停用：退化成「先上屏首选再交给应用」
        assert_eq!(
            plan_key(&s, true, true, false, 0x20, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        assert_eq!(
            plan_key(&s, true, true, false, 0x0D, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        // Esc 停用：原样放行
        assert_eq!(
            plan_key(&s, true, true, false, 0x1B, Modifiers::NONE, false),
            Plan::Pass
        );
        // Shift 单击停用：不记账、不收 key up
        assert!(!shift_click_enabled_in(&s.hotkeys));
    }

    #[test]
    fn hotkeys_can_be_rebound() {
        let mut s = defaults();
        s.hotkeys.toggle_width = "Ctrl+Alt+W".parse().unwrap();
        s.hotkeys.page_next = "F3".parse().unwrap();
        s.hotkeys.digit_pick = "Q".parse().unwrap();
        s.hotkeys.commit_first = "Semicolon".parse().unwrap();
        s.hotkeys.toggle_language = "Ctrl+Alt+L".parse().unwrap();

        // 新绑定命中
        assert_eq!(
            plan_key(
                &s,
                true,
                true,
                false,
                b'W' as u32,
                Modifiers::CONTROL | Modifiers::ALT,
                false
            ),
            Plan::Width
        );
        assert_eq!(
            plan_key(&s, true, true, false, 0x72, Modifiers::NONE, false),
            Plan::Key(Key::PageDown)
        );
        assert_eq!(
            plan_key(&s, true, true, false, b'Q' as u32, Modifiers::NONE, false),
            Plan::Key(Key::Digit(1))
        );
        // 非数字主键只承接首选，W 也不再是候选 2
        assert_eq!(
            plan_key(&s, true, true, false, b'W' as u32, Modifiers::NONE, false),
            Plan::Key(Key::Char('w'))
        );
        assert_eq!(
            plan_key(&s, true, true, false, 0x31, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        assert_eq!(
            plan_key(&s, true, true, false, 0xBA, Modifiers::NONE, false),
            Plan::Key(Key::Space)
        );
        assert_eq!(
            plan_key(
                &s,
                true,
                false,
                false,
                b'L' as u32,
                Modifiers::CONTROL | Modifiers::ALT,
                false
            ),
            Plan::ToggleLanguage
        );
        // 旧默认键位不再生效：Shift+空格恢复成普通空格，`=` 放行给应用
        assert_eq!(
            plan_key(&s, true, false, false, 0x20, Modifiers::SHIFT, false),
            Plan::Pass
        );
        assert_eq!(
            plan_key(&s, true, true, false, 0xBB, Modifiers::NONE, false),
            Plan::CommitAndPass
        );
        // 显式绑成 Ctrl 组合的键会从应用手里接走；没绑的 Ctrl 组合照旧放行
        assert_eq!(
            plan_key(
                &s,
                true,
                false,
                false,
                b'C' as u32,
                Modifiers::CONTROL,
                false
            ),
            Plan::Pass
        );
    }

    #[test]
    fn bare_shift_binding_is_settled_on_key_up() {
        let mut s = defaults();
        assert!(shift_click_enabled_in(&s.hotkeys));
        // 裸 Shift 不参与普通 plan 匹配（key down 由 shift_alone 记账）
        assert_eq!(
            plan_key(&s, true, false, false, 0x10, Modifiers::SHIFT, false),
            Plan::Pass
        );
        s.hotkeys.shift_language = Hotkey::disabled();
        s.hotkeys.toggle_language = "Ctrl+Shift+Space".parse().unwrap();
        assert!(!shift_click_enabled_in(&s.hotkeys));
        // 把组合键绑成裸 Shift 同样算启用单击切换
        s.hotkeys.toggle_language = "Shift".parse().unwrap();
        assert!(shift_click_enabled_in(&s.hotkeys));
    }

    #[test]
    fn half_width_digits_stay_half_width_in_full_width_mode() {
        let mut s = defaults();
        s.engine.half_width_digits = true;
        // 英文全角状态：字母转全角，数字放行给系统出半角
        assert_eq!(
            plan_key(&s, false, false, true, b'A' as u32, Modifiers::NONE, false),
            Plan::Char('ａ')
        );
        assert_eq!(
            plan_key(&s, false, false, true, 0x31, Modifiers::NONE, false),
            Plan::Pass
        );
        assert_eq!(
            plan_key(&s, false, false, true, 0x31, Modifiers::SHIFT, false),
            Plan::Pass
        );
        // 中文空闲状态同理：数字不再输出全角「１」
        assert_eq!(
            plan_key(&s, true, false, true, 0x31, Modifiers::NONE, false),
            Plan::Pass
        );
        // 中文标点不受半角数字开关影响
        assert!(matches!(
            plan_key(&s, true, false, true, 0xBC, Modifiers::NONE, false),
            Plan::Punct(_)
        ));
        // 关掉开关后恢复全角数字
        s.engine.half_width_digits = false;
        assert_eq!(
            plan_key(&s, false, false, true, 0x31, Modifiers::NONE, false),
            Plan::Char('１')
        );
        assert_eq!(
            plan_key(&s, true, false, true, 0x31, Modifiers::NONE, false),
            Plan::Char('１')
        );
    }
}
