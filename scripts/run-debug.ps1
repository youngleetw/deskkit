# DeskKit Debug 模式一鍵啟動腳本
# 用法：powershell -ExecutionPolicy Bypass -File .\scripts\run-debug.ps1 [額外參數，如 --seconds 30 --theme light]

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $releaseExe = Join-Path $repoRoot "target\release\deskkit-app.exe"
    if (Test-Path $releaseExe) {
        Write-Host "[DeskKit] 以 Debug 模式啟動 $releaseExe ..." -ForegroundColor Cyan
        & $releaseExe --debug --pause-on-exit @args
        exit $LASTEXITCODE
    }

    Write-Host "[DeskKit] 尚未找到 release 執行檔，改以 cargo run 啟動 Debug 模式..." -ForegroundColor Yellow
    cargo run -p deskkit-app -- --debug --pause-on-exit @args
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}
