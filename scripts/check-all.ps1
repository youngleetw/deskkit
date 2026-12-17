# DeskKit 本地 CI 全套驗證腳本 (格式、Lint、建置、測試、WASM 目標相容性)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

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

Invoke-Checked "[1/4] 檢查程式碼格式 (cargo fmt --check)..." {
    cargo fmt --all -- --check
}

Invoke-Checked "[2/4] 執行嚴格靜態分析 (cargo clippy)..." {
    cargo clippy --workspace --all-targets -- -D warnings
}

Invoke-Checked "[3/4] 執行單元與整合測試 (cargo test)..." {
    cargo test --workspace
}

Invoke-Checked "[4/4] 檢查 SDK 與全部 22 個官方小工具之 WASM 目標相容性..." {
    cargo check `
        -p deskkit-common `
        -p deskkit-sdk `
        -p widget-system-usage `
        -p widget-network-status `
        -p widget-clock `
        -p widget-storage `
        -p widget-battery `
        -p widget-pomodoro `
        -p widget-notes `
        -p widget-quick-actions `
        -p widget-calendar `
        -p widget-device-battery `
        -p widget-ai-usage `
        -p widget-weather `
        -p widget-media-player `
        -p widget-cpu-cores `
        -p widget-top-processes `
        -p widget-disk-activity `
        -p widget-gpu-monitor `
        -p widget-stocks `
        -p widget-memory `
        -p widget-countdown `
        -p widget-time-progress `
        -p widget-launcher `
        --target wasm32-unknown-unknown
}

Write-Host "=== 全部檢查通過 (PASS) ===" -ForegroundColor Green
