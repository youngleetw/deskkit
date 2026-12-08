# DeskKit 開發內容確認表（Development Scope Checklist）

> 用途：於進入 Phase 0 / Phase 1 實作前，逐項核對所有產品功能、系統相容性與工程規格。  
> 標記說明：`[x]` 已確認納入範圍 ｜ `[ ]` 待你確認或調整 ｜ 優先級：`P0`（MVP 必做）、`P1`（v1.0 正式版必做）、`P2`（v1.5+ 迭代）

---

## 1. Windows 桌面底層與防干擾引擎（`deskkit-desktop`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-01` | 獨立小工具視窗（非全螢幕透明覆蓋層），桌面空白處框選、拖放、右鍵零干擾 | P0 | Phase 0 | `[ ]` | 核心不可妥協原則 |
| `SC-02` | Z-Order 永駐底層（點擊小工具不浮至一般視窗上、不搶奪前景焦點） | P0 | Phase 0 | `[ ]` | `WM_WINDOWPOSCHANGING` + `WS_EX_NOACTIVATE` |
| `SC-03` | `Win + D` / `Win + M` / Aero Peek 顯示桌面免疫（小工具維持顯示） | P0 | Phase 0 | `[ ]` | 雙軌適配 Win10 與 Win11 24H2+ |
| `SC-04` | 完全隱藏於工作列、`Alt + Tab` 與 `Win + Tab` 任務檢視 | P0 | Phase 0 | `[ ]` | `WS_EX_TOOLWINDOW` |
| `SC-05` | 系統支援範圍：Windows 11 (21H2–24H2+/26300+) + Windows 10 (1904x+) | P0 | Phase 0 | `[ ]` | 請確認是否需包含 Win10 |
| `SC-06` | `explorer.exe` 崩潰/重啟自動恢復桌面宿主綁定與系統匣 | P0 | Phase 1 | `[ ]` | 監聽 `TaskbarCreated` |
| `SC-07` | 桌面圖標座標感知與自動避讓（新增小工具自動尋找空白處放置） | P1 | Phase 2 | `[ ]` | 採合法 `IFolderView` COM 介面 |
| `SC-08` | 虛擬桌面支援（預設顯示於所有虛擬桌面，可單獨釘選於特定桌面） | P1 | Phase 2 | `[ ]` | `IVirtualDesktopManager` |
| `SC-09` | 快速偷看模式（Peek 快捷鍵暫時將所有小工具浮現於視窗最上層） | P1 | Phase 2 | `[ ]` | 鬆開即自動退回底層 |

---

## 2. 互動、排版與視覺體驗（`deskkit-render` / `deskkit-app`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-10` | macOS 網格規範：`2×2`、`4×2`、`4×4`（選配 `6×4`）統一圓角與留白 | P0 | Phase 0 | `[ ]` | 標準化設計系統 |
| `SC-11` | 原生 Direct2D / DirectWrite / DirectComposition GPU 渲染與毛玻璃（Acrylic） | P0 | Phase 0 | `[ ]` | Win10 或關閉透明效果時自動優雅降級 |
| `SC-12` | 自由拖移、磁吸對齊輔助線、落點半透明預覽與工作列安全區避讓 | P0 | Phase 1 | `[ ]` | 拖移時僅動合成層 Transform 確保 120Hz+ |
| `SC-13` | 鎖定佈局 / 編輯模式切換（避免日常誤拖移小工具） | P0 | Phase 1 | `[ ]` | 可選「按住 Alt 拖移」或「解鎖自由拖移」 |
| `SC-14` | 原生「小工具庫（Widget Gallery）」面板（分類搜尋、即時預覽、拖出放置） | P0 | Phase 1 | `[ ]` | 系統匣 / 快捷鍵 / 桌面右鍵喚出 |
| `SC-15` | 即時數字強制等寬字體（`tnum` Tabular Numerals）防止跳動 | P0 | Phase 0 | `[ ]` | DirectWrite OpenType 特性 |
| `SC-16` | 淺色 / 深色 / 跟隨系統 / 單色桌布取色（Tinted）四種主題模式 | P1 | Phase 2 | `[ ]` | 監聽 `WM_SETTINGCHANGE` 即時切換 |

---

## 3. 多螢幕、高 DPI 與電力/效能保護

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-17` | Per-Monitor DPI v2（跨不同縮放比螢幕拖移即時重算清晰度） | P0 | Phase 0 | `[ ]` | 監聽 `WM_DPICHANGED` |
| `SC-18` | 全螢幕遊戲 / 簡報 / 鎖屏自動休眠（CPU 與 GPU 佔用趨近 `0.0%`） | P0 | Phase 1 | `[ ]` | `SHQueryUserNotificationState` + 鎖屏事件 |
| `SC-19` | 視窗完全遮擋降載（被最大化視窗蓋住時暫停 GPU 重繪） | P1 | Phase 1 | `[ ]` | 僅保留輕量背景歷史快取 |
| `SC-20` | 筆電省電模式 / 純電池自適應降頻（例如 1s → 3s） | P1 | Phase 2 | `[ ]` | 可由使用者開關覆寫 |
| `SC-21` | 多螢幕拓撲指紋記憶（拔掉外接螢幕暫隱，插回自動還原原本位置） | P1 | Phase 2 | `[ ]` | 防止筆電帶出門弄亂雙螢幕排版 |
| `SC-22` | 睡眠 / 休眠 / 快速啟動喚醒後自動重建遙測與網路控制代碼 | P0 | Phase 1 | `[ ]` | 監聽 `WM_POWERBROADCAST` |

---

## 4. 集中式遙測與權限模型（`deskkit-telemetry`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-23` | 參考計數按需採集（無訂閱即 0 輪詢；多訂閱共用單一快照） | P0 | Phase 0 | `[ ]` | 固定容量 `RingBuffer` 零配置熱路徑 |
| `SC-24` | 主程式 100% 標準使用者（Non-Admin）執行，開機自啟免 UAC 彈窗 | P0 | Phase 1 | `[ ]` | 安全且確保拖放（UIPI）正常 |
| `SC-25` | 選配獨立簽章硬體感測服務（CPU/主機板溫度與風扇轉速） | P2 | Phase 3 | `[ ]` | 絕不使用已被 Defender 封鎖之 WinRing0 |

---

## 5. 原生小工具開發 SDK 與工具鏈（`deskkit-sdk` / `deskkit-runtime` / `deskkit-cli`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-26` | 標準 `wit/widget.wit` WASM Component Model 契約與 `deskkit-sdk` (Rust) | P0 | Phase 0 | `[ ]` | 官方小工具全面 Dogfooding |
| `SC-27` | WASM 安全沙盒（8 MiB 記憶體上限 + CPU Fuel 限額 + 權限白名單 + 異常熔斷） | P0 | Phase 0 | `[ ]` | 第三方小工具崩潰不拖垮主程式 |
| `SC-28` | 宣告式 `manifest.toml` 自動生成 macOS 風格「編輯小工具」設定面板 | P0 | Phase 1 | `[ ]` | 降低小工具開發成本並統一視覺 |
| `SC-29` | 內建高效能 UI 原語：`VStack`/`HStack`/`Text`/`RingGauge`/`ArcGauge`/`Sparkline`/`Button` | P0 | Phase 1 | `[ ]` | 全部由宿主 Direct2D 統一繪製 |
| `SC-30` | `VectorCanvas` 向量繪圖逃生艙（支援指針時鐘、雷達、客製化圖表） | P1 | Phase 2 | `[ ]` | 兼顧自由度與原生 120Hz 效能 |
| `SC-31` | `wgt` CLI 工具（`init` / `dev` 熱重載效能監控 / `pack` / `sign` / `verify`） | P1 | Phase 2–3 | `[ ]` | 讓開發者 5 分鐘跑通第一個小工具 |
| `SC-32` | 可信官方 Native C-ABI 動態外掛通道（給進階系統整合模組用） | P2 | Phase 3 | `[ ]` | 須經數位簽章驗證方可載入 |
| `SC-33` | 多語言編譯至 WASM 範本（C++ / AssemblyScript / C#）與公開開發者文件 | P2 | Phase 3 | `[ ]` | 擴大社群生態 |

---

## 6. 穩定性、安全、發布與商業運維

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 決策說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-34` | 設定檔原子化寫入 + 自動備份 + Schema 版本遷移 | P0 | Phase 1 | `[ ]` | 杜絕斷電清空佈局 |
| `SC-35` | 連續崩潰安全模式（Safe Mode 自動隔離故障小工具）與滾動本地日誌 | P1 | Phase 2 | `[ ]` | 成熟產品必備自癒能力 |
| `SC-36` | 多語系（繁體中文優先、英、簡中、日）與鍵盤無障礙支援 | P1 | Phase 2 | `[ ]` | Day-1 預留 i18n 鍵值結構 |
| `SC-37` | 數位簽章（Azure Trusted Signing）消除 Windows SmartScreen 警告 | P1 | Phase 2 | `[ ]` | 商業正式版必備 |
| `SC-38` | 雙軌發布：獨立安裝包（增量自動更新）+ Microsoft Store (MSIX) | P1 | Phase 2 | `[ ]` | 請確認是否同步上架 Store |
| `SC-39` | 佈局設定檔匯出/匯入（`.widgetlayout`）與多情境模式切換 | P2 | Phase 3 | `[ ]` | 工作 / 遊戲 / 極簡模式一鍵切換 |
