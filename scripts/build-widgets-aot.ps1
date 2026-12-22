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
        @{ Pkg = "widget-system-usage";   Stem = "widget_system_usage";   Id = "com.deskkit.system-usage" },
        @{ Pkg = "widget-network-status"; Stem = "widget_network_status"; Id = "com.deskkit.network-status" },
        @{ Pkg = "widget-clock";          Stem = "widget_clock";          Id = "com.deskkit.clock" },
        @{ Pkg = "widget-storage";        Stem = "widget_storage";        Id = "com.deskkit.storage" },
        @{ Pkg = "widget-battery";        Stem = "widget_battery";        Id = "com.deskkit.battery" },
        @{ Pkg = "widget-pomodoro";       Stem = "widget_pomodoro";       Id = "com.deskkit.pomodoro" },
        @{ Pkg = "widget-notes";             Stem = "widget_notes";             Id = "com.deskkit.notes-todo" },
        @{ Pkg = "widget-quick-actions";     Stem = "widget_quick_actions";     Id = "com.deskkit.quick-actions" },
        @{ Pkg = "widget-calendar";          Stem = "widget_calendar";          Id = "com.deskkit.calendar" },
        @{ Pkg = "widget-device-battery";    Stem = "widget_device_battery";    Id = "com.deskkit.device-battery" },
        @{ Pkg = "widget-ai-usage";          Stem = "widget_ai_usage";          Id = "com.deskkit.ai-usage" },
        @{ Pkg = "widget-weather";           Stem = "widget_weather";           Id = "com.deskkit.weather" },
        @{ Pkg = "widget-media-player";      Stem = "widget_media_player";      Id = "com.deskkit.media-player" },
        @{ Pkg = "widget-cpu-cores";         Stem = "widget_cpu_cores";         Id = "com.deskkit.cpu-cores" },
        @{ Pkg = "widget-top-processes";     Stem = "widget_top_processes";     Id = "com.deskkit.top-processes" },
        @{ Pkg = "widget-disk-activity";     Stem = "widget_disk_activity";     Id = "com.deskkit.disk-activity" },
        @{ Pkg = "widget-gpu-monitor";       Stem = "widget_gpu_monitor";       Id = "com.deskkit.gpu-monitor" },
        @{ Pkg = "widget-stocks";            Stem = "widget_stocks";            Id = "com.deskkit.stocks" },
        @{ Pkg = "widget-memory";            Stem = "widget_memory";            Id = "com.deskkit.memory" },
        @{ Pkg = "widget-countdown";         Stem = "widget_countdown";         Id = "com.deskkit.countdown" },
        @{ Pkg = "widget-time-progress";     Stem = "widget_time_progress";     Id = "com.deskkit.time-progress" },
        @{ Pkg = "widget-launcher";          Stem = "widget_launcher";          Id = "com.deskkit.launcher" },
        @{ Pkg = "widget-system-monitor"; Stem = "widget_system_monitor"; Id = "com.deskkit.system-monitor" },
        @{ Pkg = "widget-io-network"; Stem = "widget_io_network"; Id = "com.deskkit.io-network" },
        @{ Pkg = "widget-power"; Stem = "widget_power"; Id = "com.deskkit.power" },
        @{ Pkg = "widget-time"; Stem = "widget_time"; Id = "com.deskkit.time" },
        @{ Pkg = "widget-focus"; Stem = "widget_focus"; Id = "com.deskkit.focus" },
        @{ Pkg = "widget-media"; Stem = "widget_media"; Id = "com.deskkit.media" }
    )

    Write-Host "[1/3] 編譯 wgt 套件 CLI (release)..." -ForegroundColor Cyan
    cargo build --release -p deskkit-cli
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/3] 編譯全部官方小工具至 wasm32-wasip2 (release-wasm)..." -ForegroundColor Cyan
    cargo build `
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
        --target wasm32-wasip2 --profile release-wasm --features wasm-component
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[3/3] 驗證 Manifest、在本機預編譯並打包小工具套件 (target\packages\<id>)，同時記入本機信任紀錄..." -ForegroundColor Cyan
    $wgt = Join-Path $targetDir "release\wgt.exe"
    $packagesDir = Join-Path $targetDir "packages"
    $aotDir = Join-Path $targetDir "aot-widgets"
    New-Item -ItemType Directory -Force -Path $packagesDir | Out-Null
    New-Item -ItemType Directory -Force -Path $aotDir | Out-Null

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
