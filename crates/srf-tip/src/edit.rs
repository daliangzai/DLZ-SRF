//! TSF 编辑会话：真正改文档的那几行代码。
//!
//! 动文档必须走编辑会话，而且要在文档所属线程上跑。我们把要做的动作打包成
//! [`EditOp`]，交给 `ITfEditSession` 执行，执行结果放回一个共享格子里。
//!
//! 组字对象 `ITfComposition` 自己持有引用，跨调用保存是 TSF 允许的做法；
//! 应用如果中途结束了组字（切窗口、点别处），后续调用会失败，那时按"没有组字"处理。

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use windows::Win32::Foundation::{E_FAIL, E_POINTER, RECT};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::TextServices::{
    GUID_PROP_ATTRIBUTE, ITfComposition, ITfCompositionSink, ITfContext, ITfContextComposition,
    ITfContextView, ITfEditSession, ITfEditSession_Impl, ITfRange, TF_AE_END, TF_AE_NONE,
    TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::core::{BOOL, Error, Interface, Result, implement};

use crate::display;

/// 一次编辑要做什么。
pub enum EditOp {
    /// 在光标处插入拼音并开始组字。
    /// 第二个参数接收组字被应用终止的通知。
    Start(String, Option<ITfCompositionSink>),
    /// 组字内容换成新的拼音，并把系统光标放进组字里的第 `caret` 个字符处。
    ///
    /// `caret` 是拼音串里的插入点：左右键挪它，打字插在它前面。组字文本是系统
    /// 画的，光标也在组字里，用户能直接看到自己在改哪一段拼音。
    Update(ITfComposition, String, usize),
    /// 结束组字：`Some` 上屏这些字，`None` 撤销。
    End(Option<ITfComposition>, Option<String>),
    /// 读光标前一个和右边一个字符，不改文档。自动补全闭符号用。
    Peek,
    /// 只把插入点往右挪 `usize` 个字符，不插任何东西。
    /// 右边已经是闭符号时用：再按一次引号就是「收尾」，不该补出第二对。
    SkipRight(usize),
    /// 撤回光标前本次逐段上屏的文字，校验内容防止删除宿主的其他文本。
    RemovePrefix(String),
    /// 什么都不改，只读一次光标位置。分窗显示用：拼音不进文档，
    /// 候选窗与拼音条还得知道贴在哪儿。
    Caret,
}

impl EditOp {
    /// 日志里用的名字。
    fn name(&self) -> &'static str {
        match self {
            Self::Start(..) => "Start",
            Self::Update(..) => "Update",
            Self::End(Some(_), Some(_)) => "End+上屏",
            Self::End(_, _) => "End+撤销",
            Self::Peek => "Peek",
            Self::SkipRight(_) => "SkipRight",
            Self::RemovePrefix(_) => "RemovePrefix",
            Self::Caret => "Caret",
        }
    }
}

/// 编辑会话的执行结果。
#[derive(Default)]
pub struct EditOutcome {
    /// 现在是否处于组字状态
    pub composing: bool,
    /// 新开始的组字对象，调用方要留着
    pub composition: Option<ITfComposition>,
    /// 光标位置（屏幕坐标，物理像素）：左、下、行高
    pub caret: Option<(i32, i32, i32)>,
    /// 光标前一个字符，只有 `Peek` 会填
    pub prev_char: Option<char>,
    /// 光标右边一个字符，只有 `Peek` 会填
    pub next_char: Option<char>,
}

#[implement(ITfEditSession)]
pub struct EditSession {
    context: ITfContext,
    op: EditOp,
    outcome: EditSlot,
}

/// 编辑会话的执行结果格子。
///
/// 分三态：`None` = 会话还没跑（异步投递或投递失败），`Some(Err)` = 跑了但没改成，
/// `Some(Ok)` = 成功。之前用 `Option<EditOutcome>` 把后两者混成一个 `default()`，
/// 编辑失败被当成「成功但什么都没变」，候选窗于是永远拿不到光标位置。
pub type EditSlot = Rc<RefCell<Option<Result<EditOutcome>>>>;

impl EditSession {
    /// 返回会话对象和结果格子。调用方用完后读格子，拿不到就是没跑。
    pub fn make(context: &ITfContext, op: EditOp) -> (Self, EditSlot) {
        let outcome: EditSlot = Rc::new(RefCell::new(None));
        (
            Self {
                context: context.clone(),
                op,
                outcome: outcome.clone(),
            },
            outcome,
        )
    }
}

impl ITfEditSession_Impl for EditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        // 编辑会话跑在宿主的 TSF 线程里，panic 会终止整个应用。
        // 一遍算错最多是这次没改成功，不能让记事本跟着死。
        let stored = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run(ec))) {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(err)) => {
                crate::log::log(format!("编辑会话 {} 失败 {}", self.op.name(), err.code()));
                Err(err)
            }
            Err(_) => {
                crate::log::log(format!("编辑会话 {} panic", self.op.name()));
                Err(Error::from_hresult(E_FAIL))
            }
        };
        *self.outcome.borrow_mut() = Some(stored);
        Ok(())
    }
}

impl EditSession {
    fn run(&self, ec: u32) -> Result<EditOutcome> {
        match &self.op {
            EditOp::Start(text, sink) => {
                let range = self.insert_at_selection(ec, text)?;
                let service = match self.composition_service() {
                    Ok(service) => service,
                    Err(err) => {
                        // 应用不支持组字：把刚插进去的拼音删掉，别在文档里留字
                        let _ = unsafe { range.SetText(ec, 0, &[]) };
                        return Err(err);
                    }
                };
                let comp = match unsafe { service.StartComposition(ec, &range, sink.as_ref()) } {
                    Ok(comp) => comp,
                    Err(err) => {
                        let _ = unsafe { range.SetText(ec, 0, &[]) };
                        return Err(err);
                    }
                };
                let comp_range = unsafe { comp.GetRange() }?;
                let _ = set_attribute(&self.context, ec, &comp_range);
                let caret = self.caret_of(ec, &comp_range);
                Ok(EditOutcome {
                    composing: true,
                    composition: Some(comp),
                    caret,
                    ..Default::default()
                })
            }
            EditOp::Update(comp, text, caret_at) => {
                let range = unsafe { comp.GetRange() }?;
                set_text(&range, ec, text)?;
                let _ = set_attribute(&self.context, ec, &range);
                // 插入点落在组字内部：组字文本是拼音，全是单字节字符，
                // 所以字节下标就是 UTF-16 偏移。
                let _ = set_selection_within(&self.context, ec, &range, *caret_at as i32);
                let caret = self.caret_of(ec, &range);
                Ok(EditOutcome {
                    composing: true,
                    composition: None,
                    caret,
                    ..Default::default()
                })
            }
            EditOp::End(comp, Some(text)) => {
                match comp {
                    Some(comp) => {
                        let range = unsafe { comp.GetRange() }?;
                        set_text(&range, ec, text)?;
                        unsafe { range.Collapse(ec, TF_ANCHOR_END) }?;
                        unsafe { comp.EndComposition(ec) }?;
                        let _ = set_selection(&self.context, ec, &range);
                    }
                    // 没有组字：直接插在光标处
                    None => {
                        let range = self.insert_at_selection(ec, text)?;
                        unsafe { range.Collapse(ec, TF_ANCHOR_END) }?;
                        let _ = set_selection(&self.context, ec, &range);
                    }
                }
                Ok(EditOutcome::default())
            }
            EditOp::End(Some(comp), None) => {
                // 清空组字内容再结束，应用里不会留下拼音
                if let Ok(range) = unsafe { comp.GetRange() } {
                    let _ = unsafe { range.SetText(ec, 0, &[]) };
                }
                let _ = unsafe { comp.EndComposition(ec) };
                Ok(EditOutcome::default())
            }
            EditOp::End(None, None) => Ok(EditOutcome::default()),
            EditOp::Peek => Ok(EditOutcome {
                prev_char: self.prev_char(ec),
                next_char: self.next_char(ec),
                ..Default::default()
            }),
            EditOp::SkipRight(n) => {
                // 选区塌到光标处，再往右挪 n 个字符：不插字，只把插入点移过闭符号
                let Some(range) = self.selection_range(ec) else {
                    return Err(Error::from_hresult(E_FAIL));
                };
                unsafe { range.Collapse(ec, TF_ANCHOR_END) }?;
                set_selection_within(&self.context, ec, &range, *n as i32)?;
                Ok(EditOutcome::default())
            }
            EditOp::RemovePrefix(text) => {
                let range = self
                    .selection_range(ec)
                    .ok_or_else(|| Error::from_hresult(E_FAIL))?;
                unsafe { range.Collapse(ec, TF_ANCHOR_START) }?;
                let mut moved = 0i32;
                unsafe {
                    range.ShiftStart(
                        ec,
                        -(text.encode_utf16().count() as i32),
                        &mut moved,
                        std::ptr::null(),
                    )
                }?;
                if moved != -(text.encode_utf16().count() as i32)
                    || read_text(ec, &range).as_deref() != Some(text)
                {
                    return Err(Error::from_hresult(E_FAIL));
                }
                set_text(&range, ec, "")?;
                unsafe { range.Collapse(ec, TF_ANCHOR_END) }?;
                let _ = set_selection(&self.context, ec, &range);
                Ok(EditOutcome::default())
            }
            EditOp::Caret => {
                // 没组字对象可问，位置从当前选区取；选区都拿不到就退到系统插入符
                let caret = match self.selection_range(ec) {
                    Some(range) => self.caret_of(ec, &range),
                    None => system_caret(),
                };
                Ok(EditOutcome {
                    caret,
                    ..Default::default()
                })
            }
        }
    }

    fn composition_service(&self) -> Result<ITfContextComposition> {
        self.context.cast()
    }

    /// 在当前选区插入文字，返回覆盖插入内容的 range。
    fn insert_at_selection(&self, ec: u32, text: &str) -> Result<ITfRange> {
        let mut sel = [TF_SELECTION::default()];
        let mut fetched = 0u32;
        unsafe {
            self.context
                .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)?
        };
        if fetched == 0 {
            return Err(Error::from_hresult(E_FAIL));
        }
        let range = unsafe { ManuallyDrop::take(&mut sel[0].range) }
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        set_text(&range, ec, text)?;
        Ok(range)
    }

    /// 组字末尾的屏幕坐标，候选窗据此定位。
    ///
    /// 分四级退让：组字 range → 当前选区 → 整个文档视图 → 系统光标。
    /// 不同应用的 TSF 视图能力差别很大：记事本（RichEdit）老老实实给 range 的
    /// 版面矩形，浏览器和 Office 常常对组字 range 返回 E_FAIL 或空矩形。
    /// 只要有一级拿到位置，候选窗就出得来。
    fn caret_of(&self, ec: u32, range: &ITfRange) -> Option<(i32, i32, i32)> {
        let view = match unsafe { self.context.GetActiveView() } {
            Ok(view) => Some(view),
            Err(err) => {
                crate::log::log(format!("GetActiveView 失败 {}", err.code()));
                None
            }
        };
        let mut clipped = BOOL(0);
        if let Some(view) = view.as_ref() {
            if let Some(caret) = text_ext(view, ec, range, &mut clipped) {
                return Some(caret);
            }
            crate::log::log("组字 range 的 GetTextExt 没给出位置，退到当前选区");
            if let Some(sel) = self.selection_range(ec)
                && let Some(caret) = text_ext(view, ec, &sel, &mut clipped)
            {
                crate::log::log("选区 GetTextExt 拿到位置");
                return Some(caret);
            }
            if let Ok(rect) = unsafe { view.GetScreenExt() }
                && rect.bottom > rect.top
            {
                crate::log::log("GetTextExt 全失败，候选窗退到文档窗口左下角");
                return Some((rect.left + 16, rect.bottom - 12, 20));
            }
        }
        if let Some(caret) = system_caret() {
            crate::log::log("TSF 视图不可用，候选窗改用系统插入符");
            return Some(caret);
        }
        None
    }

    /// 光标前一个字符。引号开闭、自动补全的判断都用它。
    ///
    /// 从选区克隆一份、塌到起点、往前挪一个字符再读——直接动选区会把用户选中的
    /// 文字改掉。文档开头（挪不动）返回 `None`。
    fn prev_char(&self, ec: u32) -> Option<char> {
        let range = self.selection_range(ec)?;
        let probe = unsafe { range.Clone() }.ok()?;
        unsafe { probe.Collapse(ec, TF_ANCHOR_START) }.ok()?;
        let mut moved = 0i32;
        unsafe { probe.ShiftStart(ec, -1, &mut moved, std::ptr::null()) }.ok()?;
        if moved == 0 {
            return None;
        }
        read_char(ec, &probe)
    }

    /// 光标右边一个字符。右边的字已经是闭符号时，按同一个键只把插入点挪过去。
    fn next_char(&self, ec: u32) -> Option<char> {
        let range = self.selection_range(ec)?;
        let probe = unsafe { range.Clone() }.ok()?;
        unsafe { probe.Collapse(ec, TF_ANCHOR_END) }.ok()?;
        let mut moved = 0i32;
        unsafe { probe.ShiftEnd(ec, 1, &mut moved, std::ptr::null()) }.ok()?;
        if moved == 0 {
            return None;
        }
        read_char(ec, &probe)
    }

    /// 当前选区。`caret_of` 的二级退让用。
    fn selection_range(&self, ec: u32) -> Option<ITfRange> {
        let mut sel = [TF_SELECTION::default()];
        let mut fetched = 0u32;
        unsafe {
            self.context
                .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched)
                .ok()?
        };
        if fetched == 0 {
            return None;
        }
        unsafe { ManuallyDrop::take(&mut sel[0].range) }
    }
}

/// 读 range 里的第一个字符。
///
/// `GetText` 的 `pcch` 是 in/out：进去是缓冲区长度，出来才是实际写入的字数。
/// 之前传 0，于是永远读到 0 个字符——Sublime 里每次按引号都拿到 `None`，
/// 弯引号永远只会是开引号。
fn read_char(ec: u32, range: &ITfRange) -> Option<char> {
    let mut buf = [0u16; 2];
    let mut got = buf.len() as u32;
    unsafe { range.GetText(ec, 0, &mut buf, &mut got) }.ok()?;
    if got == 0 {
        return None;
    }
    char::decode_utf16(buf[..(got as usize).min(buf.len())].iter().copied())
        .next()?
        .ok()
}

fn read_text(ec: u32, range: &ITfRange) -> Option<String> {
    let probe = unsafe { range.Clone() }.ok()?;
    let mut buf = vec![0u16; 256];
    let mut got = buf.len() as u32;
    unsafe { probe.GetText(ec, 0, &mut buf, &mut got) }.ok()?;
    String::from_utf16(&buf[..got as usize]).ok()
}

/// 一次 `GetTextExt`，成功时换算成「左、下、行高」。
fn text_ext(
    view: &ITfContextView,
    ec: u32,
    range: &ITfRange,
    clipped: &mut BOOL,
) -> Option<(i32, i32, i32)> {
    let mut rc = RECT::default();
    unsafe { view.GetTextExt(ec, range, &mut rc, clipped) }.ok()?;
    // 高度为零说明应用没给版面（隐藏窗口、还没布局、或者根本不支持），当作拿不到
    if rc.bottom <= rc.top {
        return None;
    }
    Some((rc.left, rc.bottom, (rc.bottom - rc.top).max(1)))
}

/// 系统插入符位置：TSF 视图完全拿不到位置时的最后一级退让。
///
/// 先问前台线程的 GUI 信息（`GetGUIThreadInfo` 给出插入符所在窗口和客户区矩形），
/// 换算到屏幕；拿不到就退到前台窗口左上角下方一点。浏览器、Electron 应用、终端
/// 这类自带文本引擎的程序，插入符通常就是真实的系统插入符，比「窗口左下角」准得多。
fn system_caret() -> Option<(i32, i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowRect,
        GetWindowThreadProcessId,
    };

    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        if tid != 0 {
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(tid, &mut info).is_ok() && !info.hwndCaret.is_invalid() {
                let h = (info.rcCaret.bottom - info.rcCaret.top).max(1);
                let mut pt = POINT {
                    x: info.rcCaret.left,
                    y: info.rcCaret.bottom,
                };
                if ClientToScreen(info.hwndCaret, &mut pt).as_bool() {
                    return Some((pt.x, pt.y, h));
                }
            }
        }
        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_ok() && rc.bottom > rc.top {
            return Some((rc.left + 48, rc.top + 96, 24));
        }
        None
    }
}

/// 把 range 的文字换成 `text`。
fn set_text(range: &ITfRange, ec: u32, text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe { range.SetText(ec, 0, &wide) }
}

/// 把光标放到 range 末尾。组字结束后位置要跟上，不然下一个字会插在前面。
fn set_selection(context: &ITfContext, ec: u32, range: &ITfRange) -> Result<()> {
    let sel = [TF_SELECTION {
        range: ManuallyDrop::new(Some(unsafe { range.Clone() }?)),
        style: TF_SELECTIONSTYLE {
            ase: TF_AE_END,
            fInterimChar: BOOL(0),
        },
    }];
    unsafe { context.SetSelection(ec, &sel) }
}

/// 把光标放进 `range` 里第 `cch` 个字符处（组字内部的插入点）。
///
/// 塌到起点再往右挪，得到一个零宽选区；组装成 `TF_SELECTION` 交给
/// `SetSelection`。挪不动的部分（超出文本长度）就落在末尾。
fn set_selection_within(context: &ITfContext, ec: u32, range: &ITfRange, cch: i32) -> Result<()> {
    let probe = unsafe { range.Clone() }?;
    unsafe { probe.Collapse(ec, TF_ANCHOR_START) }?;
    let mut moved = 0i32;
    if cch > 0 {
        let _ = unsafe { probe.ShiftEnd(ec, cch, &mut moved, std::ptr::null()) };
    }
    let sel = [TF_SELECTION {
        range: ManuallyDrop::new(Some(probe)),
        style: TF_SELECTIONSTYLE {
            ase: TF_AE_NONE,
            fInterimChar: BOOL(0),
        },
    }];
    unsafe { context.SetSelection(ec, &sel) }
}

/// 给组字文本挂上显示属性（下划线 + 配色）。
///
/// 属性值是类别管理器分配的一个原子号；拿不到说明安装时没注册成功，
/// 那就让系统按默认样式画，不影响打字。
fn set_attribute(context: &ITfContext, ec: u32, range: &ITfRange) -> Result<()> {
    let Some(atom) = display::attribute_atom() else {
        return Ok(());
    };
    let prop = unsafe { context.GetProperty(&GUID_PROP_ATTRIBUTE) }?;
    let var = VARIANT::from(atom as i32);
    unsafe { prop.SetValue(ec, range, &var) }
}
