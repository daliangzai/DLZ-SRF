//! 设置窗的布局与绘制。
//!
//! 整窗没有一个子窗口：卡片、开关、分段控件、滑块、热键框、圆角与阴影全部由 GDI
//! 画出来。这样能完整复刻设计稿的层级，也顺手解决了原生控件「复选框后面拖一条
//! 灰带」「标题栏染不上色」那类问题。
//!
//! 布局和绘制放在同一个文件里是有意的：控件画在哪里、点在哪里必须用同一组数字，
//! 拆成两份迟早对不上。`Layout::build` 算矩形并留下命中区，`paint` 把矩形变成像素。

use windows::Win32::Foundation::{POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, Ellipse, ExtSelectClipRgn, GetTextExtentPoint32W, GetTextMetricsW, HFONT,
    HGDIOBJ, IntersectClipRect, LineTo, MoveToEx, PS_SOLID, RGN_AND, ReleaseDC, RestoreDC,
    RoundRect, SRCCOPY, SaveDC, SelectObject, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use super::WindowState;
use super::spec::{self, Action, DraftField, Id, Kind, Row, Value};
use super::theme::{self, ACCENT_SWATCHES, Fonts, Palette, Rgb};

/// 标题栏高度（逻辑像素）。
pub const TITLE_H: f32 = 46.0;
/// 左侧导航宽度。
pub const NAV_W: f32 = 212.0;
/// 底部按钮条高度。
pub const FOOTER_H: f32 = 58.0;
/// 内容区四周留白。
const PAD_TOP: f32 = 26.0;
const PAD_X: f32 = 34.0;
const PAD_BOTTOM: f32 = 30.0;
/// 行内左右留白。
const ROW_PAD: f32 = 18.0;
/// 窗口最小尺寸：再窄「标题 + 控件」就要挤成两行。
pub const MIN_W: f32 = 900.0;
pub const MIN_H: f32 = 600.0;

pub const NAV_TITLES: [&str; 9] = [
    "输入与引擎",
    "候选窗外观",
    "快捷键",
    "词库",
    "短语与插件",
    "云输入",
    "统计",
    "同步",
    "关于",
];

/// 命中区。变体决定点击后怎么改配置。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Nav(usize),
    Minimize,
    Maximize,
    Close,
    ThemeToggle,
    Search,
    Switch(Id),
    Seg(Id, usize),
    Swatch(Id, usize),
    Step(Id, i32),
    Slider(Id),
    Select(Id),
    /// 下拉列表里的一项。
    SelectItem(Id, usize),
    /// 单行文本输入框（仓库、分支、令牌）。
    Text(Id),
    Hotkey(Id),
    Revert(Id),
    Chip(Id, usize),
    /// 「＋ 添加规则」：点开后在原地输入 `a=b`。
    ChipAdd(Id),
    /// 导入词库列表：启用开关、更新、导出、删除。
    LibToggle(usize),
    LibUpdate(usize),
    LibExport(usize),
    LibRemove(usize),
    /// 离线词库小框自己的滚动条。
    LibBoxScrollbar,
    /// 日期 / 农历插件列表：启用开关、编辑、删除。
    PluginToggle(usize),
    PluginEdit(usize),
    PluginRemove(usize),
    /// 自定义短语列表：编辑、删除。
    PhraseEdit(usize),
    PhraseRemove(usize),
    /// 草稿编辑器里的单行文本框。
    DraftText(DraftField),
    /// 「统计」仪表盘：区间标签页与分享按钮。
    DashTab(usize),
    DashShare,
    Action(Action),
    Save,
    Cancel,
    ResetAll,
    Scrollbar,
}

/// 展开中的下拉列表。
///
/// 用自绘浮层而不是 `TrackPopupMenu`：系统菜单画不了「每一项用它自己的字体显示」，
/// 而候选字体这个下拉最有用的恰恰是能直接看出那款字体长什么样。
#[derive(Clone)]
pub struct SelectState {
    pub id: Id,
    /// 锚定的控件矩形（客户区坐标）。
    pub anchor: RECT,
    /// 列表自身的滚动偏移。
    pub scroll: i32,
}

/// 算好的浮层几何。绘制与命中测试共用同一份，免得点在哪和画在哪对不上。
pub struct SelectPanel {
    pub id: Id,
    /// 整块浮层，含上下留白。
    pub rect: RECT,
    /// 可见项：`(选项下标, 矩形)`。首尾可能被裁掉一半。
    pub items: Vec<(usize, RECT)>,
    pub max_scroll: i32,
}

/// 卡片里的一行。
pub struct RowBox {
    pub row: Row,
    /// 整行矩形（客户区坐标，已含滚动偏移）。
    pub rect: RECT,
    /// 所属卡片，绘制时按它裁圆角。
    pub card: RECT,
    /// 控件整体矩形。没有控件的行是空矩形。
    pub ctl: RECT,
    pub changed: bool,
    pub parts: Vec<(Hit, RECT)>,
    pub last: bool,
}

pub enum Block {
    Head {
        rect: RECT,
        title: String,
        desc: String,
        hits: usize,
    },
    Group {
        rect: RECT,
        title: String,
        note: String,
    },
    Card(RECT),
    Row(RowBox),
    /// 离线词库小框：固定高度、内部独立滚动。
    LibraryBox(LibraryBoxBlock),
    Empty {
        rect: RECT,
        term: String,
    },
}

/// 离线词库小框：小框卡片 + 视口 + 可见行 + 自己的滚动条。
pub struct LibraryBoxBlock {
    /// 小框本身（就是这张卡片的圆角矩形）。
    pub card: RECT,
    /// 行的裁剪视口（高度 = 5.5 行）。
    pub viewport: RECT,
    /// 已按滚动偏移摆好位置的词库行（只含可见或部分可见的）。
    pub rows: Vec<RowBox>,
    /// 滚动条轨道与滑块；内容放得下时为 `None`。
    pub scrollbar: Option<(RECT, RECT)>,
}

/// 小框滚动条 / 滚轮用的几何。
#[derive(Clone)]
pub struct LibBoxLayout {
    pub rect: RECT,
    pub scrollbar: RECT,
    pub thumb: RECT,
    pub max_scroll: i32,
    pub row_h: i32,
    /// 当前生效的滚动偏移（已夹到合法范围）。
    pub scroll: i32,
}

pub struct Layout {
    pub scale: f32,
    pub content: RECT,
    pub search: RECT,
    pub theme_btn: RECT,
    pub parts: Vec<(Hit, RECT)>,
    pub rows: Vec<RECT>,
    pub max_scroll: i32,
    pub scrollbar: RECT,
    pub scroll_thumb: RECT,
    pub blocks: Vec<Block>,
    /// 画着但点不动的命中区（关联开关关着时的控件）。
    pub dead: Vec<Hit>,
    /// 展开中的下拉浮层，没有展开就是 `None`。
    pub select: Option<SelectPanel>,
    /// 离线词库小框的几何，没有小框时为 `None`。
    pub lib_box: Option<LibBoxLayout>,
}

fn px(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// 两个矩形的交集；没有重叠时返回空矩形。
fn intersect_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

/// 离线词库小框一屏露出多少行（5 行完整 + 半行提示还能往下滚）。
const LIB_BOX_VISIBLE_ROWS: f32 = 5.5;

impl Layout {
    /// 按当前状态算整套矩形。鼠标事件、绘制、`WM_NCHITTEST` 都调它。
    pub fn build(st: &WindowState) -> Self {
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut client);
        }
        Self::build_for(st, client)
    }

    /// 给定客户区尺寸做排版。窗口过程里用 `build`；单测里直接给一块画布，
    /// 不必真的建窗口。
    pub fn build_for(st: &WindowState, client: RECT) -> Self {
        let scale = st.scale;
        let p = |v: f32| px(v, scale);
        let (w, h) = (client.right, client.bottom);

        let footer = RECT {
            left: 0,
            top: (h - p(FOOTER_H)).max(0),
            right: w,
            bottom: h,
        };
        let nav_bottom = footer.top;
        let content = RECT {
            left: p(NAV_W),
            top: p(TITLE_H),
            right: w,
            bottom: nav_bottom,
        };

        // ---- 标题栏：品牌 + 搜索 + 主题按钮 + 三个系统按钮 ----
        // 三个系统按钮做成 34×34 的圆角按钮，彼此留 4px 缝、右侧留 12px，
        // 垂直居中。标题栏整条同一个底色，按钮只在悬停时浮出一块圆角色块：
        // 贴着边框通到顶的大色块在深色主题下会切出两条细边，看着像没画背景。
        let btn = p(34.0);
        let gap = p(4.0);
        let btn_top = (p(TITLE_H) - btn) / 2;
        let close = RECT {
            left: w - p(12.0) - btn,
            top: btn_top,
            right: w - p(12.0),
            bottom: btn_top + btn,
        };
        let maximize = RECT {
            left: close.left - gap - btn,
            right: close.left - gap,
            ..close
        };
        let minimize = RECT {
            left: maximize.left - gap - btn,
            right: maximize.left - gap,
            ..close
        };
        let theme_btn = RECT {
            left: minimize.left - p(14.0) - btn,
            right: minimize.left - p(14.0),
            ..close
        };
        let search = RECT {
            left: p(196.0),
            top: p(9.0),
            right: p(196.0) + p(260.0),
            bottom: p(TITLE_H) - p(9.0),
        };

        let mut parts = vec![
            (Hit::Minimize, minimize),
            (Hit::Maximize, maximize),
            (Hit::Close, close),
            (Hit::ThemeToggle, theme_btn),
            (Hit::Search, search),
        ];

        // ---- 导航 ----
        let item_h = p(38.0);
        let mut y = p(TITLE_H) + p(10.0);
        for i in 0..NAV_TITLES.len() {
            let rect = RECT {
                left: p(8.0),
                top: y,
                right: p(NAV_W) - p(10.0),
                bottom: y + item_h,
            };
            parts.push((Hit::Nav(i), rect));
            y += item_h + p(2.0);
        }

        // ---- 底部按钮 ----
        let bh = p(30.0);
        let by = footer.top + (p(FOOTER_H) - bh) / 2;
        let mut right = w - p(20.0);
        for (hit, _label, reserve) in [
            (Hit::Save, "保存并生效", 96.0f32),
            (Hit::Cancel, "取消", 58.0),
            (Hit::ResetAll, "恢复默认", 76.0),
        ] {
            let bw = p(reserve);
            let rect = RECT {
                left: right - bw,
                top: by,
                right,
                bottom: by + bh,
            };
            parts.push((hit, rect));
            right = rect.left - p(10.0);
        }

        // ---- 内容 ----
        let hdc = unsafe { windows::Win32::Graphics::Gdi::GetDC(None) };
        let mut blocks = Vec::new();
        let mut rows_rects = Vec::new();
        let mut dead_hits: Vec<Hit> = Vec::new();
        let mut max_scroll = 0;
        let mut scrollbar = RECT::default();
        let mut scroll_thumb = RECT::default();
        let mut lib_box: Option<LibBoxLayout> = None;

        if let Some(fonts) = st.fonts.as_ref() {
            let pal = st.palette();
            let pad_x = p(PAD_X);
            let card_left = content.left + pad_x;
            let card_w = (content.right - content.left - pad_x * 2).max(p(320.0));

            let all = spec::panes_with_draft(&st.settings, &st.runtime, st.draft.as_ref());
            let query = st.query.trim().to_lowercase();

            // 视图：正常模式是当前页；搜索模式把所有页里命中的行汇成一页，
            // 分组标题用页面名，找东西的时候不用来回点导航。
            struct View {
                title: String,
                desc: String,
                groups: Vec<spec::Group>,
            }
            let mut view: Vec<View> = Vec::new();
            if query.is_empty() {
                if let Some(pane) = all.get(st.pane) {
                    view.push(View {
                        title: pane.title.clone(),
                        desc: pane.desc.clone(),
                        groups: pane
                            .groups
                            .iter()
                            .map(|g| spec::Group {
                                title: g.title.clone(),
                                note: g.note.clone(),
                                rows: g.rows.clone(),
                            })
                            .collect(),
                    });
                }
            } else {
                for pane in all {
                    let mut groups = Vec::new();
                    for group in pane.groups {
                        let hits: Vec<Row> = group
                            .rows
                            .iter()
                            .flat_map(|r| match &r.kind {
                                // 搜索时把离线词库小框里的每一本摊平成普通行，
                                // 只留下命中的那几本。
                                Kind::LibraryBox { items } => items
                                    .iter()
                                    .filter(|it| {
                                        let hay = format!(
                                            "{} {} {} {}",
                                            it.name, it.detail, group.title, pane.title
                                        );
                                        hay.to_lowercase().contains(&query)
                                    })
                                    .map(|it| Row {
                                        id: None,
                                        gate: None,
                                        title: it.name.clone(),
                                        desc: it.detail.clone(),
                                        kind: Kind::Library {
                                            index: it.index,
                                            updatable: it.updatable,
                                        },
                                        enabled: true,
                                        value: Value::Bool(it.enabled),
                                        gate_value: Value::None,
                                    })
                                    .collect(),
                                _ => {
                                    let hay = format!(
                                        "{} {} {} {}",
                                        r.title, r.desc, group.title, pane.title
                                    );
                                    if hay.to_lowercase().contains(&query) {
                                        vec![r.clone()]
                                    } else {
                                        Vec::new()
                                    }
                                }
                            })
                            .collect();
                        if !hits.is_empty() {
                            groups.push(spec::Group {
                                title: group.title,
                                note: String::new(),
                                rows: hits,
                            });
                        }
                    }
                    if !groups.is_empty() {
                        view.push(View {
                            title: pane.title,
                            desc: String::new(),
                            groups,
                        });
                    }
                }
            }

            let total_hits: usize = view
                .iter()
                .flat_map(|v| &v.groups)
                .map(|g| g.rows.len())
                .sum();

            let mut y = content.top + p(PAD_TOP) - st.scroll;
            let top = y;

            let (head_title, head_desc) = if query.is_empty() {
                (view[0].title.clone(), view[0].desc.clone())
            } else {
                (
                    "搜索".to_string(),
                    format!("在全部设置项里找「{}」", st.query.trim()),
                )
            };
            blocks.push(Block::Head {
                rect: RECT {
                    left: card_left,
                    top: y,
                    right: card_left + card_w,
                    bottom: y + p(62.0),
                },
                title: head_title,
                desc: head_desc,
                hits: if query.is_empty() { 0 } else { total_hits },
            });
            y += p(62.0) + p(18.0);

            if query.is_empty() || total_hits > 0 {
                for pane in &view {
                    for group in &pane.groups {
                        if !group.title.is_empty() {
                            blocks.push(Block::Group {
                                rect: RECT {
                                    left: card_left + p(2.0),
                                    top: y,
                                    right: card_left + card_w,
                                    bottom: y + p(19.0),
                                },
                                title: group.title.clone(),
                                note: if query.is_empty() {
                                    group.note.clone()
                                } else {
                                    pane.title.clone()
                                },
                            });
                            y += p(19.0) + p(9.0);
                        }
                        let card_top = y;
                        // 离线词库小框：单独一张固定高度的卡片，内部自带滚动条，
                        // 不走下面「多行合并成一张卡片」的路径。
                        if let [row] = group.rows.as_slice()
                            && let Kind::LibraryBox { items } = &row.kind
                        {
                            let row_h = p(64.0).max(1);
                            let viewport_h = (row_h as f32 * LIB_BOX_VISIBLE_ROWS).round() as i32;
                            let total_h = items.len() as i32 * row_h;
                            let max = (total_h - viewport_h).max(0);
                            let scroll = st.lib_scroll.clamp(0, max);
                            let card = RECT {
                                left: card_left,
                                top: card_top,
                                right: card_left + card_w,
                                bottom: card_top + viewport_h,
                            };
                            let viewport = card;
                            let mut boxed = Vec::new();
                            let first = (scroll / row_h) as usize;
                            let offset = scroll % row_h;
                            for (i, item) in items.iter().enumerate().skip(first) {
                                let row_y = card_top + (i - first) as i32 * row_h - offset;
                                if row_y >= card_top + viewport_h {
                                    break;
                                }
                                if row_y + row_h <= card_top {
                                    continue;
                                }
                                let row = Row {
                                    id: None,
                                    gate: None,
                                    title: item.name.clone(),
                                    desc: item.detail.clone(),
                                    kind: Kind::Library {
                                        index: item.index,
                                        updatable: item.updatable,
                                    },
                                    enabled: true,
                                    value: Value::Bool(item.enabled),
                                    gate_value: Value::None,
                                };
                                let (height, ctl, parts_row, _dead) =
                                    measure_row(st, hdc, fonts, &row, card_left, card_w, row_y);
                                let rect = RECT {
                                    left: card_left,
                                    top: row_y,
                                    right: card_left + card_w,
                                    bottom: row_y + height,
                                };
                                for (hit, r) in &parts_row {
                                    let c = intersect_rect(*r, viewport);
                                    if c.right > c.left && c.bottom > c.top {
                                        parts.push((*hit, c));
                                    }
                                }
                                // 记录未裁剪的行矩形：hover 判定用实际行顶，部分露出的行也能高亮
                                rows_rects.push(rect);
                                boxed.push(RowBox {
                                    row,
                                    rect,
                                    card,
                                    ctl,
                                    changed: false,
                                    parts: parts_row,
                                    last: i + 1 == items.len(),
                                });
                            }
                            let mut box_scrollbar = None;
                            let mut track_rect = RECT::default();
                            let mut thumb_rect = RECT::default();
                            if max > 0 {
                                let track = RECT {
                                    left: card.right - p(13.0),
                                    top: card.top + p(6.0),
                                    right: card.right - p(5.0),
                                    bottom: card.bottom - p(6.0),
                                };
                                let track_h = (track.bottom - track.top).max(1);
                                let thumb_h = ((viewport_h as f32 / total_h.max(1) as f32)
                                    * track_h as f32)
                                    .round()
                                    .max(p(28.0) as f32)
                                    .min(track_h as f32)
                                    as i32;
                                let travel = (track_h - thumb_h).max(1);
                                let offset = (scroll as f32 / max as f32 * travel as f32) as i32;
                                let thumb = RECT {
                                    left: track.left,
                                    top: track.top + offset,
                                    right: track.right,
                                    bottom: track.top + offset + thumb_h,
                                };
                                parts.push((Hit::LibBoxScrollbar, track));
                                box_scrollbar = Some((track, thumb));
                                track_rect = track;
                                thumb_rect = thumb;
                            }
                            blocks.push(Block::Card(card));
                            blocks.push(Block::LibraryBox(LibraryBoxBlock {
                                card,
                                viewport,
                                rows: boxed,
                                scrollbar: box_scrollbar,
                            }));
                            if lib_box.is_none() {
                                lib_box = Some(LibBoxLayout {
                                    rect: card,
                                    scrollbar: track_rect,
                                    thumb: thumb_rect,
                                    max_scroll: max,
                                    row_h,
                                    scroll,
                                });
                            }
                            y += viewport_h + p(24.0);
                            continue;
                        }
                        let mut row_boxes = Vec::new();
                        let count = group.rows.len();
                        for (index, row) in group.rows.iter().enumerate() {
                            let (height, ctl, parts_row, dead) =
                                measure_row(st, hdc, fonts, row, card_left, card_w, y);
                            let rect = RECT {
                                left: card_left,
                                top: y,
                                right: card_left + card_w,
                                bottom: y + height,
                            };
                            let changed = row
                                .id
                                .map(|id| {
                                    spec::get(&st.settings, id) != spec::get(&st.saved, id)
                                        || row.gate.is_some_and(|g| {
                                            spec::get(&st.settings, g) != spec::get(&st.saved, g)
                                        })
                                })
                                .unwrap_or(false);
                            for (hit, r) in &parts_row {
                                parts.push((*hit, *r));
                            }
                            dead_hits.extend(dead);
                            row_boxes.push(RowBox {
                                row: row.clone(),
                                rect,
                                card: RECT {
                                    left: card_left,
                                    top: card_top,
                                    right: card_left + card_w,
                                    bottom: 0,
                                },
                                ctl,
                                changed,
                                parts: parts_row,
                                last: index + 1 == count,
                            });
                            rows_rects.push(rect);
                            y += height;
                        }
                        let card = RECT {
                            left: card_left,
                            top: card_top,
                            right: card_left + card_w,
                            bottom: y,
                        };
                        blocks.push(Block::Card(card));
                        for mut rb in row_boxes {
                            rb.card = card;
                            blocks.push(Block::Row(rb));
                        }
                        y += p(24.0);
                    }
                }
            } else {
                blocks.push(Block::Empty {
                    rect: RECT {
                        left: card_left,
                        top: y,
                        right: card_left + card_w,
                        bottom: y + p(180.0),
                    },
                    term: st.query.trim().to_string(),
                });
                y += p(180.0);
            }

            let content_h = y + p(PAD_BOTTOM) - top;
            let view_h = content.bottom - content.top - p(PAD_TOP);
            max_scroll = (content_h - view_h).max(0);

            if max_scroll > 0 && view_h > 0 {
                let track = RECT {
                    left: content.right - p(10.0),
                    top: content.top + p(8.0),
                    right: content.right - p(4.0),
                    bottom: content.bottom - p(8.0),
                };
                let track_h = (track.bottom - track.top).max(1);
                let thumb_h = ((view_h as f32 / content_h.max(1) as f32) * track_h as f32)
                    .round()
                    .max(p(36.0) as f32) as i32;
                let travel = (track_h - thumb_h).max(1);
                let offset = (st.scroll as f32 / max_scroll as f32 * travel as f32) as i32;
                scrollbar = track;
                scroll_thumb = RECT {
                    left: track.left,
                    top: track.top + offset,
                    right: track.right,
                    bottom: track.top + offset + thumb_h,
                };
                parts.push((Hit::Scrollbar, track));
            }
            let _ = pal;
        }

        // 下拉浮层压在最后：它的命中区要排在内容之上。
        let mut select = None;
        if let Some(sel) = st.select.as_ref() {
            let canvas = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            select = build_select(st, sel, canvas, &mut parts);
        }
        unsafe { ReleaseDC(None, hdc) };

        Self {
            scale,
            content,
            search,
            theme_btn,
            parts,
            rows: rows_rects,
            max_scroll,
            scrollbar,
            scroll_thumb,
            blocks,
            dead: dead_hits,
            select,
            lib_box,
        }
    }

    /// 坐标命中了什么。重叠时取后加的（行内控件在卡片之后）。
    /// 失效控件（关联开关关着）照旧返回 `None`，这样鼠标指针与点击都不理它。
    pub fn hit(&self, pt: POINT) -> Option<Hit> {
        self.parts
            .iter()
            .rev()
            .find(|(hit, rect)| contains(rect, pt) && !self.dead.contains(hit))
            .map(|(hit, _)| *hit)
    }

    pub fn part(&self, hit: Hit) -> Option<RECT> {
        self.parts
            .iter()
            .find(|(h, _)| *h == hit)
            .map(|(_, rect)| *rect)
    }

    /// 坐标落在哪一行里（绘制 hover 背景用）。
    pub fn row_top_at(&self, pt: POINT) -> Option<i32> {
        self.rows
            .iter()
            .find(|rect| contains(rect, pt))
            .map(|rect| rect.top)
    }
}

// ------------------------------------------------------------ 度量

/// 下拉列表一行的高度（逻辑像素）。
pub const SELECT_ITEM_H: f32 = 32.0;
/// 一次最多露出多少行，再多就滚。
pub const SELECT_MAX_VISIBLE: usize = 9;

/// 下拉浮层的尺寸，以及每一可见项的命中区。
///
/// 位置：贴着控件下沿；下面放不下就翻到上方。宽度固定 320 逻辑像素。
fn build_select(
    st: &WindowState,
    sel: &SelectState,
    client: RECT,
    parts: &mut Vec<(Hit, RECT)>,
) -> Option<SelectPanel> {
    let row = spec::row_of(&st.settings, &st.runtime, sel.id)?;
    let Kind::Select(options) = &row.kind else {
        return None;
    };
    if options.is_empty() {
        return None;
    }
    let scale = st.scale;
    let p = |v: f32| px(v, scale);
    let (cw, ch) = (client.right, client.bottom);
    if cw <= 0 || ch <= 0 {
        return None;
    }

    let item_h = p(SELECT_ITEM_H);
    let pad = p(6.0);
    let gap = p(4.0);
    // 定宽：下拉不跟着字体名长短伸缩，否则每换一个字体整个浮层左右跳。
    // 320 逻辑像素放得下本机最长的字族名加右侧「永」样张与对勾。
    let width = p(320.0).min((cw - p(16.0)).max(p(120.0)));
    let left = sel
        .anchor
        .left
        .clamp(p(8.0), (cw - p(8.0) - width).max(p(8.0)));

    // 下面放不下整份列表就翻到控件上方；两侧都放不下时取空间大的那一侧，列表自己滚。
    let want = options.len().min(SELECT_MAX_VISIBLE);
    let below = ch - p(10.0) - (sel.anchor.bottom + gap);
    let above = sel.anchor.top - gap - p(10.0);
    let use_above = below < want as i32 * item_h + pad * 2 && above > below;
    let room = if use_above { above } else { below };
    let visible = (((room - pad * 2) / item_h).clamp(1, want as i32)) as usize;
    let list_h = visible as i32 * item_h;
    let total_h = list_h + pad * 2;
    let mut top = if use_above {
        sel.anchor.top - gap - total_h
    } else {
        sel.anchor.bottom + gap
    };
    top = top.clamp(p(6.0), (ch - p(6.0) - total_h).max(p(6.0)));

    let rect = RECT {
        left,
        top,
        right: left + width,
        bottom: top + total_h,
    };
    let list_top = top + pad;
    let list_bottom = list_top + list_h;
    let max_scroll = (options.len() as i32 * item_h - list_h).max(0);
    let scroll = sel.scroll.clamp(0, max_scroll);

    let mut items = Vec::new();
    let first = (scroll / item_h) as usize;
    let offset = scroll % item_h;
    for (slot, index) in (first..options.len()).enumerate() {
        let y = list_top + slot as i32 * item_h - offset;
        if y >= list_bottom {
            break;
        }
        let item = RECT {
            left: left + p(1.0),
            top: y.max(list_top),
            right: left + width - p(1.0),
            bottom: (y + item_h).min(list_bottom),
        };
        if item.bottom <= item.top {
            continue;
        }
        parts.push((Hit::SelectItem(sel.id, index), item));
        items.push((index, item));
    }

    Some(SelectPanel {
        id: sel.id,
        rect,
        items,
        max_scroll,
    })
}

fn measure(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut size);
        SelectObject(hdc, old);
    }
    size.cx
}

fn text_height(hdc: HDC, font: HFONT) -> i32 {
    let mut tm = TEXTMETRICW::default();
    unsafe {
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = GetTextMetricsW(hdc, &mut tm);
        SelectObject(hdc, old);
    }
    tm.tmHeight
}

/// 控件右边界：留出 36 像素给「撤销」，这样勾选后控件不会整体左跳。
fn ctl_right(card_left: i32, card_w: i32, p: &dyn Fn(f32) -> i32) -> i32 {
    card_left + card_w - p(ROW_PAD) - p(34.0)
}

/// 一行的高度、控件矩形、命中区。绘制时复用同一份结果。
fn measure_row(
    st: &WindowState,
    hdc: HDC,
    fonts: &Fonts,
    row: &Row,
    card_left: i32,
    card_w: i32,
    top: i32,
) -> (i32, RECT, Vec<(Hit, RECT)>, Vec<Hit>) {
    let scale = st.scale;
    let p = |v: f32| px(v, scale);
    let right = ctl_right(card_left, card_w, &p);
    let mut parts = Vec::new();
    // 控件在「关联开关关着」时仍然要画出来（灰的、显示当前值），只是点不动。
    // 所以照常登记命中区，另存一份失效清单交给 `Layout::hit` 过滤。
    let mut disabled: Vec<Hit> = Vec::new();
    macro_rules! put {
        ($hit:expr, $rect:expr) => {{
            let hit = $hit;
            let rect = $rect;
            if !row.enabled {
                disabled.push(hit);
            }
            parts.push((hit, rect));
        }};
    }
    let mut ctl = RECT::default();

    let header = if row.title.is_empty() {
        0
    } else if row.desc.is_empty() {
        p(52.0)
    } else {
        p(64.0)
    };
    let center = top + header / 2;

    let mut height = header;
    match &row.kind {
        Kind::Toggle => {
            let (w, h) = (p(40.0), p(21.0));
            ctl = RECT {
                left: right - w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            put!(Hit::Switch(row.id.unwrap()), ctl);
        }
        Kind::Seg(labels) => {
            let h = p(30.0);
            let widths: Vec<i32> = labels
                .iter()
                .map(|l| measure(hdc, l, fonts.button) + p(24.0))
                .collect();
            let total: i32 = widths.iter().sum::<i32>() + p(4.0);
            ctl = RECT {
                left: right - total,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            let mut x = ctl.left + p(2.0);
            for (i, w) in widths.iter().enumerate() {
                put!(
                    Hit::Seg(row.id.unwrap(), i),
                    RECT {
                        left: x,
                        top: ctl.top,
                        right: x + w,
                        bottom: ctl.bottom,
                    }
                );
                x += w;
            }
        }
        Kind::Swatches => {
            let d = p(17.0);
            let gap = p(8.0);
            let n = ACCENT_SWATCHES.len() as i32;
            let total = n * d + (n - 1) * gap;
            ctl = RECT {
                left: right - total,
                top: center - d / 2,
                right,
                bottom: center + d / 2,
            };
            for i in 0..n {
                let left = ctl.left + i * (d + gap);
                put!(
                    Hit::Swatch(row.id.unwrap(), i as usize),
                    RECT {
                        left,
                        top: ctl.top,
                        right: left + d,
                        bottom: ctl.bottom,
                    }
                );
            }
        }
        Kind::Slider { .. } => {
            let track_w = p(220.0);
            let chip_w = p(58.0);
            let h = p(26.0);
            ctl = RECT {
                left: right - chip_w - p(12.0) - track_w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            put!(
                Hit::Slider(row.id.unwrap()),
                RECT {
                    left: ctl.left,
                    top: ctl.top,
                    right: ctl.right - chip_w - p(12.0),
                    bottom: ctl.bottom,
                }
            );
        }
        Kind::Spin { suffix, .. } => {
            let body_w = p(104.0);
            let unit_w = if suffix.is_empty() {
                0
            } else {
                measure(hdc, suffix, fonts.value) + p(8.0)
            };
            let h = p(30.0);
            ctl = RECT {
                left: right - unit_w - body_w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            let half = p(26.0);
            let body_right = ctl.right - unit_w;
            put!(
                Hit::Step(row.id.unwrap(), -1),
                RECT {
                    left: ctl.left,
                    top: ctl.top,
                    right: ctl.left + half,
                    bottom: ctl.bottom,
                }
            );
            put!(
                Hit::Step(row.id.unwrap(), 1),
                RECT {
                    left: body_right - half,
                    top: ctl.top,
                    right: body_right,
                    bottom: ctl.bottom,
                }
            );
        }
        Kind::Select(_) => {
            // 定宽：换字体时控件不跟着左右伸缩，勾选/撤销也不会把邻居推走。
            // 长字体名在控件里截断显示，完整名字展开列表能看到。
            let w = p(236.0);
            let h = p(30.0);
            ctl = RECT {
                left: right - w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            put!(Hit::Select(row.id.unwrap()), ctl);
        }
        Kind::Text { .. } => {
            let w = p(320.0);
            let h = p(30.0);
            ctl = RECT {
                left: right - w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            put!(Hit::Text(row.id.unwrap()), ctl);
        }
        Kind::Color => {
            height = p(174.0);
            let left = card_left + p(ROW_PAD);
            let y = top + p(66.0);
            ctl = RECT {
                left,
                top: y,
                right,
                bottom: y + p(38.0),
            };
            put!(
                Hit::Text(Id::CandidateColor),
                RECT {
                    left: left + p(124.0),
                    top: y,
                    right: right - p(96.0),
                    bottom: y + p(36.0),
                }
            );
            put!(
                Hit::Action(Action::ResetCandidateColor),
                RECT {
                    left: right - p(86.0),
                    top: y,
                    right,
                    bottom: y + p(36.0),
                }
            );
            for (i, _) in theme::ACCENT_SWATCHES.iter().enumerate() {
                let x = left + i as i32 * p(32.0);
                put!(
                    Hit::Swatch(Id::Accent, i),
                    RECT {
                        left: x,
                        top: y + p(66.0),
                        right: x + p(24.0),
                        bottom: y + p(90.0)
                    }
                );
            }
        }
        Kind::DraftText { field, .. } => {
            let w = p(320.0);
            let h = p(30.0);
            ctl = RECT {
                left: right - w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            put!(Hit::DraftText(*field), ctl);
        }
        Kind::Plugin { index } => {
            height = p(64.0);
            let row_right = card_left + card_w - p(ROW_PAD);
            let h = p(30.0);
            let mut x = row_right;
            let buttons: [(&str, Hit); 2] = [
                ("删除", Hit::PluginRemove(*index)),
                ("编辑", Hit::PluginEdit(*index)),
            ];
            for (label, hit) in buttons {
                let w = (measure(hdc, label, fonts.button) + p(26.0)).max(p(52.0));
                let rect = RECT {
                    left: x - w,
                    top: center - h / 2,
                    right: x,
                    bottom: center + h / 2,
                };
                put!(hit, rect);
                x -= w + p(6.0);
            }
            let (sw, sh) = (p(40.0), p(21.0));
            let sw_right = x - p(8.0);
            let sw_rect = RECT {
                left: sw_right - sw,
                top: center - sh / 2,
                right: sw_right,
                bottom: center + sh / 2,
            };
            put!(Hit::PluginToggle(*index), sw_rect);
            ctl = RECT {
                left: sw_rect.left,
                top,
                right: row_right,
                bottom: top + height,
            };
        }
        Kind::Phrase { index } => {
            height = p(64.0);
            let row_right = card_left + card_w - p(ROW_PAD);
            let h = p(30.0);
            let mut x = row_right;
            let buttons: [(&str, Hit); 2] = [
                ("删除", Hit::PhraseRemove(*index)),
                ("编辑", Hit::PhraseEdit(*index)),
            ];
            for (label, hit) in buttons {
                let w = (measure(hdc, label, fonts.button) + p(26.0)).max(p(52.0));
                let rect = RECT {
                    left: x - w,
                    top: center - h / 2,
                    right: x,
                    bottom: center + h / 2,
                };
                put!(hit, rect);
                x -= w + p(6.0);
            }
            ctl = RECT {
                left: x + p(6.0),
                top,
                right: row_right,
                bottom: top + height,
            };
        }
        Kind::Hotkey { .. } => {
            let text = hotkey_text(row);
            let w = (measure(hdc, &text, fonts.value) + p(28.0)).max(p(168.0));
            let h = p(30.0);
            let gate_w = if row.gate.is_some() { p(52.0) } else { 0 };
            ctl = RECT {
                left: right - w - gate_w,
                top: center - h / 2,
                right,
                bottom: center + h / 2,
            };
            if let Some(gate) = row.gate {
                parts.push((
                    Hit::Switch(gate),
                    RECT {
                        left: ctl.left,
                        top: center - p(10.0),
                        right: ctl.left + p(40.0),
                        bottom: center + p(10.0),
                    },
                ));
            }
            put!(
                Hit::Hotkey(row.id.unwrap()),
                RECT {
                    left: ctl.right - w,
                    top: ctl.top,
                    right: ctl.right,
                    bottom: ctl.bottom,
                }
            );
        }
        Kind::Chips { .. } => {
            let (placed, chips_h) =
                place_chips(st, hdc, fonts, row, card_left, card_w, top + header, &p);
            parts.extend(placed);
            height = header + chips_h;
        }
        Kind::Button { label, action } => {
            let w = measure(hdc, label, fonts.button) + p(30.0);
            let h = p(30.0);
            if row.title.is_empty() {
                height = p(52.0);
                ctl = RECT {
                    left: right - w,
                    top: top + (p(52.0) - h) / 2,
                    right,
                    bottom: top + (p(52.0) - h) / 2 + h,
                };
            } else {
                ctl = RECT {
                    left: right - w,
                    top: center - h / 2,
                    right,
                    bottom: center + h / 2,
                };
            }
            put!(Hit::Action(*action), ctl);
        }
        Kind::Buttons { buttons } => {
            let h = p(30.0);
            let gap = p(8.0);
            let widths: Vec<i32> = buttons
                .iter()
                .map(|(label, _)| measure(hdc, label, fonts.button) + p(30.0))
                .collect();
            let total: i32 =
                widths.iter().sum::<i32>() + gap * (widths.len().saturating_sub(1) as i32);
            let row_h = if row.title.is_empty() {
                p(52.0)
            } else {
                header
            };
            let cy = if row.title.is_empty() {
                top + row_h / 2
            } else {
                center
            };
            let mut x = right - total;
            ctl = RECT {
                left: x,
                top: cy - h / 2,
                right,
                bottom: cy + h / 2,
            };
            for (w, (_, action)) in widths.iter().zip(buttons.iter()) {
                put!(
                    Hit::Action(*action),
                    RECT {
                        left: x,
                        top: cy - h / 2,
                        right: x + w,
                        bottom: cy + h / 2,
                    }
                );
                x += w + gap;
            }
            height = row_h;
        }
        Kind::Library { index, updatable } => {
            height = p(64.0);
            let row_right = card_left + card_w - p(ROW_PAD);
            let h = p(30.0);
            let mut x = row_right;
            let mut buttons: Vec<(&str, Hit, bool)> = vec![
                ("删除", Hit::LibRemove(*index), true),
                ("导出", Hit::LibExport(*index), false),
            ];
            if *updatable {
                buttons.push(("更新", Hit::LibUpdate(*index), false));
            }
            for (label, hit, _) in buttons.iter() {
                let w = (measure(hdc, label, fonts.button) + p(26.0)).max(p(52.0));
                let rect = RECT {
                    left: x - w,
                    top: center - h / 2,
                    right: x,
                    bottom: center + h / 2,
                };
                put!(*hit, rect);
                x -= w + p(6.0);
            }
            let (sw, sh) = (p(40.0), p(21.0));
            let sw_right = x - p(8.0);
            let sw_rect = RECT {
                left: sw_right - sw,
                top: center - sh / 2,
                right: sw_right,
                bottom: center + sh / 2,
            };
            put!(Hit::LibToggle(*index), sw_rect);
            ctl = RECT {
                left: sw_rect.left,
                top,
                right: row_right,
                bottom: top + height,
            };
        }
        Kind::LibraryBox { .. } => {
            // 小框本身由 Layout 单独展开成多行，这里只用于让穷举匹配完整。
            height = p(64.0);
        }
        Kind::Path { buttons, .. } => {
            height = header + p(42.0);
            // 路径行没有「撤销」，按钮从行右缘向左排，不必让出那 34 像素。
            let mut row_right = card_left + card_w - p(ROW_PAD);
            let h = p(30.0);
            let box_top = top + header + p(4.0);
            for (label, action) in buttons {
                let w = measure(hdc, label, fonts.button) + p(30.0);
                ctl = RECT {
                    left: row_right - w,
                    top: box_top + (p(32.0) - h) / 2,
                    right: row_right,
                    bottom: box_top + (p(32.0) - h) / 2 + h,
                };
                put!(Hit::Action(*action), ctl);
                row_right -= w + p(8.0);
            }
        }
        Kind::Note { text } => {
            let width = card_w - p(ROW_PAD) * 2 - p(46.0);
            let lines = wrap_count(hdc, text, fonts.desc, width).max(1) as i32;
            height = p(16.0) + lines * p(19.0) + p(14.0);
        }
        Kind::Preview => {
            height = p(238.0);
        }
        Kind::About => {
            height = p(104.0);
        }
        Kind::Dashboard => {
            let rect = RECT {
                left: card_left,
                top,
                right: card_left + card_w,
                bottom: top + p(1.0),
            };
            let g = dash_geom(st, hdc, fonts, rect);
            for (i, r) in g.tabs.iter().enumerate() {
                put!(Hit::DashTab(i), *r);
            }
            put!(Hit::DashShare, g.share);
            height = g.height;
        }
    }

    // 撤销：只对有字段且值变了的行出现，但位置一直留着。
    if let Some(id) = row.id {
        let changed = spec::get(&st.settings, id) != spec::get(&st.saved, id)
            || row
                .gate
                .is_some_and(|g| spec::get(&st.settings, g) != spec::get(&st.saved, g));
        if changed && row.enabled {
            let r = RECT {
                left: card_left + card_w - p(ROW_PAD) - p(30.0),
                top: center - p(11.0),
                right: card_left + card_w - p(ROW_PAD),
                bottom: center + p(11.0),
            };
            parts.push((Hit::Revert(id), r));
        }
    }

    let _ = scale;
    (height, ctl, parts, disabled)
}

fn hotkey_text(row: &Row) -> String {
    match &row.value {
        Value::Hotkey(h) => h.to_string(),
        _ => String::new(),
    }
}

/// 规则条换行摆放。返回命中区与总高度。
fn place_chips(
    st: &WindowState,
    hdc: HDC,
    fonts: &Fonts,
    row: &Row,
    card_left: i32,
    card_w: i32,
    top: i32,
    p: &dyn Fn(f32) -> i32,
) -> (Vec<(Hit, RECT)>, i32) {
    let Kind::Chips {
        items,
        defaults,
        reset,
        addable,
    } = &row.kind
    else {
        return (Vec::new(), 0);
    };
    let id = row.id.unwrap();
    let pad = p(ROW_PAD);
    let line_h = p(32.0);
    let chip_h = p(26.0);
    let max_x = card_left + card_w - pad;
    let mut out = Vec::new();
    let mut x = card_left + pad;
    let mut y = top;
    for (i, item) in items.iter().enumerate() {
        let w = measure(hdc, item, fonts.value) + p(40.0);
        if x + w > max_x && x > card_left + pad {
            x = card_left + pad;
            y += line_h;
        }
        let rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + chip_h,
        };
        out.push((Hit::Chip(id, i), rect));
        x += w + p(6.0);
    }
    // 「＋ 添加规则」与它的输入框占同一个槽：点开后原地变输入框，
    // 输入框宽度按已敲的字算，最少 120 像素，不至于一个字就把框撑得跳一下。
    if *addable {
        let editing = st.chip_edit.as_ref().filter(|e| e.id == id);
        let w = if let Some(edit) = editing {
            let shown = format!("{}|", edit.text);
            (measure(hdc, &shown, fonts.value) + p(28.0)).max(p(120.0))
        } else {
            measure(hdc, "+ 添加规则", fonts.value) + p(28.0)
        };
        if x + w > max_x && x > card_left + pad {
            x = card_left + pad;
            y += line_h;
        }
        out.push((
            Hit::ChipAdd(id),
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + chip_h,
            },
        ));
        x += w + p(6.0);
    }
    if items != defaults && !items.is_empty() {
        let w = measure(hdc, "恢复默认", fonts.value) + p(24.0);
        if x + w > max_x {
            x = card_left + pad;
            y += line_h;
        }
        out.push((
            Hit::Action(*reset),
            RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + chip_h,
            },
        ));
    }
    let height = (y - top + chip_h + p(12.0)).max(p(40.0));
    (out, height)
}

fn wrap_count(hdc: HDC, text: &str, font: HFONT, width: i32) -> usize {
    if text.is_empty() || width <= 0 {
        return 1;
    }
    let mut lines = 1;
    let mut line_w = 0;
    for ch in text.chars() {
        let s: String = ch.to_string();
        let w = measure(hdc, &s, font);
        if line_w + w > width && line_w > 0 {
            lines += 1;
            line_w = 0;
        }
        line_w += w;
    }
    lines
}

// ---------------------------------------------------------------- 绘制

struct Painter<'a> {
    hdc: HDC,
    pal: &'a Palette,
    f: &'a Fonts,
    scale: f32,
}

impl<'a> Painter<'a> {
    /// 几何画笔随世界变换缩放，1px 描边也在高分辨率表面保持完整宽度。
    unsafe fn pen(&self, width: i32, color: Rgb) -> windows::Win32::Graphics::Gdi::HPEN {
        use windows::Win32::Graphics::Gdi::{
            BS_SOLID, ExtCreatePen, LOGBRUSH, PS_ENDCAP_ROUND, PS_GEOMETRIC, PS_JOIN_ROUND,
        };
        let brush = LOGBRUSH {
            lbStyle: BS_SOLID,
            lbColor: color.colorref(),
            lbHatch: 0,
        };
        let pen = unsafe {
            ExtCreatePen(
                PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND,
                width.max(1) as u32,
                &brush,
                None,
            )
        };
        if pen.is_invalid() {
            unsafe { CreatePen(PS_SOLID, width.max(1), color.colorref()) }
        } else {
            pen
        }
    }
    fn p(&self, v: f32) -> i32 {
        px(v, self.scale)
    }

    unsafe fn fill(&self, r: &RECT, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        unsafe {
            windows::Win32::Graphics::Gdi::FillRect(self.hdc, r, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }

    /// 实心圆角矩形。`radius` 是像素。
    unsafe fn round(&self, r: &RECT, radius: i32, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        let pen = unsafe { self.pen(1, color) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    /// 圆角矩形 + 1 像素描边。
    unsafe fn panel(&self, r: &RECT, radius: i32, fill: Rgb, border: Rgb) {
        let brush = unsafe { CreateSolidBrush(fill.colorref()) };
        let pen = unsafe { self.pen(1, border) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn stroke(&self, r: &RECT, radius: i32, color: Rgb, width: i32) {
        let pen = unsafe { self.pen(width, color) };
        let null = unsafe {
            windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH)
        };
        unsafe {
            let ob = SelectObject(self.hdc, null);
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let d = radius.max(1) * 2;
            let _ = RoundRect(self.hdc, r.left, r.top, r.right, r.bottom, d, d);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn circle(&self, cx: i32, cy: i32, radius: i32, color: Rgb) {
        let brush = unsafe { CreateSolidBrush(color.colorref()) };
        let pen = unsafe { self.pen(1, color) };
        unsafe {
            let ob = SelectObject(self.hdc, HGDIOBJ(brush.0));
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = Ellipse(self.hdc, cx - radius, cy - radius, cx + radius, cy + radius);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn ring(&self, cx: i32, cy: i32, radius: i32, color: Rgb, width: i32) {
        let pen = unsafe { self.pen(width, color) };
        let null = unsafe {
            windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::NULL_BRUSH)
        };
        unsafe {
            let ob = SelectObject(self.hdc, null);
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = Ellipse(self.hdc, cx - radius, cy - radius, cx + radius, cy + radius);
            SelectObject(self.hdc, ob);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn line(&self, x1: i32, y1: i32, x2: i32, y2: i32, color: Rgb, width: i32) {
        let pen = unsafe { self.pen(width, color) };
        unsafe {
            let op = SelectObject(self.hdc, HGDIOBJ(pen.0));
            let _ = MoveToEx(self.hdc, x1, y1, None);
            let _ = LineTo(self.hdc, x2, y2);
            SelectObject(self.hdc, op);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }

    unsafe fn text(&self, s: &str, x: i32, y: i32, font: HFONT, color: Rgb) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            // 必须显式选一次字体：TextOutW 用的是 DC 当前字体，
            // 度量函数自己会选完再还原，指望它顺手把字体留在 DC 里是错的。
            let old = SelectObject(self.hdc, HGDIOBJ(font.0));
            SetTextColor(self.hdc, color.colorref());
            crate::text_render::text_out(self.hdc, x, y, &wide);
            SelectObject(self.hdc, old);
        }
        measure(self.hdc, s, font)
    }

    unsafe fn text_width(&self, s: &str, font: HFONT) -> i32 {
        measure(self.hdc, s, font)
    }

    unsafe fn line_height(&self, font: HFONT) -> i32 {
        text_height(self.hdc, font)
    }

    /// 单行文字，在 `r` 里垂直居中；超宽截断加省略号。
    unsafe fn text_in(
        &self,
        s: &str,
        r: &RECT,
        font: HFONT,
        color: Rgb,
        pad_left: i32,
        align: Align,
    ) {
        let width = r.right - r.left - pad_left * 2;
        if width <= 0 || s.is_empty() {
            return;
        }
        let mut draw = s.to_string();
        if unsafe { self.text_width(&draw, font) } > width {
            while !draw.is_empty() && unsafe { self.text_width(&format!("{draw}…"), font) } > width
            {
                draw.pop();
            }
            draw.push('…');
        }
        let tw = unsafe { self.text_width(&draw, font) };
        let x = match align {
            Align::Left => r.left + pad_left,
            Align::Right => r.right - pad_left - tw,
            Align::Center => (r.left + r.right - tw) / 2,
        };
        let y = r.top + (r.bottom - r.top - unsafe { self.line_height(font) }) / 2;
        unsafe {
            self.text(&draw, x, y, font, color);
        }
    }

    /// 裁到卡片圆角内，返回需要 `RestoreDC` 的层级。
    ///
    /// 必须用 `ExtSelectClipRgn` + `RGN_AND` 与已有裁剪区求交。`SelectClipRgn`
    /// 是**替换**当前裁剪区：在内容区里每画一行都把「内容区」裁掉换成一个卡片矩形，
    /// 滚动后行就画到标题栏上去了，看起来像标题栏没有背景、文字互相压着。
    unsafe fn clip_card(&self, card: &RECT, radius: i32) -> i32 {
        unsafe {
            use windows::Win32::Graphics::Gdi::{GetWorldTransform, XFORM};
            let mut transform = XFORM::default();
            let factor = if GetWorldTransform(self.hdc, &mut transform).as_bool() {
                transform.eM11.max(1.0) as i32
            } else {
                1
            };
            let saved = SaveDC(self.hdc);
            let rgn = CreateRoundRectRgn(
                card.left * factor,
                card.top * factor,
                (card.right + 1) * factor,
                (card.bottom + 1) * factor,
                radius.max(1) * 2 * factor,
                radius.max(1) * 2 * factor,
            );
            let _ = ExtSelectClipRgn(self.hdc, Some(rgn), RGN_AND);
            let _ = DeleteObject(HGDIOBJ(rgn.0));
            saved
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Center,
    Right,
}

pub unsafe fn paint(hdc: HDC, st: &WindowState) {
    let layout = Layout::build(st);
    unsafe { paint_into(hdc, st, &layout) }
}

unsafe fn paint_into(hdc: HDC, st: &WindowState, l: &Layout) {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(st.hwnd, &mut client);
    }
    let (w, h) = (client.right.max(1), client.bottom.max(1));
    let sample = 3;
    let Some(fonts) = st.fonts.as_ref() else {
        return;
    };

    let mem = unsafe { CreateCompatibleDC(Some(hdc)) };
    // 整页以 3× 轮廓绘制后做面积平均：文字、图标、开关和卡片共享覆盖率抗锯齿。
    // 世界变换保持布局/命中坐标不变，原生 EDIT 继续使用屏幕尺寸 ClearType。
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w * sample,
        biHeight: -h * sample,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0 as u32,
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
    let bmp = match dib {
        Ok(bmp) => bmp,
        Err(_) => unsafe { CreateCompatibleBitmap(hdc, w * sample, h * sample) },
    };
    let old_bmp = unsafe { SelectObject(mem, HGDIOBJ(bmp.0)) };

    let pal = st.palette();
    let pt = Painter {
        hdc: mem,
        pal: &pal,
        f: fonts,
        scale: st.scale,
    };
    unsafe {
        use windows::Win32::Graphics::Gdi::{
            GM_ADVANCED, GdiFlush, HALFTONE, SetGraphicsMode, SetStretchBltMode, SetWorldTransform,
            StretchBlt, XFORM,
        };
        SetGraphicsMode(mem, GM_ADVANCED);
        let transform = XFORM {
            eM11: sample as f32,
            eM22: sample as f32,
            ..Default::default()
        };
        if !SetWorldTransform(mem, &transform).as_bool() {
            SelectObject(mem, old_bmp);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            return;
        }
        SetBkMode(mem, TRANSPARENT);
        pt.fill(&client, pal.window);
        draw_title(&pt, st, l);
        draw_nav(&pt, st, l);
        draw_content(&pt, st, l);
        draw_footer(&pt, st, l);
        draw_scrollbar(&pt, l);
        draw_select_panel(&pt, st, l);
        draw_toast(&pt, st, l);
        let _ = GdiFlush();
        let identity = XFORM {
            eM11: 1.0,
            eM22: 1.0,
            ..Default::default()
        };
        let _ = SetWorldTransform(mem, &identity);
        // 精确面积平均保持细线能量，不依赖驱动的 StretchBlt 过滤质量。
        if !bits.is_null() {
            let pixels = std::slice::from_raw_parts_mut(
                bits.cast::<u32>(),
                (w * h * sample * sample) as usize,
            );
            downsample_settings(pixels, w as usize, h as usize, sample as usize);
            let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        } else {
            let old_mode = SetStretchBltMode(hdc, HALFTONE);
            let _ = StretchBlt(
                hdc,
                0,
                0,
                w,
                h,
                Some(mem),
                0,
                0,
                w * sample,
                h * sample,
                SRCCOPY,
            );
            SetStretchBltMode(
                hdc,
                windows::Win32::Graphics::Gdi::STRETCH_BLT_MODE(old_mode),
            );
        }
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
    }
}

fn downsample_settings(pixels: &mut [u32], width: usize, height: usize, factor: usize) {
    assert!(factor > 0);
    let stride = width * factor;
    let count = (factor * factor) as u32;
    for y in 0..height {
        for x in 0..width {
            let (mut r, mut g, mut b) = (0, 0, 0);
            for sy in 0..factor {
                for sx in 0..factor {
                    let p = pixels[(y * factor + sy) * stride + x * factor + sx];
                    r += (p >> 16) & 255;
                    g += (p >> 8) & 255;
                    b += p & 255;
                }
            }
            pixels[y * stride + x] = 0xFF000000
                | (((r + count / 2) / count) << 16)
                | (((g + count / 2) / count) << 8)
                | ((b + count / 2) / count);
        }
    }
}

unsafe fn draw_title(pt: &Painter, st: &WindowState, l: &Layout) {
    let pal = pt.pal;
    let title_rect = RECT {
        left: 0,
        top: 0,
        right: l.content.right,
        bottom: pt.p(TITLE_H),
    };
    unsafe {
        pt.fill(&title_rect, pal.window);
        pt.line(
            0,
            title_rect.bottom - 1,
            title_rect.right,
            title_rect.bottom - 1,
            pal.line,
            1,
        );

        // 品牌
        let logo = RECT {
            left: pt.p(16.0),
            top: pt.p(13.0),
            right: pt.p(36.0),
            bottom: pt.p(33.0),
        };
        crate::icon::draw(pt.hdc, logo);
        let brand_x = logo.right + pt.p(9.0);
        let cell = pt.line_height(pt.f.brand);
        let y = (pt.p(TITLE_H) - cell) / 2;
        let tw = pt.text("DLZ-SRF", brand_x, y, pt.f.brand, pal.txt1);
        pt.text("设置", brand_x + tw + pt.p(7.0), y, pt.f.body, pal.txt3);

        // 搜索框
        let s = &l.search;
        pt.panel(s, pt.p(7.0), pal.ctl, pal.ctl_border);
        let cx = s.left + pt.p(14.0);
        let cy = (s.top + s.bottom) / 2;
        pt.ring(cx, cy, pt.p(4.0), pal.txt3, pt.p(1.4));
        pt.line(
            cx + pt.p(3.0),
            cy + pt.p(3.0),
            cx + pt.p(6.0),
            cy + pt.p(6.0),
            pal.txt3,
            pt.p(1.4),
        );
        let text_left = s.left + pt.p(26.0);
        if st.query.is_empty() {
            let hint = if st.search_focus {
                ""
            } else {
                "搜索设置…"
            };
            pt.text(
                hint,
                text_left,
                s.top + (s.bottom - s.top - pt.line_height(pt.f.value)) / 2,
                pt.f.value,
                pal.txt3,
            );
        } else if !super::text_input::visible(st, super::text_input::Target::Search) {
            let text = &st.query;
            pt.text(
                text,
                text_left,
                s.top + (s.bottom - s.top - pt.line_height(pt.f.value)) / 2,
                pt.f.value,
                pal.txt1,
            );
        }
        if st.search_focus && !super::text_input::visible(st, super::text_input::Target::Search) {
            let tw = pt.text_width(&st.query, pt.f.value);
            let caret = (text_left + tw + pt.p(1.0)).min(s.right - pt.p(8.0));
            pt.line(
                caret,
                s.top + pt.p(7.0),
                caret,
                s.bottom - pt.p(7.0),
                pal.accent,
                pt.p(1.4),
            );
        }

        // 主题开关：太阳 / 月亮
        let tb = &l.theme_btn;
        if st.hover == Some(Hit::ThemeToggle) {
            pt.round(tb, pt.p(6.0), pal.hover);
        }
        let cx = (tb.left + tb.right) / 2;
        let cy = (tb.top + tb.bottom) / 2;
        if st.dark {
            pt.circle(cx, cy, pt.p(7.0), pal.txt2);
            pt.circle(cx + pt.p(4.0), cy - pt.p(2.0), pt.p(6.0), pal.window);
        } else {
            pt.ring(cx, cy, pt.p(5.0), pal.txt2, pt.p(1.6));
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::PI / 4.0;
                let (sx, sy) = (angle.cos(), angle.sin());
                let r0 = pt.p(7.0) as f32;
                let r1 = pt.p(9.5) as f32;
                pt.line(
                    cx + (sx * r0) as i32,
                    cy + (sy * r0) as i32,
                    cx + (sx * r1) as i32,
                    cy + (sy * r1) as i32,
                    pal.txt2,
                    pt.p(1.4),
                );
            }
        }

        // 三个系统按钮
        for (hit, rect) in [
            (Hit::Minimize, l.part(Hit::Minimize)),
            (Hit::Maximize, l.part(Hit::Maximize)),
            (Hit::Close, l.part(Hit::Close)),
        ] {
            let Some(rect) = rect else { continue };
            let hovered = st.hover == Some(hit);
            if hovered {
                pt.round(
                    &rect,
                    pt.p(8.0),
                    if hit == Hit::Close {
                        pal.danger
                    } else {
                        pal.hover
                    },
                );
            }
            let glyph = if hovered && hit == Hit::Close {
                Rgb(255, 255, 255)
            } else if hovered {
                pal.txt1
            } else {
                pal.txt2
            };
            let cx = (rect.left + rect.right) / 2;
            let cy = (rect.top + rect.bottom) / 2;
            match hit {
                Hit::Minimize => pt.line(cx - pt.p(5.0), cy, cx + pt.p(5.0), cy, glyph, 1),
                Hit::Maximize => pt.stroke(
                    &RECT {
                        left: cx - pt.p(4.5),
                        top: cy - pt.p(4.5),
                        right: cx + pt.p(4.5),
                        bottom: cy + pt.p(4.5),
                    },
                    pt.p(1.0),
                    glyph,
                    1,
                ),
                _ => {
                    let d = pt.p(4.0);
                    pt.line(cx - d, cy - d, cx + d, cy + d, glyph, 1);
                    pt.line(cx + d, cy - d, cx - d, cy + d, glyph, 1);
                }
            }
        }
    }
}

unsafe fn draw_nav(pt: &Painter, st: &WindowState, l: &Layout) {
    let pal = pt.pal;
    let nav = RECT {
        left: 0,
        top: pt.p(TITLE_H),
        right: pt.p(NAV_W),
        bottom: l.content.bottom,
    };
    unsafe {
        pt.fill(&nav, pal.window);
        pt.line(
            nav.right - 1,
            nav.top,
            nav.right - 1,
            nav.bottom,
            pal.line,
            1,
        );
        for (i, title) in NAV_TITLES.iter().enumerate() {
            let Some(rect) = l.part(Hit::Nav(i)) else {
                continue;
            };
            let active = i == st.pane;
            if active {
                pt.round(&rect, pt.p(7.0), pal.nav_active);
                let bar = RECT {
                    left: rect.left,
                    top: rect.top + pt.p(10.0),
                    right: rect.left + pt.p(3.0),
                    bottom: rect.bottom - pt.p(10.0),
                };
                pt.round(&bar, pt.p(2.0), pal.accent);
            } else if st.hover == Some(Hit::Nav(i)) {
                pt.round(&rect, pt.p(7.0), pal.hover);
            }
            let color = if active { pal.accent } else { pal.txt2 };
            draw_nav_icon(pt, i, &rect, color);
            let text_rect = RECT {
                left: rect.left + pt.p(40.0),
                right: rect.right - pt.p(8.0),
                ..rect
            };
            pt.text_in(
                title,
                &text_rect,
                if active { pt.f.h2 } else { pt.f.body },
                if active { pal.txt1 } else { pal.txt2 },
                0,
                Align::Left,
            );
        }

        let summary_top = pt.p(TITLE_H + 10.0 + NAV_TITLES.len() as f32 * 40.0 + 18.0);
        let summary_bottom = nav.bottom - pt.p(48.0);
        if summary_bottom >= summary_top + pt.p(136.0) {
            pt.line(
                pt.p(18.0),
                summary_top,
                nav.right - pt.p(18.0),
                summary_top,
                pal.line,
                1,
            );
            let last_sync = st.runtime.sync.last_sync.as_deref().unwrap_or("暂无");
            let sync_value = last_sync.to_string();
            let summaries = [
                ("上次同步", sync_value),
                ("累计已打字数", format!("{} 字", st.runtime.stats_total)),
                ("自定义词库", format!("{} 本", st.runtime.libraries.len())),
            ];
            for (index, (label, value)) in summaries.iter().enumerate() {
                let y = summary_top + pt.p(13.0 + index as f32 * 39.0);
                pt.text(label, pt.p(22.0), y, pt.f.small, pal.txt3);
                pt.text(value, pt.p(22.0), y + pt.p(16.0), pt.f.body, pal.txt2);
            }
        }

        // 页脚：版本与词库大小
        let foot_top = l.content.bottom - pt.p(48.0);
        let size = if st.runtime.dict_size >= 1024 * 1024 {
            format!("{:.1} MB", st.runtime.dict_size as f64 / (1024.0 * 1024.0))
        } else {
            format!("{} KB", st.runtime.dict_size / 1024)
        };
        pt.text(
            &format!("DLZ-SRF {}", spec::VERSION),
            pt.p(22.0),
            foot_top,
            pt.f.small,
            pal.txt3,
        );
        pt.text(
            &format!("引擎 srf-core · 词库 {size}"),
            pt.p(22.0),
            foot_top + pt.p(17.0),
            pt.f.small,
            pal.txt3,
        );
    }
}

unsafe fn draw_nav_icon(pt: &Painter, index: usize, r: &RECT, color: Rgb) {
    let x = r.left + pt.p(22.0);
    let y = (r.top + r.bottom) / 2;
    let s = pt.p(1.3);
    unsafe {
        match index {
            // 柱状图（统计）
            6 => {
                let base = y + pt.p(6.0);
                pt.line(x - pt.p(7.0), base, x + pt.p(7.0), base, color, s);
                pt.line(x - pt.p(7.0), base, x - pt.p(7.0), y - pt.p(6.0), color, s);
                for (dx, h) in [(-4.0_f32, 4.0_f32), (0.0, 8.0), (4.0, 11.0)] {
                    let bx = x + pt.p(dx);
                    pt.line(bx, base - pt.p(1.0), bx, base - pt.p(h), color, s + 1);
                }
            }
            // 键盘（输入、快捷键）
            0 | 2 => {
                pt.stroke(
                    &RECT {
                        left: x - pt.p(7.0),
                        top: y - pt.p(5.0),
                        right: x + pt.p(7.0),
                        bottom: y + pt.p(5.0),
                    },
                    pt.p(2.0),
                    color,
                    s,
                );
                for i in 0..3 {
                    let dx = x - pt.p(4.0) + i * pt.p(4.0);
                    pt.line(dx, y, dx, y, color, s + 1);
                }
            }
            // 显示器（外观）
            1 => {
                pt.stroke(
                    &RECT {
                        left: x - pt.p(7.0),
                        top: y - pt.p(6.0),
                        right: x + pt.p(7.0),
                        bottom: y + pt.p(3.0),
                    },
                    pt.p(1.5),
                    color,
                    s,
                );
                pt.line(x, y + pt.p(3.0), x, y + pt.p(6.0), color, s);
                pt.line(
                    x - pt.p(4.0),
                    y + pt.p(6.0),
                    x + pt.p(4.0),
                    y + pt.p(6.0),
                    color,
                    s,
                );
            }
            // 书（词库）
            3 => {
                pt.stroke(
                    &RECT {
                        left: x - pt.p(7.0),
                        top: y - pt.p(6.0),
                        right: x + pt.p(1.0),
                        bottom: y + pt.p(6.0),
                    },
                    pt.p(1.5),
                    color,
                    s,
                );
                pt.stroke(
                    &RECT {
                        left: x + pt.p(1.0),
                        top: y - pt.p(6.0),
                        right: x + pt.p(7.0),
                        bottom: y + pt.p(6.0),
                    },
                    pt.p(1.5),
                    color,
                    s,
                );
            }
            // 立方体（短语与插件）
            4 => {
                let top = y - pt.p(6.0);
                let bottom = y + pt.p(6.0);
                let left = x - pt.p(6.0);
                let right = x + pt.p(6.0);
                pt.line(left, y - pt.p(2.0), x, top, color, s);
                pt.line(x, top, right, y - pt.p(2.0), color, s);
                pt.line(left, y - pt.p(2.0), left, y + pt.p(3.0), color, s);
                pt.line(right, y - pt.p(2.0), right, y + pt.p(3.0), color, s);
                pt.line(left, y + pt.p(3.0), x, bottom, color, s);
                pt.line(right, y + pt.p(3.0), x, bottom, color, s);
                pt.line(x, bottom, x, y, color, s);
            }
            // 云（云输入）
            5 => {
                pt.ring(x - pt.p(2.0), y - pt.p(1.0), pt.p(4.0), color, s);
                pt.ring(x + pt.p(3.0), y + pt.p(1.0), pt.p(3.0), color, s);
                pt.line(
                    x - pt.p(5.0),
                    y + pt.p(4.0),
                    x + pt.p(6.0),
                    y + pt.p(4.0),
                    color,
                    s,
                );
            }
            // 双向箭头（同步）
            7 => {
                let top = y - pt.p(3.5);
                let bottom = y + pt.p(3.5);
                pt.line(x - pt.p(6.0), top, x + pt.p(6.0), top, color, s);
                pt.line(x + pt.p(3.0), top - pt.p(3.0), x + pt.p(6.0), top, color, s);
                pt.line(x + pt.p(3.0), top + pt.p(3.0), x + pt.p(6.0), top, color, s);
                pt.line(x + pt.p(6.0), bottom, x - pt.p(6.0), bottom, color, s);
                pt.line(
                    x - pt.p(3.0),
                    bottom - pt.p(3.0),
                    x - pt.p(6.0),
                    bottom,
                    color,
                    s,
                );
                pt.line(
                    x - pt.p(3.0),
                    bottom + pt.p(3.0),
                    x - pt.p(6.0),
                    bottom,
                    color,
                    s,
                );
            }
            // 信息圈（关于）
            _ => {
                pt.ring(x, y, pt.p(6.5), color, s);
                pt.line(x, y - pt.p(2.0), x, y + pt.p(2.5), color, s);
                pt.line(x, y + pt.p(4.5), x, y + pt.p(4.5), color, s + 1);
            }
        }
    }
}

unsafe fn draw_content(pt: &Painter, st: &WindowState, l: &Layout) {
    let pal = pt.pal;
    unsafe {
        let saved = SaveDC(pt.hdc);
        let _ = IntersectClipRect(
            pt.hdc,
            l.content.left,
            l.content.top,
            l.content.right,
            l.content.bottom,
        );
        pt.fill(&l.content, pal.canvas);

        for block in &l.blocks {
            match block {
                Block::Head {
                    rect,
                    title,
                    desc,
                    hits,
                } => {
                    let tw = pt.text(title, rect.left, rect.top + pt.p(2.0), pt.f.h1, pal.txt1);
                    if *hits > 0 {
                        pt.text(
                            &format!("{hits} 项"),
                            rect.left + tw + pt.p(10.0),
                            rect.top + pt.p(10.0),
                            pt.f.small,
                            pal.txt3,
                        );
                    }
                    if !desc.is_empty() {
                        pt.text(desc, rect.left, rect.top + pt.p(34.0), pt.f.body, pal.txt2);
                    }
                }
                Block::Group { rect, title, note } => {
                    let tw = pt.text(title, rect.left, rect.top, pt.f.h2, pal.txt1);
                    if !note.is_empty() {
                        pt.text(
                            note,
                            rect.left + tw + pt.p(9.0),
                            rect.top + pt.p(2.0),
                            pt.f.desc,
                            pal.txt3,
                        );
                    }
                }
                Block::Card(card) => {
                    pt.panel(card, pt.p(9.0), pal.card, pal.card_border);
                }
                Block::Row(row) => draw_row(pt, st, row),
                Block::LibraryBox(bx) => draw_library_box(pt, st, bx),
                Block::Empty { rect, term } => {
                    let cx = (rect.left + rect.right) / 2;
                    let cy = rect.top + pt.p(54.0);
                    pt.ring(
                        cx - pt.p(6.0),
                        cy - pt.p(6.0),
                        pt.p(16.0),
                        pal.txt3,
                        pt.p(2.0),
                    );
                    pt.line(
                        cx + pt.p(5.0),
                        cy + pt.p(5.0),
                        cx + pt.p(14.0),
                        cy + pt.p(14.0),
                        pal.txt3,
                        pt.p(2.0),
                    );
                    let lines = [
                        format!("没有找到「{term}」相关的设置"),
                        "试试「模糊」「圆角」「快捷键」这类关键词".to_string(),
                    ];
                    for (i, line) in lines.iter().enumerate() {
                        let font = if i == 0 { pt.f.body } else { pt.f.desc };
                        let tw = pt.text_width(line, font);
                        pt.text(
                            line,
                            cx - tw / 2,
                            cy + pt.p(32.0) + i as i32 * pt.p(22.0),
                            font,
                            if i == 0 { pal.txt2 } else { pal.txt3 },
                        );
                    }
                }
            }
        }
        let _ = RestoreDC(pt.hdc, saved);
    }
}

/// 离线词库小框：卡片 + 固定高度的裁剪视口 + 独立滚动条。
unsafe fn draw_library_box(pt: &Painter, st: &WindowState, bx: &LibraryBoxBlock) {
    let pal = pt.pal;
    unsafe {
        pt.panel(&bx.card, pt.p(9.0), pal.card, pal.card_border);
        let saved = pt.clip_card(&bx.card, pt.p(9.0));
        let _ = IntersectClipRect(
            pt.hdc,
            bx.viewport.left,
            bx.viewport.top,
            bx.viewport.right,
            bx.viewport.bottom,
        );
        for row in &bx.rows {
            draw_row(pt, st, row);
        }
        let _ = RestoreDC(pt.hdc, saved);
        if let Some((track, thumb)) = &bx.scrollbar {
            pt.round(track, pt.p(3.0), pal.txt3.mix(pal.card, 0.14));
            pt.round(thumb, pt.p(3.0), pal.txt3.mix(pal.card, 0.5));
        }
    }
}

unsafe fn draw_row(pt: &Painter, st: &WindowState, row: &RowBox) {
    let pal = pt.pal;
    let r = &row.rect;
    unsafe {
        let saved = pt.clip_card(&row.card, pt.p(9.0));
        if st.cursor_row.load(std::sync::atomic::Ordering::Relaxed) == r.top && row.row.enabled {
            pt.fill(r, pal.hover);
        }
        if !row.last {
            pt.fill(
                &RECT {
                    left: r.left + pt.p(ROW_PAD),
                    top: r.bottom - 1,
                    right: r.right - pt.p(ROW_PAD),
                    bottom: r.bottom,
                },
                pal.line,
            );
        }

        let special_title = matches!(row.row.kind, Kind::About);
        if !row.row.title.is_empty() && !special_title {
            let title_top = if row.row.desc.is_empty() {
                r.top + (pt.p(52.0) - pt.line_height(pt.f.body)) / 2
            } else {
                r.top + pt.p(13.0)
            };
            let color = if row.row.enabled { pal.txt1 } else { pal.txt3 };
            // 控件可能在右，也可能压根没有控件（路径、按钮、说明这类行）。
            // 没有控件时描述可以铺到整行宽度，别按 0 宽度算，否则会被截成一个词。
            let limit = if matches!(row.row.kind, Kind::Color) {
                r.right - pt.p(ROW_PAD)
            } else if row.ctl.right > row.ctl.left {
                row.ctl.left - pt.p(ROW_PAD)
            } else {
                r.right - pt.p(ROW_PAD)
            };
            let title_w = (limit - r.left - pt.p(ROW_PAD)).max(pt.p(60.0));
            pt.text(
                &truncate(pt, &row.row.title, pt.f.body, title_w),
                r.left + pt.p(ROW_PAD),
                title_top,
                pt.f.body,
                color,
            );
            if !row.row.desc.is_empty() {
                let desc_x = r.left + pt.p(ROW_PAD);
                let desc_w = (limit - desc_x).max(pt.p(60.0));
                let desc = truncate(pt, &row.row.desc, pt.f.desc, desc_w);
                pt.text(
                    &desc,
                    desc_x,
                    r.top + pt.p(36.0),
                    pt.f.desc,
                    if row.row.enabled { pal.txt2 } else { pal.txt3 },
                );
            }
        }

        if row.changed {
            if let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| matches!(h, Hit::Revert(_)))
                .map(|(_, r)| *r)
            {
                let hovered = row.parts.iter().any(|(h, _)| {
                    *h == st.hover.unwrap_or(Hit::Cancel) && matches!(h, Hit::Revert(_))
                });
                if hovered {
                    pt.round(&rect, pt.p(4.0), pal.press);
                }
                pt.text_in(
                    "撤销",
                    &rect,
                    pt.f.small,
                    if hovered { pal.accent } else { pal.txt2 },
                    0,
                    Align::Center,
                );
            }
        }

        draw_control(pt, st, row);
        let _ = RestoreDC(pt.hdc, saved);
    }
}

fn truncate(pt: &Painter, text: &str, font: HFONT, width: i32) -> String {
    let mut draw = text.to_string();
    if unsafe { pt.text_width(&draw, font) } <= width {
        return draw;
    }
    while !draw.is_empty() && unsafe { pt.text_width(&format!("{draw}…"), font) } > width {
        draw.pop();
    }
    draw.push('…');
    draw
}

unsafe fn draw_control(pt: &Painter, st: &WindowState, row: &RowBox) {
    let pal = pt.pal;
    let ctl = &row.ctl;
    let disabled = !row.row.enabled;
    match &row.row.kind {
        Kind::Toggle => unsafe {
            draw_switch(
                pt,
                ctl,
                matches!(row.row.value, Value::Bool(true)),
                disabled,
            );
        },
        Kind::Seg(labels) => unsafe {
            draw_seg(pt, st, row, labels, disabled);
        },
        Kind::Swatches => unsafe {
            for (i, (_, color)) in ACCENT_SWATCHES.iter().enumerate() {
                let Some(rect) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Swatch(row.row.id.unwrap(), i))
                    .map(|(_, r)| *r)
                else {
                    continue;
                };
                let cx = (rect.left + rect.right) / 2;
                let cy = (rect.top + rect.bottom) / 2;
                let radius = pt.p(7.0);
                pt.circle(cx, cy, radius, *color);
                if matches!(row.row.value, Value::Index(v) if v == i) {
                    pt.ring(cx, cy, radius + pt.p(3.0), pal.txt1, pt.p(2.0));
                }
            }
        },
        Kind::Slider {
            min,
            max,
            step,
            suffix,
        } => unsafe {
            draw_slider(pt, row, *min, *max, *step, suffix, disabled);
        },
        Kind::Spin {
            min,
            max,
            step,
            suffix,
        } => unsafe {
            let _ = step;
            draw_spin(pt, row, *min, *max, suffix, disabled);
        },
        Kind::Select(options) => unsafe {
            let index = match row.row.value {
                Value::Index(i) => i,
                _ => 0,
            };
            pt.panel(ctl, pt.p(6.0), pal.ctl, pal.ctl_border);
            let text = options.get(index).map(|s| s.as_str()).unwrap_or("");
            let inner = RECT {
                right: ctl.right - pt.p(24.0),
                ..*ctl
            };
            // 字体那一行用选中的字族自己画：不用展开列表就能看出效果。
            let own = (row.row.id == Some(Id::FontFamily)).then(|| family_font(pt, text));
            let shown = if disabled { pal.txt3 } else { pal.txt1 };
            pt.text_in(
                text,
                &inner,
                own.unwrap_or(pt.f.value),
                shown,
                pt.p(10.0),
                Align::Left,
            );
            if let Some(font) = own {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            let cx = ctl.right - pt.p(13.0);
            let cy = (ctl.top + ctl.bottom) / 2;
            pt.line(
                cx - pt.p(4.0),
                cy - pt.p(2.0),
                cx,
                cy + pt.p(2.0),
                pal.txt3,
                pt.p(1.4),
            );
            pt.line(
                cx,
                cy + pt.p(2.0),
                cx + pt.p(4.0),
                cy - pt.p(2.0),
                pal.txt3,
                pt.p(1.4),
            );
        },
        Kind::Text {
            placeholder,
            secret,
        } => unsafe {
            let id = row.row.id.unwrap();
            let focused = st.text_edit == Some(super::TextField::Id(id));
            pt.panel(
                ctl,
                pt.p(6.0),
                if focused { pal.hover } else { pal.ctl },
                if focused { pal.accent } else { pal.ctl_border },
            );
            let raw = match &row.row.value {
                Value::Text(t) => t.as_str(),
                _ => "",
            };
            let masked: String = "•".repeat(raw.chars().count().min(24));
            let (shown, color) = if raw.is_empty() {
                ((*placeholder).to_string(), pal.txt3)
            } else if *secret {
                (masked, if disabled { pal.txt3 } else { pal.txt1 })
            } else {
                (raw.to_string(), if disabled { pal.txt3 } else { pal.txt1 })
            };
            if !super::text_input::visible(
                st,
                super::text_input::Target::Field(super::TextField::Id(id)),
            ) {
                pt.text_in(&shown, ctl, pt.f.value, color, pt.p(10.0), Align::Left);
            }
        },
        Kind::DraftText { field, placeholder } => unsafe {
            let focused = st.text_edit == Some(super::TextField::Draft(*field));
            pt.panel(
                ctl,
                pt.p(6.0),
                if focused { pal.hover } else { pal.ctl },
                if focused { pal.accent } else { pal.ctl_border },
            );
            let raw = match &row.row.value {
                Value::Text(t) => t.as_str(),
                _ => "",
            };
            let (shown, color) = if raw.is_empty() {
                ((*placeholder).to_string(), pal.txt3)
            } else {
                (raw.to_string(), pal.txt1)
            };
            if !super::text_input::visible(
                st,
                super::text_input::Target::Field(super::TextField::Draft(*field)),
            ) {
                pt.text_in(&shown, ctl, pt.f.value, color, pt.p(10.0), Align::Left);
            }
        },
        Kind::Color => unsafe {
            let raw = super::text_input::color_value(st);
            let valid = raw.trim().is_empty() || raw.parse::<srf_config::Color>().is_ok();
            let a = &st.settings.appearance;
            let color = a.accent_color(st.dark);
            let chip = RECT {
                right: ctl.left + pt.p(40.0),
                bottom: ctl.top + pt.p(36.0),
                ..*ctl
            };
            let rgb = Rgb(color.r, color.g, color.b).mix(pal.card, color.a);
            pt.panel(&chip, pt.p(7.0), rgb, pal.ctl_border);
            let format = RECT {
                left: chip.right + pt.p(8.0),
                right: ctl.left + pt.p(116.0),
                bottom: chip.bottom,
                ..chip
            };
            pt.text_in(
                super::text_input::color_format(&raw),
                &format,
                pt.f.small,
                pal.txt2,
                0,
                Align::Center,
            );
            if let Some((_, input)) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::Text(Id::CandidateColor))
            {
                let focused = st.text_edit == Some(super::TextField::Id(Id::CandidateColor));
                pt.panel(
                    input,
                    pt.p(7.0),
                    if focused { pal.hover } else { pal.ctl },
                    if !valid {
                        pal.danger
                    } else if focused {
                        pal.accent
                    } else {
                        pal.ctl_border
                    },
                );
                if !super::text_input::visible(
                    st,
                    super::text_input::Target::Field(super::TextField::Id(Id::CandidateColor)),
                ) {
                    pt.text_in(
                        if raw.is_empty() {
                            "预设主题色"
                        } else {
                            &raw
                        },
                        input,
                        pt.f.value,
                        if raw.is_empty() { pal.txt3 } else { pal.txt1 },
                        pt.p(10.0),
                        Align::Left,
                    );
                }
                pt.text(
                    if valid {
                        "自动识别格式 · 输入后实时预览"
                    } else {
                        "颜色格式不完整，预览保留上次有效颜色"
                    },
                    input.left,
                    input.bottom + pt.p(5.0),
                    pt.f.small,
                    if valid { pal.txt3 } else { pal.danger },
                );
            }
            if let Some((_, reset)) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::Action(Action::ResetCandidateColor))
            {
                pt.panel(
                    reset,
                    pt.p(7.0),
                    if color.a > 0.0 && a.candidate_color.is_none() {
                        pal.accent_soft
                    } else {
                        pal.ctl
                    },
                    pal.ctl_border,
                );
                pt.text_in("恢复预设", reset, pt.f.button, pal.accent, 0, Align::Center);
            }
            for (hit, rect) in &row.parts {
                if let Hit::Swatch(Id::Accent, i) = hit {
                    let color = spec::swatch_color(*i);
                    let c = Rgb(color.0, color.1, color.2);
                    pt.circle(
                        (rect.left + rect.right) / 2,
                        (rect.top + rect.bottom) / 2,
                        pt.p(8.0),
                        c,
                    );
                    if (color.0, color.1, color.2)
                        == (
                            a.accent_color(st.dark).r,
                            a.accent_color(st.dark).g,
                            a.accent_color(st.dark).b,
                        )
                    {
                        pt.ring(
                            (rect.left + rect.right) / 2,
                            (rect.top + rect.bottom) / 2,
                            pt.p(11.0),
                            pal.txt1,
                            1,
                        );
                    }
                }
            }
        },
        Kind::Hotkey { .. } => unsafe {
            if let Some(gate) = row.row.gate {
                if let Some(rect) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Switch(gate))
                    .map(|(_, r)| *r)
                {
                    draw_switch(
                        pt,
                        &rect,
                        matches!(row.row.gate_value, Value::Bool(true)),
                        false,
                    );
                }
            }
            let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::Hotkey(row.row.id.unwrap()))
                .map(|(_, r)| *r)
            else {
                return;
            };
            let recording = st.recording.map(|(id, _)| id) == row.row.id;
            let hovered = st.hover == Some(Hit::Hotkey(row.row.id.unwrap()));
            if recording {
                pt.panel(&rect, pt.p(6.0), pal.ctl, pal.accent);
            } else {
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
            }
            let text = if recording {
                "按下新按键…".to_string()
            } else {
                let cur = hotkey_text(&row.row);
                if cur.is_empty() {
                    "未设置（已停用）".to_string()
                } else {
                    cur
                }
            };
            let color = if recording {
                pal.accent
            } else if disabled || (!recording && hotkey_text(&row.row).is_empty()) {
                pal.txt3
            } else {
                pal.txt1
            };
            pt.text_in(&text, &rect, pt.f.value, color, pt.p(10.0), Align::Center);
        },
        Kind::Chips { .. } => unsafe {
            for (i, item) in match &row.row.kind {
                Kind::Chips { items, .. } => items.iter().enumerate().collect::<Vec<_>>(),
                _ => Vec::new(),
            } {
                let Some(rect) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Chip(row.row.id.unwrap(), i))
                    .map(|(_, r)| *r)
                else {
                    continue;
                };
                let hovered = st.hover == Some(Hit::Chip(row.row.id.unwrap(), i));
                pt.round(&rect, pt.p(6.0), pal.accent_soft);
                pt.text_in(item, &rect, pt.f.value, pal.accent, pt.p(9.0), Align::Left);
                let cx = rect.right - pt.p(12.0);
                let cy = (rect.top + rect.bottom) / 2;
                let d = pt.p(3.0);
                let color = if hovered { pal.danger } else { pal.accent };
                pt.line(cx - d, cy - d, cx + d, cy + d, color, pt.p(1.4));
                pt.line(cx + d, cy - d, cx - d, cy + d, color, pt.p(1.4));
            }
            // 「＋ 添加规则」或它展开后的输入框
            if let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::ChipAdd(row.row.id.unwrap()))
                .map(|(_, r)| *r)
            {
                let id = row.row.id.unwrap();
                let editing = st.chip_edit.as_ref().filter(|e| e.id == id);
                if let Some(edit) = editing {
                    pt.panel(&rect, pt.p(6.0), pal.ctl, pal.accent);
                    if super::text_input::visible(st, super::text_input::Target::Chip(id)) {
                        // 原生 EDIT 绘制文本和选区。
                    } else if edit.text.is_empty() {
                        pt.text_in(
                            "如 zh=z，回车确认",
                            &rect,
                            pt.f.value,
                            pal.txt3,
                            pt.p(9.0),
                            Align::Left,
                        );
                    } else {
                        let shown = edit.text.clone();
                        pt.text_in(&shown, &rect, pt.f.value, pal.txt1, pt.p(9.0), Align::Left);
                    }
                } else {
                    let hovered = st.hover == Some(Hit::ChipAdd(id));
                    pt.round(
                        &rect,
                        pt.p(6.0),
                        if hovered { pal.hover } else { pal.accent_soft },
                    );
                    pt.text_in(
                        "+ 添加规则",
                        &rect,
                        pt.f.value,
                        pal.accent,
                        pt.p(9.0),
                        Align::Left,
                    );
                }
            }
            // 「恢复默认」
            if let Some(reset) = match &row.row.kind {
                Kind::Chips { reset, .. } => Some(*reset),
                _ => None,
            } {
                if let Some(rect) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Action(reset))
                    .map(|(_, r)| *r)
                {
                    let hovered = st.hover == Some(Hit::Action(reset));
                    pt.panel(
                        &rect,
                        pt.p(6.0),
                        if hovered { pal.hover } else { pal.ctl },
                        pal.ctl_border,
                    );
                    pt.text_in("恢复默认", &rect, pt.f.value, pal.txt2, 0, Align::Center);
                }
            }
        },
        Kind::Dashboard => unsafe {
            draw_dashboard(pt, st, row);
        },
        Kind::Button { label, .. } => unsafe {
            let rect = row.ctl;
            let hovered = row
                .parts
                .iter()
                .any(|(h, r)| Some(*h) == st.hover && r == &rect);
            pt.panel(
                &rect,
                pt.p(6.0),
                if hovered { pal.hover } else { pal.ctl },
                pal.ctl_border,
            );
            pt.text_in(label, &rect, pt.f.button, pal.txt1, 0, Align::Center);
        },
        Kind::Buttons { buttons } => unsafe {
            for (label, action) in buttons {
                let Some(rect) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Action(*action))
                    .map(|(_, r)| *r)
                else {
                    continue;
                };
                let hovered = st.hover == Some(Hit::Action(*action));
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(label, &rect, pt.f.button, pal.txt1, 0, Align::Center);
            }
        },
        Kind::LibraryBox { .. } => {}
        Kind::Library { index, updatable } => unsafe {
            if let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::LibToggle(*index))
                .map(|(_, r)| *r)
            {
                draw_switch(pt, &rect, matches!(row.row.value, Value::Bool(true)), false);
            }
            let mut buttons: Vec<(&str, Hit, bool)> = vec![
                ("删除", Hit::LibRemove(*index), true),
                ("导出", Hit::LibExport(*index), false),
            ];
            if *updatable {
                buttons.push(("更新", Hit::LibUpdate(*index), false));
            }
            for (label, hit, danger) in buttons {
                let Some(rect) = row.parts.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r) else {
                    continue;
                };
                let hovered = st.hover == Some(hit);
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(
                    label,
                    &rect,
                    pt.f.button,
                    if danger { pal.danger } else { pal.txt1 },
                    0,
                    Align::Center,
                );
            }
        },
        Kind::Plugin { index } => unsafe {
            if let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::PluginToggle(*index))
                .map(|(_, r)| *r)
            {
                draw_switch(pt, &rect, matches!(row.row.value, Value::Bool(true)), false);
            }
            let buttons: [(&str, Hit, bool); 2] = [
                ("删除", Hit::PluginRemove(*index), true),
                ("编辑", Hit::PluginEdit(*index), false),
            ];
            for (label, hit, danger) in buttons {
                let Some(rect) = row.parts.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r) else {
                    continue;
                };
                let hovered = st.hover == Some(hit);
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(
                    label,
                    &rect,
                    pt.f.button,
                    if danger { pal.danger } else { pal.txt1 },
                    0,
                    Align::Center,
                );
            }
        },
        Kind::Phrase { index } => unsafe {
            let buttons: [(&str, Hit, bool); 2] = [
                ("删除", Hit::PhraseRemove(*index), true),
                ("编辑", Hit::PhraseEdit(*index), false),
            ];
            for (label, hit, danger) in buttons {
                let Some(rect) = row.parts.iter().find(|(h, _)| *h == hit).map(|(_, r)| *r) else {
                    continue;
                };
                let hovered = st.hover == Some(hit);
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(
                    label,
                    &rect,
                    pt.f.button,
                    if danger { pal.danger } else { pal.txt1 },
                    0,
                    Align::Center,
                );
            }
        },
        Kind::Path { text, buttons } => unsafe {
            let header = if row.row.title.is_empty() {
                0
            } else if row.row.desc.is_empty() {
                pt.p(52.0)
            } else {
                pt.p(64.0)
            };
            let box_top = row.rect.top + header + pt.p(4.0);
            // 路径框到最左边那个按钮为止
            let mut btn_left: Option<i32> = None;
            for (label, action) in buttons {
                let Some(btn) = row
                    .parts
                    .iter()
                    .find(|(h, _)| *h == Hit::Action(*action))
                    .map(|(_, r)| *r)
                else {
                    continue;
                };
                btn_left = Some(btn_left.map_or(btn.left, |l| l.min(btn.left)));
                let hovered = st.hover == Some(Hit::Action(*action));
                pt.panel(
                    &btn,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(label, &btn, pt.f.button, pal.txt1, 0, Align::Center);
            }
            let gap = if buttons.is_empty() { 0 } else { pt.p(10.0) };
            let right = match btn_left {
                Some(l) => l - gap,
                None => row.rect.right - pt.p(ROW_PAD),
            };
            let rect = RECT {
                left: row.rect.left + pt.p(ROW_PAD),
                top: box_top,
                right,
                bottom: box_top + pt.p(32.0),
            };
            pt.round(&rect, pt.p(6.0), pal.track);
            pt.text_in(text, &rect, pt.f.value, pal.txt2, pt.p(10.0), Align::Left);
        },
        Kind::Note { text } => unsafe {
            let rect = RECT {
                left: row.rect.left + pt.p(1.0),
                top: row.rect.top + pt.p(1.0),
                right: row.rect.right - pt.p(1.0),
                bottom: row.rect.bottom - pt.p(1.0),
            };
            pt.round(&rect, pt.p(9.0), pal.track);
            let ix = rect.left + pt.p(16.0);
            let iy = rect.top + pt.p(16.0);
            pt.ring(
                ix + pt.p(6.0),
                iy + pt.p(6.0),
                pt.p(7.0),
                pal.accent,
                pt.p(1.6),
            );
            pt.text("i", ix + pt.p(4.5), iy + pt.p(0.5), pt.f.small, pal.accent);
            draw_wrapped(
                pt,
                text,
                RECT {
                    left: ix + pt.p(22.0),
                    top: iy - pt.p(2.0),
                    right: rect.right - pt.p(14.0),
                    bottom: rect.bottom - pt.p(8.0),
                },
                pt.f.desc,
                pal.txt2,
            );
        },
        Kind::Preview => unsafe {
            draw_preview(pt, st, row);
        },
        Kind::About => unsafe {
            let logo = RECT {
                left: row.rect.left + pt.p(ROW_PAD),
                top: row.rect.top + pt.p(26.0),
                right: row.rect.left + pt.p(ROW_PAD) + pt.p(48.0),
                bottom: row.rect.top + pt.p(74.0),
            };
            crate::icon::draw(pt.hdc, logo);
            let x = logo.right + pt.p(16.0);
            pt.text(
                &row.row.title,
                x,
                row.rect.top + pt.p(30.0),
                pt.f.h2,
                pal.txt1,
            );
            pt.text(
                &row.row.desc,
                x,
                row.rect.top + pt.p(54.0),
                pt.f.desc,
                pal.txt2,
            );
        },
    }
}

/// 仪表盘几何：标签页、分享按钮、四张卡片、热力图网格与图例。
/// 度量与绘制共用同一份数字，点在哪和画在哪始终一致。
struct DashGeom {
    tabs: Vec<RECT>,
    share: RECT,
    /// `stats.json` 读不出来（更高版本或损坏）时的提示行。
    error: Option<RECT>,
    cards: Vec<RECT>,
    title: RECT,
    months_top: i32,
    grid: RECT,
    cell: i32,
    step: i32,
    legend: Vec<RECT>,
    height: i32,
}

/// 热力图一年有多少列（53 周）。
const HEAT_COLS: i32 = 53;
const HEAT_ROWS: i32 = 7;

fn dash_geom(st: &WindowState, hdc: HDC, fonts: &Fonts, rect: RECT) -> DashGeom {
    let p = |v: f32| px(v, st.scale);
    let inner_l = rect.left + p(ROW_PAD);
    let inner_r = rect.right - p(ROW_PAD);
    let inner_w = (inner_r - inner_l).max(p(200.0));
    let top = rect.top + p(16.0);

    let tab_h = p(30.0);
    let mut x = inner_l;
    let mut tabs = Vec::new();
    for label in spec::DASH_TABS {
        let w = measure(hdc, label, fonts.button) + p(26.0);
        tabs.push(RECT {
            left: x,
            top,
            right: x + w,
            bottom: top + tab_h,
        });
        x += w + p(4.0);
    }
    let share_w = measure(hdc, "分享", fonts.button) + p(28.0);
    let share = RECT {
        left: inner_r - share_w,
        top,
        right: inner_r,
        bottom: top + tab_h,
    };

    let mut y = top + tab_h;
    let error = if st.runtime.usage_error.is_some() {
        y += p(8.0);
        let r = RECT {
            left: inner_l,
            top: y,
            right: inner_r,
            bottom: y + p(20.0),
        };
        y += p(20.0);
        Some(r)
    } else {
        None
    };
    y += p(14.0);

    let card_gap = p(12.0);
    let cw = (inner_w - card_gap * 3) / 4;
    let ch = p(86.0);
    let cards: Vec<RECT> = (0..4)
        .map(|i| {
            let left = inner_l + i * (cw + card_gap);
            RECT {
                left,
                top: y,
                right: left + cw,
                bottom: y + ch,
            }
        })
        .collect();
    y += ch + p(18.0);

    let title = RECT {
        left: inner_l,
        top: y,
        right: inner_r,
        bottom: y + p(22.0),
    };
    y += p(22.0) + p(2.0);

    let label_h = p(18.0);
    let months_top = y;
    y += label_h;

    let grid_l = inner_l + p(26.0);
    let gap = p(3.0);
    let avail = inner_r - grid_l - gap * (HEAT_COLS - 1);
    let cell = (avail / HEAT_COLS).max(p(4.0));
    let step = cell + gap;
    let grid = RECT {
        left: grid_l,
        top: y,
        right: grid_l + HEAT_COLS * step - gap,
        bottom: y + HEAT_ROWS * step - gap,
    };
    y = grid.bottom + p(12.0);

    let leg_cell = cell.min(p(12.0));
    let leg_gap = p(3.0);
    let mut lx = inner_r - (5 * (leg_cell + leg_gap) - leg_gap);
    let mut legend = Vec::new();
    for _ in 0..5 {
        legend.push(RECT {
            left: lx,
            top: y,
            right: lx + leg_cell,
            bottom: y + leg_cell,
        });
        lx += leg_cell + leg_gap;
    }
    let height = y + leg_cell + p(16.0) - rect.top;

    DashGeom {
        tabs,
        share,
        error,
        cards,
        title,
        months_top,
        grid,
        cell,
        step,
        legend,
        height,
    }
}

unsafe fn draw_dashboard(pt: &Painter, st: &WindowState, row: &RowBox) {
    let pal = pt.pal;
    let g = dash_geom(st, pt.hdc, pt.f, row.rect);
    let today = srf_stats::today();
    let tab = st.dash_tab.min(spec::DASH_TABS.len() - 1);
    unsafe {
        // ---- 区间标签页：一条浅色底轨，选中项浮一张小卡片 ----
        if let (Some(first), Some(last)) = (g.tabs.first(), g.tabs.last()) {
            let track = RECT {
                left: first.left - pt.p(3.0),
                top: first.top - pt.p(3.0),
                right: last.right + pt.p(3.0),
                bottom: first.bottom + pt.p(3.0),
            };
            pt.round(&track, pt.p(9.0), pal.track);
        }
        for (i, r) in g.tabs.iter().enumerate() {
            if i == tab {
                pt.panel(r, pt.p(7.0), pal.card, pal.ctl_border);
                pt.text_in(
                    spec::DASH_TABS[i],
                    r,
                    pt.f.button,
                    pal.accent,
                    0,
                    Align::Center,
                );
            } else {
                if st.hover == Some(Hit::DashTab(i)) {
                    pt.round(r, pt.p(7.0), pal.hover);
                }
                pt.text_in(
                    spec::DASH_TABS[i],
                    r,
                    pt.f.button,
                    pal.txt2,
                    0,
                    Align::Center,
                );
            }
        }

        // ---- 分享 ----
        let hovered = st.hover == Some(Hit::DashShare);
        pt.panel(
            &g.share,
            pt.p(7.0),
            if hovered { pal.hover } else { pal.ctl },
            pal.ctl_border,
        );
        pt.text_in("分享", &g.share, pt.f.button, pal.txt1, 0, Align::Center);

        // ---- 更高版本统计文件的提示 ----
        if let Some(r) = g.error
            && let Some(err) = st.runtime.usage_error.as_deref()
        {
            let text = truncate(pt, err, pt.f.desc, r.right - r.left);
            pt.text_in(&text, &r, pt.f.desc, pal.danger, 0, Align::Left);
        }

        // ---- 四张统计卡片 ----
        let s = spec::dash_summary(&st.runtime, tab, &today);
        let speed = s
            .speed
            .map(|v| format!("{v:.0} 字/分"))
            .unwrap_or_else(|| "—".into());
        let cards: [(&str, String, &str); 4] = [
            ("字", spec::format_count(s.chars), "上屏字数"),
            ("次", spec::format_count(s.commits), "上屏次数"),
            ("天", spec::format_count(s.active_days as u64), "活跃天数"),
            ("速", speed, "平均速度"),
        ];
        for (i, c) in g.cards.iter().enumerate() {
            let (glyph, value, label) = &cards[i];
            pt.panel(c, pt.p(10.0), pal.ctl, pal.ctl_border);
            let chip = pt.p(38.0);
            let chip_rect = RECT {
                left: c.left + pt.p(14.0),
                top: c.top + (c.bottom - c.top - chip) / 2,
                right: c.left + pt.p(14.0) + chip,
                bottom: c.top + (c.bottom - c.top - chip) / 2 + chip,
            };
            pt.round(&chip_rect, pt.p(10.0), theme::DASH_CARD_COLORS[i]);
            pt.text_in(
                glyph,
                &chip_rect,
                pt.f.h2,
                Rgb(255, 255, 255),
                0,
                Align::Center,
            );
            let tx = chip_rect.right + pt.p(12.0);
            let right = c.right - pt.p(8.0);
            let vh = pt.line_height(pt.f.num);
            let lh = pt.line_height(pt.f.small);
            let total = vh + pt.p(2.0) + lh;
            let vy = c.top + (c.bottom - c.top - total) / 2;
            let value_rect = RECT {
                left: tx,
                top: vy,
                right,
                bottom: vy + vh,
            };
            pt.text_in(value, &value_rect, pt.f.num, pal.txt1, 0, Align::Left);
            let label_rect = RECT {
                left: tx,
                top: vy + vh + pt.p(2.0),
                right,
                bottom: vy + vh + pt.p(2.0) + lh,
            };
            pt.text_in(label, &label_rect, pt.f.small, pal.txt3, 0, Align::Left);
        }

        // ---- 年度活跃热力图（最近 371 天，按周分列，周一在上） ----
        let end_day = srf_stats::parse_date(&today).unwrap_or(0);
        let start_day = end_day - 364;
        let wd = srf_stats::weekday_mon0(&srf_stats::format_date(start_day)).unwrap_or(0) as i64;
        let grid_start = start_day - wd;

        // 标题与区间
        let t_rect = g.title;
        pt.text_in(
            "年度活跃热力图",
            &RECT {
                bottom: t_rect.top + pt.p(22.0),
                ..t_rect
            },
            pt.f.h2,
            pal.txt1,
            0,
            Align::Left,
        );
        let range = format!(
            "{} ~ {}",
            srf_stats::format_date(start_day),
            srf_stats::format_date(end_day)
        );
        let rw = pt.text_width(&range, pt.f.small);
        pt.text(
            &range,
            t_rect.right - rw,
            t_rect.top + (pt.p(22.0) - pt.line_height(pt.f.small)) / 2,
            pt.f.small,
            pal.txt3,
        );

        // 月份标签：某列周一进入新月份时在列顶写「N月」。
        // 最右一列如果顶到右上角的日期区间就跳过，免得两段字压在一起。
        let range_left = t_rect.right - rw - pt.p(12.0);
        let mut last_month = 0u32;
        let mut last_label_x = i32::MIN / 2;
        for col in 0..HEAT_COLS {
            let (_, m, _) = srf_stats::civil_from_days(grid_start + col as i64 * 7);
            if m != last_month {
                let label = format!("{m}月");
                let x = g.grid.left + col * g.step;
                let lw = pt.text_width(&label, pt.f.small);
                if x - last_label_x >= pt.p(30.0) && x + lw <= range_left {
                    pt.text(&label, x, g.months_top + pt.p(2.0), pt.f.small, pal.txt3);
                    last_label_x = x;
                }
                last_month = m;
            }
        }

        // 星期标签：一、三、五
        for (row_idx, label) in [(0usize, "一"), (2, "三"), (4, "五")] {
            let y = g.grid.top + row_idx as i32 * g.step;
            let r = RECT {
                left: g.grid.left - pt.p(22.0),
                top: y,
                right: g.grid.left - pt.p(6.0),
                bottom: y + g.cell,
            };
            pt.text_in(label, &r, pt.f.small, pal.txt3, 0, Align::Right);
        }

        // 先求这一年里的单日最大值，用来分四档
        let mut max = 0u64;
        let mut values: Vec<(i64, u64)> = Vec::with_capacity((HEAT_COLS * HEAT_ROWS) as usize);
        for col in 0..HEAT_COLS {
            for row_idx in 0..HEAT_ROWS {
                let day = grid_start + col as i64 * 7 + row_idx as i64;
                if day < start_day || day > end_day {
                    continue;
                }
                let date = srf_stats::format_date(day);
                let v = spec::dash_day_chars(&st.runtime, &date);
                max = max.max(v);
                values.push((day, v));
            }
        }
        for (day, v) in values {
            let off = day - grid_start;
            let col = (off / 7) as i32;
            let row_idx = (off % 7) as i32;
            let x = g.grid.left + col * g.step;
            let y = g.grid.top + row_idx * g.step;
            let level = if v == 0 || max == 0 {
                0
            } else {
                (((v as f64 / max as f64) * 4.0).ceil() as u8).clamp(1, 4)
            };
            let cell = RECT {
                left: x,
                top: y,
                right: x + g.cell,
                bottom: y + g.cell,
            };
            pt.round(&cell, pt.p(2.0), theme::heat_color(level, st.dark));
        }

        // 图例：少 ▪▪▪▪▪ 多
        let lh = pt.line_height(pt.f.small);
        for (i, r) in g.legend.iter().enumerate() {
            pt.round(r, pt.p(2.0), theme::heat_color(i as u8, st.dark));
        }
        if let (Some(first), Some(last)) = (g.legend.first(), g.legend.last()) {
            let less = RECT {
                left: first.left - pt.p(26.0),
                top: first.top - pt.p(4.0),
                right: first.left - pt.p(6.0),
                bottom: first.top + pt.p(4.0) + lh,
            };
            pt.text_in("少", &less, pt.f.small, pal.txt3, 0, Align::Right);
            let more = RECT {
                left: last.right + pt.p(6.0),
                top: last.top - pt.p(4.0),
                right: last.right + pt.p(26.0),
                bottom: last.top + pt.p(4.0) + lh,
            };
            pt.text_in("多", &more, pt.f.small, pal.txt3, 0, Align::Left);
        }
    }
}

unsafe fn draw_switch(pt: &Painter, r: &RECT, on: bool, disabled: bool) {
    let pal = pt.pal;
    let radius = (r.bottom - r.top) / 2;
    let color = if disabled {
        pal.switch_off.mix(pal.card, 0.5)
    } else if on {
        pal.accent
    } else {
        pal.switch_off
    };
    unsafe {
        if on {
            pt.round(r, radius, color);
            pt.circle(
                r.right - radius,
                (r.top + r.bottom) / 2,
                radius - pt.p(3.0),
                if disabled {
                    pal.card.mix(pal.card, 1.0)
                } else {
                    Rgb(255, 255, 255)
                },
            );
        } else {
            pt.panel(r, radius, pal.card, color);
            pt.circle(
                r.left + radius,
                (r.top + r.bottom) / 2,
                radius - pt.p(4.0),
                color,
            );
        }
    }
}

unsafe fn draw_seg(
    pt: &Painter,
    st: &WindowState,
    row: &RowBox,
    labels: &[&'static str],
    disabled: bool,
) {
    let pal = pt.pal;
    let current = match row.row.value {
        Value::Index(i) => i,
        _ => 0,
    };
    unsafe {
        pt.round(&row.ctl, pt.p(6.0), pal.track);
        for (i, label) in labels.iter().enumerate() {
            let Some(rect) = row
                .parts
                .iter()
                .find(|(h, _)| *h == Hit::Seg(row.row.id.unwrap(), i))
                .map(|(_, r)| *r)
            else {
                continue;
            };
            if i == current {
                let active = if st.dark { Rgb(70, 70, 72) } else { pal.card };
                pt.panel(&rect, pt.p(5.0), active, pal.ctl_border);
            }
            let color = if disabled {
                pal.txt3
            } else if i == current {
                pal.txt1
            } else {
                pal.txt2
            };
            let inner = RECT {
                left: rect.left + pt.p(2.0),
                right: rect.right - pt.p(2.0),
                ..rect
            };
            pt.text_in(label, &inner, pt.f.button, color, 0, Align::Center);
        }
    }
}

unsafe fn draw_slider(
    pt: &Painter,
    row: &RowBox,
    min: i64,
    max: i64,
    step: i64,
    suffix: &str,
    disabled: bool,
) {
    let pal = pt.pal;
    let Some(track) = row
        .parts
        .iter()
        .find(|(h, _)| matches!(h, Hit::Slider(_)))
        .map(|(_, r)| *r)
    else {
        return;
    };
    let value = match row.row.value {
        Value::Int(v) => v.clamp(min, max),
        _ => min,
    };
    let span = (max - min).max(1);
    let frac = ((value - min) as f32 / span as f32).clamp(0.0, 1.0);
    let cy = (track.top + track.bottom) / 2;
    let x0 = track.left + pt.p(8.0);
    let x1 = track.right - pt.p(8.0);
    let xv = x0 + ((x1 - x0) as f32 * frac) as i32;
    let color = if disabled { pal.txt3 } else { pal.accent };
    unsafe {
        pt.round(
            &RECT {
                left: x0,
                top: cy - pt.p(2.0),
                right: x1,
                bottom: cy + pt.p(2.0),
            },
            pt.p(2.0),
            pal.switch_off.mix(pal.card, 0.5),
        );
        if xv > x0 {
            pt.round(
                &RECT {
                    left: x0,
                    top: cy - pt.p(2.0),
                    right: xv,
                    bottom: cy + pt.p(2.0),
                },
                pt.p(2.0),
                color,
            );
        }
        pt.circle(xv, cy, pt.p(8.0), pal.card);
        pt.circle(xv, cy, pt.p(5.0), color);

        let chip = RECT {
            left: track.right + pt.p(12.0),
            top: cy - pt.p(12.0),
            right: row.ctl.right,
            bottom: cy + pt.p(12.0),
        };
        pt.round(&chip, pt.p(5.0), pal.track);
        pt.text_in(
            &format!("{value}{suffix}"),
            &chip,
            pt.f.value,
            if disabled { pal.txt3 } else { pal.txt1 },
            0,
            Align::Center,
        );
    }
    let _ = step;
}

unsafe fn draw_spin(pt: &Painter, row: &RowBox, min: i64, max: i64, suffix: &str, disabled: bool) {
    let pal = pt.pal;
    let unit_w = if suffix.is_empty() {
        0
    } else {
        let w = unsafe { pt.text_width(suffix, pt.f.value) };
        w + pt.p(8.0)
    };
    let body = RECT {
        right: row.ctl.right - unit_w,
        ..row.ctl
    };
    let value = match row.row.value {
        Value::Int(v) => v.clamp(min, max),
        _ => min,
    };
    unsafe {
        pt.panel(&body, pt.p(6.0), pal.ctl, pal.ctl_border);
        let half = pt.p(26.0);
        pt.line(
            body.left + half,
            body.top + pt.p(6.0),
            body.left + half,
            body.bottom - pt.p(6.0),
            pal.line,
            1,
        );
        pt.line(
            body.right - half,
            body.top + pt.p(6.0),
            body.right - half,
            body.bottom - pt.p(6.0),
            pal.line,
            1,
        );
        let cy = (body.top + body.bottom) / 2;
        let cx = body.left + half / 2;
        pt.line(cx - pt.p(4.0), cy, cx + pt.p(4.0), cy, pal.txt2, pt.p(1.4));
        let cx = body.right - half / 2;
        pt.line(cx - pt.p(4.0), cy, cx + pt.p(4.0), cy, pal.txt2, pt.p(1.4));
        pt.line(cx, cy - pt.p(4.0), cx, cy + pt.p(4.0), pal.txt2, pt.p(1.4));
        let middle = RECT {
            left: body.left + half,
            right: body.right - half,
            ..body
        };
        pt.text_in(
            &value.to_string(),
            &middle,
            pt.f.value,
            if disabled { pal.txt3 } else { pal.txt1 },
            0,
            Align::Center,
        );
        if !suffix.is_empty() {
            pt.text_in(
                suffix,
                &RECT {
                    left: body.right,
                    right: row.ctl.right,
                    ..body
                },
                pt.f.value,
                pal.txt3,
                0,
                Align::Right,
            );
        }
    }
}

unsafe fn draw_wrapped(pt: &Painter, text: &str, r: RECT, font: HFONT, color: Rgb) {
    let width = r.right - r.left;
    let mut line = String::new();
    let mut y = r.top;
    let line_h = unsafe { pt.line_height(font) } + pt.p(3.0);
    for ch in text.chars() {
        let mut probe = line.clone();
        probe.push(ch);
        if unsafe { pt.text_width(&probe, font) } > width && !line.is_empty() {
            unsafe {
                pt.text(&line, r.left, y, font, color);
            }
            line.clear();
            y += line_h;
        }
        line.push(ch);
    }
    if !line.is_empty() {
        unsafe {
            pt.text(&line, r.left, y, font, color);
        }
    }
}

/// 候选窗实时预览：用真实的主题色、透明度、圆角、字号画一条候选。
unsafe fn draw_preview(pt: &Painter, st: &WindowState, row: &RowBox) {
    let pal = pt.pal;
    let stage = RECT {
        left: row.rect.left + 1,
        top: row.rect.top + 1,
        right: row.rect.right - 1,
        bottom: row.rect.top + pt.p(180.0),
    };
    unsafe {
        let saved_stage = pt.clip_card(&stage, pt.p(9.0));
        let from = Rgb(222, 232, 246);
        let to = Rgb(233, 224, 245);
        let h = (stage.bottom - stage.top).max(1);
        for i in 0..h {
            let t = i as f32 / h as f32;
            pt.fill(
                &RECT {
                    left: stage.left,
                    top: stage.top + i,
                    right: stage.right,
                    bottom: stage.top + i + 1,
                },
                from.mix(to, t),
            );
        }
        // 细网格，模拟桌面背景
        let mut y = stage.top + pt.p(26.0);
        while y < stage.bottom {
            pt.fill(
                &RECT {
                    left: stage.left,
                    top: y,
                    right: stage.right,
                    bottom: y + 1,
                },
                Rgb(150, 150, 170).mix(from, 0.86),
            );
            y += pt.p(26.0);
        }
        let mut x = stage.left + pt.p(18.0);
        while x < stage.right {
            let stripe = RECT {
                left: x,
                top: stage.top,
                right: (x + pt.p(10.0)).min(stage.right),
                bottom: stage.bottom,
            };
            pt.fill(&stripe, Rgb(132, 161, 195).mix(from, 0.55));
            x += pt.p(44.0);
        }

        let a = &st.settings.appearance;
        // 用设置窗当前生效的深浅色，而不是系统那一侧的：手动指定主题时预览
        // 必须跟着变，否则深色界面里嵌一条白候选条。
        let dark = st.dark;
        let theme = a.theme(dark);
        let bg = a.background(dark);
        let solid_bg =
            crate::candidate_window::blend_over(bg, if theme.is_dark() { 18 } else { 246 });
        // 与真实候选窗同一套可读性校正：自定义底色或非默认主题色下文字同样清晰
        let fg = crate::palette::candidate(a, dark, solid_bg);
        let hint = crate::palette::hint(fg, solid_bg, 0.35);
        let hint_c = Rgb(hint.r, hint.g, hint.b);

        let size = (a.font_size.clamp(10.0, 48.0) * st.scale).round() as i32;
        let fam = crate::fonts::family(a.candidate_family());
        let font = crate::fonts::create(size, &fam);
        let small = crate::fonts::create((size as f32 * 0.74).round().max(9.0) as i32, &fam);

        // 与真实候选窗一致：单个候选按 "编号.文字" 测量，高亮只改文字色。
        let words = ["中国", "中过", "种", "重", "众", "钟", "Zhong"];
        let pad = (size / 3).max(5);
        let gap = pad;
        let slots: Vec<i32> = words
            .iter()
            .enumerate()
            .map(|(i, w)| pt.text_width(&format!("{}.{}", i + 1, w), font) + gap)
            .collect();
        let page_text = "1/3";
        let page_w = pt.text_width(page_text, small);
        let max_w = (stage.right - stage.left - pt.p(48.0)).max(1);
        let fixed_w = pad * 3 + page_w;
        let visible = slots
            .iter()
            .scan(fixed_w, |used, width| {
                *used += *width;
                Some(*used <= max_w)
            })
            .take_while(|fits| *fits)
            .count();
        let total = fixed_w + slots.iter().take(visible).sum::<i32>();
        let bar_h = pt.line_height(font).max(size) + pad * 2;
        let bar_w = total.min(max_w);
        let bar = RECT {
            left: stage.left + (stage.right - stage.left - bar_w) / 2,
            top: (stage.top + stage.bottom - bar_h) / 2,
            right: stage.left + (stage.right - stage.left + bar_w) / 2,
            bottom: (stage.top + stage.bottom + bar_h) / 2,
        };
        let radius = (a.corner_radius * st.scale).round() as i32;
        // 预览使用与真实候选窗相同的像素处理；背景用有纹理的示意图，
        // 这样切换类型或拖动折射/模糊滑块可以直接看出变化。
        draw_preview_material(pt, &stage, &bar, radius.max(1), a, bg);

        let saved = pt.clip_card(&bar, radius.max(1));
        let mut x = bar.left + pad;
        for (i, word) in words.iter().take(visible).enumerate() {
            let accent = crate::palette::accent(a.accent_color(dark), solid_bg);
            let color = crate::palette::candidate_item(
                fg,
                accent,
                st.settings.engine.arrows_select_candidate,
                1,
                i,
            );
            pt.text(
                &format!("{}.{}", i + 1, word),
                x,
                bar.top + pad,
                font,
                Rgb(color.r, color.g, color.b),
            );
            x += slots[i];
        }
        pt.text(
            page_text,
            bar.right - pad - page_w,
            bar.top + pad,
            small,
            hint_c,
        );
        let _ = RestoreDC(pt.hdc, saved);
        let _ = RestoreDC(pt.hdc, saved_stage);

        pt.text(
            "候选窗实时预览",
            stage.left + pt.p(14.0),
            stage.bottom - pt.p(20.0),
            pt.f.small,
            Rgb(70, 70, 80),
        );
        let mode = match a.effective_mode(true) {
            srf_config::BackdropMode::Solid => "纯色",
            srf_config::BackdropMode::Acrylic => "亚克力",
            srf_config::BackdropMode::Refraction => "液态玻璃",
            _ => "常规模糊",
        };
        let meta = format!(
            "{} · 不透明度 {:.0}%　·　圆角 {:.0} px　·　{:.0} px {}",
            mode,
            a.opacity * 100.0,
            a.corner_radius,
            a.font_size,
            a.candidate_family()
        );
        let tw = pt.text_width(&meta, pt.f.small);
        pt.text(
            &meta,
            (row.rect.left + row.rect.right - tw) / 2,
            stage.bottom + pt.p(14.0),
            pt.f.small,
            pal.txt3,
        );

        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(small.0));
    }
}

unsafe fn draw_preview_material(
    pt: &Painter,
    stage: &RECT,
    bar: &RECT,
    radius: i32,
    appearance: &srf_config::Appearance,
    bg: srf_config::Color,
) {
    use srf_config::BackdropMode;
    let (w, h) = (bar.right - bar.left, bar.bottom - bar.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let hdc = pt.hdc;
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0 as u32,
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let Ok(bmp) =
        (unsafe { CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        return;
    };
    let mem = unsafe { CreateCompatibleDC(Some(hdc)) };
    let old = unsafe { SelectObject(mem, HGDIOBJ(bmp.0)) };
    if !bits.is_null() {
        let px = unsafe { std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize) };
        for y in 0..h as usize {
            for x in 0..w as usize {
                let sx = bar.left + x as i32 - stage.left;
                let sy = bar.top + y as i32 - stage.top;
                let t = sy as f32 / (stage.bottom - stage.top).max(1) as f32;
                let from = Rgb(222, 232, 246);
                let color = if (sx - pt.p(18.0)).rem_euclid(pt.p(44.0).max(1)) < pt.p(10.0) {
                    Rgb(132, 161, 195).mix(from, 0.55)
                } else if sy >= pt.p(26.0) && (sy - pt.p(26.0)).rem_euclid(pt.p(26.0).max(1)) == 0 {
                    Rgb(150, 150, 170).mix(from, 0.86)
                } else {
                    from.mix(Rgb(233, 224, 245), t)
                };
                px[y * w as usize + x] = 0xFF00_0000
                    | (u32::from(color.0) << 16)
                    | (u32::from(color.1) << 8)
                    | u32::from(color.2);
            }
        }
        let mut tint = bg;
        let mode = appearance.effective_mode(true);
        tint.a = if mode == BackdropMode::Refraction {
            (bg.a * 0.28).clamp(0.0, 0.35)
        } else {
            (bg.a * 0.7).clamp(0.0, 0.75)
        };
        crate::backdrop::process_pixels(
            px,
            w as usize,
            h as usize,
            (appearance.blur_radius * pt.scale).round() as i32,
            tint,
            mode,
            (
                (appearance.glass_blur_radius * pt.scale).round() as i32,
                (appearance.glass_refraction * pt.scale).round() as i32,
                appearance.glass_highlight.round() as i32,
            ),
        );
        let solid =
            crate::candidate_window::blend_over(bg, if bg.luminance() < 0.5 { 18 } else { 246 });
        if mode == BackdropMode::Solid {
            px.fill(
                0xFF000000
                    | (u32::from(solid.r) << 16)
                    | (u32::from(solid.g) << 8)
                    | u32::from(solid.b),
            );
        }
        crate::backdrop::round_pixels(
            px,
            w,
            h,
            radius,
            appearance
                .border
                .then(|| crate::palette::window_border(solid)),
        );
        unsafe {
            use windows::Win32::Graphics::Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, GdiAlphaBlend,
            };
            let _ = GdiAlphaBlend(
                hdc,
                bar.left,
                bar.top,
                w,
                h,
                mem,
                0,
                0,
                w,
                h,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            );
        }
    }
    unsafe {
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
    }
}

/// 用一个字族名建出展示字体。列表里每一项都用它自己的字形画。
///
/// 调用方负责 `DeleteObject`：这里不能缓存，字体名是运行时才定的（用户随时装新字体）。
unsafe fn family_font(pt: &Painter, family: &str) -> HFONT {
    unsafe { family_font_sized(pt, family, 13.0) }
}

/// 同上，但能指定字号。样张字要比族名大一号，才看得出笔锋与中宫。
unsafe fn family_font_sized(pt: &Painter, family: &str, size_px: f32) -> HFONT {
    let fam = crate::fonts::family(family);
    let size = (size_px * pt.scale).round().max(8.0) as i32;
    crate::fonts::create_weighted(size, &fam, crate::fonts::NORMAL)
}

unsafe fn draw_select_panel(pt: &Painter, st: &WindowState, l: &Layout) {
    let Some(panel) = &l.select else {
        return;
    };
    let pal = pt.pal;
    let Some(row) = spec::row_of(&st.settings, &st.runtime, panel.id) else {
        return;
    };
    let Kind::Select(options) = &row.kind else {
        return;
    };
    let current = match spec::get(&st.settings, panel.id) {
        Value::Index(i) => i,
        _ => 0,
    };
    let is_font = panel.id == Id::FontFamily;

    unsafe {
        // 一层偏移的深色圆角当阴影用：真阴影要带 alpha 的位图，这里不值当。
        pt.round(
            &RECT {
                left: panel.rect.left + pt.p(2.0),
                top: panel.rect.top + pt.p(4.0),
                right: panel.rect.right + pt.p(2.0),
                bottom: panel.rect.bottom + pt.p(5.0),
            },
            pt.p(10.0),
            pal.ctl_border_bottom.mix(pal.card, 0.55),
        );
        pt.panel(&panel.rect, pt.p(9.0), pal.card, pal.ctl_border_bottom);

        let saved = SaveDC(pt.hdc);
        let _ = IntersectClipRect(
            pt.hdc,
            panel.rect.left + 1,
            panel.rect.top + 1,
            panel.rect.right - 1,
            panel.rect.bottom - 1,
        );
        for (index, r) in &panel.items {
            let label = options.get(*index).map(|s| s.as_str()).unwrap_or("");
            let selected = *index == current;
            let hovered = st.hover == Some(Hit::SelectItem(panel.id, *index));
            if selected {
                pt.round(
                    &RECT {
                        left: r.left + pt.p(4.0),
                        top: r.top + pt.p(1.0),
                        right: r.right - pt.p(4.0),
                        bottom: r.bottom - pt.p(1.0),
                    },
                    pt.p(5.0),
                    pal.accent_soft,
                );
            } else if hovered {
                pt.round(
                    &RECT {
                        left: r.left + pt.p(4.0),
                        top: r.top + pt.p(1.0),
                        right: r.right - pt.p(4.0),
                        bottom: r.bottom - pt.p(1.0),
                    },
                    pt.p(5.0),
                    pal.hover,
                );
            }
            let own = is_font.then(|| family_font(pt, label));
            let font = own.unwrap_or(pt.f.value);
            let ink = if selected { pal.accent } else { pal.txt1 };
            // 中文样张：族名是拉丁字母，微软雅黑和宋体在拉丁字形上几乎没差，
            // 一行「永」才看得出笔锋。右侧给对勾留位，样张放在它左边；
            // 名字放得下才画样张，否则宁可只显示完整的名字。
            let mut name_right = r.right;
            if is_font {
                let sample = "永";
                let sample_font = family_font_sized(pt, label, 17.0);
                let sample_w = pt.text_width(sample, sample_font);
                let name_w = pt.text_width(label, font);
                let left_pad = pt.p(14.0);
                let right_pad = pt.p(30.0);
                let gap = pt.p(14.0);
                if (r.right - r.left) - left_pad - right_pad - gap >= name_w + sample_w {
                    name_right = r.right - right_pad - sample_w - gap;
                    let sx = r.right - right_pad - sample_w;
                    pt.text(
                        sample,
                        sx,
                        (r.top + r.bottom) / 2 - pt.line_height(sample_font) / 2,
                        sample_font,
                        if selected { pal.accent } else { pal.txt2 },
                    );
                }
                let _ = DeleteObject(HGDIOBJ(sample_font.0));
            }
            let name_rect = RECT {
                right: name_right,
                ..*r
            };
            pt.text_in(label, &name_rect, font, ink, pt.p(14.0), Align::Left);
            if let Some(font) = own {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            if selected {
                // 右侧一个对勾，扫一眼就知道当前选的是哪个
                let cx = r.right - pt.p(14.0);
                let cy = (r.top + r.bottom) / 2;
                pt.line(
                    cx - pt.p(4.0),
                    cy,
                    cx - pt.p(1.0),
                    cy + pt.p(3.0),
                    pal.accent,
                    pt.p(1.6),
                );
                pt.line(
                    cx - pt.p(1.0),
                    cy + pt.p(3.0),
                    cx + pt.p(4.0),
                    cy - pt.p(3.0),
                    pal.accent,
                    pt.p(1.6),
                );
            }
        }
        let _ = RestoreDC(pt.hdc, saved);

        // 列表滚动条：只在真的需要滚的时候出现
        if panel.max_scroll > 0 {
            let track_h = panel.rect.bottom - panel.rect.top - pt.p(12.0);
            let visible = panel.items.len() as i32;
            let total = visible.max(1) + panel.max_scroll / pt.p(SELECT_ITEM_H);
            let thumb_h = (track_h * visible / total.max(1)).max(pt.p(24.0));
            let travel = (track_h - thumb_h).max(1);
            let offset = (st.select.as_ref().map(|s| s.scroll).unwrap_or(0) as f32
                / panel.max_scroll as f32
                * travel as f32) as i32;
            pt.round(
                &RECT {
                    left: panel.rect.right - pt.p(6.0),
                    top: panel.rect.top + pt.p(6.0) + offset,
                    right: panel.rect.right - pt.p(3.0),
                    bottom: panel.rect.top + pt.p(6.0) + offset + thumb_h,
                },
                pt.p(1.5),
                pal.switch_off,
            );
        }
    }
}

unsafe fn draw_footer(pt: &Painter, st: &WindowState, l: &Layout) {
    let pal = pt.pal;
    let footer = RECT {
        left: 0,
        top: l.content.bottom,
        right: l.content.right,
        bottom: l.content.bottom + pt.p(FOOTER_H),
    };
    unsafe {
        pt.fill(&footer, pal.window);
        pt.line(0, footer.top, footer.right, footer.top, pal.line, 1);
        let cy = (footer.top + footer.bottom) / 2;
        let dirty = spec::dirty_count(&st.settings, &st.saved);
        if dirty > 0 {
            pt.circle(pt.p(26.0), cy, pt.p(3.0), pal.accent);
            pt.text(
                &format!("{dirty} 项更改未保存"),
                pt.p(36.0),
                cy - pt.line_height(pt.f.desc) / 2,
                pt.f.desc,
                pal.txt2,
            );
        } else {
            pt.text(
                "所有更改都已保存",
                pt.p(22.0),
                cy - pt.line_height(pt.f.desc) / 2,
                pt.f.desc,
                pal.txt3,
            );
        }

        for (hit, label) in [
            (
                Hit::Save,
                if dirty > 0 {
                    "保存并生效"
                } else {
                    "已保存"
                },
            ),
            (Hit::Cancel, "取消"),
            (Hit::ResetAll, "恢复默认"),
        ] {
            let Some(rect) = l.part(hit) else {
                continue;
            };
            let hovered = st.hover == Some(hit);
            if hit == Hit::Save {
                pt.round(
                    &rect,
                    pt.p(6.0),
                    if hovered {
                        pal.accent_hover
                    } else {
                        pal.accent
                    },
                );
                pt.text_in(
                    label,
                    &rect,
                    pt.f.button,
                    Rgb(255, 255, 255),
                    0,
                    Align::Center,
                );
            } else {
                pt.panel(
                    &rect,
                    pt.p(6.0),
                    if hovered { pal.hover } else { pal.ctl },
                    pal.ctl_border,
                );
                pt.text_in(label, &rect, pt.f.button, pal.txt1, 0, Align::Center);
            }
        }
    }
}

unsafe fn draw_toast(pt: &Painter, st: &WindowState, l: &Layout) {
    // 后台任务进行中一直显示最新进度；有短暂提示（比如「请等它完成」）时
    // 先把提示显示完，计时器清掉后再回到进度文字。
    let text = if let Some((text, _)) = &st.toast {
        text.as_str()
    } else if let Some(job) = &st.job {
        job.status.as_str()
    } else {
        return;
    };
    let tw = unsafe { pt.text_width(text, pt.f.body) };
    let w = tw + pt.p(36.0);
    let h = pt.p(40.0);
    let cx = (l.content.left + l.content.right) / 2;
    let y = l.content.bottom - h - pt.p(22.0);
    let r = RECT {
        left: cx - w / 2,
        top: y,
        right: cx + w / 2,
        bottom: y + h,
    };
    let (bg, fg) = if st.dark {
        (Rgb(238, 238, 240), Rgb(26, 26, 26))
    } else {
        (Rgb(40, 40, 44), Rgb(245, 245, 247))
    };
    unsafe {
        pt.round(&r, pt.p(8.0), bg);
        pt.text_in(text, &r, pt.f.body, fg, 0, Align::Center);
    }
}

/// 滚动条：直接画在内容区右缘，不做 hover 变色。
unsafe fn draw_scrollbar(pt: &Painter, l: &Layout) {
    if l.max_scroll <= 0 {
        return;
    }
    let pal = pt.pal;
    unsafe {
        pt.round(&l.scrollbar, pt.p(3.0), pal.canvas);
        pt.round(&l.scroll_thumb, pt.p(3.0), pal.txt3.mix(pal.canvas, 0.45));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_downsample_preserves_rows_colors_and_edge_coverage() {
        // 两行目标像素，防止原地缩采样覆盖尚未读取的源像素或弄错 DIB stride。
        let mut pixels = vec![0; 6 * 6];
        for y in 0..6 {
            for x in 0..6 {
                pixels[y * 6 + x] = match (y / 3, x / 3) {
                    (0, 0) => 0xFF123456,
                    (0, 1) => {
                        if x == 3 {
                            0xFFFFFFFF
                        } else {
                            0
                        }
                    }
                    (1, 0) => 0xFFABCDEF,
                    _ => 0xFFFFFFFF,
                };
            }
        }
        downsample_settings(&mut pixels, 2, 2, 3);
        assert_eq!(pixels[0], 0xFF123456);
        assert_eq!(pixels[1], 0xFF555555);
        assert_eq!(pixels[6], 0xFFABCDEF);
        assert_eq!(pixels[7], 0xFFFFFFFF);
    }

    #[test]
    fn px_rounds_to_physical_pixels() {
        assert_eq!(px(10.0, 1.0), 10);
        assert_eq!(px(10.0, 1.75), 18);
        assert_eq!(px(6.0, 1.75), 11);
    }

    #[test]
    fn contains_is_half_open() {
        let r = RECT {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        assert!(contains(&r, POINT { x: 0, y: 0 }));
        assert!(!contains(&r, POINT { x: 10, y: 0 }));
        assert!(!contains(&r, POINT { x: 5, y: 10 }));
    }

    #[test]
    fn ctl_right_leaves_room_for_revert() {
        let p = |v: f32| px(v, 1.0);
        let right = ctl_right(100, 800, &p);
        assert_eq!(right, 100 + 800 - 18 - 34);
    }

    fn state(scale: f32) -> WindowState {
        let settings = srf_config::Settings::default();
        let fonts = super::super::theme::Fonts::new(scale, &settings.appearance.ui_family);
        let ui_family = settings.appearance.ui_family.clone();
        WindowState {
            hwnd: windows::Win32::Foundation::HWND::default(),
            scale,
            fonts: Some(fonts),
            saved: settings.clone(),
            settings,
            path: std::path::PathBuf::new(),
            runtime: super::super::spec::Runtime::default(),
            pane: 0,
            query: String::new(),
            search_focus: false,
            scroll: 0,
            lib_scroll: 0,
            lib_drag: false,
            dark: false,
            hover: None,
            recording: None,
            toast: None,
            job: None,
            cursor_row: std::sync::atomic::AtomicI32::new(i32::MIN),
            dragging: None,
            select: None,
            chip_edit: None,
            text_edit: None,
            draft: None,
            ui_family,
            dash_tab: 0,
            input: None,
            color_text: None,
        }
    }

    #[test]
    fn color_edit_tracks_format_invalid_input_reset_and_theme() {
        use super::super::TextField;
        use super::super::text_input::{self, Target};
        let mut st = state(1.0);
        let target = Target::Field(TextField::Id(Id::CandidateColor));
        for (raw, format) in [
            ("FF8000", "HEX"),
            ("#FF8000", "HEX"),
            ("rgb(255, 128, 0)", "RGB"),
            ("hsl(30, 100%, 50%)", "HSL"),
        ] {
            text_input::apply(&mut st, target, raw.into());
            assert_eq!(text_input::color_format(raw), format);
            assert_eq!(
                st.settings.appearance.candidate_color,
                Some(srf_config::Color::rgb(255, 128, 0))
            );
        }
        let previous = st.settings.appearance.candidate_color;
        text_input::apply(&mut st, target, "#F".into());
        assert_eq!(st.settings.appearance.candidate_color, previous);
        assert_eq!(text_input::color_value(&st), "#F");
        super::super::run_action(&mut st, Action::ResetCandidateColor);
        assert!(st.settings.appearance.candidate_color.is_none());
        assert_eq!(text_input::color_value(&st), "");
    }

    #[test]
    fn native_input_supports_unicode_selection_replacement_and_undo() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::Controls::EM_SETSEL;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut st = state(1.0);
        st.search_focus = true;
        st.query = "测试ABC".into();
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                1120,
                768,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            st.hwnd = parent;
            SetWindowLongPtrW(parent, GWLP_USERDATA, &mut st as *mut WindowState as isize);
            super::super::text_input::sync(&mut st);
            let input = st.input.as_ref().unwrap().hwnd;
            SendMessageW(input, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(input, WM_CHAR, Some(WPARAM('新' as usize)), Some(LPARAM(0)));
            let mut text = [0u16; 64];
            let n = GetWindowTextW(input, &mut text);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "新");
            SendMessageW(input, WM_UNDO, None, None);
            let n = GetWindowTextW(input, &mut text);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "测试ABC");
            drop(st.input.take());
            SetWindowLongPtrW(parent, GWLP_USERDATA, 0);
            DestroyWindow(parent).unwrap();
        }
    }

    #[test]
    fn opening_editor_preserves_scroll_and_color_layout_has_inline_input() {
        let mut st = state(1.0);
        st.scroll = 240;
        super::super::open_draft(&mut st, spec::Draft::Color("#FF8000".into()));
        assert_eq!(st.scroll, 240);
        st.draft = None;
        st.scroll = 0;
        st.pane = 1;
        let layout = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let input = layout.part(Hit::Text(Id::CandidateColor)).unwrap();
        let reset = layout
            .part(Hit::Action(Action::ResetCandidateColor))
            .unwrap();
        assert!(input.right < reset.left);
        assert_eq!(input.top, reset.top);
        assert!(input.right - input.left >= 200);
        assert_eq!(
            layout
                .parts
                .iter()
                .filter(|(hit, _)| matches!(hit, Hit::Swatch(Id::Accent, _)))
                .count(),
            6
        );
    }

    #[test]
    fn offline_library_box_shows_five_and_a_half_rows_and_scrolls() {
        let mut st = state(1.0);
        st.pane = 3;
        st.runtime = spec::Runtime {
            libraries: (0..12)
                .map(|i| srf_engine::libraries::LibraryMeta {
                    id: format!("lib-{i}"),
                    name: format!("离线词库 {i}"),
                    kind: "text".into(),
                    entries: 10 + i,
                    enabled: true,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let bx = l.lib_box.as_ref().expect("超过 10 本离线词库应生成小框");
        assert_eq!(bx.row_h, 64);
        let viewport_h = (64.0 * LIB_BOX_VISIBLE_ROWS) as i32;
        assert_eq!(bx.rect.bottom - bx.rect.top, viewport_h);
        assert_eq!(bx.max_scroll, 12 * 64 - viewport_h);
        assert!(bx.scrollbar.bottom > bx.scrollbar.top);
        let block = l
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::LibraryBox(inner) => Some(inner),
                _ => None,
            })
            .expect("应有离线词库小框块");
        assert_eq!(block.rows.len(), 6, "一屏 5 行完整 + 1 行半截");
        assert_eq!(block.rows[0].row.title, "离线词库 0");
        assert_eq!(block.rows[5].rect.bottom, bx.rect.top + viewport_h + 32);

        // 滚到底：最后一行完整露出，最前面的行被裁掉
        st.lib_scroll = l.lib_box.as_ref().unwrap().max_scroll;
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let block = l
            .blocks
            .iter()
            .find_map(|b| match b {
                Block::LibraryBox(inner) => Some(inner),
                _ => None,
            })
            .unwrap();
        assert_eq!(block.rows.first().unwrap().row.title, "离线词库 6");
        assert_eq!(block.rows.last().unwrap().row.title, "离线词库 11");
        // 命中区按视口裁剪：半截行里露出视口外的部分点不到
        let toggles: Vec<&RECT> = l
            .parts
            .iter()
            .filter(|(h, _)| matches!(h, Hit::LibToggle(_)))
            .map(|(_, r)| r)
            .collect();
        assert_eq!(toggles.len(), 6);
        for r in toggles {
            assert!(r.top >= block.viewport.top && r.bottom <= block.viewport.bottom);
        }
    }

    fn canvas(w: f32, h: f32, scale: f32) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: px(w, scale),
            bottom: px(h, scale),
        }
    }

    #[test]
    fn rows_are_contiguous_inside_a_card() {
        let st = state(1.75);
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.75));
        assert!(l.rows.len() > 5, "第一页该有若干行");
        for pair in l.rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert_eq!(a.left, b.left);
            assert_eq!(a.right, b.right, "同一张卡片的行宽必须一致");
            assert!(
                a.bottom == b.top || a.bottom < b.top,
                "行之间不能重叠：{a:?} {b:?}"
            );
        }
        assert!(l.max_scroll > 0, "第一页在 768 高度里放不下，应该能滚");
    }

    #[test]
    fn chrome_hits_map_to_the_right_target() {
        let st = state(1.75);
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.75));
        let center = |r: RECT| POINT {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        };
        assert_eq!(l.search, l.part(Hit::Search).unwrap(), "搜索框矩形应可查回");
        assert_eq!(l.hit(center(l.search)), Some(Hit::Search));
        assert_eq!(l.hit(center(l.part(Hit::Save).unwrap())), Some(Hit::Save));
        assert_eq!(l.hit(center(l.part(Hit::Close).unwrap())), Some(Hit::Close));
        assert_eq!(
            l.hit(center(l.part(Hit::Nav(3)).unwrap())),
            Some(Hit::Nav(3))
        );
    }

    #[test]
    fn hitting_a_row_reports_its_top() {
        let st = state(1.0);
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let row = l.rows[0];
        let pt = POINT {
            x: row.left + 10,
            y: row.top + 4,
        };
        assert_eq!(l.row_top_at(pt), Some(row.top));
        assert_eq!(l.row_top_at(POINT { x: 5, y: 5 }), None);
    }

    #[test]
    fn search_shrinks_the_list_to_matches() {
        let mut st = state(1.0);
        let all = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let total = all.rows.len();

        st.query = "圆角".to_string();
        let found = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        assert!(found.rows.len() >= 1, "「圆角」至少命中一项");
        assert!(found.rows.len() < total, "搜索结果应比整页少");

        st.query = "zzz-没有这个设置".to_string();
        let empty = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        assert!(empty.rows.is_empty());
        assert!(
            empty
                .blocks
                .iter()
                .any(|b| matches!(b, Block::Empty { .. })),
            "无结果时应该画空状态"
        );
    }

    #[test]
    fn every_pane_has_a_scrollable_canvas() {
        let mut st = state(1.0);
        for pane in 0..NAV_TITLES.len() {
            st.pane = pane;
            let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
            assert!(!l.rows.is_empty(), "第 {} 页没有任何行", pane + 1);
            assert!(l.max_scroll >= 0);
        }
    }

    #[test]
    fn font_dropdown_lists_every_installed_family() {
        let mut st = state(1.0);
        st.pane = 1; // 「候选窗外观」页才有字体那个下拉
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let anchor = l
            .part(Hit::Select(Id::FontFamily))
            .expect("字体下拉应可命中");
        st.select = Some(SelectState {
            id: Id::FontFamily,
            anchor,
            scroll: 0,
        });
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        let panel = l.select.as_ref().expect("展开后应有浮层几何");
        assert!(
            panel.items.len() > 3,
            "系统里中文字体不止三个，实际 {} 个可见",
            panel.items.len()
        );
        // 每一项都要能被点中，且点它回报的是它自己的下标
        for (index, rect) in &panel.items {
            let center = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
            assert_eq!(
                l.hit(center),
                Some(Hit::SelectItem(Id::FontFamily, *index)),
                "第 {index} 项的命中区没对上"
            );
        }
        // 浮层不能跑到窗口外面去
        assert!(panel.rect.left >= 0 && panel.rect.right <= 1120);
        assert!(panel.rect.bottom <= 768, "浮层底边超出客户区");
        // 定宽：不随字体名长短伸缩
        assert_eq!(
            panel.rect.right - panel.rect.left,
            320,
            "下拉浮层应固定 320 逻辑像素宽"
        );
    }

    #[test]
    fn ui_family_row_exists_and_is_its_own_field() {
        let mut st = state(1.0);
        st.pane = 1;
        let l = Layout::build_for(&st, canvas(1120.0, 768.0, 1.0));
        assert!(
            l.part(Hit::Select(Id::UiFamily)).is_some(),
            "「全局字体」应该是一个可点的下拉"
        );
        // 两个下拉各写各的字段，互不覆盖
        let mut s = srf_config::Settings::default();
        let ui = spec::ui_font_options(&s);
        let pick = ui.iter().position(|o| o == "宋体").unwrap_or(1);
        spec::set(&mut s, Id::UiFamily, spec::Value::Index(pick));
        assert_eq!(s.appearance.ui_family, ui[pick]);
        assert!(
            s.appearance.font_family.is_empty(),
            "改全局字体不该顺手改掉候选字体的「跟随全局」状态"
        );

        let cand = spec::candidate_font_options(&s);
        let pick2 = cand.iter().position(|o| o == "楷体").unwrap_or(2);
        spec::set(&mut s, Id::FontFamily, spec::Value::Index(pick2));
        assert_eq!(s.appearance.font_family, cand[pick2]);
        assert_eq!(
            s.appearance.ui_family, ui[pick],
            "改候选字体不该顺手改掉全局字体"
        );

        // 选回首项 = 又回去跟随全局字体
        spec::set(&mut s, Id::FontFamily, spec::Value::Index(0));
        assert!(s.appearance.font_family.is_empty());
        assert_eq!(
            s.appearance.candidate_family(),
            ui[pick],
            "候选字体跟随全局时，实际用的就是全局字体"
        );
    }

    #[test]
    fn font_list_comes_from_the_system_not_a_hardcoded_set() {
        let s = srf_config::Settings::default();
        let opts = spec::ui_font_options(&s);
        assert!(opts.len() > 5, "应列出系统全部字体，实际 {}", opts.len());
        let want = srf_config::default_ui_family();
        assert!(opts.iter().any(|o| *o == want), "默认全局字体必须在列表里");
        assert!(
            !opts.iter().any(|o| o.starts_with('@')),
            "竖排变体不该出现在列表里"
        );

        // 候选字体下拉比全局字体多一项「跟随全局字体」
        let cand = spec::candidate_font_options(&s);
        assert_eq!(cand[0], spec::FOLLOW_GLOBAL);
        assert_eq!(cand.len(), opts.len() + 1);

        // 配置里那个名字即使系统已卸载，也要留在列表里，否则保存会把它覆盖
        let mut s = s;
        s.appearance.font_family = "已卸掉的字体".into();
        assert_eq!(spec::candidate_font_options(&s)[1], "已卸掉的字体");
    }
}
