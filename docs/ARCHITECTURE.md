# DeskKit 基礎架構設計藍圖（Route A Microkernel Architecture）

> 對應里程碑：[ROADMAP_AND_PROGRESS.md](./ROADMAP_AND_PROGRESS.md) ｜ 技術紅線：[ENGINEERING_STANDARDS.md](./ENGINEERING_STANDARDS.md)  
> 目標平台：**Windows 11 22H2+ / 24H2+ (Build 26100 / 26300+)**  
> 最後更新：2026-12-09

---

## 1. 總體分層與單向依賴邊界（Crate DAG）

DeskKit 採用**微核心宿主 + 獨立自包含 WASM Component AOT 套件**架構。主程式 `deskkit-app` 在編譯期**零相依任何小工具 crate**，僅透過 `wit/widget.wit`（目前 0.6）與 `PackageRegistry` 於執行期動態探索、驗證權限、載入並沙盒隔離每個小工具。

```mermaid
flowchart TD
    WIT["wit/widget.wit (0.6，唯一契約真相)"]
    COMMON["deskkit-common\n(#![forbid(unsafe_code)])\nDIP 網格 / RingBuffer / FlatUiNode\n強型別 Manifest / PackageRegistry"]
    SDK["deskkit-sdk\n(#![forbid(unsafe_code)])\nWidget trait + export_widget!"]
    WIDGETS["widgets/* (16 個官方套件)\n編譯為 wasm32-wasip2 -> .cwasm AOT"]

    DESKTOP["deskkit-desktop\nWin32 宿主 / Shell COM IFolderView\nUIA Provider / 系統事件自癒\nEDID 拓撲 / 佈局持久化 / Minidump"]
    RENDER["deskkit-render\nDirect2D / DirectWrite / DComp\nIDCompositionSurface / Taffy\n自模糊桌布快取 / 彈簧微動畫"]
    TELEM["deskkit-telemetry\n獨立背景執行緒 + 合併計時器\n參考計數匯流排 + 權限遮罩\nPDH / IPHelper / HID++ / Core Audio"]
    RUNTIME["deskkit-runtime\n(#![deny(unsafe_code)])\nwasmtime 51 Component AOT\nFuel+Epoch / 熔斷器 / KV+目錄+HTTP 隔離"]

    APP["deskkit-app\n(#![forbid(unsafe_code)])\nComposition Root 純框架主程式"]
    CLI["deskkit-cli (wgt)\n(#![forbid(unsafe_code)])\nnew / verify / pack / pack-pkg / install"]

    WIT --> SDK
    WIT --> RUNTIME
    COMMON --> SDK
    SDK --> WIDGETS

    COMMON --> DESKTOP
    COMMON --> RENDER
    COMMON --> TELEM
    COMMON --> RUNTIME

    DESKTOP --> APP
    RENDER --> APP
    TELEM --> APP
    RUNTIME --> APP
    COMMON --> CLI
    RUNTIME --> CLI
```

### `unsafe` 嚴格隔離矩陣
- **零 `unsafe` 區域（`#![forbid(unsafe_code)]`）**：`deskkit-common`、`deskkit-sdk`、`deskkit-cli`、`deskkit-claude-status`、`deskkit-app`、所有 `widgets/*`、以及底層 crate 的純邏輯模組（`grid.rs`、`layout_store.rs`、`hub.rs`、`theme.rs`、`layout.rs`、`animator.rs`、`isolation.rs`）。
- **受控 FFI 邊界（`#![allow(unsafe_code)]` + 強制 `// SAFETY:`）**：僅限 Win32 / COM / DirectX / PDH / IPHelper / `Component::deserialize` 檔案；所有原生控制代碼與 COM 資源皆以 RAII `Drop` 守衛封裝。

---

## 2. 執行緒模型、事件驅動迴圈與系統生命週期自癒

嚴禁在 UI 執行緒執行任何阻塞式系統遙測、磁碟大檔解碼或網路 I/O：

```mermaid
flowchart LR
    subgraph BG["背景執行緒"]
        TIMER["WaitableTimer\nSetWaitableTimerEx\n(1000ms + 50ms 合併容忍;\n省電模式 3000ms)"]
        EV["Win32 Events\nstop_event (立即退出)\nwake_event (立即刷新)"]
        WORK["TelemetryWorker\nPDH / GetIfTable2(LUID)\nDXGI / Core Audio / HID++"]
        EPOCH["Epoch Thread\n每 100ms 推進牆鐘"]
    end

    subgraph UI["單一 UI 執行緒 (MsgWaitForMultipleObjects 零忙等)"]
        LOOP["Win32 Message Loop"]
        TRAY["SystemTrayHost\nTaskbarCreated / WM_DISPLAYCHANGE\nWM_SETTINGCHANGE / WM_WTSSESSION_CHANGE\nWM_POWERBROADCAST / WM_DEVICECHANGE"]
        WASM["WasmComponentHost\nFuel + Epoch + 權限遮罩"]
        DCOMP["Direct2D + IDCompositionSurface\n局部更新 -> 單次全域 Commit()"]
    end

    TIMER --> WORK
    EV --> WORK
    WORK -- "PostMessageW(WM_APP_TELEMETRY)" --> LOOP
    EPOCH -- "increment_epoch()" --> WASM
    TRAY --> LOOP
    LOOP --> WASM
    WASM -- "FlatUiNode + accessible_label" --> DCOMP
```

### 系統事件自癒矩陣（`deskkit-desktop/src/tray.rs` → `deskkit-app`）

| Windows 系統事件 | 對應 `TrayCommand` | 宿主自癒行為 |
| :--- | :--- | :--- |
| `TaskbarCreated` | `ExplorerRestarted` | 自動重新掛載系統匣圖示，重新呼叫 `locate_desktop_shell()` 並以 `GWLP_HWNDPARENT` 重新綁定桌面 Owner |
| `WM_DISPLAYCHANGE` | `DisplayTopologyChanged` | 重掃 `EnumDisplayMonitors` + `GetDpiForMonitor` + 硬體 EDID 指紋，調整各螢幕小工具 DPI 與安全區 |
| `WM_SETTINGCHANGE` (`SPI_SETDESKWALLPAPER`) | `WallpaperChanged` | 重建 `WallpaperBlurCache`（WIC 1/4 降採樣 + D2D Gaussian Blur + 磁碟快取）並重繪全部卡片 |
| `WM_SETTINGCHANGE` (`SPI_SETHIGHCONTRAST` 等) | `SystemSettingsChanged` | 查詢 `SPI_GETHIGHCONTRAST`，啟用時自動切換 `ThemeMode::HighContrast`，關閉時回復使用者主題 |
| `WM_WTSSESSION_CHANGE` (`LOCK` / `UNLOCK`) | `SessionLocked(bool)` | 鎖屏時立即暫停 `TelemetryWorker` 並觸發小工具 `on_suspend()`（`0.0%` CPU/GPU）；解鎖立即恢復 |
| `WM_POWERBROADCAST` (`APMSUSPEND` / `APMRESUME*`) | `PowerSuspended` / `PowerResumed` | 睡眠暫停；喚醒後**完整重建 `TelemetryWorker`** 更新 PDH / 網路控制代碼並觸發 `on_resume()` |
| `WM_POWERBROADCAST` (`APMPOWERSTATUSCHANGE`) | `PowerStatusChanged` | 立即觸發 `worker.trigger_refresh()`，偵測省電模式時自動將合併計時器降頻至 3 倍週期（`3000ms`） |
| `WM_DEVICECHANGE` (`DBT_DEVNODES_CHANGED`) | `DevicesChanged` | 立即喚醒背景工作執行緒刷新無線週邊裝置電量（`BW-04b`） |

---

## 3. Windows 11 桌面不干擾、圖標避讓與無障礙架構

1. **獨立邊框透明視窗 + 圓角透傳**：
   - 每個小工具為獨立 `WS_POPUP | WS_CLIPSIBLINGS`、`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP` 視窗，嚴禁全螢幕覆蓋層。
   - `WM_NCHITTEST` 以與 Direct2D 共用之 `CARD_CORNER_RADIUS_DIP` 圓角幾何判定，角落外像素 100% 回傳 `HTTRANSPARENT` 透傳給桌面。
   - `WM_WINDOWPOSCHANGING` 先檢查 `SWP_NOZORDER`，避免純移動時反覆修改 Z-Order。
2. **100% 合法 Shell COM 桌面圖標感知（零記憶體注入）**：
   - `deskkit-desktop/src/desktop_icons.rs` 透過公開 Windows Shell COM 管線：
     `IShellWindows` → `FindWindowSW(CSIDL_DESKTOP, SWC_DESKTOP)` → `IServiceProvider::QueryService(SID_STopLevelBrowser)` → `IShellBrowser::QueryActiveShellView()` → `IFolderView::{ItemCount, GetSpacing, Item, GetItemPosition}` + `MapWindowPoints`。
   - 嚴禁對 `explorer.exe` 使用 `OpenProcess`、`VirtualAllocEx`、`WriteProcessMemory` 或 `ReadProcessMemory`。
3. **UI Automation 螢幕閱讀器整合（`P1-06`）**：
   - `deskkit-desktop/src/uia.rs` 實作 COM `IRawElementProviderSimple`（`WidgetUiaProvider`），回應 `WM_GETOBJECT`（`UiaRootObjectId`）。
   - 每次渲染扁平 UI 樹變動時，宿主自動透過 `build_accessible_summary` 匯總節點之 `accessible_label` 更新視窗無障礙摘要，讓 Narrator / NVDA 可即時朗讀小工具狀態。

---

## 4. WASM Component Model AOT 沙盒與第三方權限隔離

```mermaid
flowchart LR
    PKG["獨立套件目錄\nmanifest.toml + widget.cwasm"] --> VERIFY["強型別 Manifest 驗證\nSemVer + 合法頻道註冊表"]
    VERIFY --> CONSENT["第三方權限安裝確認對話框\n(預設焦點為否)"]
    CONSENT --> AOT["WasmComponentHost\nComponent::deserialize (零 JIT)\n共享元件程式碼快取"]
    AOT --> STORE["ComponentStoreState (每實例隔離)"]

    subgraph STORE["沙盒隔離邊界"]
        MEM["線性記憶體硬上限 8 MiB\nmemory_guard_size=64KiB / COW"]
        CPU["雙重時間保護\nFuel (2M ops) + Epoch (牆鐘)"]
        CB["三態熔斷器\nClosed -> Open -> Half-Open\n隔離錯誤卡片 + 手動重試按鈕"]
        ISO["WidgetStorageIsolation\n原子持久化 KV (64 KiB)\n隔離資料夾防穿越 (4 MiB)"]
        NET["HttpTrafficQuota\n僅 HTTPS + 網域白名單\n防 SSRF + 30req/2MiB 滑動視窗"]
        MASK["MaskedTelemetryBatch\n未授權頻道強制 None"]
    end
```

### 持久化檔案配置（全採 `.tmp` 校驗 + 原子替換）
- **桌面佈局與拓撲**：`%LOCALAPPDATA%\DeskKit\layout.json`（Schema v2，支援 v1 自動無縫遷移、3 份 `.bak.1..3` 輪替備份、硬體 EDID 拓撲指紋 + DIP 網格座標、Smart Stack 堆疊組結構）。
- **每小工具獨立設定**：`%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`（由 `manifest.toml` `[[config]]` 宣告驅動）。
- **每小工具隔離儲存**：`%LOCALAPPDATA%\DeskKit\widget-data\<widget-id>\kv.json` 與 `files\`（僅授予 `filesystem = "isolated_data"` 時啟用）。
- **本機當機診斷**：`%LOCALAPPDATA%\DeskKit\crashes\crash-<unix_secs>.{log,dmp}`（動態載入 `dbghelp.dll` 呼叫 `MiniDumpWriteDump`，預設絕不上傳）。
- **使用者獨立安裝套件**：`%LOCALAPPDATA%\DeskKit\packages\<widget-id>\`（支援免更新主程式之 SemVer 獨立安裝、升級、防降級與移除）。
- **官方套件**：主程式旁的 `packages\<widget-id>\`，更新時整個資料夾換新。合併前的舊官方套件若仍留在旁邊，取代它的新套件存在時 `PackageRegistry` 會略過舊的（不刪檔）。
- **舊小工具的合併**：啟動時由 `deskkit-app` 的 `package_migration` 把舊套件的設定、資料、憑證、版面、情境與提醒換到新套件，先備份到 `%LOCALAPPDATA%\DeskKit\backups\before-widget-merge-<時間>`。

---

## 5. CI/CD 與供應鏈守門（`S0-07` / `SC-39`）

- `.github/workflows/ci.yml`（`windows-latest`）：自動執行 `check-all.ps1`（格式、`clippy -D warnings`、全 Workspace 測試含 WARP 離屏渲染與沙盒熔斷測試、全部 15 個官方小工具 WASM 檢查）、`build-widgets-aot.ps1`（`wasm32-wasip2` + `wgt verify` + `wgt pack-pkg`）、純零 JIT `deskkit-app --no-default-features --dry-run` 冒煙測試與 `cargo-deny`。
- `deny.toml`：強制授權白名單、拒絕通配符依賴與未知來源、檢查已知資安弱點。
- `.github/dependabot.yml`：每週自動追蹤 `windows`、`wasmtime`、`wit-bindgen`、`taffy` 與 GitHub Actions 更新。
