# DeskKit 基礎小工具確認表（Base Widgets Checklist — v2.0 審核修訂版）

> 本表詳列所有官方內建小工具的產品規格、尺寸支援、Windows 11 底層數據源、互動能力與隱私策略（已整合架構審核報告建議）。  
> **架構原則**：所有官方小工具一律透過 `deskkit-sdk` + `wit/widget.wit` 編譯為 **WASM Component（`.cwasm` AOT）** 執行，並受權限遮罩控管。  
> 標記說明：`[x]` 已確認納入 ｜ `[ ]` 待確認或調整  
> 2026-12-18：`BW-16`、`BW-17` 移除，`BW-12`、`BW-15` 改由 `NW-*` 項目接手（見 [`FUTURE_PLAN.md`](./FUTURE_PLAN.md) 附錄 A）；各小工具的實機驗證見 [`ROADMAP_AND_PROGRESS.md`](./ROADMAP_AND_PROGRESS.md) 第 4 節。

---

## 目前的 15 個官方小工具

官方小工具先由 22 個合併為 10 個，再加上鬧鐘、計時、相簿、便條紙與快速控制共 15 個，原始碼在 `widgets/`。多數套件以設定 `mode` 切換顯示內容；舊套件的原始碼已移除，
使用者的設定與資料在啟動時自動換到新套件（對照表：`crates/deskkit-common/src/family/migration.rs`）。
下方以 `BW-*` 編號的規格沿用合併前的套件 ID，仍是各顯示內容要做到的事；尺寸以這張表為準。

| 小工具 | 套件 ID | 支援尺寸 | 顯示內容（`mode`） | 對應的規格與舊套件 | 實機確認 |
| :--- | :--- | :--- | :--- | :--- | :---: |
| **系統監測** | `com.deskkit.system-monitor` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 系統總覽 `overview`<br>處理器 `cpu`<br>記憶體 `memory`<br>顯示卡 `gpu`<br>程式排行 `processes` | `BW-01` system-usage<br>`BW-18` cpu-cores<br>`BW-23` memory<br>`BW-21` gpu-monitor<br>`BW-19` top-processes | `[ ]` 尚未實測 |
| **磁碟與網路** | `com.deskkit.io-network` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 磁碟活動 `disk-io`<br>儲存空間 `disk-space`<br>網路狀態 `network` | `BW-20` disk-activity<br>`BW-03` storage<br>`BW-02` network-status | `[ ]` 尚未實測 |
| **電力與裝置** | `com.deskkit.power` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 裝置電量 `multi-device`<br>單一裝置 `single-device` | `BW-04a`／`BW-04b` battery<br>device-battery | `[ ]` 尚未實測 |
| **日期與時間** | `com.deskkit.time` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 行事曆 `calendar`<br>時鐘 `clock`<br>倒數日 `countdown`<br>時間進度 `progress` | `BW-11` calendar<br>`BW-05` clock<br>`BW-24` countdown<br>`BW-25` time-progress | `[ ]` 尚未實測 |
| **鬧鐘** | `com.deskkit.alarm` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | 新增 | `[ ]` 尚未實測 |
| **待辦** | `com.deskkit.focus` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | `BW-08` notes-todo | `[ ]` 尚未實測 |
| **計時** | `com.deskkit.timer` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 倒數計時 `timer`<br>碼錶 `stopwatch`<br>番茄鐘 `pomodoro` | `BW-09` pomodoro（番茄鐘由 `com.deskkit.focus` 搬來） | `[ ]` 尚未實測 |
| **便條紙** | `com.deskkit.sticky` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | 新增：四種顏色，一張卡片最多八則；文字只存在卡片自己的資料 | `[ ]` 尚未實測 |
| **快速控制** | `com.deskkit.controls` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | 新增：Wi-Fi、藍牙、深色模式、HDR、亮度與音量 | `[ ]` 尚未實測 |
| **媒體與音效** | `com.deskkit.media` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 正在播放 `now-playing`<br>音量 `volume-mixer` | `BW-06` media-player<br>`BW-13`／`BW-14` quick-actions | `[ ]` 尚未實測 |
| **天氣預報** | `com.deskkit.weather` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | `BW-07`（ID 不變） | `[ ]` 尚未實測 |
| **相簿** | `com.deskkit.album` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | `BW-12` photos | `[ ]` 尚未實測 |
| **股市資訊** | `com.deskkit.stocks` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | `BW-22`（ID 不變） | `[ ]` 尚未實測 |
| **AI 使用量** | `com.deskkit.ai-usage` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | ID 不變 | `[ ]` 尚未實測 |
| **啟動器** | `com.deskkit.launcher` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | `BW-10`（ID 不變） | `[ ]` 尚未實測 |
| **相簿** | `com.deskkit.album` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | — | 新增：輪流顯示資料夾裡的照片，只讀取、不複製；小工具拿不到路徑與檔名 | `[ ]` 尚未實測 |
| **家庭**（實驗） | `com.deskkit.home` | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 樣式：裝置總覽、單一裝置、場景 | 新增：開關與調整家裡的裝置、執行場景；小工具拿不到位址與金鑰。只以示意資料與離屏圖檢查 | `[ ]` 尚未實測 |

「尚未實測」：已通過單元測試與沙盒載入檢查，還沒有在真實桌面上逐項操作；行事曆、待辦與 AI 使用量也沒有以真實帳號登入驗證。

---

## 總覽矩陣（合併前的規格編號）

| 編號 | 小工具名稱 | 套件 ID | 優先級 | 目標階段 | 支援尺寸 | 需管理員權限 | 確認狀態 |
| :--- | :--- | :--- | :---: | :---: | :--- | :---: | :---: |
| `BW-01` | **系統使用量（總覽 & 曲線）** | `com.deskkit.system-usage` | **P0** | Phase 0–1 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-02` | **網路狀態（網速 / 介面 / 延遲）** | `com.deskkit.network-status` | **P0** | Phase 0–1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-03` | **磁碟儲存與讀寫 I/O** | `com.deskkit.storage` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-04a` | **本機電池與電源狀態** | `com.deskkit.battery` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-04b` | **無線週邊裝置電量（HID++ / 2.4G / 藍牙 / 控制器）** | `com.deskkit.wireless-batteries` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-05` | **時鐘 / 世界時鐘** | `com.deskkit.clock` | **P0** | Phase 1 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-06` | **媒體正在播放（Now Playing）** | `com.deskkit.media-player` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-07` | **天氣（即時 & 預報）** | `com.deskkit.weather` | **P1** | Phase 2 | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 否 | `[ ]` |
| `BW-08` | **快速便條 / 待辦清單** | `com.deskkit.notes-todo` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-09` | **番茄鐘 / 倒數計時器**（審核新增） | `com.deskkit.pomodoro` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-10` | **App / 捷徑啟動器**（審核新增） | `com.deskkit.launcher` | **P1** | Phase 2 | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 否 | `[ ]` 已實作（Wave 11A）、待實機驗證 |
| `BW-11` | **日曆與即將到來行程** | `com.deskkit.calendar` | **P2** | Phase 2–3 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` |
| `BW-12` | **照片相框（本機精選輪播）** | `com.deskkit.photos` | **P2** | Phase 3 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` → `NW-D5`（Wave 14C） |
| `BW-13` | **音訊輸出切換與音量控制** | `com.deskkit.audio-control` | **P2** | Phase 3 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-14` | **系統運行時間與快速動作**（審核新增） | `com.deskkit.quick-actions` | **P2** | Phase 3 | `2×2`, `4×2` | 否 | `[ ]` |
| `BW-15` | **GitHub / RSS 訂閱範例**（審核新增） | `com.deskkit.feed-reader` | **P2** | Phase 3 | `4×2`, `4×4` | 否 | `[ ]` → `NW-C8`（GitHub）、`NW-C9`（RSS），Wave 14C |
| `BW-16` | **進階硬體感測（溫度 / 風扇）** | `com.deskkit.hw-sensors` | **P2** | Phase 3 | `2×2`, `4×2`, `4×4` | **選配服務** | `[ ]` **已移除**（需要簽章的核心驅動） |
| `BW-17` | **剪貼簿最近項目**（審核候選，待隱私評估） | `com.deskkit.clipboard` | **P2** | 待評估 | `4×2`, `4×4` | 否 | `[ ]` **已移除**，由 `NW-C13` 片語小工具取代 |
| `BW-18` | **處理器核心（每邏輯處理器負載 / 頻率）** | `com.deskkit.cpu-cores` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4`, `6×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-19` | **處理序排行（處理器 / 記憶體）** | `com.deskkit.top-processes` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4`, `6×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-20` | **磁碟活動（活動時間 / 讀寫速率）** | `com.deskkit.disk-activity` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-21` | **顯示卡監測（各引擎 / 專用與共用記憶體 / 溫度）** | `com.deskkit.gpu-monitor` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-22` | **股市資訊（台股 + 美股報價 / 漲跌幅 / 走勢線）** | `com.deskkit.stocks` | **P1** | Phase 2 | `1×2`, `2×1`, `2×2`, `4×2`, `2×4`, `4×4`, `6×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-23` | **記憶體（使用率 / 可用 / 已認可 / 快取）** | `com.deskkit.memory` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4`, `6×4` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-24` | **倒數日（倒數 / 紀念日正數 / 每年重複）** | `com.deskkit.countdown` | **P1** | Phase 2 | `2×2`, `4×2` | 否 | `[ ]` 已實作、待實機驗證 |
| `BW-25` | **時間進度（今天 / 本週 / 本月 / 今年）** | `com.deskkit.time-progress` | **P1** | Phase 2 | `2×2`, `4×2`, `4×4` | 否 | `[ ]` 已實作、待實機驗證 |

---

## 各基礎小工具詳細規格確認

### `BW-01` 系統使用量（`com.deskkit.system-usage`）— P0 核心
- **尺寸佈局**：
  - `2×2`：單項重點圓環 + 即時數值（可自選 CPU / RAM / GPU）。
  - `4×2`：雙/三圓環總覽（CPU、RAM、GPU）或單項數值 + 30 秒即時 Sparkline。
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

### `BW-04a` 本機電池（P0）與 `BW-04b` 無線週邊電量監控（P1）
- **架構**（無線裝置的協定依介面規格重新撰寫。規格由另一組以自己的話整理自公開資料與其他開源專案的觀察，實作時不閱讀那些專案的程式碼；比對後沒有發現沿用其程式碼。重寫後的程式全部型號尚未實機驗證）：
  - **`BW-04a`（P0，已落地）**：本機電池電量、充電狀態、剩餘估計時間、省電模式與 `IOCTL_BATTERY_QUERY_INFORMATION` 硬體健康度/循環次數（桌機無電池誠實呈現）。
  - **`BW-04b`（P1，Phase 2 規劃，納入 `power.wireless_devices` 免提權遙測頻道）**：免安裝龐大廠商套件（不依賴 G HUB / Synapse / iCUE / GG）且免核心驅動，直接以純 Rust 透過低階使用者態介面採集無線滑鼠、鍵盤、耳機與遊戲手把電量：
    - **支援協定矩陣**：
      1. **Logitech HID++ 1.0 / 2.0**：Lightspeed 2.4G 接收器與藍牙滑鼠/鍵盤精準電量與充電狀態。
      2. **標準 HID Battery Usage 與廠商 Feature Reports**：Razer HyperSpeed、SteelSeries、Corsair、HyperX、Glorious、Sony DualSense (PS4/PS5) 及主流輕量化滑鼠（LAMZU / VAXEE / Finalmouse / WLMOUSE 等）。
      3. **XInput 控制器 API**：Xbox 無線控制器電量等級。
      4. **Bluetooth / BLE GATT Battery Service & BLE 廣播封包**：通用藍牙週邊與支援 BLE 廣播的無線耳機（如 AirPods / Beats）。
    - **採集與省電策略**：於獨立 `TelemetryWorker` 背景執行緒每 **60 秒**低頻輪詢，並於系統喚醒（`WM_POWERBROADCAST`）或 USB/藍牙裝置熱插拔（`WM_DEVICECHANGE`）時即時刷新；未提供電池報告的私有接收器誠實標示「不支援」絕不估算造假。
    - **macOS 簡約視覺呈現**：2×2 / 4×2 圓環清單顯示各裝置電量百分比，低電量（`<= 15%`）切 `Danger` 紅框警示、充電中顯示 `⚡` 圖示，裝置篩選與隱藏清單收容於系統匣管理中心。
- **確認項目**：`[x]` 已將無線週邊電量納入 `BW-04b` 未來開發規劃
- **實際支援範圍（2026-12-24，全部依規格撰寫，沒有在任何裝置上實機驗證）**：協定在 `crates/deskkit-battery`，Windows 收發在 `crates/deskkit-telemetry/src/wireless`；完整清單以 `deskkit_battery::registry` 為準。
  - 預設詢問：Logitech HID++（接收器、直接連接與部分耳機）、Razer 滑鼠鍵盤、SteelSeries、Corsair、ASUS、HyperX 的部分型號、ASTRO、Audeze Maxwell、Jabra、EPOS H3PRO、Flydigi（Apex 5／6、Vader 5 Pro）、NVIDIA SHIELD、MCHOSE V9／X9、FIFINE、MOONDROP，以及格式有公開資料佐證的代工方案滑鼠與鍵盤（`crates/deskkit-battery/src/odm`）。
  - 只接收、不送出查詢：DualSense／DualShock 4、INZONE、PULSE 3D、Nintendo、8BitDo 手把、SInput、Steam Controller、Luna、AULA G9、雷柏 VT／V30 系列滑鼠（第一代的 `BB` 與第二代的 `07` 報告）與 V700DIY、aesco A83 Air、Razer BlackShark V2 Pro（PlayStation），以及 AirPods／Beats 的藍牙廣播（左右耳與充電盒，只在同型號已連接到這台電腦時）。
  - 預設關閉（「嘗試讀取未實測的裝置」；在「電力與裝置」的設定頁，適用於所有裝置電量小工具，切換後立即生效；`layout.json` 的 `try_unverified_batteries`，沒有寫明 `true` 就是關閉）：只在單一專案觀察到或規格標為未測試的查詢，例如 GameSir、HECATE、EDIFIER、XIBERIA、Lenovo VoIP、Turtle Beach Stealth 600 Gen 3、較舊的 Flydigi（04B4:2412）、Keychron Nape Pro、雷柏 MT760／MT760 NL／VT7 ULTRA NL、VT3SE 系列、V500 Pro 鍵盤，與只有型號清單的雷柏機種。
  - 沒有讀到的裝置（只以模擬的介面測試，尚未實機驗證）：認得的產品與原因列在設定頁（`Engine::unread`、`Buds::unread`），等著開啟讀取的數量以 `devices_waiting` 傳給卡片，只在沒有任何裝置可顯示時才說。關閉開關時不列舉序列埠，所以 ATK N9 不會列為「可以開啟讀取」。「列出偵測到的裝置」按下時才另外讀取產品名稱（USB 字串，不送出報告），藍牙裝置的名稱不列。
  - 實機確認過的產品記在 `deskkit_battery::registry::VERIFIED`（產品 ID、名稱、日期、來源），加了一行就預設讀取；目前是空的。雷柏 VT9 Pro 只聽不問，本來就預設讀取，不需要這一行。
  - 藍牙耳機與喇叭（`crates/deskkit-battery/src/buds`，全部未在實機驗證）：
    - 預設開啟，只接收：Windows 自己的藍牙電量（0 視為未知；耳機斷線後不再顯示留下的舊數值）、Fast Pair 廣播（發送位址必須就是已連接的那部裝置，因此很少收得到；數值最多保留 5 分鐘）。
    - 預設關閉（同一個「嘗試讀取未實測的裝置」開關）：任何由 DeskKit 開啟的連線。先收聽 Fast Pair 訊息流（不送出任何東西）；它沒有電量時才用廠商的服務：Samsung Galaxy Buds、Nothing／CMF、Sony、Soundcore、華為／榮耀、Moto Buds。EMBERTON II 與 JBL（Charge 6、Flip 7、Live 770NC）的電量在低功耗藍牙那一側，只在 Windows 已顯示該側連上時才讀，因此多半不會有數值。
    - 限制：只對已配對而且此刻已連接的裝置；麥克風使用中不開啟；一次一條，讀完立即關閉（開啟最多 4 秒）；成功後 10 分鐘再讀，連續失敗時依序等 3、12、45 分鐘（之後都是 45 分鐘）；發現其他程式正在使用時，這次執行期間不再開啟（關閉再開啟開關可重試）。
    - Sony：電量指令 22 在第一代機型屬於關機指令範圍，只有同一條連線上收到剛好 8 個位元組的協定資訊後才組得出來（`Generation2`）；沒有回答就停止。WH-1000XM6 不詢問。能送出的訊框全部列在 `buds/frame.rs` 的允許清單，由測試逐一比對。
  - 雷柏 VT9 Pro 接收器（24AE:185A）**只聽不問**：公開專案記載反覆以控制管道讀取輸入報告會讓同系列滑鼠卡死，所以對 185A、1200、4400、1231、4431、1601 不送任何查詢，也不讀 feature 或標準電量欄位，開關打開也一樣（`ListenOnly` 與測試 `nothing_can_be_sent_to_the_listening_series`）。只以唯讀方式開啟 `FF00:0002`、輸入長度剛好 7 的集合，首次最多聽 5 秒，收不到就維持沒有讀數；記錄檔在狀態改變時各寫一行（讀到／沒有收到報告／收到但不能採用），不含報告內容。使用者回報 VT9 Pro 可以運作，用的是先前交付的測試版：它的舊程式同樣只被動收聽 24AE:185A（`FF00:0002`、7 位元組的 `BB` 報告），沒有送出任何東西。所以「只聽不問」的方式有一部實機支持；**現在重寫的讀取程式本身還沒有實機測試**，充電狀態、以及是否與雷柏軟體顯示的電量一致也都還不知道。
  - 第二輪新增（全部尚未實機驗證）：ZOWIE、WLMouse、Glorious、Pulsar 的 Sonix 接收器、達爾優、CHERRY、ATK／VXE／VGN、ATK N9 耳機（虛擬序列埠，獨占開啟，被占用就略過）、Darmoshark、WAIZOWL。Glorious 第二代無線（093A）只聽不問、預設開啟；其餘查詢都在上面的開關之後。ZOWIE 只送兩個固定的讀取請求；Pulsar 5402 等接收器絕不送 Compx 請求，前一個請求沒有答案之前不送第二個。
  - 第三輪新增（全部尚未實機驗證，查詢都在上面的開關之後）：見 `deskkit_battery::registry` 引用的 `headsets_more`、`hyperx_more`、`razer_more`、`controllers_more`，以及 `odm` 的 `shared_mice`、`single_more`、`keyboards_more`、`keychron_mice`、`nearlink`。Bloody 滑鼠只聽不問；Keychron 接收器先確認連著認得的滑鼠才問電量；QCY H3 Pro 向 Windows 的電池裝置讀取，只開啟路徑含該產品 ID 的電池。
  - 手機電量（`layout.json` 的 `phone_link_battery`，預設關閉，與上面的開關無關）：只讀「手機連結」的 `StartMenuCompanion.json`，只取名稱、電量與充電，其餘立刻丟棄，不記錄也不儲存；「複製裝置報告」以「手機」代替名稱。英文與日文比對完整字串；中文（繁、簡）要整句都由已知的電量與連線用詞組成才採用，還沒看過真正的字樣；其他語言什麼都不顯示。只以自行編寫的檔案測試過。
  - 能送出的報告以允許清單限制：`crates/deskkit-battery/src/allowed_frames.txt` 逐協定列出，測試以多種回覆推動每一部列出的裝置並逐一核對；另有測試確認整份對照表沒有一個集合會同時被當成兩種產品來問。
  - 沒有回應的處理：睡眠、關機或沒有回應的裝置不會停用，間隔由 1 分鐘逐步拉長到 30 分鐘；答非所問，或顯示醒著卻沒有電量，連續 3 次才停用到重新插拔。
  - 系統來源：藍牙電量屬性、XInput（四段）、標準 HID 電量欄位（usage page 06、0D、85）。
  - 不支援：需要切換接收器模式的 Razer Barracuda／BlackShark V3 等、需要獨占序列埠的 INZONE H7／H9、必須即時逐段確認的 Bytech「Wireless 8K」接收器，以及多款產品共用識別碼又沒有名稱可分辨的裝置。
  - 只回報電壓的裝置以一條自訂的單顆鋰電池近似曲線換算，取到 10%，標示「約」；只回報段數的裝置平均分配。
  - 左右耳、充電盒、舊讀數的時間與「不知道是否充電」經 WIT 0.6 的選填欄位傳給小工具。
  - 每部裝置的狀態改變時寫一行日誌：產品名稱、狀態、電量或原因，不含裝置路徑、序號或位址。

---

### `BW-05` 時鐘 / 世界時鐘（`com.deskkit.clock`）— P0
- **尺寸**：`2×2`（數位或指針時鐘 + 日期星期）、`4×2`（最多 4 個城市世界時鐘與時差）。
- **排程最佳化**：透過 Host API `request-wakeup(at-ms)` 精準於整分喚醒（無秒針時每 60 秒才重繪一次），不參與 1 秒遙測輪詢。
- **確認項目**：`[ ]` 確認規格無誤

---

### `BW-06` ~ `BW-10`（P1 — v1.0 正式版基礎體驗小工具）
- `BW-06` **媒體正在播放（SMTC）**：`2×2` / `4×2`，使用 `Image` 顯示專輯封面與 `Button` 控制上一首/播放暫停/下一首，無縫連動 Spotify / Apple Music / Chrome / Edge。
- `BW-07` **天氣**：七種尺寸（`2×2` 以外都顯示今天的降雨機率，未知時顯示「--」；`2×2` 以上標題列有「立即更新」按鈕；`2×4` 以上有逐時預報，`4×4` 為 6 天、`6×4` 最多 10 天，另有日出日落、紫外線、氣壓、陣風與雨量），透過宿主白名單 `http-fetch` 代理查詢（如 Open-Meteo），本機快取 15–30 分鐘，手動搜尋城市優先。
- `BW-08` **快速便條 / 待辦清單**：`2×2` / `4×2` / `4×4`，桌面直接打勾完成；新增/編輯文字時彈出**Windows 標準控制項迷你輸入視窗**（完整支援中文輸入法、選取與螢幕閱讀器，送出即關閉）。
  - **Wave 7 對話框重新設計**：輸入對話框改以自繪（owner-draw）方式實作，配色與小工具主題同步（淺色／深色玻璃表面、`Segoe UI` + ClearType 文字）、圓角面板與強調色按鈕（Hover／Pressed 態），取代舊版樸素系統樣式。
  - **Wave 7 雲端同步**：
    - **外部待辦（`crates/deskkit-connect/src/todo.rs` + `todo/todo_caldav.rs`）**：宿主背景執行緒同步 **Google 工作**、**Microsoft To Do**（授權碼 + PKCE、系統預設瀏覽器 OAuth，與行事曆共用 `calendar/oauth.rs` 的回路埠與 DPAPI 權杖保存）與 **iCloud 提醒事項**（CalDAV，Apple ID + 應用程式密碼 Basic auth）；同步結果以 `todo_state`／`todo_account_state` 回寫小工具設定（30 秒節流）。Google 與 Microsoft 項目可修改文字與到期日：待存的修改以 DPAPI 加密保存（`todo/outbox.rs`），送出前先讀取比對，只以 `PATCH` 送改過的欄位（`todo/write_back.rs`），狀態以 `todo_edits_state` 回報（只在記憶體，不寫入設定檔）。
    - **小工具端**：雲端項目接在本機項目之後顯示（本機項目仍持久化於 `notes_raw`，雲端項目不寫入）；勾選雲端項目本地樂觀更新並回寫完成狀態；卡片顯示「雲端同步：<帳號>」狀態列、同步訊息與失敗提示；提供立即同步與各帳號連結／中斷動作。
    - 登入一律在預設瀏覽器完成，設定頁沒有任何帳號、密碼或用戶端 ID 的輸入欄；用戶端由編譯時的環境變數提供（見 `docs/RELEASING.md`），沒有提供的版本不顯示該服務。iCloud 沒有瀏覽器登入，不能再新增；已連結的照常同步並可中斷連結。**僅有單元測試，尚未以真實帳號實機驗證。**
- `BW-09` **番茄鐘 / 倒數計時器（審核新增）**：`2×2` / `4×2`，直接驗證 `request-wakeup`、`Button` 互動（開始/暫停/重置）與 Toast 通知（需 Package Identity）。
- `BW-10` **App / 捷徑啟動器（審核新增）**：`1×2` / `2×1` / `2×2` / `4×2` / `2×4` / `4×4` / `6×4`，將常用應用程式、資料夾或網址釘選為整齊圖示網格，透過 `open-uri` / `open-path` 安全啟動。**Wave 11A 已實作、待實機驗證**：改以宿主動作 `launcher.open`（小工具只送出第 N 個項目，目標由宿主從設定讀取並在背景驗證後以 `ShellExecuteExW` 開啟），支援 `https://`、`http://`、`mailto:`、本機資料夾、App 與常見文件；拒絕網路位置、指令碼與帶參數的系統程式捷徑。
- **確認項目**：`[ ]` 確認 P1 清單與優先級

---

### `BW-11` ~ `BW-17`（P2 — 延伸基礎與 SDK 範例小工具）
- `BW-11` **日曆與行程**：本機 `.ics` 訂閱與 Windows Appointments API（需 Package Identity）。
  - **外部行事曆（`crates/deskkit-connect/src/calendar.rs` + `calendar/`）**：宿主背景執行緒抓取今天起 14 天的行程並回寫 `calendar_events_state`；小工具於 `4×2`／`4×4`／`6×4` 顯示近期行程，並在月曆上以小圓點標記有行程的日期。
    - **ICS 訂閱網址**（`https://`／`webcal://`，最多 4 個）：已以 Google 公開的台灣節日行事曆實際連線驗證。時區以 ICS 內附 `VTIMEZONE` 換算；未附者退回內建固定偏移表（不含日光節約）或本機時區。不支援 `RDATE` 與次日以下頻率。
    - **Google 日曆 OAuth**（`calendar.readonly`）與 **Microsoft 365 OAuth**（Graph `Calendars.Read offline_access`，`/common` 租戶、公用用戶端）：授權碼 + PKCE、系統預設瀏覽器、`127.0.0.1` 隨機埠回呼。**僅有單元測試（網址組裝、PKCE、回呼解析、權杖與行程 JSON 解析），尚未以真實帳號實機驗證。**
    - 用戶端 ID／密鑰由編譯時的環境變數提供（見 `docs/RELEASING.md`），使用者不需要填入；舊版填過的值繼續有效。refresh token 僅以 DPAPI 保存於 `%LOCALAPPDATA%\DeskKit\secrets\`。ICS 網址與舊版填過的用戶端密鑰以 DPAPI 加密保存在本機小工具設定檔。
- `BW-12` **照片相框**：本機資料夾低記憶體 GPU 縮圖快取輪播。→ `NW-D5`：宿主以 WIC 解碼縮圖，新增「指定資料夾唯讀」權限，影像位元組不進沙盒。
- `BW-13` **音訊輸出切換與音量控制**：Core Audio API 一鍵切換耳機/喇叭與靜音。切換時改變 Windows 的「主控台」與「多媒體」預設裝置，不動「通訊」；只接受目前清單裡的裝置，裝置改變由 Windows 通知。單元測試使用假裝置，實機切換尚未驗證。
- `BW-14` **系統運行時間與快速動作（審核新增）**：顯示開機時長並提供鎖定螢幕、睡眠、勿擾模式快捷按鈕。
- `BW-15` **GitHub / RSS 訂閱範例（審核新增）**：官方開源參考範例，展示如何以第三方 SDK 使用 `http-fetch` 白名單代理。→ 拆為 `NW-C8`（GitHub）與 `NW-C9`（RSS，兼 SDK 範例），依賴 `FP-32`。
- ~~`BW-16` **進階硬體感測（溫度 / 風扇）**：僅於安裝選配簽章系統服務後啟用。~~ 2026-12-18 移除：需要簽章的核心驅動；保留 ACPI 溫度區域與驅動回報的顯示卡溫度。
- `BW-17` **剪貼簿最近項目（待評估）**：因涉及密碼與敏感文字隱私風險，須另行評估加密/排除密碼管理器機制後再決定是否納入。→ 2026-12-18 移除（隱私風險、與 `Win+V` 重複），由 `NW-C13` 片語小工具（只用 `clipboard-write-text`）取代。
- **確認項目**：`[ ]` 確認 P2 排程與候選項目

---

### `BW-18` ~ `BW-21` 進階效能監測小工具（P1 — 資訊架構參考工作管理員、LibreHardwareMonitor、HWiNFO、btop、glances）

> **狀態**：四個小工具與六個遙測頻道皆已實作並通過單元測試、`.cwasm` 打包與離屏預覽出圖；採集器已在開發用虛擬機（4 個邏輯處理器、無實體顯示卡、無 ACPI 溫度區域）實測回傳合理數值。
> **尚未完成**：實體顯示卡（各引擎、專用記憶體、溫度）、多磁碟、多處理器群組（> 64 個邏輯處理器）、ACPI 溫度區域與 7×24 長時間耗用量測，皆**待實機驗證**，故確認欄一律不打勾。

#### 新增遙測頻道（全部免管理員權限、免核心驅動；有人訂閱才輪詢，查詢與緩衝區跨取樣重用）

| 權限名稱 | 內容 | 資料來源 | 最小取樣間隔 |
| :--- | :--- | :--- | :---: |
| `cpu.cores` | 每個邏輯處理器的使用率與目前頻率 | PDH `\Processor Information(*)\% Processor Utility`、`Processor Frequency` × `% Processor Performance` | 1 秒 |
| `process.top` | 處理器 / 記憶體用量前 8 名（同名處理序合併）、處理序與執行緒總數 | `NtQuerySystemInformation(SystemProcessInformation)`（單次系統呼叫，不逐一 `OpenProcess`） | 2 秒 |
| `disk.io` | 各實體磁碟讀取 / 寫入速率與活動時間比例 | PDH `\PhysicalDisk(*)\Disk Read Bytes/sec`、`Disk Write Bytes/sec`、`% Idle Time` | 1 秒 |
| `gpu.detail` | 各類引擎使用率、專用與共用記憶體已用 / 總量、溫度（驅動有回報時） | PDH `\GPU Engine(*)`、`\GPU Adapter Memory(*)`、DXGI `IDXGIAdapter1::GetDesc1`、`D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)` | 2 秒 |
| `memory.detail` | 已認可 / 認可上限、系統快取、核心分頁與非分頁集區 | `GetPerformanceInfo` | 2 秒 |
| `sensors.thermal` | ACPI 溫度區域（硬體未提供時為空清單，不顯示任何溫度） | PDH `\Thermal Zone Information(*)\High Precision Temperature`（退回 `Temperature`） | 5 秒 |

- **權限遮罩**：新頻道資料存放於 `PerformanceBatch`，跨沙盒邊界前由 `PerformanceBatch::mask_for_manifest` 依 `manifest.toml` 遮罩；未宣告者一律收到 `none`。`process.top` 會揭露使用者正在執行的程式名稱，屬獨立權限。
- **SDK**：小工具實作 `Widget::on_performance(&PerformanceBatch)` 接收；既有 `on_telemetry` 與 `MaskedTelemetryBatch` 不變。
- **做不到的項目（不造假）**：處理器封裝 / 核心溫度、風扇轉速、電壓與功耗需要讀取 MSR 或 SuperIO，必須載入核心驅動（如 WinRing0），違反免驅動免提權紅線，故不提供；仍維持 `BW-16` 選配服務的規劃。NVIDIA `nvml.dll` 動態載入未實作（開發機無 NVIDIA 顯示卡無法驗證），顯示卡溫度改走廠牌中立的 `D3DKMT` 路徑。

#### `BW-18` 處理器核心（`com.deskkit.cpu-cores`）
- **權限**：`cpu.utility`、`cpu.cores`、`sensors.thermal`。
- **尺寸**：`2×2` 整體負載 + 最忙核心 + 20 秒走勢；`4×2` 整體負載與頻率 + 每核心負載格線；`4×4` 加上走勢與逐核心清單（8 個以內顯示編號與數值，更多則改為精簡格線）；`6×4` 左側總覽、右側逐核心清單（16 個以內顯示編號與數值）。核心數超過格數時相鄰核心取平均。
- **設定**：高負載警示門檻、是否顯示溫度（硬體有回報時才會出現）。
- **確認項目**：`[ ]` 已實作、待實機驗證（多核心機種版面、溫度區域）

#### `BW-19` 處理序排行（`com.deskkit.top-processes`）
- **權限**：`process.top`、`memory.detail`。
- **尺寸**：`2×2` 榜首 + 後 2 名；`4×2` 榜首 + 後 5 名；`4×4` 榜首 + 後 7 名 + 處理序 / 執行緒總數（記憶體排行時顯示已認可與快取）；`6×4` 處理器與記憶體兩份排行並列。
- **設定 / 動作**：排行依據（處理器 / 記憶體）、`toggle_sort` 切換。
- **確認項目**：`[ ]` 已實作、待實機驗證（長時間執行下的取樣耗用）

#### `BW-20` 磁碟活動（`com.deskkit.disk-activity`）
- **權限**：`disk.io`。
- **尺寸**：`2×2` 活動時間 + 讀寫速率；`4×2` 加上讀寫雙線走勢；`4×4` 加上逐磁碟活動時間（最多 3 部）。
- **設定**：高活動警示門檻。
- **確認項目**：`[ ]` 已實作、待實機驗證（多實體磁碟、外接磁碟熱插拔）

#### `BW-21` 顯示卡監測（`com.deskkit.gpu-monitor`）
- **權限**：`gpu.detail`。
- **尺寸**：`2×2` 整體負載 + 走勢 + 專用記憶體；`4×2` 加上專用 / 共用記憶體比例；`4×4` 加上各類引擎負載與溫度。
- **設定**：高負載警示門檻、是否顯示溫度（驅動有回報時才會出現）。
- **確認項目**：`[ ]` 已實作、待實機驗證（開發機無實體顯示卡，預覽圖使用示範資料；各引擎、專用記憶體與溫度皆未在實體顯示卡上驗證）

### `BW-22` 股市資訊（`com.deskkit.stocks`）— P1
- **資料來源**（免金鑰公開端點，由宿主 `deskkit-connect` 背景執行緒代抓，小工具沙盒零網路）：台股與加權／櫃買指數取自證交所 MIS 即時端點（`mis.twse.com.tw`，失敗時退回 Yahoo Finance）；美股與其他指數取自 Yahoo Finance chart 端點（`query1`，失敗退回 `query2`）；走勢線為近一個月日收盤，拿不到歷史就不畫。
- **權限**：`open_uri`（僅用於 `deskkit-action://stocks/sync` 宿主動作）；請求不含任何使用者資訊。
- **尺寸**：`2×2` 前 3 檔代號／價格／漲跌幅；`4×2` 首檔大字價格 + 另 3 檔清單；`4×4` 最多 6 檔含走勢線；`6×4` 首檔大字與走勢 + 另 6 檔清單。
- **設定**：追蹤代號（最多 12 檔）、漲跌配色（紅漲綠跌／綠漲紅跌）、顯示風格（觀察清單／單一焦點）。
- **更新頻率**：追蹤市場開盤中每 60 秒、其餘時段每 15 分鐘；失敗時保留上一筆並標示「離線 · 更新於 HH:MM」。
- **確認項目**：`[ ]` 已實作、待實機驗證（僅以離屏預覽圖與單次實際連線驗證；尚未在桌面常駐執行驗證開盤時段輪詢、離線復原、多實例與設定面板改代號）

### `BW-18` ~ `BW-21` 顯示風格（2026-12-10 新增）

每個小工具新增 `display_style` 設定；預設值即原本的版面，既有使用者升級後外觀不變。

| 小工具 | 風格選項 | 說明 |
| :--- | :--- | :--- |
| `BW-18` 處理器核心 | `trend`（預設）／`ring`／`cores` | 走勢：數字 + 即時走勢（`2×2` 20 秒、`4×2` 30 秒、大尺寸 45 秒）；圓環：整體負載圓環；逐核心：不畫走勢，整張卡片交給核心清單。`4×4`／`6×4` 含編號橫條最多 6 列，超過改用無文字格線（最多 10 列，相鄰核心必要時取平均）；溢出與否以 1～128 核心的單元測試估算高度把關，**出圖只驗證過 4 核心** |
| `BW-19` 處理序排行 | `list`（預設）／`bars` | 清單：榜首大字 + 後續列；比例橫條：處理器以 100% 為全長（不誇大），記憶體相對於榜首 |
| `BW-20` 磁碟活動 | `trend`（預設）／`ring` | 圓環：最忙碌磁碟的活動時間 |
| `BW-21` 顯示卡監測 | `trend`（預設）／`ring` | 圓環：整體負載 |

- **驗證範圍**：單元測試（每種風格 × 每種尺寸的節點結構）與離屏預覽圖（`--render-preview` 的 `styles/` 目錄）。**未在桌面常駐實機驗證。**

### `BW-23` 記憶體（`com.deskkit.memory`）— P1
- **權限**：`memory.summary`、`memory.detail`。
- **尺寸**：`2×2` 使用率 + 已用／總量；`4×2` 加上可用、已認可、快取；`4×4` 加上已認可進度條與分頁集區；`6×4` 左側總覽、右側 30 分鐘走勢與全部細項。
- **設定**：顯示風格（`ring` 圓環／`bar` 數字與進度條／`trend` 走勢）、高用量警示門檻。
- **走勢**：`4×2` 以下每 10 秒一點、最近 5 分鐘（`2×2` 為 200 秒），`4×4` 與 `6×4` 每 40 秒一點、最近 30 分鐘；還沒發生的時間畫成淡淡的底線，新的資料由右邊滑入。標籤顯示實際涵蓋的時間。
- **單位**：GiB／MiB（與系統使用量、儲存空間一致）。處理序排行仍標示 MB／GB，尚未統一。
- **重繪策略**：只在畫面上的數字或警示色改變時重繪；版面含走勢圖時（走勢風格，或任何風格的 `6×4`），走勢每前進一格也會重繪。
- **確認項目**：`[ ]` 已實作、待實機驗證（僅單元測試與離屏預覽；未在桌面常駐驗證）

### `BW-24` 倒數日（`com.deskkit.countdown`）— P1
- **權限**：無（零遙測、零網路）。需要本機時區，於 `manifest.toml` 宣告 `[refresh] local_time = true`。
- **行為**：未設定日期時倒數到下一個元旦；日期已過則改為正數（紀念日）；開啟「每年重複」後自動倒數到下一次（2 月 29 日於平年落在 2 月 28 日）。日期留空視為未設定；填了卻無法解析時顯示「日期格式不正確」與範例，不以其他日子的數字頂替。可接受 1900–9999 年。
- **尺寸**：`2×2` 名稱 + 天數 + 日期；`4×2` 加上換算週數與橫跨全寬的進度條。
- **設定**：名稱、日期（`YYYY-MM-DD`）、每年重複、顯示風格（`days` 大字天數／`ring` 圓環／`precise` 天時分）。
- **圓環與進度條**：全程固定為目標日前的一年，不需設定。圓環顯示剩餘比例（隨日子接近而耗盡，中央為剩餘天數）；進度條顯示已經過的比例。
- **「天時分」風格**：大字為完整天數，餘下的時分寫在下一行，兩者相加才是剩餘時間。
- **重繪策略**：一般風格每天重繪一次；「天時分」風格每分鐘一次。每分鐘只被宿主喚醒一次（`host_request_wakeup`）。
- **已知限制**：日期以文字輸入（管理中心尚無日期選擇器）；僅支援單一日子；跨日光節約切換的時數以每天 24 小時計，「天時分」可能差一小時。
- **確認項目**：`[ ]` 已實作、待實機驗證（僅單元測試與離屏預覽；未驗證跨午夜、時區變更的實機行為）

### `BW-25` 時間進度（`com.deskkit.time-progress`）— P1
- **權限**：無。需要本機時區（`[refresh] local_time = true`）。
- **尺寸**：`2×2` 主要範圍的百分比與剩餘時間；`4×2` 主要範圍 + 其餘三個範圍（或四個圓環）；`4×4` 四個範圍完整列出。
- **設定**：顯示風格（`bars` 進度條／`rings` 圓環）、主要範圍（今天／本週／本月／今年）、週一或週日為一週開始。
- **顯示規則**：百分比無條件捨去（未真正結束前不顯示 100%）；剩餘時間今天以小時計、其餘以天計，不足一個單位時改用下一級單位。
- **重繪策略**：每分鐘被宿主喚醒一次；四個範圍中任何一個整數百分比或剩餘時間數字改變時重繪（`2×2` 只顯示一個範圍，仍會因其他範圍變動而重繪，每天約多一百次，尚未收斂）。
- **已知限制**：日光節約切換當天仍以 24 小時計算「今天」。
- **確認項目**：`[ ]` 已實作、待實機驗證（僅單元測試與離屏預覽）

### 本機時區（宿主 → 小工具）
- 沙盒內沒有時區資料庫。小工具於 `manifest.toml` 宣告 `[refresh] local_time = true` 後，宿主會在設定字串末尾附加 `host_tz_offset_min=<相對 UTC 的分鐘偏移，已含日光節約>`，並每秒比對一次，偏移改變時立即重新推送並喚醒。
- 採明確宣告而非一律附加：`BW-08` 便條把每一行設定都當成一則便條，一律附加會多出一則內容。
- **時鐘（`BW-05`）已改用此機制**：原本固定假設 UTC+8，在其他時區會顯示錯誤時間。世界時鐘的各城市偏移仍為固定值（不含日光節約），此限制未變。
- **偏移計算**：以完整年月日時分相減。先前只比較當日分鐘，UTC+12 以上的時區有半天會被誤判為 UTC−12（日期差一天）；已修正並補上 +12／+13／+14／−12 與跨月、跨年、閏日測試。
- **定點喚醒**：喚醒型小工具可用 `deskkit_sdk::host_request_wakeup(at_ms)` 預約下一次喚醒；未預約時為下一個整秒。宿主最多延後 60 秒，設定或時區變更時立即喚醒。倒數日與時間進度預約下一個整分；時鐘、番茄鐘等維持每秒。
- **確認項目**：`[ ]` 已實作、待實機驗證（僅單元測試；未實機切換系統時區或日光節約驗證）

### AI 使用量（`com.deskkit.ai-usage`）— 一律登入後顯示官方用量（2026-12-11 改版，`0.1.0` 起；2026-12-19 改為預設瀏覽器 OAuth，並新增 Gemini 與 OpenRouter；`0.6.0` 大尺寸同時顯示三個帳號）
- **唯一資料來源是官方登入**：已移除全部手動輸入的用量數值（`*_session` / `*_weekly` / `reset_hours`，含原本的示意預設值）、「同步本機 CodexBar / ai-usage.json」與「重置本週期」動作、`account_sync` 開關，以及宿主端讀取本機 JSON／CodexBar 檔的 `ai/sync`。舊設定檔殘留的這些鍵值會被忽略。
- **卡面內容**：每個服務一個區塊，每項額度一條進度條與一個百分比，可選「剩餘」（預設）或「已用」，附重置倒數；有群組額度的服務分開列出。沒有上限的服務（Kilo Code、Hugging Face、Poe）只顯示餘額。所有數字與重置時間都來自官方回應，官方沒有回報的不顯示、不推估。
- **尺寸與多帳號版面**：只列出已連結的服務。`2×2` 一次一個服務，用「切換」換下一個；`4×2` 四個以內完整顯示，更多時改為精簡列並分頁；`4×4` 最多 8 個、`6×4` 分成兩欄最多 10 個，放不下時按「下一頁」。服務清單、順序、名稱與顏色取自 `crates/deskkit-common/src/ai_providers.rs`。
- **沒有資料時不顯示任何數字**：沒有連結帳號時顯示「請登入帳號」與「新增帳號」按鈕（開啟設定頁的「帳號」清單）；其他狀態是「更新中…」「無資料」「無法取得用量」（後兩者附「重試」）。更新失敗時保留上一次的官方數值並標示「上次結果」。
- **支援的服務**：ChatGPT / Codex、Claude、Gemini（Antigravity OAuth）與 OpenRouter（登入取得 API 權杖，永不逾期、不需刷新）。另有 Kimi Code、OpenCode Go、Mistral、MiniMax、Kilo Code，以及編譯時提供用戶端識別碼才開放的 Hugging Face 與 Poe（皆尚未以真實帳號驗證）。Copilot 的公開 API 沒有額度上限、Grok 的用量服務只接受官方程式的標頭，兩者都不提供登入。Claude 與 Antigravity 改用 DeskKit 自己的標頭後是否仍接受連線**尚未實測**。
- **運作方式**：宿主定期（預設 15 分鐘、最低 10 分鐘；宿主端另有一分鐘下限）直接在宿主程序中向各供應商的用量端點取得額度，寫入 `%LOCALAPPDATA%\DeskKit\ai-usage.json`，再以 `ai_live_state` 回寫小工具。登入時宿主開啟**預設瀏覽器**完成 OAuth（PKCE S256），本機迴路接聽埠接收回呼（Codex `http://127.0.0.1:<port>/auth/callback`、Claude `http://localhost:<port>/callback`、Gemini `http://127.0.0.1:<port>/oauth2callback`、OpenRouter `http://127.0.0.1:<port>/callback`），等待上限 600 秒（與官方 Codex CLI 一致）；登入成功後立即抓取一次。**啟用此小工具即會產生對官方網站的網路呼叫，且本機會保存登入權杖。**
- **無 WebView**：登入與抓取都在宿主程序中完成，全程式庫沒有任何 WebView 元件（原本的 `deskkit-login.exe` 輔助程式已刪除）。
- **安全設計**：
  - 權杖以 DPAPI 加密後存在 `%LOCALAPPDATA%\DeskKit\secrets`（每個服務一個 `ai-<識別碼>`，另有安裝識別碼 `ai-host-id`）；登出時連同小工具整併備份裡的副本一起刪除；不寫入任何記錄檔。小工具沙盒只收到狀態、百分比與時間。
  - 回呼接聽只讀請求行、只受理 `state` 相符的請求；授權碼換權杖與刷新都只在宿主內進行，權杖不經過小工具。
  - 只有 `com.deskkit.ai-usage` 且其 Manifest 宣告 `ai.usage` 權限時可以發出 `ai/login`、`ai/logout`、`ai/fetch` 宿主動作；同一時間只允許一個登入或抓取。
  - ChatGPT／Codex、Claude、Google Antigravity、Kimi Code、OpenCode、Mistral、MiniMax 與 Poe 每次登入前都先顯示說明，使用者選擇「繼續」才會開啟瀏覽器；卡片上的按鈕會改為開啟設定頁並顯示同一段說明（關卡在 `ai_login::handle`，小工具的動作不能略過）。
  - Codex 登出時盡力向官方撤銷端點作廢刷新權杖（網路失敗不影響本機登出）。登出不排隊：進行中的抓取、更新或登入之後都不會把權杖寫回來；檔案刪不掉時會說明沒有完成登出。
  - **每個請求都以 `DeskKit/<版本>` 作為 `User-Agent`**，不帶其他程式的名稱、版本、平台或用戶端標頭（測試 `older_services_only_ever_say_they_are_deskkit` 逐一檢查）。額外的協定標頭只有 Claude 的 `anthropic-beta: oauth-2025-04-20`、Codex 的 `ChatGPT-Account-Id`，以及 OpenCode、Mistral 的組織／工作區標頭。Antigravity 開通請求必填的 `metadata` 一律寫「未指明」（`*_UNSPECIFIED`）。Claude、Antigravity、Kimi、OpenCode、Mistral 與 MiniMax 仍使用官方程式的用戶端識別碼登入，登入前的說明會寫明。
  - 服務拒絕（403）、限流（429）或回報其他 4xx 時，所有服務共用同一個間隔：15 分鐘起、每次加倍、最長 6 小時，並遵守 `Retry-After`（最多一天）。被拒絕時帳號清單說明「服務拒絕了 DeskKit 的連線，無法更新」，登入資料保留。只有權杖端點回報更新權杖失效才算登出。
  - 服務的錯誤內容不保存、不記錄，只留狀態碼與固定清單中的錯誤代碼。權杖檔與用量快取都以「暫存檔、落盤、改名」寫入；更新後的權杖寫不進磁碟時先留在記憶體並於下次補寫。
- **已知限制與風險**：
  - 各家訂閱額度沒有公開 API；這裡使用的是各網站的**內部端點**（chatgpt.com `/backend-api/wham/usage`、api.anthropic.com `/api/oauth/usage`、Gemini Antigravity 的 `cloudcode-pa.googleapis.com`／`daily-cloudcode-pa.googleapis.com`），欄位形狀為假設，**未經真實帳號驗證**，可能隨時失效，也可能違反供應商的服務條款。只有 OpenRouter 用官方公開 API（`openrouter.ai/api/v1/credits`，備援 `/api/v1/key`）。端點與解析在 `crates/deskkit-connect/src/ai_login.rs`，各服務的請求在 `crates/deskkit-connect/src/ai/`。端點若與假設不符，卡面會顯示「無法取得用量」而沒有任何替代數值。
  - Codex 以 SIWC 動態用戶端登入後，將 SIWC 權杖用於第一方用量端點（`ChatGPT-Account-Id` 取自 ID 權杖載荷；JWT 只解碼、不驗章）——此組合未經官方文件保證。
  - Antigravity 登入要求 `cloud-platform`（Code Assist 端點需要，沒有更小的範圍），能查看、編輯與刪除使用者的 Google Cloud 資料；DeskKit 只用來讀取用量、方案名稱與第一次開通。`0.10.0` 以前要求的帳號資料、使用記錄與實驗設定範圍不再要求；既有登入照常有效，重新登入後才會縮小。
  - 使用預設瀏覽器登入：授權流程、帳號切換與企業 SSO 都由瀏覽器處理，本機不再維護登入 cookie 或 profile。
- **使用步驟**：啟用小工具 → 按卡面上的「新增帳號」並選擇服務（部分服務先顯示說明）→ 預設瀏覽器開啟官方授權頁 → 授權後自動回到 DeskKit → 卡面顯示官方用量。「登出」刪除本機權杖（Codex 另盡力撤銷）。
- **確認項目**：`[ ]` 已實作、**未以真實帳號實機驗證**。已驗證：宿主 `ai_login` 20 項單元測試（動作解析與權限、回呼判定、用量解析、授權網址參數、權杖序列化、無憑證時的端到端同步）、小工具單元測試、四種尺寸 × 已登入／未登入的離屏渲染與版面稽核（示意資料，含 `0.6.0` 三帳號並列／堆疊版面）。未驗證：真實登入後端點的實際回應與欄位解析、預設瀏覽器回呼的完整流程

