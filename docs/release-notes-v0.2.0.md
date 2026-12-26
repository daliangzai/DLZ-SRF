# DLZ-SRF v0.2.0

图形安装向导重写，安装时只需要选一个安装目录。

## 安装

- **单文件安装向导（推荐）**：下载 `DLZ-SRF-Setup-v0.2.0.exe`，双击，在 UAC 弹窗点「是」，
  选好安装目录后点「开始安装」。向导界面与设置窗口一致，支持深浅色切换与高 DPI，
  左侧可切换「安装 / 修复 / 卸载」。
- **便携包 / 命令行向导**：下载 `DLZ-SRF-v0.2.0-win-x64.zip`，解压后双击 `install.cmd`，
  在命令行里回车确认或修改安装目录。

系统要求：Windows 10 1809+ / Windows 11，64 位；安装注册需要管理员权限。

## 安装目录与相对路径

安装时只指定一个**安装目录**，默认 `%LOCALAPPDATA%\DLZ-SRF`，其余路径都相对它放在下面：

| 相对路径 | 内容 |
| --- | --- |
| `bin\` | `srf.exe` 与带指纹的 TIP DLL |
| `config.toml` | 配置文件 |
| `data\` | 主词库 `lexicon.txt` 与语言模型 `grammar.gram` |
| `user\` | 用户词库：自造词、学习记录、统计、自定义短语、导入词库 |
| `logs\` | 安装与运行日志 |

安装到别的目录时，安装程序会在固定位置 `%LOCALAPPDATA%\DLZ-SRF\paths.toml` 记录安装根，
引擎、TIP、设置窗与安装向导都靠它找到安装位置。重复安装或升级保留已有配置和用户词库。

## 这个版本改了什么

- **图形安装向导 `srf-setup`**：与设置窗口同源的自绘界面（标题栏、左侧任务导航、卡片、圆角、
  开关、主题切换），支持安装、修复和卸载；修复会重新复制程序与词库并重新注册，保留配置与
  用户数据；卸载默认保留配置与用户词库，也可选择一并删除。
- **单一安装目录**：安装页三行目录合并为一行「安装目录」+「浏览…」/「恢复默认目录」，
  下方实时预览 `config.toml`、`data\`、`user\` 的相对路径。
- **命令行与脚本**：`srf install` 新增 `--install-dir`，交互向导只询问一次安装目录；
  `scripts/install.ps1` 新增 `-InstallDir`；旧的 `--config-dir` / `--dict-dir` / `--user-dir`
  仍保留为兼容覆盖参数。安装向导支持 `--silent [--stage-only] [--repair] [--uninstall]` 等
  无界面参数。
- **设置窗口**：修复文字渲染的锯齿问题（改用 32 位 DIB 绘制），补齐主题配色字段。
- **发布打包**：`srf-setup.exe`、`srf.exe`、`srf_tip.dll` 均嵌入应用图标。

## 数据来源与校验

程序代码 MITNC-1.0 许可（`LICENSE`）。随包词库来自 rime-ice（GPL-3.0），语言模型来自
rime-octagram-data（LGPL-3.0），详见 `THIRD_PARTY_NOTICES.md` 与 `licenses/`。

下载后可用 `SHA256SUMS.txt` 校验资产完整性（PowerShell）：
`Get-FileHash .\DLZ-SRF-Setup-v0.2.0.exe -Algorithm SHA256`
