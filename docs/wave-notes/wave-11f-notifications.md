# Wave 11F：小工具通知（`FP-34` / C9，連帶 `FP-75`）

## Summary

小工具可以透過新的 WIT 介面 `deskkit:widget/notifications@0.2.1` 送出或預約系統通知。

- **排程歸宿主保存**：排程存在 `notifications.json`，由宿主到期送出。番茄鐘被換到堆疊後面、暫存逾時卸載，或 DeskKit 在到期前後重新啟動，都只會提醒一次。
- **送出管道**：Windows 通知中心為主，通知使用 AUMID `DeskKit.Desktop`，只登記在 `HKCU`。通知中心失敗時改用系統匣通知。
- **權限與開關**：小工具要在 `[permissions]` 宣告 `notifications = true`，安裝同意面板會列出這項權限。使用者可以在管理中心「外觀與螢幕 → 通知」關閉全部或個別小工具的通知。
- **頻率上限**：每個小工具可連發 3 則，之後每 5 分鐘補 1 則，一天最多 96 則；全部小工具合計每分鐘最多 6 則；60 秒內內容相同的通知不重複送出。變更排程另有額度（連續 20 次、每 15 秒回補 1 次），內容沒變的重複排程不計。

## Implemented

- **`FP-34` WIT**
  - `wit/widget.wit` 升到 `@0.2.1`，新增 `interface notifications`，內容有：
    - 型別：`urgency`、`click-action`、`notification` 與 `notify-error`；
    - 函式：`notify`、`schedule-notification`、`cancel-notification` 與 `cancel-all-notifications`。
  - `is_wit_version_compatible` 讓 0.2.1 宿主可以載入 0.2.0 小工具，反過來則不行。這有單元測試。另有一個沙盒測試（spike b）證明以 0.2.0 編譯的 `.cwasm` 在 0.2.1 宿主上仍能實例化並執行 `on_init` / `on_wakeup`。
- **`FP-34` 清單與同意**
  - `ManifestPermissionsSection.notifications`（`serde(default)`），舊的清單照常解析。
  - 同意面板會列出「傳送通知」／「在計時結束或日期到來時提醒你」。更新時新增這項權限會被標示出來。
- **`FP-34` 執行環境**
  - `deskkit-runtime/src/notify_sink.rs` 的處理順序：先檢查權限，再清理內容，然後才同步交給宿主的 `NotifySink`。
  - 清理規則：
    - 移除控制字元、雙向格式字元（含 U+061C）、零寬字元（U+200B–U+200F、U+2060、U+FEFF）與標籤字元（U+E0000–U+E007F）；
    - 空白合併成一個；
    - 標題最多 64 字，內文最多 200 字，截斷時最後一字為「…」；
    - id 最多 64 個 ASCII 字元。
  - 縮圖與預覽宿主沒有 sink，通知一律靜默丟棄。
- **`FP-34` 純規則**：`deskkit-common/src/notify_policy.rs`
  - `NotifyLimiter`：以小工具 ID 計算，同一小工具的多個實例共用額度（數字的理由見「與 brief 不同之處」第 10 點）。
  - `ScheduleChangeBudget`：排程**變更**的額度，以小工具 ID 計算；內容一模一樣的重複排程不扣額度、也不寫檔。取消永遠有效，拒絕取消會讓已暫停的計時照樣提醒。
  - `NotifySchedule`：
    - 以 (實例, id) 覆寫；
    - 每個實例最多 8 則；
    - 已過逾時的不送；
    - 遲到超過 60 秒的，每個小工具只補最新一則。
  - `NotifyStore`：檔案內容為 `{version, global_enabled, per_widget, scheduled}`。
    - 版本較新或部分欄位損壞：保留讀得懂的全域與各小工具開關，丟掉排程；讀不到全域開關時視為關閉。
    - 完全讀不懂：全域開關視為**關閉**，不讓使用者關掉的通知因為檔案損壞而重新開啟。
    - 這兩種情況都會先把原檔備份成 `notifications.json.bad`，之後的寫入才覆寫原檔。全域開關因此變成關閉時，啟動時立即寫回讀得懂的內容，並在管理中心「通知」群組提示一次。
- **`FP-34` 宿主**：`deskkit-app/src/notifications.rs`
  - 檔案：讀寫 `notifications.json`（版面檔旁，原子寫入）。小工具造成的排程變更合併 2 秒才寫一次（主迴圈在到期時醒來寫）；排程送出或因逾時移除時、開關切換時立即寫；結束時寫入還沒寫的變更。
  - 啟動：先等 5 秒才送出保存的排程。
  - 主迴圈：最近的到期時間併入既有的等待時間，沒有排程時不多醒一次。管理中心開著時，由桌面背景影格處理。
  - 清除：每次處理時清掉不再適用的排程，包括已移除或解除安裝的實例，以及更新後不再宣告權限的小工具。
  - 送出：署名一律是「DeskKit · 小工具名稱」。
- **`FP-34` 送出**：`deskkit-desktop/src/system_toast.rs`
  - 背景執行緒做三件事：冪等登記 AUMID（`DisplayName` 與 `IconUri`，圖示由 `app_icon::encode_ico` 寫出）、建立 `ToastNotifier`，以及清除上次執行留下的通知。
  - XML 以 `XmlDocument` DOM 建構。
  - `passive` 通知設 `SuppressPopup` 並靜音。
  - 每則通知設 `ExpirationTime`（逾時後自動從通知中心移除），並以實例鍵為 `Tag`、`widgets` 為 `Group`：同一實例的新通知取代舊的。背景執行緒為每個標籤保留最新一則通知物件，逾時才放掉，所以通知中心裡看得到的通知點了都有作用。
  - `Activated` 只記錄並以 `PostThreadMessageW(WM_APP+0x103)` 喚醒 UI 執行緒。
  - 備援是系統匣通知（`NIIF_RESPECT_QUIET_TIME`）。`tray.rs` 新增 `show_notification_for` 與 `TrayCommand::NotificationClicked`。全螢幕、簡報或忙碌時，系統匣通知先保留到狀態解除或逾時。
- **`FP-34` 點擊**
  - `reveal-widget`：
    - 在堆疊中換到該成員，沿用右鍵「顯示 ▸」的 `StackRequest::Show` 路徑；
    - 卡片播放一次浮起提示，由 `WidgetAnimator::start_attention_pulse` 提供；減少動態效果時只加深投影；
    - 卡片被其他程式蓋住、已不在桌面，或小工具被隱藏時，改為在管理中心開啟那個小工具。
  - `open-settings`：在管理中心開啟那個小工具的設定頁。
- **`FP-34` 管理中心**：`manager_center/notify_ui.rs`
  - 「外觀與螢幕」頁新增「通知」群組，位置在「堆疊」與「啟動」之間，內容有：
    - 全域開關，以及每個宣告權限的小工具各一個開關；
    - 空狀態說明；
    - 群組頂端的狀態提示，樣式與復原提示相同（圓角徽章＋標題＋說明）：
      - Windows 關閉了 DeskKit 的通知：橘色「!」徽章，附「開啟 Windows 通知設定」按鈕（`ms-settings:notifications`）；
      - Windows 通知無法使用、改用系統匣通知：灰色「i」徽章，只說明，沒有按鈕。
  - 全域開關關閉，或 Windows 關閉了通知時，各小工具列淡化且不可操作；高對比模式改用系統停用色。
  - 每個小工具列的說明取自清單新增的選填欄位 `[permissions] notifications_usage`（清單驗證：最多 40 字，不得含控制、換行、雙向或零寬字元，且需宣告 `notifications = true`；管理中心仍再清理一次），沒有填時用通用說明「這個小工具可以傳送通知」。番茄鐘是「專注或休息結束時提醒你」，倒數日是「目標日當天早上 9 點提醒你」。
  - UIA 名稱與鍵盤焦點沿用命中區機制。
  - 開關切換後立即生效並寫入檔案。
- **`FP-34` / `FP-75` 小工具**
  - 番茄鐘：
    - 開始或繼續時預約 `phase-end`，暫停、重置、切換階段，或計時中改階段時取消；
    - 結束時不直接送出通知，提醒只由宿主的排程送出，因此每次只提醒一次；
    - 還原後在第一次喚醒時重新預約，已過的不重新預約；
    - 通知設定：`time-sensitive`、`reveal-widget`、逾時 600 秒；
    - 階段結束後，標題改為「專注完成」或「休息結束」，4x2 圓環版另加一行「接下來：短休息 5 分鐘」。按下任何操作後恢復成一般標題。點通知回到卡片時，一眼看得出剛剛發生了什麼。
  - 倒數日：
    - 使用者設定了日期時，預約目標日當地 09:00 提醒，文字為「{名稱}就是今天」／「你倒數的日子到了。」，逾時 86400 秒；
    - 只有與提醒有關的設定（日期、名稱、每年重複、時區）改變時才重新對齊：先 `cancel-all-notifications`，再預約新的；設定當下今天的 09:00 已過就不補發；
    - 每年重複的日子，排程 id 加上年份（例如 `target-day-2027`），今年與明年的提醒互不覆寫；
    - 重新載入（開機、重新啟動）時若今天就是目標日且已過 09:00，不取消也不覆寫宿主保存的那一則，由宿主在逾時內補發一次；每年重複的只另外預約明年；
    - 跨過 09:00 後只預約下一則，不取消剛到期的那一則；
    - 設定簽章與「已提醒過的目標日」存在隔離 KV（`reminder_state`）：未載入時設定被改過，載入時視同設定改變；已提醒過的那一天不再預約（往西跨時區也不重複）。
- **`FP-34` 套件**
  - 全部 21 個官方小工具的 `wit_version` 改為 `0.2.1` 並重新建置。
  - 番茄鐘與倒數日升到 `0.2.0`，並宣告 `notifications = true` 與 `notifications_usage`。
  - `min_host_version` 維持 `"0.1.0"`，清單內附註解：發行 0.6.0 時改為 `"0.6.0"`。理由見「與 brief 不同之處」第 11 點。
- **`scripts/uninstall.ps1`**：刪除 `HKCU\Software\Classes\AppUserModelId\DeskKit.Desktop`，以及 Windows 保存的 `...\Notifications\Settings\DeskKit.Desktop`。
- **相依**：根 `Cargo.toml` 的 windows 0.61 新增 features `UI_Notifications` 與 `Data_Xml_Dom`。這兩項是 WinRT `ToastNotifier` 與 `XmlDocument` 所必需，brief 已明確允許。

### Spike 原始結果

**Spike (a)：只登記在登錄檔的 AUMID ＋ `Activated`（PASS）**

探測程式位於 scratchpad 的 `wave-11f/toast-probe`，使用 windows 0.61，AUMID `DeskKit.Probe` 只登記 `DisplayName`。

- 第 1 次執行：
  - `create notifier: 120.1ms`
  - 第一次查詢 `Setting` 得到 `err HRESULT(0x80070490) 元素找不到`。原因是 Windows 還不認識這個 AUMID。
  - DOM 正確跳脫：`<text>專注結束 &lt;&amp;&gt; probe</text>`，以及 `<text placement="attribution">DeskKit · 番茄鐘</text>`
  - `Show ok in 91.6ms; main thread=ThreadId(1)`，`history count = 1`
  - 截圖可見橫幅「DeskKit Probe」與標題、內文、署名。
  - `6.96s DISMISSED reason=Some(2)`（TimedOut）
- 第 2 次執行（顯示後 1.5 秒點擊）：
  - `create notifier 37.7ms`，`Setting = 0`（Enabled）
  - `Show ok 8.8ms`
  - `2.75s ACTIVATED args=Some("probe-click") thread=ThreadId(2)`：事件在其他執行緒觸發。
  - `ClearWithId Ok`，之後 history count 為 0。
- 第 3 次執行：不呼叫 `SetCurrentProcessExplicitAppUserModelID` 也能顯示（`Setting=0`）。
- 第 4 次執行：未登記的 AUMID 也能顯示（`Setting` 回 0x80070490，Show 花 381 ms）。
- 事後已刪除探測用的 `AppUserModelId\DeskKit.Probe`、`Notifications\Settings\DeskKit.Probe`（內有 `PeriodicNotificationCount=3`、`PeriodicInteractionCount=1`）以及 `*Unregistered*` 項目。
- 由此得出的決定：
  - 通知中心為主要管道；
  - `Setting()` 回報找不到時視為「未封鎖」；
  - `ToastNotifier` 在背景執行緒建立一次；
  - `Activated` 投遞回 UI 執行緒；
  - 解除安裝時一併刪除 `Notifications\Settings\DeskKit.Desktop`。

**Spike (b)：0.2.0 的 `.cwasm` 在 0.2.1 宿主上載入（PASS）**

- 常駐測試 `sandbox_limit_tests::widget_built_against_wit_0_2_0_still_loads_from_cwasm_on_the_0_2_1_host` 依序執行：匯入 `deskkit:widget/host-api@0.2.0` 的 fixture → 預先編譯 → 信任 → `instantiate_precompiled` → `on_init` → `on_wakeup(1)`，其中呼叫了 kv-set。
- 實機檢查：新的 `deskkit-app --dry-run` 指向主 repo 既有的 0.2.0 套件目錄（`target\packages`），結果見下方「檢查結果」。
- 因此保留 0.2.1 的方案，不需要退回 `min_host_version` 閘門。

### 與 brief 不同之處（依程式碼實況）

1. **通知呼叫不經 `queue_action` / `HostActionRequest`。** `cancel-notification -> bool`、`quota-exceeded` 與 `rate-limited` 都需要在呼叫當下回答，因此沙盒宿主同步呼叫 `NotifySink`。sink 只改記憶體狀態，實際送出在主迴圈；`dispatch_host_actions` 不需要新的分支。
2. **`WM_TIMECHANGE` 不另外掛鉤。** 主迴圈每次都以牆鐘重新計算，最多等 1 秒（`IDLE_WAIT_MS`）。睡眠醒來或時鐘跳動後，`take_due` 依逾時與「每個小工具補一則」的規則處理。
3. **堆疊沒有現成的「顯示成員」操作佇列。** `reveal-widget` 沿用右鍵「顯示 ▸」與管理中心「顯示在最上面」的 `StackRequest::Show`，沒有修改既有的程式路徑。
4. **番茄鐘還原後在第一次 `on_wakeup` 才重新預約，不在 `on_init`。** `on_init` 拿不到目前時間；在第一次喚醒時預約，可以避免已送出的過去結束時間被重新預約。
5. **倒數日只在使用者設定了日期時提醒。** 預設的「倒數到元旦」不提醒。
6. **清除排程在每次處理時做 `retain`，不分別掛在移除、解除安裝與重新探索三處。** 判斷條件是實例仍在啟用清單中，而且清單仍宣告權限。排程最多「實例數 × 8」筆，成本可忽略，也不會漏掉任何一條路徑。
7. **「Windows 已關閉」狀態在開啟管理中心時才非同步更新。** 第一次開啟可能還是舊值，下一次開啟就會正確。
8. **共用 target 目錄的建置隔離。** 各 worktree 共用 `deskkit-target-wt`，路徑相依的套件產物會被其他 worktree 覆寫，造成 `notify_policy` 找不到的假錯誤。依協調者指示，所有 cargo 指令（包含 wasm 小工具建置）一律加上 `RUSTFLAGS=--cfg deskkit_wave11f` 與 `CARGO_INCREMENTAL=0` 後全部重跑。執行檔在建置後立即複製出來，檢查都在複本上執行。
9. **管理中心預覽會夾住捲動量。** `render_manager_preview_png_with` 的繪製步驟抽成 `paint_preview_passes`（`manager_center.rs`）：第一次繪製後，若指定的捲動量超過頁面實際高度，就夾到最大值再重畫一次；原有的焦點環重畫一併移入。高對比的「外觀與螢幕」頁比一般主題短，同一個捲動量才能讓「通知」群組在兩種頁面都完整入鏡。只影響 `--render-preview`，執行中的視窗本來就會夾住。

10. **頻率上限改為每 5 分鐘回補、每日 96 則（brief：每 10 分鐘、每日 20 則）。這是偏離 brief 的決定，待使用者核准。** 不核准時，只需改回 `notify_policy.rs` 的 `REFILL_MS` 與 `DAILY_CAP` 兩個常數，並調整 `limiter_never_drops_the_fastest_pomodoro_cycle`；但下列情況會因此丟掉提醒，建議核准：
    - 最快的番茄鐘是專注 10 分鐘（設定下限）加休息 5 分鐘，每 15 分鐘 2 則，平均每 7.5 分鐘一則。每 10 分鐘回補跟不上，約 90 分鐘後提醒就會被丟掉，只留一行日誌。
    - 每日 20 則連預設的 25/5 都撐不過一個 8 小時工作天（32 則）。
    - 仍以套件 ID 計算，不改成以實例計算，讓多開實例無法把額度乘上去。兩個預設 25/5 的番茄鐘錯開 3 分鐘開始，平均也是每 7.5 分鐘一則，在新的回補速度之內。
    - 每日 96 則等於 8 小時的回補量，最快的番茄鐘連續 12 小時約 82 則。
    - 單元測試 `limiter_never_drops_the_fastest_pomodoro_cycle` 模擬最快的番茄鐘連續 4 小時，以及兩個 25/5 的番茄鐘連續 8 小時，每一則都要送出。
11. **`min_host_version` 不改成 `"0.6.0"`。**
    - 工作區版本仍是 0.5.0。若現在就寫 `"0.6.0"`，這個 0.5.0 的開發版宿主（以及發行前的 main）會拒絕載入番茄鐘與倒數日，`--dry-run` 也會失敗。
    - 真正擋住舊宿主的是 `wit_version = "0.2.1"`：v0.5.0 只實作 WIT 0.2.0，會以 `WitIncompatible` 拒絕安裝與載入。其他 19 個重新建置的清單也是靠這一點。
    - 兩個清單裡都有註解，寫明發行 0.6.0 時要與版本號一起改成 `"0.6.0"`。這也列在 FUTURE_PLAN 新增列，以及下方的「發行前檢查」。
12. **管理中心開著時點通知，仍要等管理中心關閉才處理（`FP-wave-11f-notifications-2`，最優先的後續項目）。**
    - 開著的管理中心沒有即時切換分頁的通道。要做，就得新增一個宿主事件，並在 `manager_center.rs` 裡切分頁、把視窗帶到前面。這超出熱點檔案「小幅、附加」的限制，所以這一輪不做。

## Review round 1（Fable）處理結果

- **F1（P1）倒數日在啟動時取消自己逾期的提醒**：已修正。重新載入時，今天的提醒若已過 09:00，就留給宿主補發；每年重複的改用帶年份的 id；只有使用者改了設定才取消。原本把錯誤行為當成正確的測試已移除，改成兩個測試：
  - 倒數日：`restart_on_the_target_day_after_nine_leaves_the_overdue_reminder_to_the_host`、`setting_today_after_nine_does_not_fire_but_yearly_repeat_moves_to_next_year`；
  - 宿主：`countdown_reminder_missed_while_off_fires_once_after_a_restart_at_ten`，10:00 重新啟動後剛好補發一次。
- **F2 排程與取消觸發寫檔沒有節流**：已修正。內容相同的排程不算變更；寫檔合併 2 秒；每個小工具有變更額度。測試：`repeated_identical_schedules_are_free_and_saves_are_debounced`、`schedule_churn_runs_out_of_budget_but_cancels_always_work`、`schedule_changes_have_a_per_widget_budget`。
- **F3 頻率上限會丟掉正常的番茄鐘提醒**：已修正，見第 10 點。
- **F4 設定檔損壞時重新開啟通知**：已修正。讀不懂時全域開關視為關閉，並先備份原檔。
- **F5 通知中心裡的舊通知點了沒反應**：已修正。設定 `ExpirationTime`，以實例鍵當 `Tag`，並為每個標籤保留最新一則通知物件。
- **F6 看不見的字元**：已修正，並有測試。
- **F7 `min_host_version`**：見第 11 點。
- **F8 WIT 文件**：已更正，`widget.wit` 與 SDK 的說明都寫明：已過去的時間在逾時內才立即送出，超過就丟掉；內容相同的排程不做任何事；變更排程有額度。
- **F9 改用系統匣通知時誤報「Windows 已關閉」**：已修正。改用 `ManagerNotifySystem { Allowed, Blocked, TrayFallback }` 三種狀態，各有自己的提示。
- **F10 `main.rs` 增加太多行**：番茄鐘預覽移到 `notifications::render_pomodoro_finished_preview`，`main.rs` 只留呼叫。
- **F11 介面**：
  - 提示改為徽章＋標題＋說明，不再用紅字；
  - Windows 關閉通知時，各小工具列淡化且不可操作；
  - 每個小工具有自己的說明（`notifications_usage`）；
  - 番茄鐘結束後顯示「專注完成」與下一步。
- **F12 管理中心開著時點通知**：不做，見第 12 點。

## Review round 2（Fable）處理結果

Round 2 通過（沒有 P1／P2），以下 P3 在合併前修正：

1. **強制結束後重複提醒**：`poll` 送出或因逾時移除排程時，同一輪就寫檔，不等 2 秒合併（`NotifyCenter.save_now`）；只有小工具造成的變更才合併。測試：`fired_entries_are_saved_at_once_so_a_hard_kill_cannot_replay_them`。
2. **倒數日保留過時的提醒**：倒數日把提醒的設定簽章（日期、無效日期、每年重複、名稱；不含時區）存進隔離 KV（`reminder_state`）。載入時簽章不同，表示未載入時設定被改過，或改完立刻被強制結束，這時視同設定改變：清掉舊提醒，今天已過 09:00 不補發。沒有保存的狀態或格式不認得時，維持原本「剛載入」的處理。測試：`settings_changed_while_unloaded_clear_the_stale_reminder_on_reload`。
3. **往西跨時區重複提醒**：倒數日記住「已提醒過的目標日」，包括時間已到的預約，以及重新載入時交給宿主補發的今天那一則，並一起存進 KV。之後同一天不再預約：不重複的不再提醒，每年重複的改為明年。測試：`travelling_west_after_the_reminder_fired_does_not_fire_it_again`，涵蓋執行中改時區與重新開機兩種情況。
4. **全域開關被無聲關閉**：`notifications.json` 讀不懂（例如空檔、亂碼）而使全域開關變成關閉時：
   - 管理中心「通知」群組頂端顯示提示（橘色「!」徽章）：「通知已暫時關閉」，說明為「通知設定無法讀取，已先關閉並備份原檔；需要時請重新開啟。」文案在 `ui_copy`（`MANAGER_NOTIFY_RESET*`）。
   - 使用者切換全域開關後，提示消失。
   - 啟動時立即寫回讀得懂的內容（原檔已備份為 `.json.bad`），所以下次啟動不會再提示，提示只出現這一次。
   - 全域開關的 UIA 說明同步改用這段文字。
   - 測試：`unreadable_settings_turn_notifications_off_with_a_one_time_notice`、`reset_notice_shows_while_the_global_switch_stays_off`。
   - 預覽：`manager_notify_reset_*`。
5. **清單驗證**：`notifications_usage` 在清單驗證時就檢查，不符合時拒絕安裝：
   - 最多 40 字（`MAX_NOTIFICATIONS_USAGE_CHARS`）；
   - 不得含控制字元、換行、雙向控制字元、零寬字元或標籤字元；
   - 必須同時宣告 `notifications = true`。
   
   管理中心仍保留清理與限長，作為第二道防線。測試在 `manifests_without_the_notifications_permission_still_parse` 內。
6. **筆記**：第 10 點標明為待使用者核准的偏離；新增「發行前檢查」一節，列出 `min_host_version` 的修改。

## 檢查結果

以下都在 `RUSTFLAGS=--cfg deskkit_wave11f`、`CARGO_INCREMENTAL=0`、`-j 2`、共用 `deskkit-target-wt` 下執行，執行檔是建置後立即複製的副本。

以下是 review round 2 修正後重跑的結果。

- `cargo fmt --all`：通過，`--check` 結果為 0。
- `cargo clippy -j 2 --workspace -- -D warnings`：通過，沒有警告。
- `cargo clippy -j 2 --workspace --all-targets -- -D warnings`：通過，沒有警告。
- `cargo test -j 2 --workspace`：757 通過、0 失敗、2 略過（59 個測試集）。
- `cargo build -j 2 -p deskkit-app`：通過。
- 套件：`deskkit-common` 有變動，SDK 與全部 21 個 wasm 小工具因此重新編譯；全部以 `wgt pack-pkg` 重新打包到本 worktree 的 `target\packages`，並記入本機信任紀錄；`PACK_FAIL=0`。
- `deskkit-app --dry-run --packages-dir <worktree>\target\packages`：結束碼 0，21 個套件都通過信任驗證。
- `deskkit-app --dry-run --packages-dir <主 repo>\target\packages`（0.2.0 套件，spike b 實機檢查）：結束碼 0，21 個套件都通過信任驗證。
- `deskkit-app --audit-layout --packages-dir <worktree>\target\packages`：結束碼 0；稽核 355 個版面，跑版、偏緊、省略號截斷都是 0 處；高對比黑、白的對比檢查通過。
- `--render-preview`：輸出到 scratchpad 的 `wave-11f\preview`，共 210 張主圖與 171 張變體。逐張檢查了以下畫面：
  - `manager_notify_{on,reset,global_off,blocked,fallback,empty}_{light,dark}`；
  - `manager_high_contrast_{black,white}_notify_*`；
  - `variants\com_deskkit_pomodoro_finished_{dark,light,high-contrast}`。

## CHANGELOG entry（可直接貼上）

```markdown
### 新增
- 小工具通知（`FP-34`）：番茄鐘專注或休息結束、倒數日當天 09:00 會以 Windows 通知提醒你；點通知會在桌面上找到那個小工具（在堆疊裡會自動換到它）。小工具需要宣告「傳送通知」權限，並有頻率上限。
- 管理中心「外觀與螢幕 → 通知」：可關閉全部或個別小工具的通知，每個小工具都說明它什麼時候會提醒你；Windows 關閉了 DeskKit 的通知時提供「開啟 Windows 通知設定」，Windows 通知無法使用時說明會改用系統匣通知；通知設定檔無法讀取時會先關閉通知並提示一次。
- 番茄鐘階段結束後，卡片標題顯示「專注完成」或「休息結束」，並說明接下來的階段。
- 小工具清單新增選填欄位 `[permissions] notifications_usage`，說明小工具什麼時候會提醒你。

### 變更
- 小工具介面升級為 `deskkit:widget@0.2.1`（新增 `notifications`）；以 0.2.0 建置的小工具照常載入。
- 番茄鐘被換到堆疊後面、被暫存卸載或 DeskKit 重新啟動時，到時仍會提醒，而且只提醒一次（`FP-75`）。

### 移除
- 解除安裝會一併刪除 DeskKit 的通知登記與 Windows 為它保存的通知設定。
```

## FUTURE_PLAN updates

- **標記完成**
  - `FP-34`：只完成通知 API 的部分（WIT、權限、頻率上限、使用者開關、通知中心與系統匣、番茄鐘與倒數日）。同一列的「UI 節點圖示替代文字、`VectorCanvas`」仍未完成，建議拆成新列。
  - C9（小工具通知）。
  - `FP-75`：只完成到期通知的語意；背景計時本身原本就由結束時間點推算。
- **新增列**
  - `FP-wave-11f-notifications-1`：通知的「稍後提醒／停止」按鈕。需要 COM 啟動器或封裝，程式結束後才點得到。
  - `FP-wave-11f-notifications-2`（**最優先**）：管理中心開著時，點通知仍要等到管理中心關閉才處理。可改為直接在管理中心切到那個小工具。需要新增一個宿主事件，讓開著的管理中心切分頁並帶到前面。
  - `FP-wave-11f-notifications-3`：「Windows 已關閉通知」改為管理中心開啟期間即時更新（目前在開啟時非同步讀取）。
  - `FP-wave-11f-notifications-4`：UI 節點的圖示替代文字與 `VectorCanvas`，從 `FP-34` 拆出。
  - `FP-wave-11f-notifications-5`：第三方小工具的通知額度與用量在「套件與診斷」中顯示（目前只寫日誌）。
  - `FP-wave-11f-notifications-6`：發行 0.6.0 時，把番茄鐘與倒數日的 `min_host_version` 改為 `"0.6.0"`（清單內已有註解）。

## ROADMAP hardware checks（未打勾）

- [ ] 番茄鐘專注結束時跳出一次 Windows 通知，並有預設音效；署名為「DeskKit · 專注番茄鐘」。
- [ ] 番茄鐘在堆疊中被換到其他成員時，到時仍提醒一次；點通知後堆疊換回番茄鐘，卡片浮起一次。
- [ ] 番茄鐘被暫存逾時卸載後，到時仍提醒一次。
- [ ] 計時中結束 DeskKit，在到期後 10 分鐘內重新啟動：啟動約 5 秒後補提醒一次；超過 10 分鐘則不提醒。
- [ ] 專注模式（勿擾）開啟時不跳橫幅，通知只進通知中心，結束後也不再跳出。
- [ ] 全螢幕遊戲或簡報時不跳橫幅。
- [ ] 管理中心關閉「允許小工具傳送通知」後立即生效；重新啟動後仍為關閉。
- [ ] 番茄鐘提醒跳出後立即以工作管理員強制結束 DeskKit，再重新啟動：不會再提醒一次。
- [ ] 倒數日目標日當天 09:00 提醒後，把 Windows 時區改成 UTC-8：不會再提醒一次。
- [ ] 在 Windows 設定關閉 DeskKit 通知後，管理中心「通知」群組顯示提示，按鈕能開啟 Windows 通知設定。
- [ ] 倒數日設定為今天且現在早於 09:00 時，09:00 提醒一次；設定時已過 09:00 不提醒。
- [ ] 倒數日的目標日當天 09:00 電腦關著，10:00 開機：啟動約 5 秒後補提醒一次，之後不再重複。
- [ ] 同一個番茄鐘連續兩次階段結束：通知中心只留最新一則，點它能回到番茄鐘；逾時（10 分鐘）後那一則自動從通知中心消失。
- [ ] 番茄鐘階段結束後點通知：卡片標題顯示「專注完成」與「接下來：短休息 5 分鐘」，按下開始後恢復成「短休息」。
- [ ] 手動把 `notifications.json` 改成亂碼後重新啟動：全域開關顯示為關閉，資料夾內多一個 `notifications.json.bad`；「通知」群組頂端顯示「通知已暫時關閉」提示，重新開啟全域開關後提示消失，再次重新啟動也不再出現。
- [ ] 沒有任何排程時，工作管理員中 DeskKit 的 CPU 喚醒次數與未實作前相同。
- [ ] 解除安裝腳本執行後，`HKCU\Software\Classes\AppUserModelId\DeskKit.Desktop` 與 `...\Notifications\Settings\DeskKit.Desktop` 都已刪除。
- [ ] 125%／150%／200% DPI 與高對比黑、白下，「通知」群組排版正確，且能以鍵盤操作。

## 發行前檢查（Release checklist）

- [ ] 發行 0.6.0 時，把 `widgets/widget-pomodoro/manifest.toml` 與 `widgets/widget-countdown/manifest.toml` 的 `min_host_version` 改為 `"0.6.0"`，並與版本號一起更新（清單內有註解，也對應 `FP-wave-11f-notifications-6`）。改完後重新打包，並以 0.6.0 宿主跑 `--dry-run`。
- [ ] 確認使用者已核准頻率上限的偏離（每 5 分鐘回補、每日 96 則，見「與 brief 不同之處」第 10 點）；若不核准，改回 brief 的數值。

## Known weaknesses

- 沒有 COM 啟動器：程式結束後，通知中心裡的舊通知點了沒有作用。啟動時會清除本程式的舊通知，降低誤點的機會。
- 通知中心送出失敗時才改用系統匣通知。系統匣通知的點擊只記得最近一則。
- 「Windows 已關閉通知」的狀態在開啟管理中心時非同步讀取，第一次開啟可能還是舊值。
- 頻率上限與排程變更額度的計數只在記憶體中，重新啟動後歸零。每日上限因此是「每次執行」的上限，而預約的排程本身已受每個實例 8 則的限制。
- 小工具造成的排程變更合併 2 秒才寫檔（已送出或逾時移除的排程則立即寫入）。程式正常結束時會寫入；當機或被強制結束時，最後 2 秒內的變更會遺失，下次載入時小工具會重新預約。
- 設定檔完全損壞時，全域開關會變成關閉，管理中心只提示一次；使用者沒有開啟管理中心就不會看到。
- 設定檔的版本較新、且其中的全域開關本來就是關閉時，同樣會顯示「通知已暫時關閉」的提示（無法分辨是使用者關閉的，還是讀不懂而關閉的）。
- 倒數日的提醒時間以預約當下的時區計算；時區改變時，在下一次喚醒（最多 1 分鐘）時重新對齊。往東跨時區、目標日當天的 09:00 已經過了時，當天不再提醒。
- 管理中心開著時點通知，要等管理中心關閉後才會顯示那個小工具。
