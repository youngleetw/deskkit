# Track 11G：虛擬桌面行為（`SC-08`、`R-27`）

## Summary

小工具一律顯示在每一個虛擬桌面，切換桌面時原地不動。這一軌不改資料模型、不加釘選欄位、不動版面檔格式，只加一層「自我檢查與自癒」：

- 主迴圈每次被前景切換喚醒後（去抖動，最多每 150 ms 一次），確認每張卡片、落點預覽與桌面提示仍掛在存在的桌面宿主上，而且卡片仍是工具視窗。只看同處理序的視窗屬性（`IsWindow`／`GetWindowLongPtrW`，微秒級），不在 UI 執行緒跨處理序呼叫 COM；
- 只有 Owner 確定失效才重新掛上，並寫入日誌（每 60 秒最多一筆），不打擾使用者。卡片不再是工具視窗時只記錄一次，不重新掛上、不呼叫 `SetWindowPos`；
- 找不到桌面宿主時退避（5 秒起、每次加倍、上限 5 分鐘），退避期間的前景事件不再重找；
- 一切正常時不碰任何視窗：不呼叫 `ShowWindow`／`SetWindowPos`，不重畫，不改 Z 順序；
- 全螢幕暫停的重新評估本來就在主迴圈每一輪進行。前景事件會喚醒主迴圈，所以桌面 A 上的全螢幕 App 不會讓桌面 B 的卡片繼續暫停（之前暫停中最多要等 `IDLE_WAIT_MS` = 1 秒）。

單一桌面釘選暫緩，原因見下方 `FP-wave-11g-virtual-desktops-1`。

### Step 0：本機實測（Windows 11 build 26300，24H2+ Raised Desktop，單一虛擬桌面）

這支一次性探測程式（`crates/deskkit-desktop/examples/vd_probe.rs`，已刪除）用 `WidgetWindow::create` 建立一張卡片，建立方式與正式卡片完全相同：`WS_POPUP`，`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`，Owner 設為 `def_view_host`。結果如下：

| 視窗 | ex_style | Owner | `IsWindowOnCurrentVirtualDesktop` | `GetWindowDesktopId` |
| --- | --- | --- | --- | --- |
| 卡片（隱藏） | `0x08200080` | `Progman` | `Ok(TRUE)` | `0x8002802B TYPE_E_ELEMENTNOTFOUND` |
| 卡片（顯示後） | `0x08200080` | `Progman` | `Ok(TRUE)` | `0x8002802B TYPE_E_ELEMENTNOTFOUND` |
| `Progman`（= `def_view_host`） | `0x00200080` | 無 | `Ok(TRUE)` | `0x8002802B` |
| 無效 HWND（0） | — | — | `0x80070057 E_INVALIDARG` | `0x80070057` |
| 一般 App 視窗（`WS_OVERLAPPEDWINDOW`，對照組） | `0x00040100` | 無 | `Ok(TRUE)` | `Ok({6E7633D5-…})` |

- 實測結果與 brief 一致：卡片不受虛擬桌面追蹤，`GetWindowDesktopId` 傳回 `TYPE_E_ELEMENTNOTFOUND`，所以卡片會顯示在所有桌面。`MoveWindowToDesktop` 管不到卡片。一般 App 視窗則有自己的桌面 GUID。
- 效能：在 STA、除錯建置下，連續呼叫 100 次 `IsWindowOnCurrentVirtualDesktop` 約 31 ms，平均每次約 0.31 ms。卡片數量為 N 時，每次檢查約 N × 0.3 ms；去抖動後最多每 150 ms 檢查一次，並且只在前景切換時才會進行。
- 喚醒：安裝 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT)`（探測程式沒有加 `SKIPOWNPROCESS`，所以能用自己的視窗觸發）後，`SetForegroundWindow` 成功，`MsgWaitForMultipleObjects(QS_ALLINPUT)` 被喚醒，回呼在 `PeekMessage` 期間送達，共 1 次。由此確認不輪詢也能喚醒主迴圈。
- 換用獨立的建置旗標（`RUSTFLAGS=--cfg deskkit_wave11g`）後重跑探測程式，結果相同：
  - `card.ex_style()` 為 `0x08200080`，`card.has_owner()` 為 true；
  - `VirtualDesktopProbe::card_state` 為 `OnCurrent`，`owner_is_live` 為 true；
  - 呼叫 100 次約 21 ms；
  - 這次 `SetForegroundWindow` 被前景鎖擋下（`false`），但顯示新視窗仍產生 1 次前景事件，並且喚醒了等待中的主迴圈。
- 本機無法互動切換虛擬桌面，因此多桌面驗證列為下方的實機檢查項目。
- Step 0 的 `IsWindowOnCurrentVirtualDesktop` 量測（每次約 0.2–0.3 ms 跨處理序）與「工具視窗永遠回報 `TRUE`」是 review round 1 把它移出執行期路徑的依據（見下方 Review round 1）。

### Review round 1（Fable）修正

| 項目 | 處理 |
| --- | --- |
| G1 | `VirtualDesktopProbe` 移出執行期路徑（工具視窗永遠回報「在目前桌面」，偵測不到異常，卻每張卡片約 0.3 ms 跨處理序 COM，Explorer 卡住時會拖住 UI 執行緒）。guard 只看 Owner 是否存在與延伸樣式。probe 保留給測試與日後的 `--diagnose`（`FP-wave-11g-virtual-desktops-4`；目前沒有這個旗標）。 |
| G2 | Owner 還在但卡片不是工具視窗 → `GuardAction::ReportOnly`：只記錄一次，不重新掛上、不呼叫 `SetWindowPos`。 |
| G3 | `LocateBackoff`：找不到桌面宿主後 5 秒起、每次加倍、上限 5 分鐘，退避期間不重找；找到後歸零。Peek 期間的 Explorer 重啟（強制檢查）會先清除退避。 |
| G4 | 去抖動期間的訊號直接丟棄（`GateDecision::Debounced`），模組說明、`gate` 文件與 guard 註解一致。 |
| G5 | 見下方量測。全螢幕查詢改為「前景切換過或距上次滿 `PAUSE_REQUERY_MS`」才做（`pause_query_due`；round 2 改為 0.5 秒，見下方）。 |
| G6 | 純函式 `gate(signal, peeking, dragging, now, last)` 與 `log_due`，表格測試（含去抖動邊界、時鐘倒退、日誌節流）。 |
| G7 | 真實視窗測試改為 `assert_ne!(…, OffCurrent)`，Windows Server CI 回報 `Unknown` 也通過。 |
| G8 | `ex_style()` 取 `GWL_EXSTYLE` 的低 32 位，不再 `try_from(...).unwrap_or(0)`。 |
| G9 | 提示視窗只在 Owner 失效時重新掛上；還沒有視窗時只更新之後建立視窗要用的 Owner。 |
| G10 | CHANGELOG 草稿拿掉「不閃爍」與「立即恢復更新」，等實機檢查通過再補。 |
| G11 | 管理中心移除唯讀列，改為「桌面」卡片下方一行註腳「小工具會顯示在所有虛擬桌面。」，樣式同其他卡片下方說明。 |
| Peek | `ExplorerRestarted` 發生在 Peek 期間不再立即重新掛上（會把置頂中的卡片放回 `HWND_BOTTOM`），改由 guard 在 Peek 結束後強制檢查。 |

### G5：Alt-Tab 風暴量測

本機工作階段是中斷連線的 RDP（沒有前景視窗、`OpenInputDesktop` 失敗），腳本化的 `SetForegroundWindow` 全被擋下，Windows 不會產生任何前景事件。因此改用暫時的量測版本（已移除，不在提交內）模擬 hook 的效果：背景執行緒每 100 ms 設一次前景旗標並 `PostThreadMessageW(WM_NULL)` 到 UI 執行緒，共 200 次（t = 25–45 秒），與 `WINEVENT_OUTOFCONTEXT` 事件經訊息佇列送達、喚醒主迴圈、回呼設旗標的路徑相同。量測 t = 15–75 秒的 60 秒視窗，除錯建置，隔離的 `LOCALAPPDATA`（預設小工具組），同機有其他 cargo 建置在跑。

| 情境 | 喚醒／分鐘 | 全螢幕查詢 | CPU（60 秒內） |
| --- | --- | --- | --- |
| 閒置（基準） | 60 | 60 | 16 ms |
| 200 次喚醒、沒有前景旗標（只有喚醒本身） | 238 | 58 | 47 ms |
| 200 次前景事件（本版：guard＋前景切換後查全螢幕） | 239 | 239 | 62 ms／125 ms（兩次） |
| 200 次前景事件，每次喚醒都查全螢幕（舊行為） | 238–243 | 238 | 125 ms／156 ms（兩次） |

- 每個前景事件多一次喚醒，主迴圈一輪約 0.15–0.2 ms；guard 本身（原子讀取＋去抖動後每張卡片兩次同處理序查詢）量不出差別。
- 最大的單項成本是 `SHQueryUserNotificationState`：獨立量測每次約 0.5 ms（PowerShell P/Invoke 5000 次平均）。前景真的切換了就需要重查，所以風暴期間每個事件仍查一次；200 次事件合計約 0.05–0.1 秒 CPU，分攤到 20 秒的風暴不到單核 0.5%。
- 節流的主要收益在非前景喚醒：動畫期間主迴圈以 VSync 喚醒（每秒 60 次以上），之前每一格都查全螢幕（約 30 ms／秒），現在最多每秒兩次。
- 喚醒成本不大，因此沒有在 hook 內過濾：`WINEVENT_OUTOFCONTEXT` 的事件一定經訊息佇列送達，回呼內過濾省不掉喚醒，要省只能改成獨立執行緒收事件，不划算。
- CPU 數字在吵雜的機器上變異大（同一情境兩次差一倍），只能看量級；喚醒次數是精確的。

### Review round 2（Fable，通過）潤飾

| 項目 | 處理 |
| --- | --- |
| P2-1 | `PAUSE_REQUERY_MS` 由 1000 改為 500，小於閒置等待 `IDLE_WAIT_MS`（1000）。之前差幾毫秒未到期的喚醒會讓查詢晚一整輪，離開全螢幕最多約 2 秒才恢復；現在閒置時每次喚醒都會查。測試 `every_idle_wake_requeries_the_fullscreen_state` 鎖住這個關係。 |
| P2-2 | guard 的待辦狀態轉移抽成純函式 `plan_tick`，表格測試涵蓋：強制檢查在 Peek／拖移期間保留、不受去抖動影響；延後的訊號被去抖動時丟棄；重試等退避到期。 |
| P3 | 強制檢查與重試一定重新尋找桌面宿主並回傳 Owner（之後建立的小工具與提示都用新的宿主），沒有失效視窗時不寫修復日誌。 |
| P3 | 找不到宿主時（含 Peek 之外 `ExplorerRestarted` 的失敗）留下 `Retry` 待辦，退避到期時重試；主迴圈的閒置等待以到期時間為上限，不另設計時器；隱藏、鎖定、睡眠時不列入，Peek／拖移期間不空轉。 |
| P3 | `VirtualDesktopProbe` 與 `CardDesktopState` 改為只在測試中編譯，等 `--diagnose`（`FP-wave-11g-virtual-desktops-4`）再公開。 |
| P3 | `SCOPE_CHECKLIST` 的 `SC-08` 列建議改寫，見下方「SCOPE_CHECKLIST update」。 |

## Implemented

- `SC-08`（範圍已縮小）：小工具顯示在所有虛擬桌面，並加入前景切換時的自我檢查與自癒。
  - 新增 `crates/deskkit-desktop/src/virtual_desktop.rs`（FFI 模組，每個 `unsafe` 都附 `SAFETY` 註解）。
    - 純邏輯：`GateDecision`／`gate`（訊號、Peek、拖移、去抖動）、`GuardAction`／`plan_guard_action`（Owner 存在與否、是否可能是 App 視窗）、`LocateBackoff`（找不到宿主時退避）、`log_due`（日誌節流）、`window_is_view_candidate`。
    - FFI：
      - `VirtualDesktopProbe`：`IVirtualDesktopManager` 搭配自己的 `ComScopeGuard`，型別為 `!Send`。**只供測試與日後的 `--diagnose` 輸出**，執行期不使用；
      - `ForegroundWatch`：RAII，`Drop` 時呼叫 `UnhookWinEvent`，型別為 `!Send`，只用 `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`；
      - `owner_is_live`：檢查 Owner 視窗是否還存在。
  - 新增 `crates/deskkit-app/src/virtual_desktops.rs`（`#![forbid(unsafe_code)]`），內含 `VirtualDesktopGuard`：
    - Peek 或拖移期間收到的訊號延後，結束後再檢查；
    - 去抖動期間（距上次檢查未滿 150 ms）的訊號直接丟棄：Owner 是否存在與切換的先後無關，剛檢查過就不必再查；
    - 只修復 Owner 失效的視窗（提示視窗也只在失效時才重新掛上），日誌每 60 秒最多一筆。
  - `main.rs`（淨增約 20 行，另有 13 行是預覽圖）：
    - 建立一次 guard；
    - 在全螢幕檢查前加一個呼叫點；
    - 全螢幕暫停狀態改為前景切換過或距上次滿 0.5 秒才重新查詢（`take_pause_query_due`，G5）；閒置時主迴圈約每秒醒來一次，每次都會查到；
    - Explorer 重啟時找不到桌面宿主，交給 guard 依退避重試；閒置等待以重試到期時間為上限（不另設計時器）；
    - `desktop_owner` 改成可變：修復或 `TaskbarCreated` 後，新建立的小工具也會用新的宿主。之前沿用啟動時已失效的宿主，這是既有缺陷；
    - `ExplorerRestarted` 時桌面提示也會重新掛上 Owner。這是 Wave 9 漏掉的部分；
    - `ExplorerRestarted` 發生在 Peek 期間時不立即重新掛上（那會把置頂中的卡片放回底層），改由 guard 在 Peek 結束後強制檢查一次（不受去抖動與退避影響）。
  - `window.rs`：
    - 新增 `ex_style()`（取 `GWL_EXSTYLE` 的低 32 位）與 `has_owner()`；
    - 卡片的延伸樣式抽成 `CARD_BASE_EX_STYLE` 常數，供回歸測試使用。brief 原本只允許新增兩個函式，但沒有這個常數就無法做「常數包含 `WS_EX_TOOLWINDOW`」的回歸鎖，所以多改了這一處，行為不變。
  - `toast_window.rs`：
    - 新增 `TOAST_EX_STYLE` 常數；
    - 新增 `set_owner()`，只換 Owner，不改 Z 順序。
  - `drop_preview.rs`：新增 `DROP_PREVIEW_EX_STYLE` 常數與 `hwnd()`。
  - `desktop_toast.rs`：新增 `window_hwnd()` 與 `reattach_owner()`。
  - 管理中心「外觀與螢幕 › 桌面」卡片下方加一行註腳「小工具會顯示在所有虛擬桌面。」：
    - 與其他卡片下方說明相同的樣式（11 DIP、次要文字色、左緣對齊卡片內距）；
    - 不提 Windows 的限制，不加唯讀列；
    - 螢幕閱讀器把它當一般文字朗讀（`InfoZone`），不是停駐點；
    - 文案放在 `ui_copy.rs`（`NOTE_VIRTUAL_DESKTOPS`）。
  - `--render-preview` 新增 `manager_tab_appearance_desktop_<主題>` 與 `manager_tab_appearance_desktop_narrow_<主題>`（740 DIP 最小寬度）。
  - 測試：
    - `plan_guard_action` 的完整真值表；
    - `gate` 的表格測試（無訊號、Peek、拖移、去抖動邊界、時鐘倒退），以及連續一串訊號只跑一次、之後的訊號會再跑；
    - 日誌節流（60 秒一筆、時鐘倒退）與找不到宿主的退避序列（5、10、20…300 秒，成功後歸零）；
    - `window_is_view_candidate` 的各種組合；
    - 回歸鎖：卡片、提示與落點預覽的樣式都必須包含 `WS_EX_TOOLWINDOW`，且不是 App 視窗；
    - 真實建立一張卡片視窗，驗證它是工具視窗，且探測結果不是「不在目前桌面」（Windows Server CI 可能回報 `Unknown`）；
    - 無效視窗的 Owner 視為不存在。

刻意不做的事：

- 不呼叫 `MoveWindowToDesktop`；
- 不讀登錄機碼；
- 不用 `EVENT_SYSTEM_DESKTOPSWITCH`；
- 不新增右鍵選單項目、開關或資料欄位；
- 不新增 `windows` crate feature。

## CHANGELOG entry

```markdown
### 新增
- 虛擬桌面：小工具會顯示在每一個虛擬桌面，切換桌面時留在原位（`SC-08`）。管理中心「外觀與螢幕 › 桌面」卡片下方註明「小工具會顯示在所有虛擬桌面。」
- 切換虛擬桌面或 App 時，DeskKit 會自動確認小工具仍固定在桌面上，若檔案總管的桌面視窗已重建，會自動重新掛上（只記錄於日誌）。

### 修正
- 檔案總管重新啟動後，之後才加入桌面的小工具與堆疊復原提示也會掛在新的桌面視窗上（之前沿用已失效的視窗，`Win+D` 時可能被一併縮小）。
```

暫不寫入、等實機檢查通過後再補的說法（review round 1 `G10`）：

- 「切換桌面時不閃爍、不重新排列」：待下方「沒有空白影格或重繪閃爍」一項實機錄影確認；
- 「在虛擬桌面 A 開著全螢幕 App 時切到桌面 B，小工具立即恢復更新」：待下方「卡片在一個 tick 內恢復更新」一項實機確認。

## FUTURE_PLAN updates

`R-27` 的「虛擬桌面釘選」改為「虛擬桌面：所有桌面顯示＋自我檢查（已實作，待實機驗證）」，暫時不勾選。新增：

| ID | 項目 | 說明 | 規模 |
| --- | --- | --- | --- |
| `FP-wave-11g-virtual-desktops-1` | 單一虛擬桌面釘選（暫緩） | 只用公開 API 做不到。<br>• `MoveWindowToDesktop` 只作用於 App 視窗。<br>• 卡片若要成為 App 視窗，就得拿掉 `WS_EX_TOOLWINDOW` 與桌面宿主 Owner，代價是失去 `Win+D` 免疫，並且出現在工作列與 Alt+Tab。<br>• 另一條路是讀未公開的登錄機碼 `HKCU\…\VirtualDesktops\CurrentVirtualDesktop`，自己判斷目前在哪個桌面並隱藏或顯示卡片。這個值由 Explorer 延後寫入、格式未公開，也可能隨版本改變，切換時會晚一拍才出現或消失，違反「零閃爍」，所以不採用。<br>• `IVirtualDesktopManagerInternal` 等未公開 COM 介面會隨 build 改 IID，也不採用。<br>• 等 Windows 提供公開 API，例如工具視窗的桌面指派，再重新評估。 | L |
| `FP-wave-11g-virtual-desktops-2` | guard 也涵蓋 Smart Stack 停放中的成員與管理中心開啟期間 | 停放成員沒有視窗，現在不需要。管理中心開啟時訊號會保留到關閉後才檢查，若要即時，需在 `DesktopTick` 加呼叫點。 | S |
| `FP-wave-11g-virtual-desktops-3` | 比對 Owner 與目前的 `def_view_host`（限頻） | 現在只看 Owner 是否還存在。Explorer 重建桌面宿主但舊視窗未銷毀時（例如 `WorkerW` 重新產生），Owner 仍「存在」卻已不是桌面宿主。限頻（例如每 30 秒最多一次，只在前景訊號後）呼叫 `locate_desktop_shell()` 比對，不同才重新掛上；要先量測 `locate_desktop_shell()` 在 UI 執行緒的成本。 | S |
| `FP-wave-11g-virtual-desktops-4` | `--diagnose` 輸出虛擬桌面一行 | 目前沒有 `--diagnose` 旗標。加上後輸出一行：每張卡片的 ex_style、Owner 是否存在、`VirtualDesktopProbe::card_state`（保留在程式庫中正是為了這裡與測試），方便使用者回報問題時附上。 | S |
| `FP-wave-11g-virtual-desktops-5` | 節流日誌附上修復次數 | 日誌每 60 秒最多一筆，期間被吞掉的修復不會留下痕跡。在 guard 記錄累計修復／失敗次數，寫日誌時一併輸出（`repairs_since_last_log`），診斷包也能看出異常頻率。 | S |
| `FP-wave-11g-virtual-desktops-6` | 實機確認切到「空白」虛擬桌面是否觸發 `EVENT_SYSTEM_FOREGROUND` | 切到沒有任何視窗的桌面時，前景可能直接落到桌面（`Progman`）或維持不變，不一定會產生前景事件。若實測不會觸發，評估加聽 `EVENT_OBJECT_CLOAKED`／`UNCLOAKED`（同樣 `WINEVENT_OUTOFCONTEXT`，回呼內先過濾）或在全螢幕暫停期間降低等待上限。 | S |

## SCOPE_CHECKLIST update

`docs/SCOPE_CHECKLIST.md` 的 `SC-08` 列（本軌不直接修改，合併時套用；仍不勾選）：

```markdown
| `SC-08` | 虛擬桌面支援：小工具顯示於所有虛擬桌面，切換桌面時原位不動（前景切換自我檢查與自癒）；單一桌面釘選暫緩（工具視窗不受 `MoveWindowToDesktop` 管理，見 `FP-wave-11g-virtual-desktops-1`） | P1 | Phase 2 | `[ ]` | `EVENT_SYSTEM_FOREGROUND`（僅 `WINEVENT_OUTOFCONTEXT`）＋ Owner 存活與工具視窗樣式檢查（同處理序，不在 UI 執行緒呼叫 COM）；待實機切換驗證（含無閃爍錄影） |
```

## ROADMAP hardware checks (unticked)

- [ ] 3 個虛擬桌面，各切換 50 次（`Ctrl+Win+←/→` 與觸控板四指滑動），卡片零遺失
- [ ] 切換過程中沒有空白影格或重繪閃爍（可錄影逐格檢查）
- [ ] 刪除目前的虛擬桌面後，卡片仍在原位
- [ ] 桌面 A 開全螢幕 App，切到桌面 B，卡片在一個 tick 內恢復更新
- [ ] 在桌面 2 重新啟動 `explorer.exe`，所有桌面都會重新出現卡片（日誌出現「已將小工具重新掛上桌面宿主」或由 `TaskbarCreated` 處理）
- [ ] Peek 期間切換桌面，Peek 狀態保持
- [ ] Peek 期間重新啟動 `explorer.exe`：Peek 中卡片維持置頂，Peek 結束後卡片重新掛上新的桌面宿主
- [ ] 切到沒有任何視窗的虛擬桌面時，是否觸發前景事件（`FP-wave-11g-virtual-desktops-6`；以 `--debug` 日誌或事件計數確認）
- [ ] 待機 CPU 不變（安裝 hook 前後各量 60 秒）
- [ ] 桌面圖示不受影響
- [ ] 工作檢視（`Win+Tab`）與 Alt+Tab 中看不到卡片、提示與落點預覽

## Known weaknesses

- 執行期只看 Owner 是否存在與延伸樣式，所以這個 guard 實際能修的是「Owner 已失效」（`explorer.exe` 重啟而漏接 `TaskbarCreated`）。Owner 還存在但已不是桌面宿主的情況偵測不到（`FP-wave-11g-virtual-desktops-3`）。卡片樣式被改成 App 視窗只記錄一次、不修；樣式由回歸測試鎖住。
- 前景事件在每次切換 App 時都會喚醒主迴圈一次（`WINEVENT_OUTOFCONTEXT` 事件經訊息佇列送達，回呼內過濾也省不掉這次喚醒）。喚醒後只做一次原子讀取＋（去抖動後）每張卡片兩次同處理序查詢；全螢幕查詢在前景切換後才做。成本見上方 G5 量測。
- 前景事件的回呼經訊息迴圈送達。管理中心開啟期間（它有自己的迴圈），訊號會保留到管理中心關閉後才檢查。
- 虛擬桌面切換一定會觸發 `EVENT_SYSTEM_FOREGROUND` 這一點，只在單桌面上用其他前景切換驗證過；切到空白桌面是否觸發仍待實機確認（`FP-wave-11g-virtual-desktops-6`）。
- 沒有前景切換時，全螢幕狀態只在距上次滿 0.5 秒後的下一次喚醒查詢。閒置時主迴圈約每秒醒來一次，所以 App 原地進入或離開全螢幕（例如 F11、按 Esc 離開全螢幕影片）時，卡片最多晚約一秒暫停或恢復，與之前相同。Round 1 版本的間隔與閒置等待同為 1 秒，差幾毫秒未到期的喚醒會再等一整輪，最多晚約 2 秒，已修正並加測試。
- G5 量測用的是除錯建置，且同一台機器上有其他 cargo 建置在跑，CPU 數字只能看相對差異。
- `main.rs` 淨增約 20 行，略高於 brief 建議的少於 15 行，多出的是 `desktop_owner` 與提示 Owner 的既有缺陷修正、Peek 期間的 Explorer 重啟延後，以及全螢幕查詢的節流。
