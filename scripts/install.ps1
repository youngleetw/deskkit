# DeskKit 安裝與更新腳本（不需要系統管理員權限，只安裝給目前使用者）。
#
# 線上安裝最新版：
#   irm https://github.com/youngleetw/deskkit/releases/latest/download/install.ps1 | iex
# 從已解壓縮的安裝包安裝：在資料夾內執行
#   powershell -ExecutionPolicy Bypass -File .\install.ps1
# 再執行一次就是更新；小工具設定與版面（%LOCALAPPDATA%\DeskKit）不會被動到。
# -Autostart：登入時自動啟動，寫入 HKCU\Software\Microsoft\Windows\CurrentVersion\Run 的 DeskKit 值
# （與管理中心「登入時自動啟動」開關同一個設定；舊版的「啟動」資料夾捷徑會自動轉換並刪除）。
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
    # DeskKit 只允許一個常駐實例：別處的另一份仍在執行時，新安裝的這份啟動後只會請它開啟管理中心
    $others = @(Get-Process -Name "deskkit-app" -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -and -not ([IO.Path]::GetFullPath($_.Path)).StartsWith($installFull, [StringComparison]::OrdinalIgnoreCase)
        })
    if ($running.Count -gt 0) {
        Write-Step "關閉執行中的 DeskKit"
        # 先請它正常結束（寫入小工具資料、版面與設定），最多等 5 秒；舊版不認得這個要求或逾時才強制結束。
        # 別處另有一份在執行時不送要求（單一實例的要求會送到那一份），直接走強制結束。
        $hasApp = @($running | Where-Object { $_.ProcessName -eq "deskkit-app" }).Count -gt 0
        $quitExe = Join-Path $source "deskkit-app.exe"
        if ($hasApp -and $others.Count -eq 0 -and (Test-Path $quitExe)) {
            try { & $quitExe --quit | Out-Host } catch { Write-Warning "無法請 DeskKit 正常結束：$($_.Exception.Message)" }
            $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
        }
        $left = @($running | Where-Object { -not $_.HasExited })
        if ($left.Count -gt 0) {
            Write-Warning "DeskKit 未在時限內結束，改為強制結束（最近幾秒的小工具資料可能未寫入）。"
            $left | Stop-Process -Force
            $left | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
        }
    }
    foreach ($other in $others) {
        Write-Warning "另一份 DeskKit 正在執行（$($other.Path)）。請先從它的系統匣圖示結束，新安裝的這份才會接手。"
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

    # 登入時自動啟動：只用 HKCU 的 Run 值（管理中心的開關讀寫同一個值）
    $runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
    $startupLink = Join-Path ([Environment]::GetFolderPath("Startup")) "$appName.lnk"
    $hadLegacyLink = Test-Path $startupLink
    if ($Autostart -or $hadLegacyLink) {
        # 不可對既有的 Run 機碼使用 New-Item -Force（會清掉其他程式的開機啟動值）
        if (-not (Test-Path $runKey)) { New-Item -Path $runKey | Out-Null }
        Set-ItemProperty -Path $runKey -Name $appName -Value "`"$appExe`""
        Write-Step "已設定登入時自動啟動"
    }
    if ($hadLegacyLink) {
        # 舊版用「啟動」資料夾捷徑；已轉為 Run 值，刪除捷徑避免啟動兩次
        Remove-Item -Force $startupLink
    }
    $autostartValue = (Get-ItemProperty -Path $runKey -Name $appName -ErrorAction SilentlyContinue)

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
    if (-not $autostartValue) {
        Write-Host "  登入時自動啟動：在管理中心「外觀與螢幕 → 啟動」開啟，或重新執行並加上 -Autostart"
    }

    if (-not $NoLaunch) {
        Write-Step "啟動 DeskKit"
        Start-Process -FilePath $appExe -WorkingDirectory $InstallDir
    }
}
finally {
    Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue
}
