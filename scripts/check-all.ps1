# DeskKit 本地 CI 全套驗證腳本 (格式、Lint、建置、測試)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Write-Host "[1/4] 檢查程式碼格式 (cargo fmt --check)..." -ForegroundColor Cyan
cargo fmt --all -- --check

Write-Host "[2/4] 執行嚴格靜態分析 (cargo clippy)..." -ForegroundColor Cyan
cargo clippy --workspace --all-targets -- -D warnings

Write-Host "[3/4] 執行單元與整合測試 (cargo test)..." -ForegroundColor Cyan
cargo test --workspace

Write-Host "[4/4] 檢查 SDK crate 之 WASM 目標相容性..." -ForegroundColor Cyan
cargo check -p deskkit-common -p deskkit-sdk -p widget-system-usage -p widget-network-status --target wasm32-unknown-unknown

Write-Host "=== 全部檢查通過 (PASS) ===" -ForegroundColor Green
