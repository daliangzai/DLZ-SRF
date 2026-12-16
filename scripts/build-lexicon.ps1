# 拉取 rime-ice 词典并生成引擎词库
#
# 词库来源固定在 rime-ice 的一个 commit 上：词表会变，锁版本才能复现同一套候选排序。
# 升级时改 $Commit 再跑一遍，然后用 `srf type` 抽查几个高频词有没有跑偏。
#
#   .\scripts\build-lexicon.ps1              # 用缓存，缺文件才下载
#   .\scripts\build-lexicon.ps1 -Force       # 强制重新下载
#   .\scripts\build-lexicon.ps1 -SkipImport  # 只下载不转换

[CmdletBinding()]
param(
    [string]$Commit = 'fbcc4a40e88062ec5924df7b302dc4c0e9f45359',
    [switch]$Force,
    [switch]$SkipImport
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
$src = Join-Path $root 'data\lexicon-src'
$out = Join-Path $root 'data\lexicon.txt'
New-Item -ItemType Directory -Force -Path $src | Out-Null

# base 出词，8105 出字（单字候选靠它），others 补多音字和口语词，
# ext 与 tencent 是扩展词表：+30 万条，主要补三四字术语与专有名词。
# 实测常用输入的前 5 候选不变（权重总和只涨 0.3%，新词是填空而不是抢排序）。
$files = @(
    'base.dict.yaml',
    '8105.dict.yaml',
    'others.dict.yaml',
    'ext.dict.yaml',
    'tencent.dict.yaml'
)

foreach ($f in $files) {
    $dest = Join-Path $src $f
    if ((Test-Path $dest) -and -not $Force) {
        Write-Host "已存在 $f（$(('{0:N0}' -f (Get-Item $dest).Length)) 字节），跳过下载"
        continue
    }
    $url = "https://raw.githubusercontent.com/iDvel/rime-ice/$Commit/cn_dicts/$f"
    Write-Host "下载 $f ..."
    Invoke-WebRequest -Uri $url -OutFile $dest -TimeoutSec 300
    Write-Host ("  → {0:N0} 字节" -f (Get-Item $dest).Length)
}

if ($SkipImport) { return }

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path $cargo)) { $cargo = 'cargo' }

Push-Location $root
try {
    & $cargo run -q -p srf-cli --bin DLZ-SRF --release -- dict import `
        (Join-Path $src 'base.dict.yaml') `
        (Join-Path $src '8105.dict.yaml') `
        (Join-Path $src 'others.dict.yaml') `
        (Join-Path $src 'ext.dict.yaml') `
        (Join-Path $src 'tencent.dict.yaml') `
        --max-syllables 6 `
        --out $out
    if ($LASTEXITCODE -ne 0) { throw "srf dict import 失败（exit $LASTEXITCODE）" }
} finally {
    Pop-Location
}

Write-Host ""
Write-Host "词库已生成：$out"
& (Join-Path $root 'target\release\DLZ-SRF.exe') dict stats --dict $out
