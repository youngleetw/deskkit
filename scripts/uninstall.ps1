# DeskKit 移除腳本。
# 預設刪除帳號登入資料（%LOCALAPPDATA%\DeskKit\secrets 的行事曆權杖、webview-profile 的 AI 用量登入狀態），
# 保留小工具設定與版面（layout.json、configs 等）；加上 -RemoveUserData 才刪除整個 %LOCALAPPDATA%\DeskKit。
# -UserDataDir 可改用其他資料目錄（測試用；預設為 %LOCALAPPDATA%\DeskKit）。
param(
    [string]$InstallDir = "",
    [switch]$RemoveUserData,
    [string]$UserDataDir = ""
)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$appName = "DeskKit"
if (-not $InstallDir) {
    if ($PSCommandPath -and (Test-Path (Join-Path (Split-Path -Parent $PSCommandPath) "deskkit-app.exe"))) {
        $InstallDir = Split-Path -Parent $PSCommandPath
    }
    else { $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\DeskKit" }
}
$installFull = [IO.Path]::GetFullPath($InstallDir)
# 防呆：只刪除確實是 DeskKit 安裝目錄的資料夾
if ((Test-Path $installFull) -and -not (Test-Path (Join-Path $installFull "deskkit-app.exe"))) {
    throw "$installFull 內沒有 deskkit-app.exe，看起來不是 DeskKit 的安裝目錄，已中止。"
}

$running = @(Get-Process -Name "deskkit-app", "deskkit-login" -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -and ([IO.Path]::GetFullPath($_.Path)).StartsWith($installFull, [StringComparison]::OrdinalIgnoreCase)
    })
if ($running.Count -gt 0) {
    # 先請它正常結束（寫入小工具資料、版面與設定），最多等 5 秒；舊版不認得這個要求或逾時才強制結束。
    # 別處另有一份 DeskKit 在執行時不送要求（單一實例的要求會送到那一份），直接走強制結束。
    $others = @(Get-Process -Name "deskkit-app" -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -and -not ([IO.Path]::GetFullPath($_.Path)).StartsWith($installFull, [StringComparison]::OrdinalIgnoreCase)
        })
    $hasApp = @($running | Where-Object { $_.ProcessName -eq "deskkit-app" }).Count -gt 0
    $quitExe = Join-Path $installFull "deskkit-app.exe"
    if ($hasApp -and $others.Count -eq 0 -and (Test-Path $quitExe)) {
        try { & $quitExe --quit | Out-Host } catch { Write-Warning "無法請 DeskKit 正常結束：$($_.Exception.Message)" }
        $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    }
    $left = @($running | Where-Object { -not $_.HasExited })
    if ($left.Count -gt 0) {
        $left | Stop-Process -Force
        $left | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    }
}

# 開始功能表捷徑，以及舊版用來自動啟動的「啟動」資料夾捷徑
foreach ($folder in @("Programs", "Startup")) {
    $link = Join-Path ([Environment]::GetFolderPath($folder)) "$appName.lnk"
    if (Test-Path $link) { Remove-Item -Force $link }
}
# 登入時自動啟動（HKCU Run 值，由 install.ps1 -Autostart 或管理中心的開關寫入）：
# 指向這份安裝、或指向的執行檔已不存在時移除；指向另一份仍存在的安裝則保留
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$runValue = Get-ItemProperty -Path $runKey -Name $appName -ErrorAction SilentlyContinue
if ($runValue) {
    $command = [string]$runValue.$appName
    $target = $command.Trim()
    if ($target.StartsWith('"')) { $target = $target.Substring(1).Split('"')[0] }
    $pointsHere = $false
    $exists = $false
    try {
        $pointsHere = $target -and ([IO.Path]::GetFullPath($target)).StartsWith($installFull, [StringComparison]::OrdinalIgnoreCase)
        $exists = $target -and (Test-Path -LiteralPath $target)
    }
    catch { $pointsHere = $false; $exists = $false }
    if ($pointsHere -or -not $exists) {
        Remove-ItemProperty -Path $runKey -Name $appName -Force
    }
    else {
        Write-Host "保留登入時自動啟動設定：它指向另一份 DeskKit（$target）。"
    }
}
Remove-Item -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$appName" -Recurse -Force -ErrorAction SilentlyContinue

if (-not $UserDataDir) { $UserDataDir = Join-Path $env:LOCALAPPDATA $appName }
$userData = [IO.Path]::GetFullPath($UserDataDir)
if ($RemoveUserData) {
    if (Test-Path -LiteralPath $userData) { Remove-Item -LiteralPath $userData -Recurse -Force }
}
else {
    # 登入憑證不隨設定保留：移除 DeskKit 後不應留下可用的帳號權杖或瀏覽器登入狀態
    foreach ($sensitive in @("secrets", "webview-profile")) {
        $path = Join-Path $userData $sensitive
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
}

if (Test-Path $installFull) {
    # 這個腳本本身就在安裝目錄內：切到別處，由另一個程序在腳本結束後刪除資料夾
    Set-Location ([IO.Path]::GetTempPath())
    $quoted = $installFull.Replace("'", "''")
    $cleanup = "Start-Sleep -Seconds 2; Remove-Item -LiteralPath '$quoted' -Recurse -Force"
    Start-Process -FilePath "powershell.exe" -ArgumentList "-NoProfile", "-WindowStyle", "Hidden", "-Command", "`"$cleanup`"" -WindowStyle Hidden
}

Write-Host "DeskKit 已移除。" -ForegroundColor Green
if (-not $RemoveUserData) {
    Write-Host "已刪除帳號登入資料（secrets、webview-profile）。"
    Write-Host "小工具設定與版面仍保留在 $userData；要一併刪除請加上 -RemoveUserData。"
}
