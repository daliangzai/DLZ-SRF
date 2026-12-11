# 下载词级语言模型（Rime octagram `.gram`）
#
# 模型 39 MB，不入库。安装脚本会把它复制成 `%LOCALAPPDATA%\DLZ-SRF\data\grammar.gram`，
# 引擎按「词库同目录」找它。
#
# 来源固定在 rime-octagram-data 的 hans 分支一个 commit 上：模型会随语料重训，
# 锁版本才能保证同一套权重在换机器、重装之后仍给出同样的候选顺序。
#
#   .\scripts\fetch-grammar.ps1            # 已存在就跳过
#   .\scripts\fetch-grammar.ps1 -Force     # 重新下载

[CmdletBinding()]
param(
    [string]$Commit = 'f8ce3b534733e489a8470a7c2adf5a154e8ea069',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root 'data\grammars'
$name = 'zh-hans-t-essay-bgw.gram'
$dest = Join-Path $dir $name

if ((Test-Path $dest) -and -not $Force) {
    $len = (Get-Item $dest).Length
    Write-Host "已存在 $name（$('{0:N1}' -f ($len / 1MB)) MB），跳过下载"
    return
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
$url = "https://raw.githubusercontent.com/lotem/rime-octagram-data/$Commit/$name"
Write-Host "下载 $name ..."
$sw = [Diagnostics.Stopwatch]::StartNew()
try {
    Invoke-WebRequest -Uri $url -OutFile $dest -TimeoutSec 900
} catch {
    if (Test-Path $dest) { Remove-Item $dest -Force }
    throw "下载失败：$($_.Exception.Message)"
}
$sw.Stop()

$file = Get-Item $dest
Write-Host ("完成：{0:N1} MB，{1} 秒" -f ($file.Length / 1MB), [int]$sw.Elapsed.TotalSeconds)
Write-Host "安装时执行 srf install 会把它复制到安装目录"
