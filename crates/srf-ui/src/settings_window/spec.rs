//! 设置窗的「内容」：有哪些页、每页有哪些组、每行是什么控件、值怎么读写配置。
//!
//! 界面本身完全由 `paint.rs` 画，但「画什么」和「配置字段叫什么名字」是两件事，
//! 分在这里。好处是加一项设置只需要往 `panes()` 里加一行，布局与命中测试不用动；
//! 自检也能在不建窗口的情况下验证「读出来 → 改 → 写回去」这条链路。

use std::path::PathBuf;

use srf_config::{AdvancedEffect, BackdropMode, CloudProvider, Hotkey, Settings};

use crate::settings_window::theme::{ACCENT_SWATCHES, Rgb};

pub const GITHUB_URL: &str = "https://github.com/daliangzai/DLZ-SRF";

/// 界面上可交互的每一个字段。`Id` 是配置字段的界面别名，也是自动化接口的键。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Id {
    PageSize,
    IdleExit,
    MixedEn,
    FullWidth,
    Punct,
    Fuzzy,
    Correction,
    Learning,
    AutoPhrase,
    TimeAware,
    AppAware,
    Grammar,
    FollowTheme,
    ManualTheme,
    Accent,
    Backdrop,
    AdvancedEffect,
    Opacity,
    BlurRadius,
    GlassBlur,
    GlassRefraction,
    GlassHighlight,
    Corner,
    Border,
    Separator,
    FontFamily,
    UiFamily,
    FontSize,
    Horizontal,
    PageHint,
    Split,
    CellSubscribe,
    CellDownload,
    CellActivate,
    CloudProvider,
    CloudPinyin,
    CloudNextWord,
    CloudTimeout,
    PasteEnabled,
    PasteKey,
    HotkeyToggleLanguage,
    HotkeyShiftLanguage,
    HotkeyToggleWidth,
    HotkeyPagePrev,
    HotkeyPageNext,
    HotkeyDigitPick,
    HotkeyCommitFirst,
    HotkeyCommitRaw,
    HotkeyCancelComposition,
    HalfWidthDigits,
    Autostart,
    TrayIcon,
    LogLevel,
    Stats,
    SyncSogou,
    SyncEnabled,
    SyncProvider,
    SyncApiBase,
    SyncRepo,
    SyncBranch,
    SyncAuto,
    SyncToken,
    SyncDevice,
    EnableRadical,
    EnableDatePlugin,
    EnablePhrases,
    EnableEnDict,
    CandidateColor,
}

impl Id {
    pub const ALL: [Id; 68] = [
        Id::PageSize,
        Id::IdleExit,
        Id::MixedEn,
        Id::FullWidth,
        Id::Punct,
        Id::Fuzzy,
        Id::Correction,
        Id::Learning,
        Id::AutoPhrase,
        Id::TimeAware,
        Id::AppAware,
        Id::Grammar,
        Id::FollowTheme,
        Id::ManualTheme,
        Id::Accent,
        Id::Backdrop,
        Id::AdvancedEffect,
        Id::Opacity,
        Id::BlurRadius,
        Id::GlassBlur,
        Id::GlassRefraction,
        Id::GlassHighlight,
        Id::Corner,
        Id::Border,
        Id::Separator,
        Id::FontFamily,
        Id::UiFamily,
        Id::FontSize,
        Id::Horizontal,
        Id::PageHint,
        Id::Split,
        Id::CellSubscribe,
        Id::CellDownload,
        Id::CellActivate,
        Id::CloudProvider,
        Id::CloudPinyin,
        Id::CloudNextWord,
        Id::CloudTimeout,
        Id::PasteEnabled,
        Id::PasteKey,
        Id::HotkeyToggleLanguage,
        Id::HotkeyShiftLanguage,
        Id::HotkeyToggleWidth,
        Id::HotkeyPagePrev,
        Id::HotkeyPageNext,
        Id::HotkeyDigitPick,
        Id::HotkeyCommitFirst,
        Id::HotkeyCommitRaw,
        Id::HotkeyCancelComposition,
        Id::HalfWidthDigits,
        Id::Autostart,
        Id::TrayIcon,
        Id::LogLevel,
        Id::Stats,
        Id::SyncSogou,
        Id::SyncEnabled,
        Id::SyncProvider,
        Id::SyncApiBase,
        Id::SyncRepo,
        Id::SyncBranch,
        Id::SyncAuto,
        Id::SyncToken,
        Id::SyncDevice,
        Id::EnableRadical,
        Id::EnableDatePlugin,
        Id::EnablePhrases,
        Id::EnableEnDict,
        Id::CandidateColor,
    ];
}

impl Id {
    /// 自动化接口用：把 `wparam` 还原成字段。越界返回 `None`。
    pub fn from_usize(v: usize) -> Option<Id> {
        Id::ALL.get(v).copied()
    }

    pub fn index(self) -> usize {
        Id::ALL.iter().position(|id| *id == self).unwrap_or(0)
    }
}

/// 一行的值。类型跟着控件走，`get` / `set` 负责和配置结构互转。
#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Index(usize),
    Text(String),
    List(Vec<String>),
    Hotkey(Hotkey),
    None,
}

/// 草稿编辑器里的字段。草稿不直接写配置，点「保存」才落盘。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DraftField {
    PluginName,
    PluginTriggers,
    PluginTemplate,
    PluginVars,
    PhraseText,
    PhraseCode,
    PhraseWeight,
    Color,
}

impl DraftField {
    /// 文本框长度上限（按字符数）。
    pub fn limit(self) -> usize {
        match self {
            DraftField::PluginName => 40,
            DraftField::PluginTriggers => 120,
            DraftField::PluginTemplate => 300,
            DraftField::PluginVars => 600,
            DraftField::PhraseText => 120,
            DraftField::PhraseCode => 80,
            DraftField::PhraseWeight => 12,
            DraftField::Color => 120,
        }
    }

    /// 只收 ASCII 的字段（编码、权重）。
    pub fn ascii_only(self) -> bool {
        matches!(self, DraftField::PhraseCode | DraftField::PhraseWeight)
    }
}

/// 正在编辑的一条日期 / 农历插件。
#[derive(Clone, Debug)]
pub struct PluginDraft {
    /// `None` = 新增，`Some(id)` = 修改已有插件。
    pub original_id: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub triggers: String,
    pub template: String,
    /// 自定义变量，`名=值` 用分号分隔。
    pub vars: String,
}

impl PluginDraft {
    pub fn from_plugin(p: &srf_engine::date::DatePlugin) -> Self {
        let vars: Vec<String> = p.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
        Self {
            original_id: Some(p.id.clone()),
            name: p.name.clone(),
            enabled: p.enabled,
            triggers: p.triggers.join(", "),
            template: p.template.clone(),
            vars: vars.join("; "),
        }
    }

    pub fn new_custom() -> Self {
        Self {
            original_id: None,
            name: "自定义插件".into(),
            enabled: true,
            triggers: "riqi, rq".into(),
            template: "{year}年{month}月{day}日".into(),
            vars: String::new(),
        }
    }

    pub fn split_triggers(&self) -> Vec<String> {
        let mut out = Vec::new();
        for part in self.triggers.split([',', '，', ' ', '\t', ';', '；']) {
            let t = part.trim().to_ascii_lowercase();
            if !t.is_empty() && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    pub fn parse_vars(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
        let mut out = std::collections::BTreeMap::new();
        for part in self.vars.split([';', '；', '\n']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = part.split_once('=') else {
                return Err(format!("自定义变量要写成 名=值：{part}"));
            };
            let k = k.trim();
            if k.is_empty() {
                return Err(format!("自定义变量名不能为空：{part}"));
            }
            out.insert(k.to_string(), v.trim().to_string());
        }
        Ok(out)
    }
}

/// 正在编辑的一条自定义短语。
#[derive(Clone, Debug)]
pub struct PhraseDraft {
    /// 修改已有短语时的旧「文本 + 编码」，新增时为 `None`。
    pub original: Option<(String, String)>,
    pub text: String,
    pub code: String,
    pub weight: String,
}

impl PhraseDraft {
    pub fn from_phrase(p: &srf_engine::phrase::Phrase) -> Self {
        Self {
            original: Some((p.text.clone(), p.code.clone())),
            text: p.text.clone(),
            code: p.code.clone(),
            weight: p.weight.to_string(),
        }
    }

    pub fn new_custom() -> Self {
        Self {
            original: None,
            text: String::new(),
            code: String::new(),
            weight: "1".into(),
        }
    }
}

/// 设置窗里的草稿编辑器内容。
#[derive(Clone, Debug)]
pub enum Draft {
    Color(String),
    Plugin(PluginDraft),
    Phrase(PhraseDraft),
}

impl Draft {
    pub fn value(&self, field: DraftField) -> String {
        match (self, field) {
            (Draft::Color(c), DraftField::Color) => c.clone(),
            (Draft::Plugin(p), DraftField::PluginName) => p.name.clone(),
            (Draft::Plugin(p), DraftField::PluginTriggers) => p.triggers.clone(),
            (Draft::Plugin(p), DraftField::PluginTemplate) => p.template.clone(),
            (Draft::Plugin(p), DraftField::PluginVars) => p.vars.clone(),
            (Draft::Phrase(p), DraftField::PhraseText) => p.text.clone(),
            (Draft::Phrase(p), DraftField::PhraseCode) => p.code.clone(),
            (Draft::Phrase(p), DraftField::PhraseWeight) => p.weight.clone(),
            _ => String::new(),
        }
    }

    pub fn set_value(&mut self, field: DraftField, value: String) {
        match (self, field) {
            (Draft::Color(c), DraftField::Color) => *c = value,
            (Draft::Plugin(p), DraftField::PluginName) => p.name = value,
            (Draft::Plugin(p), DraftField::PluginTriggers) => p.triggers = value,
            (Draft::Plugin(p), DraftField::PluginTemplate) => p.template = value,
            (Draft::Plugin(p), DraftField::PluginVars) => p.vars = value,
            (Draft::Phrase(p), DraftField::PhraseText) => p.text = value,
            (Draft::Phrase(p), DraftField::PhraseCode) => p.code = value,
            (Draft::Phrase(p), DraftField::PhraseWeight) => p.weight = value,
            _ => {}
        }
    }
}

/// 离线词库超过这个数量就收进带独立滚动条的小框（每屏 5.5 行）。
pub const OFFLINE_BOX_THRESHOLD: usize = 10;

/// 离线词库小框里的一本词库。
#[derive(Clone)]
pub struct LibraryItem {
    /// 在 `Runtime::libraries` 里的下标。
    pub index: usize,
    pub name: String,
    pub detail: String,
    pub enabled: bool,
    pub updatable: bool,
}

/// 控件。布局和绘制按这个分支走。
#[derive(Clone)]
pub enum Kind {
    Toggle,
    Seg(Vec<&'static str>),
    /// 主题色圆点。
    Swatches,
    Slider {
        min: i64,
        max: i64,
        step: i64,
        suffix: &'static str,
    },
    Spin {
        min: i64,
        max: i64,
        step: i64,
        suffix: &'static str,
    },
    Select(Vec<String>),
    Hotkey {
        global: bool,
    },
    Chips {
        items: Vec<String>,
        defaults: Vec<String>,
        reset: Action,
        /// 末尾再出一个「＋ 添加规则」，点开后原地输入 `a=b`。
        addable: bool,
    },
    Button {
        label: &'static str,
        action: Action,
    },
    /// 一排并排的动作按钮，从右向左排。
    Buttons {
        buttons: Vec<(&'static str, Action)>,
    },
    /// 导入词库列表里的一行：右侧是启用开关与（对 rime-ice 而言）更新、导出、删除按钮。
    Library {
        /// 在 `Runtime::libraries` 里的下标。
        index: usize,
        /// 是否支持手动更新（目前只有 rime-ice）。
        updatable: bool,
    },
    /// 离线词库小框：词库较多时收进一个固定高度、带独立滚动条的小框里，
    /// 每屏露出 5 行半，避免把整页越拉越长。
    LibraryBox {
        items: Vec<LibraryItem>,
    },
    Path {
        text: String,
        /// 右侧紧跟的动作按钮（「打开」「更改…」这类），从右向左排。没有就不画。
        buttons: Vec<(&'static str, Action)>,
    },
    Note {
        text: String,
    },
    /// 单行文本输入，定宽 320 逻辑像素；`secret` 为真时用圆点遮蔽内容。
    Text {
        placeholder: &'static str,
        secret: bool,
    },
    /// 草稿编辑器里的单行文本输入：值存在 `Row.value` 里，由窗口状态里的草稿接住输入。
    DraftText {
        field: DraftField,
        placeholder: &'static str,
    },
    /// 日期 / 农历插件列表里的一行：右侧是启用开关、编辑与删除。
    Plugin {
        index: usize,
    },
    /// 自定义短语列表里的一行：右侧是编辑与删除。
    Phrase {
        index: usize,
    },
    Preview,
    About,
    /// 「统计」页的仪表盘：区间标签页、分享按钮、四张统计卡片与年度活跃热力图。
    /// 具体数字由绘制时从 `WindowState::runtime` 现取，标签页选中项在窗口状态里。
    Dashboard,
}

/// 会立刻执行、不经过「保存」的动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    PickCandidateColor,
    EditCandidateColor,
    ResetCandidateColor,
    OpenDictDir,
    OpenUserDir,
    OpenConfig,
    OpenStats,
    OpenGitHub,
    /// 选目录：把配置文件搬过去（写指针，所有进程跟随）。
    PickConfigDir,
    /// 选目录：主词库目录（lexicon.txt / grammar.gram 一并复制过去）。
    PickDictDir,
    /// 选目录：用户词库目录（words.txt / learning.txt / stats.tsv 一并复制过去）。
    PickUserDir,
    RestartEngine,
    ResetFuzzy,
    ResetCorrection,
    /// 选文件导入第三方词库（.scel / .txt / .dict），保存为独立词库。
    ImportDict,
    /// 选文件夹批量导入其中的词库文件，每个文件保存为一本独立词库。
    ImportDictFolder,
    /// 接入或更新雾凇拼音（rime-ice）词库（联网下载 cn_dicts 并转换）。
    UpdateRimeIce,
    /// 立即同步一次 git 仓库（GitHub / Gitee / GitLab / Gitea）。
    SyncNow,
    /// 删除本机保存的访问令牌。
    SyncLogout,
    /// 打开日期插件新增草稿。
    AddPlugin,
    /// 直接打开 date_plugins.toml。
    EditPluginFile,
    /// 打开短语新增草稿。
    AddPhrase,
    /// 直接打开 phrases.txt。
    EditPhrasesFile,
    /// 保存当前草稿并重启引擎。
    SaveDraft,
    /// 放弃当前草稿。
    CancelDraft,
}

/// 一行。
#[derive(Clone)]
pub struct Row {
    pub id: Option<Id>,
    /// 热键行前面那个「启用」开关。
    pub gate: Option<Id>,
    pub title: String,
    pub desc: String,
    pub kind: Kind,
    pub enabled: bool,
    pub value: Value,
    pub gate_value: Value,
}

pub struct Group {
    pub title: String,
    pub note: String,
    pub rows: Vec<Row>,
}

pub struct Pane {
    pub title: String,
    pub desc: String,
    pub groups: Vec<Group>,
}

/// 渲染时用到的、不属于配置的信息。
#[derive(Clone, Default)]
pub struct Runtime {
    pub system_dark: bool,
    pub stats_today: u64,
    pub stats_total: u64,
    pub stats_speed: Option<f64>,
    /// 本机 `stats.tsv` 明细（上屏次数、用时）。
    pub store: srf_stats::Store,
    /// 按设备拆分的同步统计（`stats.json`；文件缺失时由本机 `stats.tsv` 推出）。
    pub usage: srf_stats::Usage,
    /// `stats.json` 来自更高版本或损坏时的说明，仪表盘上直接展示。
    pub usage_error: Option<String>,
    pub dict_size: u64,
    pub config_path: PathBuf,
    pub dict_dir: PathBuf,
    pub user_dir: PathBuf,
    pub stats_path: PathBuf,
    /// 已导入词库的清单（从 `<user_dir>\dicts\` 读）。
    pub libraries: Vec<srf_engine::libraries::LibraryMeta>,
    /// 账号同步的本机状态（不联网）。
    pub sync: srf_sync::LocalStatus,
    /// 日期 / 农历插件（从 `<user_dir>\date_plugins.toml` 读）。
    pub date_plugins: Vec<srf_engine::date::DatePlugin>,
    /// 自定义短语（从 `<user_dir>\phrases.txt` 读）。
    pub phrases: Vec<srf_engine::phrase::Phrase>,
}

impl Runtime {
    /// 从配置与磁盘现算一遍：统计表、词库大小、各条路径。
    ///
    /// 统计读 `stats.tsv`，不走 IPC：设置窗一年打开几次，多读一个几 KB 的文本
    /// 文件比为此再加一条进程间消息划算。
    pub fn load(s: &Settings) -> Self {
        let stats_path = srf_stats::path_in(&s.dict.user_dir);
        let store = srf_stats::Store::load(&stats_path);
        let today = store.on(&srf_stats::today());
        let total = store.total();
        // 设备名与引擎、同步用同一套规则：配置里为空或非法时退回计算机名。
        let device = srf_config::validate_device_name(&s.sync.device)
            .unwrap_or_else(|_| srf_config::default_device_name());
        let usage_path = srf_stats::usage_path_in(&s.dict.user_dir);
        let (mut usage, usage_error) = match srf_stats::Usage::load(&usage_path) {
            Ok(usage) => (usage, None),
            Err(err) => (srf_stats::Usage::from_store(&store, &device), Some(err)),
        };
        // 本机 `stats.tsv` 里有、按设备统计里整天缺失的日期补到本机名下（只在内存里补，
        // 真正落盘由引擎与同步负责），这样旧版数据在仪表盘上也能立刻看到。
        usage.reconcile_local(&store, &device);
        // 真正的词库文件：配置的主词库目录优先，安装根目录与开发目录兜底。
        // 界面上要显示引擎实际加载的那份，不然大小和路径对不上。
        let dict_file = s.dict_file();
        let dict_size = std::fs::metadata(&dict_file).map(|m| m.len()).unwrap_or(0);
        let dict_dir = dict_file
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| s.dict.dir.clone());
        let config_path = srf_config::Settings::default_path();
        Self {
            system_dark: crate::settings_window::theme::system_dark(),
            stats_today: today.chars,
            stats_total: total.chars,
            stats_speed: today.speed(),
            store,
            usage,
            usage_error,
            dict_size,
            dict_dir,
            sync: srf_sync::local_status(&config_path, &s.sync),
            config_path,
            libraries: srf_engine::libraries::list(&s.dict.user_dir),
            date_plugins: srf_engine::date::load(&s.dict.user_dir),
            phrases: srf_engine::phrase::PhraseBook::load(&s.dict.user_dir)
                .entries()
                .to_vec(),
            user_dir: s.dict.user_dir.clone(),
            stats_path,
        }
    }
}

// ---------------------------------------------------------------- 统计仪表盘

/// 仪表盘的区间标签页。
pub const DASH_TABS: [&str; 4] = ["最近7天", "最近30天", "最近一年", "自安装以来"];

/// 千分位格式：`12345` → `12,345`。
pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 选中标签页对应的日期区间（含首尾）。「自安装以来」取最早一条记录那天。
pub fn dash_range(rt: &Runtime, tab: usize, today: &str) -> (String, String) {
    match tab {
        0 => (srf_stats::add_days(today, -6), today.to_string()),
        1 => (srf_stats::add_days(today, -29), today.to_string()),
        2 => (srf_stats::add_days(today, -364), today.to_string()),
        _ => {
            let first = rt
                .usage
                .first_day()
                .map(str::to_string)
                .or_else(|| rt.store.rows().first().map(|r| r.date.clone()))
                .filter(|d| d.as_str() <= today)
                .unwrap_or_else(|| today.to_string());
            (first, today.to_string())
        }
    }
}

/// 某一天的总字数：按设备统计优先，没有记录的日期退回本机 `stats.tsv`。
pub fn dash_day_chars(rt: &Runtime, date: &str) -> u64 {
    let n = rt.usage.total_on(date);
    if n > 0 { n } else { rt.store.on(date).chars }
}

/// 当前标签页的汇总（字数按设备统计，上屏次数与用时来自本机明细）。
pub fn dash_summary(rt: &Runtime, tab: usize, today: &str) -> srf_stats::Summary {
    let (start, end) = dash_range(rt, tab, today);
    srf_stats::summarize(&rt.usage, &rt.store, &start, &end)
}

/// 「分享」按钮复制到剪贴板的文字摘要。
pub fn dash_share_text(rt: &Runtime, tab: usize, today: &str) -> String {
    let (start, end) = dash_range(rt, tab, today);
    let s = dash_summary(rt, tab, today);
    let speed = s
        .speed
        .map(|v| format!("{v:.0} 字/分"))
        .unwrap_or_else(|| "—".into());
    format!(
        "DLZ-SRF 输入统计 · {}\n{} ~ {}\n字数 {} 字 · 上屏 {} 次 · 活跃 {} 天 · 速度 {}",
        DASH_TABS.get(tab).copied().unwrap_or(DASH_TABS[0]),
        start,
        end,
        format_count(s.chars),
        format_count(s.commits),
        s.active_days,
        speed
    )
}

/// 按字段找它所在的那一行。点击时用它取控件的取值范围（分钟、步长、候选列表）。
pub fn row_of(s: &Settings, rt: &Runtime, id: Id) -> Option<Row> {
    panes(s, rt)
        .into_iter()
        .flat_map(|p| p.groups)
        .flat_map(|g| g.rows)
        .find(|r| r.id == Some(id) || r.gate == Some(id))
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 「候选字体」下拉里表示「跟随全局字体」的那一项。
///
/// 用中文句子当选项值，而不是塞个空串进列表：空串在界面上是一行看不见的
/// 空白，用户不知道那代表什么。
pub const FOLLOW_GLOBAL: &str = "跟随全局字体";

/// 字体列表：系统里装的全部字族，中文字体排在前面。
///
/// 列表直接来自系统（`fonts::installed_families`），用户装了什么就能选什么；
/// 能显示汉字的那批排前面（`fonts::chinese_families`），打开列表第一屏就是
/// 常用中文字体，Arial 之类的西文字体排在后面垫底。
fn installed_options() -> Vec<String> {
    let installed = crate::fonts::installed_families();
    let cjk = crate::fonts::chinese_families();
    let is_cjk = |name: &str| cjk.iter().any(|c| c == name);

    let mut out: Vec<String> = Vec::with_capacity(installed.len() + 1);
    out.extend(installed.iter().filter(|n| is_cjk(n)).cloned());
    out.extend(installed.iter().filter(|n| !is_cjk(n)).cloned());
    out
}

/// 「全局字体」下拉的选项。
///
/// 配置里那个名字即便已经从系统里卸掉了，也照样插到最前面——否则打开设置会
/// 看到选中项莫名其妙跳到第一个字体上，再点保存就把用户的选择覆盖掉了。
pub fn ui_font_options(s: &Settings) -> Vec<String> {
    let mut out = installed_options();
    let current = s.appearance.ui_family.trim();
    if !out.iter().any(|x| x == current) {
        out.insert(0, current.to_string());
    }
    out
}

/// 「候选字体」下拉的选项：首项是「跟随全局字体」，之后是系统里的全部字体。
pub fn candidate_font_options(s: &Settings) -> Vec<String> {
    let mut out = Vec::with_capacity(crate::fonts::installed_families().len() + 2);
    out.push(FOLLOW_GLOBAL.to_string());
    let current = s.appearance.font_family.trim();
    if !current.is_empty()
        && !crate::fonts::installed_families()
            .iter()
            .any(|f| f == current)
    {
        // 系统里已经卸掉的字体：留在列表里，否则保存会覆盖掉用户原来的选择
        out.push(current.to_string());
    }
    out.extend(installed_options());
    out
}

pub const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// 「高级效果」四挡的显示名，下标与配置枚举一一对应。
pub const ADVANCED_EFFECT_LABELS: [&str; 4] = ["关", "低", "高", "极致"];
/// 「极致」在 `ADVANCED_EFFECT_LABELS` 里的下标，选择它需要二次确认。
pub const ADVANCED_EFFECT_ULTRA: usize = 3;
/// 确认切换到「极致」时弹窗的说明文字。
pub const ADVANCED_EFFECT_CONFIRM: &str = "极致模式会在候选窗显示期间每秒重算背景约 180 次，明显增加 CPU 占用与耗电，低配设备可能出现卡顿。\n\n确定选择「极致」吗？";

fn advanced_effect_index(effect: AdvancedEffect) -> usize {
    match effect {
        AdvancedEffect::Off => 0,
        AdvancedEffect::Low => 1,
        AdvancedEffect::High => 2,
        AdvancedEffect::Ultra => 3,
    }
}

fn accent_index(c: srf_config::Color) -> usize {
    ACCENT_SWATCHES
        .iter()
        .position(|(_, rgb)| rgb.0 == c.r && rgb.1 == c.g && rgb.2 == c.b)
        .unwrap_or(0)
}

fn swatch_color(index: usize) -> Rgb {
    ACCENT_SWATCHES
        .get(index)
        .map(|(_, c)| *c)
        .unwrap_or(ACCENT_SWATCHES[0].1)
}

pub fn get(s: &Settings, id: Id) -> Value {
    use Value::*;
    match id {
        Id::PageSize => Int(s.engine.page_size as i64),
        Id::IdleExit => Int(s.engine.idle_exit_secs as i64),
        Id::MixedEn => Bool(s.engine.enable_mixed_en),
        Id::FullWidth => Bool(s.engine.full_width),
        Id::Punct => Bool(s.engine.chinese_punct),
        Id::Fuzzy => List(s.engine.fuzzy.clone()),
        Id::Correction => List(s.engine.correction.clone()),
        Id::Learning => Bool(s.engine.enable_learning),
        Id::AutoPhrase => Bool(s.engine.enable_auto_phrase),
        Id::TimeAware => Bool(s.rank.time_aware),
        Id::AppAware => Bool(s.rank.app_aware),
        Id::Grammar => Bool(s.engine.grammar_weight > 0.0),
        Id::FollowTheme => Bool(s.appearance.follow_system_theme),
        Id::ManualTheme => Index(usize::from(s.appearance.fixed_dark.unwrap_or(true))),
        Id::Accent => Index(accent_index(s.appearance.light.accent)),
        Id::CandidateColor => Text(
            s.appearance
                .candidate_color
                .map(|c| c.to_string())
                .unwrap_or_default(),
        ),
        Id::Backdrop => Index(
            if !s.appearance.enable_blur || s.appearance.mode == BackdropMode::Solid {
                2
            } else if s.appearance.mode == BackdropMode::Acrylic {
                1
            } else if s.appearance.mode == BackdropMode::Refraction {
                3
            } else {
                0
            },
        ),
        Id::AdvancedEffect => Index(advanced_effect_index(s.appearance.advanced_effect)),
        Id::Opacity => Int((s.appearance.opacity * 100.0).round() as i64),
        Id::BlurRadius => Int(s.appearance.blur_radius.round() as i64),
        Id::GlassBlur => Int(s.appearance.glass_blur_radius.round() as i64),
        Id::GlassRefraction => Int(s.appearance.glass_refraction.round() as i64),
        Id::GlassHighlight => Int(s.appearance.glass_highlight.round() as i64),
        Id::Corner => Int(s.appearance.corner_radius.round() as i64),
        Id::Border => Bool(s.appearance.border),
        Id::Separator => Bool(s.appearance.separator),
        Id::FontFamily => {
            let current = s.appearance.font_family.trim();
            if current.is_empty() {
                // 空 = 跟随全局字体，就是首项
                Index(0)
            } else {
                let opts = candidate_font_options(s);
                Index(opts.iter().position(|x| x == current).unwrap_or(0))
            }
        }
        Id::UiFamily => {
            let opts = ui_font_options(s);
            Index(
                opts.iter()
                    .position(|x| x == s.appearance.ui_family.trim())
                    .unwrap_or(0),
            )
        }
        Id::FontSize => Int(s.appearance.font_size.round() as i64),
        Id::Horizontal => Bool(s.ui.horizontal),
        Id::PageHint => Bool(s.ui.show_page_hint),
        Id::Split => Bool(s.ui.split_composition),
        Id::CellSubscribe => Bool(s.dict.cell_subscribe),
        Id::CellDownload => Bool(s.dict.cell_auto_download),
        Id::CellActivate => Bool(s.dict.cell_auto_activate),
        Id::CloudProvider => Index(match s.cloud.provider {
            CloudProvider::None => 0,
            CloudProvider::Sogou => 1,
            CloudProvider::Local => 2,
        }),
        Id::CloudPinyin => Bool(s.cloud.pinyin),
        Id::CloudNextWord => Bool(s.cloud.next_word),
        Id::CloudTimeout => Int(s.cloud.timeout_ms as i64),
        Id::PasteEnabled => Bool(s.hotkeys.paste_panel_enabled),
        Id::PasteKey => Hotkey(s.hotkeys.paste_panel),
        Id::HotkeyToggleLanguage => Hotkey(s.hotkeys.toggle_language),
        Id::HotkeyShiftLanguage => Hotkey(s.hotkeys.shift_language),
        Id::HotkeyToggleWidth => Hotkey(s.hotkeys.toggle_width),
        Id::HotkeyPagePrev => Hotkey(s.hotkeys.page_prev),
        Id::HotkeyPageNext => Hotkey(s.hotkeys.page_next),
        Id::HotkeyDigitPick => Hotkey(s.hotkeys.digit_pick),
        Id::HotkeyCommitFirst => Hotkey(s.hotkeys.commit_first),
        Id::HotkeyCommitRaw => Hotkey(s.hotkeys.commit_raw),
        Id::HotkeyCancelComposition => Hotkey(s.hotkeys.cancel_composition),
        Id::HalfWidthDigits => Bool(s.engine.half_width_digits),

        Id::Autostart => Bool(s.app.autostart),
        Id::TrayIcon => Bool(s.app.tray_icon),
        Id::LogLevel => Index(
            LOG_LEVELS
                .iter()
                .position(|x| *x == s.app.log_level)
                .unwrap_or(2),
        ),
        Id::Stats => Bool(s.stats.enabled),
        Id::SyncSogou => Bool(s.dict.sync_from_sogou),
        Id::SyncEnabled => Bool(s.sync.enabled),
        Id::SyncProvider => Index(s.sync.provider.index()),
        Id::SyncApiBase => Text(s.sync.api_base.clone()),
        Id::SyncRepo => Text(s.sync.repo.clone()),
        Id::SyncBranch => Text(s.sync.branch.clone()),
        Id::SyncAuto => Bool(s.sync.auto),
        Id::SyncToken => Text(s.sync.token.clone()),
        Id::SyncDevice => Text(s.sync.device.clone()),
        Id::EnableRadical => Bool(s.engine.enable_radical),
        Id::EnableDatePlugin => Bool(s.engine.enable_date_plugin),
        Id::EnablePhrases => Bool(s.engine.enable_phrases),
        Id::EnableEnDict => Bool(s.engine.enable_en_dict),
    }
}

pub fn set(s: &mut Settings, id: Id, value: Value) {
    use Value::*;
    match (id, value) {
        (Id::PageSize, Int(v)) => s.engine.page_size = v.clamp(3, 15) as usize,
        (Id::IdleExit, Int(v)) => s.engine.idle_exit_secs = v.clamp(0, 7200) as u64,
        (Id::MixedEn, Bool(v)) => s.engine.enable_mixed_en = v,
        (Id::FullWidth, Bool(v)) => s.engine.full_width = v,
        (Id::Punct, Bool(v)) => s.engine.chinese_punct = v,
        (Id::Fuzzy, List(v)) => s.engine.fuzzy = v,
        (Id::Correction, List(v)) => s.engine.correction = v,
        (Id::Learning, Bool(v)) => s.engine.enable_learning = v,
        (Id::AutoPhrase, Bool(v)) => s.engine.enable_auto_phrase = v,
        (Id::TimeAware, Bool(v)) => s.rank.time_aware = v,
        (Id::AppAware, Bool(v)) => s.rank.app_aware = v,
        (Id::Grammar, Bool(v)) => s.engine.grammar_weight = if v { 1.0 } else { 0.0 },
        (Id::FollowTheme, Bool(v)) => s.appearance.follow_system_theme = v,
        (Id::ManualTheme, Index(v)) => s.appearance.fixed_dark = Some(v == 1),
        (Id::CandidateColor, Text(v)) => {
            if v.trim().is_empty() {
                s.appearance.candidate_color = Option::None;
            } else if let Ok(c) = v.parse() {
                s.appearance.candidate_color = Some(c);
            }
        }
        (Id::Accent, Index(v)) => {
            let c = swatch_color(v);
            let rgb = srf_config::Color::rgb(c.0, c.1, c.2);
            s.appearance.light.accent = rgb;
            s.appearance.dark.accent = rgb;
        }
        (Id::Backdrop, Index(v)) => {
            s.appearance.mode = match v {
                1 => BackdropMode::Acrylic,
                2 => BackdropMode::Solid,
                3 => BackdropMode::Refraction,
                _ => BackdropMode::Blur,
            };
            s.appearance.enable_blur = v != 2;
            s.appearance.enable_refraction = v == 3;
        }
        (Id::AdvancedEffect, Index(v)) => {
            s.appearance.advanced_effect = match v {
                1 => AdvancedEffect::Low,
                2 => AdvancedEffect::High,
                3 => AdvancedEffect::Ultra,
                _ => AdvancedEffect::Off,
            };
        }
        (Id::Opacity, Int(v)) => s.appearance.opacity = v.clamp(40, 100) as f32 / 100.0,
        (Id::BlurRadius, Int(v)) => s.appearance.blur_radius = v.clamp(0, 48) as f32,
        (Id::GlassBlur, Int(v)) => s.appearance.glass_blur_radius = v.clamp(0, 16) as f32,
        (Id::GlassRefraction, Int(v)) => s.appearance.glass_refraction = v.clamp(0, 20) as f32,
        (Id::GlassHighlight, Int(v)) => s.appearance.glass_highlight = v.clamp(0, 100) as f32,
        (Id::Corner, Int(v)) => s.appearance.corner_radius = v.clamp(0, 24) as f32,
        (Id::Border, Bool(v)) => s.appearance.border = v,
        (Id::Separator, Bool(v)) => s.appearance.separator = v,
        (Id::FontFamily, Index(v)) => {
            let picked = candidate_font_options(s).get(v).cloned();
            match picked.as_deref() {
                // 选「跟随全局字体」就是清空，让候选窗去读 ui_family
                Some(FOLLOW_GLOBAL) => s.appearance.font_family = String::new(),
                Some(name) => s.appearance.font_family = name.to_string(),
                _ => {}
            }
        }
        (Id::UiFamily, Index(v)) => {
            if let Some(name) = ui_font_options(s).get(v) {
                s.appearance.ui_family = name.clone();
            }
        }
        (Id::FontSize, Int(v)) => s.appearance.font_size = v.clamp(10, 36) as f32,
        (Id::Horizontal, Bool(v)) => s.ui.horizontal = v,
        (Id::PageHint, Bool(v)) => s.ui.show_page_hint = v,
        (Id::Split, Bool(v)) => s.ui.split_composition = v,
        (Id::CellSubscribe, Bool(v)) => {
            s.dict.cell_subscribe = v;
            if !v {
                s.dict.cell_auto_download = false;
                s.dict.cell_auto_activate = false;
            }
        }
        (Id::CellDownload, Bool(v)) => s.dict.cell_auto_download = v,
        (Id::CellActivate, Bool(v)) => s.dict.cell_auto_activate = v,
        (Id::CloudProvider, Index(v)) => {
            s.cloud.provider = match v {
                1 => CloudProvider::Sogou,
                2 => CloudProvider::Local,
                _ => CloudProvider::None,
            };
            if s.cloud.provider == CloudProvider::None {
                s.cloud.pinyin = false;
                s.cloud.next_word = false;
            }
        }
        (Id::CloudPinyin, Bool(v)) => s.cloud.pinyin = v,
        (Id::CloudNextWord, Bool(v)) => s.cloud.next_word = v,
        (Id::CloudTimeout, Int(v)) => s.cloud.timeout_ms = v.clamp(50, 600) as u32,
        (Id::PasteEnabled, Bool(v)) => s.hotkeys.paste_panel_enabled = v,
        (Id::PasteKey, Hotkey(v)) => s.hotkeys.paste_panel = v,
        (Id::HotkeyToggleLanguage, Hotkey(v)) => s.hotkeys.toggle_language = v,
        (Id::HotkeyShiftLanguage, Hotkey(v)) => s.hotkeys.shift_language = v,
        (Id::HotkeyToggleWidth, Hotkey(v)) => s.hotkeys.toggle_width = v,
        (Id::HotkeyPagePrev, Hotkey(v)) => s.hotkeys.page_prev = v,
        (Id::HotkeyPageNext, Hotkey(v)) => s.hotkeys.page_next = v,
        (Id::HotkeyDigitPick, Hotkey(v)) => s.hotkeys.digit_pick = v,
        (Id::HotkeyCommitFirst, Hotkey(v)) => s.hotkeys.commit_first = v,
        (Id::HotkeyCommitRaw, Hotkey(v)) => s.hotkeys.commit_raw = v,
        (Id::HotkeyCancelComposition, Hotkey(v)) => s.hotkeys.cancel_composition = v,
        (Id::HalfWidthDigits, Bool(v)) => s.engine.half_width_digits = v,

        (Id::Autostart, Bool(v)) => s.app.autostart = v,
        (Id::TrayIcon, Bool(v)) => s.app.tray_icon = v,
        (Id::LogLevel, Index(v)) => {
            if let Some(level) = LOG_LEVELS.get(v) {
                s.app.log_level = (*level).to_string();
            }
        }
        (Id::Stats, Bool(v)) => s.stats.enabled = v,
        (Id::SyncSogou, Bool(v)) => s.dict.sync_from_sogou = v,
        (Id::SyncEnabled, Bool(v)) => s.sync.enabled = v,
        (Id::SyncProvider, Index(v)) => {
            let next = srf_config::SyncProvider::from_index(v);
            if next != s.sync.provider {
                s.sync.provider = next;
                // 换服务商时清掉旧的自定义 API 地址，避免把 A 站的地址带到 B 站。
                s.sync.api_base.clear();
            }
        }
        (Id::SyncApiBase, Text(v)) => {
            s.sync.api_base = v.trim().trim_end_matches('/').to_string();
        }
        (Id::SyncRepo, Text(v)) => s.sync.repo = v.trim().to_string(),
        (Id::SyncBranch, Text(v)) => s.sync.branch = v.trim().to_string(),
        (Id::SyncAuto, Bool(v)) => s.sync.auto = v,
        (Id::SyncToken, Text(v)) => s.sync.token = v.trim().to_string(),
        // 设备名允许中文与空格，这里不裁剪；离开输入框/保存时再校验并迁移统计记录。
        (Id::SyncDevice, Text(v)) => s.sync.device = v,
        (Id::EnableRadical, Bool(v)) => s.engine.enable_radical = v,
        (Id::EnableDatePlugin, Bool(v)) => s.engine.enable_date_plugin = v,
        (Id::EnablePhrases, Bool(v)) => s.engine.enable_phrases = v,
        (Id::EnableEnDict, Bool(v)) => s.engine.enable_en_dict = v,
        _ => {}
    }
}

/// 一行（含它的 gate）相对保存时的值有没有变。
pub fn row_changed(s: &Settings, saved: &Settings, row: &Row) -> bool {
    if let Some(id) = row.id {
        if get(s, id) != get(saved, id) {
            return true;
        }
    }
    if let Some(gate) = row.gate {
        if get(s, gate) != get(saved, gate) {
            return true;
        }
    }
    false
}

pub fn dirty_count(s: &Settings, saved: &Settings) -> usize {
    Id::ALL
        .iter()
        .filter(|id| get(s, **id) != get(saved, **id))
        .count()
}

/// 把某一行恢复成保存时的值（含 gate）。
pub fn revert_row(s: &mut Settings, saved: &Settings, row: &Row) {
    if let Some(id) = row.id {
        set(s, id, get(saved, id));
    }
    if let Some(gate) = row.gate {
        set(s, gate, get(saved, gate));
    }
}

// ---------------------------------------------------------------- 页面定义

fn row(id: Id, title: &str, desc: &str, kind: Kind, s: &Settings, enabled: bool) -> Row {
    Row {
        id: Some(id),
        gate: None,
        title: title.to_string(),
        desc: desc.to_string(),
        value: get(s, id),
        kind,
        enabled,
        gate_value: Value::None,
    }
}

fn toggle(s: &Settings, id: Id, title: &str, desc: &str, enabled: bool) -> Row {
    row(id, title, desc, Kind::Toggle, s, enabled)
}

fn hotkey_row(
    s: &Settings,
    id: Id,
    title: &str,
    desc: &str,
    global: bool,
    gate: Option<Id>,
) -> Row {
    let mut r = row(id, title, desc, Kind::Hotkey { global }, s, true);
    r.gate = gate;
    r.gate_value = gate.map(|g| get(s, g)).unwrap_or(Value::None);
    r
}

/// 按当前配置与运行信息构造页面。
pub fn panes(s: &Settings, rt: &Runtime) -> Vec<Pane> {
    panes_with_draft(s, rt, None)
}

/// 与 [`panes`] 相同，但带上设置窗里正在编辑的草稿，在对应组顶部显示编辑表单。
pub fn panes_with_draft(s: &Settings, rt: &Runtime, draft: Option<&Draft>) -> Vec<Pane> {
    let cloud_on = s.cloud.provider != CloudProvider::None;
    let cell_on = s.dict.cell_subscribe;
    let follow = s.appearance.follow_system_theme;
    let dict_size = if rt.dict_size >= 1024 * 1024 {
        format!("{:.1} MB", rt.dict_size as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", rt.dict_size / 1024)
    };

    let input = Pane {
        title: "输入与引擎".into(),
        desc: "打字优先，其余都是可选项，随时可以关。".into(),
        groups: vec![
            Group {
                title: "基本输入".into(),
                note: "影响每一次敲键".into(),
                rows: vec![
                    row(
                        Id::PageSize,
                        "每页候选数",
                        "候选窗一屏显示多少个字词，超出的翻页查看",
                        Kind::Spin {
                            min: 3,
                            max: 15,
                            step: 1,
                            suffix: "个",
                        },
                        s,
                        true,
                    ),
                    row(
                        Id::IdleExit,
                        "空闲退出引擎",
                        "闲置超过该秒数后释放词库内存，下次按键自动重载；0 表示常驻",
                        Kind::Spin {
                            min: 0,
                            max: 7200,
                            step: 60,
                            suffix: "秒",
                        },
                        s,
                        true,
                    ),
                    toggle(
                        s,
                        Id::MixedEn,
                        "中英混输",
                        "候选尾部附原样英文，wx 直接出微信",
                        true,
                    ),
                    toggle(
                        s,
                        Id::FullWidth,
                        "默认全角",
                        "按 Shift + Space 可临时切换半角（键位可在快捷键里改）",
                        true,
                    ),
                    toggle(
                        s,
                        Id::HalfWidthDigits,
                        "数字与符号保持半角",
                        "全角模式下只把字母转成全角，数字和标点仍按半角输入",
                        true,
                    ),
                    toggle(
                        s,
                        Id::Punct,
                        "中文标点",
                        "，。；：？自动转中文全角标点",
                        true,
                    ),
                ],
            },
            Group {
                title: "纠错与联想".into(),
                note: "打错一点也能猜对".into(),
                rows: vec![
                    row(
                        Id::Fuzzy,
                        "模糊音",
                        "平翘舌、前后鼻音不分的地区适用",
                        Kind::Chips {
                            items: s.engine.fuzzy.clone(),
                            defaults: Settings::default().engine.fuzzy,
                            reset: Action::ResetFuzzy,
                            addable: true,
                        },
                        s,
                        true,
                    ),
                    row(
                        Id::Correction,
                        "智能纠错",
                        "打错一个字母也能猜对，如 gn → ng",
                        Kind::Chips {
                            items: s.engine.correction.clone(),
                            defaults: Settings::default().engine.correction,
                            reset: Action::ResetCorrection,
                            addable: true,
                        },
                        s,
                        true,
                    ),
                    toggle(
                        s,
                        Id::Learning,
                        "词频学习",
                        "记住你常选的字词，越用越准",
                        true,
                    ),
                    toggle(
                        s,
                        Id::AutoPhrase,
                        "自造词",
                        "连续选过的字自动成词，下次进入候选",
                        true,
                    ),
                ],
            },
            Group {
                title: "候选排序".into(),
                note: "决定谁排第一".into(),
                rows: vec![
                    toggle(
                        s,
                        Id::TimeAware,
                        "时间感知排序",
                        "早上先出「早上」，深夜先出「早点睡」",
                        true,
                    ),
                    toggle(
                        s,
                        Id::AppAware,
                        "应用感知排序",
                        "在代码编辑器里优先英文标识符，在聊天里优先口语（引擎尚未接入）",
                        true,
                    ),
                    toggle(
                        s,
                        Id::Grammar,
                        "整句搭配",
                        "用本地语言模型判断整句通顺度，不联网",
                        true,
                    ),
                ],
            },
        ],
    };
    let mut appearance = Pane {
        title: "候选窗外观".into(),
        desc: "调整即时生效，下方预览会跟着变。".into(),
        groups: vec![
            Group {
                title: "实时预览".into(),
                note: "取色与透明度按当前设置渲染".into(),
                rows: vec![Row {
                    id: None,
                    gate: None,
                    title: String::new(),
                    desc: String::new(),
                    kind: Kind::Preview,
                    enabled: true,
                    value: Value::None,
                    gate_value: Value::None,
                }],
            },
            Group {
                title: "主题".into(),
                note: String::new(),
                rows: vec![
                    toggle(
                        s,
                        Id::FollowTheme,
                        "跟随系统深浅色",
                        "系统切换深色模式时候选窗自动跟随",
                        true,
                    ),
                    row(
                        Id::ManualTheme,
                        "手动指定主题",
                        "关闭跟随后，固定使用某一种深浅色",
                        Kind::Seg(vec!["浅色", "深色"]),
                        s,
                        !follow,
                    ),
                    row(
                        Id::Accent,
                        "主题色",
                        "用于拼音串及设置界面的强调色",
                        Kind::Swatches,
                        s,
                        true,
                    ),
                    row(
                        Id::CandidateColor,
                        "全体候选颜色",
                        &format!("当前：{} · 统一候选文字与编号", s.appearance.candidate_color.map(|c| c.to_string()).unwrap_or_else(|| "跟随主题".into())),
                        Kind::Buttons { buttons: vec![
                            ("调色盘…", Action::PickCandidateColor),
                            ("HEX / RGB / HSL…", Action::EditCandidateColor),
                            ("跟随主题", Action::ResetCandidateColor),
                        ] },
                        s,
                        true,
                    ),
                ],
            },
            Group {
                title: "背景材质".into(),
                note: "决定背景怎么抓、怎么糊；纯色不抓屏，最省电".into(),
                rows: vec![
                    row(
                        Id::Backdrop,
                        "模糊类型",
                        "液态玻璃沿边缘折射桌面并叠加柔和高光；纯色最省电",
                        Kind::Seg(vec!["常规模糊", "亚克力", "纯色", "液态玻璃"]),
                        s,
                        true,
                    ),
                    row(
                        Id::GlassBlur,
                        "玻璃柔化",
                        "保留背景纹理，同时降低折射后的杂色",
                        Kind::Slider {
                            min: 0,
                            max: 16,
                            step: 1,
                            suffix: " px",
                        },
                        s,
                        s.appearance.mode == BackdropMode::Refraction,
                    ),
                    row(
                        Id::GlassRefraction,
                        "折射强度",
                        "边缘向内采样的距离；0 关闭折射",
                        Kind::Slider {
                            min: 0,
                            max: 20,
                            step: 1,
                            suffix: " px",
                        },
                        s,
                        s.appearance.mode == BackdropMode::Refraction,
                    ),
                    row(
                        Id::GlassHighlight,
                        "边缘高光",
                        "上侧与左侧提亮，下侧与右侧压暗",
                        Kind::Slider {
                            min: 0,
                            max: 100,
                            step: 1,
                            suffix: "%",
                        },
                        s,
                        s.appearance.mode == BackdropMode::Refraction,
                    ),
                    row(
                        Id::BlurRadius,
                        "模糊半径",
                        "取值越大越像毛玻璃，超过 32 在高分屏开销明显",
                        Kind::Slider {
                            min: 0,
                            max: 48,
                            step: 1,
                            suffix: " px",
                        },
                        s,
                        s.appearance.mode == BackdropMode::Blur,
                    ),
                ]
                .into_iter()
                .filter(|r| match r.id {
                    Some(Id::BlurRadius) => s.appearance.mode == BackdropMode::Blur,
                    Some(Id::GlassBlur | Id::GlassRefraction | Id::GlassHighlight) => {
                        s.appearance.mode == BackdropMode::Refraction
                    }
                    _ => true,
                })
                .collect(),
            },
            Group {
                title: "动态背景".into(),
                note: "让背景在候选窗显示期间持续重算".into(),
                rows: vec![
                    row(
                        Id::AdvancedEffect,
                        "高级效果",
                        "关仅呼出时计算一次；低 30 次/秒；高 60 次/秒；极致 180 次/秒",
                        Kind::Seg(ADVANCED_EFFECT_LABELS.to_vec()),
                        s,
                        s.appearance.mode != BackdropMode::Solid,
                    ),
                    Row {
                        id: None,
                        gate: None,
                        title: String::new(),
                        desc: String::new(),
                        kind: Kind::Note {
                            text: "动态背景会在候选窗显示期间持续抓取并模糊背后的桌面画面，让背景随内容实时更新。档位越高越流畅，CPU 占用与耗电也越高；选择「极致」时会再次确认。".into(),
                        },
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                ],
            },
            Group {
                title: "透明度与边框".into(),
                note: "整窗的透光程度与轮廓线条".into(),
                rows: vec![
                    row(
                        Id::Opacity,
                        "不透明度",
                        "越低越透背景，文字可读性会下降",
                        Kind::Slider {
                            min: 40,
                            max: 100,
                            step: 1,
                            suffix: "%",
                        },
                        s,
                        true,
                    ),
                    row(
                        Id::Corner,
                        "圆角",
                        "0 为直角，与系统窗口圆角保持一致建议 8–12",
                        Kind::Slider {
                            min: 0,
                            max: 24,
                            step: 1,
                            suffix: " px",
                        },
                        s,
                        true,
                    ),
                    toggle(
                        s,
                        Id::Border,
                        "外边框",
                        "沿窗口边缘描一圈细线；浅色桌面上模糊边界会糊，描线才看得出窗口范围",
                        true,
                    ),
                    toggle(
                        s,
                        Id::Separator,
                        "候选分隔线",
                        "相邻候选之间画一条浅色竖线，上下留白，不顶到边缘",
                        true,
                    ),
                ],
            },
            Group {
                title: "字体与布局".into(),
                note: String::new(),
                rows: vec![
                    row(
                        Id::UiFamily,
                        "全局字体",
                        "设置窗、候选框、拼音条、粘贴面板都用它，默认 MiSans",
                        Kind::Select(ui_font_options(s)),
                        s,
                        true,
                    ),
                    row(
                        Id::FontFamily,
                        "候选字体",
                        "默认跟随全局字体，也可以单独指定",
                        Kind::Select(candidate_font_options(s)),
                        s,
                        true,
                    ),
                    row(
                        Id::FontSize,
                        "字号",
                        "候选文字大小，随系统 DPI 自动缩放",
                        Kind::Spin {
                            min: 10,
                            max: 36,
                            step: 1,
                            suffix: " px",
                        },
                        s,
                        true,
                    ),
                    toggle(
                        s,
                        Id::Horizontal,
                        "横排候选",
                        "关闭后改为竖排列表，适合长词与整句",
                        true,
                    ),
                    toggle(
                        s,
                        Id::PageHint,
                        "显示页码",
                        "在候选窗右侧显示 1/3 这样的翻页提示",
                        true,
                    ),
                    toggle(
                        s,
                        Id::Split,
                        "拼音与候选分窗",
                        "拼音串独立一行显示，不与候选挤在一起",
                        true,
                    ),
                ],
            },
        ],
    };
    if matches!(draft, Some(Draft::Color(_))) {
        appearance.groups.insert(2, candidate_color_group(draft));
    }
    let dict = Pane {
            title: "词库".into(),
            desc: "本地词典、扩展词库与存储位置。".into(),
            groups: vec![
                Group {
                    title: "存储位置".into(),
                    note: String::new(),
                    rows: vec![
                        Row {
                            id: None,
                            gate: None,
                            title: "主词库目录".into(),
                            desc: "lexicon.txt 与语法模型，改动后需重启引擎".into(),
                            kind: Kind::Path {
                                text: rt.dict_dir.display().to_string(),
                                buttons: vec![
                                    ("打开", Action::OpenDictDir),
                                    ("更改…", Action::PickDictDir),
                                ],
                            },
                            enabled: true,
                            value: Value::None,
                            gate_value: Value::None,
                        },
                        Row {
                            id: None,
                            gate: None,
                            title: "用户词库目录".into(),
                            desc: "自造词与词频记录，建议纳入备份".into(),
                            kind: Kind::Path {
                                text: rt.user_dir.display().to_string(),
                                buttons: vec![
                                    ("打开", Action::OpenUserDir),
                                    ("更改…", Action::PickUserDir),
                                ],
                            },
                            enabled: true,
                            value: Value::None,
                            gate_value: Value::None,
                        },
                    ],
                },
                Group {
                    title: "细胞词库".into(),
                    note: "扩充专业领域词汇".into(),
                    rows: vec![
                        Row {
                            id: None,
                            gate: None,
                            title: "导入第三方词库".into(),
                            desc: "支持搜狗 .scel、百度 .bdict 与「词 + 音节」文本；THUOCL 词频文本仅存档，待提供拼音后用于候选。可选文件或文件夹批量导入（含子文件夹）"
                                .into(),
                            kind: Kind::Buttons {
                                buttons: vec![
                                    ("选择文件…", Action::ImportDict),
                                    ("选择文件夹…", Action::ImportDictFolder),
                                ],
                            },
                            enabled: true,
                            value: Value::None,
                            gate_value: Value::None,
                        },
                        toggle(
                            s,
                            Id::CellSubscribe,
                            "订阅细胞词库",
                            "从词库广场订阅医学、法律、编程等领域词汇",
                            true,
                        ),
                        toggle(
                            s,
                            Id::CellDownload,
                            "自动下载更新",
                            "每周检查一次，仅下载，启用仍需手动确认",
                            cell_on,
                        ),
                        toggle(
                            s,
                            Id::CellActivate,
                            "新词库自动启用",
                            "下载完成后直接生效，不再询问",
                            cell_on,
                        ),
                        Row {
                            id: None,
                            gate: None,
                            title: String::new(),
                            desc: String::new(),
                            kind: Kind::Note {
                                text: "细胞词库的下载服务尚未接入，这里的偏好会先保存在配置里。"
                                    .into(),
                            },
                            enabled: true,
                            value: Value::None,
                            gate_value: Value::None,
                        },
                    ],
                },
                online_library_group(rt),
                offline_library_group(rt),
                Group {
                    title: "搜狗词库".into(),
                    note: "只读本机数据，不上传".into(),
                    rows: vec![toggle(
                        s,
                        Id::SyncSogou,
                        "允许手动同步搜狗词库",
                        "把本机搜狗用户词库里的新词并进来；导入工具尚未接入，先记住这个选择",
                        true,
                    )],
                },
            ],
    };
    let extensions = extensions_pane(s, rt, draft);
    let cloud = Pane {
        title: "云输入".into(),
        desc: "默认完全离线。开启后仅在你敲键的那一刻请求云端候选。".into(),
        groups: vec![Group {
            title: "服务商".into(),
            note: String::new(),
            rows: vec![
                row(
                    Id::CloudProvider,
                    "云候选来源",
                    "关闭时全部在本地完成，无任何网络请求",
                    Kind::Select(vec!["不启用".into(), "搜狗云".into(), "本地模型".into()]),
                    s,
                    true,
                ),
                toggle(
                    s,
                    Id::CloudPinyin,
                    "拼音串送云端",
                    "输入内容会离开本机，公共网络慎用",
                    cloud_on,
                ),
                toggle(
                    s,
                    Id::CloudNextWord,
                    "云端联想下一词",
                    "上屏后追加预测，超过超时时间就放弃",
                    cloud_on,
                ),
                row(
                    Id::CloudTimeout,
                    "请求超时",
                    "超过就直接回落本地候选",
                    Kind::Slider {
                        min: 50,
                        max: 600,
                        step: 10,
                        suffix: " ms",
                    },
                    s,
                    cloud_on,
                ),
                Row {
                    id: None,
                    gate: None,
                    title: String::new(),
                    desc: String::new(),
                    kind: Kind::Note {
                        text: "云端候选链路尚未接入；这些偏好先保存，接入后立即生效。".into(),
                    },
                    enabled: true,
                    value: Value::None,
                    gate_value: Value::None,
                },
            ],
        }],
    };
    let hotkeys = Pane {
        title: "快捷键".into(),
        desc: "点击键位后直接按下新按键即可替换；Backspace 清空停用，Esc 取消。".into(),
        groups: vec![
            Group {
                title: "全局".into(),
                note: "在任何程序中都生效".into(),
                rows: vec![hotkey_row(
                    s,
                    Id::PasteKey,
                    "粘贴面板",
                    "唤出剪贴板历史与常用短语，游戏里也能用",
                    true,
                    Some(Id::PasteEnabled),
                )],
            },
            Group {
                title: "内置键位".into(),
                note: "点击键位后按下新按键即可替换；Backspace 清空即停用，Esc 取消录制".into(),
                rows: vec![
                    hotkey_row(
                        s,
                        Id::HotkeyToggleLanguage,
                        "切换中英文（组合键）",
                        "默认 Ctrl + Shift + 空格，与 Shift 单击并行生效",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyShiftLanguage,
                        "Shift 单击切换中英文",
                        "单按一次 Shift 切换；想改用组合键时把它清空",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyToggleWidth,
                        "切换全角 / 半角",
                        "默认 Shift + 空格",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyPagePrev,
                        "上一页候选",
                        "组字时翻到上一页，默认减号（-）",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyPageNext,
                        "下一页候选",
                        "组字时翻到下一页，默认等号（=）",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyDigitPick,
                        "数字键选词",
                        "组字时按 1–9 依次选第 1–9 个候选，1 后按 0 选第 10 个；清空后数字直接上屏",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyCommitFirst,
                        "首选上屏",
                        "组字时直接上屏第一个候选，默认空格",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyCommitRaw,
                        "原样上屏拼音",
                        "组字时把输入的拼音原样送出，默认回车",
                        false,
                        None,
                    ),
                    hotkey_row(
                        s,
                        Id::HotkeyCancelComposition,
                        "取消组字",
                        "放弃当前组字，默认 Esc",
                        false,
                        None,
                    ),
                ],
            },
        ],
    };
    let stats = Pane {
        title: "统计".into(),
        desc: "本地输入统计：输入字数、上屏次数、打字速度与活跃热力图。".into(),
        groups: vec![Group {
            title: "统计".into(),
            note: "只存本地，不上传服务器".into(),
            rows: vec![
                toggle(
                    s,
                    Id::Stats,
                    "输入统计",
                    "记录字数、选词与上屏时间，用于优化排序与仪表盘",
                    true,
                ),
                row(
                    Id::SyncDevice,
                    "设备名称",
                    "统计里标识这台电脑，默认取计算机名；改名会把已有记录一并迁移，不产生重复设备",
                    Kind::Text {
                        placeholder: "计算机名",
                        secret: false,
                    },
                    s,
                    true,
                ),
                Row {
                    id: None,
                    gate: None,
                    title: String::new(),
                    desc: String::new(),
                    kind: Kind::Dashboard,
                    enabled: true,
                    value: Value::None,
                    gate_value: Value::None,
                },
            ],
        }],
    };
    let sync = Pane {
        title: "同步".into(),
        desc: "用自己的 Git 仓库在多台设备间合并配置、词库、学习记录与统计。".into(),
        groups: vec![sync_group(s, rt)],
    };
    let about = Pane {
        title: "关于".into(),
        desc: String::new(),
        groups: vec![
            Group {
                title: String::new(),
                note: String::new(),
                rows: vec![
                    Row {
                        id: None,
                        gate: None,
                        title: "项目介绍".into(),
                        desc: "本机优先的 Windows 中文输入法，支持用户词库与自有 Git 仓库同步。"
                            .into(),
                        kind: Kind::Path {
                            text: GITHUB_URL.into(),
                            buttons: vec![("打开 GitHub", Action::OpenGitHub)],
                        },
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                    Row {
                        id: None,
                        gate: None,
                        title: "DLZ-SRF 中文输入法".into(),
                        desc: format!(
                            "版本 {VERSION} · 引擎 srf-core · Windows 10/11 x64 · 词库 {dict_size}"
                        ),
                        kind: Kind::About,
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                    Row {
                        id: None,
                        gate: None,
                        title: "配置文件".into(),
                        desc: String::new(),
                        kind: Kind::Path {
                            text: rt.config_path.display().to_string(),
                            buttons: vec![
                                ("打开", Action::OpenConfig),
                                ("更改…", Action::PickConfigDir),
                            ],
                        },
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                    Row {
                        id: None,
                        gate: None,
                        title: "重启引擎".into(),
                        desc: "保存设置后自动重载；也可在此手动重启引擎".into(),
                        kind: Kind::Button {
                            label: "立即重启",
                            action: Action::RestartEngine,
                        },
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                    Row {
                        id: None,
                        gate: None,
                        title: "输入统计".into(),
                        desc: if rt.stats_today == 0 {
                            "今天还没有记录".into()
                        } else {
                            format!("今日 {} 字 · 累计 {} 字", rt.stats_today, rt.stats_total)
                        },
                        kind: Kind::Button {
                            label: "打开统计文件",
                            action: Action::OpenStats,
                        },
                        enabled: true,
                        value: Value::None,
                        gate_value: Value::None,
                    },
                ],
            },
            Group {
                title: "启动".into(),
                note: String::new(),
                rows: vec![
                    toggle(
                        s,
                        Id::Autostart,
                        "开机自启",
                        "登录后自动启动引擎、面板与托盘",
                        true,
                    ),
                    toggle(
                        s,
                        Id::TrayIcon,
                        "显示托盘图标",
                        "隐藏后仍可右键候选窗 →「设置」找回",
                        true,
                    ),
                    row(
                        Id::LogLevel,
                        "日志级别",
                        "排查问题时调到 debug，日常用 info",
                        Kind::Select(LOG_LEVELS.iter().map(|x| (*x).to_string()).collect()),
                        s,
                        true,
                    ),
                ],
            },
        ],
    };
    // 设置分类顺序：输入、外观、快捷键、词库、扩展、云输入、统计、同步，关于收尾。
    vec![
        input, appearance, hotkeys, dict, extensions, cloud, stats, sync, about,
    ]
}

/// 「短语与插件」页：扩展功能开关、日期/农历插件列表与编辑器、自定义短语列表与编辑器。
fn extensions_pane(s: &Settings, rt: &Runtime, draft: Option<&Draft>) -> Pane {
    Pane {
        title: "短语与插件".into(),
        desc: "自定义短语、日期/农历、拆字反查和英文词库，都能单独开关。".into(),
        groups: vec![
            Group {
                title: "扩展功能".into(),
                note: "开关改动保存后生效".into(),
                rows: vec![
                    toggle(
                        s,
                        Id::EnablePhrases,
                        "自定义短语",
                        "phrases.txt 里的短语在输入编码或其前缀时置顶出现",
                        true,
                    ),
                    toggle(
                        s,
                        Id::EnableDatePlugin,
                        "日期 / 农历插件",
                        "riqi / rq 等触发串生成日期与农历，候选固定排在第 3 位",
                        true,
                    ),
                    toggle(
                        s,
                        Id::EnableRadical,
                        "拆字 / 部件反查",
                        "输入 uu + 部件拼音查字，例如 uunvzi → 好",
                        true,
                    ),
                    toggle(
                        s,
                        Id::EnableEnDict,
                        "英文词库",
                        "英文前缀在候选末尾补全常见单词，例如 aban → abandon",
                        true,
                    ),
                ],
            },
            plugin_group(rt, draft),
            phrase_group(rt, draft),
        ],
    }
}

fn note_row(text: &str) -> Row {
    Row {
        id: None,
        gate: None,
        title: String::new(),
        desc: String::new(),
        kind: Kind::Note {
            text: text.to_string(),
        },
        enabled: true,
        value: Value::None,
        gate_value: Value::None,
    }
}

fn candidate_color_group(draft: Option<&Draft>) -> Group {
    let rows = if let Some(d @ Draft::Color(_)) = draft {
        vec![
            draft_text_row(
                DraftField::Color,
                "候选文字颜色",
                "支持 #RRGGBB、rgb(255, 128, 0)、hsl(30, 100%, 50%)；应用后实时预览",
                "#ECECF1",
                d,
            ),
            button_row(
                "应用颜色",
                "输入不合法时保留原颜色并提示原因",
                "应用",
                Action::SaveDraft,
            ),
            button_row("取消编辑", "保留当前候选颜色", "取消", Action::CancelDraft),
        ]
    } else {
        Vec::new()
    };
    Group {
        title: "自定义候选颜色".into(),
        note: String::new(),
        rows,
    }
}

fn button_row(title: &str, desc: &str, label: &'static str, action: Action) -> Row {
    Row {
        id: None,
        gate: None,
        title: title.to_string(),
        desc: desc.to_string(),
        kind: Kind::Button { label, action },
        enabled: true,
        value: Value::None,
        gate_value: Value::None,
    }
}

fn draft_text_row(
    field: DraftField,
    title: &str,
    desc: &str,
    placeholder: &'static str,
    draft: &Draft,
) -> Row {
    Row {
        id: None,
        gate: None,
        title: title.to_string(),
        desc: desc.to_string(),
        kind: Kind::DraftText { field, placeholder },
        enabled: true,
        value: Value::Text(draft.value(field)),
        gate_value: Value::None,
    }
}

fn plugin_group(rt: &Runtime, draft: Option<&Draft>) -> Group {
    let mut rows = Vec::new();
    if let Some(Draft::Plugin(_)) = draft {
        let d = draft.unwrap();
        rows.push(note_row(
            "正在编辑日期 / 农历插件。模板里可直接写系统变量，自定义变量同名时覆盖系统变量；\
             保存后立即写入 date_plugins.toml 并重启引擎。",
        ));
        rows.push(draft_text_row(
            DraftField::PluginName,
            "名称",
            "显示在列表里，也方便在插件文件里认出这一条",
            "公历日期",
            d,
        ));
        rows.push(draft_text_row(
            DraftField::PluginTriggers,
            "触发串",
            "输入的拼音完全等于其中任意一个时生成候选；多个用逗号或空格分隔",
            "riqi, rq",
            d,
        ));
        rows.push(draft_text_row(
            DraftField::PluginTemplate,
            "模板",
            "系统变量：{year} {month} {month2} {day} {day2} {week} {week_short} {date} {time} {hour2} {minute2} {second2} {lunar} {lunar_full} {ganzhi} {zodiac}",
            "{year}年{month}月{day}日",
            d,
        ));
        rows.push(draft_text_row(
            DraftField::PluginVars,
            "自定义变量",
            "名=值，用分号分隔，例如 问候=早上好; 农历月=冬月；模板里用 {问候} 或 $问候 引用",
            "问候=早上好; 另一项=值",
            d,
        ));
        rows.push(button_row(
            "保存插件",
            "校验并写入 date_plugins.toml，然后重启引擎立即生效",
            "保存插件",
            Action::SaveDraft,
        ));
        rows.push(button_row(
            "取消编辑",
            "放弃这次改动，返回插件列表",
            "取消",
            Action::CancelDraft,
        ));
    } else {
        rows.push(button_row(
            "新增日期 / 农历插件",
            "自己指定触发串、模板与自定义变量；可新增、修改、启停任意条",
            "新增插件",
            Action::AddPlugin,
        ));
        rows.push(button_row(
            "直接编辑插件文件",
            "用系统默认程序打开用户词库目录下的 date_plugins.toml",
            "打开文件",
            Action::EditPluginFile,
        ));
        if rt.date_plugins.is_empty() {
            rows.push(note_row(
                "还没有日期插件。点「新增插件」创建一条，或打开 date_plugins.toml 手工编辑。",
            ));
        }
        for (index, p) in rt.date_plugins.iter().enumerate() {
            let mut desc = format!("触发：{} · 模板：{}", p.triggers.join(", "), p.template);
            if !p.vars.is_empty() {
                let vars: Vec<String> = p.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
                desc.push_str(&format!(" · 变量：{}", vars.join("; ")));
            }
            rows.push(Row {
                id: None,
                gate: None,
                title: p.name.clone(),
                desc,
                kind: Kind::Plugin { index },
                enabled: true,
                value: Value::Bool(p.enabled),
                gate_value: Value::None,
            });
        }
        rows.push(note_row(
            "默认的「公历日期」和「公历短格式」由 riqi / rq 触发，结果固定插在候选第 3 位；\
             农历插件由 nongli / nl / lunar 触发。插件可逐条启用、编辑、删除，也能新增触发串。",
        ));
    }
    Group {
        title: "日期 / 农历插件".into(),
        note: "保存在用户词库目录的 date_plugins.toml".into(),
        rows,
    }
}

fn phrase_group(rt: &Runtime, draft: Option<&Draft>) -> Group {
    let mut rows = Vec::new();
    if let Some(Draft::Phrase(_)) = draft {
        let d = draft.unwrap();
        rows.push(note_row(
            "正在编辑自定义短语。文本与编码都不能为空；权重越大越靠前，同编码下完整命中优先。",
        ));
        rows.push(draft_text_row(
            DraftField::PhraseText,
            "短语文本",
            "选中后整条上屏的内容，例如 我的邮箱 someone@example.com",
            "上屏文本",
            d,
        ));
        rows.push(draft_text_row(
            DraftField::PhraseCode,
            "编码",
            "输入这个编码或其前缀时出现；可以不是合法拼音，例如 mail、u",
            "mail",
            d,
        ));
        rows.push(draft_text_row(
            DraftField::PhraseWeight,
            "权重",
            "数字，越大越靠前；默认 1",
            "1",
            d,
        ));
        rows.push(button_row(
            "保存短语",
            "写入 phrases.txt 并重启引擎，立即生效",
            "保存短语",
            Action::SaveDraft,
        ));
        rows.push(button_row(
            "取消编辑",
            "放弃这次改动，返回短语列表",
            "取消",
            Action::CancelDraft,
        ));
    } else {
        rows.push(button_row(
            "新增自定义短语",
            "支持任意编码前缀匹配；选中即整条上屏，候选置顶",
            "新增短语",
            Action::AddPhrase,
        ));
        rows.push(button_row(
            "直接编辑短语文件",
            "用系统默认程序打开用户词库目录下的 phrases.txt（制表符分隔：短语、编码、权重）",
            "打开文件",
            Action::EditPhrasesFile,
        ));
        if rt.phrases.is_empty() {
            rows.push(note_row(
                "还没有自定义短语。点「新增短语」创建一条，或打开 phrases.txt 手工编辑。",
            ));
        }
        for (index, p) in rt.phrases.iter().enumerate() {
            rows.push(Row {
                id: None,
                gate: None,
                title: p.text.clone(),
                desc: format!("编码 {} · 权重 {}", p.code, p.weight),
                kind: Kind::Phrase { index },
                enabled: true,
                value: Value::None,
                gate_value: Value::None,
            });
        }
        rows.push(note_row(
            "短语命中后排在普通候选最前面；与中文词同码时短语优先。修改会直接写入用户词库目录并自动重启引擎。",
        ));
    }
    Group {
        title: "自定义短语".into(),
        note: "保存在用户词库目录的 phrases.txt".into(),
        rows,
    }
}

/// 「词库」页的联网词库组（目前只有雾凇拼音 rime-ice）：接入入口或更新/删除行。
fn online_library_group(rt: &Runtime) -> Group {
    let mut rows = Vec::new();
    let has_rime = rt.libraries.iter().any(|m| m.updatable());
    if !has_rime {
        rows.push(Row {
            id: None,
            gate: None,
            title: "雾凇拼音（rime-ice）".into(),
            desc: "从 iDvel/rime-ice 拉取 cn_dicts 五份词典并转换成引擎词库，接入后可手动更新"
                .into(),
            kind: Kind::Button {
                label: "接入",
                action: Action::UpdateRimeIce,
            },
            enabled: true,
            value: Value::None,
            gate_value: Value::None,
        });
    }
    for (index, lib) in rt.libraries.iter().enumerate() {
        if !lib.updatable() {
            continue;
        }
        rows.push(library_row(index, lib));
    }
    Group {
        title: "在线词库".into(),
        note: "已接入词库 · 联网下载与更新，当前为雾凇拼音（rime-ice）".into(),
        rows,
    }
}

/// 「词库」页的离线词库组：本地导入的词库（.scel / 文本 / KVD），
/// 超过 [`OFFLINE_BOX_THRESHOLD`] 本时收进带独立滚动条的小框。
fn offline_library_group(rt: &Runtime) -> Group {
    let entries: Vec<(usize, &srf_engine::libraries::LibraryMeta)> = rt
        .libraries
        .iter()
        .enumerate()
        .filter(|(_, lib)| !lib.updatable())
        .collect();
    let mut rows = Vec::new();
    if entries.is_empty() {
        rows.push(Row {
            id: None,
            gate: None,
            title: String::new(),
            desc: String::new(),
            kind: Kind::Note {
                text: "还没有离线词库。点上方「导入第三方词库」的「选择文件…」导入单个词库，或「选择文件夹…」批量导入文件夹里的 .scel / .txt / .dict / .bdict / .kvd；每本词库都能单独启用、禁用、导出和删除。"
                    .into(),
            },
            enabled: true,
            value: Value::None,
            gate_value: Value::None,
        });
    } else if entries.len() > OFFLINE_BOX_THRESHOLD {
        let items = entries
            .iter()
            .map(|(index, lib)| LibraryItem {
                index: *index,
                name: lib.name.clone(),
                detail: lib.detail(),
                enabled: lib.enabled,
                updatable: lib.updatable(),
            })
            .collect();
        rows.push(Row {
            id: None,
            gate: None,
            title: String::new(),
            desc: String::new(),
            kind: Kind::LibraryBox { items },
            enabled: true,
            value: Value::None,
            gate_value: Value::None,
        });
    } else {
        for (index, lib) in &entries {
            rows.push(library_row(*index, lib));
        }
    }
    Group {
        title: "离线词库".into(),
        note: format!(
            "已接入词库 · 本地导入，共 {} 本，独立存放于用户词库目录的 dicts\\ 下",
            entries.len()
        ),
        rows,
    }
}

fn library_row(index: usize, lib: &srf_engine::libraries::LibraryMeta) -> Row {
    Row {
        id: None,
        gate: None,
        title: lib.name.clone(),
        desc: lib.detail(),
        kind: Kind::Library {
            index,
            updatable: lib.updatable(),
        },
        enabled: true,
        value: Value::Bool(lib.enabled),
        gate_value: Value::None,
    }
}

/// 「同步」页的账号同步组（GitHub / Gitee / GitLab / Gitea）。
fn sync_group(s: &Settings, rt: &Runtime) -> Group {
    let provider = s.sync.provider;
    let provider_name = provider.label();
    let token_text = if rt.sync.token_saved {
        "令牌已保存"
    } else {
        "令牌未保存"
    };
    let last = match &rt.sync.last_sync {
        Some(t) => {
            let commit: String = rt
                .sync
                .last_commit
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(8)
                .collect();
            if commit.is_empty() {
                format!("上次同步 {t}")
            } else {
                format!("上次同步 {t} · 提交 {commit}")
            }
        }
        None => "还没有同步过".to_string(),
    };
    let repo_line = if s.sync.repo.trim().is_empty() {
        "仓库未设置".to_string()
    } else {
        format!("仓库 {}", s.sync.repo.trim())
    };
    let note = format!(
        "{token_text} · {last} · {repo_line}。配置、用户词库、学习记录、统计与自建词库双向合并，\
         支持 GitHub / Gitee / GitLab / Gitea（Forgejo）；雾凇拼音（rime-ice）26 MB 不随同步上传，\
         新设备上点「更新」重新下载。"
    );
    let token_placeholder = match provider {
        srf_config::SyncProvider::GitHub => "github_pat_… 或 ghp_…",
        srf_config::SyncProvider::Gitee => "Gitee 私人令牌",
        srf_config::SyncProvider::GitLab => "glpat-… 或 Project Access Token",
        srf_config::SyncProvider::Gitea => "Gitea / Forgejo 访问令牌",
    };
    let token_desc = match provider {
        srf_config::SyncProvider::GitHub => {
            "Fine-grained token，对目标仓库有 Contents 读写；只在本机用 DPAPI 加密保存"
        }
        srf_config::SyncProvider::Gitee => {
            "私人令牌，需要 projects 读写出入权限；只在本机用 DPAPI 加密保存"
        }
        srf_config::SyncProvider::GitLab => {
            "Personal / Project Access Token，需要 api 或 write_repository 权限；只在本机用 DPAPI 加密保存"
        }
        srf_config::SyncProvider::Gitea => {
            "访问令牌，需要仓库读写出入权限；只在本机用 DPAPI 加密保存"
        }
    };
    let api_desc = format!(
        "留空使用默认地址 {}；自建 Gitea / GitLab 等填完整根地址（如 https://git.example.com/api/v1）",
        provider.default_api()
    );
    Group {
        title: format!("{provider_name} 账号同步"),
        note: "存到自己的仓库，多台设备双向合并；支持 GitHub / Gitee / GitLab / Gitea".into(),
        rows: vec![
            toggle(
                s,
                Id::SyncEnabled,
                "启用账号同步",
                "把配置、用户词库、学习记录、统计与自建导入词库存到自己的 git 仓库",
                true,
            ),
            row(
                Id::SyncProvider,
                "同步服务商",
                "GitHub / Gitee / GitLab / Gitea（Forgejo 选 Gitea 并填自建 API 地址）",
                Kind::Select(vec![
                    "GitHub".into(),
                    "Gitee".into(),
                    "GitLab".into(),
                    "Gitea / Forgejo".into(),
                ]),
                s,
                true,
            ),
            row(
                Id::SyncApiBase,
                "API 根地址",
                &api_desc,
                Kind::Text {
                    placeholder: provider.default_api(),
                    secret: false,
                },
                s,
                true,
            ),
            row(
                Id::SyncRepo,
                "同步仓库",
                "仓库路径 owner/repo，建议用私有仓库",
                Kind::Text {
                    placeholder: "owner/repo",
                    secret: false,
                },
                s,
                true,
            ),
            row(
                Id::SyncBranch,
                "分支",
                "默认 main；空仓库首次同步会自动创建",
                Kind::Text {
                    placeholder: "main",
                    secret: false,
                },
                s,
                true,
            ),
            row(
                Id::SyncToken,
                "访问令牌",
                token_desc,
                Kind::Text {
                    placeholder: token_placeholder,
                    secret: true,
                },
                s,
                true,
            ),
            toggle(
                s,
                Id::SyncAuto,
                "启动时自动同步",
                "引擎启动后在后台同步一次，拉到变化会自动重载",
                true,
            ),
            Row {
                id: None,
                gate: None,
                title: "立即同步".into(),
                desc: "拉取远端合并到本机，再把本机变化推送上去；合并前会把本机旧文件备份到 sync-backup"
                    .into(),
                kind: Kind::Button {
                    label: "立即同步",
                    action: Action::SyncNow,
                },
                enabled: true,
                value: Value::None,
                gate_value: Value::None,
            },
            Row {
                id: None,
                gate: None,
                title: "断开账号".into(),
                desc: format!("删除本机保存的访问令牌；不会删除 {provider_name} 仓库里的数据"),
                kind: Kind::Button {
                    label: "断开",
                    action: Action::SyncLogout,
                },
                enabled: true,
                value: Value::None,
                gate_value: Value::None,
            },
            Row {
                id: None,
                gate: None,
                title: String::new(),
                desc: String::new(),
                kind: Kind::Note { text: note },
                enabled: true,
                value: Value::None,
                gate_value: Value::None,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_categories_put_stats_after_cloud_and_sync_below_stats() {
        let s = Settings::default();
        let rt = Runtime::default();
        let panes = panes(&s, &rt);
        let titles: Vec<&str> = panes.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "输入与引擎",
                "候选窗外观",
                "快捷键",
                "词库",
                "短语与插件",
                "云输入",
                "统计",
                "同步",
                "关于"
            ]
        );
        assert!(
            titles
                .iter()
                .eq(crate::settings_window::paint::NAV_TITLES.iter()),
            "左侧导航标题必须与页面顺序一致"
        );

        let cloud = panes.iter().position(|p| p.title == "云输入").unwrap();
        let stats_index = panes.iter().position(|p| p.title == "统计").unwrap();
        assert_eq!(stats_index, cloud + 1, "统计页应紧跟在云输入下面");
        let stats = &panes[stats_index];
        assert_eq!(stats.groups.len(), 1, "统计页只保留统计组");
        assert_eq!(stats.groups[0].title, "统计");
        assert!(
            stats.groups[0].rows.iter().any(|r| r.id == Some(Id::Stats)),
            "统计组应在统计页里"
        );
        assert!(
            stats.groups.iter().all(|g| !g.title.contains("账号同步")),
            "账号同步不再放在统计页"
        );

        let sync_index = panes.iter().position(|p| p.title == "同步").unwrap();
        assert_eq!(sync_index, stats_index + 1, "同步页应紧跟在统计下面");
        let sync = &panes[sync_index];
        assert_eq!(sync.groups.len(), 1);
        assert!(
            sync.groups[0].title.ends_with("账号同步"),
            "同步页放账号同步组"
        );
        assert!(
            sync.groups[0]
                .rows
                .iter()
                .any(|r| r.id == Some(Id::SyncEnabled)),
            "同步页应有同步开关"
        );
        let dict = &panes[3];
        assert_eq!(dict.title, "词库");
        assert!(
            dict.groups.iter().all(|g| !g.title.contains("账号同步")),
            "词库页不再包含账号同步组"
        );

        let about = panes.last().unwrap();
        assert_eq!(about.title, "关于");
        let startup = about
            .groups
            .iter()
            .find(|g| g.title == "启动")
            .expect("关于页应有启动组");
        for id in [Id::Autostart, Id::TrayIcon, Id::LogLevel] {
            assert!(
                startup.rows.iter().any(|r| r.id == Some(id)),
                "{id:?} 应放在关于页的启动组"
            );
        }
    }

    #[test]
    fn about_pane_includes_project_introduction_and_repository_link() {
        let panes = panes(&Settings::default(), &Runtime::default());
        let about = panes.last().unwrap();
        let rows = &about.groups[0].rows;
        let intro = rows.iter().find(|row| row.title == "项目介绍").unwrap();
        assert!(intro.desc.contains("Windows 中文输入法"));
        match &intro.kind {
            Kind::Path { text, buttons } => {
                assert_eq!(text, "https://github.com/daliangzai/DLZ-SRF");
                assert!(buttons.contains(&("打开 GitHub", Action::OpenGitHub)));
            }
            _ => panic!("项目介绍应包含可打开的 GitHub 链接"),
        }
    }

    #[test]
    fn dashboard_helpers_format_ranges_and_share_text() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1,000");
        assert_eq!(format_count(1234567), "1,234,567");

        let mut s = Settings::default();
        s.stats.enabled = true;
        s.sync.device = "pc-a".into();
        let rt = Runtime::default();
        assert_eq!(dash_range(&rt, 0, "2026-12-29").0, "2026-12-23");
        assert_eq!(dash_range(&rt, 1, "2026-12-29").0, "2026-11-30");
        assert_eq!(dash_range(&rt, 2, "2026-12-29").0, "2025-12-30");
        // 没有任何记录时「自安装以来」退化成今天
        assert_eq!(
            dash_range(&rt, 3, "2026-12-29"),
            ("2026-12-29".into(), "2026-12-29".into())
        );

        let mut usage = srf_stats::Usage::default();
        usage.add("2026-12-28", "pc-a", 1200);
        usage.add("2026-12-29", "pc-a", 300);
        usage.add("2026-12-29", "pc-b", 200);
        let rt = Runtime {
            usage,
            ..Runtime::default()
        };
        assert_eq!(dash_range(&rt, 3, "2026-12-29").0, "2026-12-28");
        assert_eq!(dash_day_chars(&rt, "2026-12-29"), 500);
        let share = dash_share_text(&rt, 0, "2026-12-29");
        assert!(share.contains("最近7天"), "{share}");
        assert!(share.contains("1,700 字"), "{share}");
        assert!(share.contains("2026-12-23 ~ 2026-12-29"), "{share}");
    }

    #[test]
    fn every_id_roundtrips_through_defaults() {
        for id in Id::ALL {
            // 每个字段单独用一份默认配置：像「关掉订阅顺手关掉子开关」这种
            // 级联会污染同一份配置里后面几条的断言。
            let mut s = Settings::default();
            let v = get(&s, id);
            assert_ne!(v, Value::None, "{id:?} 没有对应的配置字段");
            set(&mut s, id, v.clone());
            assert_eq!(get(&s, id), v, "{id:?} 写进去读不回来");
        }
    }

    #[test]
    fn sync_provider_rows_update_and_switching_clears_api_base() {
        let mut s = Settings::default();
        // 默认 GitHub；选择 Gitee 后 API 基址清空、发给 UI 的状态跟着变。
        assert_eq!(get(&s, Id::SyncProvider), Value::Index(0));
        assert_eq!(get(&s, Id::SyncApiBase), Value::Text(String::new()));
        set(
            &mut s,
            Id::SyncApiBase,
            Value::Text("https://gitee.example.com/api/v5/".into()),
        );
        assert_eq!(s.sync.api_base, "https://gitee.example.com/api/v5");
        let before = get(&s, Id::SyncApiBase);
        set(&mut s, Id::SyncProvider, Value::Index(1));
        assert_eq!(s.sync.provider, srf_config::SyncProvider::Gitee);
        assert_eq!(get(&s, Id::SyncApiBase), Value::Text(String::new()));
        assert_ne!(get(&s, Id::SyncApiBase), before);
        // 再点一次同一个服务商不会清掉已填的 API 基址。
        set(
            &mut s,
            Id::SyncApiBase,
            Value::Text("https://g.example/api/v5".into()),
        );
        set(&mut s, Id::SyncProvider, Value::Index(1));
        assert_eq!(s.sync.api_base, "https://g.example/api/v5");
        set(&mut s, Id::SyncProvider, Value::Index(2));
        assert_eq!(s.sync.provider, srf_config::SyncProvider::GitLab);
        set(&mut s, Id::SyncProvider, Value::Index(3));
        assert_eq!(s.sync.provider, srf_config::SyncProvider::Gitea);
        // 越界索引回落到 GitHub
        set(&mut s, Id::SyncProvider, Value::Index(99));
        assert_eq!(s.sync.provider, srf_config::SyncProvider::GitHub);
    }

    #[test]
    fn library_group_lists_rime_and_local_libraries() {
        let mut s = Settings::default();
        s.dict.user_dir = std::env::temp_dir().join("srf-spec-libs-none");
        let rt = Runtime {
            libraries: vec![srf_engine::libraries::LibraryMeta {
                id: "rime-ice".into(),
                name: "雾凇拼音 rime-ice".into(),
                kind: "rime-ice".into(),
                entries: 100,
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let pane = &panes(&s, &rt)[3];
        let online = pane
            .groups
            .iter()
            .find(|g| g.title == "在线词库")
            .expect("词库页应在线词库组");
        assert_eq!(online.rows.len(), 1);
        assert!(matches!(
            online.rows[0].kind,
            Kind::Library {
                index: 0,
                updatable: true
            }
        ));
        assert_eq!(online.rows[0].value, Value::Bool(true));
        let offline = pane
            .groups
            .iter()
            .find(|g| g.title == "离线词库")
            .expect("词库页应有离线词库组");
        assert!(matches!(offline.rows[0].kind, Kind::Note { .. }));

        // 没有任何词库时：在线组给 rime-ice 接入入口，离线组给空状态说明
        let rt = Runtime {
            libraries: Vec::new(),
            ..Default::default()
        };
        let pane = &panes(&s, &rt)[3];
        let online = pane.groups.iter().find(|g| g.title == "在线词库").unwrap();
        assert!(matches!(
            online.rows[0].kind,
            Kind::Button {
                action: Action::UpdateRimeIce,
                ..
            }
        ));
        let offline = pane.groups.iter().find(|g| g.title == "离线词库").unwrap();
        assert!(matches!(offline.rows[0].kind, Kind::Note { .. }));

        // 离线词库不超过 10 本时逐行列出，超过 10 本收进独立滚动小框
        let make = |n: usize| Runtime {
            libraries: (0..n)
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
        let pane = &panes(&s, &make(OFFLINE_BOX_THRESHOLD))[3];
        let offline = pane.groups.iter().find(|g| g.title == "离线词库").unwrap();
        assert_eq!(offline.rows.len(), OFFLINE_BOX_THRESHOLD);
        assert!(
            offline
                .rows
                .iter()
                .all(|r| matches!(r.kind, Kind::Library { .. }))
        );
        let pane = &panes(&s, &make(OFFLINE_BOX_THRESHOLD + 1))[3];
        let offline = pane.groups.iter().find(|g| g.title == "离线词库").unwrap();
        assert_eq!(offline.rows.len(), 1);
        match &offline.rows[0].kind {
            Kind::LibraryBox { items } => {
                assert_eq!(items.len(), OFFLINE_BOX_THRESHOLD + 1);
                assert_eq!(items[0].index, 0);
                assert_eq!(items[3].index, 3);
                assert!(items[0].enabled);
            }
            _ => panic!("超过阈值后离线词库应使用 LibraryBox"),
        }
    }

    #[test]
    fn import_row_offers_single_file_and_folder_batch() {
        let s = Settings::default();
        let rt = Runtime::default();
        let pane = &panes(&s, &rt)[3];
        let row = pane
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .find(|r| r.title == "导入第三方词库")
            .expect("词库页应有导入第三方词库行");
        match &row.kind {
            Kind::Buttons { buttons } => {
                assert!(buttons.iter().any(|(label, action)| {
                    *label == "选择文件…" && *action == Action::ImportDict
                }));
                assert!(buttons.iter().any(|(label, action)| {
                    *label == "选择文件夹…" && *action == Action::ImportDictFolder
                }));
            }
            _ => panic!("导入第三方词库应是动作按钮行"),
        }
    }

    #[test]
    fn toggles_survive_a_round_trip() {
        let mut s = Settings::default();
        for id in [Id::MixedEn, Id::Punct, Id::Stats, Id::TrayIcon] {
            let before = get(&s, id);
            let flipped = match before {
                Value::Bool(v) => Value::Bool(!v),
                _ => panic!("{id:?} 不是开关"),
            };
            set(&mut s, id, flipped.clone());
            assert_eq!(get(&s, id), flipped);
            assert!(dirty_count(&s, &Settings::default()) >= 1);
        }
    }

    #[test]
    fn accent_palette_maps_back_to_index() {
        let mut s = Settings::default();
        for i in 0..ACCENT_SWATCHES.len() {
            set(&mut s, Id::Accent, Value::Index(i));
            assert_eq!(get(&s, Id::Accent), Value::Index(i));
        }
    }

    #[test]
    fn candidate_color_supports_formats_reset_and_dirty_tracking() {
        let saved = Settings::default();
        let mut s = saved.clone();
        for raw in ["#FF8000", "rgb(255,128,0)", "hsl(30,100%,50%)"] {
            set(&mut s, Id::CandidateColor, Value::Text(raw.into()));
            assert_eq!(
                s.appearance.candidate_color,
                Some(srf_config::Color::rgb(255, 128, 0))
            );
            assert_eq!(dirty_count(&s, &saved), 1);
        }
        set(&mut s, Id::CandidateColor, Value::Text("bad color".into()));
        assert_eq!(get(&s, Id::CandidateColor), Value::Text("#FF8000".into()));
        let raw = toml::to_string(&s).unwrap();
        let restored: Settings = toml::from_str(&raw).unwrap();
        assert_eq!(
            restored.appearance.candidate_color,
            s.appearance.candidate_color
        );
        set(&mut s, Id::CandidateColor, Value::Text(String::new()));
        assert_eq!(dirty_count(&s, &saved), 0);
    }

    #[test]
    fn cloud_off_forces_its_subtoggles_off() {
        let mut s = Settings::default();
        s.cloud.provider = CloudProvider::Sogou;
        s.cloud.pinyin = true;
        set(&mut s, Id::CloudProvider, Value::Index(0));
        assert!(!s.cloud.pinyin, "关闭云端时应顺手关掉送云端开关");
    }

    #[test]
    fn chip_removal_only_touches_that_rule() {
        let mut s = Settings::default();
        let mut rules = s.engine.fuzzy.clone();
        rules.remove(1);
        set(&mut s, Id::Fuzzy, Value::List(rules.clone()));
        assert_eq!(s.engine.fuzzy, rules);
        assert_eq!(s.engine.correction.len(), 5);
    }

    #[test]
    fn dirty_count_rises_with_each_changed_field() {
        let saved = Settings::default();
        let mut s = saved.clone();
        assert_eq!(dirty_count(&s, &saved), 0, "原样打开不该算改动");

        set(&mut s, Id::PageSize, Value::Int(5));
        assert_eq!(dirty_count(&s, &saved), 1);
        set(&mut s, Id::Opacity, Value::Int(70));
        assert_eq!(dirty_count(&s, &saved), 2);
        set(&mut s, Id::Punct, Value::Bool(false));
        assert_eq!(dirty_count(&s, &saved), 3);
        set(&mut s, Id::TrayIcon, Value::Bool(false));
        assert_eq!(dirty_count(&s, &saved), 4);

        // 改回原值就退出改动列表
        set(&mut s, Id::PageSize, get(&saved, Id::PageSize));
        assert_eq!(dirty_count(&s, &saved), 3);
    }

    #[test]
    fn sogou_sync_is_a_stored_choice() {
        let mut s = Settings::default();
        let before = get(&s, Id::SyncSogou);
        let Value::Bool(on) = before else {
            panic!("同步搜狗应该是开关");
        };
        set(&mut s, Id::SyncSogou, Value::Bool(!on));
        assert_eq!(get(&s, Id::SyncSogou), Value::Bool(!on));
        assert_eq!(s.dict.sync_from_sogou, !on);
    }

    #[test]
    fn extensions_pane_lists_plugins_phrases_and_shows_draft_editor() {
        use srf_engine::date::DatePlugin;
        use srf_engine::phrase::Phrase;
        let s = Settings::default();
        let mut rt = Runtime::default();
        rt.date_plugins = vec![DatePlugin {
            id: "date".into(),
            name: "公历日期".into(),
            enabled: true,
            triggers: vec!["riqi".into()],
            template: "{year}年{month}月{day}日".into(),
            vars: Default::default(),
        }];
        rt.phrases = vec![Phrase {
            text: "我的邮箱".into(),
            code: "mail".into(),
            weight: 5.0,
        }];
        let pane = &panes(&s, &rt)[4];
        assert_eq!(pane.title, "短语与插件");
        for id in [
            Id::EnablePhrases,
            Id::EnableDatePlugin,
            Id::EnableRadical,
            Id::EnableEnDict,
        ] {
            assert!(pane.groups[0].rows.iter().any(|r| r.id == Some(id)));
        }
        let plugins = &pane.groups[1];
        assert!(
            plugins
                .rows
                .iter()
                .any(|r| matches!(r.kind, Kind::Plugin { index: 0 }))
        );
        assert!(plugins.rows.iter().any(|r| matches!(
            r.kind,
            Kind::Button {
                action: Action::AddPlugin,
                ..
            }
        )));
        let phrases = &pane.groups[2];
        assert!(
            phrases
                .rows
                .iter()
                .any(|r| matches!(r.kind, Kind::Phrase { index: 0 }))
        );
        assert!(phrases.rows.iter().any(|r| matches!(
            r.kind,
            Kind::Button {
                action: Action::AddPhrase,
                ..
            }
        )));

        // 打开插件草稿：列表让位给编辑表单，字段以 DraftText 出现
        let draft = Draft::Plugin(PluginDraft::from_plugin(&rt.date_plugins[0]));
        let pane = &panes_with_draft(&s, &rt, Some(&draft))[4];
        let rows = &pane.groups[1].rows;
        for field in [
            DraftField::PluginName,
            DraftField::PluginTriggers,
            DraftField::PluginTemplate,
            DraftField::PluginVars,
        ] {
            assert!(
                rows.iter()
                    .any(|r| matches!(r.kind, Kind::DraftText { field: f, .. } if f == field))
            );
        }
        assert!(rows.iter().any(|r| matches!(
            r.kind,
            Kind::Button {
                action: Action::SaveDraft,
                ..
            }
        )));
        assert!(!rows.iter().any(|r| matches!(r.kind, Kind::Plugin { .. })));

        // 草稿字段读写往返
        let mut d = Draft::Plugin(PluginDraft::new_custom());
        d.set_value(DraftField::PluginTriggers, "a, b".into());
        assert_eq!(d.value(DraftField::PluginTriggers), "a, b");
        let mut d = Draft::Phrase(PhraseDraft::new_custom());
        d.set_value(DraftField::PhraseCode, "mail".into());
        assert_eq!(d.value(DraftField::PhraseCode), "mail");
        assert_eq!(d.value(DraftField::PluginName), "");
    }

    #[test]
    fn panes_cover_every_adjustable_field() {
        let s = Settings::default();
        let rt = Runtime::default();
        let mut seen = Vec::new();
        for mode in [BackdropMode::Blur, BackdropMode::Refraction] {
            let mut settings = s.clone();
            settings.appearance.mode = mode;
            for p in panes(&settings, &rt) {
                for g in p.groups {
                    for r in g.rows {
                        if let Some(id) = r.id {
                            seen.push(id);
                        }
                        if let Some(gate) = r.gate {
                            seen.push(gate);
                        }
                    }
                }
            }
        }
        for id in Id::ALL {
            assert!(seen.contains(&id), "{id:?} 在界面上没有入口");
        }
    }

    #[test]
    fn blur_type_switch_keeps_independent_parameters() {
        let mut s = Settings::default();
        let rt = Runtime::default();
        set(&mut s, Id::BlurRadius, Value::Int(37));
        set(&mut s, Id::Backdrop, Value::Index(3));
        set(&mut s, Id::GlassBlur, Value::Int(4));
        set(&mut s, Id::GlassRefraction, Value::Int(12));
        set(&mut s, Id::GlassHighlight, Value::Int(70));
        let rows = &panes(&s, &rt)[1].groups[2].rows;
        assert!(rows.iter().any(|r| r.id == Some(Id::GlassRefraction)));
        assert!(!rows.iter().any(|r| r.id == Some(Id::BlurRadius)));
        set(&mut s, Id::Backdrop, Value::Index(0));
        assert_eq!(get(&s, Id::BlurRadius), Value::Int(37));
        assert_eq!(get(&s, Id::GlassRefraction), Value::Int(12));
        let rows = &panes(&s, &rt)[1].groups[2].rows;
        assert!(rows.iter().any(|r| r.id == Some(Id::BlurRadius)));
        assert!(!rows.iter().any(|r| r.id == Some(Id::GlassRefraction)));
    }

    #[test]
    fn advanced_effect_has_four_steps_and_a_small_note() {
        let mut s = Settings::default();
        let rt = Runtime::default();
        let rows = &panes(&s, &rt)[1].groups[3].rows;
        let idx = rows
            .iter()
            .position(|r| r.id == Some(Id::AdvancedEffect))
            .expect("动态背景组应有高级效果");
        match &rows[idx].kind {
            Kind::Seg(labels) => assert_eq!(*labels, ["关", "低", "高", "极致"]),
            _ => panic!("高级效果应为四挡分段控件"),
        }
        assert!(rows[idx].desc.contains("30") && rows[idx].desc.contains("180"));
        assert!(
            matches!(rows.get(idx + 1).map(|r| &r.kind), Some(Kind::Note { text }) if text.contains("再次确认")),
            "高级效果下方应有一行小字说明"
        );
        assert_eq!(get(&s, Id::AdvancedEffect), Value::Index(0));
        for (index, effect) in [
            (0, AdvancedEffect::Off),
            (1, AdvancedEffect::Low),
            (2, AdvancedEffect::High),
            (3, AdvancedEffect::Ultra),
        ] {
            set(&mut s, Id::AdvancedEffect, Value::Index(index));
            assert_eq!(s.appearance.advanced_effect, effect);
            assert_eq!(get(&s, Id::AdvancedEffect), Value::Index(index));
        }
        assert_eq!(ADVANCED_EFFECT_ULTRA, 3);
        assert!(!ADVANCED_EFFECT_CONFIRM.is_empty());

        // 纯色模式没有背景可算，高级效果置灰但仍显示当前档位。
        set(&mut s, Id::Backdrop, Value::Index(2));
        let rows = &panes(&s, &rt)[1].groups[3].rows;
        let advanced = rows
            .iter()
            .find(|r| r.id == Some(Id::AdvancedEffect))
            .unwrap();
        assert!(!advanced.enabled);
        set(&mut s, Id::Backdrop, Value::Index(0));
        let rows = &panes(&s, &rt)[1].groups[3].rows;
        let advanced = rows
            .iter()
            .find(|r| r.id == Some(Id::AdvancedEffect))
            .unwrap();
        assert!(advanced.enabled);
    }

    #[test]
    fn appearance_material_options_are_grouped_by_category() {
        let s = Settings::default();
        let rt = Runtime::default();
        let pane = &panes(&s, &rt)[1];
        let titles: Vec<&str> = pane.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "实时预览",
                "主题",
                "背景材质",
                "动态背景",
                "透明度与边框",
                "字体与布局"
            ]
        );
        let ids =
            |i: usize| -> Vec<Id> { pane.groups[i].rows.iter().filter_map(|r| r.id).collect() };
        assert_eq!(
            ids(2),
            vec![Id::Backdrop, Id::BlurRadius],
            "背景材质组只放抓屏与模糊参数"
        );
        assert_eq!(ids(3), vec![Id::AdvancedEffect], "动态背景单独成组");
        assert_eq!(
            ids(4),
            vec![Id::Opacity, Id::Corner, Id::Border, Id::Separator],
            "透明度与边框单独成组"
        );
    }
}
