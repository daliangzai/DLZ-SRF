//! DLZ-SRF 配置模型。
//!
//! 设计原则：默认值等于用户当前搜狗 13.10 的实测状态，所以首次启动不需要调任何开关。
//! 每一个可关闭的功能都在这里有一个字段，UI 直接反射这个结构。

pub mod color;

pub use color::{Color, Hotkey, Modifiers, Vk};

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 候选窗背景渲染方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackdropMode {
    /// 纯色填充，零 GPU 开销。低配/远程桌面用。
    Solid,
    /// 抓取候选窗背后的屏幕区域，在 CPU 上柔化背景。
    #[default]
    Blur,
    /// DWM 原生磨砂。开销最低，但在 build 26200 上可能被系统削弱。
    Acrylic,
    /// 候选窗桌面快照的边缘位移采样与高光（液态玻璃）。
    Refraction,
}

impl BackdropMode {
    /// 该模式是否需要背景合成。只有 solid 直接绘制纯色。
    pub const fn uses_gpu(self) -> bool {
        !matches!(self, Self::Solid)
    }

    /// 折射不可用时实际生效的模式。
    pub const fn effective(self, refraction_available: bool) -> Self {
        match self {
            Self::Refraction if !refraction_available => Self::Blur,
            other => other,
        }
    }
}

/// 云服务提供方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    #[default]
    None,
    Sogou,
    Local,
}

/// 候选窗高级效果：背景动态重算的频率档位。
///
/// `Off` 保持静态背景，只在候选窗呼出或尺寸变化时计算一次；其余档位在候选窗
/// 显示期间按对应帧率重新抓屏并模糊，让背后的桌面内容实时透出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AdvancedEffect {
    /// 关：仅触发候选框时计算一次。
    #[default]
    Off,
    /// 低：每秒 30 次。
    Low,
    /// 高：每秒 60 次。
    High,
    /// 极致：每秒 180 次（需二次确认）。
    Ultra,
}

impl AdvancedEffect {
    /// 每秒重算次数；`Off` 返回 0。
    pub const fn fps(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Low => 30,
            Self::High => 60,
            Self::Ultra => 180,
        }
    }

    /// 定时器间隔（毫秒）；`Off` 返回 0 表示不启动定时器。
    pub const fn interval_ms(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Low => 33,
            Self::High => 16,
            Self::Ultra => 5,
        }
    }

    /// 是否需要在候选窗显示期间持续重算背景。
    pub const fn is_dynamic(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// 一份主题配色。深色与浅色各一份，跟随系统时按注册表切换。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    /// 候选窗背景底色，alpha 决定透明度。
    pub background: Color,
    /// 候选文字颜色。留空则按背景亮度自动选黑或白。
    pub foreground: Option<Color>,
    /// 首个候选/选中项的高亮色。
    pub accent: Color,
    /// 拼音串（composition）颜色。
    pub composition: Color,
    /// 边框高光颜色，给玻璃质感用。
    pub border: Color,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            background: Color::rgba(28, 28, 30, 0.85),
            foreground: None,
            accent: Color::rgb(10, 132, 255),
            composition: Color::rgba(235, 235, 245, 0.63),
            border: Color::rgba(255, 255, 255, 0.15),
        }
    }

    pub fn light() -> Self {
        Self {
            background: Color::rgba(250, 250, 252, 0.85),
            foreground: None,
            accent: Color::rgb(0, 122, 255),
            composition: Color::rgba(60, 60, 67, 0.59),
            border: Color::rgba(0, 0, 0, 0.11),
        }
    }

    pub fn is_dark(&self) -> bool {
        self.background.luminance() < 0.35
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

/// 外观。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub mode: BackdropMode,
    /// 跟随系统深色/浅色模式实时切换主题。
    pub follow_system_theme: bool,
    /// 不跟随时强制使用的深浅色。`None` 视同深色（历史行为）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_dark: Option<bool>,
    /// 全局背景不透明度，乘到主题 background 的 alpha 上。1.0 = 完全按主题。
    pub opacity: f32,
    /// 高斯模糊半径（像素）。0 表示不模糊。
    pub blur_radius: f32,
    /// 液态玻璃背景的柔化半径，与常规模糊分别保存。
    #[serde(default = "default_glass_blur")]
    pub glass_blur_radius: f32,
    /// 液态玻璃边缘折射强度（像素）。
    #[serde(default = "default_glass_refraction")]
    pub glass_refraction: f32,
    /// 液态玻璃边缘高光强度（百分比）。
    #[serde(default = "default_glass_highlight")]
    pub glass_highlight: f32,
    /// 模糊效果总开关。关掉后即使 mode = blur 也按 solid 渲染。
    pub enable_blur: bool,
    /// 液态玻璃折射效果开关。
    pub enable_refraction: bool,
    /// 高级效果：候选窗显示期间动态重算背景的档位，默认关（静态计算）。
    pub advanced_effect: AdvancedEffect,
    pub corner_radius: f32,
    /// 所有候选统一使用的文字颜色；未指定时跟随主题前景色。
    pub candidate_color: Option<Color>,
    /// 候选框里候选文字的字体。空串表示**跟随全局字体**，这是默认状态——
    /// 改了全局字体，候选框跟着一起变，用户不必两处各设一遍。
    pub font_family: String,
    /// 全局界面字体：设置窗、拼音条、粘贴面板、托盘、候选窗的编号与页码都用它。
    ///
    /// 老配置里没有这一项，反序列化时补默认值而不是留空——留空会让
    /// `CreateFontW` 拿到空字族名，GDI 挑一个不可预期的替代字体。
    #[serde(default = "default_ui_family")]
    pub ui_family: String,
    pub font_size: f32,
    /// 候选窗外边框。背景模糊在浅色桌面上边界会糊进桌面，描一圈细线才看得出
    /// 窗口到哪为止。
    pub border: bool,
    /// 候选词之间的浅色分隔线（横排时是竖线）。不顶到上下边缘，只用来分开词。
    pub separator: bool,
    pub dark: Theme,
    pub light: Theme,
}

/// 全局界面字体的默认值。装机自带的 MiSans 笔形干净，中英混排也不突兀。
pub fn default_ui_family() -> String {
    "MiSans".into()
}

/// 引入「全局字体」之前，候选字体的默认值。迁移老配置时用它判断这一项
/// 究竟是用户选的还是当年自动填的。
pub const LEGACY_FONT_FAMILY: &str = "Microsoft YaHei UI";

fn default_glass_blur() -> f32 {
    3.0
}
fn default_glass_refraction() -> f32 {
    8.0
}
fn default_glass_highlight() -> f32 {
    50.0
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: BackdropMode::Blur,
            follow_system_theme: true,
            fixed_dark: None,
            opacity: 1.0,
            blur_radius: 24.0,
            glass_blur_radius: default_glass_blur(),
            glass_refraction: default_glass_refraction(),
            glass_highlight: default_glass_highlight(),
            enable_blur: true,
            enable_refraction: false,
            advanced_effect: AdvancedEffect::Off,
            corner_radius: 10.0,
            candidate_color: None,
            font_family: String::new(),
            ui_family: default_ui_family(),
            font_size: 18.0,
            border: true,
            separator: true,
            dark: Theme::dark(),
            light: Theme::light(),
        }
    }
}

impl Appearance {
    /// 单一主题色；保留旧 candidate_color 字段作为自定义主题色的兼容存储。
    pub fn accent_color(&self, system_dark: bool) -> Color {
        self.candidate_color
            .unwrap_or(self.theme(system_dark).accent)
    }
    /// 候选文字实际用的字族名。
    ///
    /// 「候选字体」空着就是跟随全局字体；全局字体也空着（老配置理论上可能出现）
    /// 再退到产品默认值，保证永远不把空串交给 GDI。
    pub fn candidate_family(&self) -> &str {
        let candidate = self.font_family.trim();
        if !candidate.is_empty() {
            return candidate;
        }
        let ui = self.ui_family.trim();
        if !ui.is_empty() {
            return ui;
        }
        "MiSans"
    }

    /// 当前应使用的主题。
    pub fn theme(&self, system_dark: bool) -> &Theme {
        let dark = if self.follow_system_theme {
            system_dark
        } else {
            self.fixed_dark.unwrap_or(true)
        };
        if dark { &self.dark } else { &self.light }
    }

    /// 背景最终 alpha：主题 alpha × 全局不透明度。
    pub fn background(&self, system_dark: bool) -> Color {
        let mut bg = self.theme(system_dark).background;
        bg.a = (bg.a * self.opacity).clamp(0.0, 1.0);
        bg
    }

    /// 按开关决定实际渲染模式。
    pub fn effective_mode(&self, refraction_available: bool) -> BackdropMode {
        let mode = if self.enable_blur {
            self.mode
        } else {
            BackdropMode::Solid
        };
        let mode = if self.enable_refraction {
            mode
        } else if mode == BackdropMode::Refraction {
            BackdropMode::Blur
        } else {
            mode
        };
        mode.effective(refraction_available)
    }
}

/// 引擎。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Engine {
    /// 左右键：false 移动拼音光标，true 移动候选选中项。
    pub arrows_select_candidate: bool,
    /// 每页候选数。搜狗实测值 9。
    pub page_size: usize,
    /// 模糊音规则，`原=替` 形式。默认值来自本机 `MoHuYin.ini`。
    pub fuzzy: Vec<String>,
    pub enable_fuzzy: bool,
    /// 智能纠错规则。默认值来自本机 `Correction.ini`。
    ///
    /// 规则本身只覆盖「拼写变体」（`uen=un`、`gn=ng`）。打开开关后引擎还会
    /// 自己猜四种常见笔误：相邻字母打反、连按两下、打错成相邻键、漏打一个字母。
    pub correction: Vec<String>,
    pub enable_correction: bool,
    /// 词频学习（记录你选了哪个候选）。
    pub enable_learning: bool,
    /// 自动造词。
    pub enable_auto_phrase: bool,
    /// 中英混输：拼音串里夹英文时不出候选转换。
    pub enable_mixed_en: bool,
    /// 中文标点：中文状态下的 `,` `。` `；` 等直接出全角。搜狗默认开。
    pub chinese_punct: bool,
    /// 全角模式：英文状态下字母数字符号都出全角。搜狗默认半角，`Shift+Space` 切换。
    pub full_width: bool,
    /// 全角模式下让数字与符号继续按半角输出，只有字母跟着全角。
    /// 中文状态空闲时打数字本来就走候选选词或半角数字，这个开关主要管全角英文状态。
    pub half_width_digits: bool,
    /// 词级语言模型（Rime octagram `.gram`）在整句打分里的话语权。
    ///
    /// 增量语义是「命中搭配比不命中好多少」，一个强搭配大约 10~14，常见搭配 3~8。
    /// 取 0 关闭，取 1 时语言模型与词频平起平坐。
    pub grammar_weight: f32,
    /// 拆字/部件反查：输入 `uu` + 部件拼音查字。
    pub enable_radical: bool,
    /// 日期/农历插件：按 `date_plugins.toml` 的模板生成候选，固定在第 3 位。
    pub enable_date_plugin: bool,
    /// 自定义短语：`phrases.txt` 里的短语置顶候选。
    pub enable_phrases: bool,
    /// 英文词库：给英文前缀补全常见单词。
    pub enable_en_dict: bool,
    /// 引擎空闲多少秒后退出、释放词库占用的内存；下次按键由 TIP 自动重新拉起。
    ///
    /// 0 表示常驻不退出。默认 30 分钟：既能在长时间不用时归还内存，
    /// 又不影响连续使用；重启加载主词库约 1 秒。
    #[serde(default = "default_idle_exit_secs")]
    pub idle_exit_secs: u64,
}

fn default_idle_exit_secs() -> u64 {
    1800
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            arrows_select_candidate: false,
            page_size: 9,
            fuzzy: vec![
                "zh=z".into(),
                "ch=c".into(),
                "sh=s".into(),
                "ing=in".into(),
                "ang=an".into(),
                "eng=en".into(),
                "v=u".into(),
            ],
            enable_fuzzy: true,
            correction: vec![
                "gn=ng".into(),
                "uen=un".into(),
                "iou=iu".into(),
                "uei=ui".into(),
                "mg=ng".into(),
            ],
            enable_correction: true,
            enable_learning: true,
            enable_auto_phrase: true,
            enable_mixed_en: true,
            chinese_punct: true,
            full_width: false,
            half_width_digits: false,
            grammar_weight: 1.0,
            enable_radical: true,
            enable_date_plugin: true,
            enable_phrases: true,
            enable_en_dict: true,
            idle_exit_secs: default_idle_exit_secs(),
        }
    }
}

impl Engine {
    /// 解析模糊音规则为 `(展开, 压缩)` 对。格式错误的条目记日志后跳过，不阻塞启动。
    pub fn fuzzy_pairs(&self) -> Vec<(String, String)> {
        if !self.enable_fuzzy {
            return Vec::new();
        }
        parse_pairs(&self.fuzzy, "fuzzy")
    }

    pub fn correction_pairs(&self) -> Vec<(String, String)> {
        if !self.enable_correction {
            return Vec::new();
        }
        parse_pairs(&self.correction, "correction")
    }
}

fn parse_pairs(items: &[String], what: &str) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item.split_once('=') {
            Some((a, b)) if !a.trim().is_empty() && !b.trim().is_empty() => {
                out.push((a.trim().to_string(), b.trim().to_string()));
            }
            _ => tracing::warn!(rule = %item, kind = what, "规则格式应为 `a=b`，已跳过"),
        }
    }
    out
}

/// 云服务。默认全关：用户的搜狗本来就是 `EnableCloudRequest=0`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Cloud {
    pub provider: CloudProvider,
    /// 云拼音总开关。
    pub pinyin: bool,
    /// 云端下一词预测。
    pub next_word: bool,
    /// 单次查询超时（毫秒）。超过就只用本地候选。
    pub timeout_ms: u32,
    /// 本地模型的重复惩罚等参数留给 provider 自己。
    pub local_model_path: Option<PathBuf>,
}

impl Default for Cloud {
    fn default() -> Self {
        Self {
            provider: CloudProvider::None,
            pinyin: false,
            next_word: false,
            // 300ms 是「一次敲键内能接受的最长等待」：超过它候选窗会闪，
            // 不如直接回落本地。引擎目前没接云端，这个值只作为界面初值。
            timeout_ms: 300,
            local_model_path: None,
        }
    }
}

impl Cloud {
    pub fn any_enabled(&self) -> bool {
        self.provider != CloudProvider::None && (self.pinyin || self.next_word)
    }
}

/// 词库。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Dict {
    /// 细胞词库订阅开关。
    pub cell_subscribe: bool,
    /// 自动下载新细胞词库。
    pub cell_auto_download: bool,
    /// 自动生效。false 表示下载后需要手动点「启用」。
    pub cell_auto_activate: bool,
    /// 搜狗词库手动同步开关（不做静默更新）。
    pub sync_from_sogou: bool,
    /// 已安装词库目录。
    pub dir: PathBuf,
    /// 用户词库路径。
    pub user_dir: PathBuf,
}

impl Default for Dict {
    fn default() -> Self {
        let root = Settings::root_dir();
        Self {
            cell_subscribe: false,
            cell_auto_download: true,
            cell_auto_activate: false,
            sync_from_sogou: false,
            // 安装器把主词库快照和语言模型放在 <安装目录>\data
            dir: root.join("data"),
            user_dir: root.join("user"),
        }
    }
}

/// 排序。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Rank {
    /// 时间感知：早晚用不同词频。
    pub time_aware: bool,
    /// 应用感知：按前台进程调排序策略。
    pub app_aware: bool,
    /// 长句模式：一次输入整句候选。
    pub long_sentence: bool,
    /// 本地小模型重排。只在句末触发。
    pub local_rerank: bool,
}

impl Default for Rank {
    fn default() -> Self {
        Self {
            time_aware: true,
            app_aware: false,
            long_sentence: true,
            local_rerank: false,
        }
    }
}

/// 界面。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    /// 拼音串与候选分两个窗口显示。
    pub split_composition: bool,
    /// 候选窗横向/纵向。
    pub horizontal: bool,
    /// 显示页码。
    pub show_page_hint: bool,
    /// 候选槽插件目录。空表示不加载插件。
    pub plugin_dir: Option<PathBuf>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            split_composition: false,
            horizontal: true,
            show_page_hint: true,
            plugin_dir: None,
        }
    }
}

/// 本地统计。全部写本地，不上报。
///
/// 只有一个总开关：打开就同时记每日字数、上屏次数和打字速度。
/// 早先还分过「记录速度」「记录每日字数」两个小开关，实际用起来没人会只关掉其中一个，
/// 留着反而让人以为关了就能少写点什么。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Stats {
    pub enabled: bool,
}

/// 热键。所有内置键位都可以改绑；写成空串即停用对应键位。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    /// 游戏/反作弊环境的兜底输入面板。
    pub paste_panel: Hotkey,
    pub paste_panel_enabled: bool,
    /// 中英文切换（组合键）。Shift 单击是主路径，这里留给「不要 Shift 单击」的场景。
    pub toggle_language: Hotkey,
    /// Shift 单击切换中英文。默认就是单按一次 Shift。
    pub shift_language: Hotkey,
    /// 全角/半角切换。搜狗默认 `Shift+Space`。
    pub toggle_width: Hotkey,
    /// 候选翻页。
    pub page_prev: Hotkey,
    pub page_next: Hotkey,
    /// 数字键选词。默认 `1`，非空时主键盘 1–9 依次选第 1–9 个候选。
    pub digit_pick: Hotkey,
    /// 组字时首选上屏，默认空格。
    pub commit_first: Hotkey,
    /// 组字时原样上屏拼音，默认回车。
    pub commit_raw: Hotkey,
    /// 取消组字，默认 Esc。
    pub cancel_composition: Hotkey,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            paste_panel: Hotkey::default(),
            paste_panel_enabled: true,
            toggle_language: Hotkey {
                modifiers: Modifiers::CONTROL | Modifiers::SHIFT,
                key: Vk(0x20),
            },
            // Shift 单击切中英：搜狗用户最根深蒂固的手感
            shift_language: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x10),
            },
            // 搜狗用户按了十几年的组合：Shift+Space 切全角/半角
            toggle_width: Hotkey {
                modifiers: Modifiers::SHIFT,
                key: Vk(0x20),
            },
            page_prev: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0xBD),
            },
            page_next: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0xBB),
            },
            digit_pick: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x31),
            },
            commit_first: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x20),
            },
            commit_raw: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x0D),
            },
            cancel_composition: Hotkey {
                modifiers: Modifiers::NONE,
                key: Vk(0x1B),
            },
        }
    }
}

/// 应用级。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    pub autostart: bool,
    /// 通知区托盘图标。
    ///
    /// 关掉之后设置界面还有入口：右键候选窗 →「设置」。这个开关是给
    /// 通知区洁癖准备的——图标本身只干「打开设置」这一件事。
    pub tray_icon: bool,
    /// 日志级别，直接喂给 `RUST_LOG`。
    pub log_level: String,
    /// 拒绝注入的进程名，如游戏与密码框。空表示不加限制。
    pub blocklist: Vec<String>,
}

impl Default for App {
    fn default() -> Self {
        Self {
            // 默认登录自启：TSF 只在宿主进程激活输入法时才拉起引擎，
            // 登录后到第一次点进文本框之间有一段「切得过去但打不出字」的空窗。
            autostart: true,
            tray_icon: true,
            log_level: "info".into(),
            blocklist: Vec::new(),
        }
    }
}

/// 同步服务商：GitHub、Gitee、GitLab、Gitea（含 Forgejo）。
///
/// 配置里写成小写字符串（`provider = "github"`）；旧配置没有这个字段时取 GitHub。
/// 读到无法识别的值时回落到 GitHub，避免一个拼写错误让整份配置加载失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncProvider {
    #[default]
    GitHub,
    Gitee,
    GitLab,
    Gitea,
}

impl SyncProvider {
    pub const ALL: [SyncProvider; 4] = [
        SyncProvider::GitHub,
        SyncProvider::Gitee,
        SyncProvider::GitLab,
        SyncProvider::Gitea,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "github" => Some(Self::GitHub),
            "gitee" => Some(Self::Gitee),
            "gitlab" => Some(Self::GitLab),
            "gitea" | "forgejo" => Some(Self::Gitea),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Gitee => "gitee",
            Self::GitLab => "gitlab",
            Self::Gitea => "gitea",
        }
    }

    /// 界面与错误提示里的名字。
    pub fn label(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::Gitee => "Gitee",
            Self::GitLab => "GitLab",
            Self::Gitea => "Gitea",
        }
    }

    /// 默认 API 根地址（末尾不带斜杠）。
    pub fn default_api(self) -> &'static str {
        match self {
            Self::GitHub => "https://api.github.com",
            Self::Gitee => "https://gitee.com/api/v5",
            Self::GitLab => "https://gitlab.com/api/v4",
            Self::Gitea => "https://gitea.com/api/v1",
        }
    }

    /// 命令行 `srf sync login` 没给 `--token` 时读取的环境变量名。
    pub fn token_env(self) -> &'static str {
        match self {
            Self::GitHub => "GITHUB_TOKEN",
            Self::Gitee => "GITEE_TOKEN",
            Self::GitLab => "GITLAB_TOKEN",
            Self::Gitea => "GITEA_TOKEN",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }
}

impl Serialize for SyncProvider {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for SyncProvider {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(Self::parse(&value).unwrap_or_default())
    }
}

/// 账号同步：把配置、用户词库与导入词库存到自己的一个 git 仓库里。
///
/// 支持 GitHub、Gitee、GitLab、Gitea（含 Forgejo）。`api_base` 留空时用服务商的
/// 默认 API 根地址，自建实例可填完整地址（如 `https://git.example.com/api/v1`）。
/// 令牌只在本机用 DPAPI 加密保存（`.srf-sync/token`），不进 `config.toml`；
/// `token` 字段标了 `serde(skip)`，只给设置界面和内存里的 `Settings` 传递用。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Sync {
    pub enabled: bool,
    /// 同步服务商，旧配置缺省为 GitHub。
    pub provider: SyncProvider,
    /// 自定义 API 根地址；留空用 `provider.default_api()`。
    pub api_base: String,
    /// `owner/repo`。
    pub repo: String,
    pub branch: String,
    /// 引擎启动时自动同步一次。
    pub auto: bool,
    /// 提交信息里标注是哪台设备改的（不同步到其他设备）。
    pub device: String,
    #[serde(skip)]
    pub token: String,
}

impl Default for Sync {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: SyncProvider::GitHub,
            api_base: String::new(),
            repo: String::new(),
            branch: "main".into(),
            auto: true,
            device: default_device_name(),
            token: String::new(),
        }
    }
}

/// 默认设备名：计算机名（`COMPUTERNAME`），拿不到时退回 `windows`。
pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "windows".into())
}

/// 校验设备名：去掉首尾空白后非空、不超过 32 个字符、不含控制字符。
/// 设备名用作统计数据的键，改它的时候还会同步重命名已有记录，避免出现重复设备。
pub fn validate_device_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("设备名不能为空".into());
    }
    if name.chars().count() > 32 {
        return Err("设备名最多 32 个字符".into());
    }
    if name.chars().any(char::is_control) {
        return Err("设备名不能包含换行或控制字符".into());
    }
    Ok(name.to_string())
}

/// 根配置。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    #[serde(default)]
    pub app: App,
    #[serde(default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub engine: Engine,
    #[serde(default)]
    pub cloud: Cloud,
    #[serde(default)]
    pub dict: Dict,
    #[serde(default)]
    pub rank: Rank,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default)]
    pub stats: Stats,
    #[serde(default)]
    pub hotkeys: Hotkeys,
    #[serde(default)]
    pub sync: Sync,
}

/// 配置读取错误。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("读配置失败 {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("解析配置失败 {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("写配置失败 {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("序列化配置失败: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// 指针文件：固定放在 `%LOCALAPPDATA%\DLZ-SRF\paths.toml`。
///
/// 记录两件事：安装根目录（用户把输入法装到了别的盘）和配置文件被搬到了哪个目录。
/// 固定位置不变，所有进程（设置窗、TIP、引擎、向导）都靠它找到真正的安装根。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConfigPointer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    config_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install_dir: Option<PathBuf>,
}

fn non_empty(p: Option<PathBuf>) -> Option<PathBuf> {
    p.filter(|d| !d.as_os_str().is_empty())
}

impl Settings {
    /// 默认安装根目录：`%LOCALAPPDATA%\DLZ-SRF`。
    pub fn default_root_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("DLZ-SRF")
    }

    /// 安装根目录：程序、配置、词库、用户数据与日志都放在它下面。
    ///
    /// 默认是 `%LOCALAPPDATA%\DLZ-SRF`；安装时选了别的目录则记录在固定位置的
    /// `paths.toml` 里。环境变量 `SRF_ROOT` 直接指定安装根，优先级最高（测试用）。
    pub fn root_dir() -> PathBuf {
        if let Some(p) = std::env::var_os("SRF_ROOT")
            && !p.is_empty()
        {
            return PathBuf::from(p);
        }
        let default = Self::default_root_dir();
        if let Some(ptr) = Self::read_pointer_struct(&Self::pointer_path())
            && let Some(dir) = non_empty(ptr.install_dir)
        {
            return dir;
        }
        default
    }

    /// 安装根目录指针的位置：`%LOCALAPPDATA%\DLZ-SRF\paths.toml`。
    /// 环境变量 `SRF_ROOT` 指定隔离安装根时，指针也落在隔离目录里。
    pub fn pointer_path() -> PathBuf {
        if let Some(p) = std::env::var_os("SRF_ROOT")
            && !p.is_empty()
        {
            return PathBuf::from(p).join("paths.toml");
        }
        Self::default_root_dir().join("paths.toml")
    }

    fn read_pointer_struct(path: &Path) -> Option<ConfigPointer> {
        let text = std::fs::read_to_string(path).ok()?;
        toml::from_str(&text).ok()
    }

    fn read_pointer(path: &Path) -> Option<PathBuf> {
        non_empty(Self::read_pointer_struct(path)?.config_dir)
    }

    fn write_pointer_at(
        pointer: &Path,
        install_dir: &Path,
        target_dir: &Path,
    ) -> Result<(), ConfigError> {
        let default_root = Self::default_root_dir();
        let is_default_install = same_dir(install_dir, &default_root);
        let config_custom = !same_dir(target_dir, install_dir);
        let ptr = ConfigPointer {
            config_dir: config_custom.then(|| target_dir.to_path_buf()),
            install_dir: (!is_default_install).then(|| install_dir.to_path_buf()),
        };
        if ptr.config_dir.is_none() && ptr.install_dir.is_none() {
            match std::fs::remove_file(pointer) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(ConfigError::Write {
                        path: pointer.to_path_buf(),
                        source,
                    });
                }
            }
            return Ok(());
        }
        if let Some(parent) = pointer.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let body = toml::to_string_pretty(&ptr)?;
        let tmp = tmp_sibling(pointer);
        std::fs::write(&tmp, body).map_err(|source| ConfigError::Write {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, pointer).map_err(|source| ConfigError::Write {
            path: pointer.to_path_buf(),
            source,
        })
    }

    /// 设置安装根目录（安装向导 / `srf install --install-dir` 调用）。
    ///
    /// 写入固定位置的指针；配置回到新安装根下的 `config.toml`。设回默认目录时删除指针。
    pub fn set_install_root(root: &Path) -> Result<(), ConfigError> {
        let root = if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(root)
        };
        let pointer = Self::pointer_path();
        // 先确保新安装根可写，再落指针。
        std::fs::create_dir_all(&root).map_err(|source| ConfigError::Write {
            path: root.clone(),
            source,
        })?;
        Self::write_pointer_at(&pointer, &root, &root)
    }

    /// 默认配置路径：`%LOCALAPPDATA%\DLZ-SRF\config.toml`；如果用户把配置搬到了
    /// 别处，则按 `<安装根>\paths.toml` 里的指针解析。环境变量 `SRF_CONFIG`
    /// 直接指定配置文件，优先级最高（测试、临时隔离用）。
    pub fn default_path() -> PathBuf {
        if let Some(p) = std::env::var_os("SRF_CONFIG")
            && !p.is_empty()
        {
            return PathBuf::from(p);
        }
        if let Some(dir) = Self::read_pointer(&Self::pointer_path()) {
            return dir.join("config.toml");
        }
        Self::root_dir().join("config.toml")
    }

    /// 配置文件所在目录。
    pub fn config_dir() -> PathBuf {
        Self::default_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| Self::root_dir())
    }

    /// 主词库文件的实际路径：配置的主词库目录下 `lexicon.txt` 优先，
    /// 其次安装根目录 `data\lexicon.txt`（老布局），最后开发目录。
    pub fn dict_file(&self) -> PathBuf {
        let configured = self.dict.dir.join("lexicon.txt");
        if configured.is_file() {
            return configured;
        }
        let root_data = Self::root_dir().join("data").join("lexicon.txt");
        if root_data.is_file() {
            return root_data;
        }
        let dev = PathBuf::from("data").join("lexicon.txt");
        if dev.is_file() {
            return dev;
        }
        configured
    }

    /// 把当前配置存到指定目录的 `config.toml`，并把指针改到那里。
    /// 返回新的配置文件绝对路径。这是设置窗「更改配置文件位置」与安装向导共用的入口。
    pub fn save_config_in(&self, dir: &Path) -> Result<PathBuf, ConfigError> {
        let dir = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(dir)
        };
        std::fs::create_dir_all(&dir).map_err(|source| ConfigError::Write {
            path: dir.clone(),
            source,
        })?;
        let target = dir.join("config.toml");
        self.save(&target)?;
        let root = Self::root_dir();
        Self::write_pointer_at(&Self::pointer_path(), &root, &dir)?;
        Ok(target)
    }

    /// 读取配置；文件不存在时写入一份默认配置并返回它。
    ///
    /// 写默认配置是有意的：用户第一次打开设置界面就能看到所有可调项，而不是面对空文件。
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            let settings = Self::default();
            settings.save(path)?;
            return Ok(settings);
        }
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut settings: Settings =
            toml::from_str(&text).map_err(|source| ConfigError::Parse {
                path: path.to_path_buf(),
                source,
            })?;
        settings.migrate(&text);
        Ok(settings)
    }

    /// 把老版本的字段值迁到新语义上。
    ///
    /// 只依赖配置文件原文里有没有那一项来判断版本：`ui_family` 是这一版才有的
    /// 字段，缺了它就说明这份配置写在「全局字体」出现之前。那时候 `font_family`
    /// 只有系统默认的 `Microsoft YaHei UI` 一个可能值，用户从没做过选择，所以
    /// 清空它，让候选框跟新的全局字体走，而不是把 YaHei 顶在 MiSans 上面。
    fn migrate(&mut self, raw: &str) {
        if !raw.contains("ui_family") && self.appearance.font_family == LEGACY_FONT_FAMILY {
            self.appearance.font_family = String::new();
        }
        // 旧默认把主词库目录写成 <根>\dict，但安装器一直把 lexicon.txt 放在
        // <根>\data。没在那个目录里真正放过词库就迁到新默认值。
        let root = Self::root_dir();
        let legacy = root.join("dict");
        if self.dict.dir == legacy && !legacy.join("lexicon.txt").is_file() {
            self.dict.dir = root.join("data");
        }
    }

    /// 原子写入：先写临时文件再 rename，避免崩溃时留下半个配置。
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = tmp_sibling(path);
        std::fs::write(&tmp, text).map_err(|source| ConfigError::Write {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }

    /// 启动时校验，把"看起来能配但实际会出问题"的组合纠正掉。
    pub fn sanitize(&mut self) {
        // 旧配置曾把 ü 的规则存为 u=v；统一为 v=u，避免两种方向
        // 同时存在时依次替换又改回去。保留用户的其他模糊音规则与顺序。
        if self.engine.fuzzy.iter().any(|rule| rule.trim() == "u=v") {
            let has_canonical = self.engine.fuzzy.iter().any(|rule| rule.trim() == "v=u");
            if has_canonical {
                self.engine.fuzzy.retain(|rule| rule.trim() != "u=v");
            } else {
                for rule in &mut self.engine.fuzzy {
                    if rule.trim() == "u=v" {
                        *rule = "v=u".into();
                    }
                }
            }
        }
        self.engine.page_size = self.engine.page_size.clamp(1, 20);
        self.engine.idle_exit_secs = self.engine.idle_exit_secs.min(86_400);
        self.appearance.opacity = self.appearance.opacity.clamp(0.0, 1.0);
        self.appearance.blur_radius = self.appearance.blur_radius.clamp(0.0, 80.0);
        self.appearance.glass_blur_radius = self.appearance.glass_blur_radius.clamp(0.0, 16.0);
        self.appearance.glass_refraction = self.appearance.glass_refraction.clamp(0.0, 20.0);
        self.appearance.glass_highlight = self.appearance.glass_highlight.clamp(0.0, 100.0);
        self.appearance.font_size = self.appearance.font_size.clamp(10.0, 48.0);
        self.appearance.corner_radius = self.appearance.corner_radius.clamp(0.0, 28.0);
        // 空字族名会让 GDI 挑一个不可预期的替代字体，给回默认值。
        // `font_family` 例外：空串是「跟随全局字体」的正常取值。
        if self.appearance.ui_family.trim().is_empty() {
            self.appearance.ui_family = default_ui_family();
        }
        // 老配置里 `timeout_ms` 是 derive 出来的 0，滑块上没有这个刻度。
        self.cloud.timeout_ms = self.cloud.timeout_ms.clamp(50, 600);
        if self.cloud.provider == CloudProvider::None {
            self.cloud.pinyin = false;
            self.cloud.next_word = false;
        }
        if !self.dict.cell_subscribe {
            self.dict.cell_auto_download = false;
            self.dict.cell_auto_activate = false;
        }
        let defaults = Dict::default();
        if self.dict.dir.as_os_str().is_empty() {
            self.dict.dir = defaults.dir;
        }
        if self.dict.user_dir.as_os_str().is_empty() {
            self.dict.user_dir = defaults.user_dir;
        }
        // 同步配置：仓库名与分支去掉首尾空白，空分支回到 main；去掉 API 地址尾部斜杠。
        self.sync.repo = self.sync.repo.trim().to_string();
        self.sync.branch = self.sync.branch.trim().to_string();
        if self.sync.branch.is_empty() {
            self.sync.branch = "main".into();
        }
        self.sync.api_base = self.sync.api_base.trim().trim_end_matches('/').to_string();
        self.sync.device = self.sync.device.trim().to_string();
        if self.sync.device.is_empty() {
            self.sync.device = default_device_name();
        }
        self.sync.token = self.sync.token.trim().to_string();
        if !self.appearance.enable_blur && self.appearance.mode != BackdropMode::Solid {
            tracing::info!("模糊已关闭，渲染模式降级为 solid");
            self.appearance.mode = BackdropMode::Solid;
        }
        // 全局热键不能是裸键，否则会把正常打字吃掉。这里纠正比让注册失败更友好。
        // 空串表示主动停用，不重置。
        if self.hotkeys.paste_panel_enabled
            && !self.hotkeys.paste_panel.is_disabled()
            && !self.hotkeys.paste_panel.is_plausible_global()
        {
            tracing::warn!(
                hotkey = %self.hotkeys.paste_panel,
                "粘贴面板热键缺修饰键，已重置为默认值"
            );
            self.hotkeys.paste_panel = Hotkey::default();
        }
    }
}

/// 与 `path` 同目录的临时文件名：`config.toml` → `config.toml.tmp`。
/// 不用 `with_extension`：它会把文件名里最后一个点后面的部分换掉。
fn tmp_sibling(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// 两个目录是否指向同一个位置：优先规范化后比较，路径还不存在再按字面比。
fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string()
    };
    norm(a).eq_ignore_ascii_case(&norm(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_mirror_sogou_state() {
        let s = Settings::default();
        assert_eq!(s.engine.page_size, 9, "搜狗 env.ini 的 PageSize=9");
        assert!(s.engine.enable_learning, "LearnFreq=1");
        assert!(s.engine.enable_fuzzy, "默认启用模糊音");
        assert_eq!(s.engine.fuzzy.len(), 7);
        assert!(s.engine.fuzzy.contains(&"v=u".to_string()));
        assert!(!s.cloud.pinyin, "EnableCloudRequest=0");
        assert!(!s.cloud.next_word);
        assert_eq!(s.cloud.provider, CloudProvider::None);
        assert!(!s.dict.cell_subscribe, "UseCellDict=0");
        assert!(s.app.autostart, "默认登录自启：开局就能打字");
    }

    #[test]
    fn roundtrip_toml() {
        let mut s = Settings::default();
        s.appearance.opacity = 0.72;
        s.hotkeys.paste_panel = "Ctrl+Shift+F9".parse().unwrap();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert!((back.appearance.opacity - 0.72).abs() < 1e-6);
        assert_eq!(back.hotkeys.paste_panel.to_string(), "Ctrl+Shift+F9");
        assert_eq!(back.engine.fuzzy, s.engine.fuzzy);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        // 老版本配置里没有新字段时不能启动失败。
        let text = "[engine]\npage_size = 5\n";
        let s: Settings = toml::from_str(text).unwrap();
        assert_eq!(s.engine.page_size, 5);
        assert!(s.appearance.enable_blur, "缺省字段应取默认值");
        assert_eq!(s.ui.horizontal, true);
    }

    #[test]
    fn sanitize_clamps_bad_values() {
        let mut s = Settings::default();
        s.engine.page_size = 999;
        s.appearance.opacity = 5.0;
        s.cloud.provider = CloudProvider::None;
        s.cloud.pinyin = true;
        s.cloud.timeout_ms = 0;
        s.sanitize();
        assert_eq!(s.engine.page_size, 20);
        assert!((s.appearance.opacity - 1.0).abs() < 1e-6);
        assert!(!s.cloud.pinyin, "provider=None 时云拼音必须关闭");
        assert_eq!(
            s.cloud.timeout_ms, 50,
            "老配置的 0 要抬到滑块最小刻度，否则界面显示与存盘值不一致"
        );
    }

    #[test]
    fn sync_provider_defaults_and_serde() {
        // 旧配置没有 provider / api_base：按 GitHub 处理。
        let s: Settings = toml::from_str("[sync]\nrepo = \"me/notes\"\n").unwrap();
        assert_eq!(s.sync.provider, SyncProvider::GitHub);
        assert_eq!(s.sync.api_base, "");
        assert_eq!(s.sync.provider.default_api(), "https://api.github.com");

        // 其他服务商与自建实例地址。
        let raw =
            "[sync]\nprovider = \"gitee\"\napi_base = \"https://gitee.example.com/api/v5/\"\n";
        let mut s: Settings = toml::from_str(raw).unwrap();
        assert_eq!(s.sync.provider, SyncProvider::Gitee);
        s.sanitize();
        assert_eq!(s.sync.api_base, "https://gitee.example.com/api/v5");

        // 无法识别的值回落到 GitHub，不让整份配置读失败。
        let s: Settings = toml::from_str("[sync]\nprovider = \"svn\"\n").unwrap();
        assert_eq!(s.sync.provider, SyncProvider::GitHub);

        // 枚举的索引与名字一一对应，供设置界面下拉使用。
        for (i, p) in SyncProvider::ALL.iter().enumerate() {
            assert_eq!(p.index(), i);
            assert_eq!(SyncProvider::from_index(i), *p);
            assert_eq!(SyncProvider::parse(p.id()), Some(*p));
            assert_eq!(SyncProvider::parse(p.label()), Some(*p));
        }
        assert_eq!(SyncProvider::parse("forgejo"), Some(SyncProvider::Gitea));
        assert_eq!(SyncProvider::parse("nope"), None);
    }

    #[test]
    fn ui_family_defaults_to_misans() {
        let s = Settings::default();
        assert_eq!(s.appearance.ui_family, "MiSans");
        assert!(
            s.appearance.font_family.is_empty(),
            "候选字体默认留空 = 跟随全局字体，开箱都是 MiSans"
        );
        assert_eq!(s.appearance.candidate_family(), "MiSans");
    }

    #[test]
    fn old_config_without_ui_family_gets_the_default() {
        // 老配置文件里没有 ui_family 这一项，读出来不能是空串：
        // 空字族名会让 GDI 挑一个不可预期的替代字体。
        let s: Settings = toml::from_str("[appearance]\nfont_size = 20.0\n").unwrap();
        assert_eq!(s.appearance.ui_family, "MiSans");

        let mut blank = Settings::default();
        blank.appearance.ui_family = "   ".into();
        blank.appearance.font_family = String::new();
        blank.sanitize();
        assert_eq!(blank.appearance.ui_family, "MiSans");
        assert!(
            blank.appearance.font_family.is_empty(),
            "候选字体空着是「跟随全局」的意思，sanitize 不该把它填成字面量"
        );
        assert_eq!(blank.appearance.candidate_family(), "MiSans");
    }

    #[test]
    fn candidate_family_can_be_overridden() {
        let mut s = Settings::default();
        s.appearance.ui_family = "宋体".into();
        assert_eq!(s.appearance.candidate_family(), "宋体");
        s.appearance.font_family = "楷体".into();
        assert_eq!(s.appearance.candidate_family(), "楷体");
        s.appearance.font_family = "  ".into();
        assert_eq!(
            s.appearance.candidate_family(),
            "宋体",
            "候选字体只填空白等于没填，退回全局字体"
        );
    }

    #[test]
    fn old_config_moves_candidate_font_to_follow_the_global_one() {
        // 引入「全局字体」之前的配置：只有 font_family，值是当年的默认值
        let raw = "[appearance]\nfont_family = \"Microsoft YaHei UI\"\nfont_size = 18.0\n";
        let mut s: Settings = toml::from_str(raw).unwrap();
        s.migrate(raw);
        assert!(
            s.appearance.font_family.is_empty(),
            "老配置里的 YaHei UI 是自动填的，应改成跟随全局字体"
        );
        assert_eq!(s.appearance.candidate_family(), "MiSans");

        // 已经保存过新配置的，不再动用户的选择
        let raw2 = "[appearance]\nfont_family = \"楷体\"\nui_family = \"宋体\"\n";
        let mut s: Settings = toml::from_str(raw2).unwrap();
        s.migrate(raw2);
        assert_eq!(s.appearance.font_family, "楷体");
        assert_eq!(s.appearance.ui_family, "宋体");
    }

    #[test]
    fn blur_off_forces_solid() {
        let mut s = Settings::default();
        s.appearance.enable_blur = false;
        s.sanitize();
        assert_eq!(s.appearance.mode, BackdropMode::Solid);
    }

    #[test]
    fn theme_follows_system() {
        let s = Settings::default();
        let dark = s.appearance.background(true);
        let light = s.appearance.background(false);
        assert!(dark.luminance() < light.luminance());
    }

    #[test]
    fn fixed_dark_overrides_system_theme() {
        let mut s = Settings::default();
        s.appearance.follow_system_theme = false;
        s.appearance.fixed_dark = Some(false);
        assert!(
            !s.appearance.theme(true).is_dark(),
            "手动浅色时忽略系统深色"
        );
        s.appearance.fixed_dark = Some(true);
        assert!(
            s.appearance.theme(false).is_dark(),
            "手动深色时忽略系统浅色"
        );

        // 老配置文件没有这个字段：不跟随时仍按深色处理
        let back: Settings = toml::from_str("[appearance]\nfollow_system_theme = false\n").unwrap();
        assert_eq!(back.appearance.fixed_dark, None);
        assert!(back.appearance.theme(false).is_dark());

        // 跟随时系统优先
        let follow = Settings::default();
        assert!(follow.appearance.theme(true).is_dark());
        assert!(!follow.appearance.theme(false).is_dark());
    }

    #[test]
    fn legacy_umlaut_fuzzy_rule_is_normalized_once() {
        let mut s = Settings::default();
        s.engine.fuzzy = vec!["zh=z".into(), "u=v".into(), "v=u".into()];
        s.sanitize();
        assert_eq!(s.engine.fuzzy, ["zh=z", "v=u"]);
        s.sanitize();
        assert_eq!(s.engine.fuzzy, ["zh=z", "v=u"]);

        s.engine.fuzzy = vec!["u=v".into(), "ch=c".into()];
        s.sanitize();
        assert_eq!(s.engine.fuzzy, ["v=u", "ch=c"]);
    }

    #[test]
    fn glass_settings_load_from_older_configs_and_roundtrip() {
        let old: Settings = toml::from_str(
            "[appearance]\nmode = 'refraction'\nenable_refraction = true\nblur_radius = 37\n",
        )
        .unwrap();
        assert_eq!(old.appearance.glass_blur_radius, 3.0);
        assert_eq!(old.appearance.glass_refraction, 8.0);
        assert_eq!(old.appearance.glass_highlight, 50.0);
        let mut configured = old;
        configured.appearance.glass_blur_radius = 5.0;
        configured.appearance.glass_refraction = 12.0;
        configured.appearance.glass_highlight = 72.0;
        let restored: Settings = toml::from_str(&toml::to_string(&configured).unwrap()).unwrap();
        assert_eq!(restored.appearance.blur_radius, 37.0);
        assert_eq!(restored.appearance.glass_blur_radius, 5.0);
        assert_eq!(restored.appearance.glass_refraction, 12.0);
        assert_eq!(restored.appearance.glass_highlight, 72.0);
    }

    #[test]
    fn advanced_effect_defaults_to_off_and_maps_to_rates() {
        let old: Settings = toml::from_str("[appearance]\nblur_radius = 20.0\n").unwrap();
        assert_eq!(old.appearance.advanced_effect, AdvancedEffect::Off);
        assert_eq!(AdvancedEffect::Off.fps(), 0);
        assert_eq!(AdvancedEffect::Off.interval_ms(), 0);
        assert!(!AdvancedEffect::Off.is_dynamic());
        assert_eq!(AdvancedEffect::Low.fps(), 30);
        assert_eq!(AdvancedEffect::High.fps(), 60);
        assert_eq!(AdvancedEffect::Ultra.fps(), 180);
        assert_eq!(AdvancedEffect::Low.interval_ms(), 33);
        assert_eq!(AdvancedEffect::High.interval_ms(), 16);
        assert_eq!(AdvancedEffect::Ultra.interval_ms(), 5);
        assert!(AdvancedEffect::Ultra.is_dynamic());

        let mut configured = old;
        configured.appearance.advanced_effect = AdvancedEffect::Ultra;
        let text = toml::to_string(&configured).unwrap();
        assert!(text.contains("advanced_effect = \"ultra\""));
        let restored: Settings = toml::from_str(&text).unwrap();
        assert_eq!(restored.appearance.advanced_effect, AdvancedEffect::Ultra);
    }

    #[test]
    fn refraction_degrades_when_unavailable() {
        let mut s = Settings::default();
        s.appearance.mode = BackdropMode::Refraction;
        s.appearance.enable_refraction = true;
        assert_eq!(
            s.appearance.effective_mode(false),
            BackdropMode::Blur,
            "抓屏不可用时折射配置应退回模糊"
        );
        assert_eq!(s.appearance.effective_mode(true), BackdropMode::Refraction);
        s.appearance.enable_refraction = false;
        assert_eq!(
            s.appearance.effective_mode(true),
            BackdropMode::Blur,
            "开关关掉就该降级"
        );
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("srf-cfg-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Settings::default();
        s.engine.page_size = 7;
        s.save(&path).unwrap();
        let back = Settings::load_or_create(&path).unwrap();
        assert_eq!(back.engine.page_size, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_can_move_to_another_directory() {
        let root = std::env::temp_dir().join(format!("srf-cfg-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let pointer = root.join("paths.toml");
        let target_dir = root.join("custom-cfg");

        // 目标就是安装根：删掉指针，回到默认位置
        // 只验证指针文件，不在真实的默认安装根下写任何东西。
        let default_root = Settings::default_root_dir();
        Settings::write_pointer_at(&pointer, &default_root, &default_root).unwrap();
        assert!(!pointer.exists());

        // 搬到别的目录：写配置 + 写指针，从指针能读回同一个目录
        Settings::write_pointer_at(&pointer, &default_root, &target_dir).unwrap();
        assert!(pointer.exists());
        assert_eq!(Settings::read_pointer(&pointer).unwrap(), target_dir);
        assert_eq!(same_dir(&target_dir, &default_root), false);

        // 自定义安装根：指针记录 install_dir，配置默认跟安装根走
        Settings::write_pointer_at(&pointer, &root, &root).unwrap();
        let ptr = Settings::read_pointer_struct(&pointer).unwrap();
        assert_eq!(ptr.install_dir, Some(root.clone()));
        assert!(ptr.config_dir.is_none());

        // 指针写坏时退回默认路径，不崩
        std::fs::write(&pointer, "not = [toml").unwrap();
        assert!(Settings::read_pointer(&pointer).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn device_name_is_trimmed_and_rejects_empty_long_or_control() {
        assert_eq!(
            validate_device_name("  WDNMD-KING "),
            Ok("WDNMD-KING".into())
        );
        assert_eq!(validate_device_name("书房电脑"), Ok("书房电脑".into()));
        assert_eq!(validate_device_name(&"a".repeat(32)), Ok("a".repeat(32)));
        assert_eq!(validate_device_name("   "), Err("设备名不能为空".into()));
        assert_eq!(
            validate_device_name(&"a".repeat(33)),
            Err("设备名最多 32 个字符".into())
        );
        assert_eq!(
            validate_device_name("电脑\n主机"),
            Err("设备名不能包含换行或控制字符".into())
        );
    }

    #[test]
    fn default_dict_dir_matches_staged_data_dir() {
        let d = Dict::default();
        assert_eq!(d.dir, Settings::root_dir().join("data"));
        assert_eq!(d.user_dir, Settings::root_dir().join("user"));
    }

    #[test]
    fn old_default_dict_dir_migrates_to_data() {
        let mut s = Settings::default();
        let legacy = Settings::root_dir().join("dict");
        if legacy.join("lexicon.txt").is_file() {
            return;
        }
        s.dict.dir = legacy;
        s.migrate("");
        assert_eq!(s.dict.dir, Settings::root_dir().join("data"));
    }

    #[test]
    fn save_uses_sibling_tmp_name() {
        let dir = std::env::temp_dir().join(format!("srf-cfg-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("my.toml");
        Settings::default().save(&path).unwrap();
        assert!(path.exists());
        assert!(!dir.join("my.toml.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
