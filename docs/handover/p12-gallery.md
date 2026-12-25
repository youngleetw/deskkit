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

## 已通過的檢查
（還沒有；見下方）

## 還沒跑的檢查
- 編譯、fmt、clippy、三個 crate 的測試、版面稽核、管理中心全部預覽頁、`manager-pixels` 比較、前後效能量測。

## 還沒寫的部分與已知問題
- 官方小工具的 `same_at` 還沒填：要先跑 `--audit-layout`，它會列出「與某樣式相同，沒有寫 same_at」的項目，照著填。
- `docs/PERF_BASELINE.md` 還沒有這次的數字。
- 不再有「打開一種內容比較各尺寸」的頁面：改由上方尺寸與左邊目錄取代，請使用者確認。
- 縮圖沒有存到磁碟（原本就因隱私不存）；離開後再開要重畫。

## 下一步
1. `cargo check -p deskkit-app`，再 `cargo test -p deskkit-common -p deskkit-render -p deskkit-app`、`cargo fmt --check`、
   `cargo clippy -p deskkit-common -p deskkit-render -p deskkit-app --all-targets -- -D warnings`。
2. 預覽圖：`deskkit-app --render-preview <資料夾> --preview-only all_1200,time_1200,clock_1200,search_ring --packages-dir <套件> --trust-store <信任檔>`。
3. `deskkit-app --audit-layout --audit-strict …`，補上 `same_at` 後再跑一次。
4. 量測：`--bench-thumbnails --bench-scenario manager-scroll,manager-scroll-open,manager-idle,manager-idle-open --seconds 6`，與基準版比較。
