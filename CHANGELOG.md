# 變更紀錄

格式依循 [Keep a Changelog](https://keepachangelog.com/zh-TW/1.1.0/)，版本號依循 [SemVer 2.0](https://semver.org/lang/zh-TW/)。
`0.x` 階段的介面（包含 `wit/widget.wit`）仍可能調整。發佈新版本時，把「未發佈」的內容移到新的版本標題下，
發行流程會把該段落當成 GitHub Release 的說明。

## [未發佈]

## [0.5.0] - 2026-12-17

Wave 9（堆疊的復原、管理與頁碼位置）。**已通過單元測試、Clippy、`--dry-run`、`--audit-layout` 與離屏視覺驗證，尚未於實體硬體驗證。**

### 新增

- **疊放後可以復原（`FP-69`）**：疊成堆疊、加入堆疊、移出、解散，以及從桌面移除堆疊中的小工具之後，卡片旁會出現「已疊成堆疊 · 復原」約 6 秒；按「復原」回到操作前的樣子（位置、成員與順序、最上面是哪一個都一樣）。
  - 游標停在提示上時不會消失；第一次疊成堆疊時附上一次操作說明（「將游標停在卡片上並捲動滾輪即可切換小工具。」）。
  - 提示留在小工具卡片那一層，不會浮在其他程式或管理中心之上；全螢幕程式、隱藏全部或顯示桌面（Peek）時不顯示。
  - 提示不蓋住卡片附近的桌面圖示：下方會蓋到時改放上方、右側或左側。
  - 桌面上的空位不夠讓每個成員回去時，「復原」不做任何變更並說明「無法復原：桌面上沒有空位」；之後桌面上有其他變更時，舊的「復原」改為說明「無法復原：桌面已有其他變更」，不會把新的變更蓋掉。
- **管理中心的「堆疊」（`FP-70`）**：「外觀與螢幕」頁列出桌面上的每個堆疊（「天氣預報 · 共 3 個」）與成員。
  - 用箭頭按鈕調整順序、「設為目前顯示」、開關自動輪替、解散堆疊；變更等桌面上的動畫結束後立即套用。
  - 解散後原位顯示「已解散「天氣預報」等 3 個 · 復原」。
  - 目前顯示的成員以藍點標示；無法顯示的成員標出原因（載入失敗、安全模式暫停中、套件已移除）。
  - 管理中心開著時在桌面上疊放或移出，清單會跟著更新；管理中心的操作沒有完成時（桌面上已有變更、沒有空位），在群組內說明原因。

### 改善

- 堆疊在最右欄、或右邊緊貼另一個堆疊時，頁碼圓點改畫在卡片左側（`FP-83` 部分）；工作列移動或改變縮放時重新判斷。
- 移出、解散、從桌面移除與管理中心的堆疊變更會等換頁動畫或滑動結束後依序套用，不會在動畫中途被忽略（`FP-78`）。
- 「無法移出／解散堆疊」改在卡片旁提示，不再跳出系統通知。
- 很長的小工具名稱代入提示、選單與管理中心的文字時先縮短（以「…」結尾），引號保持完整。
- 建置流程改用 `actions/checkout@v5`、`actions/upload-artifact@v6`（Node 24）。

## [0.4.0] - 2026-12-17

Wave 8（Smart Stack）、Wave 7（同一小工具放多個）與 Wave 6（穩定與效能，部分完成）：同尺寸小工具疊成堆疊、同一小工具可放多個、當機後自動復原與安全模式、桌面圖示查詢離開 UI 執行緒、遙測執行緒全程一條。**已通過單元測試、Clippy、`--dry-run`、`--audit-layout` 與離屏視覺驗證，尚未於實體硬體驗證。**

### 新增

- **Smart Stack 堆疊（`FP-31`）**：同尺寸的小工具可以疊在同一個位置，桌面上只載入最上面的一個。
  - 建立：把小工具拖到另一個同尺寸的小工具上停一下（目標下沉、落點框變藍、卡片下方出現「放開以疊成堆疊」）再放開；或在右鍵選單選「與「天氣」疊成堆疊」。
  - 切換：在堆疊上捲動滾輪（到兩端輕輕回彈）、點卡片右側外的頁碼圓點，或右鍵「顯示 ▸」直接選成員。換成員時卡片外框不動，只有內容沿捲動方向滑動；剛看過的兩個成員暫存 90 秒，換回來不重新載入、不重新連網。
  - 右鍵：「自動輪替（每 15 分鐘）」「將「X」移出堆疊」「解散堆疊」；「堆疊大小」整組一起改，有成員不支援的尺寸會註明是誰。
  - 管理中心列出被蓋住的成員：「堆疊中第 2 個（共 3 個）· 在桌面上捲動或點圓點即可切換」。
- **同一小工具放多個（`FP-30`）**：例如兩個城市的天氣、兩個時區的時鐘，每一個都有自己的設定、尺寸、外觀、資料與位置（同一小工具最多 9 個）。
  - 小工具庫：滑過已在桌面的尺寸，按左上角的「+」再放一個；區塊標題顯示「桌面上 N 個」。
  - 桌面右鍵「再放一個到桌面」：沿用這一個的尺寸、外觀與設定。
  - 管理中心側邊欄列出「天氣預報 2」等，各有自己的設定頁；移除其中一個可在 20 秒內復原，不影響其他的。
  - 解除安裝小工具會一併移除所有副本；復原時全部放回。
- **當機後自動復原（`FP-18`）**：
  - 原生例外（存取違規、堆疊溢位等）由預先建立的執行緒寫出含例外內容的傾印檔與當機紀錄（不在例外處理內配置記憶體或載入模組，最多等待 10 秒）；啟動時只保留最新 10 份傾印與 50 份紀錄。
  - 向 Windows 註冊當機或無回應後自動重新啟動（沿用原本的命令列參數；正常結束時解除註冊）。
  - 下次開啟時在小工具庫頂端說明「DeskKit 已自動重新開啟」，桌面版面與設定都保留；有報告時可「顯示報告」。登出、關機或被強制結束不算意外結束，也不打擾使用者。
- **安全模式**：連續 3 次意外結束後，下次啟動暫停載入你另外安裝的小工具（內建小工具照常運作），並發出系統通知與系統匣提示。
  - 小工具庫與「套件與診斷」標示暫停中的小工具並提供「載入」；「套件與診斷」頂端集中成「已暫停（N）」一組。
  - 載入某個小工具後又意外結束時，該小工具維持暫停並標示「可能導致意外結束」，可「仍要載入」或「解除安裝」；「載入其餘小工具」不會一併載入它。
  - 全部載入後可結束安全模式；之後 10 分鐘內再意外結束會自動回到安全模式，穩定執行 5 分鐘後連續次數歸零。

### 改善

- **桌面圖示查詢離開 UI 執行緒（`FP-13` 部分）**：改由背景執行緒輪詢（沒有變動時由 2.5 秒逐步退到 30 秒，暫停時不輪詢）；Explorer 忙碌時拖移小工具不再卡住，只有使用者動作會有限等待最新結果。
- **遙測執行緒全程一條（`FP-14` 部分）**：增刪小工具、睡眠喚醒時就地調整訂閱頻道，不再重建執行緒；暫停或沒有小工具需要遙測時取消計時器；結束時先存檔再停止背景執行緒。
- 安全模式中暫停的小工具保留原本的桌面位置；「重新排列」則一律重新找位置。

### 修正

- 安全模式中開啟管理中心並變更任何設定時，暫停中的小工具不再被移出啟用清單（「已暫停」群組因此能正確顯示）。
- 行事曆：多個實例同時同步時，帳號權杖依序換發，避免帳號被判定為已中斷連結。

## [0.3.0] - 2026-12-16

管理中心與個人化體驗全面升級：可縮放可貼齊的流式管理中心與右上角 Windows 玻璃視窗控制鈕、小工具庫 Quick Look 放大預覽與 3 步驟首次引導、小工具類別標籤與自訂類別、動態全玻璃（Liquid Glass）高透明與純白色調、免安裝自訂與應用程式內 SHA-256 校驗下載開源字型、機密設定 DPAPI 加密、列內就地文字編輯、底部浮動一鍵復原，以及按需零閒置 `EpochGate` 與移動殘影根治。

### 新增

- **Wave 5 小工具庫與首次體驗（B1、B2、B7、A6、B6、C8）**：
  - **可縮放與可貼齊的流式管理中心（B1 / `FP-21`）**：管理中心支援無框自由縮放（最小 740×480 DIP）、Windows 原生 Aero Snap 貼齊（`Win+←`／`→` 與拖移標題列貼邊）、`CompositionHost::resize` 原地零閃爍縮放（拖曳期間暫緩重繪外陰影）、自動置中於游標所在螢幕，且無論以關閉鈕、`Esc`、`Alt+F4` 或工作列關閉皆持久記憶視窗大小（`layout.json` `manager_window_dip`）；全分頁、小工具庫縮圖列、同意面板與無障礙視區皆改為流式排版。
  - **小工具庫 Quick Look 放大預覽與銳利縮圖（B2）**：`2×2` 縮圖改採 `0.90x` 高密度渲染；游標於緊湊縮圖（`2×2`／`4×2`）停留 260 ms 或鍵盤聚焦時，於捲動裁切之外呈現帶真高斯模糊柔邊陰影的 Quick Look 放大預覽彈層（捲動中抑制、自動避讓底部浮動復原膠囊與視窗邊緣，並顯示與點擊行為 1:1 一致的三態提示文案）。
  - **Apple 風格 3 步驟首次引導與空狀態卡片（B7）**：首次啟動顯示 3 欄視覺化步驟引導（加入小工具 → 拖移調整 → 右鍵設定，附透明連網時機說明與「開始使用」按鈕，按過即不再出現），無啟用卡片時呈現圖示徽章空狀態卡片。
  - **應用程式內 SHA-256 校驗下載開源字型（C8）**：新增原生 WinHTTP 二進位下載（`download_https_bytes`：強制 HTTPS、SSRF 阻斷、逐跳轉址檢查、32 MiB 上限）與寫前 SHA-256 驗證匯入（`verify_and_import_font_bytes`），支援背景一鍵下載精選開源字型（首批釘選 `JetBrains Mono v2.304` `↓`），管理中心於下載途中關閉亦會於主迴圈完成 DirectWrite 載入驗證、損毀檔清理與字型重載。
  - **無 Semibold 字型自動降級與版面自行截字稽核（B6、A6）**：`FontSystem::effective_weight_for_family` 自動偵測字族是否具備真正 Medium／Semibold（快取免重複 COM 查詢），Georgia／Consolas 或單字重匯入字型於 480–650 退回 Regular 400 並同步避免 `soften_cjk_runs` 反向升回 500；`--audit-layout` 新增 `looks_like_widget_self_truncation` 規則偵測小工具自行塞入省略號，並為 `widget-battery` 補齊全尺寸完整裝置名稱單元測試。
- **小工具類別標籤與自訂類別管理**：
  - 全 21 個官方小工具 `manifest.toml` 補齊 `category` 欄位（`system` 系統監測、`power` 電力裝置、`time` 時間效率、`life` 生活與工作，外加 `other` 未分類），純邏輯模組 `deskkit_common::category`（`#![forbid(unsafe_code)]`）支援最多 12 個使用者自訂類別（單調遞增 `custom:N` ID、自動分配不撞色 Apple 識別色相、防 Bidi 與控制字元驗證），並向下相容持久化於 `layout.json`（載入與存檔皆自動清理殘留覆寫）。
  - 管理中心側邊欄新增「依狀態／依類別」分段切換（深／淺／高對比三模式完全對齊 macOS 視覺，獨立 UIA `RadioGroup` 與由上到下 Tab 順序）；小工具庫新增自動換行類別膠囊篩選列（含色點、`+ 新增類別`、`重新命名…`、`刪除類別`）、卡片標題旁行內類別徽章、以及支援動態換行高度的裁切與鍵盤捲動。
  - 單一小工具設定頁新增「類別標籤」膠囊挑選與「+ 新增」即時指派；「套件與診斷」頂端新增「自訂類別」管理卡片與刪除後 **20 秒一鍵「復原」** 橫幅（連同受影響小工具原類別一併復原），底部新增「關於 DeskKit」卡片（`FP-24`：即時版本號、Apache-2.0 授權與「開啟日誌資料夾」捷徑）。
- **Apple 動態全玻璃（Liquid Glass）高透明模式與「純白／霧白（Frost White）」色調（`FP-29a`）**：
  - 卡片玻璃不透明度下限自 `55%` 擴展至 `18%`（`<= 52%` 進入「動態全玻璃」高光邊框、次要文字補亮與零模糊著色器成本的柔和文字微陰影保護）；精選色盤擴充至 12 顆新增「純白」，依據實際桌布亮度與合成背景亮度自動切換深墨／亮白文字極性，高對比模式維持零覆寫。
- **小工具自訂字型（`FP-29b`）**：「外觀與螢幕」新增「小工具字型」卡片：系統預設、Windows 內建（微軟正黑體、Consolas、Georgia）與本機匯入的 `.ttf`／`.otf`／`.ttc`（以 DirectWrite 記憶體載入器載入，不安裝到 Windows、免管理員權限），字型選項以各自字型呈現、右側即時字樣；已匯入字型逐一列出使用數與大小並可移除（仍在使用時先確認）；附精選開源字型下載連結。單一小工具可「跟隨全域／自訂」並有就地預覽。桌面卡片版面以系統字型量測，較寬的字型於繪製時自動微縮（下限 78%），數字改用等高數字、空白／「·」／時間冒號保留系統字型；常駐行程只載入實際使用中的字型檔；匯入時以 DirectWrite 實際載入驗證，損毀檔拒絕並給白話提示。
- **機密設定以 DPAPI 加密（`FP-26`）**：行事曆 ICS 網址、用戶端密鑰、API 金鑰、Token 等機密設定鍵改以 Windows DPAPI 加密存放；舊版明文設定於啟動時自動遷移，備份與損毀副本同步加密或遮蔽，`configs` 目錄不再殘留明文。

### 改善

- **Wave 5.5 管理中心移動殘影根治與右上角 Windows 視窗控制鈕（A15、B12）**：
  - **根治管理中心移動後原地殘留半透明陰影／玻璃外框（A15）**：重構 `manager_wndproc` 借用邊界（`should_borrow_runtime_for_message` 白名單、提前直返 `WM_NCCALCSIZE`／`WM_ERASEBKGND`、所有 `DefWindowProcW`／`ShowWindow`／`SetWindowPos`／`SetCapture`／`ReleaseCapture` 一律於釋放 `RefCell<WindowRuntime>` 借用後執行），徹底消除系統模態拖移／縮放迴圈阻斷 `WM_WINDOWPOSCHANGED`／`WM_SIZE`／`WM_EXITSIZEMOVE` 的問題；同步補上 `SWP_NOOWNERZORDER`、`DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`、`shadow_dirty` 精準控管與 Legacy 降級路徑 Owner 銷毀順序修補，並移除舊版手寫拖曳死碼（`HitId::TitleDrag`、`PressStart`、`dragging`、`move_to`）。
  - **右上角 Windows 美感視窗控制鈕與側邊欄品牌標誌（B12）**：移除左上角 macOS 三色燈，改為四格圓角 DeskKit 極簡品牌標記與右上角 Windows 習慣之「最小化 `−`／最大化還原 `□`·`❐`／關閉 `×`」三鍵（與頁首標題嚴格齊平於 `cy = 20.0 DIP`）；包含深／淺／高對比懸停與按下專屬過渡色、非小工具庫捲動時 100% 不透明承托底囊（攔截三鍵間隙不穿透底層按鈕）、右側捲動條下移至 40 DIP 防碰撞、最大化 Fitts's Law 角落延伸命中區與 36×28 視覺／UIA 焦點環精準分離，以及 Windows 慣例之 `minimize → maximize → close` 無障礙順序。
- **Wave 4 管理中心好用度與實機回報修正（A13、A14、A1、A3、A4、A5、A7、A8、A9、B3、B4、B5、B8）**：
  - **色調單一變數控制（A13）**：切換精選色票不再重設著色強度與玻璃不透明度，選「原色」僅關閉著色並保留強度與純白狀態；純白著色強度改為連續平滑插值（消除 0%→1% 跳變）並依 WCAG 對比自動切換墨色；無彩／停用狀態下色相讀數顯示「—」。
  - **決定性拖移 Z-order（A14）**：開始拖移時固定將被拖移卡片置於其他 DeskKit 卡片與落點預覽框之上（仍低於一般應用程式視窗；Peek 模式同步升入置頂帶），落點預覽框緊貼於被拖移卡片正下方，拖移結束或 Peek 切換時一併降回底層。
  - **消除管理中心重入別名與阻塞（A1）**：管理中心執行期改採 `RefCell` 隔離＋無鎖 `EditColorTable` 回應同步 `WM_CTLCOLOREDIT`；所有 OS 選擇器改於 `WndProc` 外以 `PendingModal` + owned parent 執行並透過 100 ms `DESKTOP_TICK_TIMER_ID` 維持桌面小工具即時更新；管理中心內零 `MessageBoxW`（錯誤一律呈現於狀態提示）。
  - **列內就地文字編輯（A3）**：文字設定改以原生分層 `EDIT` 直接於設定列就地編輯（免跳舊式對話框），支援預填、清空、機密欄位圓點遮罩與「顯示／隱藏」切換、開啟時自動捲動進視區、`Enter` 儲存／`Esc` 取消不關視窗／`Tab` 與 `Shift+Tab` 順暢導覽，以及 `IAccPropServices` 無障礙名稱。
  - **底部浮動復原提示與防誤操（A8、A9、B5）**：所有復原提示改為置中於內容區底端的 Apple 風格浮動膠囊（深／淺／高對比清晰分層且攔截膠囊本體點擊不穿透底層列），停留在原分頁時不自動消失、離開原分頁後至少保留 20 秒；「重新排列小工具」與「移除已匯入字型」（`.removed` 原子暫存）均改為無確認框即時執行＋一鍵復原。
  - **介面收斂與用詞單一來源（A4、A5、A7、B3、B4、B8）**：新增 `deskkit_common::ui_copy` 統一系統匣、右鍵選單與管理中心全部動作／外觀用詞；單一小工具設定頁合併「卡片外觀」（色調＋字型＋區塊內即時外觀預覽）並收緊預覽框留白；外觀頁「即時質感預覽」同步套用作用中字型；「小工具字型」的「取得更多字型…」預設收合、已匯入字型改為內縮子列並以自有字型顯示「Aa」徽章。
- **按需喚醒零閒置 `EpochGate`（`FP-11` 部分）**：`WasmComponentHost` 的背景 epoch 執行緒改採 `Condvar` 按需喚醒＋`sleeping` 狀態旗標與 RAII `EpochCallGuard`（閒置／鎖屏期間 0 次喚醒／秒、連續呼叫不重複喚醒），並於執行緒啟動失敗時記錄錯誤日誌；管理中心閒置輪詢降頻至 250 ms。
- **安全性與可靠性強化（`FP-19` 部分）**：`deskkit-runtime` 的 `is_blocked_ssrf_host` 統一改呼叫 `deskkit_common::net_guard::is_blocked_host_literal`；`open_task_manager` 改透過 `GetSystemDirectoryW`（`OsString::from_wide`）以 `%SystemRoot%\System32\taskmgr.exe` 絕對路徑啟動；封鎖 `ExpectedSourceDigests::of_source`、`existing_package_id`、`install_or_upgrade_package` 與 `preload_precompiled` 的無上限讀檔（全面改用 TOCTOU-free `Read::take(limit + 1)`）；共用 `is_bidi_control` 涵蓋 `\u{061C}`；`.gitignore` 補齊憑證／金鑰／dump 保護規則。
- **DPI 感知原生文字輸入對話框與焦點環細節**：升級非常駐文字輸入視窗（`show_text_input_dialog`）支援 DPI 縮放與 `Segoe UI` 字型、父視窗置中、深色標題列（`DWMWA_USE_IMMERSIVE_DARK_MODE`）、重新命名／編輯設定時自動預填並全選、自訂送出按鈕文案；小工具庫縮圖勾選徽章內縮以完全避開鍵盤外擴焦點環，類別膠囊間距調至 8 DIP 並採 `CompactOutset` 焦點環。

## [0.2.1] - 2026-12-15

小工具色調自訂（全域＋單一卡片覆寫）、Apple 級 SF Symbols 與天氣向量圖示打磨、零卡頓即時調色熱路徑、無障礙與高對比強化、無 BOM 純 ASCII 安裝啟動腳本，以及專案正式轉為公開開源。

### 新增

- **小工具色調自訂（全域＋單一卡片覆寫）**：
  - 管理中心「外觀與螢幕」新增「小工具色調」群組，提供 11 顆 Apple 精選色盤、0°–360° 連續色相光譜滑桿、著色強度滑桿、卡片玻璃不透明度滑桿、即時毛玻璃質感預覽卡與「還原預設」按鈕；設定向下相容持久化於 `layout.json`。
  - 單一小工具設定頁新增「卡片色調（跟隨全域／自訂）」獨立覆寫與「還原預設」列，並於頂端預覽區加入柔和桌布漸層舞台，調整玻璃不透明度時可直覺檢視透光質感。
- **無 BOM 純 ASCII 啟動安裝腳本**：新增 `scripts/bootstrap.ps1`，下載 `install.ps1` 後改以 `-File` 執行，避開 Windows PowerShell 5.1 下 `irm … | iex` 的編碼與 BOM 問題。
- **`--audit-layout` 高對比色彩稽核**：自動驗證高對比黑／白主文字（`>= 7:1`）、強調色與進度條軌道（`>= 3:1`），以及自訂色調與前景淡化在高對比模式下零覆寫。

### 改善

- **零卡頓即時調色熱路徑**：滑鼠拖曳與鍵盤長按方向鍵微調色調滑桿一律改走純記憶體 `TonePreview`（拖曳期間零磁碟寫入、零 `on_config_changed`、桌面卡片重用既有 `FlatUiNode` 走純 GPU 重繪、暫停縮圖排程），放開按鍵／滑鼠或移開焦點才落盤一次；`LiveChange` 改為 `config_dirty` 精準寫檔；縮圖實例改以 `(尺寸, 主題)` 多尺寸快取節點，切換全域色調回小工具庫免重跑 WASM。
- **Apple SF Symbols 向量圖示與天氣圖示升級**：
  - 天氣圖示改用單一封閉三次貝茲平滑雲朵路徑（消除疊圓接縫）與顯式 `IconSurface` 語境：深色與自訂著色卡片維持潔白雲色、淺色卡採沉穩銀灰雲色（杜絕白底白雲）、高對比模式強制系統單色且多雲時晴改以空心太陽環區分層次；清除 `icons.rs` 冗餘天氣死碼。
  - 重繪 5 枚 20 DIP 側邊欄徽章圖示（`ram` 三顆粒 DIMM + 缺口金手指、`disk_io` SSD + 雙翼讀寫箭頭、`devices` 等筆重空心筆電＋手機、`gpu` L 型 PCIe 檔板＋三葉渦輪、`flame` 不對稱鏤空火舌），並升級播放／切歌鍵、重整鈕、Studio Display 與 3D 套件方塊。
- **無障礙與介面一致性（`0.2.1` 收尾）**：
  - 色調滑桿改以標準 UIA `Slider` 控制類型公開並實作 `IRangeValueProvider` 與 `UIA_RangeValueValuePropertyId` 事件；色盤改用 `CompactOutset` 焦點環確保相鄰零重疊；開啟管理中心時焦點預設落在作用中側邊欄分頁。
  - 高對比進度條改用前景色外框軌道、圓環儀表改用 1.5 DIP 前景軌道、分段控制改採內外雙圈隔離焦點環、高對比常駐捲軸與側邊欄裁切、陰影視窗命名為「DeskKit 視窗陰影」、卡片朗讀自動轉譯 `[cloud]` 等圖示標記為中文並去除括號。
  - `ThemePalette::apply_sonoma_fade` 與桌面主迴圈同步加入高對比防護，前景淡化不再影響系統高對比文字對比度。
  - 小工具庫縮圖比例提升至 `0.62`（2×2 與 4×2 並列等高、各列左緣對齊）、載入失敗卡直接內嵌「重新安裝…」「解除安裝」按鈕、設定頁預覽卡自適應尺寸，並統一管理中心與系統匣「解除安裝」／外觀／「重新排列小工具」用詞。

- **未來規劃擴充**：於 `docs/FUTURE_PLAN.md` 納入動態全玻璃（Liquid Glass）高透明模式與純白色調（`FP-29a`）、自訂與匯入開源／網路字型（`FP-29b`）、以及 AI／行事曆直接呼叫 Chrome／Edge 等外部瀏覽器登入升級（`FP-29c`）。

## [0.2.0] - 2026-12-12

安全、可靠性與管理中心體驗的大幅更新：預編譯檔信任驗證、逐項宿主動作權限、鍵盤與螢幕閱讀器支援、小工具庫。
這一版仍未做到的項目與後續計畫見 [docs/FUTURE_PLAN.md](./docs/FUTURE_PLAN.md)。

### 安全

- 小工具 ID 改為逐段檢查：以 `.` 分段、至少兩段、最長 128 字元，每段只能是小寫英數與 `-`、`_` 且首尾為英數，
  任何一段都不能是 Windows 保留裝置名稱（`con`、`nul`、`com1`…）。Windows 會去掉路徑結尾的點，
  以前 `a.b.` 會落在 `a.b` 的資料夾而覆蓋另一個套件（已以測試確認）。安裝時目的資料夾若屬於另一個 ID 的套件也會拒絕。
- `on_render` 輸出設上限：512 個節點、文字合計 64 KiB、單一字串 4 KiB、走勢圖 1024 點；
  超過時整次輸出作廢並記一次故障（不截斷）。每次呼叫往宿主傳的資料以 wasmtime hostcall fuel 限制在 1 MiB。
  `host_request_wakeup` 夾在 100 ms–60 秒之後。
- 成功但太慢的呼叫也記一次故障：`on_render`、`on_telemetry`、`on_wakeup` 等常態呼叫超過 50 ms，
  `on_init`、`on_config_changed`、`on_action` 超過 500 ms。常態呼叫的牆鐘上限由約 1 秒縮短為 2 跳（約 100–200 ms）。
- 行事曆同步不再使用 Manifest 預設值連線：使用者自行安裝的套件，只有使用者在管理中心輸入過的設定
  （設定檔記錄 `user_set`）才會交給連線工作。同意面板的 `calendar.sync` 說明改為「會連線到你設定的行事曆網址…」。
- 所有對外連線（ICS、股價、天氣、行事曆 OAuth）共用位址檢查：只允許 https、不允許帳密與自訂連接埠，
  送出前解析網域並拒絕本機、私有網段、link-local（含 `169.254.169.254`）、CGNAT、多播、IPv6 ULA 與 IPv4 對映位址；
  關閉 WinHTTP 自動轉址，改為逐次檢查後最多跟隨 3 次。殘餘風險：檢查與實際連線各自解析 DNS（未釘選 IP），
  見 `deskkit_common::net_guard` 文件。

### 可靠性

- `layout.json` 與 `configs\<id>.toml` 改為「寫入暫存檔 → `sync_all` → 原子取代」。設定檔另存 `.bak`，
  主檔損毀或被截斷（以結尾標記判斷）時由備份還原，損毀檔另存為 `.corrupt-<秒>`。
  版面備份輪替加上去抖動：內容相同不寫入、距上次輪替不滿 60 秒只更新主檔。
- 儲存失敗會寫入警告日誌，並在管理中心顯示一次提示。
- 管理中心開啟期間，鎖定畫面、睡眠／喚醒、電源與裝置變動照常立即處理（與主迴圈共用同一段程式）。
- 收到結束或登出時會先關閉開著的選單（`EndMenu`），讓主迴圈盡快寫入資料。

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
- 信任紀錄改為同時綁定 `widget.cwasm` 與 `manifest.toml` 的 SHA-256（每行三欄）。安裝後改動 Manifest（例如偷加權限）
  會讓該套件以「未經本機編譯」拒絕載入，需重新安裝並再次同意；`bundled-packages.sha256` 同樣改為三欄。
- 有副作用的宿主動作只接受使用者點擊小工具（`on-action`）當次送出的請求：鎖定電腦、開啟工作管理員、寫入剪貼簿、
  開啟外部連結、連結／中斷行事曆帳號、登入／登出 AI 網站、控制媒體與音量、新增便條。`on-wakeup`、`on-telemetry`
  等背景回呼送出的這類請求會被丟棄並記錄。天氣、股價、行事曆、AI 用量的同步仍可在背景送出，但同一小工具同一動作
  至少間隔 30 秒，期間的請求合併成最新一筆延後送出（點擊「立即同步」不受限）。
- 外部連結只接受 `https://`（以前也接受 `http://`），沙盒、主程式授權與實際開啟三處使用同一條規則。
- 小工具 ID 只能用小寫英數與 `.`、`-`、`_`；`name`／`author`／`description` 限 64／64／200 字元，且不得含換行、
  控制字元或改變文字方向的 Unicode 字元（同意視窗是系統訊息框，這些字元可用來偽裝內容）。
- 小工具的 `log-info`／`log-warn`：每筆最多 512 字元、換行與控制字元轉義成單行、每個小工具每分鐘最多 60 筆
  （超過的只計數，下一分鐘記一行「已抑制 N 筆」）；這些行帶 `deskkit::widget_log` 標記，匯出診斷包時一律排除。
- 正式版（release 建置）未指定 `--packages-dir` 時只掃描使用者套件目錄與主程式旁的 `packages`，不再依目前目錄
  或 `target\packages` 載入「內建」套件；除錯建置維持原行為。
- `wgt install` / `upgrade` / `build --install` 顯示權限說明後，互動式終端機必須輸入 `y` 才會安裝；非互動環境需
  `--yes`，或同時提供 `--expect-manifest-sha256` 與 `--expect-wasm-sha256`（管理中心的呼叫方式），否則不寫入任何檔案。
- 一次點擊（一次 `on-action`）每個小工具最多開啟 1 個外部連結、寫入 1 次剪貼簿（會寫剪貼簿的宿主動作，例如複製電量報告，
  算在同一個額度）；多出的請求丟棄並記錄。
- 宿主動作 URI 與剪貼簿內容的長度上限為 16 KiB（`deskkit_runtime::MAX_HOST_ACTION_BYTES`），超過的請求拒絕並記錄。
- Manifest `[permissions]` 新增 `open_uri_domains = ["example.com", "*.example.com"]`：宣告後外部連結只能開到這些網域
  （完全相同，或 `*.` 的子網域，不含網域本身）。網址改以 WHATWG URL 解析器（`url` crate）解析：拒絕帳密（`user@`）、
  IP 位址、反斜線、空白與控制字元；主機名稱轉小寫、去掉結尾的點、國際化網域轉為 `xn--`；實際開啟的是正規化後的網址。
  沒有宣告網域時，同意面板顯示「可開啟任何網站」並標為「較高風險」，每個網域另列一項。
- `http-fetch` 在此版本不會連網：一律回報「此版本尚未開放連網」，也不再先扣配額。同意面板與 `wgt` 說明的連網權限
  改為註明「此版本尚未開放連網，這項權限目前不會生效」。

### 新增

- 管理中心新增「小工具庫」（側邊欄第一個分頁；首次啟動說明之後的預設頁面），以 macOS「編輯小工具」為基準：
  每個已安裝的小工具一個區塊，列出圖示、名稱、一行說明，以及**每個支援尺寸的實際預覽圖**（與桌面相同的繪製管線、
  目前主題、固定示意資料，等比例縮小並保留圓角與陰影），下方標示尺寸名稱，已在桌面的尺寸有勾選徽章。按一下預覽即以
  該尺寸加入桌面（已在桌面則改成該尺寸），桌面立即出現、狀態列顯示結果；已在桌面的小工具有「從桌面移除」，每個區塊
  有「設定…」。載入失敗或不相容的套件顯示原因而不是空白預覽。
- 小工具庫搜尋：原生 `EDIT` 搜尋欄（字型、DPI、深淺色與高對比與管理中心一致，可用注音、倉頡等輸入法），依名稱、
  說明與套件 ID 即時篩選（不分大小寫；全形、半形與繁體中文照字面比對），沒有結果時顯示說明。`Ctrl+F` 或在小工具庫
  直接打字即開始搜尋，`Esc` 清除並回到清單。
- 預覽圖在 UI 執行緒分批產生（每批約 24 ms，有輸入就讓出），開啟時先畫骨架佔位框、可見的先做；縮圖使用**獨立的沙盒實例**
  （不設資料目錄、不寫入小工具的 KV），不影響桌面上的小工具。主題、高對比配色、設定或套件內容改變時重新產生，
  關閉管理中心時釋放所有位圖與實例。完成後在日誌記錄開啟到第一個畫格、到全部完成的時間與記憶體增加量。
- 每個小工具的設定頁頂端顯示目前尺寸的預覽，改設定後隨即更新（與小工具庫共用同一份縮圖快取）。
- 側邊欄的小工具分成「顯示中」與「未顯示」兩組，各組依 Windows 地區設定排序（`CompareStringEx`，zh-TW）；
  清單超出時上下緣顯示捲動提示。
- 小工具庫的鍵盤與 UI Automation：搜尋欄、每個預覽與按鈕都在焦點順序中；同一個小工具的預覽是一個焦點群組
  （方向鍵切換尺寸、`Enter`／`Space` 加入）。預覽對應 Button（例如「天氣預報，中型 4×2，加入桌面」或「…，已在桌面」），
  搜尋欄對應 Edit，每個區塊對應 Group。
- 管理中心可完全用鍵盤操作（R-23）：`Tab`／`Shift+Tab` 依畫面順序移動，方向鍵在側邊欄與分段選項內移動，
  `Space`／`Enter` 啟動開關、按鈕、分段選項與側邊欄分頁，`Home`／`End`、`PageUp`／`PageDown` 捲動；只在使用鍵盤時
  顯示 macOS 風格的強調色焦點框（高對比使用系統色、寬 2–3 DIP），焦點會自動捲入可視範圍。安裝同意面板會把焦點
  限制在面板內、預設停在「取消」，關閉後焦點回到原本的按鈕；停用的控制項會被跳過。
- 管理中心提供 UI Automation 節點樹：側邊欄（Tab／TabItem + SelectionItem）、開關（Toggle）、按鈕（Invoke）、
  分段選項（RadioButton + SelectionItem，群組有 Selection）、已安裝清單、可捲動區域（Scroll）與同意面板（IsDialog）；
  焦點、開關與選取狀態、頁面內容切換與操作結果訊息（LiveRegion）都會發出事件。
- 桌面小工具卡片上的每個按鈕都成為 UI Automation 的 Button（Invoke 與滑鼠點擊走同一條路徑）；卡片仍不接受鍵盤焦點。
  只有圖示的按鈕在沒有文字時，以常見圖示的通用名稱朗讀（例如 `refresh` →「重新整理」）。
- 全域快捷鍵 `Ctrl+Alt+W` 開啟管理中心（已開啟時帶到最前面）。
- Manifest 新增 `widget.wit_version`（小工具編譯時使用的 `deskkit:widget` 介面版本）。安裝與載入時會檢查
  `min_host_version` 與 `wit_version`，不相容的套件會以清楚的訊息拒絕。
- `wgt install` / `upgrade` 新增 `--packages-root`、`--trust-store`、`--yes`；`wgt pack` 新增 `--trust-manifest`；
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
  匯出完成後自動開啟該資料夾。
- 第一次啟動自動開啟管理中心，顯示簡短說明（如何加入、移動、調整大小、再次開啟管理中心）；按「知道了」後不再出現。
- 小工具卡片的右鍵選單：調整大小（只列出支援的尺寸，位置鎖定時停用）、設定此小工具（開啟管理中心的該頁）、
  從桌面移除（停用，不刪除套件與設定）、開啟管理中心。只有卡片本體收得到右鍵，圓角外的透明區域仍交給桌面。
- 管理中心的安裝同意改為視窗內的面板：名稱、版本、作者（標示未經驗證）、來源資料夾、每項權限的白話說明
  （原始識別字為次要文字），升級時顯示「取代 vA → vB」並標出新增權限。預設按鈕為「取消」，Esc 取消。
  `wgt install` 的終端機說明使用同一份資料。
- 外觀新增「自動（跟隨系統）」，新安裝預設使用；Windows 切換深色／淺色時小工具與管理中心即時跟著切換。
  Windows 開啟高對比時外觀選項停用並顯示「由系統高對比控制」。系統匣選單也有同一個選項。
- 管理中心移除自行安裝的小工具後，數秒內可按「復原」。逾時、DeskKit 結束或下次啟動時才刪除套件，並一併刪除該小工具的
  設定檔、`widget-data` 資料夾、行事曆登入資料與本機信任紀錄。
- 載入失敗的小工具在「套件與診斷」提供「重試」與「開啟日誌資料夾」。
- Manifest 的 `[[actions]]` 新增選填的 `button_label`（最多 6 字），管理中心的動作按鈕顯示它，不再一律寫「執行」；
  官方小工具都已填入動詞。
- Manifest 的 `[[actions]]` 新增選填的 `mirrors_setting`（填同一個 Manifest 的 `[[config]]` 鍵）：表示這個動作只是在卡片上
  快速切換某個設定，管理中心的動作區不再重複顯示它（卡片上的按鈕不受影響）。官方小工具已標註。
- 正式版 `deskkit-app.exe` 內嵌圖示、版本資訊與應用程式資訊清單（Per-Monitor V2 DPI、Common Controls v6、
  Windows 10/11 `supportedOS`）。建置時需要 Windows SDK 的 `rc.exe`（見 `docs/RELEASING.md`）。
- 「登入時自動啟動」已開啟、但使用者在 Windows「設定 → 應用程式 → 啟動」（或工作管理員）關掉 DeskKit 時，
  管理中心顯示「已在 Windows 的啟動設定中停用」與「開啟 Windows 啟動設定」按鈕。DeskKit 只讀取這項設定，不會改寫。
- Windows 高對比：管理中心改用系統色（`GetSysColor`），卡片與控制項加上 1 DIP 實線框，不用半透明與陰影；
  選取項目除了顏色另有外框或粗體。
- 載入失敗的小工具在名稱下方以白話說明原因（未經本機編譯、版本不相容、檔案損毀）。
- `--render-preview` 另外輸出淺色的歡迎、空狀態、載入失敗畫面，以及復原列、安裝中、自動啟動被 Windows 停用，
  和高對比（黑、白）的管理中心截圖。高對比另輸出同意面板、歡迎、載入失敗、復原、安裝中、自動啟動被停用、
  卡片切換過設定與按下狀態（`manager_high_contrast_{black,white}_<狀態>.png`）。
- `deskkit-app --quit`：請正在執行的 DeskKit 正常結束（儲存版面、設定與小工具資料，完成待刪除的套件）並等它結束；
  成功結束代碼 0，沒有在執行時代碼 0 並說明，逾時代碼 1。`install.ps1`、`uninstall.ps1` 先用它請舊版結束，
  最多等 5 秒，仍未結束才強制終止並顯示警告。
- 系統登出／關機（`WM_QUERYENDSESSION`／`WM_ENDSESSION`）時先儲存版面、設定與小工具 KV；系統匣「結束」、`--quit`
  與關機走同一段結束流程，管理中心開著時也會先關閉再儲存。
- SDK：`deskkit_sdk::ConfigMemory`，記住上一次收到的設定值，只回傳真的改變的鍵；用於卡片上可切換、又鏡射成設定的值。
- 熔斷器另計 1 小時內的故障次數：1 小時內 10 次故障即暫停至少 30 分鐘（短時間內的規則不變）。1 小時內故障 3 次以上的
  小工具在管理中心標示「不穩定：1 小時內故障 N 次」。
- 載入失敗的小工具另有「重新安裝…」與「移除」按鈕。
- 管理中心在卡片上切換過的設定（例如番茄鐘階段、AI 用量的服務）旁註明「已在卡片上切換過」，在管理中心改這個設定後消失。
- 番茄鐘的計時狀態（階段、剩餘時間、是否計時中）存進小工具 KV，重新啟動 DeskKit 後接續。

### 修正

- 高對比時停用的「外觀」分段選項不再畫出已選取的那一段（由系統高對比決定，不代表任何選項）。
- 處理器核心小工具（走勢風格）在 4×4／6×4 最多排 3 列含編號的逐核心橫條，再多就改用精簡橫條：
  先前 16 個邏輯處理器在 6×4（8 個在 4×4）會排 4 列，最後一列超出卡片底緣。修正在原始碼；
  已建置的 `target\packages` 需重新執行 `scripts\build-widgets-aot.ps1` 才會套用。
- 隱藏全部、工作階段鎖定、睡眠或全螢幕暫停時，主迴圈不再每 2 ms 醒來空轉（到期的喚醒預約在暫停期間不會前進）；
  被全螢幕覆蓋的螢幕上的小工具也不再列入等待時間計算。解除暫停（顯示、解鎖、喚醒、離開全螢幕）時所有小工具
  立即喚醒並重繪，不會停在暫停前的畫面。
- 同 ID、同版本重新安裝內容不同的套件時，執行中的小工具會改用新程式碼：元件快取改以 `.cwasm` 內容雜湊為鍵，
  安裝與移除時清除該 ID 的快取，執行中的實例也會比對 Manifest 與 `.cwasm` 雜湊決定是否重建。
- 小工具發生 WASM 陷阱（Fuel／Epoch 逾時、`unreachable` 等）後，wasmtime 不允許再進入同一個實例，以前因此
  熔斷器冷卻後的重試與管理中心的「重新啟用」都不會真的恢復。現在下一次被允許的呼叫會在新的沙盒實例中重建，
  並以最近的設定重跑 `on-init`。
- 設定檔、小工具 KV 與隔離檔案改為以 `rename` 直接覆蓋寫入，不再先刪除舊檔（當機時不會兩份都沒有）。
- 安裝在兩次改名之間被中斷時，下次啟動會把殘留的 `.<id>.bak` 還原（或在新版已就位時刪除），並刪除殘留的
  `.<id>.staging`；安裝、移除與本機信任紀錄的讀改寫都以鎖檔跨行程排他。
- 日誌佇列除了筆數上限，另以總位元組（1 MiB）設限。
- 管理中心可以把小工具全部關閉（以前會強制保留第一個）；此時顯示「尚未啟用任何小工具」與加入方式，重新啟動後仍維持空白。
- 安裝、相容性與信任驗證失敗的訊息改為中文並說明下一步（英文細節仍寫入日誌）；`wgt` 失敗時另輸出一行
  `deskkit-user-message:` 供管理中心顯示。
- 熔斷器改為計算 60 秒內的故障次數（以前一次成功就歸零，偶發故障的小工具會無限重建）：60 秒內 3 次故障即暫停，
  冷卻後只放行一次試探呼叫，再失敗則冷卻加倍（最長 10 分鐘）。陷阱後重建實例也會退避（最長 30 秒）。
  暫停中的小工具在管理中心標示原因。
- 小工具 `kv-set` 不再每次都寫檔：只標記有變更，回呼結束時最多寫一次，且兩次寫檔至少間隔 2 秒；暫停、重建、移除與
  DeskKit 結束前一律寫入。
- 移除自行安裝的小工具後，即使已真正刪除，ID 仍留在「已移除的內建小工具」清單，造成「還原」按鈕計數錯誤；
  現在刪除時（含下次啟動才刪除的殘留）若沒有同 ID 的內建套件就一併移除。
- 安裝同意面板的投影改用 Direct2D 陰影效果（高斯模糊），不再出現一圈圈的環紋；按鈕改為左「取消」、右「安裝」，
  預設按鈕仍為「取消」，Enter 與 Esc 都是取消。
- GPU 裝置遺失後重建失敗時改為退避重試並記錄，不再直接結束；系統匣建立失敗或圖示加入失敗會定期重試
  （Explorer 重新啟動時也會補回圖示），期間仍會處理「啟動時開啟管理中心」。
- 官方小工具的設定與動作說明統一用「你」與口語用詞。
- 宿主重送內容不變的設定時，卡片上切換過的值（番茄鐘階段、AI 用量的服務、時鐘的秒數與 24 小時制、各小工具的樣式等）
  不再被設定值蓋回：官方小工具只在設定值與上一次收到的不同時才套用。以前短休息計時中改其他設定，會被重設回專注。
- 小工具 KV 寫入前先 `sync_all`，並把上一版保留為 `kv.json.bak`；`kv.json` 損毀時改用備份並記錄警告，損毀的檔案另存為
  `kv.json.corrupt-<時間>`，不再直接清空。管理中心開著時也會照常定時寫入。
- 管理中心的按鈕改為放開滑鼠時才觸發，而且要在按下的同一個控制項上放開；按住時顯示按下狀態，拖出去再放開不會觸發。
  視窗移到不同縮放比例的螢幕（`WM_DPICHANGED`）時依系統建議的位置與大小重建。
- 同意面板的權限標題最多兩行、說明最多三行，列高依實際行數調整；原始識別字不再顯示；清單超出時底部提示還有幾項。
- 自動啟動被 Windows 停用時，開關改顯示為關閉，說明以警示色顯示；點開關會開啟 Windows 啟動設定。
- 小工具卡片的高對比配色改由系統高對比色推導（以前使用固定的黑白配色）。
- 電池 2×2 的裝置列圖示由 40 改為 32 DIP，「Keychron K3 Pro」這類名稱不再被截斷（`--audit-layout` 截斷 0 處）。
- 處理程序排行：清單加上名次（從 2 開始），標題的第一名與清單的關係更清楚。

### 變更

- 管理中心的側邊欄改為「小工具庫」「外觀與螢幕」「套件與診斷」三個固定分頁；首次啟動說明與「桌面上還沒有小工具」
  的提示移到小工具庫。
- `--audit-layout` 改用固定的示意資料與時間（不取樣本機遙測、音訊裝置），每次執行的結果相同。
- 管理中心按 `Enter` 不再關閉視窗，改為啟動目前焦點所在的控制項（`Esc` 仍關閉）。
- 小工具卡片的螢幕閱讀器摘要不再包含按鈕文字（按鈕改為卡片底下獨立的元素）。
- 管理中心安裝套件時，預編譯（開發版的 JIT 編譯或正式版的 `wgt.exe`）改在背景執行，管理中心顯示「處理中…」，
  完成後才重新整理清單並啟用新的小工具；關閉管理中心也會在背景完成並套用。
- `install.ps1 -Autostart` 改寫入 Run 值（與管理中心的開關相同），舊版「啟動」資料夾的 `DeskKit.lnk` 會轉換並刪除；
  `uninstall.ps1` 會移除指向該份安裝的 Run 值。安裝時若別處另有一份 DeskKit 在執行會顯示警告。
- `docs/GENERAL_GUIDELINES.md` 的 CI 關卡改為照實描述：CI 目前沒有執行 `wasm-tools validate` 與 `cargo-machete`。
- `uninstall.ps1` 預設刪除 `%LOCALAPPDATA%\DeskKit` 下的 `secrets`（行事曆權杖）與 `webview-profile`（AI 網站登入狀態），
  保留版面與小工具設定；`-RemoveUserData` 仍刪除全部。新增 `-UserDataDir` 參數。
- 正式版 `deskkit-app.exe` 改為 GUI 子系統：雙擊或開機啟動不再閃出主控台視窗。`--dry-run`、`--audit-layout`、
  `--render-preview`、`--benchmark`、`--help`、`--debug` 從終端機執行時會附著到該終端機輸出；啟動失敗時（沒有終端機）
  改以對話框說明。

### 移除

- 移除已無使用者的舊 core-wasm 執行期（`WasmSandboxRuntime`、`SandboxedWasmWidget`、`call_i32_hook`）。
  隨之移除的三個測試只驗證那套舊引擎；元件宿主改以手寫 WAT 元件（`crates/deskkit-runtime/tests/fixtures/limits_widget.wat`）
  補上 Fuel、Epoch、8 MiB 記憶體上限、連續三次故障熔斷與冷卻後恢復的測試。
- `wgt pack --trust-id` 改為 `--trust-manifest <manifest.toml>`（信任紀錄需要 Manifest 雜湊）。

### 不相容變更

- `deskkit_desktop::uia::handle_wm_getobject` 與 `WidgetUiaProvider` 改為以共用快照（`WidgetA11yRef`）建立；
  新增 `AccessibleButton`、`accessible_button_name` 與 `WidgetWindow::set_accessible_buttons`。
- 以前用 `wgt install` 或管理中心安裝的第三方套件沒有本機信任紀錄，升級後會被拒絕載入；
  請用含 `widget.wasm` 的套件資料夾重新安裝一次。只含 `widget.cwasm` 的套件不再能安裝。
- 只宣告 `open_uri = true` 就呼叫 `deskkit-action://` 的第三方小工具會失去這些動作，需改宣告對應的 `host_actions`。
- 未填 `wit_version` 的 Manifest 視為 `0.2.0`。
- 不符合新 ID 規則的套件（例如結尾有點、含 `..`、段落以 `-` 開頭、含 `con` 等保留名稱）無法安裝也不會載入。
- `deskkit_connect::ActionContext` 新增 `connection_config` 欄位（由 `deskkit_common::widget_config::connection_settings` 產生）。
- 使用者自行安裝的行事曆類小工具，升級後需要在管理中心重新輸入一次 ICS 網址（舊設定檔沒有 `user_set` 紀錄）。
- `SandboxLimits` 新增 `frequent_epoch_ticks`、`frequent_slow_fault_us`、`occasional_slow_fault_us`、`max_hostcall_bytes`。
- 舊版共用的行事曆憑證只會轉給官方行事曆（`com.deskkit.calendar`）。
- `deskkit_common::package::install_or_upgrade_package`（新增 `expected: &ExpectedSourceDigests`）、`WasmComponentHost::preload_precompiled`、
  `deskkit_connect::ActionContext` 的簽章有變更。
- 以前裝進使用者套件目錄、ID 以 `com.deskkit.` 開頭的套件不再載入，請改用自己的 ID 重新打包安裝。
- 信任紀錄格式改為三欄：舊的兩欄項目一律視為不受信任。開發環境請重新執行 `scripts\build-widgets-aot.ps1`；
  以前安裝的第三方套件請重新安裝一次。
- ID 含大寫字母的套件、`name`／`author`／`description` 過長或含控制字元的套件不再能安裝或載入。
- 在背景回呼（`on-wakeup` 等）中開啟連結、寫入剪貼簿或執行鎖定等動作的小工具會失去這些行為，需改為在使用者點擊時呼叫；
  `http://` 連結不再開啟。
- 正式版不再從目前目錄或 `target\packages` 載入套件，請改用 `--packages-dir`。
- `deskkit_render` 管理中心的分頁編號改變：0 為小工具庫、1 為外觀與螢幕、2 為套件與診斷，小工具從
  `MANAGER_FIRST_WIDGET_TAB`（3）開始（新增 `MANAGER_TAB_*` 常數）；`render_manager_preview_png*` 的 `tab` 參數、
  `ManagerPreviewFocus::Sidebar(n)` 都依新編號。`ManagerWidgetEntry` 新增 `content_tag`；`ManagerHostEvent` 新增
  `RenderThumbnail`、`ThumbnailsSettled`（`match` 需處理）；`ManagerPreviewOverlay` 新增欄位並不再實作 `Eq`。
- PowerShell 不會等待 GUI 子系統的程式結束：腳本呼叫正式版 `deskkit-app.exe` 並需要結束代碼時，請接 `| Out-Host`
  （或 `Start-Process -Wait -PassThru`），否則 `$LASTEXITCODE` 不正確。
- API：`deskkit_render::AutostartView` 新增 `blocked_by_windows`、`ManagerCenterInput` 新增 `high_contrast_palette`、
  `ManagerHostEvent` 新增 `OpenStartupSettings`、`deskkit_common::WidgetActionDecl` 新增 `mirrors_setting`。
- 非互動執行 `wgt install` 需加 `--yes`（或兩個 `--expect-*-sha256`）。
- API：`WasmComponentHost::instantiate_precompiled` / `instantiate_precompiled_cached` / `preload_precompiled` /
  `trust_artifact`、`SandboxedComponentWidget::take_host_actions`（改回傳 `QueuedHostAction`）、
  `deskkit_common::trust::{record_local_trust, TrustedArtifacts::insert, is_trusted}` 新增 Manifest 雜湊參數；
  `InstalledWidgetPackage` 新增 `manifest_sha256` 欄位。
- 主程式只開啟正規化後的外部連結：網址的主機名稱大小寫、結尾的點與正規化結果不同的請求（例如 `https://EXAMPLE.com`）
  會被拒絕，請送出正規化的網址。
- 同意紀錄中 `open_uri` 的項目改為 `open_uri:any` 或 `open_uri:<網域>`，升級時會被視為新增權限再問一次。
- 管理中心按鈕改為放開時觸發（以前按下即觸發）。
- 自動啟動被 Windows 停用時，`AutostartView.enabled` 回報為 `false`。
- API：`deskkit_render::RenderPacket` 新增 `high_contrast`、`ManagerWidgetEntry` 新增 `card_changed_settings`、
  `ManagerPreviewOverlay` 新增 `pressed_install_button`、`ManagerHostEvent` 新增 `ExitPending`、`TrayCommand` 新增
  `SessionEnding`；`deskkit_common::ManifestPermissionsSection` 新增 `open_uri_domains`；元件宿主不再保存 HTTP 配額。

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

[未發佈]: https://github.com/youngleetw/deskkit/compare/v0.5.0...HEAD
[0.5.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.5.0
[0.4.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.4.0
[0.3.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.3.0
[0.2.1]: https://github.com/youngleetw/deskkit/releases/tag/v0.2.1
[0.2.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.2.0
[0.1.0]: https://github.com/youngleetw/deskkit/releases/tag/v0.1.0
