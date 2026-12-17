# DeskKit 效能基線（`FP-10`）

本文件記錄常駐主迴圈的效能基線，以及 Wave 11H（`FP-11`、`FP-13`、`FP-14`）改動前後的對照。數字全部來自 `--perf-report`，跑的是真正的 `run_live_desktop_host` 主迴圈。`--benchmark` 用的是獨立迴圈，數字不能拿來比。

## 機器與建置

- CPU：Intel64 Family 6 Model 158 Stepping 13（第 9 代桌機），1 台螢幕，Windows 11 組建 26300。
- 建置：`cargo build --release`（`RUSTFLAGS=--cfg deskkit_wave11h`，只影響產物雜湊）。
- 套件：`target\packages` 的官方 `.cwasm`。每個執行檔各用一個全新的 `%LOCALAPPDATA%`，第一次啟動自動放上 3 個預設小工具：時鐘、系統使用率、天氣。
- **注意**：同一台機器上還有其他代理在跑 `cargo` 建置；桌面上的 `Github` 資料夾一直有檔案寫入，Explorer 每 1～3 秒送出一次 `SHCNE_UPDATEDIR`。所以改用**同一工作階段交錯量測**，兩個執行檔受到相同的環境變化（見下節）。

## 方法

- `scripts/perf-baseline.ps1 -Exe <改動後> -Git <sha> -BaselineExe <改動前> -BaselineGit <sha> -Runs 5 -Seconds 60 -UpdateDoc`：
  - 每個情境的第 i 次依序跑改動前、改動後（舊、新、舊、新…），各 5 次，取中位數，括號內是最小–最大；
  - 每次先暖機 5 秒，再量 60 秒；每個執行檔第一次執行只做首次啟動引導，不列入統計；
  - 摘要記錄每個執行檔的提交（`-Git`）與執行檔 SHA-256 前 16 碼；
  - 改動後任何指標比改動前退步超過 15 %（扣掉雜訊下限）時結束碼為 1；
  - 下面的表格由 `-UpdateDoc` 直接寫入（改動前、改動後、SLA、結果）。`-Compare <摘要.json>` 可改與存檔的基線比，但不同工作階段的環境差異很大，只供參考。
- 改動前的執行檔：`bd4ef10`（v0.5.0）加上 `docs/perf/instrument-bd4ef10.py` 的量測，**沒有任何行為改動**。量測包含 `--perf-report`、`wait_for_ui_event` 的逾時與訊息計數、`DwmFlush`（VSync）次數、畫格時間、桌面圖示查詢次數與落盤次數。改動前沒有的事件來源與延後寫入佇列以回傳 0 的存根代替，`by_reason` 一律為空（改動前沒有喚醒原因）。
  - 第一輪（round 1）的改動前執行檔建置自 WIP 提交 `bcce913`，含有部分改動，且沒有 VSync 計數；那一輪的對照作廢。
  - 共用 `CARGO_TARGET_DIR` 時，兩棵原始碼樹的工作區套件產物同名，必須先 `touch` 要建置的那棵樹的原始碼，否則 cargo 會沿用另一棵樹的產物（實際發生過一次，已重建並以行為確認）。
- 情境：
  - `idle`：桌面上 3 個小工具，不操作；
  - `hidden`：啟動後立刻「全部隱藏」；
  - `manager`：開著管理中心，不操作。
- 指標：
  - `wakeups_per_min.ui_total`：`wait_for_ui_event` 返回的次數（逾時加上訊息）；`ui_timeout` 是其中因到期時間返回的次數，改動後依 `WakeReason` 分類記在報告的 `by_reason`。
  - `ui_vsync`：動畫期間 `DwmFlush` 的次數（每次都是一次喚醒，不含在 `ui_total` 內）。
  - `cpu_ms_per_min`：`GetProcessTimes`，以 15.6 ms 的時鐘刻度取樣，短暫工作量不準；`cycles_per_min_m`（`QueryProcessCycleTime`，百萬週期／分）較準。
  - `private_mib_*`：`PrivateUsage`，只在量測開始與結束各取一次。
  - `context_switches_per_sec`：`Get-Counter "\Thread(<執行檔名>*)\Context Switches/sec"`，每 5 秒取一次，依 PID 加總整個行程。逐執行緒的拆分用 `Get-Counter` 配合 `GetThreadDescription`。
  - `io.icon_raw_win_events`：送到本行程的 `WinEvent` 回呼次數（含被篩掉的），量測 `LOCATIONCHANGE` 掛勾本身的成本。
- SLA 取自 `FP-11` 與 `FP-14` 的驗收條件。

## 結果（同一工作階段交錯，5 次 × 60 秒，中位數）

- 執行順序：每個情境依序「改動前、改動後」交替 5 輪（舊、新、舊、新…），兩邊各自有獨立的 `%LOCALAPPDATA%`。
- 標籤說明：候選版的標籤 `976849c+round2 (worktree)` 是量測當時的工作目錄（第 1 輪提交 `976849c` 加上第 2 輪未提交的修改），之後與文件一起折疊成單一提交。量測用的執行檔（SHA-256 前 16 碼 `22e9cda079d317e7`）與最終提交的差別：一行程式碼註解、第 3 輪的遙測重新對齊與啟動期間暫停要求的修正（見 `docs/wave-notes/wave-11h-perf.md`）；為了這個標籤沒有另外重建 release。

<!-- perf:latest:begin -->

最近一次量測：2026-12-17 23:44，候選版 `976849c+round2 (worktree)`（執行檔 SHA-256 前 16 碼 `22e9cda079d317e7`），每個情境 5 次 × 60 秒（中位數，括號內為最小–最大）。改動前欄位：同一工作階段交錯量測的 `bd4ef10+instrument-bd4ef10.py`。

### idle

| 指標 | 改動前 中位數（最小–最大） | 改動後 中位數（最小–最大） | SLA | 結果 |
| :--- | ---: | ---: | :---: | :---: |
| `wakeups_per_min.ui_total` | 120.97 (92.98 – 120.99) | 61 (61 – 61.01) | <= 65 | 通過 |
| `wakeups_per_min.ui_timeout` | 60.99 (33.99 – 61) | 1 (1 – 1) | — | — |
| `wakeups_per_min.ui_vsync` | 459.91 (408.94 – 701.74) | 0 (0 – 0) | — | — |
| `frames_per_min` | 518.9 (462.9 – 762.7) | 55 (50 – 60) | — | — |
| `cpu_ms_per_min` | 203.12 (156.22 – 484.2) | 171.88 (125.01 – 296.93) | — | — |
| `cycles_per_min_m` | 8996.11 (8090.93 – 13864.07) | 1298.59 (1181.68 – 1430.43) | — | — |
| `private_mib_end` | 28.41 (27.17 – 30.54) | 28.32 (27.28 – 31.35) | — | — |
| `private_mib_growth` | 0.19 (-6.75 – 1.99) | -1.69 (-2.58 – -1.18) | <= 0.5 | 通過 |
| `frame_us.wasm_p95` | 87 (61 – 101) | 66 (63 – 99) | — | — |
| `frame_us.draw_p95` | 1553 (1142 – 1933) | 1769 (1701 – 2070) | — | — |
| `cold_start_ms` | 146.48 (129.44 – 235.44) | 148.82 (136.65 – 179.3) | — | — |
| `io.file_writes` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `io.icon_queries` | 5 (5 – 5) | 2 (2 – 2) | — | — |
| `io.icon_raw_win_events` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `objects.threads` | 18 (18 – 19) | 20 (19 – 21) | — | — |
| `context_switches_per_sec` | 384.64 (273.06 – 582.44) | 78.91 (56.76 – 101.05) | — | — |

### hidden

| 指標 | 改動前 中位數（最小–最大） | 改動後 中位數（最小–最大） | SLA | 結果 |
| :--- | ---: | ---: | :---: | :---: |
| `wakeups_per_min.ui_total` | 0 (0 – 0) | 1 (1 – 1) | <= 2 | 通過 |
| `wakeups_per_min.ui_timeout` | 0 (0 – 0) | 1 (1 – 1) | — | — |
| `wakeups_per_min.ui_vsync` | 1920 (1919.99 – 1920.01) | 0 (0 – 0) | <= 2 | 通過 |
| `frames_per_min` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `cpu_ms_per_min` | 0 (0 – 31.25) | 0 (0 – 0) | <= 15 | 通過 |
| `cycles_per_min_m` | 344.99 (343.96 – 350.31) | 10.81 (10.36 – 11.19) | — | — |
| `private_mib_end` | 28.93 (28.2 – 28.98) | 29.23 (28.55 – 29.47) | — | — |
| `private_mib_growth` | -0.1 (-0.1 – -0.09) | -0.1 (-0.1 – -0.09) | <= 0.5 | 通過 |
| `frame_us.wasm_p95` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `frame_us.draw_p95` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `cold_start_ms` | 133.79 (126.46 – 134.51) | 138.74 (135.12 – 188.04) | — | — |
| `io.file_writes` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `io.icon_queries` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `io.icon_raw_win_events` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `objects.threads` | 12 (12 – 13) | 14 (14 – 15) | — | — |
| `context_switches_per_sec` | 42.52 (40.78 – 44.77) | 10.09 (6.58 – 12.76) | < 2 | **未達** |

### manager

| 指標 | 改動前 中位數（最小–最大） | 改動後 中位數（最小–最大） | SLA | 結果 |
| :--- | ---: | ---: | :---: | :---: |
| `wakeups_per_min.ui_total` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `wakeups_per_min.ui_timeout` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `wakeups_per_min.ui_vsync` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `wakeups_per_min.manager_tick` | 1142.35 (1121.43 – 1259.21) | 64.37 (64.14 – 64.41) | — | — |
| `frames_per_min` | 1003.5 (977.7 – 1122.6) | 57.3 (56.3 – 59.4) | — | — |
| `cpu_ms_per_min` | 3955.66 (1451.09 – 4723.9) | 172.86 (78.59 – 314.13) | — | — |
| `cycles_per_min_m` | 16700.96 (16034.29 – 18935.85) | 1333.83 (1319.32 – 1376.49) | — | — |
| `private_mib_end` | 45.69 (42.19 – 49.25) | 48.57 (44.14 – 59.86) | — | — |
| `private_mib_growth` | -51.38 (-56.9 – -48.88) | -49.96 (-55.8 – -41.6) | <= 0.5 | 通過 |
| `frame_us.wasm_p95` | 82 (63 – 98) | 78 (61 – 97) | — | — |
| `frame_us.draw_p95` | 1315 (1230 – 1823) | 1762 (1743 – 1811) | — | — |
| `cold_start_ms` | 136 (128.01 – 142.1) | 147.49 (143.16 – 158.96) | — | — |
| `io.file_writes` | 0 (0 – 2) | 0 (0 – 0) | — | — |
| `io.icon_queries` | 5 (5 – 5) | 2 (2 – 2) | — | — |
| `io.icon_raw_win_events` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| `objects.threads` | 22 (20 – 23) | 21 (20 – 22) | — | — |
| `context_switches_per_sec` | 553.01 (499.58 – 767.89) | 108.37 (101.25 – 117.01) | — | — |

<!-- perf:latest:end -->

### 怎麼讀這三張表

- **改動前的閒置成本來自 VSync**：改動前每次遙測更新都讓儀表播放約 400 ms 的彈簧，主迴圈在這段時間鎖在 `DwmFlush`（每分鐘約 460 次 VSync、519 個畫格）。這個狀態在不同工作階段差異很大（5 次之間 409～702 次 VSync），第 1 輪的「改動前 228 個畫格」就是落在低的那一端，又沒有 VSync 計數，因此不能用。
- **閒置**（改動後）：
  - `ui_total` 61 次／分，`by_reason` 只剩 `run_deadline` 1 次：小工具的整秒喚醒都併入遙測的那一次（遙測對齊整秒之後 5 ms，小工具喚醒最多延後 75 ms）。
  - VSync 0 次；畫格約 55 張／分，就是每秒一張。儀表變動小於 2 % 直接跳到新值；較大的變動以約 30 Hz 步進（`by_reason.gauge_step`，這幾次量測中沒有出現）。
  - 週期數從約 90 億降到約 13 億／分（約 1/7），內容切換從每秒 385 次降到 79 次。`cpu_ms` 是刻度取樣，兩邊都不準，以週期數為準。
  - 桌面圖示查詢 2 次／分，是 30 秒一次的保險查詢（改動前 5 次／分）。
  - `draw_p95` 從 1553 µs 變成 1769 µs：每一張畫格現在同時畫三張卡片（同一次喚醒），單張畫格較重，總繪製量少很多。
- **全部隱藏**：
  - 改動前主迴圈以 DWM 合成頻率空轉：每分鐘 1920 次 `DwmFlush`（每秒 32 次），因為隱藏的卡片不重繪、微動畫永遠不會收斂。改動後 VSync 0 次，主迴圈每分鐘只醒 1 次（`--seconds` 期限本身）。
  - 週期數從 3.45 億降到 1080 萬／分（約 1/32）。
  - 整個行程每秒仍有約 10 次內容切換（6.6～12.8），**沒有達到 < 2**。逐執行緒拆分在不同時段差異很大：一次是遙測執行緒約 13 次、桌面事件執行緒約 8 次（兩者都已確認阻塞在無限等待中，沒有任何事件被分派）；另一次整個行程只有 0.36 次。改動前同一時段的逐執行緒拆分是 `main` 33 次。來源需要 ETW（`FP-11H-1`）。
  - 執行緒數從 12 變成 14：`deskkit-icon-events` 與 `deskkit-wake-relay`。
- **管理中心**：
  - 改動前每分鐘約 1142 個背景影格、1004 張畫格。原因是桌面上的儀表彈簧每秒被遙測觸發，`DesktopTick` 回報「忙碌」，管理中心改以 8 ms 等待。改動後只有需要 VSync 的動畫才算忙碌，儀表步進走 `IdleWait` 的期限：64 個影格、57 張畫格／分，週期數約 1/12。
  - 管理中心不經 `wait_for_ui_event`，所以 `ui_total` 兩邊都是 0，以 `manager_tick` 為準。
  - `private_mib_growth` 約 −50 MiB 是暖機期間開啟管理中心產生的縮圖記憶體被釋放，兩邊相同。

## Wave 11 整合後（release，2026-12-18）

八條軌（Wave 10 與 Wave 11A～11H）整合後的 `wave11-integration`（提交 `2d53b63`，執行檔 SHA-256 前 16 碼 `0a550a89397c6ce6`，`RUSTFLAGS=--cfg deskkit_wave11d`）。`scripts/perf-baseline.ps1 -Exe <整合版> -Scenarios idle,hidden -Runs 5 -Seconds 60 -Compare docs\perf\baseline-v1.json`，套件為 22 個以 WIT 0.2.1 預編譯的官方 `.cwasm`，預設 3 個小工具（時鐘、系統使用率、天氣）。摘要存於 `docs/perf/wave11-integrated.json`。

- 這是**不同工作階段**與 11H 改動後（`baseline-v1.json`）的比較，沒有交錯量測，只供參考；同一台機器上仍有其他工作。
- 整合時把其他各軌原本依賴「每秒固定喚醒」的到期時間都明確列入喚醒計畫（軟體更新、情境、通知、虛擬桌面重試、換版、堆疊延後寫入；見 `FUTURE_PLAN.md` 的 Wave 11「整合時的調整」）。量測期間這些來源都沒有觸發喚醒：`by_reason` 只有 `run_deadline`（每次 1 次；第 4 次閒置另有 1 次每 15 分鐘的 `timezone`）。

| 情境 | 指標 | 11H 改動後 中位數（最小–最大） | 整合後 中位數（最小–最大） | SLA | 結果 |
| :--- | :--- | ---: | ---: | :---: | :---: |
| idle | `wakeups_per_min.ui_total` | 61 (61 – 61.01) | 61 (61 – 62.01) | <= 65 | 通過 |
| idle | `wakeups_per_min.ui_vsync` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| idle | `frames_per_min` | 55 (50 – 60) | 54 (49 – 59) | — | — |
| idle | `cycles_per_min_m` | 1298.59 (1181.68 – 1430.43) | 1245.58 (1189.08 – 1360.65) | — | — |
| idle | `context_switches_per_sec` | 78.91 (56.76 – 101.05) | 88.94 (85.71 – 91.53) | — | — |
| idle | `private_mib_growth` | -1.69 (-2.58 – -1.18) | -0.71 (-1.26 – -0.48) | <= 0.5 | 通過 |
| idle | `objects.threads` | 20 (19 – 21) | 19 (19 – 20) | — | — |
| hidden | `wakeups_per_min.ui_total` | 1 (1 – 1) | 1 (1 – 1) | <= 2 | 通過 |
| hidden | `wakeups_per_min.ui_vsync` | 0 (0 – 0) | 0 (0 – 0) | <= 2 | 通過 |
| hidden | `frames_per_min` | 0 (0 – 0) | 0 (0 – 0) | — | — |
| hidden | `cycles_per_min_m` | 10.81 (10.36 – 11.19) | 10.9 (10.31 – 11.53) | — | — |
| hidden | `context_switches_per_sec` | 10.09 (6.58 – 12.76) | 13.19 (12.07 – 17.34) | < 2 | **未達** |
| hidden | `objects.threads` | 14 (14 – 15) | 15 (15 – 16) | — | — |

- 閒置的喚醒、VSync、畫格與週期數與 11H 改動後相同（週期數在雜訊內）。
- 全部隱藏時整個行程的內容切換仍**未達 < 2**（`FP-11` DoD，見 `FP-11H-1`）。腳本以「退步超過 15 %」標出 10.09 → 13.19，但這是跨工作階段的比較：之後另外兩次單獨量測（逐執行緒，60 秒、暖機 12 秒後取樣 40 秒）整個行程是 9.4 與 10.4，在 11H 的範圍內。逐執行緒：`deskkit-icon-events` 約 3.6、`deskkit-telemetry-worker` 約 1.5、11F 的 `deskkit-toast`（系統通知執行緒，阻塞在通道上）約 0.8，其餘為沒有名稱的系統執行緒；主迴圈（`main`）、`deskkit-wake-relay`、`deskkit-wasm-epoch` 都是 0。整合後多出的一條執行緒就是 `deskkit-toast`。
- 要確認是否真的退步，需要與 11H 的執行檔在同一工作階段交錯量測（`-BaselineExe`），或以 ETW 驗收（ROADMAP 的 11H 檢查清單）。

## 其他量測（改動後，release）

| 項目 | 方法 | 結果 | 目標 |
| :--- | :--- | :--- | :--- |
| 桌面圖示：閒置查詢 | 交錯量測的 `io.icon_queries` | 2 次／分（30 秒保險查詢；改動前 5 次／分）；事件經數量比對後略過 | 保險查詢 30 秒內補上漏掉的移動 |
| 桌面圖示：`LOCATIONCHANGE` 掛勾成本 | `io.icon_raw_win_events` | 閒置、隱藏、管理中心都是 0（沒有滑鼠操作時）。滑鼠在桌面上移動時：**未量測**。程序：在沒有視窗遮住的桌面上，以 `SetCursorPos` 每 16 ms 把游標移到清單檢視的空白點（以 UI Automation `FromPoint` 確認是 `SysListView32` 本身、不是圖示），持續 60 秒；同時以 `--perf-report --perf-scenario idle --seconds 60` 讀 `io.icon_raw_win_events`，並以逐執行緒計數器讀 `deskkit-icon-events` 的內容切換。不點擊、不拖移、不送任何其他輸入。本機嘗試時桌面完全被視窗遮住（找到 0 個空白點），沒有執行 | 事件執行緒每秒 < 10 次 |
| 桌面圖示：暫停時解除註冊 | 全部隱藏，`RUST_LOG=deskkit_desktop::desktop_icon_events=trace` | 隱藏後只有「暫停中解除註冊並關閉事件視窗」一行，之後沒有任何事件（只解除註冊、不關視窗的版本仍每 1～3 秒收到 `SHCNE_UPDATEDIR`） | 暫停中 0 個事件 |
| 桌面圖示：新圖示反映、拖移、自動排列、排序、圖示大小 | — | **未量測**：需要改動使用者真實的桌面。強事件已改走前緣（單元測試）；第 1 輪實測 Explorer 自己約 1.04 s 才送出 `SHCNE_CREATE` | ≤ 1 s |
| `--quit` 與結束時寫出 | 全新設定檔，`DESKKIT_PERSIST_DEBOUNCE_MS=15000`（延後 15 秒，遠長於測試），日誌出現「首次啟動引導完成」後 10～16 ms 送出 `--quit`，3 次 | 送出時 `layout.json` 不存在；結束時日誌「結束前寫出延後中的佈局與設定 written=1」；結束碼 0，檔案存在且 `onboarding_completed` 為真；送出後約 0.44 s 結束 | 結束碼 0、資料由結束時的寫出落盤：通過 |
| 管理中心切換開關 | — | **未量測**（需要實機點擊）。單元測試證明連續 10 次變更只寫 1 次、內容相同時寫 0 次 | ≤ 2 次寫入／點擊、< 16 ms |

## 歷史

| 日期 | 版本 | 說明 |
| :--- | :--- | :--- |
| 2026-12-17 | round 1 | 作廢：改動前執行檔建置自含有部分改動的 WIP 提交，且沒有 VSync 計數，前後不能比 |
| 2026-12-17 | round 2 | 改動前 `docs/perf/before-11h.json`、改動後 `docs/perf/baseline-v1.json`，同一工作階段交錯量測 |
| 2026-12-18 | Wave 11 整合 | `docs/perf/wave11-integrated.json`（`2d53b63`，閒置與全部隱藏），與 `baseline-v1.json` 跨工作階段比較 |

## 未驗證／需要 ETW

- 全部隱藏時，`deskkit-telemetry-worker` 與 `deskkit-icon-events` 兩條執行緒都已確認阻塞在無限等待中（遙測計時器已取消、事件視窗已關閉、日誌沒有任何事件），仍各有每秒約 7～13 次內容切換，改動前的遙測執行緒也一樣。來源需要 ETW（WPR 的 `CPU` 與 `Power` 設定檔）確認（`FP-11H-1`）。
- 鎖定、睡眠與全螢幕情境沒有自動化，只量了全部隱藏。
- 拖移圖示、自動排列、排序、圖示大小改變與新圖示反映時間都需要改動使用者真實的桌面，沒有在本機量測。
