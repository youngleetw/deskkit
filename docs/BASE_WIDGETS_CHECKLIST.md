# DeskKit 基礎小工具確認表（Base Widgets Checklist — v2.0 審核修訂版）

> 本表詳列所有官方內建小工具的產品規格、尺寸支援、Windows 11 底層數據源、互動能力與隱私策略（已整合架構審核報告建議）。  
> **架構原則**：所有官方小工具一律透過 `deskkit-sdk` + `wit/widget.wit` 編譯為 **WASM Component（`.cwasm` AOT）** 執行，並受權限遮罩控管。  
> 標記說明：`[x]` 已確認納入 ｜ `[ ]` 待確認或調整

---

## 總覽矩陣

| 編號 | 小工具名稱 | 套件 ID | 優先級 | 目標階段 | 支援尺寸 | 需管理員權限 | 確認狀態 |
| :--- | :--- | :--- | :---: | :---: | :--- | :---: | :---: |
| `BW-01` | **系統使用量（總覽 & 曲線）** | `com.deskkit.system-usage` | **P0** | Phase 0–1 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-02` | **網路狀態（網速 / 介面 / 延遲）** | `com.deskkit.network-status` | **P0** | Phase 0–1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-03` | **磁碟儲存與讀寫 I/O** | `com.deskkit.storage` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-04a` | **本機電池與電源狀態** | `com.deskkit.battery` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-04b` | **無線週邊裝置電量（HID++ / 2.4G / 藍牙 / 控制器）** | `com.deskkit.wireless-batteries` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[x]` |
| `BW-05` | **時鐘 / 世界時鐘** | `com.deskkit.clock` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-06` | **媒體正在播放（Now Playing）** | `com.deskkit.media-player` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-07` | **天氣（即時 & 預報）** | `com.deskkit.weather` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-08` | **快速便條 / 待辦清單** | `com.deskkit.notes-todo` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-09` | **番茄鐘 / 倒數計時器**（審核新增） | `com.deskkit.pomodoro` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-10` | **App / 捷徑啟動器**（審核新增） | `com.deskkit.launcher` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-11` | **日曆與即將到來行程** | `com.deskkit.calendar` | **P2** | Phase 2–3 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-12` | **照片相框（本機精選輪播）** | `com.deskkit.photos` | **P2** | Phase 3 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-13` | **音訊輸出切換與音量控制** | `com.deskkit.audio-control` | **P2** | Phase 3 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-14` | **系統運行時間與快速動作**（審核新增） | `com.deskkit.quick-actions` | **P2** | Phase 3 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-15` | **GitHub / RSS 訂閱範例**（審核新增） | `com.deskkit.feed-reader` | **P2** | Phase 3 | `4×2`, `4×4` | 否 | `[ ]` |
| `BW-16` | **進階硬體感測（溫度 / 風扇）** | `com.deskkit.hw-sensors` | **P2** | Phase 3 | `2×2`, `4×2`, `4×4` | **選配服務** | `[ ]` |
| `BW-17` | **剪貼簿最近項目**（審核候選，待隱私評估） | `com.deskkit.clipboard` | **P2** | 待評估 | `4×2`, `4×4` | 否 | `[ ]` |

---

## 各基礎小工具詳細規格確認

### `BW-01` 系統使用量（`com.deskkit.system-usage`）— P0 核心
- **尺寸佈局**：
  - `2×2`：單項重點圓環 + 即時數值（可自選 CPU / RAM / GPU）。
  - `4×2`：雙/三圓環總覽（CPU、RAM、GPU）或單項數值 + 60 秒即時 Sparkline。
  - `4×4`：完整系統儀表板（CPU 總載/頻率 + RAM 已用/總量 + GPU 負載/VRAM + 歷史曲線；**有顯示 Sparkline 時每次 tick 皆標記 dirty 確保曲線持續流動**）。
- **數據源（免提權）**：PDH `% Processor Utility` + CPU 頻率、`GlobalMemoryStatusEx`、PDH `GPU Engine` / `GPU Adapter Memory` + DXGI。
- **視覺與互動**：高負載（> 85%）語意色警示（`warning` / `danger`）；點擊切換分頁；右鍵開啟工作管理員或設定面板。
- **確認項目**：`[ ]` 確認規格無誤

---

### `BW-02` 網路狀態（`com.deskkit.network-status`）— P0 核心
- **尺寸佈局**：
  - `2×2`：連線燈號、活躍介面名稱、即時下載 `↓` 與上傳 `↑` 速率。
  - `4×2`：介面名稱 + 即時速率 + **雙線即時流量 Sparkline（rx/tx、Y 軸自動縮放）** + 內網 IP + Ping 延遲（ms）+ Wi-Fi 訊號強度。
- **數據源與審核修正（免提權）**：
  - `GetIfTable2` 過濾 NDIS LWF 篩選介面（僅計 `HardwareInterface` 且非 `FilterInterface`），以 `InterfaceLuid` 逐介面計算差值防止尖峰，並以 `GetBestRoute2` 判定預設路由主網卡。
  - **統一單位標示**：清楚標示二進位 `KiB/s` / `MiB/s` 與十進位 `Kbps` / `Mbps`（或統一採 1000 基底），避免單位混淆。
  - **Win11 24H2+ Wi-Fi 定位權限降級規格**：若系統未授權「定位」權限導致 `WlanQueryInterface` 無法讀取 SSID，提供完整優雅降級畫面（顯示介面別名、連線速率與訊號，並於設定面板附「一鍵開啟 Windows 位置權限設定」引導），不出現空白或報錯。
  - ICMP 延遲於獨立工作執行緒非同步執行（預設可開關，絕不阻塞 UI 執行緒）。
- **互動與隱私**：點擊按鈕透過 `clipboard-write-text` 複製內網 IP；「隱私馬賽克」按鈕隱藏 IP 與 SSID；預設完全離線不查公網 IP。
- **確認項目**：`[ ]` 確認規格無誤

---

### `BW-03` 磁碟儲存與讀寫 I/O（`com.deskkit.storage`）— P0
- **尺寸**：`2×2`（單磁碟機 `ProgressBar`/圓環容量 + 剩餘空間）、`4×2`（多磁碟機列表 + 即時讀寫速率）。
- **數據源**：`GetDiskFreeSpaceExW`（依頻道獨立間隔每 30s 採集）+ PDH `PhysicalDisk`（1s 讀寫速率）。
- **互動**：點擊磁碟項目經 `open-path` 開啟檔案總管；低空間（< 10%）語意色警示。
- **確認項目**：`[ ]` 確認規格無誤

---

### `BW-04a` 本機電池（P0）與 `BW-04b` 無線週邊電量監控（P1 — 參考 `Wireless-Device-Battery-Monitor`）
- **架構與對照規格（參考 [krisgfx9/Wireless-Device-Battery-Monitor](https://github.com/krisgfx9/Wireless-Device-Battery-Monitor)）**：
  - **`BW-04a`（P0，已落地）**：本機電池電量、充電狀態、剩餘估計時間、省電模式與 `IOCTL_BATTERY_QUERY_INFORMATION` 硬體健康度/循環次數（桌機無電池誠實呈現）。
  - **`BW-04b`（P1，Phase 2 規劃，納入 `power.wireless_devices` 免提權遙測頻道）**：免安裝龐大廠商套件（不依賴 G HUB / Synapse / iCUE / GG）且免核心驅動，直接以純 Rust 透過低階使用者態介面採集無線滑鼠、鍵盤、耳機與遊戲手把電量：
    - **支援協定矩陣**：
      1. **Logitech HID++ 1.0 / 2.0**：Lightspeed 2.4G 接收器與藍牙滑鼠/鍵盤精準電量與充電狀態。
      2. **標準 HID Battery Usage 與廠商 Feature Reports**：Razer HyperSpeed、SteelSeries、Corsair、HyperX、Glorious、Sony DualSense (PS4/PS5) 及主流輕量化滑鼠（LAMZU / VAXEE / Finalmouse / WLMOUSE 等）。
      3. **XInput 控制器 API**：Xbox 無線控制器電量等級。
      4. **Bluetooth / BLE GATT Battery Service & BLE 廣播封包**：通用藍牙週邊與支援 BLE 廣播的無線耳機（如 AirPods / Beats）。
    - **採集與省電策略**：於獨立 `TelemetryWorker` 背景執行緒每 **60 秒**低頻輪詢，並於系統喚醒（`WM_POWERBROADCAST`）或 USB/藍牙裝置熱插拔（`WM_DEVICECHANGE`）時即時刷新；未提供電池報告的私有接收器誠實標示「不支援」絕不估算造假。
    - **macOS 簡約視覺呈現**：2×2 / 4×2 圓環清單顯示各裝置電量百分比，低電量（`<= 15%`）切 `Danger` 紅框警示、充電中顯示 `⚡` 圖示，裝置篩選與隱藏清單收容於系統匣管理中心。
- **確認項目**：`[x]` 已將 `Wireless-Device-Battery-Monitor` 規格納入 `BW-04b` 未來開發規劃

---

### `BW-05` 時鐘 / 世界時鐘（`com.deskkit.clock`）— P0
- **尺寸**：`2×2`（數位或指針時鐘 + 日期星期）、`4×2`（最多 4 個城市世界時鐘與時差）。
- **排程最佳化**：透過 Host API `request-wakeup(at-ms)` 精準於整分喚醒（無秒針時每 60 秒才重繪一次），不參與 1 秒遙測輪詢。
- **確認項目**：`[ ]` 確認規格無誤

---

### `BW-06` ~ `BW-10`（P1 — v1.0 正式版基礎體驗小工具）
- `BW-06` **媒體正在播放（SMTC）**：`2×2` / `4×2`，使用 `Image` 顯示專輯封面與 `Button` 控制上一首/播放暫停/下一首，無縫連動 Spotify / Apple Music / Chrome / Edge。
- `BW-07` **天氣**：`2×2` / `4×2` / `4×4`，透過宿主白名單 `http-fetch` 代理查詢（如 Open-Meteo），本機快取 15–30 分鐘，手動搜尋城市優先。
- `BW-08` **快速便條 / 待辦清單**：`2×2` / `4×2` / `4×4`，桌面直接打勾完成；新增/編輯文字時彈出**Windows 標準控制項迷你輸入視窗**（完整支援中文輸入法、選取與螢幕閱讀器，送出即關閉）。
- `BW-09` **番茄鐘 / 倒數計時器（審核新增）**：`2×2` / `4×2`，直接驗證 `request-wakeup`、`Button` 互動（開始/暫停/重置）與 Toast 通知（需 Package Identity）。
- `BW-10` **App / 捷徑啟動器（審核新增）**：`2×2` / `4×2` / `4×4`，將常用應用程式、資料夾或網址釘選為整齊圖示網格，透過 `open-uri` / `open-path` 安全啟動。
- **確認項目**：`[ ]` 確認 P1 清單與優先級

---

### `BW-11` ~ `BW-17`（P2 — 延伸基礎與 SDK 範例小工具）
- `BW-11` **日曆與行程**：本機 `.ics` 訂閱與 Windows Appointments API（需 Package Identity）。
- `BW-12` **照片相框**：本機資料夾低記憶體 GPU 縮圖快取輪播。
- `BW-13` **音訊輸出切換與音量控制**：Core Audio API 一鍵切換耳機/喇叭與靜音。
- `BW-14` **系統運行時間與快速動作（審核新增）**：顯示開機時長並提供鎖定螢幕、睡眠、勿擾模式快捷按鈕。
- `BW-15` **GitHub / RSS 訂閱範例（審核新增）**：官方開源參考範例，展示如何以第三方 SDK 使用 `http-fetch` 白名單代理。
- `BW-16` **進階硬體感測（溫度 / 風扇）**：僅於安裝選配簽章系統服務後啟用。
- `BW-17` **剪貼簿最近項目（待評估）**：因涉及密碼與敏感文字隱私風險，須另行評估加密/排除密碼管理器機制後再決定是否納入。
- **確認項目**：`[ ]` 確認 P2 排程與候選項目
