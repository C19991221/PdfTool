<#
.SYNOPSIS
  构建 PDF 发票图片转换工具 Rust 重构版（PdfTool.exe + office_backend.exe），输出到 dist\PdfTool\。
.DESCRIPTION
  默认流程：cargo build --release -> 组装 dist ->（如需）用 PyInstaller 重建 Office 后端 -> 补 VC 运行库。
  运行环境：Windows 10/11 x64、Rust 稳定版（cargo/rustc）、PowerShell 7。

  示例：
    .\build.ps1                              # 用已有 build\backend-dist 重新组装（后端源码未改时最快）
    .\build.ps1 -RebuildBackend               # 同时用 PyInstaller 重建 Office 后端
    .\build.ps1 -RebuildBackend -BackendPython D:\venv\Scripts\python.exe
#>
param(
    [switch]$RebuildBackend,
    [string]$BackendPython = $env:PDFTOOL_PYTHON,
    [switch]$SkipCargo
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $root
$dist = Join-Path $root 'dist\PdfTool'
$backendDist = Join-Path $root 'build\backend-dist\office_backend'

function Fail([string]$msg) { Write-Host "[build] ERROR: $msg" -ForegroundColor Red; exit 1 }
function Step([string]$msg) { Write-Host "[build] $msg" -ForegroundColor Cyan }

# 1) 前置检查
$cargo = Get-Command cargo -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
if (-not $cargo) {
    $fallback = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (Test-Path $fallback) { $cargo = $fallback }
}
if (-not $cargo) { Fail ' 找不到 cargo。请安装 Rust（https://rustup.rs）或把 %USERPROFILE%\.cargo\bin 加入 PATH。' }

foreach ($f in @('assets\NotoSansSC-Regular.ttf', 'assets\NotoSansSymbols2-Regular.ttf', 'assets\NotoEmoji-Regular.ttf', 'assets\OFL-NotoSansSC.txt', 'assets\OFL-NotoSansSymbols2.txt', 'assets\OFL-NotoEmoji.txt', 'assets\icon.png', 'assets\icon.ico', 'pdfium\bin\pdfium.dll')) {
    if (-not (Test-Path (Join-Path $root $f))) { Fail "缺少 $f。请从项目仓库恢复该文件。" }
}
if (-not (Test-Path $backendDist)) {
    if (-not $RebuildBackend) { Fail ' 找不到 build\backend-dist\office_backend。请先加 -RebuildBackend 参数重建 Office 后端。' }
}

# 2) 重建 Office 后端（可选）
if ($RebuildBackend) {
    if (-not $BackendPython -or -not (Test-Path $BackendPython)) {
        Fail ' -RebuildBackend 需要 -BackendPython 或环境变量 PDFTOOL_PYTHON 指向已安装 requirements.txt + pyinstaller 的 Python 解释器。'
    }
    Step 'PyInstaller 构建 office_backend.exe ...'
    $env:PYTHONUTF8 = '1'
    & $BackendPython -m PyInstaller --noconfirm --clean --workpath (Join-Path $root 'build\pyinstaller-backend') --distpath (Join-Path $root 'build\backend-dist') (Join-Path $root 'backend\office_backend.spec')
    if ($LASTEXITCODE -ne 0) { Fail "PyInstaller 失败（exit $LASTEXITCODE）" }
}

# 3) 编译 Rust
if (-not $SkipCargo) {
    Step 'cargo build --release ...'
    & $cargo build --release --manifest-path (Join-Path $root 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { Fail "cargo build 失败（exit $LASTEXITCODE）" }
}
$exeSrc = Join-Path $root 'target\release\PdfTool.exe'
if (-not (Test-Path $exeSrc)) { Fail "找不到 $exeSrc（请去掉 -SkipCargo 重新构建）" }

# 4) 组装 dist\PdfTool
Step '组装 dist\PdfTool ...'
New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item $exeSrc (Join-Path $dist 'PdfTool.exe') -Force
Copy-Item (Join-Path $root 'pdfium\bin\pdfium.dll') (Join-Path $dist 'pdfium.dll') -Force

$backendOut = Join-Path $dist 'backend'
robocopy $backendDist $backendOut /MIR /NFL /NDL /NJH /NJS /NP | Out-Null
if ($LASTEXITCODE -ge 8) { Fail "robocopy 复制 Office 后端失败（exit $LASTEXITCODE）" }

# 5) app-local VC 运行库：onnxruntime 1.32 需要新版 VC++；PyInstaller 自带的旧版运行库已在 spec 里排除。
$vcDone = $true
foreach ($n in 'msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll') {
    $src = Join-Path $env:WINDIR "System32\$n"
    if (-not (Test-Path $src)) { $vcDone = $false; continue }
    Copy-Item $src (Join-Path $backendOut "_internal\$n") -Force
}
if (-not $vcDone) { Write-Host '[build] WARN: 未能从 System32 复制全部 VC 运行库，OCR 可能因 onnxruntime 加载失败。' -ForegroundColor Yellow }

$size = (Get-ChildItem $dist -Recurse -File | Measure-Object Length -Sum).Sum / 1MB
Step ("完成：{0}  ({1:N1} MB)" -f (Join-Path $dist 'PdfTool.exe'), $size)
Write-Host ("[build] 运行：" + (Join-Path $dist 'PdfTool.exe'))
exit 0
