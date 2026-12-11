# DeskKit 安裝與更新腳本（不需要系統管理員權限，只安裝給目前使用者）。
#
# 線上安裝最新版：
#   irm https://github.com/youngleetw/deskkit/releases/latest/download/install.ps1 | iex
# 從已解壓縮的安裝包安裝：在資料夾內執行
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
# 再執行一次就是更新；小工具設定與版面（%LOCALAPPDATA%\DeskKit）不會被動到。
param(
    [string]$Version = "latest",
    [string]$InstallDir = "",
    [string]$Repo = "youngleetw/deskkit",
    [string]$ZipPath = "",
    [switch]$Autostart,
    [switch]$NoLaunch
)
Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\DeskKit" }
$appName = "DeskKit"

function Write-Step { param([string]$Text) Write-Host "==> $Text" -ForegroundColor Cyan }

# 需求：Windows 11 22H2（組建 22621）以上、x64
$build = [Environment]::OSVersion.Version.Build
if ($build -lt 22621) { throw "DeskKit 需要 Windows 11 22H2 以上（目前組建 $build）。" }
if ($env:PROCESSOR_ARCHITECTURE -ne "AMD64") { throw "目前只提供 x64 版本（此電腦為 $($env:PROCESSOR_ARCHITECTURE)）。" }

$temp = Join-Path ([IO.Path]::GetTempPath()) ("deskkit-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $temp | Out-Null
try {
    # 1. 決定來源：腳本旁的安裝包 > 指定的 zip > 從 GitHub Releases 下載
    $source = $null
    $scriptDir = $null
    if ($PSCommandPath) { $scriptDir = Split-Path -Parent $PSCommandPath }
    # 已安裝的那一份 install.ps1 不能把自己當來源：那種情況改為下載最新版（等於更新）
    $isInstalledCopy = $scriptDir -and ([IO.Path]::GetFullPath($scriptDir).TrimEnd("\") -ieq [IO.Path]::GetFullPath($InstallDir).TrimEnd("\"))
    if (-not $ZipPath -and $scriptDir -and -not $isInstalledCopy -and (Test-Path (Join-Path $scriptDir "deskkit-app.exe"))) {
        $source = $scriptDir
        Write-Step "使用此資料夾內的安裝包"
    }
    else {
        if (-not $ZipPath) {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            $headers = @{ "User-Agent" = "deskkit-installer"; "Accept" = "application/vnd.github+json" }
            if ($env:GITHUB_TOKEN) { $headers["Authorization"] = "Bearer $($env:GITHUB_TOKEN)" }
            if ($Version -eq "latest") { $api = "https://api.github.com/repos/$Repo/releases/latest" }
            else { $api = "https://api.github.com/repos/$Repo/releases/tags/v$($Version.TrimStart('v'))" }
            Write-Step "查詢版本資訊（$Repo，$Version）"
            $release = Invoke-RestMethod -Uri $api -Headers $headers
            $zipAsset = $release.assets | Where-Object { $_.name -like "DeskKit-*-windows-x64.zip" } | Select-Object -First 1
            $shaAsset = $release.assets | Where-Object { $_.name -like "DeskKit-*-windows-x64.zip.sha256" } | Select-Object -First 1
            if (-not $zipAsset) { throw "版本 $($release.tag_name) 沒有 Windows x64 安裝包。" }
            if (-not $shaAsset) { throw "版本 $($release.tag_name) 缺少 SHA-256 校驗檔，為了安全不繼續安裝。" }

            $ZipPath = Join-Path $temp $zipAsset.name
            $zipSizeMb = [math]::Round($zipAsset.size / 1MB, 1)
            Write-Step "下載 $($zipAsset.name)（$zipSizeMb MB）"
            $download = @{ "User-Agent" = "deskkit-installer"; "Accept" = "application/octet-stream" }
            if ($env:GITHUB_TOKEN) { $download["Authorization"] = "Bearer $($env:GITHUB_TOKEN)" }
            Invoke-WebRequest -Uri $zipAsset.url -Headers $download -OutFile $ZipPath -UseBasicParsing
            $shaFile = Join-Path $temp $shaAsset.name
            Invoke-WebRequest -Uri $shaAsset.url -Headers $download -OutFile $shaFile -UseBasicParsing

            Write-Step "驗證 SHA-256"
            $expected = ((Get-Content $shaFile -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
            $actual = (Get-FileHash -Algorithm SHA256 $ZipPath).Hash.ToLowerInvariant()
            if ($expected -ne $actual) { throw "下載的檔案與校驗碼不符（預期 $expected，實際 $actual），已中止。" }
        }
        elseif (-not (Test-Path $ZipPath)) { throw "找不到 $ZipPath" }

        Write-Step "解壓縮"
        $extract = Join-Path $temp "extract"
        Expand-Archive -Path $ZipPath -DestinationPath $extract -Force
        $exe = Get-ChildItem -Path $extract -Recurse -Filter "deskkit-app.exe" | Select-Object -First 1
        if (-not $exe) { throw "安裝包內找不到 deskkit-app.exe。" }
        $source = $exe.DirectoryName
    }

    $newVersion = "unknown"
    $versionFile = Join-Path $source "VERSION"
    if (Test-Path $versionFile) { $newVersion = (Get-Content $versionFile -Raw).Trim() }

    # 2. 關閉正在執行的舊版（只關閉安裝目錄內的那一份）
    $installFull = [IO.Path]::GetFullPath($InstallDir)
    $running = @(Get-Process -Name "deskkit-app", "deskkit-login" -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -and ([IO.Path]::GetFullPath($_.Path)).StartsWith($installFull, [StringComparison]::OrdinalIgnoreCase)
        })
    if ($running.Count -gt 0) {
        Write-Step "關閉執行中的 DeskKit"
        $running | Stop-Process -Force
        $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    }

    # 3. 複製檔案（內建小工具套件整個換新，避免舊版殘留）
    Write-Step "安裝 DeskKit $newVersion 到 $InstallDir"
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $bundled = Join-Path $InstallDir "packages"
    if (Test-Path $bundled) { Remove-Item -Recurse -Force $bundled }
    Copy-Item -Path (Join-Path $source "*") -Destination $InstallDir -Recurse -Force
    $appExe = Join-Path $InstallDir "deskkit-app.exe"

    # 4. 捷徑與「已安裝的應用程式」項目
    $shell = New-Object -ComObject WScript.Shell
    $startMenu = Join-Path ([Environment]::GetFolderPath("Programs")) "$appName.lnk"
    $link = $shell.CreateShortcut($startMenu)
    $link.TargetPath = $appExe
    $link.WorkingDirectory = $InstallDir
    $link.Description = "DeskKit 桌面小工具"
    $link.Save()

    $startupLink = Join-Path ([Environment]::GetFolderPath("Startup")) "$appName.lnk"
    if ($Autostart) {
        $link = $shell.CreateShortcut($startupLink)
        $link.TargetPath = $appExe
        $link.WorkingDirectory = $InstallDir
        $link.Save()
        Write-Step "已設定登入時自動啟動"
    }

    $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$appName"
    New-Item -Path $uninstallKey -Force | Out-Null
    $uninstallScript = Join-Path $InstallDir "uninstall.ps1"
    $uninstallCmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScript`""
    Set-ItemProperty -Path $uninstallKey -Name "DisplayName" -Value $appName
    Set-ItemProperty -Path $uninstallKey -Name "DisplayVersion" -Value $newVersion
    Set-ItemProperty -Path $uninstallKey -Name "Publisher" -Value "DeskKit contributors"
    Set-ItemProperty -Path $uninstallKey -Name "InstallLocation" -Value $InstallDir
    Set-ItemProperty -Path $uninstallKey -Name "DisplayIcon" -Value $appExe
    Set-ItemProperty -Path $uninstallKey -Name "UninstallString" -Value $uninstallCmd
    Set-ItemProperty -Path $uninstallKey -Name "NoModify" -Value 1 -Type DWord
    Set-ItemProperty -Path $uninstallKey -Name "NoRepair" -Value 1 -Type DWord

    Write-Host ""
    Write-Host "DeskKit $newVersion 安裝完成。" -ForegroundColor Green
    Write-Host "  位置：$InstallDir"
    Write-Host "  啟動：開始功能表 →「DeskKit」；系統匣圖示可開啟管理中心"
    Write-Host "  更新：再執行一次這個安裝腳本"
    Write-Host "  移除：設定 → 應用程式 → DeskKit，或執行 $uninstallScript"
    if (-not $Autostart -and -not (Test-Path $startupLink)) {
        Write-Host "  登入時自動啟動：重新執行並加上 -Autostart"
    }

    if (-not $NoLaunch) {
        Write-Step "啟動 DeskKit"
        Start-Process -FilePath $appExe -WorkingDirectory $InstallDir
    }
}
finally {
    Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
}
