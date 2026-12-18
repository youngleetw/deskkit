# Wave 11A：App／捷徑啟動器（`BW-10`，`com.deskkit.launcher`）

## Summary

新增第 22 個官方 WASM AOT 套件「啟動器」：把常用的 App、資料夾、網址與郵件收件人釘成整齊的圖示網格（`2×2` 顯示 4 個、`4×2` 顯示 8 個、`4×4` 顯示 16 個），點一下由宿主開啟。

- **安全模型**：小工具只送出項目序號（`deskkit-action://launcher/open?slot=N`）。宿主從該實例的設定檔讀取目標，並在開啟前以完整規則重新檢查（見下方「Review round 1 fixes」）。沙盒無法指定任意路徑或網址。v1 的 `launcher.open` 只開放給內建的官方啟動器。
- **新權限**：新增宿主動作權限 `launcher.open`（動詞 `launcher/open`、`launcher/add`、`launcher/more`）。`open_uri` 仍然只允許 `https://`，沒有放寬。
- **允許的目標**：
  - `https://`／`http://` 網址：會經 `url` 解析器正規化，拒絕 `user@host`。
  - `mailto:`。
  - 本機磁碟上確實存在的資料夾或檔案：開頭可以是磁碟機代號或 `%環境變數%`，展開後再驗一次。
- **拒絕的目標**：
  - 網路路徑 `\\server`（開啟時可能把 NTLM 憑證送到遠端）與裝置路徑 `\\?\`。
  - 相對路徑。
  - 其他協定：`file:`、`ms-settings:`、`javascript:` 等。
  - 指令碼與安裝程式：`.bat .cmd .ps1 .vbs .js .hta .reg .msi` 等。請改用指向它們的捷徑。
- **WIT 不變**：圖示磚以 `Button.icon` 的 `tile:` 編碼表達（見 `deskkit_common::tile_icon`），宿主畫成 App 圖示磚。第三方小工具也能使用。

## Implemented

- `BW-10`：
  - **小工具** `widgets/widget-launcher`：
    - 設定 `item_1`…`item_16`，格式為「名稱 | 目標」或只填目標（名稱自動取網站或檔名）。
    - 網格排版：卡片內距 16、間距 8；圖示邊長取「格高放得下」與「欄寬留得下文字」較小者（`2×2`／`4×2` 為 40 DIP，`4×4` 為 50 DIP）。
    - 還有空格時，最後一格是「新增」。
    - 無效項目顯示灰色「!」磚，點了會由宿主說明原因。
    - 空白狀態有「+」與說明文字。
  - **共用規則** `crates/deskkit-common/src/launcher.rs`：
    - 項目解析、目標驗證與分類、預設名稱、字母圖示、確定性色調（Apple 系統色 10 色，FNV-1a；資料夾與郵件固定色）。
    - 宿主端的 `resolve_for_launch`：展開環境變數、檢查檔案系統、以 URL 解析器正規化。
  - **圖示磚** `crates/deskkit-common/src/tile_icon.rs` 與 `crates/deskkit-render/src/painter/tile_paint.rs`：
    - 版面：高度固定，在格線與直欄中填滿欄寬，在橫列中寬度固定。
    - 外觀：Apple 圓角比例 0.2237 的色調漸層方塊，加極淡投影、白色字母或向量字符；名稱 11 DIP，單行置中，以省略號截斷。
    - 互動：懸停時整格淡淡亮起；按壓時圖示縮到 0.92 並變暗。
    - 高對比：改以前景色描邊、單色繪製。
  - **新向量圖示**：`folder`、`envelope`、`app_grid`（管理中心側邊欄）。
  - **宿主** `crates/deskkit-app/src/launcher_host.rs`：
    - 驗證與 `ShellExecuteExW` 在背景執行緒進行；失敗時在卡片旁以提示說明白話原因。
    - 「新增」開啟標準 `EDIT` 輸入框，有「選擇檔案…」與「選擇資料夾…」，在背景驗證並在輸入框內說明原因。
    - 送出前完整驗證，包括檔案是否存在。之後寫入第一個空項目、標記為使用者輸入，並通知小工具。
  - **預覽與稽核** `crates/deskkit-app/src/launcher_preview.rs`：`--render-preview` 輸出示意項目（填滿／部分 × 尺寸 × 深淺）與按壓／懸停截圖；`--audit-layout` 額外稽核兩組示意項目。
  - **登錄**：
    - `Cargo.toml` workspace；官方 Manifest 數量測試改為 22。
    - `scripts/build-widgets-aot.ps1`、`scripts/check-all.ps1`（22 個）。
    - `category.rs`（生活）。
    - 管理中心側邊欄圖示。

## CHANGELOG entry

```markdown
### 新增

- **啟動器（`BW-10`）**：把常用的 App、資料夾、網址與郵件釘在桌面，點一下就開啟。`2×2` 顯示 4 個、`4×2` 顯示 8 個、`4×4` 顯示 16 個。
  - **新增項目**：按卡片上的「+」，貼上網址或路徑，或按「選擇檔案…」「選擇資料夾…」挑選；也可以在管理中心的設定填入「名稱 | 目標」。
  - **圖示**：App 與文件顯示與檔案總管相同的系統圖示；「下載」「文件」「桌面」「圖片」「音樂」「影片」顯示各自的系統圖示，其他資料夾顯示一般資料夾圖示；網址顯示霜玻璃底的字母圖示（同一張卡片上撞字時用前兩個字），郵件有專屬圖示。名稱太長時以省略號截斷。
  - **放不下的項目**：卡片放不下時最後一格是「其他 N 個」，點了在管理中心開啟這個啟動器的設定。
  - **安全**：只會開啟你自己填入的項目。
    - 支援 `https://`、`http://`、`mailto:`，以及本機磁碟上的資料夾、App（`.exe`、捷徑）與常見文件、圖片、影音（可用 `%USERPROFILE%` 開頭）。
    - 不支援網路位置、指令碼、安裝程式與系統設定檔；捷徑指向命令列工具或 Windows 資料夾裡的程式又帶參數時也不開啟。
    - 項目無法開啟時，卡片旁會出現提示說明原因。
- 宿主動作權限新增 `launcher.open`（`launcher/open`、`launcher/add`、`launcher/more`；目前只開放給內建啟動器）。小工具只能請宿主開啟設定中第 N 個項目，無法指定任意路徑或網址。
- 按鈕新增「圖示磚」外觀：`Button.icon` 以 `tile:<邊長>:<RRGGBB、~ 或 ->:<sym|txt>:<內容>` 編碼（`deskkit_sdk::tile_icon`），WIT 不變。
```

## FUTURE_PLAN updates

將下列既有列標為完成（`BW-10` 已實作、待實機驗證）。原本規劃的 `FP-11A-4`（超出容量的項目）已在 review round 1 完成，不需新增：

- `C10`「App 啟動器小工具」
- `R-27` 功能缺口中的「App 啟動器（`BW-10`）」

新增：

| ID | 項目 | 說明 | 驗收 | 規模 |
|---|---|---|---|---|
| `FP-11A-1` | 網站圖示 | 本機項目已顯示系統圖示（review round 1，宿主以 `RenderPacket::tile_images` 依 `open:N` 交給繪圖端）；網址仍是字母圖示。→ 評估 favicon（需連網權限與快取），或開放第三方小工具以 WIT 資產通道取得宿主圖示。 | 釘選 `github.com` 顯示網站圖示 | M |
| `FP-11A-2` | 卡片上直接編輯 | 移除、重新排序項目仍需到管理中心清空或改寫欄位。→ 右鍵選單「移除此項目」「移到前面」，或在卡片上進入編輯模式（晃動圖示）。 | 不開管理中心即可移除與排序 | M |
| `FP-11A-3` | 設定表單過長 | 16 個「項目 N」文字欄位在管理中心佔很長一頁。→ 新增 `list` 設定型別（可增刪的列，每列名稱 + 目標），或把空白項目收合為「新增項目」。 | 設定頁只顯示已填項目與一個「新增」 | M |
| `FP-11A-5` | Microsoft Store／UWP App | 只能釘選檔案路徑；Store App 沒有 `.exe` 路徑。→ 支援 `shell:AppsFolder\<AUMID>`（經 `IApplicationActivationManager` 啟動），「選擇檔案…」旁加上列出開始功能表 App 的挑選器。 | 可釘選並開啟「相片」「計算機」 | M |
| `FP-11A-6` | 管理中心與卡片新增的競態 | 管理中心開著時從卡片「+」新增項目，之後在管理中心按儲存會以舊值覆蓋（便條 `notes/save` 也有同樣問題）。→ 管理中心儲存時與磁碟上的最新值合併，或宿主寫入時通知管理中心重新載入。 | 兩邊交錯編輯不遺失項目 | S |
| `FP-11A-8` | 自訂資料夾圖示 | 已知資料夾（下載、文件、桌面、圖片、音樂、影片）已顯示系統內建的圖示（review round 3，`SHGetKnownFolderPath` 比對路徑 + imageres.dll 資源），其他資料夾一律是一般資料夾圖示：為了不讓 `desktop.ini` 的 `IconResource` 指向遠端位置，不採用使用者自訂的資料夾圖示。→ 若要支援，只接受指向本機、通過同一套路徑檢查的 `.ico`／`.dll` 圖示位置。 | 自訂了本機圖示的資料夾顯示該圖示，遠端位置仍不讀取 | S |
| `FP-11A-7` | 小工具庫縮圖 | 小工具庫縮圖使用預設設定，啟動器只會顯示空白狀態。→ 縮圖改用示意項目（`launcher_preview::demo_config`）。 | 小工具庫看得到填滿的樣子 | S |

## ROADMAP hardware checks

- [ ] 實機：點網站、郵件、資料夾、`.exe`、`.lnk`、`.pdf` 項目各一次，確認開啟正確且工作目錄為檔案所在資料夾
- [ ] 實機：卡片「+」→ 貼上網址 → 加入；「選擇檔案…」挑選 `.lnk`、「選擇資料夾…」挑選資料夾；中文輸入法輸入名稱；輸入無效目標時輸入框下方出現紅字原因、修改後消失
- [ ] 實機：App、資料夾、文件項目在數秒內換成系統圖示；`2×2` 放 5 個項目時最後一格「其他 2 個」開啟管理中心的設定
- [ ] 實機：指向 `cmd.exe /c …` 的捷徑被拒絕；一般 App 捷徑以捷徑的參數與工作目錄開啟
- [ ] 實機：無效項目、已刪除的檔案、`%不存在%` 變數 → 點擊後卡片旁出現提示，寫出項目名稱與白話原因
- [ ] 實機：150% 與 100% DPI 下圖示磚清晰、名稱截斷、懸停與按壓回饋（滑鼠與觸控）
- [ ] 實機：高對比主題下圖示磚以前景色描邊顯示
- [ ] 實機：螢幕閱讀器朗讀每個圖示磚的名稱
- [ ] 實機：深色模式開過「加入啟動器」輸入框、關閉後，宿主的右鍵選單與托盤選單外觀與開啟前相同（`SetPreferredAppMode` 已還原）
- [ ] 實機：釘選「下載」「文件」「桌面」顯示各自的系統圖示；含 `desktop.ini` 自訂圖示的資料夾顯示一般資料夾圖示
- [ ] 實機：慢速外接硬碟上的項目不會讓桌面卡住（背景執行緒）

## Known weaknesses

- **圖示**：網址只有字母圖示（`FP-11A-1`）。資料夾不採用自訂圖示：已知資料夾用系統內建圖示，其他用一般資料夾圖示（`FP-11A-8`）；捷徑顯示目標執行檔的圖示，不採用捷徑自訂的圖示。系統圖示在背景取得，設定改變後要等一下才換上；取不到圖示（捷徑通不過檢查、檔案不存在）時維持字母圖示，點了才說明原因。
- **殼層圖示處理程式在宿主行程內執行**：`IShellItemImageFactory` 會載入檔案類型的圖示處理程式（可能是第三方 DLL）。實測見「Review round 2 fixes」A13：私有記憶體首次約 +4 MiB、之後穩定，因此暫不拆成短命的輔助行程；若日後發現不穩定的處理程式，再改由輔助行程取圖示。
- **網路路徑**：一律拒絕，NAS 使用者需改用對應磁碟機代號；拒絕時有說明。
- **新增流程**：輸入框是標準控制項。深色模式的按鈕外觀依賴 uxtheme 以序號匯出、未列入 SDK 的 `SetPreferredAppMode`／`AllowDarkModeForWindow`（記事本與檔案總管也用），只在已驗證的組建範圍（22000–26999）使用；範圍外或找不到時按鈕維持淺色，其餘仍為深色。開著時桌面卡片暫停重繪（與便條輸入框相同）。
- **移除與排序**：只能在管理中心清空或改寫欄位（`FP-11A-2`）；16 個欄位的設定頁偏長（`FP-11A-3`）。
- **啟動方式**：捷徑的參數只在目標不是命令列、終端機或指令碼宿主，且不在 Windows 資料夾時保留；宿主清單（`COMMAND_HOSTS` 與直譯器前綴 `INTERPRETERS`）是拒絕清單，無法涵蓋所有會解讀參數的程式。目標仍是使用者自己釘選的捷徑。資料夾的 `desktop.ini` 只檢查資料夾本身，不檢查上層資料夾（上層的殼層交接點仍可能接手）。Store App 捷徑（沒有檔案路徑）不支援（`FP-11A-5`）。
- **圖示磚樣式**：以一般 `FillRoundedRectangle` 近似 Apple 連續曲率（squircle）。漸層筆刷依主題與色調快取，系統圖示的 GPU 點陣圖與筆刷依像素緩衝區快取。
- **`6×4`**：小工具沒有宣告這個尺寸；程式碼有 6×4 的網格參數，但未經驗證。
- **共用 target 目錄的產物互相覆寫**：Cargo 對工作區內的路徑套件以相對路徑雜湊，不同 worktree 的同名 crate（例如 `deskkit-common`）在共用 target 目錄會產生同名產物並互相覆寫，結果可能編到別人的舊版本。最終的全部檢查都以 `RUSTFLAGS=--cfg deskkit_wave11a` 重跑，讓產物雜湊與其他 worktree 不同；可執行檔在建置後立即複製，`--dry-run` 與 `--audit-layout` 都以該副本執行。

## Review round 1 fixes

第 1 輪獨立評審未通過。評審清單在交接中遺失，以下依未提交的修改反推，並補完、自審後一起提交。

**安全**
- **檔案類型改用允許清單**：App 只限 `.exe` 與 `.lnk`。原本的 `.url`、`.appref-ms`、`.msc`、`.cpl` 會轉交其他處理程式，現已移除。文件只限 `DOCUMENT_EXTENSIONS`（不含巨集文件、`.html`、`.svg`）。拒絕清單（`BLOCKED_EXTENSIONS`）擴充，以便立即說明原因。不認得的副檔名在確認是檔案後拒絕。
- **路徑技巧**：任何一段以句點或空白結尾都拒絕（`a.bat.` 實際開到 `a.bat`）。以 `canonicalize` 取得最終路徑（展開 8.3 短檔名、符號連結、交接點），再以同一份規則檢查，並開啟這個最終路徑。最終路徑是 `\\?\UNC\` 時拒絕。
- **網路磁碟機**：以 `GetDriveTypeW` 判斷，`DRIVE_REMOTE` 拒絕（`DesktopLaunchEnv`）。
- **捷徑**：`launcher_shell.rs` 以 `IShellLinkW` 唯讀讀出目標、參數與工作目錄。目標走同一份檢查，且不可再是捷徑或非檔案系統項目。命令列或指令碼宿主帶參數時拒絕（`COMMAND_HOSTS`，已擴充 LOLBAS 常見工具）。開啟的是檢查過的目標，不是 `.lnk` 本身。
- **文件第二道關卡**：`AssocIsDangerous`。
- **受保護位置**：DeskKit 資料夾、設定、使用者套件與內建套件資料夾裡的項目拒絕（`LaunchPolicy`）。
- **`mailto:`**：查詢欄位只限 `subject`／`body`／`cc`／`bcc`。拒絕引號、角括號、反引號與反斜線。網址與郵件都由 `url` 解析器重新編碼後才開啟。
- **沒有命令列拼接**：`ShellExecuteW` 的檔案與參數各自獨立。資料夾一律以 `%WINDIR%\explorer.exe` 開啟。參數整段加引號；磁碟機根目錄結尾的反斜線會重複一次，避免 `\"` 被解析成引號。（更正：round 1 曾寫「不交給資料夾的動詞處理程式」，但檔案總管仍會依 `名稱.{CLSID}` 與 `desktop.ini` 的 CLSID 把資料夾交給註冊的元件；round 2 起這兩種資料夾一律拒絕，見 A8。）
- **權限範圍**：`launcher.open` v1 只給內建的官方啟動器，使用者安裝的套件即使宣告也拒絕。

**使用者體驗**
- **錯誤提示**：不再跳出 `MessageBox`。項目無法開啟時，卡片旁顯示桌面提示「無法開啟「名稱」」與原因，走 Smart Stack 的提示元件（新的 `StackNotice::Info`）。項目已滿也改用提示。
- **新增輸入框**：
  - 標題「加入啟動器」，有提示文字，按鈕為「加入／取消」，沒有按鍵註記。
  - 「選擇檔案…」與「選擇資料夾…」。
  - 按「加入」後在背景驗證，期間顯示「正在檢查…」並停用「加入」。不通過時保留文字，並以紅字在輸入框下方說明原因；一修改文字原因就收起。
- **圖示**：
  - 移除依雜湊挑選的彩色圖示磚，改為中性霜玻璃底。新增 `TileFill::Glass`，編碼為 `~`。
  - App、資料夾與文件改用系統圖示：宿主在背景以 `IShellItemImageFactory` 取得 96 px 圖示，經 `RenderPacket::tile_images` 依 `open:N` 交給繪圖端；GPU 點陣圖有快取，按壓時淡化。（round 2 起圖示來源改為檢查過的目標，資料夾改用系統資料夾圖示，見 A2。）
  - 設定改變後，舊設定的圖示不再顯示（避免項目換位置時圖示對錯）。
  - 同一張卡片上字母撞字時改用前兩個字（`Gi`／`Gm`）。
- **放不下的項目**：最後一格「其他 N 個」，點了在管理中心開啟設定（`launcher/more`，原 `FP-11A-4`）。
- 文案與 Manifest 說明同步更新，新增字串都放在 `ui_copy.rs`。

**新增測試**
- 路徑技巧、8.3 短檔名、網路磁碟機、允許清單、`mailto:` 欄位。
- 受保護位置、`AssocIsDangerous`、資料夾參數引號、alpha 預乘。
- 圖示磚 `~` 編碼、`TileImage` 尺寸檢查。
- 「其他 N 個」與撞字、項目指紋、提示文字、系統圖示取得、`StackNotice::Info`。

## Review round 2 fixes

第 2 輪獨立評審未通過（程式與安全 8.0、效能 8.8、介面 7.5；沒有 P1，也沒有找到開啟使用者未釘選項目的方法）。逐項處理如下。

**P2**
- **A1 開啟方式**：改用 `ShellExecuteExW`，旗標為 `SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI`，並在 `ComScopeGuard::enter_sta()` 內呼叫。背景執行緒會等相片、媒體播放器、新版 Outlook（`mailto:`）等非同步啟用的處理程式接手才結束，系統不再自己跳出錯誤對話框；失敗一律回傳給宿主，改以卡片旁提示說明。windows crate 只在 `Win32_System_Registry` 功能下提供 `SHELLEXECUTEINFOW`，因此依 SDK 版面自行宣告結構（以 `raw-dylib` 連結 shell32，64 位元下以編譯期斷言確認 112 位元組），沒有新增 windows 功能。
- **A2 圖示不再觸發 NTLM**：`resolve_and_vet` 只回傳 `VettedLaunch`，圖示來源改由 `VettedLaunch::icon_source()` 推得。
  - 執行檔與文件：取檢查過的檔案本身。
  - 捷徑：取它檢查過的目標執行檔，不讀捷徑的 `IconLocation`。
  - 資料夾：用系統的一般資料夾圖示（`SHGetStockIconInfo(SIID_FOLDER)` 指向的系統資源），不讀 `desktop.ini`。
  - 測試以 `IShellLinkW` 寫出 `IconLocation = \\attacker.invalid\share\x.ico` 的捷徑，以及 `IconResource` 指向 UNC 的 `desktop.ini`，確認圖示來源分別是目標執行檔與系統資料夾圖示。
- **A3 `SAFETY` 註解**：補上 `start_launch_validation` 的註解。以腳本掃過相對 `bd4ef10` 的整份差異：每個 `unsafe` 區塊都有 `// SAFETY:`，`tile_paint.rs` 的私有 `unsafe fn` 也補上 `# Safety`。
- **A4 真正的捷徑測試**：測試在暫存資料夾以 `IShellLinkW` 寫出真的 `.lnk`，涵蓋以下情況：
  - `cmd.exe /c calc.exe` 被拒絕，自行安裝的 `python3.12.exe -c …` 也被拒絕。
  - 一般程式帶參數可以開啟，會保留參數與工作目錄。
  - `notepad.exe` 不帶參數可以開啟，帶參數被拒絕（見 A7）。
  - 網路目標被拒絕。
  - 捷徑指向捷徑：以 `IShellLinkW` 建立時，系統會直接存下最終目標，所以開到的是檢查過的程式。手工打造、目標仍是 `.lnk` 的內容則以 `vet_shortcut_info` 測試，確認被拒絕。
  - **裝置名稱**：新增 `TargetError::ReservedName`。任一段的主檔名是 `CON`、`PRN`、`AUX`、`NUL`、`COM0`–`COM9`、`LPT0`–`LPT9`、`CONIN$` 或 `CONOUT$`（含副檔名與結尾空白的變化）時拒絕。
  - **與 A7 的取捨**：評審原本要求「notepad 帶參數可以開啟」，但這與 A7「`%WINDIR%` 內的目標不接受參數」衝突。我們以 A7 為準，「帶參數可以開啟」改用暫存資料夾中的 `tool.exe` 驗證。
- **A5 圖示形狀**：`TileImage::has_opaque_corners()` 會檢查四個角（各往內 1 像素）是否都不透明。
  - 四角不透明的滿版圖示（例如小算盤）：以點陣圖筆刷填滿與鄰居相同的 Apple 圓角方形。
  - 有透明外形的圖示（資料夾、大多數 App）：縮到 0.86 置中。
- **A6 深色輸入框**：
  - 視窗底由 `WM_ERASEBKGND` 繪製；`WM_CTLCOLOREDIT`、`WM_CTLCOLORSTATIC`、`WM_CTLCOLORBTN` 都使用深色筆刷。筆刷由輸入框狀態擁有，視窗銷毀後才釋放。
  - 錯誤文字在深色模式改用較亮的紅色，檢查中的文字為灰色。
  - 按鈕套用 `DarkMode_Explorer`，輸入框套用 `DarkMode_CFD`。`SetWindowTheme` 以 `raw-dylib` 連結，不新增 `Win32_UI_Controls`。
  - 按鈕要真正變深，需要 uxtheme 以序號匯出的 `AllowDarkModeForWindow`（133）與 `SetPreferredAppMode`（135）。兩者在執行期以 `GetProcAddress` 解析，找不到時維持淺色按鈕。
  - 截圖：`wave-11a/dialog/add-dialog-dark.png` 與 `add-dialog-light.png`。

**P3**
- **A7 拒絕清單**：
  - 加入 `runas`、`sh`、`mintty`、`windowsterminal`、`openconsole`、`psexec`／`psexec64`。
  - 直譯器改以前綴比對（`INTERPRETERS`），涵蓋 `python`、`node`、`deno`、`bun`、`dotnet`、`pwsh`、`ruby`、`perl`、`php`、`java`、`lua` 等。主檔名後面只能接版本號：`python3`、`python3.12`、`node-v20` 都算直譯器，`pycharm64` 與 `bunny` 不算。
  - 捷徑目標位於 Windows 資料夾（`GetWindowsDirectoryW` 的最終路徑）時，不接受任何參數。
- **A8 殼層資料夾**：
  - 任一段以 `.{GUID}` 結尾時拒絕（`TargetError::ShellFolder`）。
  - 資料夾（包括捷徑指向的資料夾）的 `desktop.ini` 有非空的 `CLSID`、`CLSID2` 或 `UICLSID` 時拒絕。UTF-16 與 ANSI 格式都能讀；超過 64 KiB 視為可疑並拒絕。
  - 已更正 round 1 的說法（見上方「Review round 1 fixes」的更正）。
- **A9 `%`**：`classify_path` 會區分路徑來源。
  - 使用者輸入：只拒絕開頭以外、看起來像 `%變數%` 的寫法（因為它不會展開）。
  - 檔案系統回報的最終路徑：`%` 是名稱的一部分，「100% done」可以釘選。
- **A10 主迴圈**：`SandboxedComponentWidget` 新增 `config_generation()`。建立實例與每次 `on-init`／`on-config-changed` 時，都從行程內遞增計數器取一個新值，所以換卡片時也不會重複。`poll` 只在世代改變時才重新計算指紋；已有狀態的卡片不再配置識別碼字串。
- **A11 漸層筆刷**：依「玻璃（深／淺）」或「色調」快取，每次繪製只移動起訖點。懸停的效果改成在固定漸層上疊一層淡白，不再為不同的懸停值重建筆刷。
- **A12 GPU 圖示快取**：建立新點陣圖時，先釋放宿主已換掉的圖示（只剩快取持有像素緩衝區的項目），仍超過 64 個才整批清空。點陣圖筆刷也一起快取。
- **A13 記憶體**：以 `launcher_host::tests::icon_loading_memory`（`--ignored`）在測試行程內取 6 個圖示：記事本、小算盤、小畫家、工作管理員、「下載」、「文件」。
  - 私有記憶體：1.3 → 5.3 MiB（首次 +4.0），再取 5 輪後 6.0 MiB。
  - 工作集：7.2 → 19.7 → 19.8 MiB。增加的大多是共用的殼層 DLL 映像，在常駐宿主中多半已經載入。
  - 增量小且不會持續成長，所以暫不拆成輔助行程（列入 Known weaknesses）。
- **A14 喚醒**：清單改為 `telemetry_push`，且不訂閱任何主題。`on_wakeup` 不再預約喚醒，宿主不會定期叫醒靜態的啟動器；畫面只會隨設定與點擊改變。
- **A15 鍵盤**：
  - 輸入框的訊息迴圈只處理屬於自己的視窗。Enter 按下焦點所在的按鈕：焦點在「選擇檔案…」時開啟選擇器，在輸入框時則是「加入」。Esc 取消。
  - Tab／Shift+Tab 由 `IsDialogMessageW` 移動焦點。
  - 控制項依由左到右的位置建立，Tab 順序為：輸入框 → 選擇檔案 → 選擇資料夾 → 加入 → 取消。
- **網站圖示（選做）**：需要連網、快取與隱私考量，不屬於小修改，留在 `FP-11A-1`。

## Review round 3 fixes

第 3 輪獨立評審通過（程式與安全 8.6、效能 8.9、介面 8.5；沒有 P1），合併前處理以下項目。

- **P2-1 uxtheme 序號入口**：
  - 只在 `query_windows_build_number()` 介於 22000–26999 時解析與呼叫（開發機實測 26300）；範圍外不呼叫，按鈕維持淺色。
  - C++ `bool` 參數與回傳值改以 `u8` 宣告；`SetPreferredAppMode` 為 `i32 → i32`。
  - **取捨**：`SetPreferredAppMode(AllowDark)` 影響整個行程，所以改成只在深色輸入框開著時生效。`DarkAppModeScope` 在建立控制項前設定，在輸入框銷毀後還原成先前的值；值不合法時還原成 `Default`。宿主平時的選單不會因為開過輸入框而改變外觀（已列入實機檢查）。
- **P2-2 Windows 程式帶參數的原因**：新增 `TargetError::SystemProgramArguments`，文案為「Windows 內建程式的捷徑不能帶參數；請直接釘選要開啟的檔案」。測試用指向 `notepad.exe` 並帶參數的捷徑驗證。
- **`desktop.ini` 連結**：改用 `symlink_metadata` 讀取，不跟隨連結。`desktop.ini` 是符號連結、重新剖析點或不是一般檔案時，整個資料夾拒絕，不會經 SMB 讀取遠端檔案。
  - 這台機器不能建立符號連結（未開啟開發人員模式），所以符號連結的測試只在允許時執行；「名為 `desktop.ini` 的資料夾」一定會測。
- **`SHELLEXECUTEINFOW` 版面**：新增 `offset_of!` 編譯期斷言：`nShow` 48、`hkeyClass` 80、`hIcon`／`hMonitor` 96、`hProcess` 104。
- **「選擇資料夾…」**：按鈕加寬 8 DIP。
- **FP-11A-8 已知資料夾圖示**：下載、文件、桌面、圖片、音樂、影片以 `SHGetKnownFolderPath(KF_FLAG_DONT_VERIFY)` 比對路徑，圖示取自 imageres.dll 的系統資源（-184、-112、-183、-113、-108、-189）。不讀 `desktop.ini`，取不到時退回一般資料夾圖示。FP 列改為「使用者自訂的資料夾圖示」。
- 截圖已重新產生：`wave-11a/dialog/add-dialog-dark.png`、`add-dialog-light.png`。

## 驗證紀錄

- 基底為 `bd4ef10`（v0.5.0），所有修改合併成單一提交。
- 全部以 `RUSTFLAGS=--cfg deskkit_wave11a`、`CARGO_INCREMENTAL=0`、`-j 2` 執行（review round 3 之後重跑）：
  - `cargo fmt --all -- --check`：通過。
  - `cargo clippy --workspace -D warnings`（含與不含 `--all-targets`）：通過。
  - `cargo test --workspace`：759 通過、0 失敗、4 略過（含手動的輸入框預覽與記憶體量測）。
  - `cargo build -p deskkit-app`：通過。
- 啟動器以 `wasm32-wasip2` 重新編譯，並以 `wgt pack-pkg` 打包到 scratchpad 的套件資料夾；其餘 21 個沿用既有套件。
- `--dry-run`：22 個套件全部通過信任驗證與無頭管線。
- `--audit-layout`：370 個版面，0 處跑版、0 處偏緊、0 處截斷；其中包含啟動器示意 12 項與 5 項兩組。
- 預覽：`--render-preview` 輸出 `launcher/`（填滿／部分 × 三種尺寸 × 深淺，以及按壓與懸停）與 `variants/`（空白狀態）。截圖中，小算盤（四角不透明）裁成圓角方形，「下載」顯示系統的下載資料夾圖示並縮到 0.86；`2×2`／`4×2` 的最後一格為「其他 N 個」。
- 輸入框：`launch_dialog_preview`（`--ignored`，以 comctl32 v6 清單執行）顯示深色與淺色輸入框，填入 `setup.bat` 後按「加入」，畫面截圖為 `dialog/add-dialog-dark.png`、`add-dialog-light.png`。
