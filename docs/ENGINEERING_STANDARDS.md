# DeskKit 開發技術守則（Engineering Standards）

> 本守則適用於 **路線 A（Rust 原生核心 + Direct2D/DirectComposition + WASM Component Model / Native C-ABI 雙軌 SDK）** 之所有程式碼與架構決策。所有 PR 與實作均須嚴格遵守。

---

## 1. Rust 安全性、品質與 `unsafe` 隔離守則

1. **嚴格隔離 `unsafe` 邊界**：
   - `deskkit-common`、`deskkit-sdk`、`deskkit-cli`、`deskkit-app` 以及所有 `widgets/*` crate **一律強制宣告 `#![forbid(unsafe_code)]`**。
   - 僅以下四個底層 crate 允許於 FFI / Win32 / COM 邊界使用 `unsafe`：`deskkit-desktop`、`deskkit-render`、`deskkit-telemetry`、`deskkit-runtime`。
   - **每個 `unsafe` 區塊上方必須附帶 `// SAFETY: ...` 註解**，明確說明前置不變條件（Invariants）與資源生命週期保證。
2. **禁止在正式路徑 Panic**：
   - Workspace 級別強制 `clippy::unwrap_used = "deny"`、`clippy::panic = "deny"`、`clippy::dbg_macro = "deny"`。
   - 所有可預期錯誤一律使用 `thiserror` 定義強型別錯誤（Library crate）或 `anyhow` 串接上下文（Application/CLI crate）。
   - 僅允許於 `#[cfg(test)]` 單元測試中使用 `.unwrap()` / `.expect()`。
3. **資源生命週期與 RAII**：
   - 所有 Win32 `HWND`、`HANDLE`、`HICON`、PDH Query、COM 介面與 Direct2D/DirectComposition 資源，皆須封裝於實作 `Drop` 的 RAII 結構內，嚴禁裸指標手動釋放。

---

## 2. Windows 桌面宿主層守則（不影響桌面圖標最高原則）

1. **禁止常駐全螢幕透明覆蓋視窗**：
   - 每個小工具必須為獨立邊框透明視窗（獨立 `HWND`），非小工具圓角範圍內的點擊、框選（Marquee Selection）、拖曳檔案與右鍵選單必須 100% 透傳至 Windows 桌面（`SysListView32`）。
2. **標準視窗樣式與焦點保護**：
   - 每個小工具視窗必須啟用 `WS_POPUP | WS_CLIPSIBLINGS` 與延伸樣式 `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`（搭配 DirectComposition）。
   - 嚴禁出現於工作列、`Alt + Tab` 與 `Win + Tab`（Task View）。
3. **Z-Order 與 `Win + D` 防護**：
   - 正常駐留狀態下，透過 `WM_WINDOWPOSCHANGING` 強制鎖定 `HWND_BOTTOM`，防止點擊小工具按鈕時覆蓋一般應用程式。
   - 必須透過 `DesktopHostFlavor` 區分 **Win10 / Win11 21H2–23H2** 與 **Win11 24H2+ (Build ≥ 26100)** 之桌面視窗樹結構，確保按下 `Win + D`（顯示桌面）時小工具不消失且不遮擋正常視窗切換。
4. **合法存取桌面圖標座標（零防毒誤報）**：
   - 僅允許透過 Shell COM 介面（`IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）取得桌面圖標位置以進行避讓排版。
   - **嚴禁**使用 `OpenProcess` / `VirtualAllocEx` / `ReadProcessMemory` 讀取 `explorer.exe` 行程記憶體。
5. **系統事件自癒**：
   - 必須監聽並正確處理：`TaskbarCreated`（`explorer.exe` 重啟復原）、`WM_DPICHANGED`（Per-Monitor DPI v2 即時縮放）、`WM_DISPLAYCHANGE`（多螢幕拔插與拓撲切換）、`WM_SETTINGCHANGE`（深淺色與工作區變更）、`WM_WTSSESSION_CHANGE`（鎖屏休眠）與 `WM_POWERBROADCAST`（睡眠喚醒）。

---

## 3. 原生 GPU 渲染與極致效能紅線（Hard SLAs）

1. **單一共享 GPU 管線**：
   - 全程序僅建立一套共享的 D3D11 / DXGI / Direct2D / DirectWrite / DirectComposition 裝置，並妥善處理 `DXGI_ERROR_DEVICE_REMOVED` / `DEVICE_RESET` 驅動重設自癒。
2. **按需重繪（On-Demand Rendering）**：
   - 禁止無意義的 60fps 固定重繪迴圈。畫面無變更時 GPU 渲染頻率必須為 **0 FPS**。
   - 僅在以下三種情況提交新幀：資料 Diff 有實際變動、使用者互動/拖移、正在播放物理過渡動畫。
3. **拖移零掉幀原則**：
   - 拖移小工具期間凍結內容重繪，僅透過 DirectComposition Transform / DWM 視窗座標移動合成層，確保在 120Hz / 240Hz 螢幕上無卡頓、無閃爍。
4. **遊戲與電力保護**：
   - 偵測到 `QUNS_RUNNING_D3D_FULL_SCREEN`、`QUNS_BUSY`、`QUNS_PRESENTATION_MODE`、鎖定畫面或小工具完全被最大化視窗遮擋時，自動暫停渲染與非必要採集，將資源佔用降至趨近 `0.0%`。
5. **排版與視覺細節守則**：
   - 所有即時跳動數字（CPU %、網速、頻率、時鐘、延遲）一律強制啟用 OpenType `tnum`（Tabular Numerals 等寬數字），杜絕數字每秒左右抖動。
6. **硬性效能預算（CI / 基準測試紅線）**：
   - 冷啟動至桌面首幀顯示：`< 150 ms`
   - 常駐工作集記憶體（1 個小工具）：`< 15 MB`
   - 常駐工作集記憶體（10 個小工具）：`< 30 MB`
   - 一般待機平均 CPU（1s 更新頻率）：`< 0.2%`
   - 全螢幕遊戲 / 鎖屏期間 CPU & GPU：`0.0%`

---

## 4. 集中式遙測採集與權限安全守則

1. **參考計數按需訂閱（Reference-Counted Pub/Sub）**：
   - 沒有任何小工具訂閱的感測器頻道不得啟動輪詢；多個小工具訂閱相同指標時底層僅採集一次。
2. **原生低開銷 API 優先（禁止濫用 WMI）**：
   - CPU 使用率須採 PDH `\Processor Information(_Total)\% Processor Utility`（與 Windows 工作管理員一致）。
   - 網路流量須採 `iphlpapi.dll` 之 `GetIfTable2` + 事件驅動 `NotifyIpInterfaceChange` / `NotifyRouteChange2`。
   - GPU 使用率與顯存採 PDH `GPU Engine` / `GPU Adapter Memory` + DXGI（免管理員權限、跨廠商通用）。
3. **零配置熱路徑（Zero-Allocation Hot Path）**：
   - 高頻歷史曲線採固定容量 `RingBuffer<T, N>`，禁止每秒在遙測迴圈中頻繁配置/釋放大型 `Vec` 或 `String`。
4. **免提權預設與驅動安全**：
   - 主程式永遠以標準使用者（Non-Admin）執行，確保 UIPI 拖放正常與零 UAC 干擾。
   - **嚴禁**內嵌 `WinRing0x64.sys` 等已被 Windows Defender 列為漏洞驅動之元件；進階溫度/風扇功能若未來實作，必須為選配之獨立簽章服務。

---

## 5. 原生 SDK 契約與安全沙盒守則

1. **Dogfooding 原則**：
   - 所有官方基礎小工具（系統使用量、網路狀態等）必須完全基於 `deskkit-sdk` 與 `wit/widget.wit` 契約實作，不得走主程式私有後門，確保 SDK 完整性。
2. **ABI / WIT 語意化版本控制**：
   - `wit/widget.wit` 一旦發布 `1.0.0`，禁止破壞性修改既有介面；擴充一律以新增選用欄位或新版本介面進行。
3. **沙盒硬上限與故障熔斷**：
   - 每個 WASM 小工具實例強制套用 `SandboxLimits`：最大線性記憶體 `8 MiB`、單次呼叫 CPU Fuel 上限、單幀渲染耗時超過 `4 ms` 記錄警告、連續異常 3 次自動熔斷為錯誤卡片而不影響主程式或其他小工具。
4. **最小權限原則（Capability-Based Security）**：
   - 小工具預設無網路、無檔案系統、無遙測權限；所有能力皆須於 `manifest.toml` 明確宣告並由宿主執行期攔截驗證。
5. **配置檔原子化寫入**：
   - 佈局與使用者設定一律先寫入 `.tmp` 檔並驗證序列化完整後再執行原子替換，同時保留最近 3 份自動備份，防止斷電損毀。
