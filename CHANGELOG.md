# 變更紀錄

格式依循 [Keep a Changelog](https://keepachangelog.com/zh-TW/1.1.0/)，版本號依循 [SemVer 2.0](https://semver.org/lang/zh-TW/)。
`0.x` 階段的介面（包含 `wit/widget.wit`）仍可能調整。發佈新版本時，把「未發佈」的內容移到新的版本標題下，
發行流程會把該段落當成 GitHub Release 的說明。

## [未發佈]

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
