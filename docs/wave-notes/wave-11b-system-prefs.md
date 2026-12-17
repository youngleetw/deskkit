# Wave 11B — 尊重系統偏好（FP-23 / B9）

## Summary

DeskKit 現在跟隨 Windows 的三個系統偏好：強調色、「動畫效果」（減少動態）與「文字大小」。
三者集中在單一快取 `deskkit_common::system_prefs`（唯一真相來源）：宿主只在收到系統變更通知時讀取一次
（`WM_SETTINGCHANGE`、`WM_DWMCOLORIZATIONCOLORCHANGED`、`UISettings.TextScaleFactorChanged`／`ColorValuesChanged`），
繪製與動畫只讀快取，沒有輪詢，也不在影格中讀登錄檔或呼叫系統 API。

## Implemented

- **FP-23 單一系統偏好來源**
  - `crates/deskkit-common/src/system_prefs.rs`（`#![forbid(unsafe_code)]`，純邏輯）：`RwLock` 快取 + `AtomicBool` 動畫熱路徑旗標 + 版本號（`generation`）。
  - 讀取：`deskkit_desktop::read_system_prefs` / `refresh_system_prefs`（`host.rs`，每個執行緒重用同一個 `UISettings`）。強調色讀 `UISettings.GetColorValue(Accent)` 與 `AccentLight1`（深色外觀用淺一階；WinUI 深色主題的強調色實際是 `AccentLight2`，此處刻意選較不刺眼的一階，與 Windows 並不完全相同），失敗時改讀 `DwmGetColorizationColor`（DWM 著色色彩，只是近似值，無淺一階）；文字大小讀 `UISettings.TextScaleFactor`；動畫讀 `SPI_GETCLIENTAREAANIMATION`，並另外訂閱 `UISettings.AnimationsEnabledChanged`（`IUISettings6`，同在 `UI_ViewManagement` 功能內），不只依賴 `WM_SETTINGCHANGE` 的 `SPI_SETCLIENTAREAANIMATION`。未新增任何 `windows` crate 功能（`UI_ViewManagement`、`Win32_Graphics_Dwm` 已啟用）。
  - 通知：系統匣視窗在 `WM_SETTINGCHANGE`、`WM_DWMCOLORIZATIONCOLORCHANGED` 與 `UISettings` 的 `TextScaleFactorChanged`／`ColorValuesChanged`（同一個 `UISettings` 訂閱兩者，回呼只 `PostMessageW` 回 UI 執行緒，`Drop` 時取消訂閱）時送出 `SystemSettingsChanged`；`UISettings` 事件同時以 `WM_SYSTEM_PREFS_CHANGED` 轉投給開著的管理中心。
  - 合併與過濾：`WM_SETTINGCHANGE` 只在 `SPI_SETHIGHCONTRAST`、`SPI_SETCLIENTAREAANIMATION` 或 `lParam` 區段為 `ImmersiveColorSet`／`WindowsThemeElement`／`WindowMetrics` 時觸發（`setting_change_affects_appearance`，系統匣與管理中心共用）；系統匣佇列已有一筆就不再排入，管理中心以「已投遞」旗標把一連串廣播合併成一次 `WM_SYSTEM_PREFS_CHANGED`。`WM_DWMCOLORIZATIONCOLORCHANGED` 只定義一次（`system_prefs`）。
  - `store` 在持有寫入鎖時更新快取、動畫旗標與版本號（讀者看到新版本號時快取必定已是新值）。
- **強調色（FP-23）**
  - 選「跟隨系統」且讀得到 Windows 強調色時，管理中心主要按鈕、選取列（側邊欄膠囊）、開關軌道、焦點環、輸入欄外框、連結文字（「+ 新增類別」、選中尺寸標籤）、浮動復原膠囊的「復原」按鈕、疊放落點框（Smart Stack）改用它。選「DeskKit 藍」或讀不到系統色時，原樣使用調校過的主題配色（不經守門、不變暗，與 Wave 9 相同）。只有兩項是所有配色共用的改動：搜尋欄聚焦外框由 55% 改為與焦點環相同的 90%（原本只有約 2:1），疊放外框加上內外兩條髮絲線。
  - 「顯示中」狀態點與「已在桌面」勾選徽章固定綠色（`status_on`），不跟隨強調色。
  - 對比度守門 `derive_accent_set`（只用於真正的系統強調色）：填色上的文字以實際畫出的 93% 白計算至少 4.5:1（只差一點就把填色加深，明度最多降 0.12，藍綠仍保留白字；黃、淺綠改用同色相深色字 `hsl(h, 0.6, 0.09)`，保留原色）；開關軌道就是強調色本身，加 0.5 DIP `rgba(0,0,0,0.10)` 內緣髮絲，白色圓鈕對軌道不到 3:1 時改用深色圓鈕；焦點環與搜尋欄聚焦外框以實際畫出的 90% 疊色對卡片至少 3:1（`ensure_translucent_contrast`），輸入欄外框、滑桿填色與堆疊「目前顯示」圓點用同一個元件色；連結文字至少 4.5:1，系統強調色時懸停往遠離底色的方向移 0.08 明度；疊放落點外框（桌布未知）原樣使用強調色（黃色仍是黃色），由描邊外側 65% 暗色與內側 70% 亮色各 1px 髮絲線保證對比：在任何均勻桌布（亮度 0–1）上至少有一圈對桌布達 3:1；填色對卡片不到 1.5:1 時，主要按鈕與選取膠囊加髮絲外框。
  - 管理中心配色依（主題、材質、偏好版本號）快取，不在每次繪製時重算。
  - 管理中心「外觀與螢幕 › 外觀」卡片新增「強調色：跟隨系統／DeskKit 藍」（每段前有 8 DIP 色點：「跟隨系統」畫按鈕實際會用的填色，也就是 Windows 強調色經守門後的顏色，因此與選取後的填色一致；「DeskKit 藍」畫 `#007AFF`），存於 `layout.json` 的 `accent_follows_system`（預設跟隨系統，舊檔自動補預設），即時生效、落點框位圖依版本號重繪。
  - 桌面復原提示（Wave 9 `FP-69`）的「復原」動作：`toast::action_accent()` 在跟隨系統且讀得到強調色時使用系統強調色，並以對比度守門（最壞材質＝提示材質疊在純白桌布上，≥ 4.5:1）調整明度；否則維持調校過的 `toast::ACCENT`。提示的進退場位移改讀共用的減少動態旗標（原本直接呼叫 `SPI_GETCLIENTAREAANIMATION`）。
  - 高對比主題不受影響（仍只用系統色）。
- **減少動態（FP-23）**
  - 移除 `animator` 自己的旗標與 `set_reduce_motion`，改讀共用快取，且隨 `WM_SETTINGCHANGE` 即時更新（不再只在掛載時讀一次）。
  - 管理中心：切頁滑入、側邊欄選取膠囊、分段滑塊、選項切換直接到位；開關圓鈕與復原卡片的淡出收合不直接跳，改以 ω = 60 的快速彈簧（約 80 ms）完成；開啟時只淡入不上滑；保留淡入淡出與滑鼠滾輪捲動；鍵盤移動焦點時的捲入可視範圍直接到位。
  - 桌面：卡片拿起與進場不縮放、堆疊換成員只淡入淡出（既有），拖移放開與閃避圖示的視窗滑移（`WindowGlide`）改為直接到位（途中才關掉動畫時，進行中的滑移下一格就到位），落點框在格子間直接跳位只保留淡入淡出。
- **文字大小（FP-23）**
  - 管理中心以「DPI 倍率 × 文字倍率」整體放大（文字、列高、圖示與命中區一起長大），因此版面比例完全不變、不會互相擠壓或裁切；倍率受工作區限制：最小版面 740×480 DIP 放大後必須完整放進工作區（`fit_ui_scale`），小螢幕上只放大到放得下的程度。
  - 文字大小改變時即時重排：保留 DIP 版面、改變像素大小並夾在工作區內，沿用 `WM_DPICHANGED` 的「釋放借用 → `SetWindowPos` → 重建表面」流程。最大化時以「還原大小 × 新倍率」改寫還原矩形（`SetWindowPlacement`），還原後大小正確。
  - 移到另一個螢幕（`WM_DPICHANGED`）時依目標螢幕的工作區重新計算倍率並夾進工作區（大螢幕 150% → 小螢幕自動降到放得下的值，回大螢幕再恢復）。
  - 被倍率夾進工作區的視窗大小不寫回設定（`preferred_window_dip`），文字大小調回來時視窗回到使用者選的大小。
  - 原生搜尋欄與列內輸入欄字級、UIA 邊界、縮圖解析度都跟著同一個倍率。
  - 小工具卡片維持固定字級：卡片是固定格數（2×2、4×2…）的桌面物件，版面已由 `--audit-layout` 以實際文字量測守住；放大字級會讓所有卡片內容裁切或需要另一套版面，且 Windows 自己的桌面小工具同樣不跟隨文字大小。
  - `--audit-layout` 新增管理中心文字大小稽核（100%、`--text-scale <百分比>`（預設 150）與目前系統值，逐螢幕列出介面倍率、可視版面與是否不小於最小版面）。
- **預覽**：`--render-preview` 另外輸出 `manager_accent_stock_appearance_{light,dark}`（Windows 預設 `#0078D4`）、`manager_accent_orange_*`、`manager_accent_green_*`、`manager_accent_yellow_appearance_{light,dark}`（深色文字路徑）、`manager_accent_yellow_toggles_{light,dark}` 與 `manager_deskkit_blue_toggles_light`（開關全開並捲到「桌面」開關；後者 Windows 強調色為橘但選「DeskKit 藍」，驗證元件維持藍色與綠色開關）、`manager_text150_*`（DPI 150% × 文字 150%），以及 `toast_accent_{orange,yellow}`（桌面復原提示）與 `stack_drop_accent_{orange,yellow}_{dark,mid,light}`（疊放落點框疊在深、中間調、淺桌布色上）。
- **測試**：色彩格式解析（`UISettings` ARGB 位元組、DWM `0xAARRGGBB`）、文字大小夾值與百分比解析、HSL 往返、WCAG 對比度參考值、對比度修正（只動明度、剛好達標、深淺底方向）、十二種強調色在深淺材質上的整組守門（文字以實際畫出的顏色計算、圓鈕對軌道、元件與連結對材質）、黃色保留色相並用同色相深色字、藍綠保留白字、強調色選擇（含深色用淺一階）、設定廣播過濾與合併、`layout.json` 沒有 `accent_follows_system` 時讀成跟隨系統且 `false` 可往返、換螢幕重新計算倍率、最大化時還原矩形、DeskKit 藍配色原封不動、狀態點不跟隨強調色、介面倍率不超出工作區、縮放後視窗矩形、換螢幕保留文字倍率、減少動態讓管理中心彈簧到位（保留淡入，開關約 80 ms 到位）、管理中心配色守門；改寫全域快取的測試都是整合測試（獨立行程）：`crates/deskkit-common/tests/system_prefs_cache.rs`（變更偵測、動畫旗標、強調色選擇）與 `crates/deskkit-render/tests/reduce_motion.rs`（快取旗標即時送到小工具動畫器）。

## Review round 1 fixes

第 1 輪 Fable 審查（UI/UX `U1–U9`、程式碼 `C1–C7`、`C9–C11`）已修正；`C8` 不在第二個提交的修正範圍內。程式碼、提交訊息與筆記都沒有 `C8` 的內容線索，它的內容與未修正的原因不明，隨審查清單一起遺失。延後的改進列在 FUTURE_PLAN updates（`FP-11B-4`～`FP-11B-11`）。
原始的審查清單在工作階段重啟時遺失，程式碼中只有 `C2`、`C4` 留有編號註記，因此以下依修正內容列出，不逐一對應其餘編號：

- UI／UX（U）
  - 只有選「跟隨系統」且讀得到 Windows 強調色時才套用守門。「DeskKit 藍」維持 Wave 9 的調校配色，不加深，開關維持綠色。
  - 「顯示中」狀態點與「已在桌面」勾選徽章固定綠色，不跟隨強調色。
  - 填色上的文字以實際畫出的 93% 白計算對比度。黃、橘、淺綠改用同色相深色字；藍綠保留白字；明度最多降 0.12。
  - 開關軌道就是強調色本身，加 0.5 DIP 內緣髮絲；白色圓鈕對軌道不到 3:1 時改用深色圓鈕。
  - 連結文字（「+ 新增類別」、選中尺寸標籤）跟隨強調色，至少 4.5:1；填色對卡片不到 1.5:1 時，主要按鈕與選取膠囊加髮絲外框。
  - 深色外觀改用 `AccentLight1`（WinUI 深色主題實際用 `AccentLight2`，因此不是完全一致）。
  - 「強調色」分段的每段前加 8 DIP 色點。
  - 減少動態：開關圓鈕與復原卡片收合改用約 80 ms 的快速彈簧，不直接跳；鍵盤捲入可視範圍直接到位。
- 程式碼（C）
  - `C2`：換螢幕（`WM_DPICHANGED`）時依目標螢幕的工作區重新計算倍率。
  - `C4`：最大化時改寫還原矩形。
  - 被工作區夾小的視窗大小不寫回設定。
  - 訂閱 `ColorValuesChanged`，`Drop` 時取消訂閱；每個執行緒重用同一個 `UISettings`。
  - `WM_SETTINGCHANGE` 加上過濾與合併；`WM_DWMCOLORIZATIONCOLORCHANGED` 只定義一次。
  - `store` 在持有寫入鎖時更新版本號；管理中心配色依版本號快取。
  - 中途關掉動畫時，`WindowGlide` 下一格就到位。
  - 改寫全域快取的測試移到整合測試。
  - `layout.json` 沒有 `accent_follows_system` 時採預設值。
- 最終驗證時另外修正
  - 疊放落點外框原本只對深色桌布守門，實測黃色外框在淺色桌布上只有 1.24:1。（第 2 輪改用髮絲線方案，見下方。）
  - `--render-preview` 的 `*_toggles_*` 原本沒有捲到開關。
  - `deskkit_blue_toggles_light` 原本實際畫的是「跟隨系統但讀不到系統色」的後備狀態，現在改畫真正選「DeskKit 藍」的狀態。

## Review round 2 fixes

第 2 輪 Fable 審查（程式碼 8.0、效能 9.0、UI 8.5，沒有 P1）的 `B1`～`B11` 處理如下：

- `B1` 已修正：同 DPI 換螢幕時重新計算倍率。
  - 同 DPI 換螢幕時 Windows 不送 `WM_DPICHANGED`。現在管理中心記住所在的 `HMONITOR`；`WM_EXITSIZEMOVE` 時，以及拖移迴圈外的 `WM_WINDOWPOSCHANGED` 時，若螢幕改變就投遞 `WM_SYSTEM_PREFS_CHANGED`，依新工作區重算倍率並夾進工作區。
  - `WM_DISPLAYCHANGE` 也觸發同一流程，完成原本的 `FP-11B-7`。
  - 不合實際的 96→96 `WM_DPICHANGED` 測試已換成：同 DPI 從 1920×1040 拖到 1366×728 走 `refit_zoom_for_work`，以及真正 150%→100% DPI 的測試。
- `B2` 已修正：焦點環與搜尋欄外框。
  - 焦點環的元件色改以實際畫出的 90% 疊色守門到 3:1（`ensure_translucent_contrast`）。
  - 搜尋欄聚焦外框原本是 55%（約 2:1），改用同一顏色與不透明度。
  - 測試涵蓋七種強調色與 DeskKit 藍、深淺色、有無材質。
- `B3` 已修正：疊放外框。
  - 改用審查建議的第二個方案：原樣使用強調色，不再強制把明度壓到 0.16–0.20，因此黃、橘不再變成芥末色或褐色。
  - 描邊外側加 1px 65% 暗色、內側加 1px 70% 亮色髮絲線（DeskKit 藍也一樣，原本約 2.8:1 的弱點一併消除）。
  - 測試以實際像素疊在亮度 0–1 共 21 階的桌布上，八種強調色都至少有一圈達 3:1，深色、中間調與淺色桌布都包含在內。
  - 沒有採用取樣模糊桌布亮度的方案：需要把桌布快取接到 `deskkit-desktop` 的落點框；髮絲線對有紋理的桌布也成立。
- `B4` 已修正：借用中的系統偏好變更不再遺失。
  - `WM_SYSTEM_PREFS_CHANGED` 借用失敗時保留「已投遞」旗標，以 50 ms 計時器重投（不在模態迴圈中忙碌重投）。
  - `SetWindowPos` 後第二次借用失敗時，把待完成的版面存在 slot，重試時先完成，`zoom_resizing` 不會卡在 `true`；`WM_DPICHANGED` 走同一路徑。
- `B5` 已修正：滑桿填色與堆疊「目前顯示」圓點改用 `accent_ui`。
- `B6` 已修正：系統強調色時，文字按鈕懸停往遠離底色的方向移 0.08 明度，並有測試。
- `B7` 已修正：桌面提示的「復原」改用 `system_accent_for(true)`（深色材質用 `AccentLight1`），守門結果依版本號快取，並有獨立行程的整合測試 `tests/toast_accent.rs`。
- `B8` 已記錄：桌面提示不跟隨文字大小，明確列入 `FP-11B-1`。
- `B9` 已修正：另外訂閱 `UISettings.AnimationsEnabledChanged`（`windows` 0.61 的 `UI_ViewManagement` 已提供，未新增功能），`Drop` 時取消訂閱。
- `B10` 已修正：繪製與 UIA 邊界共用 `entrance_slide_y`，減少動態時兩者都不加進場位移。
- `B11` 已修正筆記。
  - 「與 Windows 一致」改為說明 WinUI 深色實際用 `AccentLight2`。
  - 「跟隨系統」色點改畫守門後的填色，與 stock-dark 的填色一致。
  - `C8` 標明為不明。

## Round 3 polish

第 3 輪 Fable 審查通過（程式碼、效能、UI 都是 9.0，沒有 P1／P2）。另外做了以下收尾：

- 疊放外框的兩條髮絲線改為 1 DIP（隨 DPI 放大，至少 1 實體像素），外形內縮同樣寬度，外側髮絲線不會被位圖邊緣切掉；200–300% DPI 時不再細到看不見。測試涵蓋 100%、150%、300%。
- 換螢幕或文字大小改變時，重排以使用者選的大小（`preferred_window_dip`）為準，不用上一個螢幕夾小後的大小。從小螢幕回到大螢幕時，視窗大小立即恢復，不必重新開啟；最大化時的還原矩形同樣以它計算。
- `WM_DPICHANGED` 借用失敗時改走 `retry_prefs_later`，不再只交給 `DefWindowProcW` 而遺失。重試時 `refit_zoom_for_work` 比較完整的 DIP→像素倍率（螢幕 DPI × 介面倍率），所以只有 DPI 改變時也會重排。
- 搜尋欄聚焦外框從 3 DIP 改為 2 DIP，緊貼欄位外緣。顏色與 90% 不透明度不變，對比度仍至少 3:1（對比度只取決於顏色，不受線寬影響）。

## CHANGELOG entry

```markdown
### 新增
- 強調色跟隨 Windows：管理中心的主要按鈕、選取列、開關與焦點環，以及拖移疊放的落點框，改用 Windows 的強調色並即時更新；「外觀」新增「強調色：跟隨系統／DeskKit 藍」。淺色強調色（例如黃色）自動改用深色文字，對比度不足時只調整明度。（FP-23）
- 管理中心跟隨 Windows「文字大小」：整個介面等比放大，版面不擠壓、不裁切；螢幕放不下時只放大到放得下為止，變更時即時重排。（FP-23）
- `--audit-layout` 稽核管理中心在 100% 與指定文字大小（`--text-scale`，預設 150%）下的版面。（FP-23）

### 變更
- 「減少動態」改為全程式共用、變更時即時生效：關閉 Windows 動畫效果後，管理中心的頁面滑入、選取膠囊、分段與開關、卡片滑移與落點框位移都直接到位，只保留淡入淡出。（FP-23）
```

## FUTURE_PLAN updates

- 標記完成：`FP-23`（尊重系統偏好）、B9。
- 新增：
  - `FP-11B-1` 其他非常駐介面跟隨文字大小：系統匣與卡片右鍵選單是 Win32 選單（由系統繪製），但「便條輸入」等 `actions::show_text_input_dialog` 對話框、通知，以及桌面復原提示（`toast`，Wave 9 `FP-69` 的膠囊與第一次使用的說明卡片）仍用固定字級；需改用 `SystemParametersForDpi` 的訊息字型並乘上文字倍率。（S）
  - `FP-11B-2` 小工具卡片內的強調色：卡片調色盤的 `accent`（儀表、播放鍵）仍為主題固定藍並由色調系統著色；評估「跟隨系統強調色」是否擴及卡片（需處理 WIT `accent-rgba` 與第三方小工具一致性）。（M）
  - `FP-11B-3` 管理中心視窗控制鈕不隨文字大小放大（macOS 的紅綠燈固定大小）：目前整體縮放會一起放大。（S）
  - `FP-11B-4` macOS 式強調色色點：「多色」（各元件保留自己的色）、DeskKit 藍與一排預設色點，取代兩段式分段控制。（M）
  - `FP-11B-5` 原生 `EDIT`（搜尋欄、列內輸入欄）的選取反白改用強調色（目前為系統 `COLOR_HIGHLIGHT`）。（S）
  - `FP-11B-6` 強調色改變時管理中心交叉淡化（目前下一格直接換色）。（S）
  - ~~`FP-11B-7`~~ 已在第 2 輪完成（`WM_DISPLAYCHANGE` 與同 DPI 換螢幕都會重新計算倍率）。
  - `FP-11B-8` 管理中心自己的文字大小訂閱：系統匣建立失敗時目前收不到 `TextScaleFactorChanged`，管理中心應自行訂閱作為後備。（S）
  - `FP-11B-9` 在 UI 標示 DWM 後備強調色為近似值（`UISettings` 不可用時的 `DwmGetColorizationColor` 會混入透明度）。（S）
  - `FP-11B-10` `--render-preview --accent #RRGGBB`：以任意強調色輸出整組預覽。（S）
  - `FP-11B-11` `--audit-layout` 新增「管理中心移到另一個螢幕」稽核列（逐螢幕對列出重新計算後的倍率與是否放得下）。（S）

## ROADMAP hardware checks

- [ ] 小工具庫搜尋欄聚焦外框（2 DIP、強調色 90%）與 macOS 搜尋欄並排比較：不比 macOS 重，黃色強調色時在白色卡片上仍清楚可辨。
- [ ] 設定 › 個人化 › 色彩 › 強調色改為橘色：管理中心開著時按鈕、開關、側邊欄選取即時變橘；拖移小工具疊到另一個上時落點框為橘色。
- [ ] 強調色選黃色：主要按鈕為黃底深色字，開關軌道為黃色、圓鈕為深色，在淺色卡片上仍清楚可辨；「顯示中」狀態點仍為綠色。
- [ ] 強調色維持 Windows 預設藍（`#0078D4`）：深色外觀改用淺一階（`AccentLight1`）；「跟隨系統」色點與按鈕填色一致。
- [ ] 文字大小 150% 時把管理中心從大螢幕拖到 1366×768 小螢幕：倍率自動降到放得下，視窗不超出工作區；拖回後恢復 150%。
- [ ] 管理中心切到「DeskKit 藍」：上述元件回到藍色，重新開啟後仍保留。
- [ ] 設定 › 協助工具 › 視覺效果 › 動畫效果關閉（不重啟 DeskKit）：切頁沒有滑入、開關沒有滑動、拖移放開卡片直接到位、堆疊換成員只淡入淡出；再打開後恢復。
- [ ] 設定 › 協助工具 › 文字大小 150%：管理中心（開著與重新開啟）整體放大且沒有文字裁切或重疊；1366×768 螢幕上視窗完整在工作區內。
- [ ] 文字大小變更時管理中心最大化中：維持最大化、內容依新倍率重排；還原後視窗為原本的 DIP 大小 × 新倍率，關閉再開大小不變。

## Known weaknesses

- 本機（遠端桌面，單一螢幕 `WinDisc`）的工作區換算後只有約 532×580～640×432 DIP（依遠端連線視窗而定；第 1 輪最終檢查時為 616×408），連 100% 文字都放不下 740×480 的最小版面，因此 `--audit-layout` 的管理中心列在 100% 與 150% 都回報 `FAIL：小於最小版面`（既有的螢幕限制，不是文字大小造成；150% 時倍率正確地維持 1.00×）。第 2 輪檢查時遠端視窗較大，100% 與 150% 都回報 OK（150% 時倍率 1.50×、可視版面 820×567 DIP）。單元測試涵蓋 1920×1040、1366×728 與 2560×1400@150% 三種工作區。

- 本分支已 rebase 到 `bd4ef10`（v0.5.0，含 Wave 9）；衝突只在 `deskkit-render/src/lib.rs` 的匯出清單與 `TrayCommand::SystemSettingsChanged`（兩邊都保留：先重讀系統偏好，再 `stack_toast.toast.refresh_system_colors()`）。
- 給協調者：共用的 `CARGO_TARGET_DIR` 在多個 worktree 間會互相覆寫同名工作區 crate 的產物（工作區成員的 metadata hash 不含絕對路徑，dep-info 又是相對路徑），曾讓本分支編譯到別的分支的 `deskkit-common`。本波次以 `RUSTFLAGS="--cfg deskkit_wave11b"` 讓產物雜湊不同，並在同一個指令中建置後立即執行 exe 檢查。

- 文字大小採整體縮放（連圖示、間距與視窗控制鈕一起放大），不是只放大文字；好處是版面永遠不會擠壞，代價是小螢幕上放大幅度受限（例如 1366×768 只到約 147%）。
- `TextScaleFactorChanged` 事件只在系統匣成功建立後訂閱；系統匣建立失敗（例如開機時 Explorer 未就緒）期間，文字大小的變更要等管理中心重新開啟才生效（強調色與動畫仍由 `WM_SETTINGCHANGE` 涵蓋）。
- 強調色守門以卡片底色為材質計算；側邊欄（深色模式略亮）上的選取膠囊以白／深色字對填色守門，未另外對側邊欄底色檢查 3:1（膠囊有文字，不屬於純元件）；髮絲外框的判斷也以卡片底色計算。
- 強調色分段的色點以兩個 en space 在標籤前留位置，色點位置依標籤實際寬度置中計算；字型替換造成 en space 寬度不同時色點與文字的間距會略有差異。
- 疊放外框的對比度保證以「均勻」桌布計算；在高對比紋理（細格紋、文字）的桌布上，局部仍可能有某一段髮絲線與桌布接近。
- 焦點環的守門以卡片底色計算；畫在側邊欄或視窗底色上的焦點環（深色側邊欄略亮）沒有另外檢查。
- 未實機驗證 Windows 改文字大小時是否也廣播 `WM_SETTINGCHANGE`；目前同時依賴 `UISettings` 事件，兩者都到時只會重讀一次（無變化不重排）。
