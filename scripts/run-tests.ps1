# DeskKit 本地雙擊測試腳本：執行單元／整合測試與發布版離線自檢。
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)][string]$Label,
        [Parameter(Mandatory = $true)][scriptblock]$Command
    )
    Write-Host $Label -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Host "=== 檢查失敗 (FAIL, ExitCode=$LASTEXITCODE): $Label ===" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Write-Host "============================================"
Write-Host "  DeskKit 0.8.0 本地測試"
Write-Host "============================================"
Write-Host ""

Invoke-Checked "[1/2] 執行單元與整合測試 (cargo test --workspace)..." {
    cargo test --workspace
}

$dryRun = Join-Path "dist" "DeskKit-0.8.0-windows-x64\deskkit-app.exe"
if (-not (Test-Path $dryRun)) {
    Write-Host "=== 找不到發布版程式 ($dryRun)，請先執行 scripts\package-release.ps1 ===" -ForegroundColor Red
    exit 1
}
Invoke-Checked "[2/2] 發布版離線自檢 (deskkit-app --dry-run)..." {
    & $dryRun --dry-run
}

Write-Host ""
Write-Host "=== 全部通過 (PASS) ===" -ForegroundColor Green
Write-Host "提示：完整品質閘門（格式、Clippy、WASM 相容性）請執行 scripts\check-all.ps1"