# Wave 11H — 效能收尾（`FP-14`、`FP-13`、`FP-11`、`FP-10`）

分支 `worktree-agent-af0cac99d06b9fdbe`，基底 `bd4ef10`（v0.5.0），單一提交。量測方法與完整數字見 `docs/PERF_BASELINE.md`。第 1 輪評審未通過；本文件是第 2 輪修正後的版本，第 1 輪的「改動前」數字（建置自含有部分改動的 WIP 提交，且沒有 VSync 計數）已全部作廢。

## Summary

- 主迴圈改用**喚醒計畫**（`wake_plan.rs`）：每項工作只回報確切的到期時間，主迴圈等到最早的那一個；沒有任何到期時間時無限期等待，只被視窗訊息、遙測或背景工作投遞的 `WM_APP_WAKE` 叫醒。
- **閒置每秒只醒 1 次**：遙測工作執行緒的計時器對齊整秒之後 5 ms，小工具預約的整秒喚醒延後最多 75 ms、併入遙測那一次。儀表變動小於 2 % 直接跳到新值；較大的變動仍以彈簧過渡，但只有儀表在動時以約 30 Hz 步進，不再鎖 VSync；系統要求減少動態效果時一律直接跳。
- **暫停時不再空轉**：全部隱藏、鎖定、睡眠、全螢幕時，暫停中的動畫（卡片微動畫、彈簧滑移、落點預覽、提示、排隊中的堆疊變更）都不再讓主迴圈鎖在 `DwmFlush`，只有拖移中例外。桌面圖示事件來源在暫停時解除所有註冊並關閉事件視窗。
- 版面與便條的寫入改走**延後合併佇列**（`persist.rs`）：送出時就序列化；最後一次變更後 500 ms 寫入，最多延後 2 s；內容雜湊相同就不寫；結束、登出、睡眠、鎖定與 panic 時都會寫出；寫入失敗的內容保留並重試。
- 桌面圖示改為**事件驅動**：`SHChangeNotify` 加上清單檢視的 `REORDER`／`LOCATIONCHANGE`／拖放結束；強事件前緣立即查詢；保險查詢在實機確認前維持 30 秒一次。
- 新增 `--perf-report` / `--perf-scenario` 以及 `scripts/perf-baseline.ps1`（同一工作階段交錯 A/B、SLA 表格、每個執行檔的提交與雜湊）。
- 同一工作階段交錯量測（改動前＝`bd4ef10` 只加量測）：閒置每分鐘喚醒 121 → 61、VSync 460 → 0、週期數約 90 億 → 13 億；全部隱藏 VSync 1920 → 0、週期數 3.45 億 → 1080 萬；管理中心閒置背景影格 1142 → 64。全部隱藏時整個行程每秒仍有約 10 次內容切換，未達 < 2。

## 第 2 輪評審項目

| 項目 | 狀態 | 做法 |
| :--- | :--- | :--- |
| H1 同數量的圖示移動最多 10 分鐘才發現 | 已修（待實機） | 新增 `EVENT_OBJECT_LOCATIONCHANGE` 掛勾，只接受桌面清單檢視 hwnd、排除游標與插入點，視為強事件並受 500 ms 最小間隔限制。位置雜湊需要把緩衝區配置進 Explorer（`LVM_GETITEMPOSITION`），違反唯讀原則，不做。保險查詢改回 30 秒（`ICON_POLL_WITH_EVENTS = ICON_POLL_MAX`）。拖移、自動排列、排序、圖示大小列為未打勾的實機檢查。 |
| H2 隱藏時整個行程變差、改動前數字錯誤 | 已修 | 拿掉 `CREATE`／`DESTROY` 掛勾；`DesktopIconWatcher::set_paused` 通知事件執行緒解除 `SHChangeNotify` 與全部掛勾並**關閉事件視窗**（實測只解除註冊時 Explorer 仍持續投遞到原視窗），恢復時重建並由監看執行緒查詢一次。主迴圈在同一輪處理完「全部隱藏」等指令後立即暫停監看（原本要等下一輪，而暫停後主迴圈可能很久不醒）。暫停中事件迴圈一律無限等待（修掉一個實測 0 ms 逾時空轉）。改動前數字全部重量。 |
| H3 閒置說明錯誤、前後不可比 | 已修 | 遙測對齊整秒、小工具喚醒併入遙測、小變動直接跳、只有儀表在動時 30 Hz 步進、尊重減少動態效果。拿掉「動畫照設計頻率播放」的說法。改動前執行檔加上 VSync 與畫格計數，交錯 A/B 重量。 |
| H4 暫停時的空轉修正不完整 | 已修 | `wake_plan::needs_vsync(desktop_paused, dragging, animating)`：暫停中只有拖移會鎖 VSync，有單元測試。 |
| H5 強事件仍等 250 ms | 已修（待實機） | `EventCoalescer` 強事件走前緣（只受 500 ms 最小間隔限制），之後排一次只比對數量的收尾；單元測試涵蓋。反映時間仍受 Explorer 本身約 1 s 的通知延遲影響，沒有在本機量測（不能動真實桌面）。 |
| H6 可重現性 | 已修 | `table.py` 的表格與 SLA 判斷移進 `perf-baseline.ps1`，`-UpdateDoc` 直接寫出相同格式；`-Git`／`-BaselineGit` 記錄提交，摘要另記執行檔 SHA-256 前 16 碼；`-BaselineExe` 同一工作階段交錯 A/B，退步判斷以它為準。改動前的量測修補提交為 `docs/perf/instrument-bd4ef10.py`。 |
| H7 管理中心閒置約 1200 次／分 | 已修 | 原因：桌面上的儀表彈簧每秒被遙測觸發，`DesktopTick` 回報「忙碌」，管理中心改以 8 ms 等待。改為只有需要 VSync 的動畫才算忙碌，儀表步進走 `IdleWait` 的 `GaugeStep` 期限；`IdleWait` 也補上移除期限，管理中心開著時到期的移除照常完成。 |
| H8 雜湊不會失效 | 已修 | `persist::forget(path)`（同步設定寫入之後）、`persist::forget_all()`（刪除實例或套件資料時）；有單元測試。 |
| H9 鎖中毒後永久略過 | 已修 | `try_flush_all` 對 `TryLockError::Poisoned` 以 `into_inner` 取用。 |
| H10 失敗時丟棄內容 | 已修 | `flush_path`／`flush_all` 失敗時保留內容、5 秒後重試；單元測試涵蓋（失敗後障礙排除即寫入成功）。 |
| H11 `--quit` 測試無法分辨 | 已修 | 結束時記錄「結束前寫出延後中的佈局與設定 written=N」；測試用環境變數 `DESKKIT_PERSIST_DEBOUNCE_MS`（1～60000）把延後拉長到測試視窗之外。實測：延後 15 秒、在 10～16 ms 內送出 `--quit`，3 次都由結束時的寫出落盤（`written=1`），結束碼 0。 |

## Implemented (with FP ids)

### `FP-11` 消除固定喚醒

- `policy::idle_wait_ms` 回傳 `Option<u32>`：暫停中、或沒有預約喚醒的小工具時回傳 `None`；拿掉 1 s 上限。
- `wake_plan.rs`（純邏輯，`#![forbid(unsafe_code)]`）：
  - `WakeReason` 共 15 種（新增 `GaugeStep`）；`WakeInput { at, reason, while_paused }`；`next_wait`（`None` 代表無限等待）；`SpinGuard`；
  - `desktop_inputs(now, paused, telemetry_paced, widgets, toast)`：小工具喚醒、堆疊、提示、沙盒 KV、`persist`、儀表步進；
  - `merged_widget_wait`：遙測每秒喚醒 UI 執行緒時，小工具的喚醒延後 `TELEMETRY_MERGE_MS`（75 ms），在遙測那一次處理；有編譯期檢查確保 75 ms 涵蓋遙測相位（5 ms）加合併計時器的容許延後（50 ms）；
  - `needs_vsync(desktop_paused, dragging, animating)`：暫停中只有拖移會鎖 VSync（H4）。
- 遙測（`deskkit-telemetry/src/worker.rs`）：
  - 計時器首拍對齊「下一個整秒 + 5 ms」（`ms_until_second_phase`），之後每秒一拍；啟動時立即採集一次；
  - `paces_ui_thread()`：有訂閱、未暫停、未省電時才讓 UI 執行緒延後小工具喚醒；
  - `set_suspended(true)` 立即叫醒工作執行緒取消計時器（原本要等下一拍）。
- 儀表（`deskkit-render/src/animator.rs`）：
  - 靜止中的儀表變動小於 2 %（`GAUGE_SNAP_DELTA`）直接跳到新值；系統要求減少動態效果時一律直接跳（進場掃入除外）；
  - `wants_vsync()`：只有儀表彈簧在動時為 `false`，主迴圈與管理中心改以 `GAUGE_STEP`（33 ms，約 30 Hz）步進；懸停、按壓、進場等互動仍以 VSync。
- 主迴圈的到期時間來源：移除佇列、GPU 重試、系統匣重試、每 15 分鐘的時區檢查、一次性的穩定期、未放置重試、全螢幕輪詢、`--seconds` 期限。
- 背景完成通知：`BackgroundTask` 完成時 `wake_ui_thread()`；天氣與帳號連線的通道經過 `spawn_waking_relay`；前景變更改用 `ForegroundWakeHook`（`EVENT_SYSTEM_FOREGROUND`，out-of-context，`FP-13`）。
- 管理中心閒置等待（H7）：`ManagerHostEvent::IdleWait` 回報桌面的下一個期限（含移除期限與儀表步進）；`DesktopTick` 只在需要 VSync 的動畫進行中才回報「忙碌」；`DesktopTick` 也處理到期的移除。
- 遙測暫停涵蓋四種原因：隱藏、鎖定、睡眠、全螢幕。

### `FP-14` 只寫有變更的設定、版面寫入去抖動

- `persist.rs` 的 `PersistQueue`：
  - `submit`、`next_due`、`flush_due`（失敗 5 s 後重試）、`flush_all`（回傳每個路徑的錯誤，可重複呼叫）、`flush_path`、`read_through`；
  - 全域佇列在 `OnceLock<Mutex<_>>` 之後；
  - `try_flush_all` 以 `try_lock` 取鎖，供 panic 鉤子與系統匣登出鉤子使用。
- `layout_store.rs` 拆成兩個函式：
  - `serialize_layout`：保留往返自檢；
  - `write_layout_bytes(path, bytes, now, known_changed)`：保留備份輪替、暫存檔、`sync_all` 與 `commit_replace`。已知內容改變時略過 `fs::read` 比對。只有在輪替到期時才讀舊檔。
- 改為延後寫入：
  - `main.rs` 的 9 個 `save_layout_atomic` 呼叫點與 `persist_widget_positions`；
  - `stack_desktop.rs` 的 3 個呼叫點；
  - `stack_save_due`。
- `forget_finalized_ids`（`finalize_removal_and_forget`）維持立即寫入，改用 `save_layout_now`。
- 便條內容（`notes/save`）走佇列：`render_widget_config_with_cipher` 加 `read_through`。設定的讀取與同步寫入先 `flush_path`。
- 寫出時機：
  - `save_state_for_exit` 開頭與結尾；
  - 睡眠與鎖定（`SuspendWidgets`）；
  - 系統匣 `WM_QUERYENDSESSION` / `WM_ENDSESSION` 的同步 `fn()` 鉤子；
  - panic 鉤子，盡力而為。SEH 篩選器不呼叫。
- 每次點擊的成本：
  - `reconcile_widgets_live` 只在設定真的改變時呼叫 `on_config_changed`；
  - `rebuild_widgets_for_specs` 只對新建的小工具推送喚醒與遙測，快照時間戳為 0 時不推送遙測。

- 第 2 輪補強：
  - H8：`persist::forget(path)`／`forget_all()`。同步設定寫入（`save_user_edited_widget_config_dpapi`）之後忘記該檔的雜湊；刪除實例或套件資料（`purge_instance_data`、`purge_widget_user_data`）時全部忘記。
  - H9：`try_flush_all` 遇到中毒的鎖以 `into_inner` 照常寫出。
  - H10：`flush_path`／`flush_all` 失敗時保留內容，5 秒後重試（例如登出被取消後仍會寫出）。
  - H11：結束時記錄 `written`／`failed`；測試用環境變數 `DESKKIT_PERSIST_DEBOUNCE_MS`（1～60000 ms，設定時記一筆警告）。

### `FP-13` 事件驅動的桌面圖示追蹤

- `desktop_icon_events.rs`：
  - `IconEventSource` 執行緒（STA），隱藏的頂層工具視窗；
  - `SHChangeNotifyRegister`（使用者桌面與公用桌面）：`CREATE`、`DELETE`、`RENAMEITEM`、`RENAMEFOLDER`、`MKDIR`、`RMDIR` 為強事件；`UPDATEDIR` 為弱事件；不註冊 `UPDATEITEM` 與 `ASSOCCHANGED`；
  - `SetWinEventHook`：只用 `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`，限定 Explorer 的 pid 與清單檢視執行緒，只接受清單檢視 hwnd 的事件。掛 `REORDER`、`LOCATIONCHANGE`（排除 `OBJID_CARET`／`OBJID_CURSOR`）與 `DRAGDROPEND`，三者都是強事件；不再掛 `CREATE`／`DESTROY`（H1、H2）；
  - `EventCoalescer`：強事件前緣立即觸發（兩次查詢至少相隔 500 ms），之後排一次只比對數量的收尾；弱事件後緣 250 ms、最多 1 s（H5）；
  - 弱事件合併後以 `LVM_GETITEMCOUNT`（`SendMessageTimeoutW`，`SMTO_BLOCK | SMTO_ABORTIFHUNG`，200 ms，不傳任何指標）比對數量，沒變就不查詢；
  - 暫停：`DesktopIconWatcher::set_paused` 投遞 `WM_EVENTS_PAUSE`／`WM_EVENTS_RESUME`。暫停時解除 `SHChangeNotify` 與全部掛勾、**關閉事件視窗**、清除排程，等待改為無限；恢復時重建視窗並重新註冊（H2）；
  - 主迴圈在同一輪處理完指令後立即呼叫 `set_paused`（原本只在下一輪開頭，暫停後可能很久才執行）；
  - `raw_win_event_count()`：送到本行程的 `WinEvent` 回呼次數，效能報告的 `io.icon_raw_win_events`；
  - 在以下情況重新註冊：`TaskbarCreated`、查詢失敗、hwnd 失效。
- `ICON_POLL_WITH_EVENTS` 改為 30 秒（等於沒有事件時的退避上限），實機確認前不拉長（H1）。

### `FP-10` 效能基線

- `--perf-report <file.json> --perf-scenario idle|hidden|manager --seconds N`：暖機 5 s，跑真正的 `run_live_desktop_host`；`perf_report.rs` 輸出 JSON `schema: 1`。
- `scripts/perf-baseline.ps1`（UTF-8 BOM、CRLF）：
  - `-BaselineExe`／`-BaselineGit`：同一工作階段交錯 A/B；退步判斷以它為準（容許幅度以絕對值計算，負值指標不會誤判）；
  - `-Git`：記錄候選版的提交；沒給時記為 `unknown(-Exe)`，不再假裝是目前的 HEAD；摘要另記執行檔 SHA-256 前 16 碼；
  - 表格（改動前、改動後、SLA、結果）由腳本產生，`-UpdateDoc` 直接寫入 `docs/PERF_BASELINE.md`（沿用文件原本的換行、不加 BOM）；
  - `-Reuse`：不重跑，從上次的 `summary.json` 重新比較並產生表格；
  - 取樣內容切換的計數器名稱改用執行檔名稱（改名的執行檔也量得到）。
- `docs/perf/instrument-bd4ef10.py`：改動前執行檔的量測修補（只加量測），可重現。
- `docs/perf/before-11h.json`（改動前）與 `docs/perf/baseline-v1.json`（改動後）：同一工作階段交錯量測的摘要。

### 與 brief 不同之處（依程式碼）

- 這棵樹沒有 `UpdateService` / `updates.tick()`，也沒有「分鐘標籤」。brief 裡更新相關的到期時間，以及「更新替換前寫出」都不適用。
- 全螢幕暫停或有卡片被全螢幕蓋住時，保留每 2 s 一次的輪詢：全螢幕離開沒有可靠的事件。
- 系統匣圖示未註冊時，每 1 s 重試。
- `next_wait` 的簽名改成 `&[WakeInput]`，因為要附帶 `while_paused` 旗標並回傳原因。
- 管理中心的設定編輯（`save_user_edited_widget_config_dpapi`）維持同步寫入（寫入後 `persist::forget` 該檔的雜湊）：
  - 點擊處理會立刻重讀設定；
  - DPAPI 的 `user_set` 是先讀再改。
  - 已經用 `config_dirty` 擋住沒有變更的寫入。只有便條內容走佇列。
- `IconEventSource` 用隱藏的頂層工具視窗，不用 message-only 視窗：message-only 視窗收不到 `TaskbarCreated` 廣播。
- 公用桌面也一併註冊。
- `EventCoalescer` 的弱事件另加「最多延後 1 s」；強事件改走前緣。
- 共用 `CARGO_TARGET_DIR` 時，各工作樹的工作區套件會互相覆寫。依協調者指示，所有 cargo 指令都加上 `RUSTFLAGS=--cfg deskkit_wave11h`。
- 沒有新增 `windows` crate 的 feature：`SendMessageTimeoutW` 在既有的 `Win32_UI_WindowsAndMessaging` 裡；`LVM_GETITEMCOUNT` 以常數 `0x1004` 定義，不必開 `Win32_UI_Controls`。
- 時區改聽 `WM_TIMECHANGE`（`FP-13` 第 2 點）沒有做。目前的做法是：任何喚醒時最多每秒比對一次，另有每 15 分鐘的期限。

- 位置雜湊沒有做：`LVM_GETITEMPOSITION` 需要把緩衝區配置進 Explorer 的位址空間，違反「對 Explorer 只做唯讀、不跨行程寫入」的原則。位置改變改由 `LOCATIONCHANGE`、`REORDER` 與 30 秒的保險查詢涵蓋。
- 改動前執行檔：`bd4ef10` 加上 `docs/perf/instrument-bd4ef10.py`，與改動後用同一個共用 `CARGO_TARGET_DIR` 與同一個 cfg 建置。兩棵原始碼樹的工作區套件產物同名，必須先 `touch` 要建置的樹，否則 cargo 會沿用另一棵樹的產物；這次實際發生過一次（改動前的執行檔混入了改動後的套件），已重建，並以行為（閒置時 VSync 約 460～700 次／分）確認是真正的改動前。

### 第 3 輪（評審通過後的修正）

- 遙測相位不只對齊一次：每一拍若落在整秒之後 `PHASE_TOLERANCE_MS`（60 ms）以外就重新對齊（涵蓋計時器漂移、調整時間與睡眠），暫停後恢復時本來就會重新對齊。`needs_rephase` 有模擬漂移時鐘（每拍 1～40 ms）的單元測試；`wake_plan` 以編譯期檢查確保 75 ms 的合併時間大於 60 ms 的容許範圍。
- 啟動期間的暫停要求不再遺失：要求先記在共用旗標（`latch_pause`），事件執行緒啟動時讀取（`announce_thread`，兩邊都用 `SeqCst`）；啟動時已在暫停中就不註冊、不保留事件視窗。有單元測試。
- `LOCATIONCHANGE` 的滑鼠成本：嘗試以只移動游標的方式量測，桌面完全被視窗遮住，改列為硬體檢查（程序見下）。
- 第 3 輪沒有重新量測效能（改動只影響長時間執行後的相位與啟動期間的暫停），`docs/PERF_BASELINE.md` 的數字仍是第 2 輪的執行檔。

## CHANGELOG entry

```markdown
### 改善

- **閒置與暫停時更省電（`FP-11`）**：主迴圈改為「等到下一個確切的到期時間」。閒置時每秒只醒 1 次（小工具的整秒更新與系統使用率的更新合併成一次），儀表的小幅變化直接更新、不再播放動畫；全部隱藏、鎖定、睡眠與全螢幕時不再以螢幕更新頻率空轉。同一台機器上的量測：閒置時 CPU 週期約為原本的 1/7，全部隱藏時約 1/30，管理中心開著不操作時約 1/12。
- **版面與便條的寫入合併（`FP-14`）**：拖移、疊放、切換開關後，最後一次變更 0.5 秒後（最多 2 秒）才寫入一次，內容沒變就不寫；結束、登出、睡眠與鎖定前一定寫完；寫入失敗會在稍後重試。
- **桌面圖示改為事件驅動（`FP-13`）**：新增、刪除、改名或移動桌面圖示時，收到 Explorer 的通知就立即避開；閒置時只保留每 30 秒一次的保險查詢。桌面上的資料夾內容一直變動時，也不會因此反覆查詢。隱藏、鎖定、睡眠與全螢幕時完全停止監看。

### 新增

- `deskkit-app --perf-report <檔案.json> --perf-scenario idle|hidden|manager` 量測真實主迴圈的喚醒、CPU、記憶體與畫格時間；`scripts/perf-baseline.ps1` 每個情境跑 5 次取中位數，可以與另一個執行檔在同一工作階段交錯比較，並把表格寫入 `docs/PERF_BASELINE.md`（`FP-10`）。
```

## FUTURE_PLAN updates

標記完成（皆為「已實作、已在本機 release 同一工作階段交錯量測，尚未實機 ETW 驗收」）：

- `FP-14`：
  - 已完成：只寫有變更的設定；版面存檔延後 500 ms、最多 2 s；失敗保留並重試；每次點擊不再通知全部小工具；結束、登出、睡眠與鎖定前寫出。
  - 本機實測：`--quit`（延後 15 秒、10～16 ms 內結束）3 次都由結束時的寫出落盤，結束碼 0。
  - 待實機量測：點擊處理 < 16 ms；連續 10 次切換最多寫 2 次。
- `FP-13` 第 1 點：已完成，事件驅動（含 `LOCATIONCHANGE`）、數量比對、暫停時解除；閒置 2 次查詢／分（30 秒保險查詢）。拖移、自動排列、排序、圖示大小待實機確認。
- `FP-13` 第 2 點：已完成前景變更改用 `EVENT_SYSTEM_FOREGROUND`；未完成時區改聽 `WM_TIMECHANGE`。
- `FP-11`：
  - 已完成：主迴圈與管理中心純事件、無限等待；閒置 61 次喚醒／分（SLA ≤ 65：通過）；全部隱藏 1 次喚醒、0 次 VSync／分。
  - **DoD 未達（明確標示）**：「全部隱藏時整個行程每秒 < 2 次內容切換」**沒有達到**，實測中位數 10.1（6.6～12.8）。後續見 `FP-11H-1`；此項不得打勾。
- `FP-10`：
  - 已完成：`--perf-report`、`scripts/perf-baseline.ps1`（交錯 A/B、SLA 表格）、`docs/PERF_BASELINE.md`、`docs/perf/*.json`；
  - 未完成：只有 `bd4ef10` 對本分支的對照，沒有 v0.1.0 與 v0.2.0；CI 門檻沒有接上。
- 表 A11、B11：同上。

新增：

| ID | 項目 | 內容 | DoD | 規模 |
| :--- | :--- | :--- | :--- | :--- |
| `FP-11H-1` | 暫停時其餘執行緒的內容切換 | 全部隱藏時整個行程每秒約 10 次內容切換（6.6～12.8）。逐執行緒拆分在不同時段差異很大：一次是遙測約 13、桌面事件約 8（兩條都已確認阻塞在無限等待中、沒有分派任何事件），另一次整個行程只有 0.36。→ 用 ETW 找出來源（COM STA、PDH、排程器）。 | 全部隱藏時整個行程每秒 < 2 次 | S |
| `FP-11H-2` | `LOCATIONCHANGE` 掛勾的滑鼠成本 | 掛勾限定 Explorer 的清單檢視執行緒，但滑鼠在桌面上移動時是否會產生大量回呼（每個回呼都會喚醒事件執行緒，即使被篩掉）沒有量測。→ 在桌面上移動滑鼠時看 `io.icon_raw_win_events`。 | 滑鼠在桌面上移動時事件執行緒每秒 < 10 次 | S |
| `FP-11H-3` | 新圖示反映時間 | 強事件已改走前緣；Explorer 自己約 1.04 s 才送出 `SHCNE_CREATE`（第 1 輪實測）。→ 實機量測；必要時評估清單檢視的 `EVENT_OBJECT_CREATE` 加數量比對作為較早的觸發。 | 新圖示 1 s 內反映 | S |
| `FP-11H-4` | 保險查詢拉長 | 實機確認拖移、自動排列、排序與圖示大小都有事件之後，把 `ICON_POLL_WITH_EVENTS` 從 30 秒拉長（例如 10 分鐘）。 | 實機檢查全部通過後再改 | S |
| `FP-11H-5` | 管理中心點擊的實機量測 | 點擊處理 < 16 ms、每次最多寫 2 個檔案、連續 10 次最多寫 2 次版面，目前只有單元測試。→ 在 `--perf-report` 加上 manager 點擊情境（以 UI Automation 切換開關）。 | 自動化量測通過 | S |
| `FP-11H-6` | 每格繪製時間 | 閒置的 `draw_p95` 從 1553 µs 變成 1769 µs：三張卡片在同一次喚醒中一起畫，單張畫格較重（總繪製量少很多）。→ 確認不影響互動時的畫格預算。 | 互動時 `draw_p95` 不高於改動前 | S |

## ROADMAP hardware checks (unticked)

- [ ] ETW（`xperf` / WPR）確認：全部隱藏與鎖定時，整個行程每分鐘 ≤ 2 次喚醒、每秒 < 2 次內容切換（`FP-11` DoD）。
- [ ] 實機手動確認：**拖移**桌面圖示到卡片下方，`LOCATIONCHANGE` 或 `REORDER` 觸發，卡片 1 s 內避開（`FP-13`）。
- [ ] 實機手動確認：**自動排列**、**依名稱排序**、**變更圖示大小**都會觸發事件並在 1 s 內避開。
- [ ] 實機手動確認：在桌面新增檔案，1 s 內避開（`FP-11H-3`）。
- [ ] 實機確認 `LOCATIONCHANGE` 掛勾的滑鼠成本（`FP-11H-2`）：在沒有視窗遮住的桌面上，以 `SetCursorPos` 每 16 ms 把游標移到清單檢視的空白點（以 UI Automation `FromPoint` 確認是 `SysListView32` 本身、不是圖示），持續 60 秒；同時以 `--perf-report --perf-scenario idle --seconds 60` 讀 `io.icon_raw_win_events`，並以逐執行緒計數器讀 `deskkit-icon-events` 的內容切換。不點擊、不拖移、不送任何其他輸入。本機嘗試時桌面完全被視窗遮住（找到 0 個空白點），沒有執行。
- [ ] Explorer 重新啟動後事件自動重新註冊（`TaskbarCreated`），且保險查詢維持 30 秒。
- [ ] 鎖定、睡眠、全螢幕後恢復：事件重新註冊，並查詢一次。
- [ ] 管理中心連續切換 10 次開關：版面檔最多寫入 2 次；沒有變更的點擊 0 次寫入；點擊處理 < 16 ms。
- [ ] 登出、關機、睡眠時延後中的版面寫入都有完成；登出被取消後仍會寫出。
- [ ] 系統設定「動畫效果」關閉時，儀表直接跳到新值。
- [ ] 在沒有其他建置工作的機器上重跑 `scripts/perf-baseline.ps1 -BaselineExe <改動前> -UpdateDoc`。

## Known weaknesses

- **`FP-11` 的 ETW DoD 沒有達到**：全部隱藏時整個行程每秒約 10 次內容切換，目標 < 2；來源不在我們的事件迴圈裡（見 `FP-11H-1`）。
- 拖移、自動排列、排序、圖示大小與新圖示反映都沒有實測：會改動使用者真實的桌面。`LOCATIONCHANGE` 是否涵蓋這些情況只依 comctl32 的行為推論；保險查詢因此維持 30 秒，漏掉時最晚 30 秒補上（與事件化之前的退避上限相同）。
- 弱事件只比對數量，不比對位置（位置雜湊需要跨行程寫入 Explorer，不做）。
- `LOCATIONCHANGE` 掛勾在滑鼠移動時的成本沒有量測（`FP-11H-2`）：嘗試以只移動游標的方式量測，但本機桌面完全被視窗遮住，程序已寫入硬體檢查；保險查詢維持 30 秒。
- 量測時同一台機器有其他代理在建置；改動前的閒置在 5 次之間差了 1.7 倍（VSync 409～702 次／分）。交錯量測讓兩邊受到相同的影響，但絕對值仍有雜訊。
- 儀表的大幅變動改以約 30 Hz 步進，不再跟著螢幕更新頻率；是刻意的取捨（數值過渡，不是跟手的互動）。
- 小工具的整秒喚醒在遙測執行中會延後最多 75 ms；時鐘秒數的跳動因此可能比整秒晚數十毫秒（遙測停止時恢復準時）。
- 管理中心切換的寫入次數與點擊耗時沒有實機量測，只有單元測試（`FP-11H-5`）。
- `FP-01`／A2 只完成一部分：登出時同步寫出延後中的版面與設定；拖移中的即時位置與沙盒 KV 仍需 `FP-12` 的 `HostState` 重構。
