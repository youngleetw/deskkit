# DeskKit 開發進度表與里程碑（Roadmap & Progress — v2.0 審核校正版）

> 專案路線：**路線 A（Rust + Direct2D/`IDCompositionSurface` + 自模糊桌布 + WASM Component Model AOT `.cwasm` 雙軌 SDK）**  
> 目標平台：**Windows 11 22H2+**（已放棄 Windows 10）  
> 最後更新：2026-12-08（依架構審核報告校正進度、重排 Phase 0 高風險優先順序並升級 DoD）  
> 總體狀態：**Stage 0.0 完成；Phase 0 實際完成約 35%（已完成基礎模組骨架與 16 項純邏輯/core-wasm 測試，最高風險之實機視窗、毛玻璃定案與真正 WASM Component 閉環待執行）**

---

## 總體進度儀表板

| 階段 | 目標摘要 | 預估週期 | 狀態 | 實際完成度 |
| :--- | :--- | :---: | :---: | :---: |
| **Stage 0.0：專案治理與環境** | Workspace、守則 v2、確認表 v2、本機 Rust/MSVC 工具鏈與 GitHub 同步 | 1 天 | 完成 | 100% |
| **Phase 0：高風險技術驗證 PoC** | 修正基礎缺陷 → 實機視窗與點擊透傳 → 毛玻璃定案 → 執行緒/遙測實測 → 真 WASM Component AOT 閉環 → 效能基線 | 2–3 週 | 進行中（高風險實測尚未開始） | **35%** |
| **Phase 1：MVP 核心引擎版** | MSIX/Sparse 身分、佈局持久化（EDID+DIP）、標準控制項面板、磁吸/堆疊、首批 P0 小工具、單螢幕全螢幕休眠、GitHub CI | 5–7 週 | 未開始 | 0% |
| **Phase 2：成熟產品打磨 v1.0** | `IFolderView` 圖標避讓、UIA 螢幕閱讀器、Sonoma 淡出/單色化、P1 基礎小工具、Minidump/Handle 監控、數位簽章、增量更新 | 5–6 週 | 未開始 | 0% |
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

- [ ] `P0-00` **修正審核發現之既有程式碼基礎缺陷**（低成本快速修補）
  - 統一網格 DIP 單一真相來源於 `deskkit-common`（消除 176 px vs 160 DIP 衝突），並將 `RingBuffer` 移至 `deskkit-common` 提供零配置 `iter()`
  - 修正 `deskkit-telemetry`：`GetIfTable2` 排除 NDIS LWF 篩選介面、改以 `InterfaceLuid` 逐介面算差值、改以 `GetBestRoute2` 選主網卡、`FreeMibTable` RAII 化、補齊 `// SAFETY:` 註解與 `cpu_frequency_mhz`
  - 修正 `deskkit-desktop`：`WM_WINDOWPOSCHANGING` 檢查 `SWP_NOZORDER`、`WM_DPICHANGED` 套用建議 `RECT` 並觸發 Surface Resize、修正 `CreateWindowExW` 錯誤型別、桌面偵測以視窗階層為準
  - 修正 `deskkit-common`：`Manifest` 強型別化（Enum + `semver` + 合法遙測頻道註冊表驗證）
  - 修正 `widgets/*`：4×4 Sparkline 尺寸每次 tick 正確標記 dirty、統一網速單位標示（`MiB/s` 或統一 1000 基底）
- [ ] `P0-01` **實機桌面視窗與輸入透傳 PoC**（`deskkit-desktop` + `deskkit-render`）
  - 將渲染表面由「每視窗 SwapChain + `Present(1)`」重構為 **`IDCompositionDevice3` + `IDCompositionSurface`**（單次全域 `Commit()`、支援髒矩形、零 VSync 阻塞）
  - 實作圓角外透明區 `WM_NCHITTEST` → `HTTRANSPARENT`
  - 在 `deskkit-app` 啟動**真實單一桌面小工具視窗**，於 Win11 24H2/26300+ 實機驗證：`Win+D` / `Win+M` 不消失、`Alt+Tab`/`Win+Tab` 隱身、圓角外與空白處框選/雙擊/右鍵桌面圖標 100% 零干擾
- [ ] `P0-02` **毛玻璃方案實機對照定案與 GPU 健壯性**（`deskkit-render`）
  - 實作 `IDesktopWallpaper` + WIC + Direct2D/DComp Gaussian Blur「自模糊桌布快取」管線，與 DWM Backdrop 於 `WS_EX_NOACTIVATE` 視窗上進行實機對照後正式定案
  - 導入 Taffy `compute_layout_with_measure` + `IDWriteTextLayout::GetMetrics` 真實文字量測，並快取筆刷/字型格式/`TaffyTree`
  - 新增 `RenderError::DeviceLost`（`D2DERR_RECREATE_TARGET` / `DXGI_ERROR_DEVICE_REMOVED`）重建流程，並建立 **WARP 離屏渲染自動化測試**
- [ ] `P0-03` **執行緒模型、合併計時器與遙測實機比對**（`deskkit-telemetry` + `deskkit-app`）
  - 落實獨立遙測工作執行緒 + 單一合併計時器（`CreateWaitableTimerEx` + tolerance）+ 頻道獨立最小間隔 + `PostMessage(WM_APP_TELEMETRY)`
  - 實作分段 `TelemetrySnapshot`（`Option<CpuSnapshot>` 等）並由 Hub **依權限遮罩推送**
  - 改用 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` + `MonitorFromWindow` 達成單螢幕獨立全螢幕休眠
  - 實機比對工作管理員：CPU 誤差 < 2%、網速無重複加倍且網卡切換無尖峰
- [ ] `P0-04` **真正 WASM Component Model 與 AOT (`.cwasm`) 端對端閉環**（`deskkit-runtime` + `deskkit-sdk`）
  - `deskkit-sdk` 提供 `export_widget!` 巨集（`wasm32-wasip2` 走 `wit-bindgen`；原生僅供 `--trusted-native` 除錯）
  - `deskkit-runtime` 升級為 `wasmtime::component::{Component, Linker, bindgen!}`，實作 Host import、AOT `.cwasm` 預編譯載入（正式版關閉 `cranelift` feature）、Fuel + `epoch_interruption` 雙保護、`memory_reservation` 調校與熔斷器**冷卻後半開重試**
  - **DoD**：`widget-system-usage` 與 `widget-network-status` 編譯為 `wasm32-wasip2` / `.cwasm`，在 `deskkit-app` 與 CI 整合測試中預設透過 WASM 沙盒跑通 `init → telemetry(遮罩) → render → action`
- [ ] `P0-05` **WIT 0.2 契約升級（扁平 UI 樹與完整原語 / Host API）**
  - 以扁平 `list<ui-node>` 取代 `tree-json: string`（免內嵌 `serde_json` 並支援索引增量 Diff）
  - 補齊 UI 原語：`Button`/`action-id`、`Image`、`ProgressBar`/`ArcGauge`、`Grid`、`Spacer`、語意色、字重/對齊/截斷省略、雙線 Sparkline（Y 軸自動縮放）、Hover/Pressed、`accessible-label`
  - 補齊 Host API：`request-wakeup(at-ms)`、`http-fetch`（白名單）、`clipboard-write-text`、`open-uri`/`open-path`、`locale/i18n`、Manifest `config-schema`
- [ ] `P0-06` **WASM AOT 模式效能基線實測報告**
  - 掛載 10 個基準組合小工具（WASM AOT 模式）靜置與運行壓測，驗證並記錄：冷啟動 `< 200 ms`、Private Bytes（1/10 個）`< 18 MB / < 38 MB`、待機 CPU `< 0.3%`、全螢幕遊戲 `0.0%`

---

## Phase 1：MVP 核心引擎版（5–7 週）

- [ ] `P1-01` **Package Identity 與佈局持久化定型**：導入 MSIX / Sparse Package 身分；佈局檔案以「螢幕 EDID 指紋 + DIP 網格座標」原子化寫入並保留 3 份備份
- [ ] `P1-02` 網格磁吸拖移（DComp Transform 零重繪）、落點預覽、防重疊、鎖定/編輯模式與**小工具堆疊（Smart Stack，同格滾輪切換）**
- [ ] `P1-03` 系統匣圖示、全域快捷鍵（含**「暫時隱藏所有小工具」直播/截圖快捷鍵**）、**非常駐標準控制項**小工具庫與宣告式「編輯小工具」設定面板
- [ ] `P1-04` 首次啟動引導（預設擺好 3 個核心小工具並提示編輯模式）與第三方小工具「權限安裝確認對話框」
- [ ] `P1-05` 正式實作首批 P0 小工具（全走 WASM Component）：系統使用量（CPU/RAM/GPU PDH+DXGI）、網路狀態（含 Win11 24H2 Wi-Fi 定位權限引導與降級畫面）、磁碟儲存與 I/O、本機電池、時鐘/世界時鐘
- [ ] `P1-06` 補齊 UI Automation Provider 基礎骨架（`WM_GETOBJECT` → `IRawElementProviderSimple`）與 `ThemeMode::HighContrast`
- [ ] `P1-07` 本機 `MiniDumpWriteDump` 當機轉儲、Handle/GDI/USER 物件數量自我監控、`explorer.exe` 重啟與睡眠喚醒自癒、第三方資料夾/KV 配額/流量上限隔離

---

## Phase 2：成熟產品打磨與正式版 v1.0（5–6 週）

- [ ] `P2-01` `IFolderView` 合法桌面圖標位置感知與自動避讓放置
- [ ] `P2-02` 多螢幕拓撲記憶與熱插拔自動還原佈局、虛擬桌面支援與「快速偷看（Peek）」快捷鍵
- [ ] `P2-03` macOS 級視覺打磨：Tinted 桌布取色主題、彈簧物理動畫、選配「前景視窗開啟時淡出/單色化（macOS Sonoma 行為）」
- [ ] `P2-04` 實作 P1 基礎小工具：藍牙週邊電量（從 P0 降級並清楚標示裝置相容性）、媒體正在播放（SMTC）、天氣（白名單 HTTP 代理）、快速便條/待辦（標準控制項彈出輸入）、番茄鐘/倒數計時器、App/捷徑啟動器
- [ ] `P2-05` 完整多語系（繁中/英/簡中/日）、完整螢幕閱讀器（Narrator/NVDA）UIA 驗證、7×24 小時耐久壓測
- [ ] `P2-06` 正式打包（MSIX Microsoft Store + 官網獨立安裝包與增量自動更新）與 Azure Trusted Signing 數位簽章

---

## Phase 3：開放 SDK 生態與進階能力（v1.5 – v2.0）

- [ ] `P3-01` 完整 `wgt` CLI 工具鏈：`init`、`dev`（獨立多尺寸 `2×2`/`4×2`/`4×4` + 深淺色即時預覽視窗 + 效能分析器）、`pack`（AOT `.cwasm` + 簽章）、`test`（WARP 離屏 PNG Golden Image 快照測試）
- [ ] `P3-02` 凍結 `wit/widget.wit` `1.0.0`，發布 Rust / C++ / TypeScript (AssemblyScript) / C# 編譯至 `wasm32-wasip2` 官方範本與開發者文件
- [ ] `P3-03` `VectorCanvas` 向量繪圖逃生艙 API（支援指針時鐘、自訂儀表、音訊頻譜）
- [ ] `P3-04` 社群小工具市集、套件 Ed25519 數位簽章驗簽、佈局匯出/匯入（`.widgetlayout`）與多情境模式
- [ ] `P3-05` 延伸小工具（日曆、照片相框、音訊切換、系統快速動作、GitHub/RSS 範例、選配簽章硬體溫度/風扇服務）
