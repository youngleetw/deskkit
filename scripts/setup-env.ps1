# DeskKit Windows 開發環境一鍵檢查與安裝腳本 (路線 A: Rust + MSVC + WASM)
# 請於一般 PowerShell (非沙盒) 執行：.\scripts\setup-env.ps1

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "=== DeskKit 開發環境檢查 (路線 A: Rust Native + WASM SDK) ===" -ForegroundColor Cyan

# 1. 檢查 Visual Studio C++ Build Tools (MSVC Linker)
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$hasMsvc = $false
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vsPath) {
        $hasMsvc = $true
        Write-Host "[OK] 偵測到 MSVC C++ Build Tools: $vsPath" -ForegroundColor Green
    }
}

if (-not $hasMsvc) {
    Write-Host "[缺漏] 尚未安裝 Visual Studio C++ Build Tools (含 Windows 11 SDK)。" -ForegroundColor Yellow
    Write-Host "       建議執行以下指令安裝："
    Write-Host "       winget install --id Microsoft.VisualStudio.2022.BuildTools --override '--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'" -ForegroundColor Gray
}

# 2. 檢查 Rustup / Cargo
$cargoExe = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargoExe -and (Test-Path "$env:USERPROFILE\.cargo\bin\cargo.exe")) {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    $cargoExe = Get-Command cargo -ErrorAction SilentlyContinue
}

if (-not $cargoExe) {
    Write-Host "[缺漏] 尚未安裝 Rust (rustup / cargo)。" -ForegroundColor Yellow
    Write-Host "       建議執行以下指令安裝："
    Write-Host "       winget install --id Rustlang.Rustup" -ForegroundColor Gray
    Write-Host "       安裝完成後請重開終端機，再重新執行本腳本。"
    exit 1
}

Write-Host "[OK] 偵測到 Cargo: $(cargo --version)" -ForegroundColor Green
Write-Host "[OK] 偵測到 Rustc: $(rustc --version)" -ForegroundColor Green

# 3. 安裝 rust-toolchain.toml 指定的元件與 WASM Target
Write-Host "正在確認 rustfmt / clippy 與 WASM 編譯目標..." -ForegroundColor Cyan
rustup component add rustfmt clippy
rustup target add x86_64-pc-windows-msvc wasm32-wasip2 wasm32-unknown-unknown

# 4. 建議開發輔助工具 (cargo-component / cargo-deny / cargo-nextest)
Write-Host "=== 環境檢查完成！可執行 .\scripts\check-all.ps1 驗證專案編譯 ===" -ForegroundColor Green
