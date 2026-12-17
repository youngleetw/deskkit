# DeskKit 開發內容確認表（Development Scope Checklist — v2.0 審核修訂版）

> 用途：於進入下一階段實作前，逐項核對產品功能、系統相容性與工程規格（已整合架構審核報告全部調整與新增建議）。  
> 標記說明：`[x]` 已確認納入範圍 ｜ `[ ]` 待你確認或調整 ｜ 優先級：`P0`（PoC / MVP 必做）、`P1`（v1.0 正式版必做）、`P2`（v1.5+ 迭代）  
> 2026-12-18：依 [`FUTURE_PLAN.md`](./FUTURE_PLAN.md) 的 Wave 12–15 在備註欄標註去向。`[ ]` 是「範圍待確認」，不代表完成度；實作與實測進度以 [`ROADMAP_AND_PROGRESS.md`](./ROADMAP_AND_PROGRESS.md) 為準。

---

## 1. Windows 11 桌面底層與防干擾引擎（`deskkit-desktop`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-01` | 獨立小工具視窗（非全螢幕覆蓋層）+ **圓角外透明區 `WM_NCHITTEST` 回傳 `HTTRANSPARENT`** | P0 | Phase 0 | `[ ]` | 確保圓角外透明角落 100% 透傳桌面點擊與框選 |
| `SC-02` | Z-Order 永駐底層（`WM_WINDOWPOSCHANGING` 檢查 `SWP_NOZORDER`、`WS_EX_NOACTIVATE`） | P0 | Phase 0 | `[ ]` | 不搶前景焦點、不覆蓋一般視窗 |
| `SC-03` | `Win + D` / `Win + M` / Aero Peek 顯示桌面免疫（以實際視窗階層偵測為準） | P0 | Phase 0 | `[ ]` | Build 號僅供日誌，抗 Insider 改版 |
| `SC-04` | 完全隱藏於工作列、`Alt + Tab` 與 `Win + Tab` 任務檢視 | P0 | Phase 0 | `[ ]` | `WS_EX_TOOLWINDOW` |
| `SC-05` | **系統支援範圍：Windows 11 22H2+（正式放棄 Windows 10）** | P0 | Phase 0 | `[ ]` | Win10 與 ESU 均已 EOS，主力驗證 Win11 24H2+/26300+ |
| `SC-06` | `explorer.exe` 崩潰/重啟自動恢復桌面宿主綁定與系統匣 | P0 | Phase 1 | `[ ]` | 監聽 `TaskbarCreated` |
| `SC-07` | 桌面圖標座標感知與自動避讓（新增小工具自動尋找空白處放置） | P1 | Phase 2 | `[ ]` | 採合法 `IFolderView` COM 介面 |
| `SC-08` | 虛擬桌面支援：小工具顯示於所有虛擬桌面，切換桌面時原位不動（前景切換自我檢查與自癒）；單一桌面釘選不做（工具視窗不受 `MoveWindowToDesktop` 管理，`FP-11G-1` 已移除） | P1 | Phase 2 | `[ ]` | `EVENT_SYSTEM_FOREGROUND`（僅 `WINEVENT_OUTOFCONTEXT`）＋ Owner 存活與工具視窗樣式檢查（同處理序，不在 UI 執行緒呼叫 COM）；待實機切換驗證（含無閃爍錄影） |
| `SC-09` | 快速偷看模式（Peek 快捷鍵暫時將小工具浮現於最上層，鬆開退回底層） | P1 | Phase 2 | `[ ]` | |
| `SC-09a` | **全域「暫時隱藏所有小工具」快捷鍵（直播、錄影、截圖專用）** | P1 | Phase 1 | `[ ]` | 審核新增：高頻剛需 |

---

## 2. 渲染管線、互動排版與視覺體驗（`deskkit-render` / `deskkit-app`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-10` | macOS 網格規範：`2×2`、`4×2`、`4×4`（選配 `6×4`），**單一 DIP 真相來源於 `deskkit-common`** | P0 | Phase 0 | `[ ]` | 消除兩處尺寸常數衝突 |
| `SC-11` | **統一 GPU 管線改採 `IDCompositionDevice3` + `IDCompositionSurface` + 自模糊桌布主方案** | P0 | Phase 0 | `[ ]` | 單次全域 `Commit()` 免 VSync 阻塞；P0-02 實機對照 DWM Backdrop 後定案 |
| `SC-11a` | Taffy 結合 DirectWrite `GetMetrics` 真實文字量測 + 筆刷/字型快取 + `DeviceLost` 自癒 + WARP 離屏測試 | P0 | Phase 0 | `[ ]` | 解決 HStack 文字塌為 0 與驅動重設問題 |
| `SC-12` | 自由拖移（DComp Transform 零重繪）、磁吸輔助線、落點預覽與工作列安全區避讓 | P0 | Phase 1 | `[ ]` | 確保 120Hz/240Hz 流暢度 |
| `SC-13` | 鎖定佈局 / 編輯模式切換 + **首次啟動引導（預設擺好 3 個小工具並提示編輯模式）** | P0 | Phase 1 | `[ ]` | 審核新增引導體驗 |
| `SC-14` | **非常駐互動 UI（小工具庫、設定面板、便條文字輸入）改用標準控制項，用完即關** | P0 | Phase 1 | `[ ]` | 審核調整：原生支援 IME/TSF/游標/選取/螢幕閱讀器且不佔常駐記憶體 |
| `SC-14a` | **小工具堆疊（Smart Stack）**：同一網格疊放多個小工具，以滑鼠滾輪切換 | P1 | Phase 1 | `[ ]` | 審核新增：節省桌面空間且高度還原 macOS 體驗；Wave 8–9、11D 已實作，待實機（ROADMAP 4.6） |
| `SC-15` | 即時數字強制等寬字體（`DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES`）防止跳動 | P0 | Phase 0 | `[ ]` | |
| `SC-16` | 淺色 / 深色 / 跟隨系統 / **單色桌布取色（Tinted，重用桌布管線）** / **`HighContrast` 高對比主題** | P1 | Phase 1–2 | `[ ]` | 監聽 `WM_SETTINGCHANGE` 與 `SPI_GETHIGHCONTRAST` |
| `SC-16a` | 選配「開啟前景視窗時小工具自動淡出/單色化，回到桌面恢復」（macOS Sonoma 行為） | P2 | Phase 2 | `[ ]` | 審核新增：進一步降低視覺干擾 |

---

## 3. 執行緒模型、多螢幕、DPI 與效能電力保護

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-17` | Per-Monitor DPI v2（`WM_DPICHANGED` 套用建議 `RECT` 並同步 Resize Surface） | P0 | Phase 0 | `[ ]` | 跨不同縮放比螢幕拖移零模糊 |
| `SC-17a` | **明確執行緒模型：UI 執行緒 + 遙測工作執行緒 + 單一合併計時器（`CreateWaitableTimerEx`）** | P0 | Phase 0 | `[ ]` | 阻塞 I/O 不進 UI 執行緒，待機 CPU 壓至 `< 0.3%` |
| `SC-18` | **單螢幕獨立全螢幕遊戲/簡報休眠**（`SetWinEventHook` + `MonitorFromWindow`）與鎖屏休眠 | P0 | Phase 0 | `[ ]` | 審核修正：主螢幕玩遊戲時副螢幕小工具不無謂停擺 |
| `SC-19` | 視窗完全遮擋降載（被最大化視窗蓋住時暫停 GPU 重繪） | P1 | Phase 1 | `[ ]` | |
| `SC-20` | 筆電省電模式 / 純電池自適應降頻（例如 1s → 3s） | P1 | Phase 2 | `[ ]` | |
| `SC-21` | 多螢幕拓撲指紋記憶（EDID 指紋 + DIP 網格座標持久化；外接螢幕拔插自動還原） | P1 | Phase 1–2 | `[ ]` | Phase 1 起即定型持久化格式免遷移 |
| `SC-22` | 睡眠 / 休眠 / 快速啟動喚醒後自動重建遙測與網路控制代碼 | P0 | Phase 1 | `[ ]` | 監聽 `WM_POWERBROADCAST` |

---

## 4. 集中式遙測與權限強制實施（`deskkit-telemetry`）

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-23` | 參考計數按需採集 + 依頻道獨立最小間隔 + **分段快照權限遮罩推送** | P0 | Phase 0 | `[ ]` | 杜絕未授權小工具拿到全量系統數據 |
| `SC-23a` | 精準網速採集：過濾 NDIS LWF 篩選介面、`InterfaceLuid` 逐介面差值、`GetBestRoute2` 主網卡 | P0 | Phase 0 | `[ ]` | 修正重複計算與網卡切換尖峰 |
| `SC-24` | 主程式 100% 標準使用者（Non-Admin）執行，開機自啟免 UAC 彈窗 | P0 | Phase 1 | `[ ]` | |
| `SC-25` | 選配獨立簽章硬體感測服務（CPU/主機板溫度與風扇轉速） | P2 | Phase 3 | `[ ]` | 嚴禁使用 `WinRing0x64.sys`；**2026-12-18 移除**：需要簽章的核心驅動；保留 ACPI 溫度區域與驅動回報的顯示卡溫度（見 `FUTURE_PLAN.md` 附錄 A） |
| `SC-25a` | **無線週邊裝置電量遙測頻道（`power.wireless_devices`）**：參考 `krisgfx9/Wireless-Device-Battery-Monitor`，純使用者態 HID++ / HID Feature Reports / XInput / BLE GATT 免廠商套件採集 | P1 | Phase 2 | `[x]` | 60s 低頻輪詢 + 熱插拔/喚醒刷新，免核心驅動 |

---

## 5. 原生小工具開發 SDK（WIT 0.2）、AOT 沙盒與工具鏈

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-26` | **真正的 WASM Component Model Dogfooding**：`wit/widget.wit` v0.2（扁平 `list<ui-node>`）+ `export_widget!` + `wasm32-wasip2` | P0 | Phase 0 | `[ ]` | 官方小工具預設走 WASM 載入；原生僅保留 `--trusted-native` 除錯 |
| `SC-26a` | **AOT 預編譯（`.cwasm`）無常駐 Cranelift JIT 正式版** | P0 | Phase 0 | `[ ]` | 達成 Private Bytes `< 18 MB` 與冷啟動 `< 200 ms` 關鍵 |
| `SC-27` | 強化 WASM 安全沙盒：8 MiB 記憶體上限 + `memory_reservation` + Fuel + **`epoch_interruption` 牆鐘上限** + **熔斷器半開重試與手動啟用** | P0 | Phase 0 | `[ ]` | 兼顧防當機與偶發錯誤自癒 |
| `SC-27a` | **Manifest 強型別與合法遙測頻道註冊表驗證** + 第三方資料夾隔離、KV 配額與單小工具流量上限 | P0–P1 | Phase 0–1 | `[ ]` | 拒絕未知權限與資源濫用 |
| `SC-28` | 宣告式 `manifest.toml` `config-schema` 自動生成設定表單 + **小工具權限安裝確認對話框** | P0–P1 | Phase 1 | `[ ]` | 審核新增：類手機 App 權限知情同意 |
| `SC-29` | 完整原生 UI 原語：`VStack`/`HStack`/`Grid`/`Spacer`/`Text`/`Button(action-id)`/`Image`/`RingGauge`/`ArcGauge`/`ProgressBar`/雙線 `Sparkline`（自動縮放）/語意色/Hover 與 `accessible-label` | P0 | Phase 0 | `[ ]` | 讓互動按鈕與所有規劃小工具真正可實作 |
| `SC-29a` | 完整 Host API：`request-wakeup(at-ms)`、`http-fetch`（白名單）、`clipboard-write-text`、`open-uri`/`open-path`、`locale/i18n` | P0 | Phase 0 | `[ ]` | 全部受 Manifest 權限控管 |
| `SC-30` | `VectorCanvas` 向量繪圖逃生艙（指針時鐘、雷達、客製化圖表） | P1 | Phase 3 | `[ ]` | → `NW-B4`（WIT 0.3，Wave 13C） |
| `SC-31` | `wgt` CLI 完整工具鏈：`init` / `dev`（**獨立多尺寸 `2×2`/`4×2`/`4×4` + 深淺色預覽視窗**）/ `pack`（AOT `.cwasm`）/ `verify` / **WARP PNG 快照測試** | P1 | Phase 2–3 | `[ ]` | 審核強化 DX 與自動化視覺回歸 |
| `SC-32` | 可信官方 Native C-ABI 外掛通道（經數位簽章驗證）與多語言 WASM 範本（C++ / AssemblyScript / C#） | P2 | Phase 3 | `[ ]` | **2026-12-18**：C-ABI 外掛通道移除（與「官方與第三方同一條管線」抵觸）；多語言範本延後到 1.0 之後 |

---

## 6. 無障礙、穩定性、CI 與發布運維

| 編號 | 項目內容 | 優先級 | 目標階段 | 確認狀態 | 備註 / 審核調整說明 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| `SC-34` | 設定與佈局檔原子化寫入（EDID + DIP 格式）+ 自動備份 + Schema 版本遷移 | P0 | Phase 1 | `[ ]` | |
| `SC-35` | **本機 `MiniDumpWriteDump` 當機轉儲（預設不上傳、可手動匯出）+ Handle/GDI/USER 物件數量自我監控** + 安全模式 | P1 | Phase 1–2 | `[ ]` | 審核新增：成熟產品必備診斷力 |
| `SC-36` | **多語系（繁中/英/簡中/日）+ UI Automation Provider（`WM_GETOBJECT` → `IRawElementProviderSimple` 螢幕閱讀器完整支援）+ 鍵盤無障礙** | P1 | Phase 1–2 | `[ ]` | 審核修正：D2D 自繪不能只做鍵盤支援，必須讓螢幕閱讀器讀得到；多語系 → `R-22`（Wave 14F／15B） |
| `SC-37` | 數位簽章（Azure Trusted Signing）消除 Windows SmartScreen 警告 | P1 | Phase 2 | `[ ]` | → `FP-123`，**需要擁有者決定**憑證來源 |
| `SC-38` | **Phase 1 提早導入 Package Identity（MSIX / Sparse Package）**，並支援雙軌發布（Microsoft Store + 官網增量更新） | P0–P1 | Phase 1–2 | `[ ]` | 審核調整：StartupTask、Toast 與 WinRT API 均需套件身分；→ `FP-40`（Wave 15C） |
| `SC-39` | **GitHub Actions (`windows-latest`) CI + `cargo-deny` + `cargo-machete` + Dependabot/Renovate** | P0–P1 | Stage 0–Phase 1 | `[ ]` | 審核新增：自動化品質與依賴更新守門 |
| `SC-40` | 佈局設定檔匯出/匯入（`.widgetlayout`）與多情境模式切換（工作/遊戲/極簡） | P2 | Phase 3 | `[ ]` | Wave 11E 已實作（副檔名為 `.deskkitlayout`，情境取代固定模式），待實機（ROADMAP 4.8） |
