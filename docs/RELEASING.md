# 版本發佈流程

DeskKit 以 GitHub Releases 發佈。推送一個 `v*` 標籤，GitHub Actions 就會建置、打包並建立 Release；
使用者以安裝腳本或手動下載 zip 安裝。

> 現況（2026-12-11）：`v0.1.0` 已經由這套流程發佈，並實測過以 `install.ps1` 從該 Release 下載、校驗、安裝與移除；
> 驗證範圍與尚未驗證的項目記錄在 [ROADMAP_AND_PROGRESS.md](./ROADMAP_AND_PROGRESS.md)。
> 儲存庫仍為私人，匿名下載與一行安裝指令尚未能測試。執行檔沒有數位簽章，也還沒有 MSIX。

## 發佈一個新版本

1. 確認 `main` 是要發佈的內容，而且 `.\scripts\check-all.ps1` 通過。
2. 更新版本號：根目錄 `Cargo.toml` 的 `[workspace.package] version`（SemVer；`0.x.y` 階段介面變動提高 `x`）。
   執行一次 `cargo check` 讓 `Cargo.lock` 跟著更新。
3. 更新 `CHANGELOG.md`：把「未發佈」的內容移到新的 `## [x.y.z] - 日期` 標題下。這一段會成為 Release 的說明。
4. 提交（`chore(release): vX.Y.Z`）並合併到 `main`。
5. 打標籤並推送：

   ```powershell
   git tag v0.2.0
   git push origin v0.2.0
   ```

6. 到 Actions 頁面確認「DeskKit Release」成功，Release 頁面有四個檔案：
   `DeskKit-<版本>-windows-x64.zip`、同名的 `.sha256`、`install.ps1`、`uninstall.ps1`。
7. 在一台乾淨的 Windows 11 上用安裝指令實際安裝一次。

標籤版本與 `Cargo.toml` 不一致時，流程會直接失敗。帶後綴的版本（例如 `v0.2.0-rc.1`）會標成預發行，
不會成為「最新版本」，安裝腳本預設也不會抓到它（要以 `-Version 0.2.0-rc.1` 指定）。

只想試打包、不發佈：在 Actions 頁面手動執行「DeskKit Release」（workflow_dispatch），產物會出現在該次執行的 Artifacts。

## 發佈流程做了什麼

`.github/workflows/release.yml`：

1. 檢查標籤與 `Cargo.toml` 版本一致。
2. `cargo test --workspace`。
3. `scripts/package-release.ps1`：
   - `build-widgets-aot.ps1` 建置全部官方小工具套件；
   - 以 `--no-default-features` 建置 `deskkit-app`（發行版不含 JIT 編譯器，只載入預編譯的 `.cwasm`），
     以及 `deskkit-login`、`wgt`；
   - 確認 `deskkit-app.exe` 是 GUI 子系統（PE 標頭 Subsystem = 2）且內嵌了版本資訊；
   - 以 `--dry-run` 確認主程式能載入所有套件；每個套件會列出一行 `[TIMING]`（各回呼的最長／中位時間、
     最多節點數與文字量），出現 `FAULTS n` 表示該小工具在實機上會被記故障（太慢或輸出超過上限），不得發行；
   - 產生主程式旁的 `bundled-packages.sha256`：每行 `<widget.cwasm SHA-256>  <manifest.toml SHA-256>  <widget-id>`。
     兩個雜湊都要符合才會載入，所以打包後不能再改動任何套件的 `manifest.toml`；只有兩欄的舊格式行一律不被採信；
   - 只憑這份清單（使用空的本機信任紀錄）再 `--dry-run` 一次組裝結果；
   - 組出 `dist\DeskKit-<版本>-windows-x64\` 並壓成 zip，產生 SHA-256。
4. 對打包後的資料夾再跑一次 `--dry-run`。
5. 從 `CHANGELOG.md` 擷取該版本的段落，建立 GitHub Release 並上傳檔案。

安裝包的內容：

```text
DeskKit-<版本>-windows-x64/
├── deskkit-app.exe        # 主程式
├── deskkit-login.exe      # AI 用量登入輔助程式（需與主程式同目錄）
├── wgt.exe                # 小工具開發與套件管理工具
├── packages/<widget-id>/  # 內建小工具（manifest.toml + widget.cwasm）
├── bundled-packages.sha256  # 內建小工具的信任清單（三欄，見上）
├── install.ps1 / uninstall.ps1
├── LICENSE-MIT / LICENSE-APACHE / CHANGELOG.md
└── VERSION
```

在本機打包：

```powershell
.\scripts\package-release.ps1              # 完整建置後打包
.\scripts\package-release.ps1 -SkipBuild   # 只用現有的 target\ 產物重新打包
```

正式版（release 建置）的主程式未指定 `--packages-dir` 時，只掃描使用者套件目錄（`%LOCALAPPDATA%\DeskKit\packages`）
與主程式旁的 `packages`，不看目前目錄或 `target\packages`；CI 與打包腳本的 `--dry-run` 一律明確傳入 `--packages-dir`。
開發機上信任紀錄是舊的兩欄格式時（升級此版本後第一次），`-SkipBuild` 之前先重新執行一次 `.\scripts\build-widgets-aot.ps1`。

### 主程式是 GUI 子系統

正式版 `deskkit-app.exe` 以 `windows_subsystem = "windows"` 建置：雙擊或登入時啟動不會出現主控台視窗。
`--dry-run`、`--audit-layout`、`--render-preview`、`--benchmark`、`--help`、`--debug` 會以 `AttachConsole` 附著到
啟動它的終端機輸出；沒有終端機時（例如從檔案總管啟動失敗）改以對話框說明。除錯建置仍是主控台程式。

PowerShell 不會等待 GUI 子系統的程式結束，`$LASTEXITCODE` 也不會更新。腳本與 CI 需要結束代碼時一律這樣呼叫：

```powershell
& .\deskkit-app.exe --dry-run --packages-dir .\packages | Out-Host     # 接管線，PowerShell 才會等待並設定 $LASTEXITCODE
if ($LASTEXITCODE -ne 0) { throw "dry-run 失敗" }
# 或：(Start-Process .\deskkit-app.exe -ArgumentList '--dry-run' -Wait -PassThru -NoNewWindow).ExitCode
```

`ci.yml`、`release.yml`、`package-release.ps1`、`run-debug.ps1` 都已改用這個寫法。

要讓正在執行的 DeskKit 正常結束（儲存版面、設定與小工具資料後離開），使用 `--quit`：

```powershell
& .\deskkit-app.exe --quit | Out-Host   # 已結束或沒有在執行：0；找不到控制視窗或 5 秒內沒有結束：1
```

`--quit` 以登錄的視窗訊息 `DeskKit.QuitRunningInstance` 通知系統匣視窗，與系統匣「結束」、Windows 登出／關機走同一段結束流程。

### 圖示、版本資訊與應用程式資訊清單

`crates/deskkit-app/build.rs` 在建置時以 Windows SDK 的資源編譯器 `rc.exe` 把 `assets/deskkit.ico`、
版本資訊（取自 `Cargo.toml` 版本）與 `assets/deskkit-app.manifest`（Per-Monitor V2 DPI、Common Controls v6、
Windows 10/11 `supportedOS`、`asInvoker`）編進執行檔，不需要任何額外的 crate。`rc.exe` 的尋找順序：`RC` 環境變數、
`PATH`、`C:\Program Files (x86)\Windows Kits\10\bin\<最新版>\x64`（GitHub 的 `windows-latest` 映像已安裝）。

找不到 `rc.exe` 時：release 建置直接失敗（避免發出沒有圖示、DPI 宣告的執行檔）；debug 建置只顯示警告並繼續，
執行檔沒有圖示與版本資訊，DPI 仍由程式在啟動時設定。圖示由 `deskkit-desktop` 的 `app_icon` 模組產生，
修改繪製後以 `$env:DESKKIT_REGEN_ICON='1'; cargo test -p deskkit-desktop app_icon` 重新產生並提交。
## 安裝腳本做了什麼

`scripts/install.ps1`（不需要系統管理員權限）：

1. 檢查 Windows 11 22H2 以上、x64。
2. 從 GitHub Releases 下載最新（或指定）版本的 zip 與 `.sha256`，**校驗碼不符就中止**。
   腳本放在已解壓縮的安裝包內執行時，直接使用旁邊的檔案，不會連網。
3. 請安裝目錄內正在執行的舊版正常結束（以新版的 `deskkit-app.exe --quit` 送出結束要求，舊版會先儲存版面、設定與
   小工具資料），最多等 5 秒；仍未結束（例如不認得這個要求的舊版本）才強制終止並顯示警告。`uninstall.ps1` 同樣先正常結束再強制終止。
   之後把檔案複製到 `%LOCALAPPDATA%\Programs\DeskKit`（內建小工具整個換新）。
   DeskKit 同時只會執行一份（具名互斥鎖 `Local\DeskKit.SingleInstance`）：腳本只關閉安裝目錄內的那一份，
   別處另有一份在執行時只會顯示警告——新安裝的這份啟動時會請那一份開啟管理中心後自行結束，請先結束那一份。
4. 建立開始功能表捷徑；加 `-Autostart` 時寫入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `DeskKit` 值
   （內容為加上引號的 `deskkit-app.exe` 完整路徑，與管理中心「登入時自動啟動」開關是同一個設定）。
   舊版在「啟動」資料夾建立的 `DeskKit.lnk` 會轉成 Run 值並刪除。
5. 在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskKit` 登記，讓「設定 → 應用程式」可以移除。
6. 啟動 DeskKit（`-NoLaunch` 可略過）。

使用者資料（`%LOCALAPPDATA%\DeskKit`：版面、設定、自行安裝的小工具）不會被安裝或更新動到；
`uninstall.ps1` 預設也會保留，加 `-RemoveUserData` 才刪除。例外：帳號登入資料（`secrets`、`webview-profile`）
與含連線網址或憑證鍵（`ics_url`、`*client_secret`、`*client_id`、`*token`、`*api_key`、`*password`，值非空）的
`configs\*.toml`（含 `.bak` 等備份）預設就會刪除。`uninstall.ps1` 會移除開始功能表捷徑、舊版「啟動」資料夾捷徑，
以及指向這份安裝（或指向已不存在的執行檔）的 `Run` 值；指向另一份仍存在的安裝時保留並提示。

參數：`-Version <版本>`、`-InstallDir <目錄>`、`-ZipPath <本機 zip>`、`-Repo <owner/name>`、`-Autostart`、`-NoLaunch`。

## 讓別人下載得到

- **儲存庫是私人的時候，Release 的檔案只有具存取權的帳號能下載**，README 裡的一行安裝指令對外人無效。
  要公開發佈，需要把儲存庫改為公開（Settings → General → Change repository visibility），
  或另外找一個公開的地方放 zip、`.sha256` 與 `install.ps1`。
- 私人儲存庫的成員可以這樣安裝：設定環境變數 `GITHUB_TOKEN`（具 `repo` 讀取權限）後執行本機的 `install.ps1`，
  或手動下載 zip、解壓縮後執行裡面的 `install.ps1`。
- 公開之前，請再檢查一次提交歷史裡沒有不該公開的內容。

## 尚未完成

| 項目 | 影響 |
| :--- | :--- |
| 程式碼簽章（Azure Trusted Signing） | 沒有簽章時 SmartScreen 會警告，部分公司電腦會直接擋下 |
| MSIX / Sparse 套件身分 | 目前以腳本安裝，沒有 Microsoft Store 或 winget 管道 |
| 應用程式內自動更新 | 目前要重新執行安裝腳本 |
| 小工具套件簽章 | `.cwasm` 載入時沒有驗證來源 |
| ARM64 版本 | 只有 x64 |

這些都列在 [ROADMAP_AND_PROGRESS.md](./ROADMAP_AND_PROGRESS.md) 的後續計畫。
