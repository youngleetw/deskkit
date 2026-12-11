# DeskKit 移除腳本。預設保留小工具設定與版面（%LOCALAPPDATA%\DeskKit）；加上 -RemoveUserData 才一併刪除。
param(
    [string]$InstallDir = "",
    [switch]$RemoveUserData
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
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

foreach ($folder in @("Programs", "Startup")) {
    $link = Join-Path ([Environment]::GetFolderPath($folder)) "$appName.lnk"
    if (Test-Path $link) { Remove-Item -Force $link }
}
Remove-Item -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$appName" -Recurse -Force -ErrorAction SilentlyContinue

if ($RemoveUserData) {
    $userData = Join-Path $env:LOCALAPPDATA $appName
    if (Test-Path $userData) { Remove-Item -Recurse -Force $userData }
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
    $kept = Join-Path $env:LOCALAPPDATA $appName
    Write-Host "小工具設定與版面仍保留在 $kept；要一併刪除請加上 -RemoveUserData。"
}
