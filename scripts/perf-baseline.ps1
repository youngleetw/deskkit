# DeskKit 效能基線（FP-10）：以真正的常駐主迴圈量測閒置、隱藏與管理中心三種情境
#
# 用法：
#   .\scripts\perf-baseline.ps1                                  # 建置 release、每個情境跑 5 次取中位數
#   .\scripts\perf-baseline.ps1 -Exe a.exe -Git <sha>            # 量測指定的執行檔（不建置；-Git 記錄它的提交）
#   .\scripts\perf-baseline.ps1 -Exe new.exe -Git <sha> -BaselineExe old.exe -BaselineGit <sha>
#                                                                # 同一個工作階段交錯 A/B（舊、新、舊、新…），
#                                                                # 新版任何指標比舊版退步超過 15% 即失敗
#   .\scripts\perf-baseline.ps1 -Compare docs\perf\baseline-v1.json   # 與存檔的基線比（不同工作階段，僅供參考）
#   .\scripts\perf-baseline.ps1 -UpdateDoc                       # 把結果（含改動前與 SLA 欄）寫入 docs\PERF_BASELINE.md
#   .\scripts\perf-baseline.ps1 -Reuse -OutDir <上次的 OutDir> -BaselineExe x -UpdateDoc
#                                                                # 不重跑，從上次的 summary.json 重新比較並產生表格
#
# 每次執行都使用獨立的 %LOCALAPPDATA%（暫存資料夾），不讀寫使用者真正的佈局與設定；
# 第一次執行（首次啟動引導）只用來建立初始狀態，不列入統計。
param(
    [string]$Exe = "",
    [string]$Git = "",
    [string]$BaselineExe = "",
    [string]$BaselineGit = "",
    [int]$Runs = 5,
    [int]$Seconds = 60,
    [string[]]$Scenarios = @("idle", "hidden", "manager"),
    [string]$PackagesDir = "",
    [string]$OutDir = "",
    [string]$Compare = "",
    [double]$Tolerance = 0.15,
    [switch]$UpdateDoc,
    [string]$Label = "",
    [string]$BaselineLabel = "",
    [switch]$Reuse
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
# 與 cargo 一致：設了 CARGO_TARGET_DIR（例如多個 worktree 共用）時使用該目錄
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot "target" }
if (-not $OutDir) { $OutDir = Join-Path $RepoRoot "target\perf" }
if (-not $PackagesDir) { $PackagesDir = Join-Path $TargetDir "packages" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$HeadSha = "unknown"
try { $HeadSha = (git -C $RepoRoot rev-parse --short HEAD).Trim() } catch { $HeadSha = "unknown" }

if (-not $Exe -and -not $Reuse) {
    Write-Host "[perf] 建置 release（cargo build --release -j 2 -p deskkit-app）..." -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        cargo build --release -j 2 -p deskkit-app
        if ($LASTEXITCODE -ne 0) { throw "release 建置失敗" }
    } finally { Pop-Location }
    $Exe = Join-Path $TargetDir "release\deskkit-app.exe"
    $dirty = (git -C $RepoRoot status --porcelain)
    if (-not $Git) { $Git = if ($dirty) { "$HeadSha+dirty" } else { $HeadSha } }
}
if (-not $Reuse) {
    if (-not (Test-Path $Exe)) { throw "找不到執行檔：$Exe" }
    $Exe = (Resolve-Path $Exe).Path
}
# 指定執行檔卻沒說是哪個提交：不假裝是目前的 HEAD
if (-not $Git) { $Git = "unknown(-Exe)" }
if (-not $Label) { $Label = $Git }
if ($BaselineExe -and -not $Reuse) {
    if (-not (Test-Path $BaselineExe)) { throw "找不到基線執行檔：$BaselineExe" }
    $BaselineExe = (Resolve-Path $BaselineExe).Path
    if (-not $BaselineGit) { $BaselineGit = "unknown(-BaselineExe)" }
    if (-not $BaselineLabel) { $BaselineLabel = $BaselineGit }
}

# 每個指標：名稱與取值方式（全部都是越小越好）
$Metrics = [ordered]@{
    "wakeups_per_min.ui_total"   = { param($r) $r.wakeups_per_min.ui_total }
    "wakeups_per_min.ui_timeout" = { param($r) $r.wakeups_per_min.ui_timeout }
    "wakeups_per_min.ui_vsync"   = { param($r) if ($null -ne $r.wakeups_per_min.PSObject.Properties["ui_vsync"]) { $r.wakeups_per_min.ui_vsync } else { $null } }
    "wakeups_per_min.manager_tick" = { param($r) if ($null -ne $r.wakeups_per_min.by_reason.PSObject.Properties["manager_tick"]) { $r.wakeups_per_min.by_reason.manager_tick } else { $null } }
    "frames_per_min"             = { param($r) [math]::Round($r.frame_us.samples * 60 / [math]::Max($r.seconds, 0.001), 1) }
    "cpu_ms_per_min"             = { param($r) $r.cpu_ms_per_min }
    "cycles_per_min_m"           = { param($r) [math]::Round($r.cycles / 1e6 * 60 / [math]::Max($r.seconds, 0.001), 2) }
    "private_mib_end"            = { param($r) [math]::Round($r.private_bytes.end / 1MB, 2) }
    "private_mib_growth"         = { param($r) [math]::Round(($r.private_bytes.end - $r.private_bytes.start) / 1MB, 3) }
    "frame_us.wasm_p95"          = { param($r) $r.frame_us.wasm_p95 }
    "frame_us.draw_p95"          = { param($r) $r.frame_us.draw_p95 }
    "cold_start_ms"              = { param($r) $r.cold_start_ms }
    "io.file_writes"             = { param($r) $r.io.file_writes }
    "io.icon_queries"            = { param($r) $r.io.icon_queries }
    "io.icon_raw_win_events"     = { param($r) if ($null -ne $r.io.PSObject.Properties["icon_raw_win_events"]) { $r.io.icon_raw_win_events } else { $null } }
    "objects.threads"            = { param($r) $r.objects.threads }
    "context_switches_per_sec"   = { param($r) if ($null -ne $r.PSObject.Properties["context_switches_per_sec"]) { $r.context_switches_per_sec } else { $null } }
}

# SLA（docs\PERF_BASELINE.md 的目標）：情境 → 指標 → 上限；"<" 開頭表示嚴格小於
$Sla = @{
    "idle"    = [ordered]@{ "wakeups_per_min.ui_total" = "<= 65"; "private_mib_growth" = "<= 0.5" }
    "hidden"  = [ordered]@{ "wakeups_per_min.ui_total" = "<= 2"; "wakeups_per_min.ui_vsync" = "<= 2"; "cpu_ms_per_min" = "<= 15";
        "context_switches_per_sec" = "< 2"; "private_mib_growth" = "<= 0.5" }
    "manager" = [ordered]@{ "private_mib_growth" = "<= 0.5" }
    "hidden-write" = [ordered]@{ "wakeups_per_min.ui_total" = "<= 2"; "wakeups_per_min.ui_vsync" = "<= 2"; "cpu_ms_per_min" = "<= 15" }
}

# 退步判斷：低於這些絕對值的差異視為雜訊（例如每分鐘多醒 1 次、多寫 1 個檔）
$Floors = @{ "wakeups_per_min.ui_total" = 3; "wakeups_per_min.ui_timeout" = 3; "wakeups_per_min.ui_vsync" = 30; "wakeups_per_min.manager_tick" = 30;
    "frames_per_min" = 30; "cpu_ms_per_min" = 15; "cycles_per_min_m" = 50; "private_mib_end" = 1; "private_mib_growth" = 0.5;
    "frame_us.wasm_p95" = 200; "frame_us.draw_p95" = 500; "cold_start_ms" = 50; "io.file_writes" = 2; "io.icon_queries" = 1;
    "io.icon_raw_win_events" = 30; "objects.threads" = 2; "context_switches_per_sec" = 2 }

function Get-Median([double[]]$values) {
    $sorted = @($values | Sort-Object)
    $n = $sorted.Count
    if ($n -eq 0) { return $null }
    if ($n % 2 -eq 1) { return $sorted[[int][math]::Floor($n / 2)] }
    return ($sorted[$n / 2 - 1] + $sorted[$n / 2]) / 2
}

# ConvertFrom-Json 的物件轉成依原順序的字典（-Reuse 讀回的摘要與本次產生的摘要用同一套程式處理）
function ConvertTo-Ordered($value) {
    if ($value -is [System.Management.Automation.PSCustomObject]) {
        $out = [ordered]@{}
        foreach ($prop in $value.PSObject.Properties) { $out[$prop.Name] = ConvertTo-Ordered $prop.Value }
        return $out
    }
    return $value
}

function Test-Sla([string]$rule, [double]$value) {
    if ($rule -match '^\s*<=\s*([\d.]+)') { return $value -le [double]$Matches[1] }
    if ($rule -match '^\s*<\s*([\d.]+)') { return $value -lt [double]$Matches[1] }
    return $true
}

function New-Subject([string]$Name, [string]$Path, [string]$Sha, [string]$Lbl) {
    # 每個執行檔各自一個獨立資料夾：沿用本機的 .cwasm 信任紀錄（開發機上 target\packages 由 build-widgets-aot.ps1 登記）
    $sandbox = Join-Path ([System.IO.Path]::GetTempPath()) ("deskkit-perf-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path (Join-Path $sandbox "DeskKit") | Out-Null
    $trust = Join-Path (Join-Path $env:LOCALAPPDATA "DeskKit") "trusted-packages.sha256"
    if (Test-Path $trust) { Copy-Item $trust (Join-Path $sandbox "DeskKit\trusted-packages.sha256") }
    $dir = Join-Path $OutDir $Name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    return [pscustomobject]@{
        Name = $Name; Exe = $Path; Git = $Sha; Label = $Lbl; Sandbox = $sandbox; Dir = $dir
        Sha256 = (Get-FileHash -Algorithm SHA256 $Path).Hash.Substring(0, 16).ToLowerInvariant()
        Reports = @{}
    }
}

function Invoke-PerfRun {
    param($Subject, [string]$Scenario, [int]$RunSeconds, [string]$Report, [switch]$SampleSwitches)
    $savedLad = $env:LOCALAPPDATA
    $env:LOCALAPPDATA = $Subject.Sandbox
    $env:DESKKIT_PERF_GIT = $Subject.Git
    try {
        $argList = @("--perf-report", "`"$Report`"", "--perf-scenario", $Scenario,
            "--seconds", "$RunSeconds", "--packages-dir", "`"$PackagesDir`"")
        $proc = Start-Process -FilePath $Subject.Exe -ArgumentList $argList -PassThru -WindowStyle Hidden
    } finally {
        $env:LOCALAPPDATA = $savedLad
    }
    $switchesPerSec = $null
    if ($SampleSwitches) {
        # 暖機 5 秒後開始取樣；每 5 秒一筆，涵蓋量測期間
        Start-Sleep -Seconds 6
        $samples = [math]::Max(1, [math]::Floor(($RunSeconds - 2) / 5))
        $process = [System.IO.Path]::GetFileNameWithoutExtension($Subject.Exe)
        try {
            $pidFilter = $proc.Id
            $data = Get-Counter -Counter "\Thread($process*)\Context Switches/sec", "\Thread($process*)\ID Process" `
                -SampleInterval 5 -MaxSamples $samples -ErrorAction SilentlyContinue
            $totals = foreach ($set in $data) {
                $byInstance = @{}
                # 執行緒來來去去：結束的執行緒樣本無效（Status ≠ 0），略過
                foreach ($s in ($set.CounterSamples | Where-Object { $_.Status -eq 0 })) {
                    $inst = $s.InstanceName
                    if (-not $byInstance.ContainsKey($inst)) { $byInstance[$inst] = @{} }
                    if ($s.Path -like "*id process") { $byInstance[$inst].pid = $s.CookedValue }
                    else { $byInstance[$inst].cs = $s.CookedValue }
                }
                $sum = 0.0
                foreach ($v in $byInstance.Values) {
                    if ($v.ContainsKey("pid") -and $v.pid -eq $pidFilter -and $v.ContainsKey("cs")) { $sum += $v.cs }
                }
                $sum
            }
            if (@($totals).Count -gt 0) {
                $switchesPerSec = [math]::Round(((@($totals) | Measure-Object -Average).Average), 2)
            }
        } catch {
            Write-Warning "無法取樣執行緒內容切換：$($_.Exception.Message)"
        }
    }
    if (-not $proc.WaitForExit(($RunSeconds + 60) * 1000)) {
        Stop-Process -Id $proc.Id -Force
        throw "量測逾時：$Scenario"
    }
    if (-not (Test-Path $Report)) { throw "沒有產生報告：$Report（結束碼 $($proc.ExitCode)）" }
    $json = Get-Content -Raw -Encoding UTF8 $Report | ConvertFrom-Json
    if ($null -ne $switchesPerSec) {
        $json | Add-Member -NotePropertyName context_switches_per_sec -NotePropertyValue $switchesPerSec -Force
        $json | ConvertTo-Json -Depth 8 | Set-Content -Encoding UTF8 $Report
    }
    return $json
}

function New-Summary($Subject) {
    $summary = [ordered]@{
        schema   = 1
        label    = $Subject.Label
        git      = $Subject.Git
        exe      = $Subject.Exe
        exe_sha256_16 = $Subject.Sha256
        runs     = $Runs
        seconds  = $Seconds
        measured = (Get-Date).ToString("yyyy-MM-dd HH:mm")
        interleaved_with = $null
        machine  = [ordered]@{ cpu = $env:PROCESSOR_IDENTIFIER; os_build = $null; monitors = $null; widgets = $null }
        scenarios = [ordered]@{}
    }
    foreach ($scenario in $Scenarios) {
        $reports = @($Subject.Reports[$scenario])
        $summary.machine.os_build = $reports[0].os_build
        $summary.machine.monitors = $reports[0].monitors
        $summary.machine.widgets = $reports[0].widgets
        $stats = [ordered]@{}
        foreach ($name in $Metrics.Keys) {
            $values = @($reports | ForEach-Object { & $Metrics[$name] $_ } | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
            if ($values.Count -eq 0) { continue }
            $stats[$name] = [ordered]@{
                median = Get-Median $values
                min    = ($values | Measure-Object -Minimum).Minimum
                max    = ($values | Measure-Object -Maximum).Maximum
            }
        }
        $summary.scenarios[$scenario] = $stats
    }
    return $summary
}

# 取得某個摘要（存檔的 JSON 物件或本次的 ordered 字典）中的指標統計
function Get-Stat($summary, [string]$scenario, [string]$name) {
    if ($null -eq $summary) { return $null }
    if ($summary -is [System.Collections.IDictionary]) {
        if (-not $summary.scenarios.Contains($scenario)) { return $null }
        $sc = $summary.scenarios[$scenario]
        if (-not $sc.Contains($name)) { return $null }
        return $sc[$name]
    }
    $scProp = $summary.scenarios.PSObject.Properties[$scenario]
    if ($null -eq $scProp) { return $null }
    $mProp = $scProp.Value.PSObject.Properties[$name]
    if ($null -eq $mProp) { return $null }
    return $mProp.Value
}

function Format-Stat($s) {
    if ($null -eq $s) { return "—" }
    $f = { param($x) ([math]::Round([double]$x, 2)).ToString([System.Globalization.CultureInfo]::InvariantCulture) }
    return "{0} ({1} – {2})" -f (& $f $s.median), (& $f $s.min), (& $f $s.max)
}

# 與 docs\PERF_BASELINE.md 相同格式的表格：改動前、改動後、SLA、結果
function Format-Tables($before, $after) {
    $out = @()
    foreach ($scenario in $after.scenarios.Keys) {
        $out += "### $scenario"
        $out += ""
        $out += "| 指標 | 改動前 中位數（最小–最大） | 改動後 中位數（最小–最大） | SLA | 結果 |"
        $out += "| :--- | ---: | ---: | :---: | :---: |"
        foreach ($name in $after.scenarios[$scenario].Keys) {
            $a = $after.scenarios[$scenario][$name]
            $rule = if ($Sla.ContainsKey($scenario) -and $Sla[$scenario].Contains($name)) { $Sla[$scenario][$name] } else { $null }
            $verdict = if ($null -eq $rule) { "—" } elseif (Test-Sla $rule ([double]$a.median)) { "通過" } else { "**未達**" }
            $ruleText = if ($null -eq $rule) { "—" } else { $rule }
            $out += "| ``$name`` | $(Format-Stat (Get-Stat $before $scenario $name)) | $(Format-Stat $a) | $ruleText | $verdict |"
        }
        $out += ""
    }
    return $out
}

if ($Reuse) {
    # 不重跑：讀回上次寫出的摘要（排序與鍵名維持原樣）
    $summaries = @{}
    foreach ($name in @("baseline", "candidate")) {
        $path = Join-Path (Join-Path $OutDir $name) "summary.json"
        if (Test-Path $path) { $summaries[$name] = ConvertTo-Ordered (Get-Content -Raw -Encoding UTF8 $path | ConvertFrom-Json) }
    }
    if (-not $summaries.ContainsKey("candidate")) { throw "找不到 $OutDir\candidate\summary.json" }
    if (-not $summaries.ContainsKey("baseline")) { $BaselineExe = "" }
    else {
        $BaselineExe = $summaries["baseline"].exe
        $BaselineGit = $summaries["baseline"].git
    }
    $candidate = [pscustomobject]@{ Sha256 = $summaries["candidate"].exe_sha256_16 }
} else {
    $subjects = @()
    if ($BaselineExe) { $subjects += New-Subject "baseline" $BaselineExe $BaselineGit $BaselineLabel }
    $subjects += New-Subject "candidate" $Exe $Git $Label
    $candidate = $subjects[-1]

    foreach ($subject in $subjects) {
        Write-Host "[perf] $($subject.Name)（$($subject.Git)）首次啟動引導（不列入統計）..." -ForegroundColor Cyan
        $null = Invoke-PerfRun -Subject $subject -Scenario "idle" -RunSeconds 1 -Report (Join-Path $subject.Dir "prime.json")
    }

    # 交錯執行：同一個情境的第 i 次依序跑基線與候選版（舊、新、舊、新…），兩者受到相同的環境變化
    foreach ($scenario in $Scenarios) {
        foreach ($subject in $subjects) { $subject.Reports[$scenario] = @() }
        for ($i = 1; $i -le $Runs; $i++) {
            foreach ($subject in $subjects) {
                Write-Host "[perf] $scenario 第 $i/$Runs 次：$($subject.Name)（$Seconds 秒 + 暖機 5 秒）..." -ForegroundColor Cyan
                $report = Join-Path $subject.Dir ("{0}-{1}.json" -f $scenario, $i)
                $subject.Reports[$scenario] += Invoke-PerfRun -Subject $subject -Scenario $scenario -RunSeconds $Seconds -Report $report -SampleSwitches
            }
        }
    }

    $summaries = @{}
    foreach ($subject in $subjects) {
        $s = New-Summary $subject
        if ($subjects.Count -gt 1) { $s.interleaved_with = @($subjects | Where-Object { $_ -ne $subject } | ForEach-Object { $_.Git }) }
        $path = Join-Path $subject.Dir "summary.json"
        $s | ConvertTo-Json -Depth 8 | Set-Content -Encoding UTF8 $path
        Write-Host "[perf] 已寫出 $path" -ForegroundColor Green
        $summaries[$subject.Name] = $s
        Remove-Item -Recurse -Force $subject.Sandbox -ErrorAction SilentlyContinue
    }
}
$after = $summaries["candidate"]

# 比較對象：同一工作階段的基線執行檔優先；否則用存檔的基線（不同工作階段，環境差異可能很大）
$before = $null
$beforeDesc = ""
if ($BaselineExe) {
    $before = $summaries["baseline"]
    $beforeDesc = "同一工作階段交錯量測的 ``$BaselineGit``"
} elseif ($Compare) {
    $before = Get-Content -Raw -Encoding UTF8 $Compare | ConvertFrom-Json
    $beforeDesc = "存檔的基線 ``$Compare``（$($before.git)，$($before.measured)；不同工作階段）"
}

$tables = Format-Tables $before $after
$tables | ForEach-Object { Write-Host $_ }

$failed = $false
if ($null -ne $before) {
    foreach ($scenario in $after.scenarios.Keys) {
        foreach ($name in $after.scenarios[$scenario].Keys) {
            $b = Get-Stat $before $scenario $name
            if ($null -eq $b) { continue }
            $old = [double]$b.median
            $new = [double]$after.scenarios[$scenario][$name].median
            $floor = if ($Floors.ContainsKey($name)) { $Floors[$name] } else { 0 }
            # 以絕對值計算容許幅度（記憶體增長等指標可能是負值）
            if ($new -gt $old + [math]::Abs($old) * $Tolerance -and ($new - $old) -gt $floor) {
                Write-Host ("[退步] {0} {1}: {2} → {3}" -f $scenario, $name, $old, $new) -ForegroundColor Red
                $failed = $true
            }
        }
    }
    if (-not $failed) { Write-Host "[perf] 與 $beforeDesc 相比沒有超過 $([int]($Tolerance * 100))% 的退步" -ForegroundColor Green }
}

if ($UpdateDoc) {
    $doc = Join-Path $RepoRoot "docs\PERF_BASELINE.md"
    $header = "最近一次量測：$($after.measured)，候選版 ``$($after.git)``（執行檔 SHA-256 前 16 碼 ``$($candidate.Sha256)``），每個情境 $Runs 次 × $Seconds 秒（中位數，括號內為最小–最大）。"
    if ($beforeDesc) { $header += "改動前欄位：$beforeDesc。" } else { $header += "沒有比較對象（改動前欄位留空）。" }
    $lines = @("<!-- perf:latest:begin -->", "", $header, "") + $tables + @("<!-- perf:latest:end -->")
    $content = [System.IO.File]::ReadAllText($doc, (New-Object System.Text.UTF8Encoding($false)))
    # 沿用文件原本的換行（工作目錄可能是 LF 或 CRLF），寫回時不加 BOM
    $newline = if ($content.Contains("`r`n")) { "`r`n" } else { "`n" }
    $pattern = "(?s)<!-- perf:latest:begin -->.*<!-- perf:latest:end -->"
    $content = [regex]::Replace($content, $pattern, { param($m) ($lines -join $newline) })
    [System.IO.File]::WriteAllText($doc, $content, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "[perf] 已更新 $doc" -ForegroundColor Green
}

if ($failed) { exit 1 }
exit 0
