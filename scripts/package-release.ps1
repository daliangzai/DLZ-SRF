# 打包发布：单文件图形安装向导 + 便携 zip；可选打 tag 并上传 GitHub Release。
#
#   pwsh -File scripts/package-release.ps1                  # 构建并打包到 dist\
#   pwsh -File scripts/package-release.ps1 -SkipBuild       # 用已有的 target\release-tip 产物
#   pwsh -File scripts/package-release.ps1 -Publish         # 打包后推送 master、建 tag、创建 GitHub Release 并上传
#
# 版本号以 Cargo.toml [workspace.package] version 为准（-Version 只用于校验，不匹配会报错）。
# -Publish 需要环境变量 GITHUB_TOKEN。
#
# 产物：
#   dist\DLZ-SRF-Setup-v<版本>.exe    单文件图形安装向导（内嵌 DLZ-SRF.exe、srf_tip.dll、词库、语言模型）
#   dist\DLZ-SRF-v<版本>-win-x64.zip  便携包（相同文件 + 安装说明 + 许可 + install.cmd）
#   dist\SHA256SUMS.txt

[CmdletBinding()]
param(
    [string]$Version = '',
    [switch]$SkipBuild,
    [switch]$Publish,
    [string]$Repo = 'daliangzai/DLZ-SRF'
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$OutputEncoding = [Text.Encoding]::UTF8

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw -Encoding utf8
if ($cargoToml -notmatch '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw '无法从 Cargo.toml 读取 [workspace.package] version'
}
$cargoVersion = $Matches[1]
if (-not $Version) { $Version = $cargoVersion }
if ($Version -ne $cargoVersion) {
    throw "版本号不一致：-Version=$Version，Cargo.toml=$cargoVersion。请先同步修改 Cargo.toml。"
}
$tag = "v$Version"

$lexicon = Join-Path $root 'data\lexicon.txt'
$grammar = Join-Path $root 'data\grammars\zh-hans-t-essay-bgw.gram'
if (-not (Test-Path $lexicon)) {
    throw "找不到 $lexicon。先运行 scripts\build-lexicon.ps1 生成主词库。"
}
if (-not (Test-Path $grammar)) {
    throw "找不到 $grammar。先运行 scripts\fetch-grammar.ps1 下载语言模型。"
}

$target = Join-Path $root 'target\release-tip'
if (-not $SkipBuild) {
    Write-Host '构建 DLZ-SRF.exe / srf-launcher.exe / srf-setup.exe / srf_tip.dll（release-tip）…'
    & cargo build --profile release-tip -p srf-tip -p srf-cli
    if ($LASTEXITCODE -ne 0) { throw "构建失败（$LASTEXITCODE）" }
}

$exe = Join-Path $target 'DLZ-SRF.exe'
$setupStub = Join-Path $target 'srf-setup.exe'
$launcher = Join-Path $target 'srf-launcher.exe'
$dll = Join-Path $target 'srf_tip.dll'
foreach ($f in @($exe, $setupStub, $launcher, $dll)) {
    if (-not (Test-Path $f)) { throw "找不到构建产物 $f" }
}

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$stage = Join-Path $dist '_stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
$payload = Join-Path $stage 'payload'
$portable = Join-Path $stage 'portable'
New-Item -ItemType Directory -Force -Path (Join-Path $payload 'data\grammars') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $portable 'data\grammars') | Out-Null

# 载荷：安装向导解压后直接调 DLZ-SRF.exe install
Copy-Item $exe (Join-Path $payload 'DLZ-SRF.exe')
Copy-Item $dll (Join-Path $payload 'srf_tip.dll')
Copy-Item $setupStub (Join-Path $payload 'srf-setup.exe')
Copy-Item $launcher (Join-Path $payload 'srf-launcher.exe')
Copy-Item $lexicon (Join-Path $payload 'data\lexicon.txt')
Copy-Item $grammar (Join-Path $payload 'data\grammars\zh-hans-t-essay-bgw.gram')

# 便携包：同样的文件 + 文档 + 许可 + 命令行安装脚本
Copy-Item (Join-Path $payload 'DLZ-SRF.exe') (Join-Path $portable 'DLZ-SRF.exe')
Copy-Item (Join-Path $payload 'srf_tip.dll') (Join-Path $portable 'srf_tip.dll')
Copy-Item (Join-Path $payload 'srf-setup.exe') (Join-Path $portable 'srf-setup.exe')
Copy-Item (Join-Path $payload 'srf-launcher.exe') (Join-Path $portable 'srf-launcher.exe')
Copy-Item $lexicon (Join-Path $portable 'data\lexicon.txt')
Copy-Item $grammar (Join-Path $portable 'data\grammars\zh-hans-t-essay-bgw.gram')
Copy-Item (Join-Path $root 'docs\INSTALL.md') (Join-Path $portable 'README-install.md')
Copy-Item (Join-Path $root 'LICENSE') (Join-Path $portable 'LICENSE')
Copy-Item (Join-Path $root 'THIRD_PARTY_NOTICES.md') (Join-Path $portable 'THIRD_PARTY_NOTICES.md')
if (Test-Path (Join-Path $root 'licenses')) {
    Copy-Item (Join-Path $root 'licenses') (Join-Path $portable 'licenses') -Recurse
}
Copy-Item (Join-Path $root 'scripts\portable-install.ps1') (Join-Path $portable 'install.ps1')
Set-Content -Path (Join-Path $portable 'install.cmd') -Encoding ascii -Value @(
    '@echo off',
    'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*'
)

# 内层 zip：给安装向导内嵌的载荷（不含文档）
$tar = Join-Path $env:SystemRoot 'System32\tar.exe'
if (-not (Test-Path $tar)) { $tar = 'tar.exe' }
$innerZip = Join-Path $stage 'payload.zip'
& $tar -a -c -f $innerZip -C $payload DLZ-SRF.exe srf-setup.exe srf-launcher.exe srf_tip.dll data
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $innerZip)) { throw "打包内层 zip 失败（$LASTEXITCODE）" }

# 单文件安装向导 = stub + zip + trailer（8 字节长度 + 8 字节 magic）
$setupOut = Join-Path $dist "DLZ-SRF-Setup-$tag.exe"
$stubBytes = [IO.File]::ReadAllBytes($setupStub)
$zipBytes = [IO.File]::ReadAllBytes($innerZip)
$magic = [Text.Encoding]::ASCII.GetBytes('DLZSRF01')
$lenBytes = [BitConverter]::GetBytes([uint64]$zipBytes.Length)
$fs = [IO.File]::Open($setupOut, [IO.FileMode]::Create, [IO.FileAccess]::Write)
try {
    $fs.Write($stubBytes, 0, $stubBytes.Length)
    $fs.Write($zipBytes, 0, $zipBytes.Length)
    $fs.Write($lenBytes, 0, 8)
    $fs.Write($magic, 0, 8)
} finally {
    $fs.Dispose()
}

# 便携 zip
$portableOut = Join-Path $dist "DLZ-SRF-$tag-win-x64.zip"
if (Test-Path $portableOut) { Remove-Item -Force $portableOut }
& $tar -a -c -f $portableOut -C $portable README-install.md LICENSE THIRD_PARTY_NOTICES.md licenses install.cmd install.ps1 DLZ-SRF.exe srf-setup.exe srf-launcher.exe srf_tip.dll data
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $portableOut)) { throw "打包便携 zip 失败（$LASTEXITCODE）" }

# 校验和
$assets = @($setupOut, $portableOut)
$sums = foreach ($a in $assets) {
    $hash = (Get-FileHash -Path $a -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path -Leaf $a)"
}
$sumsPath = Join-Path $dist 'SHA256SUMS.txt'
Set-Content -Path $sumsPath -Encoding ascii -Value $sums
$uploadAssets = @($setupOut, $portableOut, $sumsPath)
Remove-Item -Recurse -Force $stage

Write-Host ''
Write-Host '打包完成：'
foreach ($a in $assets) {
    $len = (Get-Item $a).Length
    Write-Host ("  {0}  {1:N1} MB" -f (Split-Path -Leaf $a), ($len / 1MB))
}
Write-Host "  SHA256SUMS.txt"
Write-Host ''

if (-not $Publish) {
    Write-Host '未加 -Publish：只打包，没有推送到 GitHub。'
    exit 0
}

$token = $env:GITHUB_TOKEN
if (-not $token) {
    if ($env:GH_TOKEN) { $token = $env:GH_TOKEN } else { throw '需要环境变量 GITHUB_TOKEN 才能 -Publish' }
}
$dirty = & git status --porcelain
if ($dirty) { throw "工作树有未提交改动，先提交再发布：`n$dirty" }
$branch = (& git rev-parse --abbrev-ref HEAD).Trim()
if ($branch -ne 'master') { throw "当前分支是 $branch，发布脚本默认从 master 发布" }

& git push origin master
if ($LASTEXITCODE -ne 0) { throw 'git push origin master 失败' }
$tagExists = & git rev-parse -q --verify "refs/tags/$tag" 2>$null
if (-not $tagExists) {
    & git tag -a $tag -m "DLZ-SRF $tag"
    if ($LASTEXITCODE -ne 0) { throw "创建 tag $tag 失败" }
}
& git push origin $tag
if ($LASTEXITCODE -ne 0) { throw "推送 tag $tag 失败" }

$headers = @(
    '-H', "Authorization: Bearer $token",
    '-H', 'Accept: application/vnd.github+json',
    '-H', 'X-GitHub-Api-Version: 2022-11-28',
    '-H', 'User-Agent: DLZ-SRF-release'
)
$api = "https://api.github.com/repos/$Repo"

$releaseNotesPath = Join-Path $root "docs\release-notes-$tag.md"
$body = if (Test-Path $releaseNotesPath) { Get-Content $releaseNotesPath -Raw -Encoding utf8 } else { "DLZ-SRF $tag" }
$body = $body.TrimEnd() + "`n`n## SHA256`n`n" + '```' + "`n" + ($sums -join "`n") + "`n" + '```' + "`n"

$existing = & curl.exe -sS @headers "$api/releases/tags/$tag"
$existingCode = $LASTEXITCODE
$releaseId = $null
if ($existingCode -eq 0 -and $existing) {
    $parsed = $existing | ConvertFrom-Json
    if ($parsed.id) { $releaseId = [int64]$parsed.id }
}
if (-not $releaseId) {
    $payloadObj = @{
        tag_name         = $tag
        target_commitish = 'master'
        name             = "DLZ-SRF $tag"
        body             = $body
        draft            = $false
        prerelease       = $false
    }
    $jsonPath = Join-Path $dist '_release.json'
    [IO.File]::WriteAllText($jsonPath, ($payloadObj | ConvertTo-Json -Depth 5), (New-Object Text.UTF8Encoding($false)))
    $resp = & curl.exe -sS @headers -X POST -H 'Content-Type: application/json' --data-binary "@$jsonPath" "$api/releases"
    if ($LASTEXITCODE -ne 0) { throw '创建 GitHub Release 失败' }
    Remove-Item -Force $jsonPath
    $parsed = $resp | ConvertFrom-Json
    if (-not $parsed.id) { throw "创建 Release 返回异常：$resp" }
    $releaseId = [int64]$parsed.id
    Write-Host "已创建 Release：$($parsed.html_url)"
} else {
    Write-Host "Release 已存在（id=$releaseId），更新已有资产"
    $assetsResp = & curl.exe -sS @headers "$api/releases/$releaseId/assets"
    foreach ($old in ($assetsResp | ConvertFrom-Json)) {
        foreach ($a in $uploadAssets) {
            if ($old.name -eq (Split-Path -Leaf $a)) {
                & curl.exe -sS @headers -X DELETE "$api/releases/assets/$($old.id)" | Out-Null
            }
        }
    }
}

foreach ($a in $uploadAssets) {
    $name = Split-Path -Leaf $a
    Write-Host "上传 $name ($([math]::Round((Get-Item $a).Length / 1MB, 1)) MB)…"
    $resp = & curl.exe -sS @headers -X POST -H 'Content-Type: application/octet-stream' -H 'Expect:' --data-binary "@$a" "https://uploads.github.com/repos/$Repo/releases/$releaseId/assets?name=$name"
    if ($LASTEXITCODE -ne 0) { throw "上传 $name 失败" }
    $parsedAsset = $resp | ConvertFrom-Json
    if (-not $parsedAsset.browser_download_url) { throw "上传 $name 返回异常：$resp" }
    Write-Host "  → $($parsedAsset.browser_download_url)"
}

Write-Host ''
Write-Host "发布完成：https://github.com/$Repo/releases/tag/$tag"
