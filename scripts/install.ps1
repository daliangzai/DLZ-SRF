# 构建 + 安装。需要管理员权限时自动提权。
#
#   pwsh -File scripts/install.ps1            # 构建并用 release-tip profile 安装（交互向导问安装目录）
#   pwsh -File scripts/install.ps1 -SkipBuild  # 直接装已经构建好的文件
#   pwsh -File scripts/install.ps1 -Yes        # 不询问，直接用默认安装目录
#   pwsh -File scripts/install.ps1 -InstallDir 'D:\SRF' -Yes
#
# 安装向导只问一个安装目录（默认 %LOCALAPPDATA%\DLZ-SRF），其余路径都相对它派生：
#   config.toml            配置文件
#   bin\                    DLZ-SRF.exe 与 TIP DLL
#   data\                   lexicon.txt 与 grammar.gram（主词库）
#   user\                   自造词、学习记录、统计（用户词库）
#   logs\                   setup.log / tip.log
#
# 旧的 -ConfigDir / -DictDir / -UserDir 仍可单独覆盖对应目录（兼容旧脚本）。

param(
    [switch]$SkipBuild,
    [string]$Dict = "data/lexicon.txt",
    [string]$InstallDir = "",
    [string]$ConfigDir = "",
    [string]$DictDir = "",
    [string]$UserDir = "",
    [switch]$Yes
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $SkipBuild) {
    if (-not $env:PATH.Contains("$env:USERPROFILE\.cargo\bin")) {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    Write-Host '构建 DLZ-SRF.exe 和 srf_tip.dll（release-tip）…'
    cargo build --profile release-tip -p srf-tip -p srf-cli
    if ($LASTEXITCODE -ne 0) { throw "构建失败（$LASTEXITCODE）" }
}

$exe = Join-Path $root 'target\release-tip\DLZ-SRF.exe'
if (-not (Test-Path $exe)) { throw "找不到 $exe" }
$launcher = Join-Path $root 'target\release-tip\srf-launcher.exe'
if (-not (Test-Path $launcher)) { throw "找不到 $launcher。请先构建 srf-cli。" }
if (-not (Test-Path (Join-Path $root $Dict))) {
    throw "找不到词库 $Dict。先跑 scripts/build-lexicon.ps1。"
}
if (-not (Test-Path (Join-Path $root 'data\grammars\zh-hans-t-essay-bgw.gram'))) {
    Write-Host '提示：没有词级语言模型，装完只能用词频排序。想要整句搭配先跑 scripts\fetch-grammar.ps1。' -ForegroundColor Yellow
}

$isAdmin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)

if (-not $isAdmin) {
    # 提权后重新跑自己，跳过构建（已经好了）
    Write-Host '需要管理员权限，正在提权…'
    $cargs = @('-NoProfile', '-File', $PSCommandPath, '-SkipBuild', '-Dict', $Dict)
    if ($InstallDir) { $cargs += @('-InstallDir', $InstallDir) }
    if ($ConfigDir) { $cargs += @('-ConfigDir', $ConfigDir) }
    if ($DictDir) { $cargs += @('-DictDir', $DictDir) }
    if ($UserDir) { $cargs += @('-UserDir', $UserDir) }
    if ($Yes) { $cargs += '-Yes' }
    $p = Start-Process pwsh -ArgumentList $cargs -Verb RunAs -PassThru -Wait
    exit $p.ExitCode
}

$installArgs = @('install', '--dict', (Join-Path $root $Dict))
if ($InstallDir) { $installArgs += @('--install-dir', $InstallDir) }
if ($ConfigDir) { $installArgs += @('--config-dir', $ConfigDir) }
if ($DictDir) { $installArgs += @('--dict-dir', $DictDir) }
if ($UserDir) { $installArgs += @('--user-dir', $UserDir) }
if ($Yes) { $installArgs += '--yes' }

& $exe @installArgs
exit $LASTEXITCODE
