# DLZ-SRF

自用的 Windows 中文输入法，Rust 重写。目标是复刻本机搜狗拼音 13.10 的**打字手感**，
砍掉一切与打字无关的东西：没有账号、没有云同步、没有皮肤商城、没有弹窗、没有遥测。

## 现在能做什么

| 能力 | 状态 |
| --- | --- |
| 410+ 音节表、DAG 切分、模糊音等价类 | 完成 |
| 55 万词条词库（Rime 词表导入）| 完成 |
| 波束搜索排序、bigram、用户学习 | 完成 |
| 命令行试打 `srf type` | 完成 |
| 搜狗文本规则解析（模糊音/纠错/标点表）| 完成 |
| 配置模型（外观/引擎/云/词库/统计/热键）| 完成 |
| 跨进程共享内存 IPC | 完成（0.3 ms 往返）|
| TSF TIP（真正能装上打字）| 完成（安装脚本已就绪）|
| 候选窗 | GDI 版本可用；wgpu + 模糊背景待做 |
| 搜狗个人词库 / bigram 导入 | 未开始（容器头已识别）|

装到系统里：

```powershell
pwsh -File scripts/install.ps1     # 构建 + 复制 + 注册，弹 UAC
pwsh -File scripts/uninstall.ps1   # 卸载
```

装完 `Win+Space` 选「DLZ-SRF 中文输入法」。第一次切过去引擎要读词库，
约一秒后出候选；这一秒里拼音照常进文档，只是没候选。

试打（不装也能跑，只走引擎不进系统）：

```powershell
cargo run -p srf-cli --release -- type nihao --verbose
cargo run -p srf-cli --release -- type zongguo --fuzzy
```

## 目录

```
crates/
  srf-config/   配置模型、颜色与热键解析、TOML 落盘
  srf-data/     搜狗本地数据解析（标点表、INI、容器头识别）
  srf-engine/   音节表、词库、bigram、学习层、波束搜索、词库导入
  srf-ipc/      TIP ↔ 引擎的定长共享内存结构与命名事件通道
  srf-ui/       候选窗（GDI，后续换独立 UI 进程 + wgpu）
  srf-tip/      TSF TIP：按键、组字编辑会话、中英文隔间、注册
  srf-cli/      srf 命令行：导入词库、试打、引擎 serve/probe、安装
data/
  fixtures/     搜狗 13.10.0.8469 安装目录与个人目录快照（不入库）
  lexicon-src/  rime-ice 词典原件（不入库，脚本拉取）
  lexicon.txt   生成的词库（不入库）
scripts/
  check-env.ps1       工具链校验
  build-lexicon.ps1   拉取 rime-ice 并生成词库
  install.ps1         构建 + 安装 + 注册（提权）
  uninstall.ps1       撤注册 + 删文件
```

## 架构

TIP 是薄层，词库在引擎进程里：

```
记事本/浏览器/编辑器
  └ srf_tip.dll（TSF TIP，每进程一份）
        │ 共享内存 + 命名事件，一次往返 0.3 ms
        └ srf.exe serve（进程一份，持 55 万词条）
```

把 147 MB 词库塞进每个正在打字的进程是浪费。TIP 只做三件事：接键、管组字、
显示候选；分词和排序全在引擎侧，`srf_engine::session` 是两边共用的状态机。

引擎不存在时 TIP 自己拉起它，拉不起就退回英文输入，不会卡住按键。
DLL 用 `release-tip` profile 编译（`panic = "unwind"`）：TIP 活在别人的进程里，
abort 一次会带崩宿主。

## 词库从哪来

搜狗系统词库是私有熵编码，逐版本漂移，逆向不划算。手感由两件事决定：哪些词存在、
词之间怎么排。所以词表用公开语料重建——[rime-ice](https://github.com/iDvel/rime-ice)
的 `base.dict.yaml`（54 万词，带语料频次）出词，`8105.dict.yaml`（通用规范汉字表）
出单字，`others.dict.yaml` 补多音字和口语词。转换由 `srf dict import` 完成，
源文件与产物都随本机生成，不入库；版本锁在脚本里。

```powershell
.\scripts\build-lexicon.ps1
```

搜狗那边提供的是**手感校准**而不是词表：个人词库、个人 bigram、模糊音/纠错/标点表。
规则文件已经能解析，个人词库与 bigram 的容器格式已识别，载荷解码还没做。

## 排序怎么算

```
score = Σ ln(p(词)) + bigram(前词→当前词) + 学习加分 + 搭配加分
```

`p(词) = 权重 / 全库权重和`。除以总和是关键：不然 `你`+`好` 两个分数相加永远大于
`你好`，整词反而排不到第一。切分输出 DAG 而不是贪心最长匹配，`xian` 这种歧义交给
评分器按词频决定；候选用波束搜索取前 N 条，不做多次 Viterbi。

## 数据来源

- 搜狗拼音 13.10.0.8469（`D:\A\SogouInput\13.10.0.8469`、`%LOCALAPPDATA%\..\LocalLow\SogouPY`），
  只读，快照在 `data/fixtures/`，不入库。
- rime-ice 词典，commit `fbcc4a4`，仅用于本机生成词库。
- 项目自身只用于个人机器，不发布。
