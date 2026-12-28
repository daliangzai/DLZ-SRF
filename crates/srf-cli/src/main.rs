//! `srf`：命令行工具。构建词库、试打、看统计。
//!
//! 这个二进制是整条链路的"离线半边"：词库在这里生成和检查，引擎库被这里直接调用。
//! 输入法的在线半边（TSF TIP + 引擎进程 + 候选窗）不依赖它，但调排序、验词库、
//! 做回归对比都靠它，所以先把它跑通。

mod install;
mod shortcut;

/// 往 stdout 写一行，写不出去就算了。
///
/// 引擎可能被宿主进程以「不继承句柄」的方式拉起，那时 stdout 是无效句柄。
/// `println!` 遇到写失败会 panic，整条引擎就崩了；这里静默失败，引擎照常干活。
macro_rules! emit {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use srf_config::Settings;
use srf_data::gram::Grammar;
use srf_engine::Engine;
use srf_engine::TimeSlot;
use srf_engine::import::{ImportOptions, convert};
use srf_engine::learning::Learning;
use srf_engine::lexicon::{Bigram, Lexicon};
use srf_engine::syllable::SyllableTable;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(name = "DLZ-SRF", version, about = "DLZ-SRF 输入法工具链")]
struct Cli {
    /// 日志级别（off/error/warn/info/debug/trace）
    #[arg(long, global = true, default_value = "warn")]
    log: String,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 启动引擎与托盘（双击安装目录里的 DLZ-SRF.exe 时默认执行）
    Launch,
    /// 词库操作
    Dict {
        #[command(subcommand)]
        action: DictAction,
    },
    /// 试打一个拼音串，打印候选
    Type {
        /// 拼音串，可带空格手动分词（`xi an` 等价于 `xi'an`）
        input: String,
        /// 词库文件
        #[arg(long, default_value = "data/lexicon.txt")]
        dict: PathBuf,
        /// 候选个数
        #[arg(long, default_value_t = 9)]
        limit: usize,
        /// 启用模糊音（与配置默认值一致：zh=z 等 6 条）
        #[arg(long)]
        fuzzy: bool,
        /// 关掉智能纠错（默认开：yign → ying、nihhao → nihao）
        #[arg(long)]
        no_correct: bool,
        /// 每个候选后面打印分数与来源
        #[arg(long)]
        verbose: bool,
        /// 词级语言模型路径。省略时自动找词库同目录的 `grammar.gram`
        /// 或 `grammars/zh-hans-t-essay-bgw.gram`
        #[arg(long)]
        grammar: Option<PathBuf>,
        /// 语言模型权重，0 表示不用
        #[arg(long)]
        grammar_weight: Option<f32>,
        /// 假装现在是几点（0–23），用来对照时间感知排序的效果。
        /// 省略时用系统时钟；传 `--hour 24` 表示「不知道几点」，不加时段分。
        #[arg(long)]
        hour: Option<u32>,
    },
    /// 作为引擎进程运行：持有词库，通过共享内存回答 TIP 的请求
    Serve {
        /// 词库文件；省略时按配置里的主词库目录定位
        #[arg(long)]
        dict: Option<PathBuf>,
        /// 空闲多少秒后退出（0 = 永不退出）；省略时用配置里的 `engine.idle_exit_secs`
        #[arg(long)]
        idle_exit: Option<u64>,
        /// 处理完多少个请求后退出，用于自动化测试
        #[arg(long, default_value_t = 0)]
        max_requests: u64,
    },
    /// 通过共享内存问正在运行的引擎要候选（调试用，模拟 TIP）
    Probe {
        /// 拼音串
        input: String,
        /// 超时毫秒
        #[arg(long, default_value_t = 1000)]
        timeout: u32,
        /// 不发候选请求，改成模拟一次「上屏 + 用时」，用来验证统计落盘
        #[arg(long)]
        stats: Option<u32>,
    },
    /// 安装输入法：复制文件并注册到系统（需要管理员权限，会弹 UAC）
    Install {
        /// 词库路径
        #[arg(long, default_value = "data/lexicon.txt")]
        dict: PathBuf,
        /// 只复制文件，不注册
        #[arg(long)]
        stage_only: bool,
        /// 创建桌面快捷方式
        #[arg(long)]
        desktop_shortcut: bool,
        /// 不创建开始菜单快捷方式
        #[arg(long)]
        no_start_menu_shortcut: bool,
        /// 开机自动启动：`--autostart true/false`。省略时沿用配置
        #[arg(long, action = clap::ArgAction::Set)]
        autostart: Option<bool>,
        /// 安装目录：程序装在 <目录>\bin，配置、词库与用户数据都在它下面
        #[arg(long)]
        install_dir: Option<PathBuf>,
        /// 兼容旧参数：单独指定配置文件目录（省略时用 <安装目录>）
        #[arg(long, hide = true)]
        config_dir: Option<PathBuf>,
        /// 兼容旧参数：单独指定主词库目录（省略时用 <安装目录>\data）
        #[arg(long, hide = true)]
        dict_dir: Option<PathBuf>,
        /// 兼容旧参数：单独指定用户词库目录（省略时用 <安装目录>\user）
        #[arg(long, hide = true)]
        user_dir: Option<PathBuf>,
        /// 不询问，直接用参数与默认位置安装
        #[arg(long)]
        yes: bool,
    },
    /// 卸载输入法，保留配置和用户词库
    Uninstall {
        /// 保留已复制的文件，只撤注册
        #[arg(long)]
        keep_files: bool,
    },
    /// 查看安装、注册表、引擎进程状态
    Status,
    /// 打开设置界面（原生窗口，改完保存即生效）
    Settings,
    /// 看输入统计：今日字数、上屏次数、打字速度
    Stats {
        /// 表格里列出最近多少天
        #[arg(long, default_value_t = 7)]
        days: usize,
    },
    /// 常驻托盘图标：右键菜单里的「设置」进设置界面
    Tray,
    /// 常驻运行粘贴板面板：注册全局热键，给游戏等 TSF 进不去的地方用
    Panel {
        /// 安装目录（找 `bin\DLZ-SRF.exe` 和 `data\lexicon.txt`）。省略时按配置路径推断
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// 同步到自己的 git 仓库（GitHub / Gitee / GitLab / Gitea）：配置、用户词库、学习记录、统计与导入词库
    Sync {
        #[command(subcommand)]
        action: SyncAction,
    },
    /// 自定义短语：`<用户词库目录>\phrases.txt`
    Phrase {
        #[command(subcommand)]
        action: PhraseAction,
    },
    /// 日期 / 农历插件：`<用户词库目录>\date_plugins.toml`
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
}

#[derive(Subcommand)]
enum PhraseAction {
    /// 列出全部自定义短语
    List,
    /// 新增或更新一条短语
    Add {
        /// 上屏的文本
        text: String,
        /// 编码（可以不是拼音）
        code: String,
        /// 权重，越大越靠前
        #[arg(long, default_value_t = 1.0)]
        weight: f32,
    },
    /// 删除短语：匹配文本或编码
    Remove {
        /// 短语文本或编码
        pattern: String,
    },
    /// 打印短语文件路径
    Path,
}

#[derive(Subcommand)]
enum PluginAction {
    /// 列出日期 / 农历插件
    List,
    /// 新增一条日期插件
    Add {
        /// 名称
        name: String,
        /// 触发输入的拼音串，逗号或空格分隔（如 riqi,rq）
        triggers: String,
        /// 模板，如 `{year}年{month}月{day}日`
        template: String,
        /// 指定插件 id（默认自动生成）
        #[arg(long)]
        id: Option<String>,
        /// 自定义变量 `名=值`，可多次给出
        #[arg(long = "var")]
        vars: Vec<String>,
        /// 新增后先禁用
        #[arg(long)]
        disabled: bool,
    },
    /// 修改一条日期插件（只改给出的字段）
    Set {
        /// 插件 id
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        triggers: Option<String>,
        #[arg(long)]
        template: Option<String>,
        /// 覆盖自定义变量 `名=值`，可多次给出
        #[arg(long = "var")]
        vars: Vec<String>,
        /// 启用或禁用：--enabled true / --enabled false
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: Option<bool>,
    },
    /// 删除一条日期插件
    Remove {
        /// 插件 id
        id: String,
    },
    /// 渲染某个触发串在指定时间的结果（调试用）
    Test {
        /// 触发串，如 riqi / rq / nongli
        input: String,
        /// 假定的本地时间 `YYYY-MM-DD HH:MM:SS`（省略时用当前时间）
        #[arg(long)]
        at: Option<String>,
    },
    /// 打印插件文件路径
    Path,
}

#[derive(Subcommand)]
enum SyncAction {
    /// 查看同步配置、本机令牌与上次同步结果（会联网校验令牌）
    Status,
    /// 保存访问令牌（DPAPI 加密存本机），可同时设置服务商、API 地址与仓库
    Login {
        /// 访问令牌（也可用环境变量：GitHub 为 GITHUB_TOKEN，Gitee 为 GITEE_TOKEN，其余类推）
        #[arg(long)]
        token: Option<String>,
        /// 服务商：github / gitee / gitlab / gitea（默认按当前配置）
        #[arg(long, value_parser = ["github", "gitee", "gitlab", "gitea", "forgejo"])]
        provider: Option<String>,
        /// 自定义 API 根地址（自建 Gitea/GitLab 等），留空用服务商默认地址
        #[arg(long)]
        api_base: Option<String>,
        /// 仓库 owner/repo
        #[arg(long)]
        repo: Option<String>,
        /// 分支（默认 main）
        #[arg(long)]
        branch: Option<String>,
        /// 保存后同时打开自动同步
        #[arg(long)]
        enable: bool,
    },
    /// 删除本机保存的访问令牌
    Logout,
    /// 修改同步服务商、API 地址、仓库、分支、设备名或启停
    Set {
        /// 服务商：github / gitee / gitlab / gitea
        #[arg(long, value_parser = ["github", "gitee", "gitlab", "gitea", "forgejo"])]
        provider: Option<String>,
        /// 自定义 API 根地址；传空字符串恢复默认地址
        #[arg(long)]
        api_base: Option<String>,
        /// 仓库 owner/repo
        #[arg(long)]
        repo: Option<String>,
        /// 分支
        #[arg(long)]
        branch: Option<String>,
        /// 提交记录里标注的设备名
        #[arg(long)]
        device: Option<String>,
        /// 启用或停用同步：--enabled true / --enabled false
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: Option<bool>,
    },
    /// 立即同步一次：拉取远端合并到本机，再把变化推回去
    Now,
}

#[derive(Subcommand)]
enum DictAction {
    /// 把 Rime 词典（*.dict.yaml）转成 KVD 文本
    Import {
        /// 输入文件，可给多个（base 出词、8105 出字）
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// 输出 KVD 路径
        #[arg(long, short, default_value = "data/lexicon.txt")]
        out: PathBuf,
        /// 单条权重上限；rime-ice 里的玩梗权重会被截到这里
        #[arg(long, default_value_t = 3_000_000.0)]
        max_weight: f32,
        /// 低于此权重丢弃
        #[arg(long, default_value_t = 0.0)]
        min_weight: f32,
        /// 一个词最多几个音节
        #[arg(long, default_value_t = 12)]
        max_syllables: usize,
        /// 丢掉含字母/数字的词条
        #[arg(long)]
        drop_non_cjk: bool,
    },
    /// 打印词库结构统计
    Stats {
        #[arg(long, default_value = "data/lexicon.txt")]
        dict: PathBuf,
    },
    /// 往用户词库加一个词（词库不够时随手补，重启引擎后生效）
    Add {
        /// 要加的词，例如「控制器」
        word: String,
        /// 音节，空格分隔（`kong zhi qi`）。省略时按主词库里的单字读音自动注音；
        /// 遇到多音字会报出所有读音让你自己挑
        syllables: Vec<String>,
        /// 权重，越大越靠前
        #[arg(long, default_value_t = 1_000_000.0)]
        weight: f32,
        /// 主词库，自动注音时要用
        #[arg(long, default_value = "data/lexicon.txt")]
        dict: PathBuf,
    },
    /// 列出用户词库里的词
    List,
    /// 从用户词库删掉一个词
    Rm {
        /// 要删的词
        word: String,
    },
    /// 导入搜狗细胞词库（.scel）、百度词库（.bdict）或词表文本，保存为可管理的独立词库
    ImportScel {
        /// 一个或多个词库文件或文件夹；文件夹会递归收集其中的 .scel / .txt / .dict / .bdict / .kvd
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// 只看看会读到什么，不写词库
        #[arg(long)]
        dry_run: bool,
    },
    /// 列出导入词库（启用状态、词条数、更新时间）
    Libs,
    /// 启用一本导入词库，重启引擎后生效
    Enable {
        /// 词库 id（srf dict libs 查看）
        id: String,
    },
    /// 禁用一本导入词库，重启引擎后生效
    Disable {
        /// 词库 id（srf dict libs 查看）
        id: String,
    },
    /// 删除一本导入词库
    Remove {
        /// 词库 id（srf dict libs 查看）
        id: String,
    },
    /// 导出一本导入词库：默认导出 KVD 文本，加 --raw 导出原始文件
    Export {
        /// 词库 id（srf dict libs 查看）
        id: String,
        /// 输出文件路径，或一个已存在的目录（自动起名）
        out: PathBuf,
        /// 导出原始文件（.scel 等）而不是 KVD 文本
        #[arg(long)]
        raw: bool,
    },
    /// 接入或更新雾凇拼音（rime-ice）词库
    RimeIce {
        /// 版本引用：commit 或分支；默认取 main 最新 commit
        #[arg(long = "ref", default_value = "main")]
        git_ref: String,
        /// 已下载的 cn_dicts 目录（离线/测试用）；给了就不联网，--ref 作为版本标签
        #[arg(long)]
        from: Option<PathBuf>,
        /// 下载缓存目录（默认系统临时目录）
        #[arg(long)]
        cache: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(&cli.log);

    let Some(command) = cli.command else {
        // 双击安装目录里的启动器：没有子命令时起引擎与托盘，自己立刻退出。
        return launch();
    };

    match command {
        Command::Launch => launch(),
        Command::Dict { action } => match action {
            DictAction::Import {
                files,
                out,
                max_weight,
                min_weight,
                max_syllables,
                drop_non_cjk,
            } => import_dict(
                &files,
                &out,
                max_weight,
                min_weight,
                max_syllables,
                !drop_non_cjk,
            ),
            DictAction::Stats { dict } => dict_stats(&dict),
            DictAction::Add {
                word,
                syllables,
                weight,
                dict,
            } => dict_add(&word, &syllables, weight, &dict),
            DictAction::List => dict_list(),
            DictAction::Rm { word } => dict_rm(&word),
            DictAction::ImportScel { files, dry_run } => dict_import_scel(&files, dry_run),
            DictAction::Libs => dict_libs(),
            DictAction::Enable { id } => dict_set_enabled(&id, true),
            DictAction::Disable { id } => dict_set_enabled(&id, false),
            DictAction::Remove { id } => dict_remove(&id),
            DictAction::Export { id, out, raw } => dict_export(&id, &out, raw),
            DictAction::RimeIce {
                git_ref,
                from,
                cache,
            } => dict_rime_ice(&git_ref, from.as_deref(), cache.as_deref()),
        },
        Command::Type {
            input,
            dict,
            limit,
            fuzzy,
            no_correct,
            verbose,
            grammar,
            grammar_weight,
            hour,
        } => type_input(
            &input,
            &dict,
            limit,
            fuzzy,
            !no_correct,
            verbose,
            grammar.as_deref(),
            grammar_weight,
            hour.unwrap_or_else(local_hour),
        ),
        Command::Serve {
            dict,
            idle_exit,
            max_requests,
        } => serve(dict.as_deref(), idle_exit, max_requests),
        Command::Probe {
            input,
            timeout,
            stats,
        } => match stats {
            Some(elapsed_ms) => probe_stats(&input, elapsed_ms, timeout),
            None => probe(&input, timeout),
        },
        Command::Install {
            dict,
            stage_only,
            desktop_shortcut,
            no_start_menu_shortcut,
            autostart,
            install_dir,
            config_dir,
            dict_dir,
            user_dir,
            yes,
        } => install(
            &dict,
            stage_only,
            desktop_shortcut,
            !no_start_menu_shortcut,
            autostart,
            install_dir,
            config_dir,
            dict_dir,
            user_dir,
            yes,
        ),
        Command::Uninstall { keep_files } => uninstall(keep_files),
        Command::Status => install::status(),
        Command::Settings => settings(),
        Command::Stats { days } => show_stats(days),
        Command::Tray => tray(),
        Command::Panel { dir } => panel(dir),
        Command::Sync { action } => sync_command(action),
        Command::Phrase { action } => phrase_command(action),
        Command::Plugin { action } => plugin_command(action),
    }
}

fn phrase_command(action: PhraseAction) -> Result<()> {
    let settings = load_settings();
    let dir = &settings.dict.user_dir;
    match action {
        PhraseAction::List => {
            let book = srf_engine::phrase::PhraseBook::load(dir);
            if book.is_empty() {
                emit!(
                    "还没有自定义短语（{}）",
                    srf_engine::phrase::path_in(dir).display()
                );
            }
            for p in book.entries() {
                emit!("{}\t{}\t{}", p.text, p.code, p.weight);
            }
        }
        PhraseAction::Add { text, code, weight } => {
            srf_engine::phrase::add(dir, &text, &code, weight).map_err(anyhow::Error::msg)?;
            emit!("已保存短语「{text}」编码 {code}（重启引擎后生效）");
            srf_ipc::shm::request_shutdown();
        }
        PhraseAction::Remove { pattern } => {
            let n = srf_engine::phrase::remove(dir, &pattern).map_err(anyhow::Error::msg)?;
            emit!("已删除 {n} 条短语（重启引擎后生效）");
            srf_ipc::shm::request_shutdown();
        }
        PhraseAction::Path => emit!("{}", srf_engine::phrase::path_in(dir).display()),
    }
    Ok(())
}

fn parse_vars(items: &[String]) -> Result<std::collections::BTreeMap<String, String>> {
    let mut vars = std::collections::BTreeMap::new();
    for item in items {
        let Some((k, v)) = item.split_once('=') else {
            anyhow::bail!("自定义变量格式应为 名=值：{item}");
        };
        let k = k.trim();
        if k.is_empty() {
            anyhow::bail!("自定义变量名不能为空：{item}");
        }
        vars.insert(k.to_string(), v.to_string());
    }
    Ok(vars)
}

fn split_triggers(text: &str) -> Vec<String> {
    text.split([',', '，', ' ', '\t'])
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

fn parse_at(at: &str) -> Result<srf_engine::date::CivilTime> {
    let text = at.trim().replace(['T', '/'], " ");
    let parts: Vec<&str> = text.split_whitespace().collect();
    let date: Vec<u32> = parts
        .first()
        .map(|d| d.split('-').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_default();
    if date.len() != 3 {
        anyhow::bail!("时间格式应为 YYYY-MM-DD HH:MM:SS：{at}");
    }
    let time: Vec<u32> = parts
        .get(1)
        .map(|t| t.split(':').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_default();
    let (h, m, sec) = (
        time.first().copied().unwrap_or(0),
        time.get(1).copied().unwrap_or(0),
        time.get(2).copied().unwrap_or(0),
    );
    Ok(srf_engine::date::CivilTime::new(
        date[0] as i32,
        date[1],
        date[2],
        h,
        m,
        sec,
    ))
}

fn plugin_command(action: PluginAction) -> Result<()> {
    let settings = load_settings();
    let dir = &settings.dict.user_dir;
    match action {
        PluginAction::List => {
            let plugins = srf_engine::date::load(dir);
            for p in &plugins {
                emit!(
                    "{} {} [{}] 触发：{}  模板：{}",
                    p.id,
                    p.name,
                    if p.enabled { "启用" } else { "禁用" },
                    p.triggers.join(","),
                    p.template
                );
                if !p.vars.is_empty() {
                    let vars: Vec<String> =
                        p.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    emit!("    变量：{}", vars.join(" "));
                }
            }
            emit!("插件文件：{}", srf_engine::date::path_in(dir).display());
        }
        PluginAction::Add {
            name,
            triggers,
            template,
            id,
            vars,
            disabled,
        } => {
            let plugin = srf_engine::date::DatePlugin {
                id: id.unwrap_or_default(),
                name,
                enabled: !disabled,
                triggers: split_triggers(&triggers),
                template,
                vars: parse_vars(&vars)?,
            };
            let id = srf_engine::date::add(dir, plugin).map_err(anyhow::Error::msg)?;
            emit!("已新增日期插件 {id}（重启引擎后生效）");
            srf_ipc::shm::request_shutdown();
        }
        PluginAction::Set {
            id,
            name,
            triggers,
            template,
            vars,
            enabled,
        } => {
            let mut list = srf_engine::date::load(dir);
            let Some(plugin) = list.iter_mut().find(|p| p.id == id) else {
                anyhow::bail!("找不到插件「{id}」");
            };
            if let Some(v) = name {
                plugin.name = v;
            }
            if let Some(v) = triggers {
                plugin.triggers = split_triggers(&v);
            }
            if let Some(v) = template {
                plugin.template = v;
            }
            if !vars.is_empty() {
                for (k, v) in parse_vars(&vars)? {
                    plugin.vars.insert(k, v);
                }
            }
            if let Some(v) = enabled {
                plugin.enabled = v;
            }
            let updated = plugin.clone();
            srf_engine::date::update(dir, &id, updated).map_err(anyhow::Error::msg)?;
            emit!("已更新日期插件 {id}（重启引擎后生效）");
            srf_ipc::shm::request_shutdown();
        }
        PluginAction::Remove { id } => {
            srf_engine::date::remove(dir, &id).map_err(anyhow::Error::msg)?;
            emit!("已删除日期插件 {id}（重启引擎后生效）");
            srf_ipc::shm::request_shutdown();
        }
        PluginAction::Test { input, at } => {
            let now = match at {
                Some(at) => parse_at(&at)?,
                None => srf_engine::date::local_now(),
            };
            let plugins = srf_engine::date::load(dir);
            let texts = srf_engine::date::render_for(&input, now, &plugins);
            if texts.is_empty() {
                emit!("没有启用的插件匹配「{input}」");
            }
            for (i, text) in texts.iter().enumerate() {
                emit!("{} . {}", i + 1, text);
            }
        }
        PluginAction::Path => emit!("{}", srf_engine::date::path_in(dir).display()),
    }
    Ok(())
}

/// git 仓库同步的命令行入口。网络请求走 `srf-sync`，这里只管读写配置与打印。
fn sync_command(action: SyncAction) -> Result<()> {
    let path = Settings::default_path();
    let mut settings = Settings::load_or_create(&path).unwrap_or_default();
    let parse_provider = |raw: &str| -> Result<srf_config::SyncProvider> {
        srf_config::SyncProvider::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("不支持的同步服务商：{raw}（可选 github / gitee / gitlab / gitea）")
        })
    };
    match action {
        SyncAction::Status => {
            settings.sanitize();
            let status = srf_sync::local_status(&path, &settings.sync);
            emit!("配置文件：{}", path.display());
            emit!(
                "同步开关：{}（自动同步：{}）",
                if settings.sync.enabled { "开" } else { "关" },
                if settings.sync.auto { "开" } else { "关" }
            );
            emit!(
                "服务商：{}（API：{}）",
                status.provider.label(),
                status.api_base
            );
            emit!(
                "仓库：{}",
                if status.repo.is_empty() {
                    "（未设置）"
                } else {
                    status.repo.as_str()
                }
            );
            emit!("分支：{}", status.branch);
            emit!("设备：{}", settings.sync.device);
            emit!(
                "访问令牌：{}",
                if status.token_saved {
                    "已保存（DPAPI 加密）"
                } else {
                    "未保存"
                }
            );
            match srf_sync::token::load_token(&path) {
                Ok(Some(token)) => match srf_sync::verify_token(&token, &settings.sync) {
                    Ok(login) => emit!("{} 账号：{login}", settings.sync.provider.label()),
                    Err(err) => emit!("{} 账号：校验失败（{err}）", settings.sync.provider.label()),
                },
                Ok(None) => {}
                Err(err) => emit!("读取令牌失败：{err}"),
            }
            match &status.last_sync {
                Some(t) => emit!(
                    "上次同步：{}（{}）",
                    t,
                    status.last_commit.as_deref().unwrap_or("无提交")
                ),
                None => emit!("上次同步：还没有同步过"),
            }
            if let Ok(snapshot) = srf_sync::snapshot_local(&path, &settings.dict.user_dir) {
                let mut total = 0u64;
                for (rel, bytes) in &snapshot {
                    total += bytes.len() as u64;
                    emit!("  {rel:<40} {:>9} 字节", bytes.len());
                }
                emit!("本机待同步文件：{} 个，共 {total} 字节", snapshot.len());
            }
        }
        SyncAction::Login {
            token,
            provider,
            api_base,
            repo,
            branch,
            enable,
        } => {
            if let Some(p) = provider {
                settings.sync.provider = parse_provider(&p)?;
            }
            // 令牌未给时按当前服务商的环境变量兜底。
            let env_name = settings.sync.provider.token_env();
            let token = token
                .or_else(|| std::env::var(env_name).ok())
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("缺少访问令牌：加 --token，或设置 {env_name} 环境变量")
                })?;
            if let Some(base) = &api_base {
                settings.sync.api_base = base.trim().trim_end_matches('/').to_string();
            }
            if let Some(r) = &repo {
                settings.sync.repo = srf_sync::validate_repo(r)?;
            }
            if let Some(b) = &branch {
                settings.sync.branch = srf_sync::validate_branch(b)?;
            }
            settings.sanitize();
            // 先确认 API 地址合法，再联网校验令牌。
            let _ = srf_sync::resolved_api_base(&settings.sync)?;
            let login = srf_sync::verify_token(&token, &settings.sync)?;
            srf_sync::token::save_token(&path, &token)?;
            if enable {
                settings.sync.enabled = true;
            }
            settings.sanitize();
            settings.save(&path)?;
            emit!(
                "已保存访问令牌：{} 账号 {login}（DPAPI 加密，仅本机当前用户可解密）",
                settings.sync.provider.label()
            );
            emit!(
                "服务商：{} · API：{}",
                settings.sync.provider.label(),
                srf_sync::resolved_api_base(&settings.sync)?
            );
            if settings.sync.repo.is_empty() {
                emit!("还没有设置仓库，继续运行：srf sync set --repo owner/repo");
            } else {
                emit!(
                    "仓库：{}（分支 {}）",
                    settings.sync.repo,
                    settings.sync.branch
                );
            }
        }
        SyncAction::Logout => {
            srf_sync::token::clear_token(&path)?;
            emit!("已删除本机保存的访问令牌");
        }
        SyncAction::Set {
            provider,
            api_base,
            repo,
            branch,
            device,
            enabled,
        } => {
            if let Some(p) = provider {
                settings.sync.provider = parse_provider(&p)?;
            }
            if let Some(base) = api_base {
                settings.sync.api_base = base.trim().trim_end_matches('/').to_string();
            }
            if let Some(r) = repo {
                settings.sync.repo = srf_sync::validate_repo(&r)?;
            }
            if let Some(b) = branch {
                settings.sync.branch = srf_sync::validate_branch(&b)?;
            }
            if let Some(d) = device {
                if !d.trim().is_empty() {
                    settings.sync.device = d.trim().to_string();
                }
            }
            if let Some(on) = enabled {
                settings.sync.enabled = on;
            }
            settings.sanitize();
            let api = srf_sync::resolved_api_base(&settings.sync)?;
            settings.save(&path)?;
            emit!(
                "已保存：{} · API {} · 仓库 {} · 分支 {} · 设备 {} · 同步{}",
                settings.sync.provider.label(),
                api,
                if settings.sync.repo.is_empty() {
                    "（未设置）"
                } else {
                    settings.sync.repo.as_str()
                },
                settings.sync.branch,
                settings.sync.device,
                if settings.sync.enabled { "开" } else { "关" }
            );
        }
        SyncAction::Now => {
            settings.sanitize();
            // 先停引擎：它退出时会把内存里的学习/统计写回磁盘，之后再同步，
            // 合并结果才不会被旧进程退出时盖掉。下一次按键 TIP 会拉起新引擎。
            let stopped =
                srf_ipc::shm::request_shutdown_and_wait(std::time::Duration::from_secs(8));
            if stopped {
                emit!("已停止正在运行的引擎（已保存它的学习记录与统计）");
            }
            let report = srf_sync::sync(&path, &settings.dict.user_dir, &settings.sync)?;
            emit!("同步完成：{}", report.summary());
            for rel in &report.pulled {
                emit!("  拉取：{rel}");
            }
            for rel in &report.pushed {
                emit!("  推送：{rel}");
            }
            for note in &report.notes {
                emit!("  合并：{note}");
            }
            if let Some(backup) = &report.backup {
                emit!("  本机旧文件已备份到：{}", backup.display());
            }
            if report.config_changed || report.user_data_changed {
                emit!("已合并远端改动；下一次打字会用新配置与新数据重新加载引擎");
            }
        }
    }
    Ok(())
}

/// 启动器：把引擎和托盘拉起来，自己立刻退出。
///
/// 安装根目录里的 `DLZ-SRF.exe`、登录自启、开始菜单快捷方式都走这条。
/// 两个子进程各自带单实例锁，重复双击只会多出两个立刻退出的进程。
fn launch() -> Result<()> {
    hide_console();
    let root = Settings::root_dir();
    let exe = [
        root.join("bin").join(install::EXE_NAME),
        root.join(install::LAUNCHER_NAME),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .or_else(|| std::env::current_exe().ok())
    .unwrap_or_else(|| PathBuf::from(install::EXE_NAME));

    let engine_up = srf_ipc::shm::Channel::connect()
        .map(|c| c.engine_alive())
        .unwrap_or(false);
    if !engine_up {
        srf_client::spawn_detached(&exe, &srf_client::engine_serve_args());
    }
    if srf_ipc::shm::InstanceGuard::try_acquire_named("tray").is_some() {
        srf_client::spawn_detached(&exe, "tray");
    }
    Ok(())
}

/// 常驻托盘。单实例锁由托盘进程自己拿：第二个进程直接退出，
/// 否则通知区里会叠出两个一模一样的图标。
fn tray() -> Result<()> {
    hide_console();
    let Some(_guard) = srf_ipc::shm::InstanceGuard::try_acquire_named("tray") else {
        return Ok(());
    };
    srf_ui::tray::run().context("托盘启动失败")
}

/// 设置窗口。已经开着一份时不再开第二个——直接调用时也守住这一点，
/// 托盘那边走的是「把旧窗口顶到前面」。
fn settings() -> Result<()> {
    hide_console();
    let Some(_guard) = srf_ipc::shm::InstanceGuard::try_acquire_named("settings") else {
        if let Some(hwnd) = srf_ui::settings_window::existing() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            }
        }
        return Ok(());
    };
    srf_ui::settings_window::show().context("设置窗口启动失败")
}

/// 打一份统计。数据全在本地 `stats.tsv`，这里只读不写。
fn show_stats(days: usize) -> Result<()> {
    let settings = load_settings();
    let path = srf_stats::path_in(&settings.dict.user_dir);
    let store = srf_stats::Store::load(&path);
    let today = srf_stats::today();

    emit!("统计文件：{}", path.display());
    if !settings.stats.enabled {
        emit!("统计开关是关的（设置界面 →「输入统计」），已有的数字仍然保留");
    }
    if store.is_empty() {
        emit!("还没有记录：中文状态下上屏一次，这里就会出现数据");
        return Ok(());
    }
    emit!("今日 {}：{}", today, row_line(&store.on(&today)));
    emit!("总计：{}", row_line(&store.total()));
    let usage_path = srf_stats::usage_path_in(&settings.dict.user_dir);
    match srf_stats::Usage::load(&usage_path) {
        Ok(usage) if !usage.is_empty() => {
            let mut per_device: std::collections::BTreeMap<String, u64> =
                std::collections::BTreeMap::new();
            for (_, devices) in usage.days() {
                for (device, &n) in devices {
                    *per_device.entry(device.clone()).or_insert(0) += n;
                }
            }
            let list: Vec<String> = per_device
                .iter()
                .map(|(device, n)| format!("{device} {n} 字"))
                .collect();
            emit!("按设备（{}）：{}", usage_path.display(), list.join(" · "));
        }
        Ok(_) => {}
        Err(err) => emit!("按设备统计：{err}"),
    }
    let shown = days.max(1);
    emit!("");
    emit!("最近 {shown} 天：");
    for row in store.rows().iter().rev().take(shown) {
        emit!("{}  {}", row.date, row_line(row));
    }
    Ok(())
}

/// 一行统计的正文：字数、上屏次数、速度。
fn row_line(row: &srf_stats::Row) -> String {
    let speed = match row.speed() {
        Some(v) => format!("{v:.0} 字/分"),
        None => String::from("速度样本不足"),
    };
    format!("{} 字，{} 次上屏，{}", row.chars, row.commits, speed)
}

/// 常驻面板。单实例守护放在这里：注册热键失败时用户按不出面板，
/// 再开一个进程也不会成功，反而会在屏幕上叠出两块。
fn panel(dir: Option<PathBuf>) -> Result<()> {
    hide_console();
    let Some(_guard) = srf_ipc::shm::InstanceGuard::try_acquire_named("panel") else {
        eprintln!("已经有一个面板进程在跑");
        return Ok(());
    };
    let install_dir = dir.unwrap_or_else(srf_config::Settings::root_dir);
    srf_ui::panel_host::run(install_dir).context("面板宿主启动失败")
}

/// 把控制台窗口藏起来。
///
/// 自启和热键守护都由系统拉起，控制台是黑框一闪。设 `SRF_KEEP_CONSOLE=1`
/// 可以在调试时保留窗口（重定向到文件时本来也不受影响）。
fn hide_console() {
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    if std::env::var_os("SRF_KEEP_CONSOLE").is_some() {
        return;
    }
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.is_invalid() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn install(
    dict: &Path,
    stage_only: bool,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
    autostart: Option<bool>,
    install_dir: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    dict_dir: Option<PathBuf>,
    user_dir: Option<PathBuf>,
    yes: bool,
) -> Result<()> {
    use std::io::IsTerminal;

    // 现有配置（还没装过就只用内存默认值，避免在旧目录留下空配置）。
    let old_config = Settings::default_path();
    let mut settings = if old_config.is_file() {
        Settings::load_or_create(&old_config).unwrap_or_default()
    } else {
        Settings::default()
    };
    // 交互向导：只在终端里、没加 --yes 时询问安装目录；回车接受括号里的默认值
    let interactive = !yes && std::io::stdin().is_terminal();
    let default_root = Settings::root_dir();
    let root = choose_dir(
        interactive,
        install_dir,
        "安装目录",
        &default_root,
        "程序装在 bin\\ 下，配置、主词库与用户词库也默认放在这个目录里（config.toml、data\\、user\\）",
    );
    // 其余路径都相对安装目录推导；旧参数显式给出时仍可单独覆盖。
    let same_install = root == default_root && old_config.is_file();
    let cfg_dir = config_dir.map(absolute).unwrap_or_else(|| {
        if same_install {
            old_config.parent().unwrap_or(&root).to_path_buf()
        } else {
            root.clone()
        }
    });
    let dict_dir = dict_dir.map(absolute).unwrap_or_else(|| {
        if same_install {
            settings.dict.dir.clone()
        } else {
            root.join("data")
        }
    });
    let user_dir = user_dir.map(absolute).unwrap_or_else(|| {
        if same_install {
            settings.dict.user_dir.clone()
        } else {
            root.join("user")
        }
    });

    // 用户词库换位置时，旧目录里已有的文件一并复制过去
    let old_user = settings.dict.user_dir.clone();
    if old_user != user_dir {
        let _ = std::fs::create_dir_all(&user_dir);
        for name in [
            "words.txt",
            "learning.txt",
            "stats.tsv",
            "phrases.txt",
            "date_plugins.toml",
        ] {
            let src = old_user.join(name);
            let dst = user_dir.join(name);
            if src.is_file() && !dst.exists() {
                let _ = std::fs::copy(&src, &dst);
            }
        }
        // 导入词库 <user_dir>\dicts\ 跟着用户目录一起搬
        copy_dir_missing(
            &old_user.join(srf_engine::libraries::DICTS_DIR),
            &user_dir.join(srf_engine::libraries::DICTS_DIR),
        );
    }
    settings.dict.dir = dict_dir.clone();
    settings.dict.user_dir = user_dir.clone();
    // 安装向导里那个「开机自动启动」开关带下来，落在配置里
    if let Some(on) = autostart {
        settings.app.autostart = on;
    }
    // 升级时先让旧引擎退出，避免它在新配置落盘后又写回旧状态。
    if same_install {
        install::stop_running();
    }
    // 先记下安装根，后续程序文件、日志与 TSF 进程都按它定位
    Settings::set_install_root(&root)
        .with_context(|| format!("记录安装目录失败（{}）", root.display()))?;
    let config_path = settings
        .save_config_in(&cfg_dir)
        .with_context(|| format!("写配置失败（{}）", cfg_dir.display()))?;

    let dll = install::stage(dict, &dict_dir)?;
    if stage_only {
        println!("只复制了文件（{}），未注册", dll.display());
        println!("安装目录：{}", root.display());
        println!("配置文件：{}", config_path.display());
        return Ok(());
    }
    install::register(&dll)?;
    install::register_arp(&root);
    let shortcuts = install::apply_shortcuts(&root, desktop_shortcut, start_menu_shortcut);
    install::apply_autostart(&settings);

    // 装完就把引擎和托盘拉起来：不用等用户切到输入法，也不用再点一次启动器。
    let exe = root.join("bin").join(install::EXE_NAME);
    let engine_up = srf_ipc::shm::Channel::connect()
        .map(|c| c.engine_alive())
        .unwrap_or(false);
    if !engine_up {
        srf_client::spawn_detached(&exe, &srf_client::engine_serve_args());
    }
    if srf_ipc::shm::InstanceGuard::try_acquire_named("tray").is_some() {
        srf_client::spawn_detached(&exe, "tray");
    }

    println!();
    println!("已安装。按 Win+Space（或点任务栏输入法图标）选「DLZ-SRF 中文输入法」。");
    println!("首次切过去时引擎要读词库，约 1 秒后开始出候选。");
    println!("如果刚完成升级，请重启已打开的应用或重新登录 Windows，让新版输入法界面生效。");
    println!("安装目录：{}", root.display());
    println!("启动器  ：{}", root.join(install::LAUNCHER_NAME).display());
    println!("配置文件：{}", config_path.display());
    println!("主词库  ：{}", dict_dir.display());
    println!("用户词库：{}", user_dir.display());
    for path in &shortcuts {
        println!("快捷方式：{}", path.display());
    }
    println!(
        "开机自启：{}",
        if settings.app.autostart {
            "已开启"
        } else {
            "未开启"
        }
    );
    println!("设置：右键通知区里的输入法图标 → 设置（或双击启动器后从托盘进入）。");
    Ok(())
}

/// 安装向导里的一个目录：有参数用参数；交互模式下提示输入（回车用默认）；
/// 否则用默认值。
fn choose_dir(
    interactive: bool,
    arg: Option<PathBuf>,
    label: &str,
    default: &Path,
    hint: &str,
) -> PathBuf {
    if let Some(p) = arg {
        return absolute(p);
    }
    if interactive {
        use std::io::Write;
        println!();
        println!("{label}：{hint}");
        print!("  路径 [{}]: ", default.display());
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() {
            let trimmed = line.trim().trim_matches('"');
            if !trimmed.is_empty() {
                return absolute(PathBuf::from(trimmed));
            }
        }
    }
    absolute(default.to_path_buf())
}

fn absolute(p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    }
}

fn uninstall(keep_files: bool) -> Result<()> {
    install::unregister(keep_files)?;
    println!("已卸载。重新登录或重启输入法进程后语言栏里才会消失。");
    Ok(())
}

fn init_logging(level: &str) {
    use tracing_subscriber::{EnvFilter, fmt};
    let filter = EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = fmt().with_env_filter(filter).with_target(false).try_init();
}

fn import_dict(
    files: &[PathBuf],
    out: &Path,
    max_weight: f32,
    min_weight: f32,
    max_syllables: usize,
    keep_non_cjk: bool,
) -> Result<()> {
    let table = SyllableTable::new(&fuzzy_rules());

    let mut sources = Vec::with_capacity(files.len());
    for path in files {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取 {} 失败", path.display()))?;
        println!(
            "读入 {} ({:.1} MB)",
            path.display(),
            text.len() as f64 / 1e6
        );
        sources.push(text);
    }

    let opts = ImportOptions {
        max_weight,
        min_weight,
        max_syllables,
        keep_non_cjk,
    };
    let started = Instant::now();
    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let (kvd, stats) = convert(&refs, &table, &opts);

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out, &kvd).with_context(|| format!("写入 {} 失败", out.display()))?;

    println!(
        "写入 {} ({:.1} MB, {:.0?})",
        out.display(),
        kvd.len() as f64 / 1e6,
        started.elapsed()
    );
    println!(
        "行 {lines} → 解析 {entries} → 合并 {merged} → 保留 {kept}",
        lines = stats.lines,
        entries = stats.entries,
        merged = stats.merged,
        kept = stats.kept
    );
    println!(
        "丢弃：音节非法 {s} / 过长 {l} / 含非汉字 {c} / 权重过低 {w}；别名映射 {a}；权重截断 {k}",
        s = stats.dropped_syllable,
        l = stats.dropped_long,
        c = stats.dropped_chars,
        w = stats.dropped_weight,
        a = stats.aliased,
        k = stats.clamped
    );
    Ok(())
}

fn dict_stats(dict: &Path) -> Result<()> {
    let table = SyllableTable::new(&fuzzy_rules());
    let started = Instant::now();
    let mut lex = Lexicon::new();
    let (added, skipped) = lex
        .load_file(dict, &table)
        .with_context(|| format!("读取词库 {} 失败", dict.display()))?;
    let load_time = started.elapsed();

    println!("词条 {added}（跳过 {skipped}），耗时 {load_time:.0?}");
    println!("音节表 {} 音", table.len());
    println!("权重总和 {:.0}", lex.total_weight());

    // 按词长分布看看词库的形状
    let mut by_len = std::collections::BTreeMap::new();
    for i in 0..lex.len() as u32 {
        *by_len.entry(lex.word(i).syls.len()).or_insert(0usize) += 1;
    }
    let dist: Vec<String> = by_len.iter().map(|(k, v)| format!("{k}音 {v}")).collect();
    println!("词长分布：{}", dist.join("，"));
    Ok(())
}

/// 用户词库路径。主词库是安装时的只读快照，补词一律落在这里。
fn user_words_path() -> std::path::PathBuf {
    load_settings().dict.user_dir.join("words.txt")
}

fn dict_add(word: &str, syllables: &[String], weight: f32, dict: &Path) -> Result<()> {
    let word = word.trim();
    if word.is_empty() {
        anyhow::bail!("词不能为空");
    }
    let chars: Vec<char> = word.chars().collect();
    let settings = load_settings();
    let table = SyllableTable::with_correction(
        &settings.engine.fuzzy_pairs(),
        &settings.engine.correction_pairs(),
    );

    let syls: Vec<String> = if syllables.is_empty() {
        // 自动注音：主词库对每个字都有单字词条，直接查它的读音。
        // 一个字有多个读音时不猜，把选项摆出来让用户决定——猜错的词
        // 永远打不出来，还会静默占着一条索引。
        let mut lex = Lexicon::new();
        lex.load_file(dict, &table)
            .with_context(|| format!("读取主词库 {} 失败", dict.display()))?;
        let mut out = Vec::with_capacity(chars.len());
        for ch in &chars {
            let readings = lex.char_readings(*ch, &table);
            match readings.len() {
                0 => {
                    anyhow::bail!("词库不认识「{ch}」，请手动给出音节：srf dict add {word} <音节…>")
                }
                1 => out.push(readings[0].clone()),
                _ => anyhow::bail!(
                    "「{ch}」有多个读音：{}。请手动给出音节：srf dict add {word} <音节…>",
                    readings.join(" / ")
                ),
            }
        }
        out
    } else {
        syllables.to_vec()
    };

    if syls.len() != chars.len() {
        anyhow::bail!(
            "音节数 {} 和字数 {} 不一致：{}",
            syls.len(),
            chars.len(),
            syls.join(" ")
        );
    }
    for s in &syls {
        if table.lookup(s).is_none() {
            anyhow::bail!("`{s}` 不是合法音节");
        }
    }

    let path = user_words_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("创建用户目录 {} 失败", dir.display()))?;
    }
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    // 同一个词只留最新一条：改权重或改注音都走这一条路
    let mut lines: Vec<String> = old
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter(|line| line.split('\t').next().unwrap_or("").trim() != word)
        .map(str::to_string)
        .collect();
    lines.push(format!("{word}\t{}\t{weight:.0}", syls.join(" ")));
    let mut text =
        String::from("# DLZ-SRF 用户词库：srf dict add / rm 维护，引擎每次启动都会叠在主词库上\n");
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    std::fs::write(&path, text).with_context(|| format!("写入 {} 失败", path.display()))?;

    println!("已加入：{word} → {}", syls.join(" "));
    println!("文件：{}", path.display());
    if srf_ipc::shm::request_shutdown() {
        println!("已通知正在运行的引擎退出，下一次按键会用新词库重新加载");
    } else {
        println!("引擎当前没在运行，下次打字时自然会读到");
    }
    Ok(())
}

fn dict_list() -> Result<()> {
    let path = user_words_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            println!("用户词库还是空的：{}", path.display());
            println!("用法：srf dict add 控制器 kong zhi qi");
            return Ok(());
        }
        Err(err) => return Err(err).with_context(|| format!("读取 {} 失败", path.display())),
    };
    let mut count = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 2 {
            continue;
        }
        count += 1;
        println!(
            "{:<16} {:<28} {}",
            cols[0],
            cols[1],
            cols.get(2).unwrap_or(&"")
        );
    }
    println!("\n{count} 条，文件：{}", path.display());
    Ok(())
}

fn dict_rm(word: &str) -> Result<()> {
    let word = word.trim();
    let path = user_words_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("用户词库还是空的：{}", path.display())
        }
        Err(err) => return Err(err).with_context(|| format!("读取 {} 失败", path.display())),
    };
    let mut kept = 0;
    let mut out = String::new();
    for line in text.lines() {
        let is_empty = line.trim().is_empty();
        let same = line.split('\t').next().unwrap_or("").trim() == word;
        if is_empty || line.starts_with('#') || !same {
            out.push_str(line);
            out.push('\n');
            if !is_empty && !line.starts_with('#') {
                kept += 1;
            }
        }
    }
    std::fs::write(&path, out).with_context(|| format!("写入 {} 失败", path.display()))?;
    println!("已删除：{word}（剩余 {kept} 条）");
    if srf_ipc::shm::request_shutdown() {
        println!("已通知正在运行的引擎退出，下一次按键会用新词库重新加载");
    }
    Ok(())
}

/// 导入本地词库：解析 → 过滤 → 保存成一本可管理的独立词库。
///
/// 过滤规则和手加词一样严：音节数必须等于字数、音节必须在音节表里、
/// 词条里不能夹拉丁字母或数字（这类词条进 KVD 也打不出来，只会占索引）。
/// 文件默认启用；之后可以用 `srf dict disable/enable/remove/export` 管理。
/// 递归复制目录：目标里已有的文件不覆盖，也不删源目录。返回复制的文件数。
fn copy_dir_missing(from: &Path, to: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(from) else {
        return 0;
    };
    let mut copied = 0;
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copied += copy_dir_missing(&src, &dst);
        } else if src.is_file() && !dst.exists() {
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&src, &dst).is_ok() {
                copied += 1;
            }
        }
    }
    copied
}

fn dict_import_scel(files: &[PathBuf], dry_run: bool) -> Result<()> {
    use srf_engine::scel;

    let settings = load_settings();
    let table = SyllableTable::with_correction(
        &settings.engine.fuzzy_pairs(),
        &settings.engine.correction_pairs(),
    );
    let user_dir = settings.dict.user_dir.clone();
    // 允许直接给文件夹：递归收集里面的词库文件批量导入
    let mut expanded: Vec<PathBuf> = Vec::new();
    for item in files {
        if item.is_dir() {
            match srf_engine::libraries::collect_import_files(item) {
                Ok(list) if list.is_empty() => eprintln!(
                    "{}：没有找到词库文件（支持 .scel / .txt / .dict / .bdict / .kvd）",
                    item.display()
                ),
                Ok(list) => {
                    println!("{}：找到 {} 个词库文件", item.display(), list.len());
                    expanded.extend(list);
                }
                Err(err) => eprintln!("{err}"),
            }
        } else {
            expanded.push(item.clone());
        }
    }
    let files = expanded.as_slice();
    if files.is_empty() {
        anyhow::bail!("没有可导入的词库文件");
    }
    if dry_run {
        let mut resolved = 0usize;
        let mut baidu_parsed = 0usize;
        let mut failed = 0usize;
        for file in files {
            let bytes = std::fs::read(file)?;
            if bytes.starts_with(b"biptbdsw") {
                match srf_engine::libraries::inspect_bdict(&bytes) {
                    Ok(entries) if entries > 0 => {
                        baidu_parsed += entries;
                        println!(
                            "{}：百度 bdict，解析到 {} 条，导入时还会过滤与去重（--dry-run 未写入）",
                            file.display(),
                            entries
                        );
                    }
                    Ok(_) => {
                        failed += 1;
                        println!(
                            "{}：百度 bdict 没有词条记录（--dry-run 未写入）",
                            file.display()
                        );
                    }
                    Err(err) => {
                        failed += 1;
                        println!(
                            "{}：百度 bdict 解析失败：{err}（--dry-run 未写入）",
                            file.display()
                        );
                    }
                }
                continue;
            }
            if srf_engine::libraries::is_thuocl_word_list(&bytes) {
                println!(
                    "{}：THUOCL 词频文本，仅存档，等待拼音来源后接入中文候选（--dry-run 未写入）",
                    file.display()
                );
                continue;
            }
            let dict = scel::read_file(file).map_err(anyhow::Error::msg)?;
            let valid = dict
                .entries
                .iter()
                .filter(|e| {
                    e.syllables.len() == e.word.chars().count()
                        && e.word.chars().all(|c| !c.is_ascii())
                        && e.syllables.iter().all(|s| table.lookup(s).is_some())
                })
                .count();
            println!(
                "{}：{} 条，可导入 {valid} 条，将过滤 {} 条（--dry-run 未写入）",
                dict.title,
                dict.entries.len(),
                dict.entries.len() - valid
            );
            resolved += valid;
        }
        println!("\n文本/搜狗可导入 {resolved} 条；百度解析到 {baidu_parsed} 条（未过滤）。");
        if failed > 0 {
            anyhow::bail!("{failed} 个百度词库未通过导入检查，未写入任何词库");
        }
        return Ok(());
    }

    let mut done = 0usize;
    let mut failed = 0usize;
    let mut any_enabled = false;
    for file in files {
        match srf_engine::libraries::import_file(&user_dir, &table, file) {
            Ok((meta, report)) => {
                done += 1;
                any_enabled |= meta.enabled;
                println!(
                    "{} → 词库「{}」[{}]：{} 条，已{}",
                    file.display(),
                    meta.name,
                    meta.id,
                    meta.entries,
                    if meta.enabled { "启用" } else { "禁用" }
                );
                println!(
                    "  跳过：字数不符 {} / 非法音节 {} / 含字母数字 {} / 重复 {}",
                    report.skipped_len,
                    report.skipped_syllable,
                    report.skipped_ascii,
                    report.skipped_duplicate
                );
                println!(
                    "  目录：{}",
                    srf_engine::libraries::library_dir(&user_dir, &meta.id).display()
                );
            }
            Err(err) => {
                failed += 1;
                eprintln!("{}：导入失败：{err}", file.display());
            }
        }
    }
    if any_enabled {
        note_engine_restart();
    }
    if done == 0 && failed > 0 {
        anyhow::bail!("{failed} 个文件都没有导入成功");
    }
    Ok(())
}

/// 改完词库后通知正在运行的引擎退出，下一次按键 TIP 会拉起新引擎重读。
fn note_engine_restart() {
    if srf_ipc::shm::request_shutdown() {
        println!("已通知正在运行的引擎退出，下一次按键会用新词库重新加载");
    } else {
        println!("引擎当前没在运行，下一次按键生效");
    }
}

fn dict_libs() -> Result<()> {
    let settings = load_settings();
    let user_dir = settings.dict.user_dir;
    let libs = srf_engine::libraries::list(&user_dir);
    if libs.is_empty() {
        println!("还没有导入词库。");
        println!("  导入本地词库：srf dict import-scel <文件>…");
        println!("  接入雾凇词库：srf dict rime-ice");
        return Ok(());
    }
    println!(
        "{:<20} {:<6} {:>10}  {:<16} 名称 / 来源",
        "ID", "状态", "词条", "更新时间"
    );
    for m in &libs {
        println!(
            "{:<20} {:<6} {:>10}  {:<16} {}（{}）",
            m.id,
            if m.enabled { "启用" } else { "禁用" },
            m.entries,
            m.updated_at,
            m.name,
            m.kind_label()
        );
        let mut source = String::new();
        if !m.source.is_empty() {
            source.push_str(&m.source);
        }
        if !m.commit.is_empty() {
            if !source.is_empty() {
                source.push_str(" @ ");
            }
            source.push_str(&m.commit);
        }
        if !source.is_empty() {
            println!("{:<20} 来源：{source}", "");
        }
    }
    println!(
        "\n共 {} 本，目录：{}",
        libs.len(),
        srf_engine::libraries::dicts_dir(&user_dir).display()
    );
    Ok(())
}

fn dict_set_enabled(id: &str, enabled: bool) -> Result<()> {
    let user_dir = load_settings().dict.user_dir;
    let meta =
        srf_engine::libraries::set_enabled(&user_dir, id, enabled).map_err(anyhow::Error::msg)?;
    println!(
        "已{}词库「{}」（{} 条）",
        if enabled { "启用" } else { "禁用" },
        meta.name,
        meta.entries
    );
    note_engine_restart();
    Ok(())
}

fn dict_remove(id: &str) -> Result<()> {
    let user_dir = load_settings().dict.user_dir;
    let meta = srf_engine::libraries::remove(&user_dir, id).map_err(anyhow::Error::msg)?;
    println!("已删除词库「{}」（{} 条）", meta.name, meta.entries);
    note_engine_restart();
    Ok(())
}

fn dict_export(id: &str, out: &Path, raw: bool) -> Result<()> {
    let user_dir = load_settings().dict.user_dir;
    let written =
        srf_engine::libraries::export(&user_dir, id, out, raw).map_err(anyhow::Error::msg)?;
    println!("已导出到 {}", written.display());
    Ok(())
}

fn dict_rime_ice(git_ref: &str, from: Option<&Path>, cache: Option<&Path>) -> Result<()> {
    let settings = load_settings();
    let user_dir = settings.dict.user_dir.clone();
    let table = srf_engine::rime_ice::build_table();
    let (meta, _stats) = match from {
        Some(dir) => {
            let label = if git_ref == "main" { "local" } else { git_ref };
            srf_engine::rime_ice::update_from_dir(&user_dir, &table, dir, label)
        }
        None => srf_engine::rime_ice::update_remote(
            &user_dir,
            &table,
            Some(git_ref),
            cache,
            &mut |msg| println!("  {msg}"),
        ),
    }
    .map_err(anyhow::Error::msg)?;
    println!(
        "雾凇拼音词库已更新：{} 条，版本 {}，位置 {}",
        meta.entries,
        meta.commit,
        srf_engine::libraries::library_dir(&user_dir, &meta.id).display()
    );
    println!("状态：{}", if meta.enabled { "启用" } else { "禁用" });
    if meta.enabled {
        note_engine_restart();
    }
    Ok(())
}

/// 把用户目录里的自定义短语与日期插件装进引擎。引擎进程和 `srf type` 共用。
fn load_engine_plugins(engine: &mut Engine, settings: &Settings) {
    let user_dir = &settings.dict.user_dir;
    let phrases = srf_engine::phrase::PhraseBook::load(user_dir);
    let dates = srf_engine::date::load(user_dir);
    engine.set_plugins(phrases, dates);
}

fn type_input(
    input: &str,
    dict: &Path,
    limit: usize,
    fuzzy: bool,
    correct: bool,
    verbose: bool,
    grammar: Option<&Path>,
    grammar_weight: Option<f32>,
    hour: u32,
) -> Result<()> {
    let rules = if fuzzy { fuzzy_rules() } else { Vec::new() };
    let corrections = if correct {
        Settings::default().engine.correction_pairs()
    } else {
        Vec::new()
    };
    let table = SyllableTable::with_correction(&rules, &corrections);

    let started = Instant::now();
    let mut lex = Lexicon::new();
    let (added, _) = lex
        .load_file(dict, &table)
        .with_context(|| format!("读取词库 {} 失败", dict.display()))?;
    // 试打也要带上启用中的导入词库与用户词库，否则 srf type 和 TIP 结果对不上
    let settings = load_settings();
    let mut lib_added = 0usize;
    for lib in srf_engine::libraries::load_enabled(&mut lex, &table, &settings.dict.user_dir) {
        lib_added += lib.added + lib.merged;
    }
    let user_words = settings.dict.user_dir.join("words.txt");
    let user_added = lex
        .load_user_file(&user_words, &table)
        .map(|(n, _)| n)
        .unwrap_or(0);
    let load_time = started.elapsed();
    if verbose {
        eprintln!(
            "词库 {added} 条 + 导入词库 {lib_added} 条 + 用户词 {user_added} 条，加载 {load_time:.0?}"
        );
    }

    let mut engine = Engine::new(
        table,
        lex,
        Bigram::new(),
        Learning::new(),
        settings.engine.clone(),
    );
    load_engine_plugins(&mut engine, &settings);
    if let Some(weight) = grammar_weight {
        engine.config_mut().grammar_weight = weight;
    }
    // 时间感知排序：试打时也按时钟来，这样命令行看到的顺序和 TIP 里一致。
    // `--hour` 可以假装成别的时段，用来对照加分到底有没有起作用。
    let slot = TimeSlot::from_hour(hour);
    engine.set_time_slot(slot);
    if verbose {
        eprintln!("时段 {slot:?}（{hour} 点）");
    }
    if engine.config().grammar_weight > 0.0 {
        let path = grammar
            .map(Path::to_path_buf)
            .or_else(|| find_grammar(dict));
        match path {
            Some(p) => match Grammar::open(&p) {
                Ok(g) => {
                    if verbose {
                        let units = g.unit_count();
                        let shown = p.display().to_string();
                        eprintln!("语言模型 {units} 个单元，{shown}");
                    }
                    engine.set_grammar(Some(g));
                }
                Err(err) => eprintln!("语言模型读不出来（{err}），按无模型运行"),
            },
            None => {
                if verbose {
                    eprintln!("没有找到语言模型，按无模型运行");
                }
            }
        }
    }

    // 空格是手动分词：转成引擎认的强制分隔符，`xi an` 只能切成 `xi'an`，
    // 不会合成「先」；`ni hao` 仍然是「你好」。
    let normalized = normalize_type_input(input);

    let started = Instant::now();
    let candidates = engine.candidates(&normalized, limit);
    let held = started.elapsed();

    if candidates.is_empty() {
        println!("（无候选）");
        return Ok(());
    }
    for (i, c) in candidates.iter().enumerate() {
        let part = if c.consumed < normalized.len() {
            format!(" ⟨前{}字节⟩", c.consumed)
        } else {
            String::new()
        };
        if verbose {
            println!(
                "{:>2}. {:<12} {:<8} {:+.3}{part}",
                i + 1,
                c.text,
                c.kind.as_str(),
                c.score
            );
        } else {
            println!("{:>2}. {}{part}", i + 1, c.text);
        }
    }
    if verbose {
        eprintln!(
            "{} 个候选，{:.3} ms",
            candidates.len(),
            held.as_secs_f64() * 1e3
        );
    }
    Ok(())
}

/// 把试打输入里的空白转成手打分隔符：`xi an` → `xi'an`。
///
/// 连续空白只算一个分隔符，首尾空白忽略；输入里已经手打了 `'`，旁边的空白
/// 不再补第二个。没有空白时原样返回，让 `xi'an` 这类写法照旧生效。
fn normalize_type_input(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_separator = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            pending_separator = true;
            continue;
        }
        if ch == '\'' {
            // 手打的单引号本身就是分隔符，旁边的空白不用再补一个
            pending_separator = false;
            out.push(ch);
            continue;
        }
        if pending_separator && !out.is_empty() && !out.ends_with('\'') {
            out.push('\'');
        }
        pending_separator = false;
        out.push(ch);
    }
    out
}

/// 按配置找主词库文件：主词库目录下的 `lexicon.txt` 优先，其次安装根目录的
/// `data/lexicon.txt`（老版本安装布局），最后开发目录的 `data/lexicon.txt`。
fn resolve_dict_file(settings: &Settings) -> PathBuf {
    let configured = settings.dict.dir.join("lexicon.txt");
    if configured.is_file() {
        return configured;
    }
    let root_data = Settings::root_dir().join("data").join("lexicon.txt");
    if root_data.is_file() {
        return root_data;
    }
    let dev = PathBuf::from("data").join("lexicon.txt");
    if dev.is_file() {
        return dev;
    }
    configured
}

/// 词级语言模型在哪。
///
/// 安装版把模型放在词库同目录 `grammar.gram`；开发时留在 `data/grammars/` 下。
/// 两种布局都从词库路径推出来，TIP 那边不用知道这件事。
fn find_grammar(dict: &Path) -> Option<PathBuf> {
    let dir = dict.parent()?;
    let candidates = [
        dir.join("grammar.gram"),
        dir.join("grammars").join("zh-hans-t-essay-bgw.gram"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// 把按设备统计（`stats.json`）写回磁盘；`None` 表示文件来自更高版本或已损坏，保持原样。
fn save_usage(usage: &Option<srf_stats::Usage>, path: &std::path::Path) -> bool {
    let Some(usage) = usage else {
        return false;
    };
    match usage.save(path) {
        Ok(()) => true,
        Err(err) => {
            emit!("按设备统计保存失败：{err}");
            false
        }
    }
}

/// 引擎进程：加载词库后挂在共享内存上等请求。
/// 这里只做一件事——把请求翻译成候选。分词、上屏、光标跟随都在 TIP 那边；
/// 引擎进程没有窗口、不碰 UI，崩溃了也不会带走正在打字的程序。
fn serve(dict_arg: Option<&Path>, idle_exit: Option<u64>, max_requests: u64) -> Result<()> {
    use srf_ipc::shm::{Channel, InstanceGuard};
    use srf_ipc::{Op, Response};

    // 由系统自启拉起时不带窗口：输入法后台进程弹个黑框比什么都扎眼
    hide_console();

    // 先抢单实例锁，再读词库：同时被几个宿主进程拉起时，只留一个，
    // 其余立刻退出，省下这几百毫秒和 147 MB
    let _guard = match InstanceGuard::try_acquire() {
        Some(guard) => guard,
        None => {
            emit!("已有引擎在运行，本次启动退出");
            return Ok(());
        }
    };

    let channel = Channel::create().context("创建共享内存失败（另一台引擎在跑？）")?;
    // 登记 PID：TIP 用死活探针判断「通道还在、引擎没了」的残影状态。
    // 必须放在读词库之前：读库要半秒，这期间头部若还挂着上一个（已退出的）
    // 引擎 PID，TIP 每次按键都会误判「引擎已退出」而重复拉起进程。
    channel.publish_engine_pid(std::process::id());

    // 设置界面保存后发这个事件让引擎自己退出，下一次按键 TIP 会用新配置重新拉起。
    let shutdown = srf_ipc::shm::create_shutdown_event().ok();
    if let Some(h) = shutdown {
        srf_ipc::shm::clear_shutdown(h);
    }
    // 引擎必须读和 TIP 同一份配置。以前这里写的是 `Settings::default()`，
    // 结果是「TIP 里改的模糊音、每页候选数、纠错在引擎这边完全不生效」。
    let settings = load_settings();
    // 空闲退出时长：命令行显式给了就用它，否则跟随配置（0 = 常驻）。
    let idle_exit = idle_exit.unwrap_or(settings.engine.idle_exit_secs);
    // 显式 --dict 优先（命令行测试、开发）；否则用配置里的主词库目录，
    // 目录里没找到时退回安装根目录的 data（兼容老配置）。
    let dict = match dict_arg {
        Some(p) => p.to_path_buf(),
        None => resolve_dict_file(&settings),
    };
    let _ = std::fs::create_dir_all(&settings.dict.user_dir);
    emit!("词库路径：{}", dict.display());
    let learn_path = settings.dict.user_dir.join("learning.txt");
    // 统计与学习各存各的文件：关掉统计不该影响词频，反过来也一样。
    let stats_path = srf_stats::path_in(&settings.dict.user_dir);
    let stats_on = settings.stats.enabled;
    let mut stats = srf_stats::Store::load(&stats_path);
    // 按设备拆分的同步统计（stats.json）：旧版只有 stats.tsv 时先把历史记到本机名下；
    // 文件来自更高版本或已损坏时保持原样，打字照常，仅用 stats.tsv 记账。
    let usage_path = srf_stats::usage_path_in(&settings.dict.user_dir);
    let device = srf_config::validate_device_name(&settings.sync.device)
        .unwrap_or_else(|_| srf_config::default_device_name());
    let mut usage = match srf_stats::Usage::load(&usage_path) {
        Ok(mut usage) => {
            if usage.reconcile_local(&stats, &device) {
                let _ = usage.save(&usage_path);
            }
            Some(usage)
        }
        Err(err) => {
            emit!("按设备统计不可用：{err}");
            None
        }
    };
    let mut usage_dirty = false;
    // 时间感知排序：开关关着就完全不读时钟，也别在每轮循环里判断
    let time_aware = settings.rank.time_aware;

    // 模糊音与纠错是两种不同的东西，分开交给音节表：
    // 模糊音是「两种写法都对」（`zong` ↔ `zhong`），做成等价类；
    // 纠错是「这种写法不存在，改一下才对」（`yign` → `ying`），在切分时
    // 按一遍规则补出边，并带一个代价让它排在正常候选后面。
    let fuzzy = settings.engine.fuzzy_pairs();
    let corrections = settings.engine.correction_pairs();
    let table = SyllableTable::with_correction(&fuzzy, &corrections);
    let started = Instant::now();
    let mut lex = Lexicon::new();
    let (added, skipped) = lex
        .load_file(&dict, &table)
        .with_context(|| format!("读取词库 {} 失败", dict.display()))?;
    // 导入词库：`<user_dir>\dicts\` 下启用中的词库，按清单顺序叠在主词库上。
    let loaded_libs =
        srf_engine::libraries::load_enabled(&mut lex, &table, &settings.dict.user_dir);
    for lib in &loaded_libs {
        emit!(
            "导入词库「{}」{} 条（新增 {} / 合并 {} / 跳过 {}）",
            lib.meta.name,
            lib.meta.entries,
            lib.added,
            lib.merged,
            lib.skipped
        );
    }
    // 用户词库：`srf dict add` 写的那一份，叠在主词库上面。
    // 装好的主词库是只读快照，补词不该动它。
    let user_words = settings.dict.user_dir.join("words.txt");
    let user_added = match lex.load_user_file(&user_words, &table) {
        Ok((n, bad)) => {
            if bad > 0 {
                emit!("用户词库有 {bad} 行读不出来（音节不合法或格式不对）");
            }
            n
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
        Err(err) => {
            emit!("用户词库读不出来（{err}），按空处理");
            0
        }
    };
    if user_added > 0 {
        emit!("用户词库 {user_added} 条（{}）", user_words.display());
    }

    let learning = match Learning::load(&learn_path) {
        Ok(l) => l,
        Err(err) => {
            emit!("学习记录读不出来（{}），按空记录启动", err);
            Learning::new()
        }
    };
    let learned_words = learning.word_count();
    let mut engine = Engine::new(table, lex, Bigram::new(), learning, settings.engine.clone());
    load_engine_plugins(&mut engine, &settings);
    // 自造词：上次学到的词按文本重新插回词库。换过词表也照样认，
    // 只有「词表本来就有这个词」时才跳过。
    let restored = engine.restore_phrases();
    if settings.engine.grammar_weight > 0.0
        && let Some(path) = find_grammar(&dict)
    {
        match Grammar::open(&path) {
            Ok(g) => {
                let units = g.unit_count();
                let shown = path.display().to_string();
                g.prefetch();
                emit!("语言模型 {units} 个单元（{shown}）");
                engine.set_grammar(Some(g));
            }
            Err(err) => emit!("语言模型读不出来（{err}），按无模型运行"),
        }
    }
    emit!(
        "词库 {added} 条（跳过 {skipped}），加载 {:.0?}；学习记录 {learned_words} 词，自造词 {restored} 条",
        started.elapsed()
    );

    emit!("引擎就绪，等 TIP 请求（Ctrl+C 退出）");

    // 自动同步：启动 3 秒后在主循环里跑一次（空着或者已经闲下来时）。
    // 先让引擎把脏的学习记录/统计落盘，再同步；同步拉到变化就直接退出，
    // 下一次按键 TIP 会用新数据重新拉起引擎。这样不会出现旧进程退出时
    // 把刚拉下来的 learning.txt / stats.tsv 盖回去的问题。
    let auto_sync: Option<(Instant, PathBuf, PathBuf, srf_config::Sync)> = {
        let config_path = Settings::default_path();
        let token_ready = srf_sync::token::token_path(&config_path).is_file();
        if settings.sync.enabled
            && settings.sync.auto
            && !settings.sync.repo.trim().is_empty()
            && token_ready
        {
            Some((
                Instant::now() + std::time::Duration::from_secs(3),
                config_path,
                settings.dict.user_dir.clone(),
                settings.sync.clone(),
            ))
        } else {
            None
        }
    };
    let mut auto_sync_tried = false;
    let mut skip_final_save = false;
    // 自动同步在后台线程里跑：首次同步要上传很多文件、可能花几分钟，
    // 不能堵住主循环，否则 TIP 80 ms 的候选请求全部超时，所有窗口都打不出候选。
    let mut sync_rx: Option<
        std::sync::mpsc::Receiver<Result<srf_sync::Report, srf_sync::SyncError>>,
    > = None;

    // 一次请求最多给这么多候选。共享区现在放得下 64 个，够翻七页；
    // 再往后的翻页由 TIP 带 `page_start` 续拉，不必一次全给。
    const SERVE_LIMIT: usize = srf_ipc::MAX_CANDIDATES;
    let mut handled: u64 = 0;
    let mut idle_ms: u64 = 0;
    let wait_ms: u32 = 500;
    let mut last_save = Instant::now();
    // 学习记录最多 10 秒落一次盘：学到的词不至于因为引擎被强杀全丢，
    // 也不至于每敲一个字就写一次磁盘。
    const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

    loop {
        // 设置界面要求重启：这一轮可能刚答完，干净退出
        if let Some(h) = shutdown
            && srf_ipc::shm::shutdown_requested(h)
        {
            emit!("收到重启请求，退出");
            break;
        }
        // 后台同步结束了吗：拉到变化就退出，下一次按键 TIP 会带着新数据重新拉起引擎。
        let recv = sync_rx.as_ref().map(|rx| rx.try_recv());
        match recv {
            Some(Ok(Ok(report))) => {
                sync_rx = None;
                emit!("自动同步：{}", report.summary());
                if report.config_changed || report.user_data_changed {
                    // 合并结果已经写到磁盘，内存里的旧数据不能留到退出时落盘。
                    skip_final_save = true;
                    emit!("同步拉到变化，退出让新数据生效");
                    break;
                }
                // 同步期间攒下的词频与统计现在补写，避免和同步读写同一批文件打架。
                if engine.learning().is_dirty() {
                    let _ = engine.learning_mut().save(&learn_path);
                }
                if stats.is_dirty() {
                    let _ = stats.save(&stats_path);
                }
                if usage_dirty {
                    usage_dirty = !save_usage(&usage, &usage_path);
                }
                last_save = Instant::now();
            }
            Some(Ok(Err(err))) => {
                sync_rx = None;
                emit!("自动同步失败（不影响打字）：{err}");
                if engine.learning().is_dirty() {
                    let _ = engine.learning_mut().save(&learn_path);
                }
                if stats.is_dirty() {
                    let _ = stats.save(&stats_path);
                }
                if usage_dirty {
                    usage_dirty = !save_usage(&usage, &usage_path);
                }
                last_save = Instant::now();
            }
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => {}
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                sync_rx = None;
                emit!("自动同步失败（同步线程意外退出，不影响打字）");
            }
            None => {}
        }
        let sync_running = sync_rx.is_some();
        // 自动同步：到点后挑一个没人在打字的时机在后台跑一次。
        if !auto_sync_tried
            && !sync_running
            && let Some((due, config_path, user_dir, cfg)) = &auto_sync
            && Instant::now() >= *due
            && (handled == 0 || idle_ms >= 1500)
        {
            auto_sync_tried = true;
            if engine.learning().is_dirty() {
                let _ = engine.learning_mut().save(&learn_path);
            }
            if stats.is_dirty() {
                let _ = stats.save(&stats_path);
            }
            if usage_dirty {
                usage_dirty = !save_usage(&usage, &usage_path);
            }
            let config_path = config_path.clone();
            let user_dir = user_dir.clone();
            let cfg = cfg.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            match std::thread::Builder::new()
                .name("srf-auto-sync".into())
                .spawn(move || {
                    let result = srf_sync::sync(&config_path, &user_dir, &cfg);
                    let _ = tx.send(result);
                }) {
                Ok(_) => sync_rx = Some(rx),
                Err(err) => emit!("自动同步启动失败（不影响打字）：{err}"),
            }
        }
        // 时间感知排序：过了一个时段才更新一次。引擎是长驻进程，
        // 早上开着，到中午同一个进程还得知道现在是中午。
        if time_aware {
            let slot = srf_engine::TimeSlot::from_hour(local_hour());
            if slot != engine.time_slot() {
                engine.set_time_slot(slot);
            }
        }
        match channel.wait_request(wait_ms) {
            Some(req) => {
                idle_ms = 0;
                if req.op == Op::Stats as u8 {
                    // 上屏统计：字数由引擎数，TIP 只报耗时
                    if stats_on {
                        let chars = req
                            .composition_text()
                            .chars()
                            .filter(|c| !c.is_whitespace())
                            .count() as u64;
                        let today = srf_stats::today();
                        stats.add(&today, chars, req.elapsed_ms as u64);
                        if chars > 0
                            && let Some(usage) = usage.as_mut()
                        {
                            usage.add(&today, &device, chars);
                            usage_dirty = true;
                        }
                    }
                    channel.publish(&Response::empty(req.seq));
                    handled += 1;
                    if sync_rx.is_none()
                        && last_save.elapsed() >= SAVE_EVERY
                        && (stats.is_dirty() || usage_dirty)
                    {
                        if stats.is_dirty() {
                            let _ = stats.save(&stats_path);
                        }
                        if usage_dirty {
                            usage_dirty = !save_usage(&usage, &usage_path);
                        }
                        last_save = Instant::now();
                    }
                    continue;
                }
                if req.op == Op::Learn as u8 {
                    // 上屏记录：更新词频与搭配，不产生候选
                    engine.observe(req.composition_text(), req.previous_text());
                    channel.publish(&Response::empty(req.seq));
                    handled += 1;
                    if sync_rx.is_none()
                        && last_save.elapsed() >= SAVE_EVERY
                        && engine.learning().is_dirty()
                    {
                        let _ = engine.learning_mut().save(&learn_path);
                        last_save = Instant::now();
                    }
                    continue;
                }
                if req.op == Op::AdjustWeight as u8 {
                    // 右键候选调权：提升/降低候选文本的权重，立即落盘
                    let word = req.adjust_word().to_string();
                    let raise = req.adjust_raise();
                    let after = engine.adjust_weight(&word, raise);
                    if sync_rx.is_none() {
                        let _ = engine.learning_mut().save(&learn_path);
                    }
                    emit!(
                        "候选「{}」权重{} → 偏移 {after:+.2}",
                        word,
                        if raise { "提升" } else { "降低" }
                    );
                    channel.publish(&Response::empty(req.seq));
                    handled += 1;
                    continue;
                }
                if req.op == Op::LearnPhrase as u8 {
                    // 自造词：上屏的字 + 打它的拼音。学不学由引擎按开关和读音判断，
                    // 这里只管转发——TIP 不该知道「哪种拼音算说得清」。
                    let pinyin = req.phrase_pinyin().to_ascii_lowercase();
                    engine.learn_phrase(req.phrase_text(), &pinyin);
                    // 自造词请求通常是本次上屏后的最后一条 IPC；立即保存，
                    // 避免 10 秒定时保存前引擎空闲退出或被系统关闭时丢失。
                    channel.publish(&Response::empty(req.seq));
                    if sync_rx.is_none() && engine.learning().is_dirty() {
                        if let Err(err) = engine.learning_mut().save(&learn_path) {
                            emit!("自造词保存失败：{err}");
                        }
                        last_save = Instant::now();
                    }
                    handled += 1;
                    continue;
                }

                let input = req.composition_text().to_ascii_lowercase();
                let page_size = req.page_size.max(1) as usize;
                let page_start = req.page_start as usize;

                let all = engine.candidates(&input, SERVE_LIMIT.max(page_start + page_size));
                let mut resp = Response::empty(req.seq);
                resp.total = all.len().min(srf_ipc::MAX_CANDIDATES) as u16;
                let mut count = 0usize;
                for cand in all.iter().skip(page_start).take(page_size) {
                    if count >= srf_ipc::MAX_CANDIDATES {
                        break;
                    }
                    resp.candidates[count] = srf_ipc::IpcCandidate::with_consumed(
                        &cand.text,
                        cand.score,
                        cand.kind.code(),
                        cand.consumed,
                    );
                    count += 1;
                }
                resp.count = count as u16;
                tracing::debug!(
                    input = %input,
                    count,
                    kind = ?all.first().map(|c| c.kind.as_str()),
                    "已应答"
                );
                channel.publish(&resp);

                handled += 1;
                if max_requests > 0 && handled >= max_requests {
                    emit!("已处理 {handled} 个请求，退出");
                    break;
                }
                if sync_rx.is_none() && last_save.elapsed() >= SAVE_EVERY {
                    if engine.learning().is_dirty() {
                        let _ = engine.learning_mut().save(&learn_path);
                    }
                    if stats.is_dirty() {
                        let _ = stats.save(&stats_path);
                    }
                    if usage_dirty {
                        usage_dirty = !save_usage(&usage, &usage_path);
                    }
                    last_save = Instant::now();
                }
            }
            None => {
                idle_ms += wait_ms as u64;
                // 自动同步还挂在后台时别急着空闲退出，等它跑完再走。
                if idle_exit > 0 && idle_ms >= idle_exit * 1000 && sync_rx.is_none() {
                    emit!("空闲 {idle_exit}s，退出");
                    break;
                }
            }
        }
    }

    // 退出前一定落盘：这些是用户敲出来的词频，丢了要重新「教」一遍。
    // 自动同步拉到新数据（或同步还在读写文件）时跳过，免得用旧内存盖掉刚合并的文件。
    if !skip_final_save && sync_rx.is_none() {
        if let Err(err) = engine.learning_mut().save(&learn_path) {
            emit!("学习记录保存失败：{err}");
        } else {
            emit!(
                "学习记录已保存（{} 词）→ {}",
                engine.learning().word_count(),
                learn_path.display()
            );
        }
        if stats.is_dirty() {
            match stats.save(&stats_path) {
                Ok(()) => emit!("输入统计已更新 → {}", stats_path.display()),
                Err(err) => emit!("输入统计保存失败：{err}"),
            }
        }
        if usage_dirty && let Some(usage) = usage.as_ref() {
            match usage.save(&usage_path) {
                Ok(()) => emit!("按设备统计已更新 → {}", usage_path.display()),
                Err(err) => emit!("按设备统计保存失败：{err}"),
            }
        }
    }
    // 退出信号是手动重置事件，不清掉的话下一个引擎一启动就会被立刻打死
    if let Some(h) = shutdown {
        srf_ipc::shm::clear_shutdown(h);
        unsafe { windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(h)) }
            .ok();
    }
    Ok(())
}

/// 读配置，读不出来就用默认值并能跑。
///
/// 引擎进程由 TIP 拉起，没有控制台给人看报错，所以这里任何失败都必须降级而不是退出。
fn load_settings() -> Settings {
    let path = Settings::default_path();
    match Settings::load_or_create(&path) {
        Ok(s) => s,
        Err(err) => {
            emit!("配置读不出来（{err}），按默认值启动");
            Settings::default()
        }
    }
}

/// 本机当前小时（0–23）。读不出来时返回 24——`TimeSlot::from_hour` 会把它判成
/// 「不知道几点」，于是不加时段分，而不是错加一个时段的分。
fn local_hour() -> u32 {
    #[cfg(windows)]
    unsafe {
        let st = windows::Win32::System::SystemInformation::GetLocalTime();
        st.wHour as u32
    }
    #[cfg(not(windows))]
    {
        24
    }
}

/// 模拟一次 TIP 请求，打印引擎返回的候选。
fn probe(input: &str, timeout: u32) -> Result<()> {
    use srf_ipc::shm::Channel;
    use std::time::Instant;

    let channel = Channel::connect().context("连不上引擎进程：先运行 `srf serve`")?;

    let req = srf_ipc::Request::candidates(input, 0, 9);

    let started = Instant::now();
    let seq = channel.submit(&req);
    let resp = channel
        .wait_response(seq, timeout)
        .context("引擎没有在超时内应答")?;
    let rtt = started.elapsed();

    println!(
        "{input} → {} 个候选（往返 {:.2} ms）",
        resp.items().len(),
        rtt.as_secs_f64() * 1e3
    );
    for (i, c) in resp.items().iter().enumerate() {
        println!(
            "{:>2}. {}  [{:.3}] kind={}",
            i + 1,
            c.text(),
            c.score,
            c.kind
        );
    }
    Ok(())
}

/// 模拟一次上屏统计。验证「TIP 发 → 引擎算 → 落盘」这条链路，
/// 不用真去打字，也不用等引擎那 10 秒的落盘周期（这里直接让引擎退出落盘）。
fn probe_stats(text: &str, elapsed_ms: u32, timeout: u32) -> Result<()> {
    use srf_ipc::shm::Channel;

    let channel = Channel::connect().context("连不上引擎进程：先运行 `srf serve`")?;
    let seq = channel.submit(&srf_ipc::Request::stats(text, elapsed_ms));
    channel
        .wait_response(seq, timeout)
        .context("引擎没有在超时内应答")?;
    println!("已发送统计：{text:?}，用时 {elapsed_ms} ms");
    Ok(())
}

/// 配置默认值里的模糊音规则，`"zh=z"` → `("zh", "z")`。
fn fuzzy_rules() -> Vec<(String, String)> {
    Settings::default()
        .engine
        .fuzzy
        .iter()
        .filter_map(|s| {
            let (a, b) = s.split_once('=')?;
            Some((a.trim().to_string(), b.trim().to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::normalize_type_input;

    #[test]
    fn spaces_in_type_input_become_forced_separators() {
        assert_eq!(normalize_type_input("xi an"), "xi'an");
        assert_eq!(normalize_type_input("fang an"), "fang'an");
        assert_eq!(normalize_type_input("ni hao"), "ni'hao");
        assert_eq!(normalize_type_input("  xi   an  "), "xi'an");
        assert_eq!(normalize_type_input("xi\tan"), "xi'an");
        // 已经手打了分隔符：不要把相邻空白再变成第二个
        assert_eq!(normalize_type_input("xi 'an"), "xi'an");
        assert_eq!(normalize_type_input("xi' an"), "xi'an");
        assert_eq!(normalize_type_input("xi'an"), "xi'an");
        assert_eq!(normalize_type_input("nihao'"), "nihao'");
        assert_eq!(normalize_type_input("ni'hao"), "ni'hao");
        assert_eq!(normalize_type_input(""), "");
    }
}
