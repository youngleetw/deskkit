# DeskKit 移除腳本。
# 預設刪除帳號登入資料（%LOCALAPPDATA%\DeskKit\secrets 的行事曆與 AI 用量權杖、舊版 webview-profile 目錄），
# 以及含連線網址或憑證的小工具設定檔（例如行事曆的 ICS 網址）；其他小工具設定與版面（layout.json 等）保留，
# 加上 -RemoveUserData 才刪除整個 %LOCALAPPDATA%\DeskKit。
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
# 比對時以「安裝目錄\」為前綴：C:\Apps\DeskKit 不會誤認 C:\Apps\DeskKitOld 內的程式
$installPrefix = $installFull.TrimEnd('\') + '\'
# 防呆：只刪除確實是 DeskKit 安裝目錄的資料夾（複製到一半的安裝沒有主程式，但有擁有權標記）
if ((Test-Path $installFull) -and -not (Test-Path (Join-Path $installFull "deskkit-app.exe"))) {
    if (Test-Path -LiteralPath (Join-Path $installFull ".deskkit-install")) {
        Write-Warning "$installFull 內沒有 deskkit-app.exe（可能是複製到一半的安裝），繼續移除。"
    }
    else {
        throw "$installFull 內沒有 deskkit-app.exe，看起來不是 DeskKit 的安裝目錄，已中止。"
    }
}

# 應用程式內更新（FP-24）：換版中的更新程式最多等 30 秒，仍在執行就結束它（只結束 updates\updater-* 與
# updates\recover\ 內的暫存複本），再清掉換版的殘留（已可安裝的更新、換版日誌、資料快照、登入時的復原登錄），
# 避免之後被當成中斷的換版「復原」而蓋掉這次的安裝。
# 換版日誌屬於另一份安裝時什麼都不動；重新安裝的正是換版前的版本（-InstallingVersion 等於日誌的 from）時
# 保留日誌與資料快照，DeskKit 啟動時會把設定與版面還原成換版前的樣子。
$script:foreignSwap = $false
function Stop-DeskKitUpdater {
    param([string]$DataRoot, [string]$InstallDir, [string]$InstallingVersion = "")
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        $mutex = $null
        try { $mutex = [Threading.Mutex]::OpenExisting("Local\DeskKit.Updater") }
        catch [Threading.WaitHandleCannotBeOpenedException] { break }
        catch { }
        if ($mutex) { $mutex.Dispose() }
        Start-Sleep -Milliseconds 250
    }
    $updatesDir = Join-Path $DataRoot "updates"
    $installFull = [IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
    $journalPath = Join-Path $updatesDir "swap-state.txt"
    $journal = @{}
    if (Test-Path -LiteralPath $journalPath -PathType Leaf) {
        foreach ($line in @(Get-Content -LiteralPath $journalPath -Encoding UTF8 -ErrorAction SilentlyContinue)) {
            $pair = ([string]$line).Split('=', 2)
            if ($pair.Count -eq 2) { $journal[$pair[0].Trim()] = $pair[1].Trim() }
        }
        $journalInstall = ""
        if ($journal.ContainsKey("install_dir")) {
            try { $journalInstall = [IO.Path]::GetFullPath($journal["install_dir"]).TrimEnd('\') } catch { $journalInstall = "" }
        }
        # 讀不出安裝目錄的日誌視為這一份的（不留下無法處理的殘留）
        if ($journalInstall -and -not ($journalInstall -ieq $installFull)) {
            Write-Host "換版記錄屬於另一份 DeskKit（$journalInstall），不更動。"
            $script:foreignSwap = $true
            return
        }
    }
    # 更新程式（updates\updater-*）與登入時的復原（updates\recover\）都從 updates 內的複本執行
    $updatesFull = [IO.Path]::GetFullPath($updatesDir).TrimEnd('\')
    $copyPrefixes = @(($updatesFull + '\updater-'), ($updatesFull + '\recover\'))
    $updaters = @(Get-Process -Name "deskkit-app" -ErrorAction SilentlyContinue | Where-Object {
            $exe = $_.Path
            $exe -and @($copyPrefixes | Where-Object { ([IO.Path]::GetFullPath($exe)).StartsWith($_, [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0
        })
    if ($updaters.Count -gt 0) {
        Write-Warning "DeskKit 更新程式仍在執行，改為強制結束。"
        $updaters | Stop-Process -Force
        $updaters | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    }
    $keepSwap = $InstallingVersion -and $journal.ContainsKey("from") -and ($journal["from"] -eq $InstallingVersion)
    $files = @("pending-install.txt", "ready.txt")
    $dirs = @("data-snapshot.tmp")
    if ($keepSwap) {
        Write-Host "重新安裝的是換版前的版本：保留換版記錄，DeskKit 啟動時會還原換版前的設定與版面。"
    }
    else {
        $files += "swap-state.txt"
        $dirs += "data-snapshot"
    }
    foreach ($name in $files) {
        $path = Join-Path $updatesDir $name
        if (Test-Path -LiteralPath $path -PathType Leaf) { Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue }
    }
    foreach ($name in $dirs) {
        $path = Join-Path $updatesDir $name
        if (Test-Path -LiteralPath $path -PathType Container) { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue }
    }
    if (-not $keepSwap) {
        Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\RunOnce" -Name "DeskKitUpdateRecovery" -Force -ErrorAction SilentlyContinue
    }
}
$dataRoot = $UserDataDir
if (-not $dataRoot) { $dataRoot = Join-Path $env:LOCALAPPDATA $appName }
Stop-DeskKitUpdater -DataRoot $dataRoot -InstallDir $installFull

$running = @(Get-Process -Name "deskkit-app" -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -and ([IO.Path]::GetFullPath($_.Path)).StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase)
    })
if ($running.Count -gt 0) {
    # 先請它正常結束（寫入小工具資料、版面與設定），最多等 5 秒；舊版不認得這個要求或逾時才強制結束。
    # 別處另有一份 DeskKit 在執行時不送要求（單一實例的要求會送到那一份），直接走強制結束。
    $others = @(Get-Process -Name "deskkit-app" -ErrorAction SilentlyContinue | Where-Object {
            $_.Path -and -not ([IO.Path]::GetFullPath($_.Path)).StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase)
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

# 「用 Claude Code 的狀態列更新用量」：還原 Claude Code 的設定，要在刪除資料與程式之前。
# 小程式自己讀寫設定檔（只改 statusLine）；結束代碼 0 是完成或不需要，3 是後來被改過而保留，其他是沒有成功。
$statusLineDir = Join-Path $dataRoot "claude-status-line"
if (Test-Path -LiteralPath $statusLineDir) {
    $restored = -1
    $statusExe = Join-Path $installFull "deskkit-claude-status.exe"
    if (Test-Path -LiteralPath $statusExe) {
        try {
            & $statusExe --restore $dataRoot | Out-Null
            $restored = $LASTEXITCODE
        }
        catch { $restored = -1 }
    }
    if ($restored -eq 3) { Write-Host "Claude Code 的狀態列後來被改過，保留目前的內容。" }
    if ($restored -eq 0 -or $restored -eq 3) {
        # 裡面有 Claude Code 設定檔的備份，可能含有金鑰：不留下
        Remove-Item -LiteralPath $statusLineDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    else {
        Write-Warning "Claude Code 的狀態列設定沒有還原（settings.json 可能是唯讀或格式有誤）。原本的狀態列仍會顯示；要清掉 DeskKit 的部分，請修改 settings.json 的 statusLine。"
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
        $pointsHere = $target -and ([IO.Path]::GetFullPath($target)).StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase)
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
# .dkwidget 檔案關聯：只在開啟命令指向這份安裝時移除（另一份 DeskKit 註冊的保留）
$progKey = "HKCU:\Software\Classes\DeskKit.WidgetPackage"
$openCommand = (Get-ItemProperty -Path "$progKey\shell\open\command" -Name "(default)" -ErrorAction SilentlyContinue)."(default)"
if ($openCommand) {
    $target = ([string]$openCommand).Trim()
    if ($target.StartsWith('"')) { $target = $target.Substring(1).Split('"')[0] }
    $pointsHere = $false
    try { $pointsHere = $target -and ([IO.Path]::GetFullPath($target)).StartsWith($installPrefix, [StringComparison]::OrdinalIgnoreCase) }
    catch { $pointsHere = $false }
    if ($pointsHere) {
        Remove-Item -Path $progKey -Recurse -Force -ErrorAction SilentlyContinue
        $extKey = "HKCU:\Software\Classes\.dkwidget"
        $extValue = (Get-ItemProperty -Path $extKey -Name "(default)" -ErrorAction SilentlyContinue)."(default)"
        if ($extValue -eq "DeskKit.WidgetPackage") { Remove-Item -Path $extKey -Recurse -Force -ErrorAction SilentlyContinue }
    }
}
# 小工具通知（FP-34）：通知中心使用的 AppUserModelID 登記，以及 Windows 為它保存的通知設定
Remove-Item -Path "HKCU:\Software\Classes\AppUserModelId\DeskKit.Desktop" -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\DeskKit.Desktop" -Recurse -Force -ErrorAction SilentlyContinue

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
    # 小工具整併前的備份（backups\before-widget-merge-*）是同一批資料的副本：登入憑證一樣刪除，設定檔一樣檢查。
    # 整併期間又改動過的檔案另存在 superseded\<雜湊>\ 之下，結構相同
    $backupRoots = @()
    $backupsDir = Join-Path $userData "backups"
    if (Test-Path -LiteralPath $backupsDir) {
        foreach ($backup in @(Get-ChildItem -LiteralPath $backupsDir -Directory -Force -ErrorAction SilentlyContinue |
                    Where-Object { $_.Name -like "before-widget-merge-*" })) {
            $backupRoots += $backup.FullName
            $kept = Join-Path $backup.FullName "superseded"
            if (Test-Path -LiteralPath $kept) {
                $backupRoots += @(Get-ChildItem -LiteralPath $kept -Directory -Force -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
            }
        }
    }
    foreach ($root in $backupRoots) {
        $path = Join-Path $root "secrets"
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    # 含連線網址或憑證的小工具設定檔（例如行事曆的私人 ICS 網址、OAuth 用戶端密鑰）也一併刪除，
    # 連同備份與暫存檔；其他小工具設定與版面保留
    # 應用程式內更新的資料快照（updates\data-snapshot\configs）是同一批設定檔的副本，一併檢查
    $script:removedConfigs = 0
    $secretKey = '(?m)^\s*"?(ics_url|[a-z_]*client_secret|[a-z_]*client_id|[a-z_]*token|[a-z_]*api_key|[a-z_]*password)"?\s*=\s*"[^"]+"'
    $configDirs = @((Join-Path $userData "configs"), (Join-Path $userData "updates\data-snapshot\configs"))
    $configDirs += @($backupRoots | ForEach-Object { Join-Path $_ "configs" })
    foreach ($configsDir in $configDirs) {
        if (-not (Test-Path -LiteralPath $configsDir)) { continue }
        # 設定檔與它所有的副本（*.bak、*.tmp、*.corrupt-*、還原舊版時另存的 *.<換版編號>.pre-rollback、
        # 還原暫存檔 *.restore-tmp）：.toml 之後接任何後綴都算（名稱定義於 apply_update\names.rs，有測試比對）
        Get-ChildItem -LiteralPath $configsDir -File -Recurse | Where-Object { $_.Name -match '\.toml(\..*)?$' } | ForEach-Object {
            $text = Get-Content -LiteralPath $_.FullName -Raw -Encoding UTF8 -ErrorAction SilentlyContinue
            if ($text -and $text -match $secretKey) {
                Remove-Item -LiteralPath $_.FullName -Force
                $script:removedConfigs++
            }
        }
    }
    # 應用程式內更新的快取（下載解開的新版 updates\v*、更新程式與復原的暫存複本 updates\updater-*、
    # updates\recover）不是使用者資料；
    # 另一份 DeskKit 的換版還沒復原時保留更新程式複本（它的登入時復原要從那裡執行）
    $updatesData = Join-Path $userData "updates"
    if (Test-Path -LiteralPath $updatesData) {
        Get-ChildItem -LiteralPath $updatesData -Directory -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -like "v*" -or (($_.Name -like "updater-*" -or $_.Name -eq "recover") -and -not $script:foreignSwap) } |
            ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue }
    }
}

# 只刪 DeskKit 自己的資料夾：有擁有權標記，或標記出現之前的安裝（deskkit-app.exe + VERSION）
function Test-DeskKitFolder {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { return $false }
    if (Test-Path -LiteralPath (Join-Path $Path ".deskkit-install")) { return $true }
    return (Test-Path -LiteralPath (Join-Path $Path "deskkit-app.exe")) -and (Test-Path -LiteralPath (Join-Path $Path "VERSION"))
}

# 應用程式內更新留下的上一版備份（<安裝目錄>.previous）與失敗的新版（<安裝目錄>.failed-*）
$installParent = Split-Path -Parent $installFull
$installLeaf = Split-Path -Leaf $installFull
$leftovers = @("$installFull.previous")
if ($installParent -and (Test-Path -LiteralPath $installParent)) {
    $leftovers += @(Get-ChildItem -LiteralPath $installParent -Directory -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -like "$installLeaf.failed-*" } | ForEach-Object { $_.FullName })
}
foreach ($dir in $leftovers) {
    if (Test-DeskKitFolder $dir) {
        Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    }
    elseif (Test-Path -LiteralPath $dir) {
        Write-Warning "保留 $dir：它不是 DeskKit 的資料夾。"
    }
}

if ((Test-Path -LiteralPath $installFull) -and -not (Test-DeskKitFolder $installFull)) {
    Write-Warning "保留 $installFull：它不是 DeskKit 的安裝資料夾（找不到擁有權標記）。"
}
elseif (Test-Path -LiteralPath $installFull) {
    # 這個腳本本身就在安裝目錄內：切到別處，由另一個程序在腳本結束後刪除資料夾
    Set-Location ([IO.Path]::GetTempPath())
    $quoted = $installFull.Replace("'", "''")
    $cleanup = "Start-Sleep -Seconds 2; Remove-Item -LiteralPath '$quoted' -Recurse -Force"
    Start-Process -FilePath "powershell.exe" -ArgumentList "-NoProfile", "-WindowStyle", "Hidden", "-Command", "`"$cleanup`"" -WindowStyle Hidden
}

Write-Host "DeskKit 已移除。" -ForegroundColor Green
if (-not $RemoveUserData) {
    Write-Host "已刪除帳號登入資料（secrets、webview-profile）與 $($script:removedConfigs) 個含連線網址或憑證的小工具設定檔。"
    Write-Host "小工具設定與版面仍保留在 $userData；要一併刪除請加上 -RemoveUserData。"
}
