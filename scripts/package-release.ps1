# 產生可發佈的 DeskKit 安裝包：dist\DeskKit-<版本>-windows-x64.zip 與 SHA-256 校驗檔。
# 用法：
#   powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
#   powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1 -SkipBuild   # 只重新打包現有的建置產物
param(
    [string]$Version = "",
    [string]$OutDir = "",
    [switch]$SkipBuild
)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
# 與 cargo 一致：設了 CARGO_TARGET_DIR（例如多個 worktree 共用）時使用該目錄
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repoRoot "target" }
if (-not $OutDir) { $OutDir = Join-Path $repoRoot "dist" }

function Invoke-Step {
    param([string]$Title, [scriptblock]$Body)
    Write-Host $Title -ForegroundColor Cyan
    & $Body
    if ($LASTEXITCODE -ne 0) { throw "$Title 失敗（結束代碼 $LASTEXITCODE）" }
}

Push-Location $repoRoot
try {
    if (-not $Version) {
        # 版本以工作區 Cargo.toml 的 [workspace.package] version 為準
        $inWorkspacePackage = $false
        foreach ($line in Get-Content (Join-Path $repoRoot "Cargo.toml")) {
            if ($line -match '^\s*\[(.+)\]\s*$') { $inWorkspacePackage = ($Matches[1] -eq "workspace.package") }
            elseif ($inWorkspacePackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') { $Version = $Matches[1]; break }
        }
        if (-not $Version) { throw "無法從 Cargo.toml 讀出版本號，請以 -Version 指定" }
    }
    $Version = $Version.TrimStart("v")
    $name = "DeskKit-$Version-windows-x64"

    if (-not $SkipBuild) {
        Invoke-Step "[1/5] 建置全部官方小工具套件..." {
            & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $repoRoot "scripts\build-widgets-aot.ps1")
        }
        # 發行版的主程式不含 JIT 編譯器：只載入預編譯好的 .cwasm
        Invoke-Step "[2/5] 建置主程式（release，無 JIT）、wgt 與狀態列小程式..." {
            cargo build --release --no-default-features -p deskkit-app
            if ($LASTEXITCODE -eq 0) { cargo build --release -p deskkit-cli }
            if ($LASTEXITCODE -eq 0) { cargo build --release -p deskkit-claude-status }
        }
    }

    $release = Join-Path $targetDir "release"
    $packages = Join-Path $targetDir "packages"
    $binaries = @("deskkit-app.exe", "wgt.exe", "deskkit-claude-status.exe")
    foreach ($bin in $binaries) {
        if (-not (Test-Path (Join-Path $release $bin))) { throw "找不到 $release\$bin，請先建置（不要加 -SkipBuild）" }
    }
    $packageDirs = @(Get-ChildItem -Directory $packages -ErrorAction SilentlyContinue |
            Where-Object { (Test-Path (Join-Path $_.FullName "manifest.toml")) -and (Test-Path (Join-Path $_.FullName "widget.cwasm")) })
    # 只發行原始碼裡還有的官方小工具，而且一個都不能少：target\packages 可能留有以前建置的舊套件或
    # 開發用的第三方套件，不可跟著打包
    $officialIds = @(Get-ChildItem -Path (Join-Path $repoRoot "widgets\*\manifest.toml") | ForEach-Object {
            $idLine = Select-String -LiteralPath $_.FullName -Pattern '^\s*id\s*=\s*"([^"]+)"' | Select-Object -First 1
            if (-not $idLine) { throw "$($_.FullName) 找不到 widget id" }
            $idLine.Matches[0].Groups[1].Value
        })
    if ($officialIds.Count -eq 0) { throw "$repoRoot\widgets 內沒有任何官方小工具" }
    $skippedDirs = @($packageDirs | Where-Object { $officialIds -notcontains $_.Name })
    foreach ($dir in $skippedDirs) { Write-Warning "不打包 $($dir.Name)：不是目前的官方小工具" }
    $packageDirs = @($packageDirs | Where-Object { $officialIds -contains $_.Name })
    $missingIds = @($officialIds | Where-Object { @($packageDirs | ForEach-Object { $_.Name }) -notcontains $_ })
    if ($missingIds.Count -gt 0) { throw "$packages 內缺少 $($missingIds -join '、')，請先建置（不要加 -SkipBuild）" }

    # 發行的主程式必須是 Windows（GUI）子系統，並內嵌圖示、版本資訊與應用程式資訊清單（見 crates\deskkit-app\build.rs）
    $appExe = Join-Path $release "deskkit-app.exe"
    $appBytes = [IO.File]::ReadAllBytes($appExe)
    $appSubsystem = [BitConverter]::ToUInt16($appBytes, [BitConverter]::ToInt32($appBytes, 0x3C) + 24 + 68)
    if ($appSubsystem -ne 2) { throw "deskkit-app.exe 的 PE Subsystem 是 $appSubsystem（應為 2 = Windows GUI）" }
    if ((Get-Item $appExe).VersionInfo.FileDescription -ne "DeskKit") { throw "deskkit-app.exe 沒有內嵌版本資訊（rc.exe 是否可用？）" }

    # deskkit-app.exe 是 Windows（GUI）子系統：PowerShell 只有在輸出被管線接走時才會等它結束並設定
    # $LASTEXITCODE，因此這裡一定要接 | Out-Null（或 | Out-Host），不能直接呼叫。
    Invoke-Step "[3/5] 自檢：主程式載入全部套件（--dry-run）..." {
        & (Join-Path $release "deskkit-app.exe") --dry-run --packages-dir $packages | Out-Null
    }

    Write-Host "[4/5] 組裝 $name 並產生官方套件雜湊清單 ..." -ForegroundColor Cyan
    $stage = Join-Path $OutDir $name
    if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
    New-Item -ItemType Directory -Force -Path (Join-Path $stage "packages") | Out-Null
    foreach ($bin in $binaries) { Copy-Item (Join-Path $release $bin) $stage }
    # .cwasm 是原生碼：主程式只載入「本機編譯」或「列在主程式同目錄 bundled-packages.sha256」的 .cwasm。
    # 清單放在 deskkit-app.exe 旁邊（不放在任何套件資料夾內），能替換它的人本來就能替換主程式。
    # 每行同時綁定 widget.cwasm 與 manifest.toml 的雜湊：發行後改動 Manifest（例如偷加權限）即不再受信任。
    $trustLines = New-Object System.Collections.Generic.List[string]
    $trustLines.Add("# DeskKit $Version 隨主程式發行的官方小工具（widget.cwasm SHA-256  manifest.toml SHA-256  widget-id）")
    foreach ($dir in $packageDirs) {
        $manifestPath = Join-Path $dir.FullName "manifest.toml"
        $idLine = Select-String -Path $manifestPath -Pattern '^\s*id\s*=\s*"([^"]+)"' | Select-Object -First 1
        if (-not $idLine) { throw "$manifestPath 找不到 widget id" }
        $widgetId = $idLine.Matches[0].Groups[1].Value
        $dest = Join-Path $stage "packages\$($dir.Name)"
        New-Item -ItemType Directory -Force -Path $dest | Out-Null
        Copy-Item $manifestPath $dest
        Copy-Item (Join-Path $dir.FullName "widget.cwasm") $dest
        $cwasmHash = (Get-FileHash -Algorithm SHA256 (Join-Path $dest "widget.cwasm")).Hash.ToLowerInvariant()
        $manifestHash = (Get-FileHash -Algorithm SHA256 (Join-Path $dest "manifest.toml")).Hash.ToLowerInvariant()
        $trustLines.Add("$cwasmHash  $manifestHash  $widgetId")
    }
    $bundledList = Join-Path $stage "bundled-packages.sha256"
    [IO.File]::WriteAllText($bundledList, (($trustLines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding $false))

    # 只靠官方清單（指定一個不存在的本機信任紀錄）載入組裝好的套件，確認清單正確
    $emptyTrust = Join-Path ([IO.Path]::GetTempPath()) ("deskkit-empty-trust-" + [Guid]::NewGuid().ToString("N") + ".sha256")
    Invoke-Step "[5/5] 自檢：組裝結果只憑官方清單載入全部套件（--dry-run）..." {
        & (Join-Path $stage "deskkit-app.exe") --dry-run --packages-dir (Join-Path $stage "packages") --trust-store $emptyTrust | Out-Null
    }
    if (Test-Path $emptyTrust) { Remove-Item -Force $emptyTrust }
    Copy-Item (Join-Path $repoRoot "scripts\install.ps1") $stage
    Copy-Item (Join-Path $repoRoot "scripts\uninstall.ps1") $stage
    foreach ($doc in @("LICENSE", "CHANGELOG.md", "docs\THIRD_PARTY_ASSETS.md")) {
        $path = Join-Path $repoRoot $doc
        if (Test-Path $path) { Copy-Item $path $stage }
    }
    Set-Content -Path (Join-Path $stage "VERSION") -Value $Version -Encoding ascii

    $zip = Join-Path $OutDir "$name.zip"
    if (Test-Path $zip) { Remove-Item -Force $zip }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
    Set-Content -Path "$zip.sha256" -Value "$hash  $name.zip" -Encoding ascii

    $sizeMb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
    Write-Host "=== 完成：$zip（$sizeMb MB，$($packageDirs.Count) 個小工具套件）===" -ForegroundColor Green
    Write-Host "    SHA-256 $hash"
}
finally {
    Pop-Location
}
