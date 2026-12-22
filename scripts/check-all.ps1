# DeskKit 本地 CI 全套驗證腳本 (格式、Lint、建置、測試、WASM 目標相容性、版面稽核)
#
# 版面稽核需要 build-widgets-aot.ps1 建置好的套件。本機沒有套件時略過並說明；設了 CI 環境變數時視為失敗。
# CI 分成兩步：建置套件之前以 -SkipLayoutAudit 執行其他檢查，建置之後再以 -LayoutAuditOnly 只跑稽核。
param(
    # 不執行版面稽核
    [switch]$SkipLayoutAudit,
    # 只執行版面稽核；找不到套件時一律失敗
    [switch]$LayoutAuditOnly
)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
# 與 cargo 一致：設了 CARGO_TARGET_DIR（例如多個 worktree 共用）時使用該目錄
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot "target" }

if ($SkipLayoutAudit -and $LayoutAuditOnly) {
    Write-Host "-SkipLayoutAudit 與 -LayoutAuditOnly 不能同時使用。" -ForegroundColor Red
    exit 2
}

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

if (-not $LayoutAuditOnly) {
    Invoke-Checked "[1/5] 檢查程式碼格式 (cargo fmt --check)..." {
        cargo fmt --all -- --check
    }

    Invoke-Checked "[2/5] 執行嚴格靜態分析 (cargo clippy)..." {
        cargo clippy --workspace --all-targets -- -D warnings
    }

    Invoke-Checked "[3/5] 執行單元與整合測試 (cargo test)..." {
        cargo test --workspace
    }

    Invoke-Checked "[4/5] 檢查 SDK 與全部 28 個官方小工具之 WASM 目標相容性..." {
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
            -p widget-system-monitor `
            -p widget-io-network `
            -p widget-power `
            -p widget-time `
            -p widget-focus `
            -p widget-media `
            --target wasm32-unknown-unknown
    }
}

if ($SkipLayoutAudit) {
    Write-Host "=== 檢查通過 (PASS)；依 -SkipLayoutAudit 沒有執行版面稽核 ===" -ForegroundColor Green
    exit 0
}

# 嚴格版面稽核只涵蓋以新版面規範製作的套件；舊套件的字級依設計不符合，之後會整個移除
$auditIds = @(
    "com.deskkit.system-monitor", "com.deskkit.io-network", "com.deskkit.power", "com.deskkit.time",
    "com.deskkit.focus", "com.deskkit.media", "com.deskkit.weather", "com.deskkit.stocks",
    "com.deskkit.ai-usage", "com.deskkit.launcher"
)
$packagesDir = Join-Path $targetDir "packages"
$missing = @($auditIds | Where-Object { -not (Test-Path (Join-Path $packagesDir "$_\widget.cwasm")) })
if ($missing.Count -gt 0) {
    if ($env:CI -or $LayoutAuditOnly) {
        Write-Host "=== 檢查失敗 (FAIL)：無法執行嚴格版面稽核，$packagesDir 內沒有 $($missing -join '、') ===" -ForegroundColor Red
        Write-Host "    先執行 .\scripts\build-widgets-aot.ps1 建置套件。" -ForegroundColor Red
        exit 1
    }
    Write-Host "[5/5] 略過 (SKIPPED) 嚴格版面稽核：$packagesDir 內尚未建置 $($missing -join '、')" -ForegroundColor Yellow
    Write-Host "      先執行 .\scripts\build-widgets-aot.ps1 再重跑本腳本，才會檢查版面。" -ForegroundColor Yellow
    Write-Host "=== 其餘檢查通過 (PASS)，但沒有執行版面稽核 ===" -ForegroundColor Yellow
    exit 0
}

Invoke-Checked "[5/5] 建置主程式並執行嚴格版面稽核（$($auditIds.Count) 個套件；使用 $packagesDir 內現有的建置結果）..." {
    cargo build -p deskkit-app
    if ($LASTEXITCODE -ne 0) { return }
    # 稽核會檢查資料夾內的每個套件：只把要檢查的複製到暫存資料夾。同時使用暫存的 %LOCALAPPDATA%，
    # 不寫入使用者的資料；套件是否受信任仍以本機紀錄為準
    $auditRoot = Join-Path ([IO.Path]::GetTempPath()) ("deskkit-audit-" + [guid]::NewGuid().ToString("N"))
    $savedLocalAppData = $env:LOCALAPPDATA
    $trustStore = Join-Path $savedLocalAppData "DeskKit\trusted-packages.sha256"
    try {
        $auditPackages = Join-Path $auditRoot "packages"
        New-Item -ItemType Directory -Force -Path $auditPackages | Out-Null
        foreach ($id in $auditIds) {
            Copy-Item -Recurse (Join-Path $packagesDir $id) (Join-Path $auditPackages $id)
        }
        $env:LOCALAPPDATA = Join-Path $auditRoot "appdata"
        & (Join-Path $targetDir "debug\deskkit-app.exe") --audit-layout --audit-strict `
            --packages-dir $auditPackages --trust-store $trustStore | Out-Host
    }
    finally {
        $env:LOCALAPPDATA = $savedLocalAppData
        Remove-Item -Recurse -Force $auditRoot -ErrorAction SilentlyContinue
    }
}

Write-Host "=== 全部檢查通過 (PASS) ===" -ForegroundColor Green
