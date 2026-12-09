# DeskKit 開發進度表與里程碑（Roadmap & Progress — v2.0 審核校正版）

> 專案路線：**路線 A（Rust + Direct2D/`IDCompositionSurface` + 自模糊桌布 + WASM Component Model AOT `.cwasm` 雙軌 SDK）**  
> 目標平台：**Windows 11 22H2+**（已放棄 Windows 10）  
> 最後更新：2026-12-09（完成 macOS Sonoma/Sequoia 毛玻璃動畫管理中心、Apple HIG 字型/曲線/微光與彈簧微動畫渲染升級、`BW-04b` 無線週邊電量監控與 `P1-07` 健康監控/當機診斷）  
> 總體狀態：**Stage 0.0 完成；Phase 0 完成 95%（`Win+D` 實機通過）；Phase 1 進度約 82%（已完成 macOS 風格毛玻璃動畫管理中心、多螢幕 Per-Monitor DPI 自適應、全部 8 個官方 WASM AOT 小工具含 `BW-04b` 無線週邊電量監控、`P1-07` 自我健康與 Minidump 診斷、Apple HIG 視覺與按需彈簧微動畫）**

---

## 總體進度儀表板

| 階段 | 目標摘要 | 預估週期 | 狀態 | 實際完成度 |
| :--- | :--- | :---: | :---: | :---: |
| **Stage 0.0：專案治理與環境** | Workspace、守則 v2、確認表 v2、本機 Rust/MSVC 工具鏈與 GitHub 同步 | 1 天 | 完成 | 100% |
| **Phase 0：高風險技術驗證 PoC** | 修正基礎缺陷 → 實機視窗與點擊透傳 → 毛玻璃定案 → 執行緒/遙測實測 → 真 WASM Component AOT 閉環 → 效能基線 | 2–3 週 | 進行中（`Win+D` 已實機驗證通過，待確認框選圖標） | **95%** |
| **Phase 1：MVP 核心引擎版** | MSIX/Sparse 身分、佈局持久化（EDID+DIP）、系統匣與 macOS 毛玻璃管理中心、自由拖移磁吸、8 個官方 WASM 小工具（含無線週邊電量）、健康監控與當機轉儲 | 5–7 週 | 進行中（核心互動、macOS 管理中心、8 個小工具含無線週邊電量與健康診斷已落地） | **82%** |
| **Phase 2：成熟產品打磨 v1.0** | `IFolderView` 圖標避讓、UIA 螢幕閱讀器、Sonoma 淡出/單色化、P1 媒體/天氣小工具、數位簽章、增量更新 | 5–6 週 | 進行中（Apple HIG 視覺/動畫、多螢幕 DPI 與 `BW-04b` 無線電量已提前落地） | **30%** |
| **Phase 3：開放 SDK 生態 v1.5–v2.0** | `wgt dev` 多尺寸預覽與快照測試、多語言 WASM 範本、`VectorCanvas`、套件市集與權限確認、選配硬體溫度服務 | 持續演進 | 未開始 | 0% |

---

## Stage 0.0：專案治理與環境建置（已完成）

- [x] `S0-01` 建立 `D:\Github\deskkit` Rust Cargo Workspace 與多 crate 邊界
- [x] `S0-02` 撰寫並依審核報告升級開發技術守則 v2.0（[ENGINEERING_STANDARDS.md](./ENGINEERING_STANDARDS.md)）
- [x] `S0-03` 撰寫並升級通用開發準則 v2.0（[GENERAL_GUIDELINES.md](./GENERAL_GUIDELINES.md) 與 `AGENTS.md`）
- [x] `S0-04` 建立並依審核報告修訂開發內容確認表（[SCOPE_CHECKLIST.md](./SCOPE_CHECKLIST.md)）
- [x] `S0-05` 建立並依審核報告修訂基礎小工具確認表（[BASE_WIDGETS_CHECKLIST.md](./BASE_WIDGETS_CHECKLIST.md)）
- [x] `S0-06` 建立 GitHub 私人儲存庫並完成本機 Rust `1.100.1` + MSVC + `check-all.ps1` 四關零警告驗證
- [ ] `S0-07` 建立 GitHub Actions（`windows-latest`）CI 工作流（含 `check-all.ps1`、`--dry-run` 冒煙測試、`wasm32-wasip2` 驗證、`cargo-deny`）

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
  - [x] 佈局檔案以「螢幕拓撲指紋 + DIP 網格座標」原子化寫入（`.tmp` 校驗 + 輪替保留 3 份 `.bak.1..3` 備份 + 損毀自動復原）於 `%LOCALAPPDATA%\DeskKit\layout.json`
  - [ ] MSIX / Sparse Package 身分（待簽章與打包階段導入）
- [ ] `P1-02` **自由拖移、網格磁吸與鎖定模式**：
  - [x] 編輯模式下左鍵平滑零重繪拖移（`> 6px` 區分點擊與拖移）、放開自動網格磁吸與防重疊、重新壓底並原子化存檔，支援鎖定/解鎖防誤拖
  - [ ] 落點預覽框與小工具堆疊（Smart Stack，同格滾輪切換）
- [ ] `P1-03` **系統匣圖示、全域快捷鍵與非常駐「DeskKit 管理中心」**：
  - [x] `Shell_NotifyIconW` 系統匣圖示（左鍵直接開啟管理中心、右鍵快捷選單）、`Ctrl+Alt+H` 全域「暫時隱藏所有小工具」快捷鍵、`WM_DISPLAYCHANGE` 多螢幕/解析度自動適配、`TaskbarCreated` (`explorer.exe` 重啟) 自動重新掛載
  - [x] **非常駐 macOS 風格毛玻璃動畫「DeskKit 管理中心」**（Direct2D + `IDCompositionSurface` + Win11 DWM Acrylic 毛玻璃與圓角陰影、紅黃綠視窗燈號、側邊欄滑動膠囊、macOS 綠色撥動開關、滑動式 Segmented Control、分頁淡入切換、關閉即銷毀零常駐記憶體）：集中管理主題、多螢幕拓撲重排、鎖定/隱藏、8 個小工具開關、細項偏好、待辦中文 IME 新增、快捷動作、引擎健康監控與無線週邊電量總覽
  - [ ] 宣告式第三方 `config-schema` 自動表單生成
- [ ] `P1-04` 首次啟動引導與第三方小工具「權限安裝確認對話框」
- [ ] `P1-05` 正式實作首批 P0 小工具與對照 MiniDock 核心模組（全走 WASM Component AOT，8 個皆 `82–112 KiB`）：
  - [x] `BW-01` 系統使用量（CPU/RAM/頻率/60s Sparkline；GPU PDH+DXGI 待補）
  - [x] `BW-02` 網路狀態（LUID 逐介面網速/雙線 Sparkline/單位與隱私切換/**一鍵剪貼簿複製 IP**；Win11 24H2 Wi-Fi 定位權限引導待補）
  - [x] `BW-03` 磁碟儲存空間（`GetLogicalDrives` + `GetDiskFreeSpaceExW` 30s 獨立間隔、`disk.space` 權限遮罩、低空間語意警示與總容量摘要；PDH 磁碟讀寫 I/O 待補）
  - [x] `BW-04a` / `BW-04b` 本機電池健康狀態與無線週邊裝置電量監控（本機電量/充電/省電/剩餘時間/`IOCTL_BATTERY_QUERY_INFORMATION` 設計與滿電容量/健康度/循環次數 + 免廠商套件純 Rust 採集 Bluetooth `DEVPKEY_Bluetooth_Battery`、Xbox `XInput`、標準 HID / Logitech `HID++ 2.0` 協定解析，60 秒低頻快取、`<= 15%` 紅警與充電 `⚡` 標示）
  - [x] `BW-05` 時鐘 / 世界時鐘（對照 MiniDock 新增秒數顯示切換、2000–2100 精準農曆與天干地支/生肖紀年）
  - [x] `BW-08` 快速便條 / 待辦清單（對照 MiniDock 速記與待辦：桌面直接點擊打勾、非常駐 Win32 `EDIT` 中文輸入框新增、清除已完成並原子持久化）
  - [x] `BW-09` 專注番茄鐘 / 倒數計時器（對照 MiniDock 專注與計時工具：25m 專注 / 5m 短休 / 15m 長休、開始/暫停/重置、完成次數統計，暫停時 0% 重繪）
  - [x] `BW-13`/`BW-14` 音量控制與系統快速動作中心（對照 MiniDock 控制中心與電源選單：快取 Core Audio 主音量與靜音控制、開機運行時間、一鍵鎖定螢幕與開啟工作管理員）
  - **Phase 1 實機基準複測（2026-12-09，純零 JIT WASM AOT）**：8 小工具實機冷啟動優化由 `235.99 ms` → **`113.74 ms`**（-51.8%）；1 小工具 Private Bytes **`10.24 MiB`**、CPU **`0.156%`**、Handles `257 -> 257` / GDI `0 -> 0`；10 小工具冷啟動 **`98.88–114.39 ms`**、Private Bytes **`25.54 MiB`**（SLA `< 38 MiB`）、WASM `on-render` **`22–28 μs` (p50)**、GDI `0 -> 0` / USER `14 -> 14` 零洩漏
- [ ] `P1-06` 補齊 UI Automation Provider 基礎骨架（`WM_GETOBJECT` → `IRawElementProviderSimple`）與 `ThemeMode::HighContrast`
- [ ] `P1-07` 本機 `MiniDumpWriteDump` 當機轉儲與 Handle/GDI/USER 自我監控（已落地 `health_monitor.rs`：`sample_process_health`、`evaluate_process_health`、`install_crash_diagnostics_hook` 自動寫入結構化當機日誌與動態載入 `dbghelp.dll` Minidump，並於管理中心即時顯示；待補第三方資料夾/KV 配額隔離）

---

## Phase 2：成熟產品打磨與正式版 v1.0（5–6 週）

- [ ] `P2-01` `IFolderView` 合法桌面圖標位置感知與自動避讓放置
- [ ] `P2-02` 多螢幕拓撲深度強化（Phase 1 已落地 `EnumDisplayMonitors` + `GetDpiForMonitor` + `WM_DISPLAYCHANGE` 跨螢幕拖移 DPI 自適應與緊湊解析度自適應網格；待補虛擬桌面支援與「快速偷看 Peek」快捷鍵）
- [ ] `P2-03` macOS 級視覺打磨：Tinted 桌布取色主題、彈簧物理動畫、選配「前景視窗開啟時淡出/單色化（macOS Sonoma 行為）」
- [ ] `P2-04` 實作 P1 基礎小工具：
  - **無線週邊裝置電量監控（`BW-04b`，參考 [krisgfx9/Wireless-Device-Battery-Monitor](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)）**：純 Rust 免廠商套件支援 Logitech HID++ 1.0/2.0、Razer/SteelSeries/Corsair/HyperX/DualSense HID Feature Reports、Xbox XInput、BLE GATT 與 BLE 廣播耳機電量（60s 低頻輪詢 + 喚醒/插拔即時刷新、`<= 15%` 低電量紅警與充電圖示，不支援裝置誠實標示）
  - 媒體正在播放（SMTC）、天氣（白名單 HTTP 代理）、App/捷徑啟動器（註：快速便條/待辦與番茄鐘已提前於 Phase 1 落地）
- [ ] `P2-05` 完整多語系（繁中/英/簡中/日）、完整螢幕閱讀器（Narrator/NVDA）UIA 驗證、7×24 小時耐久壓測
- [ ] `P2-06` 正式打包（MSIX Microsoft Store + 官網獨立安裝包與增量自動更新）與 Azure Trusted Signing 數位簽章

---

## Phase 3：開放 SDK 生態與進階能力（v1.5 – v2.0）

- [ ] `P3-01` 完整 `wgt` CLI 工具鏈：`init`、`dev`（獨立多尺寸 `2×2`/`4×2`/`4×4` + 深淺色即時預覽視窗 + 效能分析器）、`pack`（AOT `.cwasm` + 簽章）、`test`（WARP 離屏 PNG Golden Image 快照測試）
- [ ] `P3-02` 凍結 `wit/widget.wit` `1.0.0`，發布 Rust / C++ / TypeScript (AssemblyScript) / C# 編譯至 `wasm32-wasip2` 官方範本與開發者文件
- [ ] `P3-03` `VectorCanvas` 向量繪圖逃生艙 API（支援指針時鐘、自訂儀表、音訊頻譜）
- [ ] `P3-04` 社群小工具市集、套件 Ed25519 數位簽章驗簽、佈局匯出/匯入（`.widgetlayout`）與多情境模式
- [ ] `P3-05` 延伸小工具（日曆、照片相框、音訊切換、系統快速動作、GitHub/RSS 範例、選配簽章硬體溫度/風扇服務）
