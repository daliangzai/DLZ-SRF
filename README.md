# DLZ-SRF

自用的 Windows 中文输入法，Rust 重写。目标是复刻本机搜狗拼音 13.10 的**打字手感**，
砍掉一切与打字无关的东西：没有输入法账号体系、没有官方云同步、没有皮肤商城、没有弹窗、没有遥测。
配置、用户词库、学习记录和统计可以选装同步到你**自己的 git 仓库**（GitHub / Gitee / GitLab / Gitea）。

## 现在能做什么

| 能力 | 状态 |
| --- | --- |
| 410+ 音节表、DAG 切分、模糊音等价类 | 完成 |
| 拼音智能纠错（打反/连按/邻键/漏字/规则表）| 完成（可开关）|
| 85 万词条词库（Rime 词表导入：base + 8105 + ext + tencent）| 完成 |
| 用户词库 `srf dict add/rm/list`（补词不动主词库）| 完成 |
| 导入词库管理：独立存放、启用/禁用/删除/导出，rime-ice 可手动更新 | 完成 |
| 波束搜索排序、bigram、用户学习 | 完成 |
| 词级语言模型（Rime octagram `.gram`）| 完成（39 MB，整句搭配）|
| 逐字组词：段落候选 + 拼音内光标（左右键按音节跳转）+ 音节分隔显示 | 完成 |
| 拼音与候选分窗显示（拼音走独立小窗）| 完成（可开关）|
| 输入统计（每日字数、上屏次数、打字速度）| 完成（`DLZ-SRF stats`，只存本地）|
| 启动与统计仪表盘（最近 7 天 / 30 天 / 一年 / 自安装以来、四张统计卡片、年度活跃热力图、分享摘要、设备改名）| 完成（设置界面「启动与统计」）|
| 仓库账号同步（GitHub / Gitee / GitLab / Gitea，配置、用户词库、学习、统计、自建词库双向合并）| 完成（`DLZ-SRF sync`，令牌 DPAPI 加密；统计按设备写入 `stats.json`，各设备取较大值合并且不翻倍）|
| 内置键位可自定义（Shift 单击切中英、全半角、翻页、数字选词、首选上屏、原样上屏、取消组字，清空即停用）| 完成（设置界面「快捷键」）|
| 全角模式下数字与符号保持半角 | 完成（可开关，默认全角数字也转全角）|
| 候选横排 / 竖排 | 完成（竖排一行一词）|
| 时间感知排序（早上先出「早上」，深夜先出「晚安」）| 完成（可开关）|
| 自造词（全拼选了词库外的词，下次它就成了候选）| 完成（读音要核得上才学）|
| 中英混输开关（候选第 4 位起列原样英文）| 完成 |
| 自定义短语（任意编码前缀命中、置顶，可增删改）| 完成（`srf phrase`，`user\phrases.txt`）|
| 日期 / 农历插件（`riqi`/`rq`/`nongli` 触发，固定第 3 位，可新增/修改/启停）| 完成（`srf plugin`，`user\date_plugins.toml`）|
| 拆字 / 部件反查（`uu` + 部件拼音）| 完成（`uunvzi` → 好）|
| 英文词库补全（英文前缀补常见单词，候选第 4 位起列出，保留原样英文候选）| 完成 |
| 以词定字（组字中 `[` 取首字、`]` 取末字）| 完成 |
| 中文标点成对自动补全（`【】`、`（）`、`“”` 等，含 Chromium/Electron 宿主光标补正）| 完成 |
| 中文输入下的原样英文候选 | 完成 |
| 命令行试打 `DLZ-SRF type` | 完成 |
| 搜狗文本规则解析（模糊音/纠错/标点表）| 完成 |
| 配置模型（外观/引擎/云/词库/统计/热键）| 完成 |
| 跨进程共享内存 IPC | 完成（0.3 ms 往返）|
| TSF TIP（真正能装上打字）| 完成（安装脚本已就绪）|
| 通知区托盘图标（右键进设置）| 完成 |
| 粘贴板输入面板（全局热键，给游戏用）| 完成（`Ctrl+Alt+Space`）|
| 候选窗 | GDI 版本可用；背景模糊已接（CPU 抓屏 + 三遍盒式模糊）|
| 搜狗个人词库导入 | 未开始（容器头已识别，载荷是私有熵编码）|

### 下载安装（推荐）

到 GitHub Releases 下载：

- `DLZ-SRF-Setup-v0.3.0.exe`：单文件图形安装向导，内嵌 `DLZ-SRF.exe`、TIP DLL、主词库和语言模型；
  界面与设置窗口同源（自绘标题栏、左侧任务导航、卡片、深浅色切换），支持安装、修复与卸载，
  双击后在向导里选一个安装目录（默认 `%LOCALAPPDATA%\DLZ-SRF`）点「开始安装」，会弹 UAC 提权注册。
  安装页四个开关：安装完成后打开设置（默认关）、创建桌面快捷方式、添加到开始菜单、开机自动启动。
- `DLZ-SRF-v0.3.0-win-x64.zip`：便携包，解压后双击 `install.cmd` 走命令行向导。

安装目录根上会放一份可以直接双击的 `DLZ-SRF.exe`（无参数 = 起引擎 + 托盘）、`icon.ico`、
`Uninstall DLZ-SRF.exe`（卸载向导），快捷方式指向启动器，工作目录就是安装目录。
安装成功后会在「设置 → 应用 → 已安装的应用」和 Geek Uninstaller 这类工具里出现
「DLZ-SRF 中文输入法」，卸载入口就是安装目录里的卸载向导。`bin\DLZ-SRF.exe` 是完整的命令行
入口（`serve`、`tray`、`panel`、`settings`、`sync` 等）。

详细说明、默认目录、卸载与常见问题见 [`docs/INSTALL.md`](docs/INSTALL.md)。

从源码构建并安装：

```powershell
pwsh -File scripts/install.ps1     # 构建 + 复制 + 注册，弹 UAC
pwsh -File scripts/uninstall.ps1   # 卸载
pwsh -File scripts/package-release.ps1            # 打包单文件安装向导 + 便携 zip 到 dist\
pwsh -File scripts/package-release.ps1 -Publish   # 再打 tag 并发布 GitHub Release（需 GITHUB_TOKEN）
```

装完 `Win+Space` 选「DLZ-SRF 中文输入法」。第一次切过去引擎要读词库和语言模型，
约一秒半后出候选；这期间拼音照常进文档，只是没候选。安装时默认勾选「开机自动启动」：
登录 Windows 后引擎与托盘就在跑，开机第一次切输入法就能打字，不用先双击任何东西。

设置：右键通知区里的「中」图标 →「设置」。托盘图标常驻，跟着输入法一起起来；
也可以直接跑 `"%LOCALAPPDATA%\DLZ-SRF\bin\DLZ-SRF.exe" settings`。

游戏里面 TSF 进不去（独占全屏、DirectInput、反作弊），用粘贴板面板：

```powershell
"%LOCALAPPDATA%\DLZ-SRF\bin\DLZ-SRF.exe" panel   # 常驻，注册全局热键
```

按 `Ctrl+Alt+Space` 弹出面板，正常打拼音，回车把整段文字放进剪贴板，回游戏按
`Ctrl+V`。热键在 `config.toml` 的 `[hotkeys] paste_panel` 里改；设置界面勾上
「开机自启」会把这个常驻进程一起写进登录启动项。

试打（不装也能跑，只走引擎不进系统）：

```powershell
cargo run -p srf-cli --release -- type nihao --verbose
cargo run -p srf-cli --release -- type zongguo --fuzzy
cargo run -p srf-cli --release -- type woxihuannizuodecai --grammar-weight 0   # 关掉语言模型对照
```

看输入统计（打多少字、多快，只存本机 `user\stats.tsv` 与按设备拆分的 `user\stats.json`）：

```powershell
"%LOCALAPPDATA%\DLZ-SRF\bin\DLZ-SRF.exe" stats            # 今日 + 总计 + 最近 7 天
"%LOCALAPPDATA%\DLZ-SRF\bin\DLZ-SRF.exe" stats --days 30  # 看最近 30 天
```

统计开关在设置界面「输入统计（只存本地）」。文件原样留着；
再打开是接着累加，不会清零。设置界面「启动与统计」页展示最近 7 天 / 30 天 / 一年 /
自安装以来的仪表盘与年度活跃热力图，设备名默认取计算机名，改名时会把已有记录迁移到新名字下。

## 目录

```
crates/
  srf-config/   配置模型、颜色与热键解析、TOML 落盘
  srf-data/     搜狗本地数据解析（标点表、INI、容器头识别）、octagram 语言模型
  srf-engine/   音节表、词库、bigram、学习层、波束搜索、词库导入
  srf-ipc/      TIP ↔ 引擎的定长共享内存结构与命名事件通道
  srf-client/   引擎客户端：连接、自动重连、拉起进程，TIP 与面板共用
  srf-stats/    本地输入统计（每日字数/上屏次数/速度，纯文本落盘）
  srf-sync/     仓库同步：DPAPI 令牌、三方合并、多 git 源 API（GitHub/Gitee/GitLab/Gitea，走 curl.exe）
  srf-ui/       候选窗、拼音条、托盘图标、设置窗、粘贴板面板（GDI）
  srf-tip/      TSF TIP：按键、组字编辑会话、中英文隔间、注册
  srf-cli/      DLZ-SRF 命令行：导入词库、试打、引擎 serve/probe、安装；srf-setup 图形安装向导
data/
  fixtures/     搜狗 13.10.0.8469 安装目录与个人目录快照（不入库）
  lexicon-src/  rime-ice 词典原件（不入库，脚本拉取）
  lexicon.txt   生成的词库（不入库）
  radicals.txt  拆字 / 部件反查表（`scripts/build-plugin-data.py` 从 rime-ice 生成，随引擎嵌入）
  en_dict.txt   英文补全词表（同上）
  grammars/     词级语言模型（不入库，脚本拉取）
scripts/
  check-env.ps1       工具链校验
  build-lexicon.ps1   拉取 rime-ice 并生成词库
  fetch-grammar.ps1   拉取 octagram 语言模型
  install.ps1         构建 + 安装 + 注册（提权）
  uninstall.ps1       撤注册 + 删文件
  portable-install.ps1 便携包内 install.cmd 调用的命令行安装脚本
  package-release.ps1 打包单文件安装向导 + 便携 zip，可选发布 GitHub Release
```

## 架构

TIP 是薄层，词库在引擎进程里：

```
记事本/浏览器/编辑器
  └ srf_tip.dll（TSF TIP，每进程一份）
        │ 共享内存 + 命名事件，一次往返 0.3 ms
        └ DLZ-SRF.exe serve（进程一份，持 85 万词条）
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
出单字，`others.dict.yaml` 补多音字和口语词，`ext.dict.yaml` 与 `tencent.dict.yaml`
补三四字术语和专有名词（三份合起来 85 万条）。转换由 `srf dict import` 完成，
源文件与产物都随本机生成，不入库；版本锁在脚本里。

```powershell
.\scripts\build-lexicon.ps1
```

主词库是安装时的只读快照，补词不用重建它。遇到词库里没有的词，直接加进用户词库
（`user\words.txt`，格式与主词库一致，引擎启动时叠加上去）：

```powershell
srf dict add 算力池            # 省略音节时按单字读音自动注音
srf dict add 长大 zhang da     # 多音字会报出所有读音，让你自己指定
srf dict list                  # 看加过什么
srf dict rm 算力池             # 删掉
```

加完会自动通知正在运行的引擎退出，下一次按键用新词库重新加载。

### 导入词库与雾凇拼音

第三方词库（搜狗细胞词库 `.scel`、「词 + 音节」文本）导入为独立词库，每本放在
`<用户词库目录>\dicts\<id>\`（`dict.txt` + `meta.toml`，原文件留在同目录备导出）。
启用、禁用只改 `meta.toml`，删除删整个目录，导出复制一份 KVD 文本或原文件。
引擎按「主词库 → 启用的导入词库 → `words.txt` → 学习记录」顺序加载，跨库重复词合并权重。
设置窗「词库与同步」页有同样的列表操作；「选择文件夹…」可递归收集文件夹里的
`.scel` / `.txt` / `.dict` / `.kvd` 一次批量导入，每个文件各成一本独立词库
（同名但来自不同位置的文件各自保留，不互相覆盖；单个文件失败不影响其余文件）。

```powershell
srf dict import-scel 医学词汇.scel   # 导入为独立词库并启用
srf dict import-scel D:\词库包        # 文件夹：递归收集并批量导入
srf dict libs                        # 列出导入词库、状态、词条数、来源
srf dict disable <id>                # 禁用，重启引擎后生效
srf dict enable <id>                 # 启用
srf dict export <id> out.txt         # 导出 KVD 文本；加 --raw 导出原文件
srf dict remove <id>                 # 删除
srf dict rime-ice                    # 接入/更新雾凇拼音（取 main 最新 commit）
srf dict rime-ice --ref <commit>     # 锁定版本；--from <目录> 可离线转换
```

`srf dict rime-ice` 拉取 `cn_dicts/` 下与主词库相同的五份词典，转换成
`dicts\rime-ice\dict.txt`；设置窗列表里 rime-ice 额外有「更新」按钮。
下载按实测速度轮询镜像（fastly.jsdelivr → gcore → ghfast → GitHub raw），
单次更新约十几秒。

### 自定义短语、日期 / 农历插件、拆字与英文补全

设置窗「短语与插件」页有全部开关与编辑器；四项功能也可以直接用命令行管理，改动后
正在运行的引擎会自动退出重载。

**自定义短语**（`<用户词库目录>\phrases.txt`，每行 `短语<Tab>编码[<Tab>权重]`）：输入编码
或其前缀时候选置顶，选中即整条上屏。权重越大越靠前。

**日期 / 农历插件**（`<用户词库目录>\date_plugins.toml`）：首次加载自动写入三条内置插件
——「公历日期」`{year}年{month}月{day}日`、「公历短格式」`{year}-{month2}-{day2}`（均由
`riqi` / `rq` / `date` 触发）、「农历日期」`农历{ganzhi}年{lunar_month}{lunar_day}`（`nongli` /
`nl` / `lunar` 触发）。`riqi` 的前两个候选仍是「日期」「日企」，两个公历插件固定占第 3、4 位。
模板支持 `{name}`、`${name}`、`$name` 三种写法，系统变量含

```
公历 {year} {year2} {month} {month2} {day} {day2} {hour} {hour2} {minute} {minute2} {second} {second2}
星期 {week} {week_short} {week_num}    日期时间 {date} {time}    {Y} {m} {d} {H} {M} {S}
农历 {lunar} {lunar_full} {lunar_year} {lunar_month} {lunar_day} {ganzhi} {zodiac} {shengxiao}
```

每条插件的 `vars` 可定义自定义变量，与系统变量同名时覆盖系统变量，最多递归展开 4 层。

**拆字 / 部件反查**：输入 `uu`（TIP 统一小写，`uU` 等价）加部件拼音，如 `uunvzi` → 好；
精确命中优先，否则按编码前缀补全，短编码优先。

**英文补全**：英文候选从第 4 位开始列入候选表，前三位固定留给中文（含自定义短语与
日期插件）：已学英文词（上屏满 3 次进入）、英文词库补全常见单词（`aban` → `abandon`、
`appl` → `applaud` / `applause` / `apple`），再附原样英文候选。英文候选按学习次数与
右键调权排序，中文候选凑不满三位时英文不列出，回车仍可直接上屏原样字母。
纯英文或打错且没有任何中文候选时，候选表直接给英文，原样字母排第一。

**拼音内移动光标**：组字时左右方向键按分词（音节）跳转：左键跳到前一分词末尾，右键跳到
当前或下一分词末尾，已在末尾时右键翻页；手打分隔符 `'` 与切不开的尾串各按一段处理。

**以词定字**：组字中按 `[` 把当前高亮候选的首字上屏、按 `]` 上屏末字；与 Shift 组合仍按
标点处理。

**成对标点**：空闲时按 `（`、`【`、`《`、`"` 等开符号会补一整对并把插入点放进中间，
再按同一个键跳过右边已有的闭符号收尾；引号按前一个字符决定开闭（字母/汉字后出闭引号）。
插入后总是用真实左方向键退到两个符号中间（Chromium/Electron 忽略非组字会话里的 TSF
选区修改），修饰键还按着时等松开再注入，避免变成 Shift+方向键选中文字。

```powershell
srf phrase list                                  # 看自定义短语
srf phrase add "我的邮箱" mail 5                  # 短语 编码 权重
srf phrase remove mail                            # 按文本或编码删除
srf plugin list                                  # 看日期 / 农历插件
srf plugin add --name 问候 --triggers hi --template "早上好，{year}"   # 新增
srf plugin set date --enabled false              # 启用/禁用
srf plugin test riqi --at "2026-12-15 09:00:00"  # 用指定时间试渲染
srf phrase path / srf plugin path                # 打印文件所在路径
```

### 同步到自己的 git 仓库

多台机器之间同步配置、用户词库 `user\words.txt`、学习记录 `user\learning.txt`、
按设备统计 `user\stats.json`、每日明细 `user\stats.tsv`、自定义短语 `user\phrases.txt`、日期插件
`user\date_plugins.toml` 和自建导入词库（每本不超过 8 MB 的
`dict.txt`、`meta.toml`、`original.*`）。雾凇拼音（rime-ice）约 26 MB，不参与同步，
新机器上点「更新」重新下载即可。同步数据存在这个仓库里，所以建议用**私有仓库**。

支持 GitHub、Gitee、GitLab、Gitea（Forgejo 选 Gitea 并填自建 API 根地址）：

| 服务商 | 默认 API 根地址 | 令牌环境变量 | 鉴权头 |
| --- | --- | --- | --- |
| `github` | `https://api.github.com` | `GITHUB_TOKEN` | `Authorization: Bearer <token>` |
| `gitee` | `https://gitee.com/api/v5` | `GITEE_TOKEN` | `Authorization: Bearer <token>` |
| `gitlab` | `https://gitlab.com/api/v4` | `GITLAB_TOKEN` | `PRIVATE-TOKEN: <token>` |
| `gitea` | `https://gitea.com/api/v1` | `GITEA_TOKEN` | `Authorization: token <token>` |

1. 建一个空仓库或带 README 的私有仓库（例如 `owner/repo`）。
2. 创建令牌：GitHub 用 Fine-grained PAT 授权该仓库 Contents 读写；Gitee 令牌需要
   projects 读写权限；GitLab 用 `api` 或 `write_repository` 权限的 Token；Gitea/Forgejo
   用仓库读写权限的令牌。
3. 保存令牌并同步：

```powershell
DLZ-SRF sync login --token <TOKEN> --repo owner/repo --enable   # 默认 GitHub；校验令牌后用 DPAPI 加密存本机
DLZ-SRF sync login --provider gitee --repo owner/repo --enable  # 切到 Gitee（令牌也可用 GITEE_TOKEN 环境变量）
DLZ-SRF sync login --provider gitlab --repo owner/repo --enable # 切到 GitLab
DLZ-SRF sync login --provider gitea --api-base https://git.example.com/api/v1 --repo owner/repo --enable
DLZ-SRF sync status                                             # 看服务商、API 地址、仓库、分支、账号与待同步文件
DLZ-SRF sync now                                                # 立即同步一次
DLZ-SRF sync set --provider gitea --api-base https://git.example.com/api/v1 --branch main --device 公司电脑 --enabled true
DLZ-SRF sync logout                                             # 只删本机令牌，不动仓库
```

也可以在设置窗「词库与同步」页 →「账号同步」里选服务商、填 API 根地址（留空用默认地址）、
仓库、分支和令牌，点「立即同步」。换服务商或自定义 API 地址后旧同步基线自动清掉，
按首次同步处理。旧版 `config.toml` 没有 `provider` / `api_base` 字段时按 GitHub 与默认地址处理。
勾上「启动时自动同步」后，引擎启动约 3 秒后、手上没有正在打的字时同步一次。
同步前会先停掉正在运行的引擎并等它把学习记录与统计落盘，合并结果写出后再由下一次按键
拉起新引擎，避免旧进程退出时把刚同步回来的 `learning.txt` / `stats.tsv` / `stats.json` 盖回去。

`stats.json` 形如 `{"2026-12-29": {"设备名": 1234}}`，每台设备每天只增不减，同步合并时同一天同一设备
取较大值，反复同步不会翻倍。旧版只有 `stats.tsv` 时，同步前会把它的历史记到当前设备名下完成迁移；
如果同步仓库里的 `stats.json` 来自更高版本，同步会提示需要重新安装新版本输入法，不会覆盖或降级数据。

合并按上次同步的快照做三方合并：配置逐字段合并（`dict.dir`、`dict.user_dir`、`sync.device`
保留本机），词库按「词 + 音节」合并、权重取大，学习计数和统计按两边新增量累加，词库文件冲突
保留本机。合并前把本机将被覆盖的文件备份到 `<用户词库目录>\sync-backup\<时间>\`。每次同步
最多产生一个提交；仓库里与输入法无关的文件保持不动。

令牌不出现在命令行参数和日志里（`curl` 从 stdin 读配置），本机保存在
`<配置目录>\.srf-sync\token`，用 Windows DPAPI 当前用户作用域加密；`config.toml` 里没有令牌。
同步基线和上次提交记录在同目录的 `state.json` 与 `base\` 下。

搜狗那边提供的是**手感校准**而不是词表：个人词库、个人 bigram、模糊音/纠错/标点表。
规则文件已经能解析。个人词库和二元模型的容器头都已识别，但载荷是私有熵编码
（熵 6.7 bits/byte，不是 zlib/zstd/lzma），里面存的又是同样需要解码的内部词 ID，
两份一起逆的收益不如直接用公开的词级模型——见下一节。

## 整句搭配从哪来

词频只管「这个词常不常见」，管不了「这两个词能不能接」。`woxihuannizuodecai` 的
两个候选是「…做的菜」和「…做的才」，同音，词频上「才」还高三倍（277 万 vs 28 万），
纯词频必然选错。

搭配数据用 [rime-octagram-data](https://github.com/lotem/rime-octagram-data) 的
`zh-hans-t-essay-bgw.gram`：39 MB 的词级 bigram 模型，Darts 双数组 trie 存
`前文 + 词 → ln(共现次数)`。查询语义照抄 `octagram.cc`——拿前文末尾最多三个字
逐字回退去查，取命中里最强的一条。

```powershell
.\scripts\fetch-grammar.ps1     # 下载到 data/grammars/（不入库）
```

```rust
score = Σ ln(p(词)) + bigram(前词→当前词) + 学习加分 + 语言模型增量
```

语言模型增量是 `ln(count) - 12`：命中一个搭配通常 +2 ~ +5，没命中拿基线 -12。
保留基线（不截到 0）是刻意的：一个词交一次 -12 的过路费，切得越碎交得越多，
于是「多切一刀反而分高」的碎片化倾向被压住——之前正是这个原因让 `美/力`、
`这/此` 冒到第一。

权重由 `engine.grammar_weight` 控制，默认 1.0（与 Rime 默认一致），设 0 完全关闭。
设置界面里叫「整句搭配（语言模型）」。实测关掉时 36 句典型输入的盲测首选只对 34 句，
开 1.0 全对。代价是长句候选生成从 0.6 ms 涨到 1.2 ms（39 MB 模型是内存映射，
启动时预热一遍页面，避免第一次按键卡十几毫秒）。

## 还没做的

按代码逐项核对过的清单在 [`docs/ROADMAP.md`](docs/ROADMAP.md)：哪些只是配置字段
（勾了没反应的开关）、哪些完全没开始、建议的先后顺序。

## 数据来源

- 搜狗拼音 13.10.0.8469（`D:\A\SogouInput\13.10.0.8469`、`%LOCALAPPDATA%\..\LocalLow\SogouPY`），
  只读，快照在 `data/fixtures/`，不入库。
- rime-ice 词典，commit `fbcc4a4`，仅用于本机生成词库。
- rime-octagram-data 语言模型，commit `f8ce3b5`，仅用于本机整句排序。
