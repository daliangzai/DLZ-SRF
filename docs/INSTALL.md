# DLZ-SRF 安装说明（v0.1.0）

DLZ-SRF 是一个自用的 Windows TSF 中文输入法：`srf_tip.dll` 作为 TSF 文本服务注册到系统，
`srf.exe` 提供词库引擎、设置窗口、托盘图标与粘贴板面板。发布包已经内置主词库
（约 25 MB）和词级语言模型（约 39 MB），装完即可打字，不需要自己编译或下载词库。

## 两种安装方式

| 方式 | 文件 | 说明 |
| --- | --- | --- |
| 图形向导（推荐） | `DLZ-SRF-Setup-v0.1.0.exe` | 单文件，内嵌全部组件。双击后弹出 UAC，确认后按向导选择三个目录，点「开始安装」。 |
| 便携包 / 命令行向导 | `DLZ-SRF-v0.1.0-win-x64.zip` | 解压后双击 `install.cmd`，在命令行里逐个确认三个目录（直接回车用默认值）。 |

系统要求：Windows 10 1809 及以上或 Windows 11，64 位。安装与注册需要管理员权限
（会写 `HKLM` 的 TSF 注册项）；图形向导自己请求提权，便携包脚本会弹 UAC。

## 安装时会问的三个位置

安装时程序文件固定装到 `%LOCALAPPDATA%\DLZ-SRF\bin`，下面三个位置可以在向导里修改：

| 位置 | 默认值 | 内容 |
| --- | --- | --- |
| 配置文件目录 | `%LOCALAPPDATA%\DLZ-SRF` | `config.toml`；改到别处后由安装根目录的 `paths.toml` 指针定位 |
| 主词库目录 | `%LOCALAPPDATA%\DLZ-SRF\data` | `lexicon.txt`（约 25 MB）与 `grammar.gram`（约 39 MB） |
| 用户词库目录 | `%LOCALAPPDATA%\DLZ-SRF\user` | `words.txt`、`learning.txt`、`stats.tsv`、自定义短语、导入词库（建议纳入备份） |

重复安装或升级会保留已有的配置和用户词库；目录换了位置时安装程序会把旧用户数据复制过去。

## 装完之后

1. 按 `Win+Space`（或点任务栏输入法图标），在列表里选 **DLZ-SRF 中文输入法**。
2. 第一次切过去时引擎在读词库和语言模型，约 1–2 秒后开始出候选；这期间拼音照常进文档。
3. 右键通知区里的「中」图标 →「设置」，可以改外观、候选数量、模糊音、同步仓库等。
   也可以直接运行 `"%LOCALAPPDATA%\DLZ-SRF\bin\srf.exe" settings`。
4. 已经在运行的编辑器/浏览器还加载着旧版 TIP DLL；升级后把它们完全退出再打开即可生效。

## 常用命令

```powershell
# 查看安装状态（注册表、词库、引擎、托盘）
& "$env:LOCALAPPDATA\DLZ-SRF\bin\srf.exe" status

# 卸载：注销 TIP 并删除程序与词库，配置和用户词库保留
& "$env:LOCALAPPDATA\DLZ-SRF\bin\srf.exe" uninstall
```

卸载后重新登录或重启，语言栏里的输入法才会消失。

## 常见问题

- **装完 Win+Space 里没有或切过去打不了字**：先确认 UAC 提权被允许；再运行上面的
  `srf.exe status` 看注册表和引擎状态。必要时用管理员终端重新执行一次安装。
- **个别应用里不能输入**：本输入法是 TSF TIP，只支持 TSF 应用；IMM32 老应用、部分游戏和
  提权窗口不兼容。游戏内输入请用 `srf.exe panel` 的粘贴板面板（默认 `Ctrl+Alt+Space`）。
- **升级时提示文件被占用**：先完全退出所有打开着输入法的应用，或注销重登后再安装。

## 许可与数据来源

程序代码以 MIT 许可发布（`LICENSE`）。随包分发的词库 `data/lexicon.txt` 由
[iDvel/rime-ice](https://github.com/iDvel/rime-ice)（GPL-3.0，commit
`fbcc4a40e88062ec5924df7b302dc4c0e9f45359`）转换而来；语言模型
`data/grammars/zh-hans-t-essay-bgw.gram` 来自
[lotem/rime-octagram-data](https://github.com/lotem/rime-octagram-data)（LGPL-3.0，commit
`f8ce3b534733e489a8470a7c2adf5a154e8ea069`）。详见 `THIRD_PARTY_NOTICES.md` 与 `licenses/`。
