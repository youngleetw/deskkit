# DeskKit 開發技術守則（Engineering Standards — v2.0 審核修訂版）

> 本守則適用於 **路線 A（Rust 原生核心 + Direct2D/DirectComposition + WASM Component Model AOT / Native C-ABI 雙軌 SDK）** 之所有程式碼與架構決策。  
> v2.0 已完整吸收架構審核意見（執行緒模型、自模糊桌布主方案、`IDCompositionSurface`、AOT `.cwasm`、WIT 扁平 UI 樹、UIA 無障礙、放棄 Win10、非常駐標準控制項）。

---

## 1. Rust 安全性、品質與 `unsafe` 隔離守則

1. **嚴格隔離 `unsafe` 邊界**：
   - `deskkit-common`、`deskkit-sdk`、`deskkit-cli`、`deskkit-claude-status`、`deskkit-app` 以及所有 `widgets/*` crate **一律強制宣告 `#![forbid(unsafe_code)]`**。
   - 僅底層 Win32 / DirectX / COM / FFI 檔案允許 `#![allow(unsafe_code)]`，且同一 crate 內的純邏輯子模組（如 `grid.rs`、`layout.rs`、`theme.rs`、`hub.rs`）仍須宣告 `#![forbid(unsafe_code)]`。
   - **每個 `unsafe` 區塊上方必須附帶 `// SAFETY: ...` 註解**，明確說明前置不變條件與資源生命週期保證（無例外）。
2. **禁止在正式路徑 Panic**：
   - Workspace 強制 `clippy::unwrap_used = "deny"`、`clippy::expect_used = "warn"`（CI `-D warnings` 視同錯誤）、`clippy::panic = "deny"`、`clippy::dbg_macro = "deny"`。
   - 僅於 `#[cfg(test)]` 單元測試中透過 `clippy.toml` 允許 `.unwrap()` / `.expect()`。
3. **資源生命週期與 RAII**：
   - 所有 Win32 `HWND`、`HANDLE`、PDH Query、`GetIfTable2` MIB 表（`FreeMibTable`）、COM 介面與 DComp 資源皆須以 `Drop` RAII 封裝，並建立本機 Handle / GDI / USER 物件數量自我監控（配合 7×24 耐久測試）。

---

## 2. 執行緒與事件迴圈模型（Threading & Event Loop）

嚴禁在 UI 執行緒執行任何可能阻塞的系統查詢或網路 I/O：

```mermaid
flowchart LR
    UI["UI 執行緒（單執行緒）\nWin32 訊息迴圈 + D2D/DComp\n+ WASM 沙盒執行（Fuel + Epoch）"]
    TEL["遙測與 I/O 工作執行緒\nPDH / GetIfTable2 / ICMP / WLAN / HTTP 代理"]
    TIMER["單一合併計時器\nCreateWaitableTimerEx + Tolerance"]
    WAKE["排程器\nrequest-wakeup(at-ms)"]

    TIMER --> TEL
    WAKE --> UI
    TEL -- "按權限遮罩之分段快照 + PostMessage(WM_APP_TELEMETRY)" --> UI
```

1. **UI 執行緒（單執行緒）**：負責 Win32 訊息迴圈、Direct2D（單執行緒 Factory）與 DirectComposition `Commit()`，以及受 Fuel + Epoch 雙重限額保護的 WASM 小工具呼叫。
2. **遙測與 I/O 工作執行緒**：所有系統採集（PDH、`GetIfTable2`、Wi-Fi、ICMP Ping、白名單 HTTP 代理）均於背景執行緒非同步執行，透過 `PostMessage(WM_APP_TELEMETRY)` 將快照投遞回 UI 執行緒。
3. **單一合併計時器（Coalesced Timer）**：所有週期性遙測對齊至單一喚醒點（`CreateWaitableTimerEx` / `SetCoalescableTimer` 搭配容忍度），並支援**依頻道獨立設定最小採集間隔**（如 CPU 1s、磁碟容量 30s）。
4. **定點喚醒（`request-wakeup(at-ms)`）**：時鐘、番茄鐘、倒數計時類小工具透過精準時間點喚醒，不強迫跟隨 1 秒全局輪詢。
5. **系統的巢狀訊息迴圈不能停住桌面**：
   - 右鍵選單與系統匣選單（`TrackPopupMenuEx`）在自己的短期執行緒上顯示（`deskkit-desktop/src/popup_menu.rs`），結果送回 UI 執行緒；不得在 UI 執行緒直接呼叫。
   - 管理中心的移動、縮放、標題列系統選單與檔案選擇視窗由系統自己跑迴圈：只在這段期間以計時器推進桌面影格（`manager_center/modal_ticks.rs`），結束時立即移除計時器，平常不多醒來。
   - 桌面小工具的右鍵選單由主迴圈與 `DesktopTick` 共用 `widget_menu_host.rs`；桌面上的變更以 `ManagerHostEvent::PollDesktopRequest` 交給開著的管理中心，不得被它的下一次變更蓋回去。
   - 卡片與系統匣開啟的文字輸入框在自己的執行緒上顯示（`manager_center/sheet.rs`、`card_dialogs.rs`），UI 執行緒不得等待輸入；套用前要確認對象還在桌面上。
   - 改變桌面的系統匣指令只在 `tray_commands.rs` 處理，主迴圈與 `DesktopTick` 共用。只有結束與登出留在佇列（先關閉管理中心再寫入資料），安裝要求與「檢查更新」由管理中心自己查詢。

---

## 3. Windows 桌面宿主層守則（目標：Windows 11 22H2+）

1. **作業系統支援策略**：
   - **正式放棄 Windows 10**（已於 2025-10 結束支援、消費者 ESU 於 2026-10 到期），最低支援 **Windows 11 22H2 / 23H2**，主力驗證 **Windows 11 24H2+ (Build 26100 / 26300+)**，大幅降低 DWM 降級與舊版 `WorkerW` 維護成本。
2. **不影響桌面圖標最高原則**：
   - 每個小工具為獨立邊框透明視窗（`WS_POPUP | WS_CLIPSIBLINGS`、`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`），禁止常駐全螢幕透明覆蓋層。
   - **圓角透明角落 100% 透傳**：必須在 `WM_NCHITTEST` 中依圓角矩形幾何對角落區域回傳 `HTTRANSPARENT`（或使用區域裁切），確保圓角外的透明像素絕不攔截桌面點擊與框選。
3. **Z-Order、DPI 與桌面偵測細節**：
   - `WM_WINDOWPOSCHANGING` 必須先檢查 `SWP_NOZORDER` 旗標，避免每次純位移都強制改寫 Z-Order。
   - `WM_DPICHANGED` 必須套用 `lParam` 建議 `RECT` 呼叫 `SetWindowPos`，並同步通知渲染層重建/縮放 `IDCompositionSurface`。
   - 桌面宿主掛載策略**以實際偵測到的視窗階層（`Progman` / `SHELLDLL_DefView` / `WorkerW`）為準**，OS Build 版本號僅作診斷日誌，降低 Insider 版本異動風險。
4. **單一網格真相來源與持久化格式**：
   - 網格基礎常數（DIP）**唯一定義於 `deskkit-common`**；`deskkit-desktop` 僅乘上螢幕 DPI 換算實體像素，嚴禁兩處重複定義。
   - 佈局配置檔案一律儲存「**螢幕拓撲指紋（EDID）+ 邏輯網格座標（DIP）**」，絕不儲存實體像素座標。
5. **單螢幕獨立全螢幕休眠**：
   - 改以 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` + `MonitorFromWindow` 判定前景全螢幕視窗所在螢幕，達成**單螢幕獨立休眠**（主螢幕玩全螢幕遊戲時，副螢幕小工具不受無謂凍結）。
6. **合法存取桌面圖標與系統事件自癒**：
   - 僅透過 Shell COM（`IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）取得圖標位置；**嚴禁**跨行程記憶體注入 `explorer.exe`。
   - 監聽 `TaskbarCreated`、`WM_DISPLAYCHANGE`、`WM_SETTINGCHANGE`（含 `SPI_SETDESKWALLPAPER` 與 `SPI_GETHIGHCONTRAST`）、`WM_WTSSESSION_CHANGE`、`WM_POWERBROADCAST`。

---

## 4. 原生 GPU 渲染、毛玻璃方案與無障礙守則

1. **毛玻璃主方案：自模糊桌布快取（Wallpaper Blur Cache）為主、DWM Backdrop 為輔**：
   - 由於 Windows DWM Acrylic/Mica 在 `WS_EX_NOACTIVATE` 非作用中視窗常退回純色，且 `DWMWCP_ROUND`（~8px）與自繪 20 DIP 圓角衝突，改採「**小工具背後只會是桌布**」之原生最優解：
     1. 透過 `IDesktopWallpaper` 讀取各螢幕桌布與擺放模式。
     2. 以 WIC 解碼縮小後，透過 Direct2D / DComp Gaussian Blur **每次換桌布僅運算一次**，生成各螢幕共享模糊底圖。
     3. 各小工具依自身螢幕座標裁切底圖，拖移時僅更新裁切偏移；遇動態桌布（如 Wallpaper Engine / 幻燈片）優雅降級半透明純色。
     4. **Tinted 桌布取色主題**直接重用此桌布管線。
   - Phase 0 `P0-02` 須完成「DWM Backdrop vs 自模糊桌布」實機對照後最終定案。
2. **渲染管線：採 `IDCompositionDevice3` + `IDCompositionSurface`**：
   - 捨棄「每視窗一個 `SwapChain` + 阻塞式 `Present(1)`」（避免 10 個小工具逐一等 VSync 阻塞 UI 執行緒達 ~160ms）。
   - 改用 `IDCompositionSurface::BeginDraw(dirtyRect)` 支援**局部髒矩形更新**，所有變動小工具畫完後於幀尾統一呼叫**單次全域 `IDCompositionDevice::Commit()`**。
   - 快取 `IDWriteTextFormat`、`ID2D1SolidColorBrush`、`IDWriteTypography` 與 `TaffyTree`，禁止每幀重複配置。
3. **真實文字量測與裝置遺失自癒**：
   - Taffy 排版強制透過 `compute_layout_with_measure` 結合 `IDWriteTextLayout::GetMetrics` 量測文字寬高（杜絕 HStack 內文字寬度塌陷為 0）。
   - 明確區分 `RenderError::DeviceLost`（`D2DERR_RECREATE_TARGET` / `DXGI_ERROR_DEVICE_REMOVED`），觸發時完整重建 `SharedGpuDevice` 與全部 Surface。
4. **常駐與非常駐 UI 的務實界線**：
   - **常駐桌面小工具渲染**：嚴禁使用 WebView2 / Electron，100% 原生 Direct2D / DirectComposition。
   - **非常駐互動 UI**（設定面板、小工具庫、便條文字輸入框）：允許採用 Windows 標準控制項（Win32 `EDIT`/RichEdit 或按需啟動、**用完即關**的 WinUI 3 視窗），避免重造 IME/TSF/游標/選取/無障礙輪子且不影響常駐記憶體。
5. **無障礙與視覺一致**：
   - 所有即時數字一律啟用 DirectWrite `DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES`（`tnum`）。
   - 每個小工具視窗須實作 **UI Automation Provider**（`WM_GETOBJECT` → `IRawElementProviderSimple`），將 `UiNode`（含 `accessible-label`）映射為 UIA 樹供螢幕閱讀器朗讀。
   - 監測 `SPI_GETHIGHCONTRAST` 並提供 `ThemeMode::HighContrast`。

---

## 5. 效能預算與量測規範（Hard SLAs）

效能紅線須明確區分量測口徑（**Private Bytes** 為主、**Working Set** 輔助）、量測條件（冷啟動完成後靜置 60 秒；10 個小工具基準組合 = 3×系統使用量 + 2×網路 + 2×時鐘 + 2×磁碟 + 1×電池，每秒更新）：

| 指標 | WASM AOT (`.cwasm`) 模式紅線 | 可信原生除錯模式紅線 | 備註 |
| :--- | :---: | :---: | :--- |
| **冷啟動至首幀顯示** | `< 200 ms` | `< 120 ms` | 正式版不載入 Cranelift JIT |
| **常駐記憶體 Private Bytes（1 個 / 10 個）** | `< 18 MB` / `< 38 MB` | `< 12 MB` / `< 25 MB` | 不含非常駐設定視窗 |
| **一般待機平均 CPU（1s 合併計時器）** | `< 0.3%` | `< 0.2%` | 桌面無互動狀態 |
| **單螢幕全螢幕遊戲 / 鎖屏 / 遮擋** | **`0.0%` CPU & GPU** | **`0.0%` CPU & GPU** | 僅針對受影響螢幕暫停 |
| **拖移流暢度** | 鎖定螢幕原生刷新率（120/240Hz） | 鎖定螢幕原生刷新率 | DComp Transform 零重繪 |

---

## 6. 集中式遙測與權限強制實施守則

1. **網速精準採集規範**：
   - `GetIfTable2` 必須檢查 `InterfaceAndOperStatusFlags`（保留 `HardwareInterface`、排除 `FilterInterface`），杜絕 NDIS LWF 篩選介面造成流量重複加倍。
   - 必須以 **`InterfaceLuid` 為 Key 逐介面計算流量差值**，避免介面增減時產生虛假尖峰或歸零。
   - 主網卡判定改用 `GetBestRoute2`（預設路由 / 具預設閘道介面），取代「累計流量最大者」。
2. **分段快照與權限遮罩**：
   - `TelemetrySnapshot` 改為依頻道分段之結構（`Option<CpuSnapshot>`、`Option<MemorySnapshot>` 等）；`TelemetryHub` 推送給每個小工具前，必須依其 `manifest.toml` 已核准權限**過濾/遮罩**，未授權欄位一律為 `None`。
   - `RingBuffer<T, N>` 統一置於 `deskkit-common` 並提供零配置 `iter()`，禁止在各小工具重複手寫。
3. **免管理員權限預設與 Package Identity**：
   - 主程式永遠以標準使用者（Non-Admin）執行，嚴禁內嵌 `WinRing0x64.sys`。
   - Phase 1 起規劃 **MSIX / Sparse Package Identity**，確保 `StartupTask` 開機自啟、Toast 通知與 WinRT 系統 API（日曆、藍牙等）原生可用。

---

## 7. 原生 SDK（WIT 0.2）、AOT 預編譯與安全沙盒守則

1. **WIT 為唯一真相來源（真正的 Dogfooding）**：
   - `wit/widget.wit` 升級為 **v0.2 扁平 UI 樹契約**（以 `list<ui-node>` 取代 `tree-json: string`，消除每個小工具內嵌 `serde_json` 的體積與 Fuel 開銷）。
   - `deskkit-sdk` 提供 `export_widget!` 巨集：編譯至 `wasm32-wasip2` 時由 `wit-bindgen` 輸出標準 WASM Component；原生目標僅保留 `--trusted-native` 除錯/測試通道。
   - **官方基礎小工具預設一律透過 WASM Component 載入執行**。
2. **AOT 預編譯（`.cwasm`）與無 JIT 正式版**：
   - `wgt pack` 或安裝時透過 `Engine::precompile_component` 編譯為 `.cwasm`；正式版宿主關閉 `wasmtime` 的 `cranelift` feature，僅啟用 `runtime` 透過 `Component::deserialize` 毫秒載入。
3. **雙重時間/記憶體防護與可恢復熔斷**：
   - 同時啟用 **Fuel 計量**（指令步數上限）與 **`epoch_interruption`**（牆鐘時間上限），並調校 `Config::memory_reservation` / `memory_guard_size` 配合 8 MiB 硬上限。
   - 熔斷器具備**冷卻後半開（Half-Open）重試**與「使用者手動重新啟用」能力，避免單次偶發錯誤導致永久停用。
4. **Manifest 強型別、權限確認與資源隔離**：
   - `refresh.mode`、`permissions.filesystem` 改為強型別 Enum；`version`/`min_host_version` 採 `semver` 驗證；`permissions.telemetry` 必須通過合法頻道註冊表檢查（拒絕未知權限名稱）。
   - 安裝第三方小工具時顯示「權限確認對話框」；執行期強制隔離資料夾、KV 儲存配額與單一小工具網路流量上限。
5. **配置原子化寫入與當機診斷**：
   - 設定檔採 `.tmp` 校驗後原子替換並保留 3 份備份；內建本機 `MiniDumpWriteDump` 當機轉儲（預設不上傳，由使用者手動匯出回報）。
