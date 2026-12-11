# 變更紀錄

格式依循 [Keep a Changelog](https://keepachangelog.com/zh-TW/1.1.0/)，版本號依循 [SemVer 2.0](https://semver.org/lang/zh-TW/)。
`0.x` 階段的介面（包含 `wit/widget.wit`）仍可能調整。發佈新版本時，把「未發佈」的內容移到新的版本標題下，
發行流程會把該段落當成 GitHub Release 的說明。

## [未發佈]

### 安全

- 主程式只載入可信來源的 `widget.cwasm`：在這台電腦由 `widget.wasm` 編譯出來的（雜湊記在
  `%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`），或隨主程式發行、列在 `deskkit-app.exe` 同目錄
  `bundled-packages.sha256` 的官方小工具。其他 `.cwasm` 在反序列化之前就會被拒絕，管理中心會標示「未經本機編譯」。
- 安裝套件（管理中心或 `wgt install`）改為從 `widget.wasm` 在本機重新編譯，來源資料夾裡的 `.cwasm` 一律不使用。
- `deskkit-action://` 宿主動作改為逐類授權：Manifest 新增 `[permissions] host_actions = [...]`
  （`media.control`、`audio.control`、`power.lock`、`system.task_manager`、`devices.copy_report`、`notes.storage`、
  `weather.sync`、`stocks.sync`、`calendar.sync`、`calendar.accounts`、`ai.usage`）。`open_uri` 只代表開啟外部連結。
  沙盒與主程式分派時都會以呼叫者的 Manifest 檢查，未授權的請求會被拒絕並記錄。
- 安裝同意視窗以白話列出每一類宿主動作與外部連結權限，並提醒作者名稱與 `com.deskkit.` 識別碼未經驗證。
- 行事曆的登入憑證改為每個小工具各自保存；其他小工具無法使用或刪除官方行事曆的帳號。
- `com.deskkit.` 改為官方保留的 ID 前綴：管理中心與 `wgt install` 拒絕安裝使用這個前綴的套件，`wgt new` 拒絕建立；
  使用者套件目錄內已有的這類套件在探索與載入時都會被略過（`wgt list` 會列出原因）。內建與開發建置（`target\packages`）不受影響。
- 管理中心在顯示同意視窗前記下 `manifest.toml` 與 `widget.wasm` 的 SHA-256，安裝時再比對；同意後檔案被換掉就中止安裝。
  `wgt install` / `upgrade` 新增 `--expect-manifest-sha256`、`--expect-wasm-sha256`。

### 新增

- Manifest 新增 `widget.wit_version`（小工具編譯時使用的 `deskkit:widget` 介面版本）。安裝與載入時會檢查
  `min_host_version` 與 `wit_version`，不相容的套件會以清楚的訊息拒絕。
- `wgt install` / `upgrade` 新增 `--packages-root`、`--trust-store`；`wgt pack` 新增 `--trust-id`；
  `wgt list` 會列出因不相容被略過的套件；`deskkit-app` 新增 `--trust-store`。
- `package-release.ps1` 產生 `bundled-packages.sha256`，並只憑這份清單再載入一次組裝結果做自檢。
- DeskKit 同時只執行一份：再次啟動會請已在執行的那一份開啟管理中心（無法聯繫時顯示說明）後結束；
  `--dry-run`、`--audit-layout`、`--render-preview`、`--benchmark` 不受限制。
- 管理中心「外觀與螢幕」新增「登入時自動啟動」開關，寫入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `DeskKit` 值；
  開關狀態每次都從登錄檔讀回。
- 不需 `--debug` 也會寫日誌：`%LOCALAPPDATA%\DeskKit\logs\deskkit.log`，每份 1 MiB、最多保留 5 份，預設等級 info；
  寫檔在背景執行緒進行，佇列滿時丟棄並記錄筆數，不會卡住畫面。
- 管理中心「套件與診斷」新增「匯出診斷包」：把日誌、版本、Windows 組建、已安裝套件與載入失敗原因匯出成資料夾。
  診斷包不含權杖、`secrets`、便條內容、小工具設定值與版面；含敏感關鍵字的日誌行會被遮蔽，使用者路徑改寫為 `%USERPROFILE%`。

### 變更

- 管理中心安裝套件時，預編譯（開發版的 JIT 編譯或正式版的 `wgt.exe`）改在背景執行，管理中心顯示「處理中…」，
  完成後才重新整理清單並啟用新的小工具；關閉管理中心也會在背景完成並套用。
- `install.ps1 -Autostart` 改寫入 Run 值（與管理中心的開關相同），舊版「啟動」資料夾的 `DeskKit.lnk` 會轉換並刪除；
  `uninstall.ps1` 會移除指向該份安裝的 Run 值。安裝時若別處另有一份 DeskKit 在執行會顯示警告。
- `docs/GENERAL_GUIDELINES.md` 的 CI 關卡改為照實描述：CI 目前沒有執行 `wasm-tools validate` 與 `cargo-machete`。

### 移除

- 移除已無使用者的舊 core-wasm 執行期（`WasmSandboxRuntime`、`SandboxedWasmWidget`、`call_i32_hook`）。
  隨之移除的三個測試只驗證那套舊引擎；元件宿主的 Fuel／記憶體上限仍缺專屬測試（`R-16`）。

### 不相容變更

- 以前用 `wgt install` 或管理中心安裝的第三方套件沒有本機信任紀錄，升級後會被拒絕載入；
  請用含 `widget.wasm` 的套件資料夾重新安裝一次。只含 `widget.cwasm` 的套件不再能安裝。
- 只宣告 `open_uri = true` 就呼叫 `deskkit-action://` 的第三方小工具會失去這些動作，需改宣告對應的 `host_actions`。
- 未填 `wit_version` 的 Manifest 視為 `0.2.0`。
- 舊版共用的行事曆憑證只會轉給官方行事曆（`com.deskkit.calendar`）。
- `deskkit_common::package::install_or_upgrade_package`（新增 `expected: &ExpectedSourceDigests`）、`WasmComponentHost::preload_precompiled`、
  `deskkit_connect::ActionContext` 的簽章有變更。
- 以前裝進使用者套件目錄、ID 以 `com.deskkit.` 開頭的套件不再載入，請改用自己的 ID 重新打包安裝。

## [0.1.0] - 2026-12-11

第一個可安裝的版本。

### 新增

- 主程式 `deskkit-app`：每個小工具一個獨立視窗，以 Direct2D / DirectComposition 繪製，不使用 WebView2 或 Electron。
- 小工具以插件形式存在：每個小工具是一個 `manifest.toml` + `widget.cwasm` 的資料夾，可在執行中安裝、升級、移除；
  主程式不含任何小工具程式碼。
- 21 個官方小工具：系統使用量、處理器核心、記憶體、顯示卡監測、磁碟活動、磁碟儲存空間、處理序排行、網路狀態、
  電池與設備電量、單一設備電量、時鐘與農曆、行事曆、倒數日、時間進度、專注番茄鐘、待辦便條、音量與混音器、
  媒體正在播放、天氣預報、股市資訊、AI 使用量。
- 管理中心：以 `Windows.UI.Composition` 承載的設定視窗，版面比照 macOS「系統設定」；可開關小工具、調整每個小工具的設定、
  安裝與移除套件。
- 小工具與桌面圖示互不重疊：小工具一律對齊網格，避開桌面圖示與其他小工具；桌面沒有空位時暫不顯示並在管理中心標示。
- `wgt` 命令列工具與 `deskkit-sdk`：`wgt new` / `build` / `verify` / `install` / `uninstall` / `list`，
  第三方可在 DeskKit 原始碼目錄之外獨立開發小工具。
- `--audit-layout`：以實際文字量測檢查每個小工具在各尺寸、各縮放比（100%–300%）下是否跑版。
- AI 使用量小工具改為登入後讀取官方用量（由獨立的短命程序 `deskkit-login.exe` 處理登入）。
- 安裝包與安裝腳本：`scripts/package-release.ps1`、`install.ps1`、`uninstall.ps1`，以及推送 `v*` 標籤自動發佈的
  GitHub Actions 流程。

### 變更

- 預編譯的 `.cwasm` 固定以 Windows 11 硬體需求保證具備的指令集（SSE4.2 / POPCNT）為上限，
  在一台電腦上打包的小工具可以拿到另一台電腦載入。

### 已知限制

- 執行檔沒有數位簽章，也還沒有 MSIX 安裝包；SmartScreen 可能出現警告。
- `widget.cwasm` 是預先編譯好的機器碼，載入時沒有簽章驗證：只安裝來源可信的小工具套件。
- 小工具的 `http-fetch` 介面尚未開放，第三方小工具目前無法連網。
- 介面文字只有繁體中文。
- 尚未驗證的項目（高 DPI、多螢幕、非遠端桌面下的材質效果等）列在 `docs/ROADMAP_AND_PROGRESS.md`。

[未發佈]: https://github.com/youngleetw/deskkit/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.1.0
