# 构建并安装 DLZ-SRF

把 TIP 的 DLL、引擎、词库装到 `%LOCALAPPDATA%\DLZ-SRF`，再注册到系统。
注册要写 HKLM 和 TSF 类别，必须提权：脚本会自己检查，需要时弹 UAC。

```powershell
pwsh -File scripts/install.ps1
```

装完按 `Win+Space` 选「DLZ-SRF 中文输入法」。第一次切过去时引擎在读词库，
约一秒后开始出候选。

卸载：

```powershell
pwsh -File scripts/uninstall.ps1
```

## 为什么要 `release-tip` 这个 profile

`release` 打开了 `panic = "abort"`：进程里任何一处 panic 直接终止整个进程。
这对引擎（`srf.exe`）是好事，对 TIP 不成立——TIP 活在记事本、浏览器的进程里，
panic 一次就把宿主带走了。`release-tip` 继承 `release` 的性能设置，只把
panic 改回 unwind，DLL 和 exe 一起用它编译，避免两边混用不同 profile。
