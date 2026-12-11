# DeskKit Debug 模式一鍵啟動腳本
# 用法：powershell -ExecutionPolicy Bypass -File .\scripts\run-debug.ps1 [額外參數，如 --seconds 30 --theme light]

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $releaseExe = Join-Path $repoRoot "target\release\deskkit-app.exe"
    if (Test-Path $releaseExe) {
        # release 建置不會自動掃描開發用的 target\packages，需明確指定
        $devPackages = Join-Path $repoRoot "target\packages"
        $packageArgs = @()
        if (Test-Path $devPackages) { $packageArgs = @("--packages-dir", $devPackages) }
        Write-Host "[DeskKit] 以 Debug 模式啟動 $releaseExe ..." -ForegroundColor Cyan
        # release 版是 Windows（GUI）子系統：接上管線 PowerShell 才會等它結束、顯示日誌並取得結束代碼
        & $releaseExe --debug @packageArgs @args | Out-Host
        exit $LASTEXITCODE
    }

    Write-Host "[DeskKit] 尚未找到 release 執行檔，改以 cargo run 啟動 Debug 模式..." -ForegroundColor Yellow
    cargo run -p deskkit-app -- --debug --pause-on-exit @args
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}
