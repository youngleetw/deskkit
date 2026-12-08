# DeskKit 開發進度表與里程碑（Roadmap & Progress）

> 專案路線：**路線 A（Rust + Direct2D/DirectComposition + WASM/Native 雙軌 SDK）**  
> 最後更新：2026-12-08  
> 總體狀態：**Phase 0 核心程式碼實作與全量自動化測試（16/16）已通過，尚未啟動實機桌面視窗驗證（依指示暫緩）**

---

## 總體進度儀表板

| 階段 | 目標摘要 | 預估週期 | 狀態 | 完成度 |
| :--- | :--- | :---: | :---: | :---: |
| **Stage 0.0：專案治理與骨架** | Workspace、守則、確認表、WIT 契約、基礎腳本、工具鏈驗證 | 1 天 | 完成（確認表待你隨時微調） | 100% |
| **Phase 0：高風險技術驗證 PoC** | Win11 24H2 桌面嵌入、`Win+D`、D2D 毛玻璃、WASM 最小閉環、10 小工具壓測 | 1–2 週 | 核心程式實作完成（待實機驗證） | 80% |
| **Phase 1：MVP 核心引擎版** | 磁吸排版、小工具庫、集中式遙測、系統使用量 & 網路狀態 & 時鐘、全螢幕休眠 | 4–6 週 | 未開始 | 0% |
| **Phase 2：成熟產品打磨 v1.0** | `IFolderView` 圖標避讓、多螢幕拓撲記憶、延伸基礎小工具、數位簽章、增量更新 | 4–6 週 | 未開始 | 0% |
| **Phase 3：開放 SDK 生態 v1.5–v2.0** | `wgt` CLI 完整工具鏈、多語言 SDK 範本、簽章市集、選配硬體溫度服務、雲同步 | 持續演進 | 未開始 | 0% |

---

## Stage 0.0：專案治理與環境建置

- [x] `S0-01` 建立 `D:\Github\deskkit` Rust Cargo Workspace 與多 crate 邊界
- [x] `S0-02` 撰寫開發技術守則（[ENGINEERING_STANDARDS.md](./ENGINEERING_STANDARDS.md)）
- [x] `S0-03` 撰寫通用開發準則（[GENERAL_GUIDELINES.md](./GENERAL_GUIDELINES.md) 與 `AGENTS.md`）
- [x] `S0-04` 撰寫開發內容確認表（[SCOPE_CHECKLIST.md](./SCOPE_CHECKLIST.md)）
- [x] `S0-05` 撰寫基礎小工具確認表（[BASE_WIDGETS_CHECKLIST.md](./BASE_WIDGETS_CHECKLIST.md)）
- [x] `S0-06` 定義 `wit/widget.wit` 原生 WASM SDK v0.1.0 介面契約與官方小工具骨架
- [x] `S0-07` 本機安裝 Rust (`rustup` 1.100.1) + Visual Studio 2022 C++ Build Tools (MSVC) 並通過 `.\scripts\check-all.ps1`（四關全綠、零警告）
- [ ] `S0-08` 專案負責人審核並簽核「開發內容確認表」與「基礎小工具確認表」

---

## Phase 0：高風險技術驗證 PoC（1–2 週）

> **驗收紅線（Definition of Done）**：全部 5 項必須在真實 Windows 11 Build 26300（及 Windows 10 測試環境）實機驗證通過，才允許進入 Phase 1。

- [ ] `P0-01` **桌面宿主與 Z-Order 驗證**（`deskkit-desktop`）— *程式碼與 4 項單元測試已完成，待實機桌面視窗驗證*
  - 獨立邊框透明 `HWND`、`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`、`HWND_BOTTOM` 鎖底
  - `Win + D` / `Win + M` / 工作列右下角顯示桌面後小工具不消失
  - `Alt + Tab` 與 `Win + Tab` 完全不顯示
  - 桌面空白區框選圖標、雙擊開啟、右鍵選單 100% 零干擾
- [ ] `P0-02` **原生 DirectComposition + Direct2D 毛玻璃卡片渲染**（`deskkit-render`）— *GPU 裝置、Taffy 排版、Dirty Diff 與繪製管線已完成，待實機視覺驗證*
  - 圓角毛玻璃（Acrylic / 降級半透明）無黑邊、無調整大小閃爍
  - Taffy Flexbox 佈局 + DirectWrite `tnum` 等寬數字繪製
  - Per-Monitor DPI v2 跨螢幕（如 100% ↔ 150%）拖移無模糊
- [x] `P0-03` **最小遙測閉環**（`deskkit-telemetry`）— *參考計數 Hub + 免提權 PDH / Memory / `GetIfTable2` / Battery 採集器已實作並通過 3 項測試*
  - PDH `% Processor Utility`（與工作管理員誤差 < 2%）
  - `GetIfTable2` 即時上下傳網速 + 虛擬網卡過濾
- [x] `P0-04` **WASM 沙盒 SDK 最小閉環**（`deskkit-runtime` + `deskkit-sdk`）— *`wasmtime` Fuel 逾時熔斷、8 MiB 記憶體硬上限、權限閘道與故障熔斷器已通過 3 項實戰測試*
  - 驗證正常 WASM 呼叫、權限攔截、無窮迴圈 Fuel 熔斷與記憶體炸彈拒絕
  - 同步完成雙官方基礎小工具（`widget-system-usage`、`widget-network-status`）與 `wgt verify` CLI
- [ ] `P0-05` **效能基線實測報告**（待實機驗證階段執行）
  - 同時掛載 10 個每秒更新小工具，實測：工作集 RAM < 30 MB、待機 CPU < 0.2%、冷啟動 < 150 ms

---

## Phase 1：MVP 核心引擎版（4–6 週）

- [ ] `P1-01` 網格磁吸引擎、拖移幽靈預覽（Ghost Placeholder）、防重疊與鎖定/編輯模式
- [ ] `P1-02` 系統匣圖示、全域快捷鍵與原生「小工具庫（Widget Gallery）」側邊面板（支援直接拖出至桌面）
- [ ] `P1-03` 完整集中式遙測服務：CPU / RAM / GPU (PDH+DXGI) / Disk IO / 網路 (速率、介面、Wi-Fi、延遲、IP) / 電池
- [ ] `P1-04` 正式實作首批 P0 小工具：`widget-system-usage`、`widget-network-status`、`widget-clock`
- [ ] `P1-05` 宣告式 `manifest.toml` 設定表單自動產生器（右鍵「編輯小工具」毛玻璃面板）
- [ ] `P1-06` 全螢幕遊戲/簡報自動休眠（`SHQueryUserNotificationState`）、鎖屏休眠、遮擋降載
- [ ] `P1-07` 設定檔原子化寫入、自動備份、開機自啟開關、`explorer.exe` 重啟自癒

---

## Phase 2：成熟產品打磨與正式版 v1.0（4–6 週）

- [ ] `P2-01` `IFolderView` 合法桌面圖標位置感知與自動避讓放置
- [ ] `P2-02` 多螢幕拓撲記憶（EDID 指紋）與螢幕熱插拔自動還原佈局
- [ ] `P2-03` macOS 級視覺打磨：桌布取色 / 單色模式（Tinted）、流暢彈簧動畫、深淺色即時同步
- [ ] `P2-04` 實作 P1 延伸基礎小工具：媒體正在播放（SMTC）、天氣、藍牙裝置電量、快速便條/待辦
- [ ] `P2-05` 虛擬桌面支援（所有桌面 / 釘選單一虛擬桌面）與「快速偷看（Peek）」快捷鍵
- [ ] `P2-06` 多語系（繁中 / 簡中 / 英 / 日）、高對比無障礙、7×24 小時記憶體/Handle 耐久壓測
- [ ] `P2-07` 安裝包打包（獨立安裝程式 + MSIX）、Azure Trusted Signing 數位簽章與靜默增量自動更新

---

## Phase 3：原生 SDK 生態與進階能力（v1.5 – v2.0）

- [ ] `P3-01` 完整 `wgt` CLI 工具鏈（`init` / `dev` 熱重載效能分析器 / `pack` / `sign` / `verify`）
- [ ] `P3-02` 發布正式版 `deskkit-sdk`（Rust）並擴充 C++ / TypeScript (AssemblyScript) / C# 編譯至 WASM 官方範本
- [ ] `P3-03` 向量繪圖逃生艙 `VectorCanvas` API（支援指針時鐘、自訂儀表、音訊頻譜）
- [ ] `P3-04` 小工具套件數位簽章驗簽機制與社群小工具商店入口
- [ ] `P3-05` 選配獨立簽章硬體感測服務（CPU/主機板溫度與風扇轉速，Named Pipe 通訊）
- [ ] `P3-06` 佈局設定檔匯出/匯入（`.widgetlayout`）、情境模式切換（工作/遊戲/極簡）與選配雲端同步
