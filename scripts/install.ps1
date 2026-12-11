# 构建 + 安装。需要管理员权限时自动提权。
#
#   pwsh -File scripts/install.ps1            # 构建并用 release-tip profile 安装
#   pwsh -File scripts/install.ps1 -SkipBuild  # 直接装已经构建好的文件
#
# 安装目录固定为 %LOCALAPPDATA%\DLZ-SRF，和 srf-tip 里的定位逻辑一致。

param(
    [switch]$SkipBuild,
    [string]$Dict = "data/lexicon.txt"
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $SkipBuild) {
    if (-not $env:PATH.Contains("$env:USERPROFILE\.cargo\bin")) {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    Write-Host '构建 srf.exe 和 srf_tip.dll（release-tip）…'
    cargo build --profile release-tip -p srf-tip -p srf-cli
    if ($LASTEXITCODE -ne 0) { throw "构建失败（$LASTEXITCODE）" }
}

$exe = Join-Path $root 'target\release-tip\srf.exe'
if (-not (Test-Path $exe)) { throw "找不到 $exe" }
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
    $p = Start-Process pwsh -ArgumentList $cargs -Verb RunAs -PassThru -Wait
    exit $p.ExitCode
}

& $exe install --dict (Join-Path $root $Dict)
exit $LASTEXITCODE

