# 后续功能点核对

按 2026-05-30 的代码状态逐项核对：配置字段、设置界面、引擎与 TIP 里都找过调用点。
下表「状态」只有三种：**完成**（有实现且接进链路）、**半成品**（配置/界面在，逻辑没接）、
**未开始**（字段都没有）。

## 已完成

| 功能 | 落点 |
| --- | --- |
| 410 音节表、DAG 切分、模糊音等价类 | `srf-engine/src/syllable.rs` |
| 拼音智能纠错（规则表 + 打反/连按/邻键/漏字）| `syllable.rs` `repairs()`，`lib.rs` `MAX_REPAIR` |
| 55 万词条词库、波束搜索、bigram、用户学习 | `srf-engine` |
| 词级语言模型（Rime octagram `.gram`）| `srf-engine` + `srf-data/src/gram.rs` |
| 简拼、混拼、整句、无限翻页 | `srf-engine` + `srf-tip` |
| 强制分词（单引号）、音节分隔显示、拼音内光标（左右键按音节跳转）| `session.rs`、`syllable.rs` |
| 逐字组词：段落候选、首字候选、整句学习 | `lib.rs` `prefix_candidates()` |
| 中文标点成对补全、反引号、引号交替 | `srf-ui/src/keys.rs`、`srf-tip/src/edit.rs` |
| 英文候选（第 4 位起列英文词库补全、已学英文词与原样字母，参与学习升权）| `lib.rs` `candidates()`、`learning.rs` |
| Shift 单击切中英文、全角/半角、Shift+Space（9 个内置键位可在设置里改绑，清空即停用；全角模式下数字与符号可保持半角）| `srf-tip/src/state.rs` |
| 候选窗（GDI）、光标跟随、点击上屏、方向键高亮 | `srf-ui/src/candidate_window.rs` |
| 通知区托盘图标（右键「设置」/「退出」，可在设置里关掉）| `srf-ui/src/tray.rs`、`srf-cli` `tray` |
| 拼音与候选分窗显示（拼音走独立小窗，拿不到光标时退回同窗）| `srf-ui/src/composition_window.rs`、`srf-tip` `state.rs` |
| 候选窗背景模糊（抓屏 + 三遍盒式模糊，跟着不透明度走）| `srf-ui/src/backdrop.rs`，设置界面「背景模糊」「模糊半径」|
| 高级效果：候选窗与拼音条背景动态重算（关 / 低 30 次每秒 / 高 60 次每秒 / 极致 180 次每秒，极致需二次确认，画面没变自动跳过） | `srf-ui/src/backdrop.rs`、`candidate_window.rs`、`composition_window.rs`，设置界面材质组「高级效果」|
| 候选横排 / 竖排（竖排一行一词，点整行都选中）| `srf-ui/src/candidate_window.rs` `layout()`，`examples/candidates.rs` 可单独预览 |
| 中英混输开关（关掉后候选里不再附原样英文）| `srf-engine` `candidates()`，设置界面「中英混输」|
| 右键候选窗打开设置/关于前撤销组字（文档不留已打拼音）| `candidate_window.rs` `set_dismiss_handler()`、`srf-tip` `discard_composition()` |
| 时间感知排序（早上先出「早上」，深夜先出「晚安」）| `srf-engine` `TimeSlot`/`time_bonus()`，`srf-cli` 每轮按时钟刷新；`DLZ-SRF type --hour N` 可对照 |
| 自造词（打全拼选了词库外的新词，下次它就成了候选）| `srf-engine` `learn_phrase()`/`canonical_syllables()`、`Learning` 的 `u` 行、`srf-ipc` `Op::LearnPhrase` |
| 输入统计（每日字数、上屏次数、打字速度）与按设备统计 `user\stats.json` | `crates/srf-stats`，`srf-cli` `serve` 收 `Op::Stats`，`srf stats` 查看 |
| 粘贴板输入面板（全局热键，游戏用）| `srf-ui/src/panel.rs`、`panel_host.rs` |
| 设置界面（页码、模糊、纠错、学习、标点、全角、语言模型、外观、自启、统计开关、快捷键改绑、统计仪表盘与年度活跃热力图等）| `srf-ui/src/settings_window.rs` |
| 隐藏托盘图标 + 右键候选窗菜单（「设置」「隐藏托盘图标」「关于」）| `settings_window.rs` `ID_TRAY`、`candidate_window.rs` `show_context_menu()` |
| 全产品一套字体（候选窗、拼音条、面板、设置窗、托盘同族同色）| `srf-ui/src/fonts.rs`，各窗口统一走 `fonts::create()` |
| 高分屏适配（按窗口 DPI 意识决定缩放比，175% 下字与圆角不再缩水或撑爆）| `srf-ui/src/dpi.rs` `scale()`；设置窗 `WM_DPICHANGED` 重建控件 |
| 开机自启（引擎、面板、托盘三条 Run 项）| `settings_window.rs` |
| 配置热更新、引擎自动拉起、闲置自退 | `srf-client`、`srf-cli` `serve` |
| 安装/卸载脚本、TIP DLL 指纹命名 | `scripts/install.ps1`、`crates/srf-cli/src/install.rs` |

## 半成品：配置在，引擎没接

这些字段能改、能存盘，但没有任何代码读它们去改变行为。它们**没有**出现在设置界面里
（用户看不到，所以不算「开关骗人」），只是留给后续排期：云和词库两项在下面的建议顺序里，
创新项排在最后。自动造词已经在 2026-12 补上（见上表）。

| 功能 | 配置字段 | 缺什么 |
| --- | --- | --- |
| 应用感知排序 | `rank.app_aware` | 设计上先搁置，字段先留着 |
| 本地小模型重排 | `rank.local_rerank` | 没有模型、没有重排钩子 |
| 可编程候选槽 | `ui.plugin_dir` | 没有插件加载器与候选槽 ABI |
| 细胞词库订阅 | `dict.cell_subscribe` / `cell_auto_download` / `cell_auto_activate` | 没有订阅源、下载器、启用流程 |
| 搜狗词库手动同步 | `dict.sync_from_sogou` | 只有 `srf dict import`（Rime 词表），没有读搜狗个人词库的路径 |
| 云拼音 | `cloud.provider` / `pinyin` | `CandidateKind::Cloud` 只是个枚举值，没有 provider trait 实现 |
| 云端下一词预测 | `cloud.next_word` | 同上，没有请求与缓存 |

## 明确不做

| 功能 | 原因 |
| --- | --- |
| 五笔 | 配置里的 `EngineMode::Wubi` 与 `engine.mode` 已删除（2026-06 改动），只做拼音 |
| 双拼 | `engine.shuangpin` 已删除，只做全拼 |
| 悬浮状态栏 | `srf-ui/src/status_bar.rs` 已删除；中/英与全/半只靠 Shift、Shift+Space 切换，不再有常驻浮动条 |

## 未开始

| 功能 | 说明 |
| --- | --- |
| 液态玻璃 / 折射 | 依赖先有 GPU 候选窗；当前连模糊都没落地 |
| 折射放大镜 | 设想是候选区局部放大背景，同样卡在 GPU 层 |
| 搜狗个人词库导入 | 容器头已识别（`srf-data/src/container.rs`），载荷是私有熵编码，需要继续逆向或放弃 |
| 32 位 TIP | 只构建并注册了 x64；i686 目标能编但安装脚本没装 |
| IMM32 应用兼容 | 明确不做：优先级是先能打字，IMM32 只影响极老应用 |
| uiAccess 签名 | 明确不做：不签名的代价是部分提权窗口里候选窗不能跟随 |
| 每显示器 DPI 细化 | 候选窗已按所在屏的缩放比渲染（`dpi.rs` `scale()`）；拖到另一块缩放不同的屏时，要等下一次按键才重排字号，不会在拖动过程中实时跟 |
| 游戏面板热键的界面配置 | 热键已在 `config.toml` 可改，设置界面没暴露这一项 |
| 用户词库/学习数据的导出与合并 | `learning.txt` 只有读写，没有导出、合并、清空入口 |

## 建议顺序

1. **把「开关骗人」的项补上或删掉** — 已完成（2026-12）。设置界面里每一个勾选框
   现在都真的接进了行为：模糊音、纠错、词频学习、中文标点、全角、语言模型、
   中英混输、时间感知排序、跟随系统深浅色、背景模糊、模糊半径、不透明度、圆角、
   字体字号、每页候选数、页码、横排/竖排、分窗显示、开机自启、输入统计、
   显示托盘图标、自造词。
   剩下的配置字段（云、细胞词库、应用感知、本地重排、候选槽、自动造词）没有在
   设置界面暴露，见上表的「半成品」——用户看不到就不算骗人。
2. **搜狗个人词库导入**：手感迁移收益最大的一块，但成本最高（私有编码）。
   可以先做「导出为文本再导入」的折中，绕开熵编码。
3. **细胞词库与手动同步**：依赖 2 的读取路径，做完 2 之后是顺手的延伸。
4. **云拼音与下一词预测**：`CloudProvider` trait 先定下来，默认仍关；
   不做真实网络请求也能先把接口和超时降级路径跑通。
5. **创新项（折射、候选槽、本地重排）**：都建立在 GPU 候选窗和插件 ABI 之上，
   放在最后，避免反复改接口。
