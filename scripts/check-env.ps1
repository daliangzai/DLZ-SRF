# check-env.ps1 — 校验 DLZ-SRF 的 Windows/Rust 构建环境是否完整
#
# 用法：
#   pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\check-env.ps1
#
# 退出码 0 = 全部通过；1 = 有缺失项。

$ErrorActionPreference = 'Stop'

# 控制台按 UTF-8 输出，避免中文在默认代码页下变乱码
$utf8 = [System.Text.UTF8Encoding]::new($false)
try { [Console]::OutputEncoding = $utf8 } catch { }
$OutputEncoding = $utf8

$script:failed = 0

function Test-Item {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][bool]$Ok,
        [string]$Detail = ''
    )
    if ($Ok) {
        Write-Host ("  [ OK ] {0,-28} {1}" -f $Name, $Detail) -ForegroundColor Green
    } else {
        Write-Host ("  [FAIL] {0,-28} {1}" -f $Name, $Detail) -ForegroundColor Red
        $script:failed++
    }
}

Write-Host "`nDLZ-SRF environment check" -ForegroundColor Cyan
Write-Host "  host: $env:COMPUTERNAME   time: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"

# ---------- Rust ----------
Write-Host "`n[Rust toolchain]" -ForegroundColor Cyan

$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if ($env:PATH -notlike "*$cargoBin*") { $env:PATH = "$cargoBin;$env:PATH" }

$rustc = Get-Command rustc -ErrorAction SilentlyContinue
Test-Item 'rustc' ([bool]$rustc) $(if ($rustc) { (& rustc --version) } else { '不在 PATH 中' })

$cargo = Get-Command cargo -ErrorAction SilentlyContinue
Test-Item 'cargo' ([bool]$cargo) $(if ($cargo) { (& cargo --version) } else { '不在 PATH 中' })

foreach ($comp in @('rustfmt', 'clippy', 'rust-src')) {
    $installed = (& rustup component list --installed 2>$null) -match "^$comp"
    Test-Item "component:$comp" ([bool]$installed) ''
}

foreach ($tgt in @('x86_64-pc-windows-msvc', 'i686-pc-windows-msvc')) {
    $installed = (& rustup target list --installed 2>$null) -match "^$tgt$"
    Test-Item "target:$tgt" ([bool]$installed) ''
}

$userPathHasCargo = ([Environment]::GetEnvironmentVariable('PATH', 'User') -split ';') -contains $cargoBin
Test-Item 'PATH(cargo, user)' $userPathHasCargo $(if ($userPathHasCargo) { $cargoBin } else { '用户 PATH 缺少，新终端会找不到 cargo' })

# ---------- MSVC ----------
Write-Host "`n[MSVC link toolchain]" -ForegroundColor Cyan

$vswhere = 'C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe'
$vsPath = $null
if (Test-Path $vswhere) {
    $vsPath = (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null)
}
Test-Item 'VS + VC.Tools.x86.x64' ([bool]$vsPath) $(if ($vsPath) { $vsPath } else { '缺少 C++ 工作负载，运行 VS Installer 添加' })

$msvcRoot = if ($vsPath) { Join-Path $vsPath 'VC\Tools\MSVC' } else { $null }
$msvcVer = if ($msvcRoot -and (Test-Path $msvcRoot)) {
    Get-ChildItem $msvcRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
}
Test-Item 'MSVC 版本' ([bool]$msvcVer) $(if ($msvcVer) { $msvcVer.Name } else { '未找到' })

foreach ($exe in @('cl.exe', 'link.exe', 'lib.exe')) {
    $p = if ($msvcVer) { Join-Path $msvcVer.FullName "bin\Hostx64\x64\$exe" } else { '' }
    Test-Item $exe ([bool]$p -and (Test-Path $p)) $p
}

# ---------- Windows SDK ----------
Write-Host "`n[Windows SDK]" -ForegroundColor Cyan

$sdkRoot = 'C:\Program Files (x86)\Windows Kits\10'
$sdkVer = if (Test-Path "$sdkRoot\Include") {
    Get-ChildItem "$sdkRoot\Include" -Directory | Sort-Object Name -Descending | Select-Object -First 1
}
Test-Item 'SDK 版本' ([bool]$sdkVer) $(if ($sdkVer) { $sdkVer.Name } else { '未安装 Windows SDK' })

# 头文件分布在 different 子目录：传统 Win32 在 um\，WinRT 在 winrt\
$headerChecks = @(
    @{ Name = 'msctf.h';                       Sub = 'um' },
    @{ Name = 'TextServ.h';                    Sub = 'um' },
    @{ Name = 'tsattrs.h';                     Sub = 'um' },
    @{ Name = 'dwmapi.h';                      Sub = 'um' },
    @{ Name = 'dcomp.h';                       Sub = 'um' },
    @{ Name = 'windows.graphics.capture.h';    Sub = 'winrt' }
)
foreach ($h in $headerChecks) {
    $p = if ($sdkVer) { Join-Path $sdkVer.FullName "$($h.Sub)\$($h.Name)" } else { '' }
    Test-Item "header:$($h.Name)" ([bool]$p -and (Test-Path $p)) ''
}

$sdkBin = if ($sdkVer) { Join-Path $sdkRoot "bin\$($sdkVer.Name)\x64" } else { '' }
foreach ($tool in @('mt.exe', 'rc.exe', 'signtool.exe', 'midl.exe')) {
    $p = if ($sdkBin) { Join-Path $sdkBin $tool } else { '' }
    Test-Item $tool ([bool]$p -and (Test-Path $p)) ''
}

# ---------- Build smoke test ----------
Write-Host "`n[Smoke test]" -ForegroundColor Cyan

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("srf-envcheck-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    Set-Content (Join-Path $tmp 'main.rs') 'fn main(){ println!("ok"); }' -Encoding utf8
    $out = & rustc (Join-Path $tmp 'main.rs') -o (Join-Path $tmp 'smoke.exe') 2>&1
    Test-Item 'link x86_64' ($LASTEXITCODE -eq 0) $(if ($LASTEXITCODE -eq 0) { '' } else { ($out | Select-Object -First 1) })
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

# ---------- Context ----------
Write-Host "`n[Context]" -ForegroundColor Cyan

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
Write-Host ("  note: 当前进程管理员权限 = {0}（注册/安装输入法时需要 true）" -f $admin)

$os = Get-CimInstance Win32_OperatingSystem
Write-Host ("  note: OS = {0} build {1}" -f $os.Caption, $os.BuildNumber)

# ---------- Result ----------
Write-Host ''
if ($script:failed -eq 0) {
    Write-Host 'RESULT: PASS — 环境可用于 TSF 输入法开发' -ForegroundColor Green
    exit 0
} else {
    Write-Host "RESULT: FAIL — $($script:failed) 项缺失" -ForegroundColor Red
    exit 1
}
