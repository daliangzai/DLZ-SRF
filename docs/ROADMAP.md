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
| 强制分词（单引号）、音节分隔显示、拼音内光标 | `session.rs`、`syllable.rs` |
| 逐字组词：段落候选、首字候选、整句学习 | `lib.rs` `prefix_candidates()` |
| 中文标点成对补全、反引号、引号交替 | `srf-ui/src/keys.rs`、`srf-tip/src/edit.rs` |
| 中文模式末尾原样英文候选 | `lib.rs` `candidates()` |
| Shift 单击切中英文、全角/半角、Shift+Space | `srf-tip/src/state.rs` |
| 候选窗（GDI）、光标跟随、点击上屏、方向键高亮 | `srf-ui/src/candidate_window.rs` |
| 通知区托盘图标（右键「设置」/「退出」）| `srf-ui/src/tray.rs`、`srf-cli` `tray` |
| 拼音与候选分窗显示（拼音走独立小窗，拿不到光标时退回同窗）| `srf-ui/src/composition_window.rs`、`srf-tip` `state.rs` |
| 候选横排 / 竖排（竖排一行一词，点整行都选中）| `srf-ui/src/candidate_window.rs` `layout()`，`examples/candidates.rs` 可单独预览 |
| 中英混输开关（关掉后候选里不再附原样英文）| `srf-engine` `candidates()`，设置界面「中英混输」|
| 时间感知排序（早上先出「早上」，深夜先出「晚安」）| `srf-engine` `TimeSlot`/`time_bonus()`，`srf-cli` 每轮按时钟刷新；`srf type --hour N` 可对照 |
| 输入统计（每日字数、上屏次数、打字速度）| `crates/srf-stats`，`srf-cli` `serve` 收 `Op::Stats`，`srf stats` 查看 |
| 粘贴板输入面板（全局热键，游戏用）| `srf-ui/src/panel.rs`、`panel_host.rs` |
| 设置界面（页码、模糊、纠错、学习、标点、全角、语言模型、外观、自启、统计开关等）| `srf-ui/src/settings_window.rs` |
| 开机自启（引擎、面板、托盘三条 Run 项）| `settings_window.rs` |
| 配置热更新、引擎自动拉起、闲置自退 | `srf-client`、`srf-cli` `serve` |
| 安装/卸载脚本、TIP DLL 指纹命名 | `scripts/install.ps1`、`crates/srf-cli/src/install.rs` |

## 半成品：界面和配置在，引擎没接

这些字段能改、能存盘、设置界面有勾选框，但没有任何代码读它们去改变行为。
用户勾了不会有反应，属于「开关骗人」，优先级高于新功能。

| 功能 | 配置字段 | 缺什么 |
| --- | --- | --- |
| 候选窗高斯模糊 | `appearance.enable_blur` / `mode` / `blur_radius` | 候选窗是 GDI 实色绘制，没有 GPU 层；`BackdropMode::{Acrylic,Refraction}` 和 `effective_mode()` 全无调用点 |
| 应用感知排序 | `rank.app_aware` | 设计上先搁置，字段先留着 |
| 本地小模型重排 | `rank.local_rerank` | 没有模型、没有重排钩子 |
| 可编程候选槽 | `ui.plugin_dir` | 没有插件加载器与候选槽 ABI |
| 自动造词 | `engine.enable_auto_phrase` | 学习层只做整句加权，不生成新词条 |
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
| 每显示器 DPI 细化 | 现在跟随光标位置，混合 DPI 多屏下字号切换还可以更细 |
| 游戏面板热键的界面配置 | 热键已在 `config.toml` 可改，设置界面没暴露这一项 |
| 用户词库/学习数据的导出与合并 | `learning.txt` 只有读写，没有导出、合并、清空入口 |

## 建议顺序

1. **把「开关骗人」的项补上或删掉**：统计、分窗显示、候选横竖排已经落地（2026-06），
   剩下模糊背景——它要引入 GPU 绘制，是候选窗的一次重写，单独排期。
2. **搜狗个人词库导入**：手感迁移收益最大的一块，但成本最高（私有编码）。
   可以先做「导出为文本再导入」的折中，绕开熵编码。
3. **细胞词库与手动同步**：依赖 2 的读取路径，做完 2 之后是顺手的延伸。
4. **云拼音与下一词预测**：`CloudProvider` trait 先定下来，默认仍关；
   不做真实网络请求也能先把接口和超时降级路径跑通。
5. **创新项（折射、候选槽、本地重排）**：都建立在 GPU 候选窗和插件 ABI 之上，
   放在最后，避免反复改接口。
