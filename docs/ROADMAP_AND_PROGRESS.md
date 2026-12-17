# DeskKit 開發進度表與里程碑（Roadmap & Progress — v2.0 審核校正版）

> 專案路線：**路線 A（Rust + Direct2D/`IDCompositionSurface` + 自模糊桌布 + WASM Component Model AOT `.cwasm` 雙軌 SDK）**  
> 目標平台：**Windows 11 22H2+**（已放棄 Windows 10）  
> 最後更新：2026-12-12（`0.2.0`：安全與可靠性強化、管理中心鍵盤與無障礙、小工具庫，見文末 2026-12-12 更新；尚未完成項目的詳細計畫見 [`FUTURE_PLAN.md`](./FUTURE_PLAN.md)）。前次 2026-12-11（官方套件現為 21 個；小工具插件化、管理中心改版、文件與發佈流程、後續計畫見文末三則 2026-12-11 更新）。前次 2026-12-09（修復管理中心顯示期間桌面小工具自動歸位與落點預覽失效之阻塞迴圈 Bug；新增官方「天氣預報 (`BW-07`)」與「媒體正在播放 (`BW-06`, Win11 SMTC)」兩款 WASM AOT 套件，共計 13 個官方套件；全面擴充舊有 10 款小工具的 `2×2`/`4×2`/`4×4`/`6×4` 尺寸與多元顯示風格／圖表組合；並完成 13 套件全量實機效能壓測與 150% DPI 視覺驗收）  
> 總體狀態：**Stage 0.0 完成；Phase 0 完成 95%（`Win+D` 實機通過，待實機確認框選桌面圖標）；Phase 1 進度約 93%（核心架構、非阻塞管理中心、拖移落點預覽、懸停微互動、UIA 無障礙、系統事件自癒、沙盒隔離與官方獨立 WASM AOT 套件皆已實機基準通過；官方套件目前共 21 個）；Phase 2 提前推進至 68%（`IFolderView` 合法圖標避讓、Sonoma 前景自動淡化、`Ctrl+Alt+P` 快速偷看、EDID 拓撲、省電降頻、以及 `BW-06` SMTC 媒體與 `BW-07` 天氣預報均已落地）**

---

## 總體進度儀表板

| 階段 | 目標摘要 | 預估週期 | 狀態 | 實際完成度 |
| :--- | :--- | :---: | :---: | :---: |
| **Stage 0.0：專案治理與環境** | Workspace、守則 v2、架構藍圖、本機 Rust/MSVC 工具鏈、GitHub Actions CI 與 `cargo-deny` | 1 天 | 完成 | 100% |
| **Phase 0：高風險技術驗證 PoC** | 修正基礎缺陷 → 實機視窗與點擊透傳 → 毛玻璃定案 → 執行緒/遙測實測 → 真 WASM Component AOT 閉環 → 效能基線 | 2–3 週 | 進行中（`Win+D` 已實機驗證通過，待確認框選圖標） | **95%** |
| **Phase 1：MVP 核心引擎版** | MSIX/Sparse 身分、佈局持久化（EDID+DIP+Schema 遷移）、系統匣與 macOS 毛玻璃管理中心、自由拖移磁吸、21 個官方獨立 WASM 套件、UIA 無障礙、權限確認、沙盒隔離與健康診斷 | 5–7 週 | 進行中（核心架構與自癒機制已完成；待補 MSIX 套件身分與 Smart Stack 互動） | **90%** |
| **Phase 2：成熟產品打磨 v1.0** | `IFolderView` 合法圖標避讓、UIA 螢幕閱讀器驗證、Sonoma 淡出/單色化、P1 媒體/天氣小工具、數位簽章、增量更新 | 5–6 週 | 進行中（`IFolderView` 合法避讓、EDID 拓撲、省電自適應、Apple HIG 視覺/動畫、`BW-04b` 無線電量、`BW-06` SMTC 媒體與 `BW-07` 天氣預報已提前落地） | **68%** |
| **Phase 3：開放 SDK 生態 v1.5–v2.0** | `wgt dev` 多尺寸預覽與快照測試、多語言 WASM 範本、`VectorCanvas`、套件市集與權限確認、選配硬體溫度服務 | 持續演進 | 未開始 | 0% |

---

## Stage 0.0：專案治理與環境建置（已完成）

- [x] `S0-01` 建立 Rust Cargo Workspace（儲存庫根目錄，不綁定任何本機路徑）與多 crate 邊界
- [x] `S0-02` 撰寫並依審核報告升級開發技術守則 v2.0（[ENGINEERING_STANDARDS.md](./ENGINEERING_STANDARDS.md)）與基礎架構藍圖（[ARCHITECTURE.md](./ARCHITECTURE.md)）
- [x] `S0-03` 撰寫並升級通用開發準則 v2.0（[GENERAL_GUIDELINES.md](./GENERAL_GUIDELINES.md) 與 `AGENTS.md`）
- [x] `S0-04` 建立並依審核報告修訂開發內容確認表（[SCOPE_CHECKLIST.md](./SCOPE_CHECKLIST.md)）
- [x] `S0-05` 建立並依審核報告修訂基礎小工具確認表（[BASE_WIDGETS_CHECKLIST.md](./BASE_WIDGETS_CHECKLIST.md)）
- [x] `S0-06` 建立 GitHub 私人儲存庫並完成本機 Rust `1.100.1` + MSVC + `check-all.ps1` 四關零警告驗證
- [x] `S0-07` 建立 GitHub Actions（`windows-latest`）CI 工作流（`.github/workflows/ci.yml`，含 `check-all.ps1`、全部官方套件（目前 21 個）`wasm32-wasip2` AOT 建置、`--dry-run` 冒煙測試、`cargo-deny` 與 `dependabot.yml`）

---

## Phase 0：高風險技術驗證 PoC（按風險由高到低排序，DoD 未全過絕不打勾）

> **核心原則**：Phase 0 的目的是排除「可能讓整條路線 A 翻盤」的技術風險。全部 7 項 DoD 必須實測通過，才允許進入 Phase 1。

```mermaid
flowchart LR
    P00["P0-00 修正已發現基礎缺陷"] --> P01["P0-01 實機視窗 PoC\nDComp Surface + Win+D + 透傳"]
    P01 --> P02["P0-02 毛玻璃方案實機定案\n自模糊桌布 vs DWM Backdrop"]
    P01 --> P03["P0-03 執行緒模型 + 合併計時器\n+ 精準遙測實機比對"]
    P02 --> P04["P0-04 真 WASM Component 閉環\nwit-bindgen + AOT .cwasm"]
    P03 --> P04
    P04 --> P05["P0-05 WIT 0.2 扁平 UI 樹\n+ Button/Image + Host API"]
    P05 --> P06["P0-06 WASM AOT 效能基線實測"]
```

- [x] `P0-00` **修正審核發現之既有程式碼基礎缺陷**（已實作並通過 `check-all.ps1` 26 項測試）
  - 統一網格 DIP 單一真相來源於 `deskkit-common`（`72 DIP` + `16 DIP` 間距完全精確對應 160/336/512），並將零配置 `RingBuffer` 移至 `deskkit-common`
  - 修正 `deskkit-telemetry`：`GetIfTable2` 排除 NDIS LWF 篩選介面、改以 `InterfaceLuid` 逐介面算差值、改以 `GetBestRoute2` 選主網卡並取本機 IPv4、`MibIfTableGuard` RAII 化、補齊 CPU 頻率與 `// SAFETY:` 註解
  - 修正 `deskkit-desktop`：`WM_WINDOWPOSCHANGING` 檢查 `SWP_NOZORDER`、`WM_DPICHANGED` 套用建議 `RECT` 並觸發 Surface Resize、修正 `WindowCreationFailed` 錯誤型別、桌面偵測改以實際視窗階層為準
  - 修正 `deskkit-common`：`Manifest` 強型別化（`RefreshMode` / `FilesystemPermission` Enum + `semver::Version` + `KNOWN_TELEMETRY_CHANNELS` 註冊表驗證）
  - 修正 `widgets/*`：4×4 Sparkline 尺寸正確追蹤 dirty、統一二進位 `KiB/s`/`MiB/s` 與十進位 `Kbps`/`Mbps` 標示
- [ ] `P0-01` **實機桌面視窗與輸入透傳 PoC**（實機 `Win+D` 不消失已由使用者驗證通過；待最終確認框選桌面圖標後打勾）
  - 已重構為 `IDCompositionDesktopDevice` + `IDCompositionSurface`（單次全域 `Commit()`、零 VSync 阻塞）
  - 已實作圓角外透明區 `WM_NCHITTEST` → `HTTRANSPARENT`（含純幾何與 WARP 離屏像素 alpha==0 自動測試）
  - 已於 `deskkit-app` 啟動真實 Win11 26300 多視窗桌面宿主並完成雙擊直接啟動、`--debug` 診斷模式與 `Win+D` 實機驗證；待確認框選桌面圖標完全不受阻擋
- [x] `P0-02` **毛玻璃方案實機對照定案與 GPU 健壯性**（定案：**自模糊桌布 + 1/4 降採樣磁碟快取**）
  - 已實作 `IDesktopWallpaper` + WIC 1/4 降採樣 + Direct2D `GaussianBlur` + 本機磁碟快取（熱啟動 `< 2 ms`），實機對照 DWM Acrylic 視覺與記憶體後正式定案
  - 已導入 Taffy `compute_layout_with_measure` + DirectWrite `GetMetrics` 真實文字量測、共享 `PaintResourceCache`（字型/筆刷/`TaffyTree` 快取）、`ID2D1LinearGradientBrush` 漸層折線、`RenderError::DeviceLost` 重建與 WARP 離屏 PNG 自動測試
- [x] `P0-03` **執行緒模型、合併計時器與遙測實機比對**
  - 已落實獨立 `TelemetryWorker` 背景工作執行緒 + `CreateWaitableTimerExW` / `SetWaitableTimerEx` 合併計時器 + 頻道獨立最小間隔 + `PostMessageW(WM_APP_TELEMETRY)` + UI 執行緒 `MsgWaitForMultipleObjects` 零忙等迴圈
  - 已實作分段 `MaskedTelemetryBatch` 權限遮罩推送與單螢幕獨立全螢幕偵測（`MonitorFromWindow` + `GetMonitorInfoW`）
- [x] `P0-04` **真正 WASM Component Model 與 AOT (`.cwasm`) 端對端閉環**
  - 已實作 `deskkit-sdk::export_widget!` 巨集與 `wit/widget.wit` v0.2 Guest 綁定；3 個官方小工具（`system-usage` 108 KiB、`network-status` 106 KiB、`clock` 81 KiB）皆已編譯為真實 `wasm32-wasip2` Component 並經 `wgt pack` 預編譯為 `.cwasm`
  - 已升級 `deskkit-runtime` 至 `wasmtime 51.0` Component Model + 零權限 WASI p2 + AOT `Component::deserialize`（純零 JIT 版 `deskkit-app.exe` 僅 `4.3 MiB`）+ Fuel/Epoch 雙保護 + 共享元件快取 + 半開熔斷器
- [x] `P0-05` **WIT 0.2 契約升級（扁平 UI 樹與完整原語 / Host API）**
  - 以扁平 `list<ui-node>` 取代 `tree-json: string`，實作 `VStack`/`HStack`/`Grid`/`Spacer`/`Text`/`RingGauge`/`ArcGauge`/`ProgressBar`/雙線漸層自動縮放 `Sparkline`/`Button`/`Image` 與 `accessible-label`、Host API（KV 配額、白名單 HTTP、喚醒、語系）
- [x] `P0-06` **WASM AOT 模式效能基線實測報告**（Win11 Build 26300 / 4-core 8 GiB 實機 3 輪優化後實測）
  - 純零 JIT WASM AOT（自模糊桌布磁碟快取）：冷啟動 **86.1 ms（1 個）/ 137.4 ms（10 個）**（SLA `< 200 ms`）、Private Bytes **16.62 MiB（1 個）/ 32.21 MiB（10 個）**（SLA `< 18 / < 38 MiB`）、待機 CPU **0.065%（1 個）/ 0.416%（10 個 @ 4 核心）**、WASM `on-render` **17–28 μs (p50)**、Handles/GDI/USER 零洩漏（GDI = `0`）

---

## Phase 1：MVP 核心引擎版（5–7 週）

- [ ] `P1-01` **Package Identity 與佈局持久化定型**：
  - [x] 佈局檔案以「螢幕 EDID 硬體拓撲指紋 + DIP 網格座標」原子化寫入（Schema v2 自動遷移 v1、`.tmp` 校驗 + 輪替保留 3 份 `.bak.1..3` 備份 + 損毀自動復原）於 `%LOCALAPPDATA%\DeskKit\layout.json`
  - [ ] MSIX / Sparse Package 身分（待簽章與打包階段導入）
- [ ] `P1-02` **自由拖移、網格磁吸與鎖定模式**：
  - [x] 編輯模式下左鍵平滑零重繪拖移（`> 5px` 區分點擊與拖移）、**即時 Apple 風格半透明圓角落點預覽框（`DropPreviewWindow`）**、放開自動網格磁吸與防重疊、臨界阻尼彈簧滑移歸位、定位後自動刷新自模糊桌布裁切並原子化存檔，支援按鈕懸停微回饋與鎖定/解鎖防誤拖
  - [ ] 小工具堆疊（Smart Stack 完整互動；資料結構 `SmartStackGroup`、`WM_MOUSEWHEEL` 滾輪訊號與右側 Apple 垂直頁碼點渲染已預先落地）
- [x] `P1-03` **系統匣圖示、全域快捷鍵、系統事件自癒與非常駐「DeskKit 管理中心」**：
  - [x] `Shell_NotifyIconW` 系統匣圖示（左鍵直接開啟管理中心、右鍵快捷選單）、`Ctrl+Alt+H` 全域「暫時隱藏所有小工具」快捷鍵、`WM_DISPLAYCHANGE` 多螢幕/解析度自動適配、`TaskbarCreated` (`explorer.exe` 重啟) 自動重新掛載、`WM_SETTINGCHANGE`（桌布熱更新/高對比切換）、`WM_WTSSESSION_CHANGE`（鎖屏 0% 休眠）、`WM_POWERBROADCAST`（喚醒重建遙測控制代碼 + 省電降頻）、`WM_DEVICECHANGE`（無線週邊熱插拔刷新）
  - [x] **非常駐 macOS 風格毛玻璃動畫「DeskKit 管理中心」**（Direct2D + `IDCompositionSurface` + Win11 DWM Acrylic 毛玻璃與圓角陰影、紅黃綠視窗燈號、側邊欄滑動膠囊、macOS 綠色撥動開關、滑動式 Segmented Control、分頁淡入切換、關閉即銷毀零常駐記憶體）：已升級為非阻塞 `PeekMessageW` + `ManagerHostEvent::DesktopTick` 訊息迴圈，管理中心開啟期間桌面小工具之拖移落點預覽、彈簧自動歸位、遙測同步與點擊互動均 100% 即時運作
- [x] `P1-04` 首次啟動引導（`onboarding_completed` 自動初始化佈局與提示）與第三方小工具「權限安裝確認對話框」（`show_permission_consent_dialog`，預設焦點「否」需使用者明確同意）
- [ ] `P1-05` 正式實作首批 P0 小工具與擴充獨立套件（全走 WASM Component AOT，現有 21 個獨立套件，零主程式硬編碼相依）：
  - [x] `BW-01` 系統使用量（CPU/RAM/頻率/60s Sparkline + PDH GPU Engine 與 DXGI VRAM）
  - [x] `BW-02` 網路狀態（LUID 逐介面網速/雙線 Sparkline/單位與隱私切換/**一鍵剪貼簿複製 IP**；Win11 24H2 Wi-Fi 定位權限引導待補）
  - [x] `BW-03` 磁碟儲存空間（`GetLogicalDrives` + `GetDiskFreeSpaceExW` 30s 獨立間隔、`disk.space` 權限遮罩、低空間語意警示與總容量摘要；PDH 磁碟讀寫 I/O 待補）
  - [x] `BW-04a` / `BW-04b` 本機電池健康狀態與無線週邊裝置電量監控（本機電量/充電/省電/剩餘時間/`IOCTL_BATTERY_QUERY_INFORMATION` 設計與滿電容量/健康度/循環次數 + 獨立 `widget-device-battery` 套件與免廠商套件純 Rust 採集 Bluetooth `DEVPKEY_Bluetooth_Battery`、Xbox `XInput`、標準 HID / Logitech `HID++ 2.0` 協定解析，60 秒低頻快取 + 熱插拔刷新、`<= 15%` 紅警與充電 `⚡` 標示）
  - [x] `BW-05` 時鐘 / 世界時鐘（對照 MiniDock 新增秒數顯示切換、2000–2100 精準農曆與天干地支/生肖紀年）
  - [x] `BW-08` 快速便條 / 待辦清單（對照 MiniDock 速記與待辦：桌面直接點擊打勾、非常駐 Win32 `EDIT` 中文輸入框新增、清除已完成並原子持久化）
  - [x] `BW-09` 專注番茄鐘 / 倒數計時器（對照 MiniDock 專注與計時工具：25m 專注 / 5m 短休 / 15m 長休、開始/暫停/重置、完成次數統計，暫停時 0% 重繪）
  - [x] `BW-11` / `BW-13` / `BW-14` / AI 用量監控：日曆（`widget-calendar`）、多裝置 Core Audio 混音與系統快速動作中心（`widget-quick-actions`）、AI 用量監控（`widget-ai-usage`；2026-12-11 起改為一律登入後顯示官方用量，真實帳號尚未實機驗證，見 `BASE_WIDGETS_CHECKLIST.md`）
  - **Phase 1 實機基準複測（2026-12-09，純零 JIT WASM AOT）**：8 小工具實機冷啟動優化由 `235.99 ms` → **`113.74 ms`**（-51.8%）；1 小工具 Private Bytes **`10.24 MiB`**、CPU **`0.156%`**、Handles `257 -> 257` / GDI `0 -> 0`；10 小工具冷啟動 **`98.88–114.39 ms`**、Private Bytes **`25.54 MiB`**（SLA `< 38 MiB`）、WASM `on-render` **`22–28 μs` (p50)**、GDI `0 -> 0` / USER `14 -> 14` 零洩漏
- [x] `P1-06` 補齊 UI Automation Provider 基礎骨架（`uia.rs`：`WM_GETOBJECT` → `IRawElementProviderSimple`，自動匯總 `FlatUiNode::accessible_label`）與 `ThemeMode::HighContrast` 系統自動偵測（`SPI_GETHIGHCONTRAST` + `WM_SETTINGCHANGE`）
- [x] `P1-07` 本機 `MiniDumpWriteDump` 當機轉儲、Handle/GDI/USER 自我監控與第三方沙盒隔離配額（`health_monitor.rs` + `isolation.rs`：每小工具持久化原子 KV 64 KiB 配額、隔離資料目錄 4 MiB 防穿越配額、HTTP 網域白名單 + 防 SSRF + 滑動視窗流量限額與熔斷隔離錯誤卡片手動重試）

---

## Phase 2：成熟產品打磨與正式版 v1.0（5–6 週）

- [x] `P2-01` `IFolderView` 合法桌面圖標位置感知與自動避讓放置（已全面重構 `desktop_icons.rs` 為 100% 公開 Shell COM `IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`，零跨行程記憶體操作）
- [ ] `P2-02` 多螢幕拓撲深度強化（已落地 `EnumDisplayMonitors` + `GetDpiForMonitor` + 硬體 EDID 指紋 + `WM_DISPLAYCHANGE` 跨螢幕拖移 DPI 自適應與 **`Ctrl+Alt+P` 快速偷看 Peek 置頂快捷鍵**；待補 `IVirtualDesktopManager` 虛擬桌面釘選）
- [x] `P2-03` macOS 級視覺打磨：Tinted 桌布取色主題、臨界阻尼彈簧物理動畫、選配「**前景視窗開啟時自動淡化／單色化，回到桌面恢復（macOS Sonoma 行為）**」、0% 儀表圓環零殘點與管理中心雙半透明覆蓋捲軸
- [ ] `P2-04` 實作 P1 基礎小工具：
  - **無線週邊裝置電量監控（`BW-04b`，參考 [krisgfx9/Wireless-Device-Battery-Monitor](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)）**：純 Rust 免廠商套件支援 Logitech HID++ 1.0/2.0、Razer/SteelSeries/Corsair/HyperX/DualSense HID Feature Reports、Xbox XInput、BLE GATT 與 BLE 廣播耳機電量（60s 低頻輪詢 + 喚醒/插拔即時刷新、`<= 15%` 低電量紅警與充電圖示，不支援裝置誠實標示）
  - [x] **媒體正在播放（`BW-06`，`com.deskkit.media-player`）**：透過 Win11 原生 WinRT SMTC（`GlobalSystemMediaTransportControlsSessionManager`）讀取 Spotify / Apple Music / Chrome / Edge 等播放曲目、創作者、專輯與進度軸，支援上一首 / 播放暫停 / 下一首控制與 4 種尺寸（`2×2`/`4×2`/`4×4`/`6×4`）× 3 種風格（經典／極簡／錄音室混音）
  - [x] **天氣預報（`BW-07`，`com.deskkit.weather`）**：透過背景原生 WinHTTP 同步 Open-Meteo 公開即時氣溫與 5 日預報（零 UI 阻塞、無網路時離線降級預覽），支援自訂中英文城市、攝氏／華氏與 4 種尺寸 × 3 種資訊密度風格
  - [ ] App / 捷徑啟動器（待補）
  - [ ] **2026-12-10 小工具擴充（已實作、單元測試與離屏預覽通過；未實機常駐驗證，故不打勾）**：
    - 新增 3 個官方套件（共 21 個）：記憶體（`BW-23`）、倒數日（`BW-24`）、時間進度（`BW-25`）
    - `BW-18`～`BW-21` 新增 `display_style` 顯示風格（走勢／圓環／核心格線／比例橫條），預設值維持原版面
    - 宿主提供本機時區（`[refresh] local_time = true` → `host_tz_offset_min`）；時鐘不再固定假設 UTC+8
    - 渲染效能：儀表彈簧動畫期間排版快取命中（不重跑 Taffy 與 DirectWrite 量測）、動畫器逐幀零節點複製、定點喚醒（`host_request_wakeup`：倒數日與時間進度每分鐘才跨越一次 WASM 邊界；主迴圈只在一秒內有預約時才對齊整秒）
    - 獨立評審後修正：UTC+12 以上時區日期誤判、倒數日「天時分」數字矛盾、1970 年前日期與無效日期處理、記憶體走勢改為 30 分鐘自動刻度、逐核心風格多核心溢出、儀表比例非有限值導致動畫不收斂、日光節約切換後 1 秒內更新
    - **量測現況（不作為基線）**：`--benchmark --widgets 10 --seconds 15` 於 4 核心無實體 GPU 的 VM、純 AOT 建置跑兩次：待機 CPU 0.21%／0.26%，冷啟動 223／289 ms（超出 200 ms SLA），Private Bytes 38.7／39.5 MiB（略超 38 MiB SLA）。量測時機器上另有工作在跑，且沒有改動前的對照組，**無法判定冷啟動與記憶體超標是否為本批次造成**。`--benchmark` 走獨立的迴圈，量不到主迴圈的喚醒排程，定點喚醒的實際效益未量測。本表先前的實機基線數字未更新
  - **13 套件實機效能基線（2026-12-09，純零 JIT WASM AOT）**：冷啟動 **`165.92 ms`**（SLA `< 200 ms`）、Private Bytes **`39.61 MiB`（13 套件，平均 3.05 MiB/個）**、待機 CPU **`0.049%`**（SLA `< 0.3%`）、WASM `on-render` **`43 μs` (p50) / `79 μs` (p95)**、Handles `338 -> 338` / GDI `0 -> 0` / USER `18 -> 18` 零洩漏
- [ ] `P2-05` 完整多語系（繁中/英/簡中/日）、完整螢幕閱讀器（Narrator/NVDA）UIA 驗證、7×24 小時耐久壓測
- [ ] `P2-06` 正式打包（MSIX Microsoft Store + 官網獨立安裝包與增量自動更新）與 Azure Trusted Signing 數位簽章

### 2026-12-11 更新：小工具插件化、互不重疊、多解析度適配、AI 用量改版

- **插件化（可自由增刪、可由第三方開發）**
  - 啟用清單改為明確清單（`layout.json` schema v3）：空清單就是不顯示任何小工具，不再「空清單 = 全部啟用」。首次啟動只擺上時鐘、系統使用量、天氣，其餘由使用者在管理中心啟用。v2 佈局檔若啟用清單為空會重新進入首次啟動。
  - 內建小工具也能移除（記入 `removed_bundled` 隱藏清單，可在「套件與診斷」頁還原）；使用者安裝的套件移除時刪除其套件目錄。安裝第三方套件後立即啟用。
  - `wgt new` 產生可在任意目錄獨立建置的專案（`--sdk` / `DESKKIT_SDK_DIR`）；新增 `wgt build [--install]` 一步完成編譯、AOT 與打包。開發者文件：`docs/WIDGET_DEVELOPMENT.md`。
  - 已驗證：在原始碼目錄外以 `wgt new` + `wgt build` 建立第三方小工具，並以 `deskkit-app --packages-dir <dist> --dry-run` 與 `--audit-layout` 於沙盒載入、排版通過。**未驗證**：經管理中心 UI 實際安裝／移除／還原的操作流程（僅編譯與單元測試）。`P3-01`（`dev` 即時預覽、簽章、Golden Image）與 `P3-02` 仍未完成。
- **小工具彼此、與桌面圖示互不重疊**
  - 根因：找不到空位時舊程式會退回一個重疊的位置（含圖示所在的左上角）；加上「空清單 = 全部啟用」，1470×875 的桌面被 13–21 個小工具塞滿。
  - 現在所有放置路徑（啟動、啟用、改尺寸、拖移放開、重設佈局、螢幕變更、圖示移動）共用同一個嚴格放置函式：只回傳完全位於工作區內、且不與任何小工具或圖示格重疊的位置；找不到就**不顯示**該小工具，管理中心標示原因，每 5 秒重試。拖移放開處沒有空位時回到原位。
  - 桌面圖示的佔用範圍改為整個圖示格（圖示＋文字標籤，由 `IFolderView` 的格距與圖示大小換算），不再只算圖示圖像。
  - 已驗證：15 種解析度 × 11 種縮放比的單元測試矩陣（放滿桌面後兩兩不相交、不碰圖示、不出界）、多螢幕溢位與放滿後拒絕的測試。實機啟動（1470×875 @ 100%、6 個桌面圖示、以隔離的資料目錄載入原本存有 12 個小工具的佈局）：11 個依存檔位置顯示，實際視窗矩形兩兩不相交、不碰圖示格、不出界；放不下的 4×4 天氣未顯示並每 5 秒重試。**未驗證**：實機拖移、圖示移動後的避讓與多螢幕熱插拔。
- **多解析度／縮放比適配**
  - 修正：小螢幕（邏輯解析度低於 1024×720）會縮小網格，但視窗內容仍以原始 DPI 繪製，內容被裁切。現在卡片以「有效縮放比」（量化到 1/8）同時決定視窗像素與繪製 DPI。
  - 新增 `deskkit-app --audit-layout [目錄]`：回報每個螢幕的有效縮放比與可用格數，並以實際 DirectWrite 量測稽核全部套件 × 尺寸 × 樣式。結果（2026-12-11，示意資料，205 個版面）：跑版 0 處、內容偏緊 0 處、省略號截斷 3 處（電池 2×2 的長裝置名稱）。過程中修正：倒數日 4×2「精確」樣式最後一行超出卡片；31 處文字列被壓縮 1–2 DIP 的版面——根因在排版引擎（直欄中的文字可被壓縮行高，而同欄的圓環、走勢圖沒有先讓出高度），已改為直欄文字不壓縮；其後稽核新增「內容吃進卡片內距」檢查，再找到並調整 8 個內容真的過高的版面（處理序排行長條、磁碟活動、處理器核心、網路狀態精簡、股票 4×4、倒數日精確）。
  - 版面以 DIP 計算、與解析度無關，因此內容稽核只需做一次；各縮放比（100%–300%）另輸出 PNG 抽樣目視。**未驗證**：未實際切換這台電腦的解析度或縮放比，也沒有在第二台螢幕上實機觀察；實機僅有 1470×875 @ 100% 一種環境。
- **管理中心圓角外的方形底色**：原因是視窗使用 DWM 系統背景材質（鋪滿整個矩形視窗）並依賴 DWM 系統圓角（半徑固定 8 DIP，遠端桌面下甚至不套用），而內容自繪 16 DIP 圓角，兩者之間露出一圈方形底色。已改為關閉系統材質與系統圓角、圓角外保持透明、底色改為不透明。以 `--open-manager` 實機開啟並放大截圖四角確認（遠端桌面工作階段、深色主題）。取捨：管理中心不再有毛玻璃，也沒有系統陰影（陰影已於下一節以獨立陰影視窗補回）。**未驗證**：非遠端桌面的本機顯示、淺色主題。
- **AI 用量**：移除手動輸入與本機檔同步，一律登入後顯示官方已用量、剩餘量與重置時間（詳見 `BASE_WIDGETS_CHECKLIST.md`）。

### 2026-12-11 更新（二）：管理中心改以 `Windows.UI.Composition` 承載，版面依 macOS「系統設定」重做

- **承載層**（`crates/deskkit-render/src/composition_host.rs`，僅用於非常駐的管理中心；常駐桌面小工具仍是 `IDCompositionSurface`）：
  - 內容仍以 Direct2D 繪製，目標改為 `CompositionDrawingSurface`；16 DIP 圓角由合成器的幾何裁切處理，圓角外完全透明。
  - 陰影是另一個滑鼠完全穿透、不搶焦點的視窗（卡片視窗的擁有者，永遠緊貼其下），卡片範圍內挖空；視窗外的點擊會落到後方程式。前一版「沒有陰影」的取捨已解除。
  - 進場（96% → 100% 縮放加淡入，280 ms）與退場（140 ms）由合成器執行緒推進，不逐幀重繪內容。
  - 合成器建立失敗時退回原本的 `DirectComposition` 表面（無陰影）。
- **版面**：移除底部列、「關閉」按鈕與側邊欄品牌區（以左上角紅色按鈕或 Esc 關閉）；頁面標題與視窗按鈕同一水平線；群組標題移到卡片外；列內標題靠左、控制項靠右；字重只在頁面標題與群組標題用粗體；按鈕、分段控制、開關、數字增減器全部縮為 macOS 設定頁的尺寸；側邊欄所有列同高（28 DIP），顯示中的小工具以列尾綠點標示，不再用褪色表示停用；「套件與診斷」的已安裝清單改為點擊進入該小工具設定頁（啟用開關只留在各小工具頁）；捲軸只在捲動時出現。
- **連帶調整**：AI 用量、時鐘的部分設定說明文字精簡；六個小工具的 `accent_color` 改色以避免側邊欄相鄰圖示撞色（只影響管理中心圖示）。數字設定的標籤若以括號結尾（如「更新間隔（分鐘）」），管理中心會把括號內文字當作單位顯示在數值後。
- **獨立評審**：每一輪都交給不知道前一輪結論的獨立評審，只看實機截圖、依 Apple 設計語言評分，共 6 輪。分數由深色 5.5／淺色 4 升到深色 8.5／淺色 8；最後三輪的結論都是「一眼看不出不是 Apple 設計」，淺色主題細看仍看得出來。評審指出再往上的主要障礙是字型：系統繁中字型只有 Regular 與 Bold，沒有 Semibold。
- **已實測**（遠端桌面工作階段、1470×875 @ 100%、深色與淺色主題，以 `--open-manager` 開啟並截圖）：圓角外透明、各分頁版面、分頁切換、主題切換、紅色按鈕關閉後宿主繼續執行。
- **未驗證**：
  - 側邊欄材質（視窗後方內容的模糊）：此工作階段取樣到的後方內容是純黑，無法確認實機上是否有模糊效果。因此淺色主題的側邊欄固定不透明，深色主題為 80% 不透明；實機若同樣是純黑，深色側邊欄只會略暗，不影響閱讀。
  - 拖移標題列移動視窗（陰影視窗同步移動）、高 DPI 與多螢幕下的陰影位置、非遠端桌面的本機顯示、進出場動畫的實際觀感（截圖無法呈現）。
  - 經管理中心 UI 安裝／移除／還原套件的流程（與前一節相同，仍未實測）。

---

## Phase 3：開放 SDK 生態與進階能力（v1.5 – v2.0）

- [ ] `P3-01` 完整 `wgt` CLI 工具鏈：`init`、`dev`（獨立多尺寸 `2×2`/`4×2`/`4×4` + 深淺色即時預覽視窗 + 效能分析器）、`pack`（AOT `.cwasm` + 簽章）、`test`（WARP 離屏 PNG Golden Image 快照測試）
- [ ] `P3-02` 凍結 `wit/widget.wit` `1.0.0`，發布 Rust / C++ / TypeScript (AssemblyScript) / C# 編譯至 `wasm32-wasip2` 官方範本與開發者文件
- [ ] `P3-03` `VectorCanvas` 向量繪圖逃生艙 API（支援指針時鐘、自訂儀表、音訊頻譜）
- [ ] `P3-04` 社群小工具市集、套件 Ed25519 數位簽章驗簽、佈局匯出/匯入（`.widgetlayout`）與多情境模式
- [ ] `P3-05` 延伸小工具（日曆、照片相框、音訊切換、系統快速動作、GitHub/RSS 範例、選配簽章硬體溫度/風扇服務）

---

## 2026-12-11 更新（三）：文件、發佈流程與後續計畫

### 本次完成

- **文件**：重寫 `README.md`（安裝、使用、建置、專案結構）；新增 `docs/SDK_GUIDE.md`（SDK、Manifest、`wgt` 參考）；
  `docs/WIDGET_DEVELOPMENT.md` 增加開發守則與發佈前檢查清單；新增 `docs/RELEASING.md`、`CHANGELOG.md`、`LICENSE-MIT`、`LICENSE-APACHE`。
  文件已依程式現況修正：第三方小工具目前**不能連網**（`http-fetch` 一律回傳錯誤）、`.cwasm` 載入時沒有簽章驗證。
- **發佈流程**：`scripts/package-release.ps1`（打包 zip 與 SHA-256）、`scripts/install.ps1`（下載、校驗、安裝、更新、選配登入自動啟動）、
  `scripts/uninstall.ps1`、`.github/workflows/release.yml`（推送 `v*` 標籤自動發佈）。
- **`.cwasm` 可攜性**：預編譯改為固定指令集基準（SSE4.2 / POPCNT），不再採用建置機器偵測到的 CPU 擴充指令集。
  否則在 CI 或開發機上打包的小工具拿到較舊的 CPU 上可能載入失敗。
- **驗證狀態**：見本節末「發佈流程驗證紀錄」。

### 獨立審查提出的改進項目（2026-12-11）

由一位未參與開發的獨立審查者唯讀檢視文件與程式碼後提出（未建置、未執行）。
標記：［證］= 審查者讀程式碼或文件確認；［推］= 推論，尚待確認。工作量 S / M / L。
部分項目已有程式，各項後方以「狀態：」註明（依據為程式碼與 `git log`）；打勾須等實測通過，故仍全部不打勾。

#### 短期（下一個版本，`0.2.0`）

安全（優先於其他項目）：

- [ ] `R-01` **`.cwasm` 等於原生碼，載入前沒有任何驗證**［證］（M）：`component_host.rs` 對套件內的 `widget.cwasm` 直接 `Component::deserialize`，
  而文件教使用者互傳套件資料夾；偽造的 `.cwasm` 可繞過整個沙盒。改為套件發佈 `widget.wasm`，安裝時在本機預編譯並記錄雜湊，載入前比對。
  狀態：已實作並實測：`--dry-run` 實際載入受信任與未受信任的 `.cwasm`（`f35a8b0` 提交說明），偽造 `.cwasm` 在反序列化前被拒有單元測試。
  仍缺：管理中心安裝流程的實機操作（見 `R-12`）、發行者簽章（`R-30`）。
- [ ] `R-02` **`open_uri` 權限等於宿主私有動作通道**［證］（M）：`deskkit-action://` 分派不檢查小工具身分，任何宣告 `open_uri` 的小工具都能鎖定工作站、
  控制媒體、切換音訊裝置，並可經 `devices/copy-report` 在沒有 `clipboard_write` 的情況下寫剪貼簿。每個宿主動作改為對應獨立的 Manifest 權限並列在同意視窗。
  狀態：已實作、未實機驗證（`f35a8b0`：`[permissions].host_actions` 逐項權限，沙盒與宿主分派兩處檢查；`open_uri` 只剩外部連結，
  並可用 `open_uri_domains` 限制目的地、以正式 URL 解析器比對）。仍缺：實際點擊各宿主動作與外部連結的實機測試。
- [ ] `R-03` **行事曆動作未綁定小工具身分**［推］（S）：`deskkit-connect` 的 `calendar::handle` 不檢查 `widget_id`；先確認權杖是否依小工具隔離，再補身分檢查。
  狀態：已實作、未實機驗證（`f35a8b0`：權杖與快取依小工具 ID 隔離，行事曆動作需 `calendar.sync` / `calendar.accounts`）。仍缺：以真實帳號連結與同步的測試。
- [ ] `R-04` **實作真正的 `http-fetch`，官方連網小工具改走沙盒**［證］（L）：目前天氣、股市、行事曆、AI 用量由宿主原生程式碼連網後把結果塞進設定鍵，
  同意視窗看不到連網行為、第三方做不出連網小工具，也不符合「官方與第三方同一條管線」的底線。需非同步、網域白名單、配額。
- [ ] `R-05` **SSRF 檢查改為解析 IP 後判斷**［證］（S）：目前只做字串比對，未擋私有網段、IPv6 私有位址、轉址與 DNS rebinding。須在 `R-04` 上線前完成。
  狀態：部分完成、未實機驗證（未提交：`deskkit_common::net_guard` 供宿主原生連線共用——url crate 解析、只允許 https、解析 DNS 後拒絕
  本機／私有／link-local／CGNAT／多播／ULA／對映位址，WinHTTP 自動轉址關閉、逐次檢查最多 3 次；使用者安裝套件的連線設定不採用 Manifest 預設值）。
  仍缺：未釘選檢查過的 IP（WinHTTP 會重新解析，DNS rebinding 僅靠 TLS 憑證驗證緩解）；沙盒 `http-fetch`（`R-04`）仍停用，
  `is_blocked_ssrf_host` 未改用 `net_guard`；以真實 ICS 網址的實機同步未測。
- [ ] `R-06` **`min_host_version` 只解析、不比對**［證］（S）：載入與安裝時比對宿主版本；Manifest 另加 WIT 介面版本欄位。
  狀態：已實作、未實機驗證（`f35a8b0`：安裝、探索與載入時比對 `min_host_version` 與 `widget.wit_version`，有單元測試）。仍缺：以實際的新版套件裝到舊版宿主的操作測試。

可靠性與日常使用：

- [ ] `R-07` **主程式單一實例保護**［證］（S）：重複啟動會出現兩套視窗並同時寫 `layout.json`。
- [ ] `R-08` **登入時自動啟動的開關**［證］（S）：`SC-24` 列為 P0 但程式內沒有；目前只有安裝腳本的 `-Autostart`。在管理中心加開關。
  狀態：已實作、未實機驗證（`c05da99`：管理中心開關寫 HKCU `Run`；`c978bde` 起讀取 Windows「啟動」設定，被停用時開關顯示關閉並提供設定頁按鈕）。
  仍缺：實際點擊開關、登出再登入確認會自動啟動。
- [ ] `R-09` **正常模式的輪替日誌與「匯出診斷包」**［證］（S）：現在只有 `--debug` 才寫檔，且只追加不輪替。
  狀態：已實作、未實機驗證（`c05da99`：1 MiB × 5 輪替日誌、背景寫入、匯出診斷資料夾並遮蔽個資）。仍缺：長時間執行後的輪替與匯出結果的實機檢查。
- [ ] `R-10` **補齊 `// SAFETY:` 註解並以 Clippy 強制**［證，啟發式估計約 80 處］（M）：集中在 `manager_center.rs`、`painter.rs`、`icons_actions.rs`、
  `manager_dialog.rs`；CI 加 `clippy::undocumented_unsafe_blocks`。
- [ ] `R-11` **文件與程式不一致的數字**［證］（S）：`SandboxLimits` 註解寫 epoch 每 tick 5 ms／共 50 ms，實際為 100 ms × 10 = 1 秒；
  本檔檔頭的套件數與 `S0-01` 的路徑過期；`GENERAL_GUIDELINES` 承諾的 `wasm-tools validate`、`cargo-machete` 不在 CI。
  狀態：已實作、未實機驗證（`c05da99`：修正文件與註解中的數字與路徑）。仍缺：未確認 `wasm-tools validate`、`cargo-machete` 是否已加入 CI。
- [ ] `R-12` **管理中心安裝／移除／還原流程實機測試**［證：本檔自述未驗證］（S）：列為發版前必過的實機測試清單。
- [ ] `R-13` **重建效能基線**［證：本檔 2026-12-10 自述］（M）：冷啟動與 Private Bytes 最新量測超出 SLA 且沒有對照組；
  讓 `--benchmark` 走真實主迴圈、結果輸出 JSON、CI 做趨勢比對。
- [ ] `R-14` **第一次實際發佈並在乾淨的 Windows 11 上安裝**（S）：`release.yml` 尚未在 GitHub Actions 上跑過。

#### 中期

- [ ] `R-15` **拆解超大檔案與函式**［證］（L）：`deskkit-app/src/main.rs` 與 `manager_center.rs` 各約 4000 行，`run_live_desktop_host` 約 900 行。
- [ ] `R-16` **補測試**［證］（L）：宿主動作分派與權限、熔斷後恢復、`DeviceLost` 重建、佈局檔損毀復原、管理中心互動目前都沒有測試。
  狀態：已實作、未實機驗證（部分）：已有宿主動作分派與權限、熔斷器（短／長視窗、半開探測）、小工具 KV 損毀由備份還原、
  管理中心點擊判定（按下／放開）與縮放改變版面的單元測試。仍缺：`DeviceLost` 重建、`layout.json` 損毀復原、管理中心實際滑鼠操作的自動化測試。
  補充（未提交）：新增小工具 ID 別名（結尾點）、`on_render` 輸出上限、太慢的成功呼叫記故障（300 ms 繪製三次後熔斷）、
  設定檔截斷由 `.bak` 還原、版面備份輪替去抖動、鎖定畫面在管理中心開啟期間立即暫停等測試；均為單元測試，未做實機驗證。
- [ ] `R-17` **移除舊的 core-wasm 執行期**［證］（S）：`WasmSandboxRuntime` / `call_i32_hook` 已無使用者。
  狀態：已實作、未實機驗證（`c05da99` 移除；燃料與記憶體上限測試於 `fa79574` 以元件宿主重新補上）。
- [ ] `R-18` **小工具清單改為掃描 `widgets/*`**［證］（S）：目前寫死在 `Cargo.toml`、`check-all.ps1`、`build-widgets-aot.ps1` 三處。
- [ ] `R-19` **SDK 型別化設定與資料 API**［證］（M）：設定以字串傳入、各小工具自行解析；`id()` 與 Manifest 重複。提供型別化設定、derive 或 schema 產生器、測試輔助工具。
- [ ] `R-20` **`wgt dev` / `wgt test` / 單檔套件格式**［證］（L）：監看檔案的多尺寸深淺色預覽、離屏 PNG 快照測試、`.dkwidget` 單檔；`--audit-layout` 搬到 `wgt`。（對應 `P3-01`）
- [ ] `R-21` **發佈 `deskkit-sdk` 到 crates.io 並鎖定工具鏈版本**［證］（M）：目前開發者須複製整份原始碼；`rust-toolchain.toml` 為浮動的 `stable`。
- [ ] `R-22` **多語系**［證］（L）：`locale()` 寫死、`i18n_get` 原樣回傳鍵值，宿主與 Manifest 字串全為繁中。字串資源表、Manifest 多語欄位、跟隨系統語系。（對應 `P2-05`）
- [ ] `R-23` **無障礙**［證］（L）：UIA 只有一個 Pane 名稱，按鈕未暴露；管理中心鍵盤只處理 Esc 與 Enter。實作 Fragment 樹、Invoke pattern、Tab 焦點環，並以 Narrator / NVDA 實測。
  - 進度（2026-12-12）：**已實作並實測：** 以 PowerShell `System.Windows.Automation` 從另一個行程走訪管理中心 UIA 樹（Window → 關閉、側邊欄 Tab 23 個 TabItem、內容 Pane；名稱、ControlType、IsEnabled、IsOffscreen、Pattern 正確），`TogglePattern.Toggle()` 使「鎖定小工具位置」Off→On→Off、`SelectionItemPattern.Select()` 切到「套件與診斷」且內容 Pane 名稱與子節點隨之更新、`FromPoint`／`FocusedElement`／RuntimeId 正常；桌面卡片列出子 Button 並可 `Invoke()`（前景視窗未被搶走）；焦點環預覽圖（深色、淺色、高對比黑）目視確認。鍵盤焦點模型與 UIA 樹建構有單元測試。**仍缺：** 實機鍵盤操作（Tab／方向鍵／Space）只有單元測試、未在真實視窗按鍵實測；Narrator、NVDA、Accessibility Insights 未實測；`Ctrl+Alt+W` 未實機按過；卡片之間沒有鍵盤導覽（刻意取捨：卡片不搶焦點）。
- [ ] `R-24` **單次呼叫牆鐘上限降到文件宣稱的等級**［證上限；卡頓為推論］（M）：WASM 在 UI 執行緒同步執行，上限實為 1 秒；epoch 執行緒在鎖定與睡眠時暫停。
- [ ] `R-25` **行事曆內建公用 OAuth 用戶端（PKCE），機密改走 DPAPI**［證 Manifest；明文存放為推論］（M）：目前要使用者自備 `client_id` / `client_secret`。
- [ ] `R-26` **AI 用量的風險告知、一鍵清除與失效偵測**［證設計；風險為推論］（M）：依賴網頁工作階段，網站改版即失效，尚未以真實帳號驗證。
- [ ] `R-27` **使用者功能缺口**［證］（各 M）：Smart Stack 互動、虛擬桌面釘選（Wave 11G 改為所有桌面顯示＋自我檢查，已實作，待實機；單一桌面釘選暫緩）、App 啟動器（`BW-10`，Wave 11A 已實作，待實機）、佈局匯出／匯入與情境模式（Wave 11E 已實作，待實機）、設定搜尋、小工具庫預覽圖、同一小工具多實例［推］。
  - 小工具庫預覽圖：已實作並實測：debug 建置、暫存 `LOCALAPPDATA` 與信任紀錄副本下，以另一個 PowerShell 行程透過 `System.Windows.Automation` 走訪小工具庫（151 個節點、0 個無名稱；75 個預覽 Button、21 個 Group、1 個 Edit），Invoke 一個未加入的預覽後 0.7 秒內出現新的小工具視窗、該預覽變為「已在桌面」；開啟到第一個畫格 50–105 ms、到 75 張預覽全部完成約 4.3–4.5 秒、記憶體增加約 64 MB（debug）。正式版建置的時間與記憶體、Narrator／NVDA 實際朗讀未實測。
  - 設定搜尋（小工具庫搜尋欄，依名稱／說明／套件 ID 篩選）：已實作、未實機驗證（注音、倉頡輸入法與 `Ctrl+F`／直接打字／`Esc` 只有單元測試與預覽圖，未在實機操作）。
- [ ] `R-28` **實機驗證矩陣**［證：`BASE_WIDGETS_CHECKLIST.md`］（M）：`BW-18`～`BW-25`、實體顯示卡、多螢幕熱插拔、高 DPI、非遠端桌面顯示、框選桌面圖示（`P0-01`），逐項安排環境。

#### 長期

- [ ] `R-29` **MSIX / Sparse 身分、Azure Trusted Signing、應用程式內自動更新與回滾**［證：`P1-01`、`P2-06`］（L）。
- [ ] `R-30` **套件簽章與市集**（L）：Ed25519 發行者簽章、撤銷清單、權限變更時重新徵求同意。依賴 `R-01`。（對應 `P3-04`）
- [ ] `R-31` **凍結 WIT 1.0 與非 Rust 語言範本**（L）：`@since` 標註、舊版 guest 對新版 host 的相容性測試矩陣、C++ / TS / C# 範本。（對應 `P3-02`）
- [ ] `R-32` **`VectorCanvas` 與更豐富的 UI 原語**（L）。（對應 `P3-03`）
- [ ] `R-33` **當機後安全模式與選擇加入的診斷回報**［證：只有本機 minidump］（M）。
- [ ] `R-34` **7×24 耐久測試與自動化效能回歸**［證：`P2-05`］（M）。
- [ ] `R-35` **ARM64 版本**（M）：目前只建置 x64。

#### 建議順序

1. `R-01`（`.cwasm` 信任）：沙盒模型唯一的全面性破口，而且文件正在鼓勵使用者互傳套件。對外公開發佈之前應先完成。
2. `R-02`、`R-03`（宿主動作權限化）：同意視窗與實際能力不符，修改範圍小、風險降低大。
3. `R-14`（第一次實際發佈）與 `R-12`（安裝流程實測）：讓 CI 與發佈流程在真實環境跑過。
4. `R-04`、`R-05`（真正的 `http-fetch`）：同時解決同源管線、第三方無法連網、權限不透明三件事。
5. `R-13`（效能基線）：專案的核心賣點是效能 SLA，目前處於超標且無對照組的狀態。

### 發佈流程驗證紀錄（2026-12-11）

- **已實測（本機，Windows 11 組建 26300，x64）**：
  - `package-release.ps1` 完整建置並打包：`DeskKit-0.1.0-windows-x64.zip` 11.6 MB，含 21 個小工具套件；打包後的 `deskkit-app.exe --dry-run` 載入並驗證全部 21 個套件。
  - `install.ps1`：以 `-ZipPath` 從 zip 安裝、從解壓縮資料夾安裝、對既有安裝再裝一次（更新），皆以 `-InstallDir` 指向暫存目錄、`-NoLaunch` 執行；安裝後的主程式 `--dry-run` 通過，開始功能表捷徑與移除登錄項目有建立。
  - `uninstall.ps1`：安裝目錄、捷徑、登錄項目皆移除。
  - 過程中修正：在安裝目錄內執行 `install.ps1` 會把自己當成來源而失敗（且已先刪掉 `packages`）；現在這種情況改為下載最新版。
  - 固定指令集基準後，`deskkit-runtime` 單元測試（7 個）通過，重新預編譯的 21 個套件由無 JIT 主程式載入通過。
- **已實測（GitHub，2026-12-11）**：
  - PR #1 的 CI 首次在 GitHub Actions 執行並通過（`check-all.ps1`、全部套件 AOT、無 JIT `--dry-run`、`cargo-deny`）。過程中修正兩個從未在 CI 上跑過才出現的問題：`cargo-deny` action 只能在 Linux 執行；工作區內部路徑相依被判為萬用字元版本（全部 crate 標為 `publish = false` 並開啟 `allow-wildcard-paths`）。
  - 推送 `v0.1.0` 標籤後 `release.yml` 全部步驟成功，Release 含 zip、`.sha256`、`install.ps1`、`uninstall.ps1`。
  - 以 `install.ps1`（帶 `GITHUB_TOKEN`）從該 Release 查詢版本、下載、SHA-256 校驗、安裝到暫存目錄；**在 GitHub runner 上預編譯的 21 個 `.cwasm` 於本機載入通過**（`--dry-run`），之後移除乾淨。
- **未驗證**：
  - 匿名下載與 `irm … | iex` 一行安裝：儲存庫為私人，匿名存取被拒，無法測試。SHA-256 不符時中止的分支也未實際觸發過。
  - `-Autostart`、安裝後實際啟動（未加 `-NoLaunch`）、預設安裝位置 `%LOCALAPPDATA%\Programs\DeskKit`、「設定 → 應用程式」內的移除按鈕。
  - 在另一台電腦（尤其是較舊的 CPU）載入本機打包的 `.cwasm`；沒有乾淨的 Windows 11 環境可測。
  - 儲存庫目前為私人，外部使用者無法下載（見 `docs/RELEASING.md`）。

---

## 2026-12-12 更新：`0.2.0`（安全與可靠性強化、管理中心鍵盤與無障礙、小工具庫）

本次開發採「開發 → 驗收 → 獨立評審」循環，共九批變更、四輪獨立評審（總分 5.3 → 6.1 → 6.0 → 6.1，滿分 10 = 與 Apple 同級）。各 `R-xx` 項目的狀態已在上文逐項加註；**本次沒有任何項目因此打勾**，理由是多數變更只有單元測試與離屏預覽，沒有實機驗收。尚未完成的項目、做法與排程集中寫在 [`FUTURE_PLAN.md`](./FUTURE_PLAN.md)。

- **已實作並在本機以自動化測試驗證**（逐 crate 執行 `cargo test`；`--dry-run` 載入 21 個套件並通過信任驗證；`--audit-layout` 205 個版面跑版 0、偏緊 0、截斷 0）：
  - `.cwasm` 信任驗證（雜湊綁定 Manifest）、逐項宿主動作權限與使用者手勢限制、外部連結網域白名單、安裝同意面板。
  - 小工具 ID 逐段驗證（擋尾點別名與 Windows 裝置名）、繪製輸出上限、慢呼叫計入熔斷、宿主連線的位址檢查與轉址逐跳檢查、使用者安裝套件的連線設定不採用 Manifest 預設值。
  - 版面與設定檔的同步原子寫入、設定檔備份與截斷回復、版面備份輪替去抖動、KV 備份與損毀回復。
  - 單一實例、開機自動啟動、輪替日誌、診斷匯出、正常結束（`--quit`、登出與關機訊息）、雙視窗熔斷器。
  - 管理中心：首次啟動歡迎卡、右鍵選單、可復原的移除、自動深淺色、高對比、鍵盤巡覽、UI Automation、小工具庫與即時縮圖、搜尋、設定預覽。
- **由獨立審查者以除錯版實機量測**（隔離的資料夾、單一 2560×1392 螢幕、3 個預設小工具；**不可對照 SLA**）：冷啟動 450–573 ms；Private Bytes 基線 29.9 MiB、管理中心開啟 89.2 MiB、關閉 45 秒後 37.9 MiB；閒置 60 秒 CPU 203 ms；`--quit` 約 1.1 秒正常結束；管理中心 UIA 樹 153 個節點可操作。
- **未驗證**：
  - 正式版建置下的冷啟動、記憶體與閒置 CPU（`R-13` 未完成）。
  - 真實鍵盤操作、輸入法、Narrator／NVDA 朗讀、右鍵選單與系統匣選單的實機互動、即時主題切換。
  - 真實的登出與關機、管理中心開啟時鎖定螢幕或休眠、Explorer 重啟、GPU 裝置遺失、多螢幕與 DPI 切換。
  - 從管理中心安裝、移除、復原第三方套件的圖形流程；`uninstall.ps1` 完整執行；從 `0.1.0` 升級。
  - `scripts\check-all.ps1` 在開發機（8 GB 記憶體）無法跑完，本次以逐 crate 指令代替。
- **已知未完成**（詳見 `FUTURE_PLAN.md` 第 3 節）：模態迴圈中登出時的同步存檔、高對比進度條與螢幕閱讀器細節、小工具庫縮圖尺寸與對齊、「解除安裝」用詞統一。

---

## 2026-12-15 更新：`0.2.1` 打磨（小工具色調自訂、Apple 級向量圖示與三輪獨立審查收斂）

本次開發嚴格執行「開發 → 獨立審查 → 修正 → 複審」三輪循環（三輪皆派出全新獨立審查代理實地讀碼並像素檢視 150% DPI 離屏截圖，10 分 = Apple macOS Sequoia 原生標準）：**Round 1 `5.96` → Round 2 `7.54` → Round 3 `8.04 / 10`**（UI/UX **8.6**、性能 **8.5**、品質 **8.4**、使用者體驗 **7.4**、功能 **7.3**；0 個 P0、0 個本任務範圍內 P1）。**本次同樣不對需實機驗證的 DoD 打勾**，所有實測範圍誠實記錄如下：

- **已實作並通過單元測試、Clippy（`-D warnings`）、`--audit-layout`（205 個版面 0 跑版／0 偏緊／0 截斷）與 150% DPI 離屏視覺驗證**：
  - **小工具色調自訂（全域＋單一卡片覆寫）**：
    - 純資料模型 `crates/deskkit-common/src/tone.rs`（`#![forbid(unsafe_code)]`，11 顆 Apple 精選色盤、整數量化色相／飽和度／著色強度／玻璃不透明度、`GRAPHITE_MAX_SATURATION_PCT = 6`、`0°/360°` 快取正規化，向下相容 `layout.json`）。
    - `ThemePalette::apply_widget_tone`（淺色／深色／桌布著色單調無死區與連續強度曲線、高對比永不覆寫）與 `ThemePalette::apply_sonoma_fade` 高對比雙層防護。
    - 管理中心「外觀與螢幕」全域色調群組與單一小工具「卡片色調（跟隨全域／自訂）」覆寫群組（純邏輯分離於 `#![forbid(unsafe_code)]` `tone_model.rs`；精選色盤含淺色原色深灰中心點、未啟用柔化色相光譜滑桿、著色強度與玻璃不透明度滑桿、即時桌布毛玻璃預覽卡與「還原預設」列；小工具設定頁頂端加入柔和桌布漸層預覽舞台）。
    - **零卡頓調色熱路徑**：滑鼠拖曳與鍵盤長按方向鍵皆走純記憶體 `ManagerHostEvent::TonePreview`（零磁碟 I/O、零 `fsync`、零 `on_config_changed`、桌面卡片以 `last_painted_tone` 重用 `last_nodes` 零 WASM 純 GPU 重繪、拖曳中暫停 `pump_thumbnails`）；放開按鍵／滑鼠或失焦／關閉視窗才落盤一次；`LiveChange` 改為 `config_dirty` 精準寫檔；`ThumbInstance::cached_nodes` 改為 `HashMap<(WidgetSize, ThemeMode), Vec<FlatUiNode>>` 使小工具庫切換色調免重跑 WASM。
    - **無障礙完整化**：色調滑桿升級為 UIA `Role::Slider`（`UIA_SliderControlTypeId`）並實作 `IRangeValueProvider` 與 `UIA_RangeValueValuePropertyId` 事件；色盤改用 `CompactOutset` 焦點環（24.0 < 25.5 DIP 零重疊）。
  - **Apple SF Symbols 向量圖示重繪與表面語境化**：
    - 導入顯式 `IconSurface { high_contrast, light_surface }`：`icons_weather.rs` 改採單一封閉三次貝茲平滑雲朵（零圓形接縫）、深色與自訂色調卡片維持潔白雲色、淺色卡採沉穩銀灰雲色（杜絕白底白雲）、高對比模式強制單色且 `cloud_sun` 以空心太陽環分離層次；刪除 `icons.rs` 208 行不可達天氣死碼。
    - 重繪 5 枚 20 DIP 側邊欄徽章圖示（`ram` 三顆粒 DIMM + 缺口金手指、`disk_io` SSD + 完整雙翼 `↓↑`、`devices` 等筆重空心筆電＋手機、`gpu` L 型 PCIe 檔板＋三葉渦輪、`flame` 不對稱鏤空火舌）與圓角播放鍵、`arrow.clockwise` 重整鈕、Studio Display 與 3D 套件方塊。
  - **`0.2.1` 收尾細項（部分落地，待實機最終驗收）**：
    - `FP-02`：高對比進度條改外框軌道、圓環改 1.5 DIP 前景軌道、分段控制雙圈隔離焦點環、高對比常駐捲軸與側邊欄裁切、陰影視窗命名 `DeskKit 視窗陰影`、`uia.rs` `sanitize_accessible_label` 去除 `[cloud]` 等括號標記。
    - `FP-03` / `FP-04`：小工具庫縮圖比例 `0.45 → 0.62`、載入失敗卡直接內嵌「重新安裝…」「解除安裝」按鈕、設定頁預覽卡依選中尺寸自適應、統一「解除安裝」與系統匣外觀／重排用詞。
- **尚未實機驗證（維持未打勾）**：
  - 真實桌面滑鼠／鍵盤拖曳色調滑桿之實測影格率與 ETW 磁碟寫入驗證、Narrator／NVDA 實機朗讀 UIA Slider `RangeValue`、`FP-01` 登出同步存檔、`FP-05` 發行安裝腳本實測，以及 `0.3.0`～`1.0.0` 跨里程碑項目（詳見 `FUTURE_PLAN.md`）。

## 2026-12-16 更新：Wave 6 穩定與效能（部分完成）

本次開發執行「開發 → 獨立審查 → 修正」三輪循環（每輪皆派出全新獨立審查代理實地讀碼並逐像素檢視 150% DPI 離屏截圖）。第三輪評分：程式碼品質 8.7、性能 8.9、UI/UX 8.6，皆通過且無 P1。詳見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 6 三輪獨立審查」。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`）、`--dry-run`、`--audit-layout`（355 個版面 0 跑版）與離屏視覺驗證**：
  - `FP-18` 當機復原：原生例外傾印與當機紀錄、Windows 自動重新啟動、工作階段標記判斷、管理中心復原說明、連續 3 次意外結束進入安全模式（逐一載入、可疑小工具標示、觀察期）。
  - `FP-13` 部分：桌面圖示監看移到背景執行緒。
  - `FP-14` 部分：遙測執行緒全程一條、就地調整頻道；結束時先存檔再停執行緒。
  - `FP-11` 部分：遙測在暫停或無訂閱時取消計時器。
- **尚未實機驗證（維持未打勾）**：
  - [ ] 測試建置故意觸發存取違規後產生 `.dmp`、行程自動重新啟動並顯示提示（`FP-18` DoD）。
  - [ ] 登出、關機、取消登出流程不被誤判為意外結束。
  - [ ] 暫停 `explorer.exe` 時仍可拖移小工具、開啟管理中心（`FP-13` DoD）。
  - [ ] ETW 驗證鎖屏與全部隱藏時的喚醒次數（`FP-11` DoD）。
- **未完成**：A2／`FP-01`（需 `FP-12` 主迴圈重構）、B10／`FP-15` 縮圖成本、`FP-14` 只寫有變更的設定與版面存檔去抖動、`FP-13` 事件驅動追蹤。


## 2026-12-16 更新：Wave 7 同一小工具放多個（`FP-30`，部分完成）

本次開發執行「開發 → 獨立審查 → 修正」兩輪循環（每輪皆派出全新獨立審查代理）。第二輪評分：程式碼品質 8.6、性能 9.1、UI/UX 8.6，皆通過且無 P1。評分與審查紀錄詳見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 7 獨立審查」。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`）、`cargo fmt --check`、`--dry-run`、`--audit-layout`（355 個版面 0 跑版）與離屏視覺驗證**：
  - 實例鍵 `套件 ID#n`（最多 9 個）；設定檔、KV、位置、尺寸／色調／字型、即時資料路由、熔斷器、UI Automation 依實例；信任、程式碼快取、安全模式、類別、行事曆帳號依套件。
  - 管理中心：小工具庫「+」再放一個、側邊欄「X 2」設定頁、移除副本可復原、「桌面上 N 個」；桌面右鍵「再放一個到桌面」。
  - 解除安裝清除所有實例資料，復原時全部放回；移除的副本於下次啟動清除；行事曆權杖換發序列化。
  - 修正 Wave 6 潛在錯誤：安全模式中管理中心的即時變更會把暫停中的小工具移出啟用清單。
- **尚未實機驗證（維持未打勾）**：
  - [ ] 桌面同時放兩個設定不同的天氣，重啟後位置與設定都保留（`FP-30` DoD）。
  - [ ] 移除其中一個不影響另一個；復原後設定完整。
  - [ ] 解除安裝含副本的小工具後復原，所有副本回到桌面。
  - [ ] 兩個行事曆實例同時同步，帳號維持連結。
- **未完成**：`FP-30` 第 6 項（WIT `FrameContext` 實例識別與 SDK 文件，見 `FP-62`）。


## 2026-12-17 更新：Wave 8 Smart Stack（`FP-31`）

本次開發執行「開發 → 獨立審查 → 修正」循環（每輪皆派出全新獨立審查代理），評分與修正紀錄詳見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 8 獨立審查」。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`）、`--dry-run`、`--audit-layout` 與離屏視覺驗證**：
  - 純資料規則 `smart_stack.rs`（清理、同步位置、換成員、疊放、移出）與桌面行為 `stack_desktop.rs`（同一視窗換成員、暫存成員、滾輪／頁碼／右鍵、拖移停留疊放、移出與解散、各堆疊自動輪替）。
  - 頁碼幾何 `deskkit-render::stack_dots`（繪製與點擊共用），頁碼在卡片外側，只在顯示時接收滑鼠。
  - 暫存成員納入 KV 生命週期，同一實例鍵最多一個活沙盒（不變式測試）。
- **尚未實機驗證（維持未打勾）**：
  - [ ] 拖移疊放、滾輪與觸控板切換的手感（停留 380 ms、冷卻 280 ms、回彈）。
  - [ ] 頁碼在各種桌布上的對比，點擊卡片外側頁碼不影響桌面圖示。
  - [ ] 自動輪替在全螢幕、鎖定、睡眠時不喚醒（ETW）。
  - [ ] 來回切換天氣成員不重新連網；結束時暫存成員的資料保存。
- **未完成**：`FP-69`～`FP-88`（復原提示、管理中心堆疊管理、智慧輪替、背景載入等）。


## 2026-12-17 更新：Wave 9 堆疊的復原、管理與頁碼位置（`FP-69`、`FP-70`、`FP-78`、`FP-83` 部分）

細節與新缺口（`FP-90`～`FP-122`）見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 9」。獨立審查第 5 輪通過（程式碼 8.6、效能 8.8、UI/UX 8.6），第 1～5 輪的問題已修正（提示絕不使用 `HWND_TOP`、沒有依附卡片時放在卡片層、Peek 時不顯示，管理中心以成員比對變更並即時同步、復原識別 `op_id`、只比對操作涉及範圍的外部變更、從桌面移除走佇列、提示不置頂而緊貼卡片、管理中心清單版本號等），待下一輪審查。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`，含 `--all-targets`）、`cargo fmt --check`、`--dry-run`、`--audit-layout` 與離屏視覺驗證**：
  - `smart_stack.rs`：`StackOp`／`reduce`／`snapshot_before`／`restore`，疊放、加入、移出、解散、從桌面移除各有「操作後再復原＝原狀」的單元測試。
  - `stack_desktop.rs`：`StackOps` 佇列（轉場、滑移、拖移結束才執行）、復原後重新掛載、提示的內容與位置。
  - `deskkit-render::toast`（版面、位置、時間軸皆為純函式並有測試）、`deskkit-desktop::ToastWindow`（只有圓角本體接收滑鼠，有測試）、`deskkit-app::desktop_toast`。
  - 管理中心「堆疊」群組與 UI Automation 名稱；頁碼左右選擇 `stack_dots::choose_side`（有測試）。
- **尚未實機驗證（維持未打勾）**：
  - [ ] 疊放、移出、解散、從桌面移除後按「復原」，位置、成員順序與最上面的成員完全回到原狀（含多螢幕、150% 縮放）。
  - [ ] 提示出現與消失不影響桌面圖示的點擊與框選（投影外擴邊與圓角外透傳），不搶前景視窗的焦點。
  - [ ] 以 Spy++ 確認提示**不是**置頂視窗、Z 順序緊貼在依附的卡片之上，且桌面宿主與其他小工具視窗的 Z 順序不因提示而改變；開啟其他程式蓋住卡片、或切到管理中心時提示淡出；全螢幕程式在前景時不出現。
  - [ ] 提示依附的卡片被拖移或滑走時提示淡出、在提示上捲動換成員時提示留著；6 秒內「再放一個」同一小工具後按「復原」顯示「無法復原：桌面已有其他變更」。
  - [ ] 管理中心解散被拒絕（桌面上同時移出成員）或沒有空位時，不出現「已解散堆疊 · 復原」，改在群組內說明原因，清單隨即與桌面一致，也不會復原到更早的操作。
  - [ ] 系統「動畫效果」關閉時提示只淡入淡出；提示不蓋住卡片附近的桌面圖示（可放另一側時）。
  - [ ] 從桌面移除堆疊成員、復原沒有空位等沒有依附卡片的提示，以 Spy++ 確認不在其他程式之上（卡片層）；Peek 開啟與結束時提示收起，不留在置頂層。
  - [ ] 管理中心開著時在桌面上疊放／移出，「堆疊」群組隨即更新；在管理中心解散後「已解散堆疊 · 復原」可還原。
  - [ ] 游標停在提示上時暫停倒數；進場 240 ms（位移 6 DIP、縮放 0.97→1）、退場 180 ms（漂移 4 DIP）的手感；深淺色桌布上的對比。
  - [ ] 第一次疊放的說明只出現一次（重啟後不再出現）。
  - [ ] 換頁動畫進行中右鍵「移出堆疊」，動畫結束後確實移出（不被丟掉）。
  - [ ] 管理中心「堆疊」的上移／下移、顯示在最上面、自動輪替、解散即時反映在桌面上。
  - [ ] 最右欄與緊貼另一個堆疊時頁碼畫在左側且點得到。
  - [ ] 提示閒置時 CPU 0%（隱藏後不醒來）；GPU 裝置重建後提示仍能顯示。
- **未完成**：管理中心側邊欄堆疊分組與拖曳排序（`FP-93`）、頁碼襯底依桌布亮度（`FP-83` 其餘）、提示的無障礙（`FP-91`）。

## 2026-12-17 更新：Wave 10 安裝與更新，第 1 部分（`FP-24`、`FP-33`）

威脅模型先於實作：[THREAT_MODEL_UPDATE.md](./THREAT_MODEL_UPDATE.md)。細節與新缺口（`FP-123`～`FP-135`）見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 10」。獨立審查第 1 輪未通過（程式碼 8.0、效能 9.0、安全 8.5、UI/UX 8.4，無 P1），問題已全部修正（換版日誌與 `--recover`、擁有權標記、「已就緒」標記、啟動新版前先寫結果、「軟體更新」卡片、下載進度與取消、略過此版本、版本說明、系統匣「檢查更新…」等）。第 2 輪未通過（程式碼 8.2、效能 8.8、安全 8.4、UI/UX 8.4，無 P1），已修正：復原全程持鎖並驗證安裝目錄、還原失敗保留日誌、完成標記、換版前的資料快照、`swapped` 階段先做就緒檢查、背景執行的啟動復原、網路路徑、「已可安裝」與使用者同意的重新啟動（或結束時安裝）、靠上排版與量測行數的更新卡片等；新缺口 `FP-136`～`FP-140`。第 3 輪未通過（程式碼 8.0、效能 9.0、安全 8.3，一個 P1；UI/UX 8.5 通過），已修正：只有系統匣「結束」才在結束時安裝、腳本等待並清除更新程式的殘留、快照與就緒標記綁定換版、啟動復原移到讀取設定之前、轉圈與不定進度條、高度緩動與交叉淡入淡出、安裝完成的綠色勾號等；新缺口 `FP-141`～`FP-149`。第 4 輪以些微差距未通過（程式碼 8.3、效能 9.0、安全 8.4，無 P1；UI/UX 8.6 通過），已修正：啟動時的復原不搬動執行中的安裝目錄並延到介面就緒才完成、交接日誌與換版前的實例檢查、`*.pre-rollback` 的保存與清理、快照上限不再擋住更新、腳本只處理自己的換版記錄、動畫在看不到時停止與安裝回饋的喚醒計時器等；新缺口 `FP-150`～`FP-155`。第 5 輪 UI/UX 8.8 通過，程式碼 8.4（一個 P2）未通過，已修正：`--recover` 在 DeskKit 執行時不動手、介面就緒約 4 秒後完成換版並有限次重試、標記改名前寫入、復原執行檔固定位置、`*.pre-rollback` 綁定換版、更新期間開啟的請求、高對比勾號與警示標記等；新缺口 `FP-156`。第 6 輪（程式碼 8.3、四個 P2 皆為第 5 輪機制交互）以移除機制為主：拿掉「完成後開啟」標記、一般啟動只在換版日誌存在時才讓位、名稱集中於 `names.rs` 並以測試比對腳本、腳本也處理 `updates\recover\`、快照狀態三種；新缺口 `FP-157`。**第 7 輪通過**（程式碼 8.6、效能 9.0、安全 8.6、UI/UX 8.8，無 P1、P2）；最後的修飾：當機重啟去掉換版旗標、版本號在換版完成時於鎖內更新、只顯示與主程式相符的「已更新到」、復原執行檔路徑先轉絕對路徑再檢查；記錄 `FP-158`～`FP-161`。仍待實機端到端驗證。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`，含 `--all-targets`）、`cargo fmt`、`--dry-run`、`--audit-layout` 與離屏預覽**：
  - `deskkit-common::archive`：硬化的 zip 讀寫（以手工構造的惡意壓縮檔測試路徑穿越、ADS、保留名稱、符號連結、重複名稱、壓縮炸彈、CRC、加密、Zip64、重疊範圍）。
  - `deskkit-connect::updates`：發行資訊解析（釘選網址、拒絕草稿與預發行）、版本比對（拒絕降版）、SHA-256 校驗；以假端點測試「有新版、已最新、離線、雜湊不符」。
  - `deskkit-app::apply_update`（`--apply-update`、`--recover`）：備份、換版、還原；成功、新版啟動失敗或未就緒還原、移入失敗還原、檔案被鎖住、別人的 `.previous` 與安裝目錄、降版與不完整的請求不動任何檔案、結果檔在啟動新版前寫入、換版日誌每個階段的復原決策與停電復原皆有測試。
  - `deskkit-app::updater`：狀態對應到更新列文案（四種假端點情境）、每日自動檢查、偏好設定保存。
  - `deskkit-app::package_file` 與 `wgt pack-dkwidget`：打包／解開往返、只接受 `manifest.toml` + `widget.wasm`、收件匣。
- **尚未實機驗證（維持未打勾）**：
  - [ ] 從已安裝的 v0.5.0 端到端更新到測試版（含 `.sha256` 的 GitHub 發行）：兩次點擊內完成、版面與設定保留、「設定 → 應用程式」的版本號更新。
  - [ ] 新版啟動即失敗時（例如刻意損壞的測試版）自動還原並重新開啟 v0.5.0，下次開啟管理中心顯示「更新沒有完成，已還原為 v…」。
  - [ ] 離線時「檢查更新」顯示「無法連線到更新伺服器」且不卡住管理中心；竄改的安裝包顯示「下載的檔案校驗碼不符」且不安裝。
  - [ ] 自動檢查：啟動 90 秒後、每天最多一次，有新版時只通知一次；關閉開關後不再查詢。
  - [ ] 防毒軟體或檔案總管開著安裝目錄時，換版會重試並在失敗時完整保留舊版。
  - [ ] 執行 `install.ps1` 後雙擊 `.dkwidget`：DeskKit 未執行時啟動並顯示同意面板；已在執行時把管理中心帶到前景並顯示同意面板。
  - [ ] 把 `.dkwidget` 拖到管理中心、按「安裝套件檔…」都顯示同意面板；取消後 `%LOCALAPPDATA%\DeskKit\staging` 沒有殘留。
  - [ ] `uninstall.ps1` 移除檔案關聯與 `.previous`／`.failed-*` 備份（只刪屬於 DeskKit 的）；另一份安裝註冊的關聯保留。
  - [ ] **斷電復原**：換版途中（兩次改名之間）強制關機或結束更新程式，下次登入時 `RunOnce --recover` 把 `.previous` 改回並重新開啟 DeskKit。
  - [ ] **登入時的並行復原**：換版中斷後登入，`RunOnce --recover` 與 DeskKit 自動啟動同時執行，只有一方進行復原、另一方跳過，結果只還原一次。
  - [ ] **還原時一併還原資料快照**：新版改寫版面（或提高結構版本）後被還原，舊版開啟時版面與設定回到換版前，`updates\data-snapshot` 刪除。
  - [ ] **登出、關機與安裝腳本不會順便安裝**：已可安裝時登出或執行 `install.ps1`，DeskKit 直接結束、安裝腳本裝好的版本不被更新程式覆寫或降版；換版中執行 `install.ps1` 會等待或結束更新程式後重新安裝。
  - [ ] **轉圈只在看得到時重畫**：檢查更新時把「軟體更新」卡片捲出畫面，工作管理員中管理中心的 CPU 回到待機水準；開啟「減少動態效果」時轉圈與不定進度條為靜態。
  - [ ] **重新啟動需要同意**：下載校驗後只顯示「v… 已可安裝」，不會自行重新啟動；「重新啟動以更新」、系統匣通知與「稍後」後結束 DeskKit 都會安裝；結束時安裝的新版就緒後自行結束；重新開機後仍顯示「已可安裝」。
  - [ ] **鎖住的檔案**：以其他程式開著安裝目錄內的檔案時更新，換版重試後放棄、舊版完整保留並重新開啟，管理中心顯示「檔案使用中」。
  - [ ] **別人的資料夾**：`install.ps1 -InstallDir` 指向已有其他檔案的資料夾時拒絕安裝；同名但不屬於 DeskKit 的 `.previous` 存在時更新拒絕並不動它。
  - [ ] 新版寫入「已就緒」標記後更新程式才算成功；系統匣「檢查更新…」與點擊更新通知開到「軟體更新」並捲到該卡片。
  - [ ] 拖放、更新檢查期間桌面圖示的點擊與框選不受影響；閒置時 CPU 0%。
- **未完成**：程式碼簽章（`FP-123`）、下載剩餘時間（`FP-126` 其餘部分）、拖放懸停提示（`FP-127`）、檔案關聯即時生效（`FP-128`）、解壓縮器模糊測試（`FP-132`）、套件檔來源（`FP-133`）、回到上一版（`FP-134`）、串流解壓縮（`FP-135`）。

## 2026-12-17 更新：Wave 11 復原提示的後續、虛擬桌面、跟隨系統偏好、小工具庫效能、啟動器、情境與版面匯出／匯入、小工具通知、效能收尾（`BW-10`、`R-27` C6、`FP-34` 通知 API 部分、`FP-75`、`FP-23`、`FP-15` 部分、`SC-08`、`FP-91` 部分、`FP-95`、`FP-97`、`FP-100`、`FP-105`、`FP-110`、`FP-122`、`FP-11`（DoD 未達）、`FP-14`、`FP-13` 部分、`FP-10` 部分）

細節、整合時的調整與新缺口（`FP-11A-*`、`FP-11B-*`、`FP-11C-*`、`FP-11D-*`、`FP-11E-*`、`FP-11F-*`、`FP-11G-*`、`FP-11H-*`）見 [FUTURE_PLAN.md](./FUTURE_PLAN.md) 的「Wave 11」；效能數字見 [PERF_BASELINE.md](./PERF_BASELINE.md)。八條軌（含 11H 效能收尾）各自通過 Fable 獨立審查後整合到 Wave 10 之上。

- **已實作並通過單元測試、工作區 Clippy（`-D warnings`，含 `--all-targets`）、`cargo fmt`、`--dry-run`、`--audit-layout`（含 `--text-scale 150`）與離屏預覽**：
  - 11D：`stack_ops`（`last_undo_entry`、`menu_undo_label`、`route_undo_key`）、`deskkit-render::toast_gesture`（點擊、拖曳、甩出、彈簧）、`toast`（材質、對比、合成矩陣）、`toast_crop`、`deskkit-desktop::undo_key`、提示的 UIA。
  - 11G：`deskkit-desktop::virtual_desktop`（前景事件、Owner 與樣式檢查、退避）、`deskkit-app::virtual_desktops`。
  - 11B：`deskkit-common::system_prefs`（單一快取、對比度守門、文字倍率）、管理中心配色與整體縮放、共用的減少動態旗標。
  - 11C：`thumb_disk_cache`（壓縮、校驗、LRU、失效）、`thumbnails`（共用引擎、可見範圍排程、裝置遺失重建）、`thumb_bench`。
  - 11A：`deskkit-common::launcher`（項目格式、目標驗證）、`deskkit-desktop::launcher_shell`（最終路徑、捷徑目標、圖示、`ShellExecuteExW`）、`deskkit-app::launcher_host`、`tile_icon` 與 `painter::tile_paint`、`widgets/widget-launcher`。
  - 11E：`deskkit-desktop::layout_bundle`（匯出、強化的匯入、螢幕重新對應）、`scene_store`、`deskkit-app::scenes`／`scenes_apply`、系統匣「情境」子選單、管理中心 `scene_ui`。
  - 11F：`deskkit-common::notify_policy`（內容清理、頻率上限、排程、`notifications.json`）、`deskkit-runtime::notify_sink`、`deskkit-desktop::system_toast`、`deskkit-app::notifications`、管理中心 `notify_ui`、WIT `deskkit:widget@0.2.1`。
  - 11H：`wake_plan`（喚醒計畫、`SpinGuard`、`needs_vsync`）、`persist`（延後合併寫入、失敗重試、雜湊失效）、`perf_report`、`deskkit-desktop::desktop_icon_events`（事件來源、`EventCoalescer`、暫停時解除）、遙測整秒相位、儀表直接跳與 30 Hz 步進；整合後的 `UpdateService::next_due`、`SceneHost::next_due`。
- **尚未實機驗證（維持未打勾）**：
  - **11D 堆疊復原提示**
    - [ ] 右鍵 → 移出堆疊後立即按 Ctrl+Z：復原；連按兩次只復原一次、不出現「無法復原」；版面鎖定時 Ctrl+Z 不做事；在桌面（檔案總管）上按 Ctrl+Z：DeskKit 不攔截，檔案總管的復原照常。
    - [ ] 提示消失後 60 秒內：剛解散的成員與堆疊卡片的右鍵選單第一項是「復原解散堆疊」等，無關的單獨卡片沒有；系統匣選單的「復原…」可點、不需要任何卡片有焦點；61 秒後右鍵與系統匣都不再列出；系統匣選單開著時過了 60 秒再選「復原…」會說明「無法復原」；之後拖移其他成員時同樣失效；版面鎖定時兩者都變灰。
    - [ ] Narrator：提示出現時唸出「已疊成堆疊」；以掃描模式找到「復原」並按下可復原；提示收起後元素消失（不殘留）。
    - [ ] 點提示文字關閉、點「復原」復原；往下（提示在卡片下方）拖時提示緊跟游標，24 DIP 以上放開或快速往下甩（約 1 公分）即被丟出去並淡出，不夠遠以彈簧彈回；彈回途中再按住從目前位置接著拖；往卡片方向幾乎拖不動；拖出去又拖回原處放開不會關閉；快速往下拖後停住一秒再放開不會被丟出去（彈回）；停用動畫效果時被丟出去改為原地淡出、不夠遠放開時立即回到原位；拖曳時桌面圖示不受影響、提示不越過其他程式（Z 順序守衛）。
    - [ ] 游標停在「復原」上：膠囊與提示同心（上、下、右緣等距），「復原」在膠囊正中。
    - [ ] Narrator：提示只唸一次；提示收起後立刻顯示下一則時，舊的 Invoke 不會按到新提示。
    - [ ] Windows 切換淺色／深色模式時，顯示中的提示立即換材質；純白與純黑桌布上文字清楚。
    - [ ] 鮮豔（深藍、洋紅）桌布上提示底色為中性灰。
    - [ ] 進退場動畫在 100／150／200% 縮放下流暢、位置正確；PIX／GPUView 確認進退場期間沒有 `BeginDraw`；停用動畫效果時只淡入淡出。
    - [ ] 在不支援 `IDCompositionVisual3` 的環境（例如遠端桌面）退回 Direct2D 重畫，動畫仍正常。
  - **11G 虛擬桌面**
    - [ ] 3 個虛擬桌面，各切換 50 次（`Ctrl+Win+←/→` 與觸控板四指滑動），卡片零遺失
    - [ ] 切換過程中沒有空白影格或重繪閃爍（可錄影逐格檢查）
    - [ ] 刪除目前的虛擬桌面後，卡片仍在原位
    - [ ] 桌面 A 開全螢幕 App，切到桌面 B，卡片在一個 tick 內恢復更新
    - [ ] 在桌面 2 重新啟動 `explorer.exe`，所有桌面都會重新出現卡片（日誌出現「已將小工具重新掛上桌面宿主」或由 `TaskbarCreated` 處理）
    - [ ] Peek 期間切換桌面，Peek 狀態保持
    - [ ] Peek 期間重新啟動 `explorer.exe`：Peek 中卡片維持置頂，Peek 結束後卡片重新掛上新的桌面宿主
    - [ ] 切到沒有任何視窗的虛擬桌面時，是否觸發前景事件（`FP-11G-6`；以 `--debug` 日誌或事件計數確認）
    - [ ] 待機 CPU 不變（安裝 hook 前後各量 60 秒）
    - [ ] 桌面圖示不受影響
    - [ ] 工作檢視（`Win+Tab`）與 Alt+Tab 中看不到卡片、提示與落點預覽
  - **11B 跟隨系統偏好**
    - [ ] 小工具庫搜尋欄聚焦外框（2 DIP、強調色 90%）與 macOS 搜尋欄並排比較：不比 macOS 重，黃色強調色時在白色卡片上仍清楚可辨。
    - [ ] 設定 › 個人化 › 色彩 › 強調色改為橘色：管理中心開著時按鈕、開關、側邊欄選取即時變橘；拖移小工具疊到另一個上時落點框為橘色。
    - [ ] 強調色選黃色：主要按鈕為黃底深色字，開關軌道為黃色、圓鈕為深色，在淺色卡片上仍清楚可辨；「顯示中」狀態點仍為綠色。
    - [ ] 強調色維持 Windows 預設藍（`#0078D4`）：深色外觀改用淺一階（`AccentLight1`）；「跟隨系統」色點與按鈕填色一致。
    - [ ] 文字大小 150% 時把管理中心從大螢幕拖到 1366×768 小螢幕：倍率自動降到放得下，視窗不超出工作區；拖回後恢復 150%。
    - [ ] 管理中心切到「DeskKit 藍」：上述元件回到藍色，重新開啟後仍保留。
    - [ ] 設定 › 協助工具 › 視覺效果 › 動畫效果關閉（不重啟 DeskKit）：切頁沒有滑入、開關沒有滑動、拖移放開卡片直接到位、堆疊換成員只淡入淡出；再打開後恢復。
    - [ ] 設定 › 協助工具 › 文字大小 150%：管理中心（開著與重新開啟）整體放大且沒有文字裁切或重疊；1366×768 螢幕上視窗完整在工作區內。
    - [ ] 文字大小變更時管理中心最大化中：維持最大化、內容依新倍率重排；還原後視窗為原本的 DIP 大小 × 新倍率，關閉再開大小不變。
    - [ ] 強調色跟隨系統（黃色）時，桌面復原提示的「復原」在深色與淺色材質、懸停與按住時都清楚；「軟體更新」的連結與進度條在淺色卡片上清楚可辨（整合時的調整）。
  - **11C 小工具庫效能**（`FP-15` 維持未打勾）
    - [ ] 正式版：第二次開啟小工具庫到全部（可見＋預先產生）縮圖完成 < 300 ms（日誌 `pending_to_settled_ms`）。
    - [ ] 正式版：開啟小工具庫的 Private Bytes 增量 < 15 MiB（日誌 `private_delta_mib`）。
    - [ ] 正式版：關閉小工具庫 30 秒後 Private Bytes 比開啟前多不超過 2 MiB（系統匣「診斷」或工作管理員）。
    - [ ] 正式版：單格縮圖工作最長 < 30 ms（日誌 `longest_batch_ms`）。
    - [ ] 實機 TDR（`dxcap -forcetdr` 或驅動程式重設）後重新開啟小工具庫，縮圖正常（不是「無法預覽」）。
    - [ ] 升級一個套件後開啟小工具庫：該套件縮圖重新產生，`cache\thumbnails` 中舊檔已刪除。
    - [ ] 120 Hz／240 Hz 螢幕上首次開啟小工具庫並快速捲動，捲動不掉格（縮圖只在可見範圍產生）。
  - **11A 啟動器**（`BW-10` 維持未打勾）
    - [ ] 實機：點網站、郵件、資料夾、`.exe`、`.lnk`、`.pdf` 項目各一次，確認開啟正確且工作目錄為檔案所在資料夾
    - [ ] 實機：卡片「+」→ 貼上網址 → 加入；「選擇檔案…」挑選 `.lnk`、「選擇資料夾…」挑選資料夾；中文輸入法輸入名稱；輸入無效目標時輸入框下方出現紅字原因、修改後消失
    - [ ] 實機：App、資料夾、文件項目在數秒內換成系統圖示；`2×2` 放 5 個項目時最後一格「其他 2 個」開啟管理中心的設定
    - [ ] 實機：指向 `cmd.exe /c …` 的捷徑被拒絕；一般 App 捷徑以捷徑的參數與工作目錄開啟
    - [ ] 實機：無效項目、已刪除的檔案、`%不存在%` 變數 → 點擊後卡片旁出現提示，寫出項目名稱與白話原因
    - [ ] 實機：150% 與 100% DPI 下圖示磚清晰、名稱截斷、懸停與按壓回饋（滑鼠與觸控）
    - [ ] 實機：高對比主題下圖示磚以前景色描邊顯示
    - [ ] 實機：螢幕閱讀器朗讀每個圖示磚的名稱
    - [ ] 實機：深色模式開過「加入啟動器」輸入框、關閉後，宿主的右鍵選單與托盤選單外觀與開啟前相同（`SetPreferredAppMode` 已還原）
    - [ ] 實機：釘選「下載」「文件」「桌面」顯示各自的系統圖示；含 `desktop.ini` 自訂圖示的資料夾顯示一般資料夾圖示
    - [ ] 實機：慢速外接硬碟上的項目不會讓桌面卡住（背景執行緒）
  - **11E 情境與版面匯出／匯入**
    - [ ] 在 A 電腦匯出，在螢幕數量不同的 B 電腦匯入：所有已安裝的小工具都可見、不重疊，並靠在相同的角落。
    - [ ] 以文字搜尋匯出的檔案，找不到任何密鑰、`dpapi:` 值或裝置名稱。
    - [ ] 切換情境約 250 ms 內完成，套用時沒有超過 16 ms 的畫格，時鐘秒數持續跳動（記錄檔「情境套用完成」有 `total_ms` 與 `longest_frame_ms`）。
    - [ ] 切換約 8 個小工具：記錄檔的 `longest_frame_ms` 在 Release 建置下低於 16 ms。
    - [ ] 從系統匣「將目前桌面儲存為情境…」後出現系統匣通知；切換到有尚未安裝小工具的情境時也出現通知。
    - [ ] 刪除或匯入後 20 秒再開管理中心：不會出現舊的橫幅或「復原」膠囊。
    - [ ] 切換情境時從工作管理員結束 DeskKit：重新啟動後原本的情境內容沒有被改寫。
    - [ ] 每個情境的調整在重新啟動後仍保留。
    - [ ] 「取代目前的桌面」之後按「復原」，桌面與設定都回到匯入前的狀態。
    - [ ] 格式錯誤、過大與較新版本的檔案都顯示白話的橫幅。
    - [ ] 切換情境時移除的卡片淡出後消失，桌面上不會殘留視窗；減少動態效果開啟時只淡出。
    - [ ] 列內改名：Enter 儲存、Esc 取消、Tab 到「儲存」「取消」；重複名稱顯示橫幅。
    - [ ] 系統匣「情境」子選單：單選勾選、尚無情境、儲存與管理都正常；匯出的對話框預設檔名含今天的日期。
    - [ ] 125%／150%／200% DPI 與高對比下的「情境」群組與匯入工作表。
    - [ ] 開著情境時，系統匣選單的「復原…」（11D）、「檢查更新…」（Wave 10）與「情境」子選單同時正常（整合時的調整）。
    - [ ] 匯入含啟動器的版面檔：工作表顯示「啟動器項目不會匯入（N 個）」；取代後這台電腦原本的啟動器項目仍在，沒有出現檔案裡的網址（整合審查的修正）。
  - **11F 小工具通知**（頻率上限：每 5 分鐘回補、每日 96 則，2026-12-17 已核准，取代 brief 的每 10 分鐘、每日 20 則）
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
    - [ ] 小工具通知改用系統匣通知時點擊回到那個小工具；之後 Wave 10 的更新通知點擊仍開到「軟體更新」（兩者共用系統匣通知，整合時的調整）。
    - [ ] 以主 repo 既有的 0.2.0 套件（WIT 0.2.0）啟動整合後的宿主：所有小工具照常載入與更新。
  - **11H 效能收尾**（`FP-11` 的內容切換 DoD **未達**，不得打勾）
    - [ ] ETW（`xperf` / WPR）確認：全部隱藏與鎖定時，整個行程每分鐘 ≤ 2 次喚醒、每秒 < 2 次內容切換（`FP-11` DoD）。
    - [ ] 實機手動確認：**拖移**桌面圖示到卡片下方，`LOCATIONCHANGE` 或 `REORDER` 觸發，卡片 1 s 內避開（`FP-13`）。
    - [ ] 實機手動確認：**自動排列**、**依名稱排序**、**變更圖示大小**都會觸發事件並在 1 s 內避開。
    - [ ] 實機手動確認：在桌面新增檔案，1 s 內避開（`FP-11H-3`）。
    - [ ] 實機確認 `LOCATIONCHANGE` 掛勾的滑鼠成本（`FP-11H-2`）：在沒有視窗遮住的桌面上，以 `SetCursorPos` 每 16 ms 把游標移到清單檢視的空白點（以 UI Automation `FromPoint` 確認是 `SysListView32` 本身、不是圖示），持續 60 秒；同時以 `--perf-report --perf-scenario idle --seconds 60` 讀 `io.icon_raw_win_events`，並以逐執行緒計數器讀 `deskkit-icon-events` 的內容切換。不點擊、不拖移、不送任何其他輸入。
    - [ ] Explorer 重新啟動後事件自動重新註冊（`TaskbarCreated`），且保險查詢維持 30 秒。
    - [ ] 鎖定、睡眠、全螢幕後恢復：事件重新註冊，並查詢一次。
    - [ ] 管理中心連續切換 10 次開關：版面檔最多寫入 2 次；沒有變更的點擊 0 次寫入；點擊處理 < 16 ms。
    - [ ] 登出、關機、睡眠時延後中的版面寫入都有完成；登出被取消後仍會寫出。
    - [ ] 系統設定「動畫效果」關閉時，儀表直接跳到新值。
    - [ ] 在沒有其他建置工作的機器上重跑 `scripts/perf-baseline.ps1 -BaselineExe <改動前> -UpdateDoc`。
    - [ ] 閒置（沒有固定喚醒）時：啟動 90 秒後自動檢查更新、管理中心開著時下載進度平順前進並在完成時立即顯示「已可安裝」（整合時的調整）。
    - [ ] 閒置時拖移一張卡片：約 2.5 秒後作用中的情境自動擷取（重新啟動後情境內容是拖移後的位置）；切換情境時淡出中的卡片在全部隱藏後不殘留（整合時的調整）。
    - [ ] 閒置時番茄鐘與倒數日的通知準時跳出；全部隱藏時照常提醒（整合時的調整）。
    - [ ] 便條輸入後立刻切換到另一個情境再切回：便條內容是最新的（延後寫入與情境的設定寫入不互相覆蓋，整合時的調整）。
- **未完成**：提示的鍵盤焦點（`FP-11D-1`）、單一虛擬桌面釘選（`FP-11G-1`）、其他非常駐介面跟隨文字大小（`FP-11B-1`）、冷快取縮圖離開 UI 執行緒（`FP-11C-1`，下一波最優先）、網站圖示與卡片上直接編輯（`FP-11A-1`、`FP-11A-2`）、只改設定時的情境自動擷取（`FP-11E-4`）、管理中心開著時點通知（`FP-11F-2`）、通知的「稍後提醒」按鈕（`FP-11F-1`）。發行 0.6.0 時已把番茄鐘與倒數日的 `min_host_version` 改為 `"0.6.0"`（`FP-11F-6`）。
