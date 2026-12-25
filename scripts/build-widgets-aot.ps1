# 一鍵編譯全部官方小工具為獨立自包含套件（target\packages\<widget-id>\manifest.toml + widget.wasm + widget.cwasm）
# 並同步輸出舊相容位置 target\aot-widgets\*.cwasm
#
# widget.cwasm 是在這台電腦由 wgt 從 widget.wasm 預編譯的原生碼，wgt pack-pkg 會把它的 SHA-256 記入本機信任紀錄
# （%LOCALAPPDATA%\DeskKit\trusted-packages.sha256），開發時 deskkit-app 因此可直接載入 target\packages。
# 主程式不會載入沒有記錄的 .cwasm；發行包另由 package-release.ps1 產生主程式旁的 bundled-packages.sha256。
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
# 與 cargo 一致：設了 CARGO_TARGET_DIR（例如多個 worktree 共用）時使用該目錄
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot "target" }
Push-Location $repoRoot
try {
    $widgets = @(
        @{ Pkg = "widget-system-monitor"; Stem = "widget_system_monitor";  Id = "com.deskkit.system-monitor" },
        @{ Pkg = "widget-io-network";     Stem = "widget_io_network";      Id = "com.deskkit.io-network" },
        @{ Pkg = "widget-power";          Stem = "widget_power";           Id = "com.deskkit.power" },
        @{ Pkg = "widget-time";           Stem = "widget_time";            Id = "com.deskkit.time" },
        @{ Pkg = "widget-alarm";          Stem = "widget_alarm";           Id = "com.deskkit.alarm" },
        @{ Pkg = "widget-focus";          Stem = "widget_focus";           Id = "com.deskkit.focus" },
        @{ Pkg = "widget-timer";          Stem = "widget_timer";           Id = "com.deskkit.timer" },
        @{ Pkg = "widget-sticky";         Stem = "widget_sticky";          Id = "com.deskkit.sticky" },
        @{ Pkg = "widget-controls";       Stem = "widget_controls";        Id = "com.deskkit.controls" },
        @{ Pkg = "widget-media";          Stem = "widget_media";           Id = "com.deskkit.media" },
        @{ Pkg = "widget-weather";        Stem = "widget_weather";         Id = "com.deskkit.weather" },
        @{ Pkg = "widget-album";          Stem = "widget_album";           Id = "com.deskkit.album" },
        @{ Pkg = "widget-stocks";         Stem = "widget_stocks";          Id = "com.deskkit.stocks" },
        @{ Pkg = "widget-ai-usage";       Stem = "widget_ai_usage";        Id = "com.deskkit.ai-usage" },
        @{ Pkg = "widget-launcher";       Stem = "widget_launcher";        Id = "com.deskkit.launcher" },
        @{ Pkg = "widget-home";           Stem = "widget_home";            Id = "com.deskkit.home" }
    )

    Write-Host "[1/3] 編譯 wgt 套件 CLI (release)..." -ForegroundColor Cyan
    cargo build --release -p deskkit-cli
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/3] 編譯全部官方小工具至 wasm32-wasip2 (release-wasm)..." -ForegroundColor Cyan
    $packageArgs = @($widgets | ForEach-Object { "-p"; $_.Pkg })
    cargo build @packageArgs --target wasm32-wasip2 --profile release-wasm --features wasm-component
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[3/3] 驗證 Manifest、在本機預編譯並打包小工具套件 (target\packages\<id>)，同時記入本機信任紀錄..." -ForegroundColor Cyan
    $wgt = Join-Path $targetDir "release\wgt.exe"
    $packagesDir = Join-Path $targetDir "packages"
    $aotDir = Join-Path $targetDir "aot-widgets"
    New-Item -ItemType Directory -Force -Path $packagesDir | Out-Null
    New-Item -ItemType Directory -Force -Path $aotDir | Out-Null

    # 這兩個資料夾會留在 target 裡：清掉已不再發行的官方小工具（例如整併前的舊套件），
    # 否則主程式會同時載入新舊兩份。第三方套件（不是 com.deskkit.*）不動
    $officialIds = @($widgets | ForEach-Object { $_.Id })
    $officialStems = @($widgets | ForEach-Object { $_.Stem })
    Get-ChildItem -LiteralPath $packagesDir -Directory |
        Where-Object { $_.Name -like "com.deskkit.*" -and $officialIds -notcontains $_.Name } |
        ForEach-Object {
            Write-Host "移除已不再發行的套件建置結果 $($_.Name)" -ForegroundColor Yellow
            Remove-Item -LiteralPath $_.FullName -Recurse -Force
        }
    Get-ChildItem -LiteralPath $aotDir -File |
        Where-Object { $_.Name -like "widget_*.cwasm" -and $officialStems -notcontains $_.BaseName } |
        ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force }

    foreach ($w in $widgets) {
        $manifest = Join-Path $repoRoot "widgets\$($w.Pkg)\manifest.toml"
        & $wgt verify $manifest
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

        $wasm = Join-Path $targetDir "wasm32-wasip2\release-wasm\$($w.Stem).wasm"
        $pkgOut = Join-Path $packagesDir $w.Id
        & $wgt pack-pkg $wasm $manifest $pkgOut
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

        # 同步複製 .cwasm 至 target\aot-widgets 以維持既有整合測試相容
        Copy-Item -Force (Join-Path $pkgOut "widget.cwasm") (Join-Path $aotDir "$($w.Stem).cwasm")
    }

    Write-Host "=== 全部 $($widgets.Count) 個官方獨立小工具套件建置完成 (target\packages\) ===" -ForegroundColor Green
}
finally {
    Pop-Location
}
