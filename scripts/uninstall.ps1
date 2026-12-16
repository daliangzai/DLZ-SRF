# 卸载：撤掉注册，删掉装到 %LOCALAPPDATA% 的文件。配置和用户词库保留。
#
#   pwsh -File scripts/uninstall.ps1                 # 撤注册 + 删文件
#   pwsh -File scripts/uninstall.ps1 -KeepFiles      # 只撤注册

param([switch]$KeepFiles)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target\release-tip\DLZ-SRF.exe'
if (-not (Test-Path $exe)) {
    $exe = Join-Path $root 'target\debug\DLZ-SRF.exe'
}
if (-not (Test-Path $exe)) { throw '找不到 DLZ-SRF.exe，先构建一次。' }

$isAdmin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)

if (-not $isAdmin) {
    $cargs = @('-NoProfile', '-File', $PSCommandPath)
    if ($KeepFiles) { $cargs += '-KeepFiles' }
    $p = Start-Process pwsh -ArgumentList $cargs -Verb RunAs -PassThru -Wait
    exit $p.ExitCode
}

if ($KeepFiles) {
    & $exe uninstall --keep-files
} else {
    & $exe uninstall
}
exit $LASTEXITCODE

