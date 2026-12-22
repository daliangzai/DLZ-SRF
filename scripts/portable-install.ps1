# 便携包/命令行安装：调用同目录 DLZ-SRF.exe install，需要时自动提权。
# 只询问一个安装目录（默认 %LOCALAPPDATA%\DLZ-SRF），配置、词库与用户数据按相对路径派生，
# 直接回车用默认值；也可以把参数原样传进来，例如 -Yes 或 --install-dir D:\SRF。

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$root = $PSScriptRoot
$exe = Join-Path $root 'DLZ-SRF.exe'
$dict = Join-Path $root 'data\lexicon.txt'
if (-not (Test-Path $exe)) { throw "找不到 $exe，请先完整解压发布包。" }
if (-not (Test-Path (Join-Path $root 'srf-launcher.exe'))) { throw '找不到 srf-launcher.exe，请先完整解压发布包。' }
if (-not (Test-Path $dict)) { throw "找不到 $dict，请先完整解压发布包。" }

$isAdmin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)

if (-not $isAdmin) {
    Write-Host '注册输入法需要管理员权限，正在弹出 UAC 确认…'
    $cargs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath) + $args
    $p = Start-Process powershell.exe -ArgumentList $cargs -Verb RunAs -PassThru -Wait
    exit $p.ExitCode
}

& $exe install --dict $dict @args
$code = $LASTEXITCODE

$auto = ($args -contains '-Yes') -or ($args -contains '--yes')
if (-not $auto) {
    Write-Host
    Read-Host '按回车键关闭' | Out-Null
}
exit $code
