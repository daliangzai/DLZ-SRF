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
    ITfEditSession, ITfEditSession_Impl, ITfRange, TF_AE_END, TF_ANCHOR_END, TF_DEFAULT_SELECTION,
    TF_SELECTION, TF_SELECTIONSTYLE,
};
use windows::core::{BOOL, Error, Interface, Result, implement};

use crate::display;

/// 一次编辑要做什么。
pub enum EditOp {
    /// 在光标处插入拼音并开始组字。
    /// 在光标处插入拼音并开始组字。第二个参数接收组字被应用终止的通知。
    Start(String, Option<ITfCompositionSink>),
    /// 组字内容换成新的拼音。
    Update(ITfComposition, String),
    /// 结束组字：`Some` 上屏这些字，`None` 撤销。
    End(Option<ITfComposition>, Option<String>),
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
}

#[implement(ITfEditSession)]
pub struct EditSession {
    context: ITfContext,
    op: EditOp,
    outcome: Rc<RefCell<Option<EditOutcome>>>,
}

impl EditSession {
    /// 返回会话对象和结果格子。调用方用完后读格子，拿不到就是没跑。
    pub fn make(context: &ITfContext, op: EditOp) -> (Self, Rc<RefCell<Option<EditOutcome>>>) {
        let outcome = Rc::new(RefCell::new(None));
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
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run(ec)))
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        *self.outcome.borrow_mut() = Some(result);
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
                })
            }
            EditOp::Update(comp, text) => {
                let range = unsafe { comp.GetRange() }?;
                set_text(&range, ec, text)?;
                let _ = set_attribute(&self.context, ec, &range);
                let caret = self.caret_of(ec, &range);
                Ok(EditOutcome {
                    composing: true,
                    composition: None,
                    caret,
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
    fn caret_of(&self, ec: u32, range: &ITfRange) -> Option<(i32, i32, i32)> {
        let view = unsafe { self.context.GetActiveView() }.ok()?;
        let mut rc = RECT::default();
        let mut clipped = BOOL(0);
        unsafe { view.GetTextExt(ec, range, &mut rc, &mut clipped) }.ok()?;
        Some((rc.left, rc.bottom, (rc.bottom - rc.top).max(1)))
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
