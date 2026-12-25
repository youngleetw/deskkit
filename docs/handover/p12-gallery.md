# 小工具庫：列出每種樣式、可收合目錄

## 目標、分支、提交
- 目標：小工具庫把每種內容的每個樣式都列出來，左邊是可收合目錄，右邊每種內容一列、點開看樣式，加入的就是看到的那一種。
- 分支：`p12-gallery`（從 0.11.0 測試版的提交 5423f6d 開始）；最後一個提交請看 `git log -1 p12-gallery`。

## 已寫完的程式
- `crates/deskkit-common/src/widget_look.rs`：一種「樣子」＝模式＋樣式；從資訊清單找出樣式，新的小工具不必另外登記。
- `crates/deskkit-common/src/lib.rs`：設定選項多了 `description`（一句說明）與 `same_at`（這些尺寸和前面的樣式相同），含檢查。
- `crates/deskkit-render/src/manager_center/gallery.rs`：目錄、版面、搜尋、縮圖快取與記憶體上限（48 MiB）。
- `…/gallery_paint.rs`、`gallery_runtime.rs`：畫面、展開收合、點擊、加入；收合的列只要三張小縮圖，不做即時更新。
- `…/a11y.rs`、`keyboard.rs`、`retained.rs`、`shelf_drag.rs`、`card_tilt.rs`、`manager_center.rs`：朗讀、鍵盤、局部重畫、拖移、側邊欄。
- `crates/deskkit-app/src/instances.rs`、`gallery_drop.rs`：加入與拖移帶著樣式；沿用保留的小工具時只換樣式，其他設定不動。
- `crates/deskkit-app/src/live_thumbs.rs`、`thumbnails.rs`、`main.rs`：每種樣式的縮圖、預覽圖（`--preview-only 名稱片段`）、`same_at` 稽核。
- `crates/deskkit-app/src/manager_bench.rs`：情境名稱加 `-open` 量「全部展開」，並印出備好時間與記憶體。
- `widgets/*/manifest.toml`：每種內容的一句說明。`docs/SDK_GUIDE.md`、`CHANGELOG.md` 已更新。

- `crates/deskkit-app/src/thumb_prepare.rs`：背景執行緒，備好套件程式碼、清楚的桌布與相簿示意圖片；管理中心關閉後自行結束。
- `crates/deskkit-runtime/src/component_host.rs`：`PreviewLoader`（可移到背景的載入器）。每次載入沙盒仍以目前的信任集合比對雜湊；
  同一次預覽期間已驗證、留在記憶體裡的程式碼不再重新讀檔。

## 已通過的檢查
- fmt、clippy（render、app、runtime），runtime、render 與完整的 app 測試。
- 官方套件的嚴格版面稽核（2821 個版面，0 個問題；之後加入的高對比字色檢查還沒有整批跑過）。
- 前後交錯的效能量測，數字在 `docs/PERF_BASELINE.md`「第三輪：小工具庫改列出每一種樣式」。

## 還沒跑的檢查
- 真實視窗上的捲動、拖移與加入。

## 要注意的事
- 官方小工具的 `same_at` 已填；新增樣式後跑 `--audit-layout`，它會列出該補的項目。每個尺寸都標成相同的樣式會被資訊清單拒絕。
- 時鐘「大字」在 `2×2` 不列出，是看圖決定的（與另一種樣式太接近）。
- 不再有「打開一種內容比較各尺寸」的頁面：改由上方尺寸與左邊目錄取代。
- 搜尋只找目前尺寸看得到的樣式。
- 縮圖不存到磁碟（內容可能是個人資料）；離開後再開要重畫。
- 繪圖裝置是單執行緒的，預覽的排版與繪製只能留在介面執行緒；單一步驟最久約 20–30 ms（第一次畫某種文字時）。
