# DeskKit

Windows 11 的原生桌面小工具。小工具直接放在桌面上，不遮住、也不影響桌面圖示；每個小工具都是可以自由安裝與移除的插件，
任何人都能用 SDK 寫自己的小工具。

- **原生、省資源**：Rust 核心，以 Direct2D / DirectComposition 繪製，常駐畫面不使用 WebView2 或 Electron。
  小工具只在內容真的改變時重繪，鎖定畫面或全螢幕時暫停。
- **插件化**：主程式不含任何小工具的程式碼。每個小工具是一個資料夾（`manifest.toml` + `widget.wasm`，安裝時在本機預編譯成 `widget.cwasm`），
  官方小工具與第三方小工具走同一套介面、同一個沙盒、同一套權限。
- **不干擾桌面**：每個小工具是獨立的小視窗，圓角外的透明區域滑鼠可以直接點到桌面；小工具對齊網格，
  自動避開桌面圖示與其他小工具。
- **沙盒與權限**：小工具以 WebAssembly Component 執行，只能拿到 `manifest.toml` 宣告並經使用者同意的資料。

需求：**Windows 11 22H2 以上、x64**。目前版本為 `0.2.1`（早期版本，介面仍可能調整）。

---

## 安裝

> 執行檔目前還沒有數位簽章，Windows SmartScreen 可能出現警告；建議下載 zip 後以同頁的 `.sha256` 檔核對。

**方法一：一行指令**（不需要系統管理員權限，只安裝給目前使用者）

```powershell
irm https://github.com/youngleetw/deskkit/releases/latest/download/bootstrap.ps1 | iex
```

**方法二：手動下載**

1. 到 [Releases](https://github.com/youngleetw/deskkit/releases) 下載 `DeskKit-<版本>-windows-x64.zip`
   （可用同頁的 `.sha256` 檔核對：`Get-FileHash -Algorithm SHA256 <zip>`）。
2. 解壓縮後，在資料夾內執行：

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\install.ps1
   ```

安裝腳本會把程式放到 `%LOCALAPPDATA%\Programs\DeskKit`、建立開始功能表捷徑、在「設定 → 應用程式」登記移除項目，然後啟動 DeskKit。

| 想做的事 | 做法 |
| :--- | :--- |
| 登入時自動啟動 | 管理中心「外觀與螢幕 → 啟動 → 登入時自動啟動」，或安裝時加上 `-Autostart`（兩者寫入同一個 `HKCU\…\CurrentVersion\Run` 的 `DeskKit` 值；移除 DeskKit 時一併清除）。若在 Windows「設定 → 應用程式 → 啟動」關掉了 DeskKit，管理中心會顯示「已在 Windows 的啟動設定中停用」並提供「開啟 Windows 啟動設定」 |
| 更新到新版 | 再執行一次安裝指令（設定與版面會保留） |
| 安裝指定版本 | `.\install.ps1 -Version 0.2.1` |
| 移除 | 「設定 → 應用程式 → DeskKit」，或執行安裝目錄內的 `uninstall.ps1`（會刪除帳號登入資料 `secrets` 與 `webview-profile`，以及含連線網址或憑證的小工具設定檔——例如行事曆的私人 ICS 網址；保留版面與其他小工具設定） |
| 移除並刪除所有設定 | `uninstall.ps1 -RemoveUserData`（刪除整個 `%LOCALAPPDATA%\DeskKit`） |

也可以不安裝：解壓縮後直接執行 `deskkit-app.exe`。

## 使用

- 啟動後，小工具會出現在桌面上，系統匣有 DeskKit 圖示。第一次啟動會自動開啟管理中心，並顯示簡短的使用說明（按「知道了」後不再出現）。
- 從系統匣圖示開啟**管理中心**，預設停在**小工具庫**：
  - 每個已安裝的小工具都列出各尺寸的實際預覽。**按一下想要的尺寸**，小工具就以該尺寸出現在桌面上；已在桌面的尺寸有勾選標記，
    按其他尺寸即改成該尺寸，「從桌面移除」只是不顯示（不會刪除）。「設定…」開啟該小工具的設定頁。
  - 上方的搜尋欄依名稱、說明或套件 ID 篩選（`Ctrl+F` 或在小工具庫直接打字即可開始，`Esc` 清除）。
  - 側邊欄依「顯示中」「未顯示」列出所有小工具；點進去可調整尺寸與該小工具自己的設定，頂端的預覽會跟著設定即時更新。
    可以全部移除，桌面上就不顯示任何小工具。
  - 「外觀」可選「自動」（跟隨 Windows 的深色／淺色，新安裝的預設值）、深色、淺色或桌布著色，並可在「小工具色調」調整全域色盤、色相、著色強度與玻璃不透明度（單一小工具設定頁亦可獨立覆寫）；Windows 開啟高對比時由系統決定。
  - 「套件與診斷」可以用「選擇資料夾…」安裝別人給你的小工具套件（安裝前會列出它要求的權限，預設焦點在「取消」，Esc 也是取消），或還原被移除的內建小工具。
    移除自行安裝的小工具後幾秒內可按「復原」；之後才會刪除套件，並一併刪除它的設定、資料夾、行事曆登入資料與信任紀錄。
    載入失敗的小工具會在名稱下方說明原因，並可以直接「重試」或「開啟日誌資料夾」。
- 拖曳小工具可以移動位置，放開後會對齊網格；桌面沒有空位時，小工具暫不顯示，管理中心會標示出來。
- 在小工具卡片上按右鍵：調整大小、設定此小工具、從桌面移除（只是不顯示，不會刪除）、開啟管理中心。
- DeskKit 同時只會執行一份：再次啟動（例如從開始功能表）會開啟已在執行的那一份的管理中心。
- 回報問題時，可在「套件與診斷 → 診斷包 → 匯出…」把日誌、版本、Windows 組建與套件清單匯出成資料夾（完成後自動開啟該資料夾）；診斷包不含權杖、`secrets`、便條內容與小工具設定值，送出前可以自行檢視每個檔案。

### 鍵盤操作與螢幕閱讀器

管理中心可以完全用鍵盤操作（只有用鍵盤時才顯示強調色的焦點框，滑鼠點擊不會出現）：

| 按鍵 | 作用 |
| :--- | :--- |
| `Ctrl+Alt+W` | 在任何地方開啟管理中心（已開啟時帶到最前面） |
| `Tab`／`Shift+Tab` | 依畫面順序在控制項之間移動：側邊欄 → 右側內容由上而下、由左而右；到底後繞回 |
| `↑`／`↓`／`←`／`→` | 在側邊欄的分頁之間、同一個分段選項（例如「外觀」「尺寸」）之內，或小工具庫同一個小工具的各尺寸預覽之間移動 |
| `Ctrl+F` | 跳到小工具庫的搜尋欄；在搜尋欄按 `Esc` 清除搜尋並回到清單，按 `Enter`／`↓` 跳到第一個結果 |
| `Home`／`End` | 跳到側邊欄或分段選項的第一個／最後一個；其他位置則捲到頁首／頁尾 |
| `Space`／`Enter` | 切換開關、按下按鈕、選取分段選項、切換到側邊欄的分頁（`Enter` 不再關閉視窗） |
| `PageUp`／`PageDown` | 捲動目前區域（同意面板的權限清單、側邊欄或右側內容） |
| `Esc` | 關閉安裝同意面板；沒有面板時關閉管理中心 |

- 安裝同意面板開啟時，焦點只在面板內循環，預設停在「取消」；`↑`／`↓` 捲動權限清單。面板關閉後焦點回到原本的按鈕。
- 停用的控制項（高對比時的「外觀」、處理中的按鈕）會被跳過，但螢幕閱讀器仍會讀出「已停用」。
- 管理中心提供完整的 UI Automation 節點樹（側邊欄分頁、小工具庫的搜尋欄與各尺寸預覽、開關、按鈕、分段選項、已安裝清單、同意面板），Narrator 與 NVDA 可以朗讀並直接操作。
- 桌面上的小工具卡片：螢幕閱讀器可以讀出卡片名稱與摘要，並列出、「按下」卡片上的每個按鈕（與滑鼠點擊同一條路徑）。卡片本身**不接受鍵盤焦點**，也不會出現在 Alt+Tab：小工具必須不搶走你正在使用的視窗焦點，所以這一版沒有「用鍵盤在卡片之間移動」，請用 `Ctrl+Alt+W` 開啟管理中心調整設定。

### 內建小工具

| 類別 | 小工具 |
| :--- | :--- |
| 系統監測 | 系統使用量、處理器核心、記憶體、顯示卡監測、磁碟活動、磁碟儲存空間、處理序排行、網路狀態 |
| 電力 | 電池與設備電量、單一設備電量 |
| 時間 | 時鐘與農曆、行事曆、倒數日、時間進度、專注番茄鐘 |
| 生活與工作 | 待辦便條、音量與混音器、媒體正在播放、天氣預報、股市資訊、AI 使用量 |

每個小工具提供 2×2、4×2、4×4、6×4 中的數種尺寸。

### 資料存放位置

| 內容 | 位置 |
| :--- | :--- |
| 版面與外觀 | `%LOCALAPPDATA%\DeskKit\layout.json`（備份 `layout.json.bak.1`～`.bak.3`，兩次輪替至少間隔 60 秒） |
| 各小工具的設定 | `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`（備份 `.toml.bak`；主檔損毀時自動由備份還原，損毀檔另存為 `.corrupt-<秒>`） |
| 自行安裝的小工具 | `%LOCALAPPDATA%\DeskKit\packages\<widget-id>\` |
| 本機編譯的 `.cwasm` 雜湊（信任紀錄） | `%LOCALAPPDATA%\DeskKit\trusted-packages.sha256` |
| 當機紀錄（只存在本機，不會上傳） | `%LOCALAPPDATA%\DeskKit\crashes\` |
| 日誌（每份 1 MiB，最多保留 5 份，不需 `--debug`） | `%LOCALAPPDATA%\DeskKit\logs\deskkit.log`（較舊的為 `deskkit.1.log` … `deskkit.4.log`） |

### 命令列選項

```text
deskkit-app [選項]
  -d, --debug                 提高日誌等級為 debug，並另寫一份 deskkit-debug.log
      --packages-dir <目錄>   只載入指定目錄內的小工具套件（未指定時，正式版只找使用者套件目錄與主程式旁的 packages）
      --theme <主題>          dark | light | tinted | high-contrast
      --open-manager          啟動後直接開啟管理中心
      --trust-store <檔案>    改用指定的本機 .cwasm 信任紀錄（預設 %LOCALAPPDATA%\DeskKit\trusted-packages.sha256）
      --dry-run               不開視窗，檢查所有套件能否在沙盒內載入
      --audit-layout [目錄]   檢查所有小工具在各尺寸、各縮放比下是否跑版
      --render-preview <目錄> 輸出所有小工具與管理中心的 PNG 預覽
      --benchmark             效能基準測試
      --quit                  請正在執行的 DeskKit 儲存資料後正常結束，並等它結束（最多 5 秒）
```

正式版 `deskkit-app.exe` 是視窗程式（不會開出主控台）。從終端機執行上面的檢查類選項時，輸出會顯示在該終端機；
在 PowerShell 腳本中需要結束代碼時請接 `| Out-Host`（例如 `.\deskkit-app.exe --dry-run --packages-dir .\packages | Out-Host`），
PowerShell 才會等它結束並設定 `$LASTEXITCODE`。`--render-preview` 搭配 `--theme` 時小工具只輸出該主題，
管理中心則一律輸出深色、淺色與高對比（黑、白）。

---

## 開發自己的小工具

小工具用 Rust 寫，編譯成 WebAssembly Component。最短的流程：

```powershell
wgt new C:\work\hello-widget com.example.hello "Hello 小工具" --sdk C:\src\deskkit
wgt build C:\work\hello-widget --install
```

然後在管理中心打開它。完整說明：

- [小工具開發指南](./docs/WIDGET_DEVELOPMENT.md)：從建立專案到分享給別人，以及開發守則。
- [SDK 使用說明](./docs/SDK_GUIDE.md)：`Widget` 介面、UI 元件、遙測資料、宿主功能、`manifest.toml` 與 `wgt` 的完整參考。
- [`wit/widget.wit`](./wit/widget.wit)：宿主與小工具之間的介面定義（唯一真相來源）。

> 安全說明：`widget.cwasm` 是預先編譯好的機器碼，因此 DeskKit 只載入兩種來源的 `.cwasm`：
> 在你這台電腦由 `widget.wasm` 編譯出來的（安裝時自動進行，雜湊記在 `%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`），
> 以及隨主程式發行、列在主程式旁 `bundled-packages.sha256` 的官方小工具。別人給你的 `.cwasm` 不會被載入。
> 每筆信任紀錄同時綁定 `manifest.toml` 的雜湊：安裝後改動 Manifest（例如偷加權限）會讓該小工具拒絕載入，需重新安裝並同意。
> 小工具的名稱與作者是自行填寫、未經驗證的；安裝前請看清楚同意面板列出的權限，只安裝你信任的來源提供的小工具。

---

## 從原始碼建置

需要 Windows 11、Visual Studio 2022 Build Tools（MSVC 與 Windows 11 SDK）、Rust（版本由 `rust-toolchain.toml` 指定）。

```powershell
git clone https://github.com/youngleetw/deskkit
cd deskkit
.\scripts\setup-env.ps1                 # 檢查開發環境
.\scripts\build-widgets-aot.ps1         # 建置全部官方小工具 → target\packages\
cargo build --release -p deskkit-app -p deskkit-login
.\target\release\deskkit-app.exe --packages-dir target\packages
```

正式版建置不會自動掃描 `target\packages`，所以從原始碼執行 release 版時要加 `--packages-dir`（`scripts\run-debug.ps1` 會自動加上）。
從舊版升級後若官方小工具顯示「未經本機編譯」，重新執行一次 `.\scripts\build-widgets-aot.ps1` 即可（信任紀錄改為三欄格式）。

| 指令 | 用途 |
| :--- | :--- |
| `.\scripts\check-all.ps1` | 提交前必跑：格式、Clippy（`-D warnings`）、全部測試、小工具 WASM 檢查 |
| `.\scripts\build-widgets-aot.ps1` | 把官方小工具編譯並打包成獨立套件 |
| `.\scripts\run-debug.ps1` | 以除錯模式啟動 |
| `.\scripts\package-release.ps1` | 產生安裝包 `dist\DeskKit-<版本>-windows-x64.zip` 與 SHA-256 |

發佈新版本的步驟見 [docs/RELEASING.md](./docs/RELEASING.md)。

## 專案結構

```text
deskkit/
├── wit/widget.wit          # 宿主 ↔ 小工具介面定義（deskkit:widget@0.2.0）
├── crates/
│   ├── deskkit-common/     # 共用型別：Manifest、UI 節點、遙測快照、套件登錄
│   ├── deskkit-sdk/        # 小工具 SDK：Widget trait、export_widget!、時間工具
│   ├── deskkit-runtime/    # WASM Component 沙盒（wasmtime）、權限遮罩、資源上限、熔斷
│   ├── deskkit-desktop/    # Win32 視窗、桌面圖示避讓、網格、系統匣、版面儲存
│   ├── deskkit-render/     # Direct2D / DirectWrite 繪製、排版、管理中心
│   ├── deskkit-telemetry/  # 背景執行緒收集 CPU / GPU / 網路 / 電池等資料
│   ├── deskkit-connect/    # 宿主端的連線工作（股市、行事曆、AI 用量同步）
│   ├── deskkit-login/      # AI 用量登入輔助程式（唯一使用 WebView2 的短命程序）
│   ├── deskkit-app/        # 主程式
│   └── deskkit-cli/        # wgt 命令列工具
├── widgets/                # 21 個官方小工具（各自編譯成 .cwasm）
├── scripts/                # 建置、檢查、打包、安裝腳本
└── docs/                   # 文件
```

## 文件

| 文件 | 內容 |
| :--- | :--- |
| [docs/WIDGET_DEVELOPMENT.md](./docs/WIDGET_DEVELOPMENT.md) | 小工具開發指南與開發守則 |
| [docs/SDK_GUIDE.md](./docs/SDK_GUIDE.md) | SDK、Manifest、`wgt` 參考 |
| [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md) | 架構、執行緒模型、沙盒 |
| [docs/RELEASING.md](./docs/RELEASING.md) | 版本發佈流程 |
| [docs/ROADMAP_AND_PROGRESS.md](./docs/ROADMAP_AND_PROGRESS.md) | 進度、已驗證與未驗證的項目 |
| [docs/FUTURE_PLAN.md](./docs/FUTURE_PLAN.md) | 未來更新規劃：還沒做到的項目、做法、驗收標準與排程 |
| [docs/ENGINEERING_STANDARDS.md](./docs/ENGINEERING_STANDARDS.md) | 技術紅線 |
| [docs/GENERAL_GUIDELINES.md](./docs/GENERAL_GUIDELINES.md) | 分支、提交、審查流程 |
| [CHANGELOG.md](./CHANGELOG.md) | 變更紀錄 |

參與開發前請先讀 [AGENTS.md](./AGENTS.md) 列出的規範。

## 授權

以 [MIT](./LICENSE-MIT) 或 [Apache-2.0](./LICENSE-APACHE) 雙授權釋出，任選其一。
