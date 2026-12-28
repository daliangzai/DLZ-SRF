# DLZ-SRF 安装说明（v0.3.0）

DLZ-SRF 是一个自用的 Windows TSF 中文输入法：`srf_tip.dll` 作为 TSF 文本服务注册到系统，
`DLZ-SRF.exe` 提供词库引擎、设置窗口、托盘图标与粘贴板面板。发布包已经内置主词库
（约 25 MB）和词级语言模型（约 39 MB），装完即可打字，不需要自己编译或下载词库。

## 两种安装方式

| 方式 | 文件 | 说明 |
| --- | --- | --- |
| 图形向导（推荐） | `DLZ-SRF-Setup-v0.3.0.exe` | 单文件，内嵌全部组件。双击后弹出 UAC，确认后进入向导，左侧可切换「安装 / 修复 / 卸载」，选好安装目录后点「开始安装」。界面与设置窗口一致，支持深浅色切换与高 DPI。 |
| 便携包 / 命令行向导 | `DLZ-SRF-v0.3.0-win-x64.zip` | 解压后双击 `install.cmd`，在命令行里确认安装目录（直接回车用默认值）。 |

系统要求：Windows 10 1809 及以上或 Windows 11，64 位。安装与注册需要管理员权限
（会写 `HKLM` 的 TSF 注册项）；图形向导自己请求提权，便携包脚本会弹 UAC。

## 安装目录与相对路径

安装时只指定一个**安装目录**，默认 `%LOCALAPPDATA%\DLZ-SRF`；程序与数据都按相对路径放在它下面：

| 相对路径 | 内容 |
| --- | --- |
| `bin\` | 命令行 `DLZ-SRF.exe`、无控制台的 `srf-launcher.exe` 与带指纹的 TIP DLL |
| `DLZ-SRF.exe` | 安装根目录里的启动器，双击即启动引擎与托盘 |
| `Uninstall DLZ-SRF.exe` | 卸载向导，「应用和功能」里的卸载入口 |
| `icon.ico` | 快捷方式用的图标 |
| `config.toml` | 配置文件 |
| `data\` | 主词库 `lexicon.txt`（约 25 MB）与语言模型 `grammar.gram`（约 39 MB） |
| `user\` | 用户词库：`words.txt`、`learning.txt`、`stats.tsv`、`stats.json`、自定义短语、导入词库（建议纳入备份） |
| `logs\` | `setup.log`、`tip.log` 等运行日志 |

安装到别的目录时，安装程序会在固定位置 `%LOCALAPPDATA%\DLZ-SRF\paths.toml` 记录安装根，所有进程（引擎、TIP、设置窗）都靠它找到安装位置。重复安装或升级会保留已有的配置和用户词库；换目录时安装程序会把旧用户数据复制过去。

## 修复与卸载

图形向导左侧导航里有三个任务，已安装时会显示版本与注册状态：

- **安装 / 直接升级**：首次安装可选择目录；检测到已有安装时按钮显示「开始升级」，默认沿用原安装目录和快捷方式、自启选项。升级先退出引擎与托盘，再更新程序、词库和语言模型、注册新版 TIP，保留配置、用户词库与学习记录。词库和模型按内容比较，同大小的新版文件也会更新。需要迁移目录时可手动修改安装路径。
- **修复**：重新复制 `DLZ-SRF.exe`、TIP DLL 与词库并重新注册输入法，修复损坏或被误删的文件；配置、用户词库与学习记录保留，正在运行的引擎会先退出并在修复后重新启动。
- **卸载**：退出引擎、托盘与设置窗口，撤销 TSF/COM 注册、开机自启与「应用和功能」条目，删除程序文件和已复制的词库。默认保留配置与用户词库（开关「保留配置文件与用户词库」可关闭，关闭后连同自造词、学习记录、统计与导入词库一并删除，不可恢复）。

装上之后，「设置 → 应用 → 已安装的应用」里会有一条「DLZ-SRF 中文输入法」，Geek Uninstaller
这类工具也能枚举到；点它的「卸载」就会打开安装根目录里的 `Uninstall DLZ-SRF.exe`（同一个向导，
只留下卸载页）。也可以直接双击这个文件。

## 装完之后

1. 按 `Win+Space`（或点任务栏输入法图标），在列表里选 **DLZ-SRF 中文输入法**。
2. 第一次切过去时引擎在读词库和语言模型，约 1–2 秒后开始出候选；这期间拼音照常进文档。
   安装时默认勾选「开机自动启动」，登录后引擎与托盘已在运行，开机第一次切过来就能直接出候选。
3. 右键通知区里的「中」图标 →「设置」，可以改外观、候选数量、模糊音、同步仓库等。
   也可以直接运行 `"%LOCALAPPDATA%\DLZ-SRF\bin\DLZ-SRF.exe" settings`。
4. 想手动启动引擎与托盘，双击安装根目录里的 `DLZ-SRF.exe`；桌面与开始菜单的快捷方式指向它。
5. 已经在运行的编辑器/浏览器还加载着旧版 TIP DLL；升级后把它们完全退出再打开即可生效。

安装页的四个开关：

| 开关 | 默认 | 说明 |
| --- | --- | --- |
| 安装完成后打开设置 | 关 | 勾选时安装成功后打开设置窗口，向导随后自动关闭 |
| 创建桌面快捷方式 | 开 | 在桌面放一个指向 `DLZ-SRF.exe` 的快捷方式 |
| 添加到开始菜单 | 开 | 在开始菜单放同一个快捷方式 |
| 开机自动启动 | 开 | 写 `HKCU\...\Run`，登录时拉起引擎、托盘与面板 |

## 常用命令

```powershell
# 查看安装状态（注册表、词库、引擎、托盘、自启）
& "$env:LOCALAPPDATA\DLZ-SRF\bin\DLZ-SRF.exe" status

# 卸载：注销 TIP 并删除程序、快捷方式、自启项与「应用和功能」条目，配置和用户词库保留
& "$env:LOCALAPPDATA\DLZ-SRF\bin\DLZ-SRF.exe" uninstall
```

无界面安装向导（验收与自动化用，日志写到 `%LOCALAPPDATA%\DLZ-SRF\logs\setup.log`）：

```powershell
# 只复制文件、不注册，不需要管理员权限
.\DLZ-SRF-Setup-v0.3.0.exe --silent --stage-only --install-dir D:\SRF
# 无界面修复 / 卸载（卸载加 --delete-data 才删除配置与用户词库）
.\DLZ-SRF-Setup-v0.3.0.exe --silent --repair
.\DLZ-SRF-Setup-v0.3.0.exe --silent --uninstall
```

命令行安装同样能控制快捷方式与自启：`--desktop-shortcut` 建桌面快捷方式（默认不建），
`--no-start-menu-shortcut` 跳过开始菜单（默认建），`--autostart true|false` 覆盖配置里的自启开关。

旧的 `--config-dir` / `--dict-dir` / `--user-dir` 参数仍可单独覆盖派生目录（兼容已有脚本）。

卸载后重新登录或重启，语言栏里的输入法才会消失。

## 常见问题

- **装完 Win+Space 里没有或切过去打不了字**：先确认 UAC 提权被允许；再运行上面的
  `DLZ-SRF.exe status` 看注册表和引擎状态。必要时用管理员终端重新执行一次安装。
- **个别应用里不能输入**：本输入法是 TSF TIP，只支持 TSF 应用；IMM32 老应用、部分游戏和
  提权窗口不兼容。游戏内输入请用 `DLZ-SRF.exe panel` 的粘贴板面板（默认 `Ctrl+Alt+Space`）。
- **升级时提示文件被占用**：先完全退出所有打开着输入法的应用，或注销重登后再安装。

## 许可与数据来源

程序代码以 MITNC-1.0 许可发布（`LICENSE`）。随包分发的词库 `data/lexicon.txt` 由
[iDvel/rime-ice](https://github.com/iDvel/rime-ice)（GPL-3.0，commit
`fbcc4a40e88062ec5924df7b302dc4c0e9f45359`）转换而来；语言模型
`data/grammars/zh-hans-t-essay-bgw.gram` 来自
[lotem/rime-octagram-data](https://github.com/lotem/rime-octagram-data)（LGPL-3.0，commit
`f8ce3b534733e489a8470a7c2adf5a154e8ea069`）。详见 `THIRD_PARTY_NOTICES.md` 与 `licenses/`。
