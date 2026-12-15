# 构建并安装 DLZ-SRF

把 TIP 的 DLL、引擎装到 `%LOCALAPPDATA%\DLZ-SRF`，词库与配置装到你指定的位置，再注册到系统。
注册要写 HKLM 和 TSF 类别，必须提权：脚本会自己检查，需要时弹 UAC。

```powershell
pwsh -File scripts/install.ps1
```

安装时会进入命令行向导，依次询问三个位置（直接回车用方括号里的默认值）：

| 位置 | 默认值 | 内容 |
| --- | --- | --- |
| 配置文件目录 | `%LOCALAPPDATA%\DLZ-SRF` | `config.toml`；换位置后由安装根目录的 `paths.toml` 指针定位 |
| 主词库目录 | `%LOCALAPPDATA%\DLZ-SRF\data` | `lexicon.txt` 与 `grammar.gram`（约 60 MB） |
| 用户词库目录 | `%LOCALAPPDATA%\DLZ-SRF\user` | `words.txt`、`learning.txt`、`stats.tsv`（建议备份） |

非交互安装可以直接传参数（`-Yes` 跳过敏捷向导；只传部分参数时其余项用默认值）：

```powershell
pwsh -File scripts/install.ps1 -Yes
pwsh -File scripts/install.ps1 -ConfigDir 'D:\SRF\config' -DictDir 'D:\SRF\dict' -UserDir 'D:\SRF\user' -Yes
```

只装已构建好的文件时加 `-SkipBuild`。装完按 `Win+Space` 选「DLZ-SRF 中文输入法」。
第一次切过去时引擎在读词库，约一秒后开始出候选。图标统一使用 `assets\icon.ico`
（构建 `srf-tip` 时嵌进 DLL 资源，托盘、设置窗、候选窗都是同一枚）。

安装位置之后也能在设置窗里改：导航到「词库与同步」→「存储位置」改主词库/用户词库目录，
「关于」→「配置文件」改配置文件位置；改动会立刻写入指针并重启引擎，旧文件保留可作回退。

卸载：

```powershell
pwsh -File scripts/uninstall.ps1
```

## 为什么要 `release-tip` 这个 profile

`release` 打开了 `panic = "abort"`：进程里任何一处 panic 直接终止整个进程。
这对引擎（`srf.exe`）是好事，对 TIP 不成立——TIP 活在记事本、浏览器的进程里，
panic 一次就把宿主带走了。`release-tip` 继承 `release` 的性能设置，只把
panic 改回 unwind，DLL 和 exe 一起用它编译，避免两边混用不同 profile。
