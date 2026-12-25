# 交接：文字位置修正與「少畫」（B 組）

## 一、文字位置修正（分支 `p12-offset`，由 5423f6d 分出，最後 commit 9ca7993）

目標：卡片更新時文字不再上下跳一個像素；並查「處理器／記憶體的數字消失一拍」是不是畫圖造成。

- 原因：系統每次給的繪圖位置不同，換算成 DIP 有誤差；文字基線落在兩個像素正中間時，會隨位置取到不同的像素。
- 寫法：`crates/deskkit-render/src/painter.rs` 的 `PLACE_NUDGE`（1/256 DIP）與 `painter/text_layer.rs`。
- 測試：`painter/bench_surface.rs`（不同位置、局部更新、動畫）；`painter/motion.rs`（動畫在每一格中斷後接續）。
- 已知結果（修正前的程式）：毛玻璃卡片在 125%、150%、175%、200% 每張都不同，最大差 156 到 192；100% 只有少數差到 15。
- **還沒跑**：修正後的編譯、測試、格式檢查、clippy。沒有在真正的桌面看過。
- 「數字消失一拍」：讀過局部重畫、動畫底圖與文字層的程式，沒有找到「清掉卻沒畫」。測試還沒跑完，**還不能下結論**。
- 另外修正：沒有陰影的字送到沒有目標的文字層而消失（玻璃 20 到 79、有桌布、數字動畫中）。沒有位圖的那一側改為直接畫。
- 新測試 `no_text_goes_missing_at_any_glass_strength` 涵蓋玻璃 0、9、13、19、20、47、79、80；**還沒跑**，玻璃 9 會不會出問題還不知道。
- 局部與整張重畫比較，找不到「框太窄、字被裁掉」這一類問題，要另外查。

## 二、少畫（分支 `p11-perf-b`，最後 commit bca2299；上面分支後來的修正只合併到 `integrate-perf`）

目標：畫面不變，減少每次更新的工作量。每一項一個 commit，可以單獨拿掉。

| 項目 | 主要檔案 | 狀態 |
|---|---|---|
| 核對與量測工具 | `deskkit-app/src/card_check.rs`、`card_bench.rs` | 可用 |
| 2 只重畫筆畫範圍 | `painter/reach.rs`、`repaint.rs` | 合併前測試全過；像素核對只跑了一小部分 |
| 3 相簿換片 | `painter/album.rs` | 寫好，還沒編譯 |
| 4 數字動畫第一格 | `painter/motion.rs` | 寫好，還沒編譯 |
| 5 拖移毛玻璃卡片 | `painter/repaint.rs` | 寫好，還沒編譯 |
| 6 不另開圖層 | `painter.rs` | 寫好，還沒編譯 |
| 9 略過看不出差別的格 | `painter/repaint.rs` | 寫好，還沒編譯 |

- 第 2 項量測（除錯版、離屏、每項 24 次，前三次後兩次）：透明 6×4「數字 +10」由 143.8–146.8 降到 110.6–111.9 百萬週期；「數字 +1」由 21.7–22.0 降到 10.9–11.4。毛玻璃與拖移的部分沒有明顯改變。
- 第 2 項核對時發現透明卡片有少數像素差 2 階（例如鬧鐘 4×2、100%，80 個像素）；修改前的程式也有同類差別，還沒查完。
- 第 4 項的最後一格仍照原本方式補陰影，沒有省。
- 這台電腦沒有顯示卡，真正顯示卡上的耗用沒有量。

還沒做：完整像素核對、各項量測、差別放大圖、版面稽核、wasm 檢查、clippy。CHANGELOG 與 `ROADMAP_AND_PROGRESS.md` 的實機項目已寫。

需要決定或實測：
- 第 6 項的圓角邊緣像素可能略有不同，要看放大圖決定是否接受。
- 在「數字消失」查清楚之前，第 2 項以後的都不要合併。

## 三、性能 A、B、C 合併（分支 `integrate-perf`，最後 commit 3ba05b0）

- 依 B、A、`p12-offset`、C 的順序合併，還沒編譯。衝突多半是兩邊都留。
- 合併時才會出現的問題：C 讓照片只留在顯示卡上，A 在看不到五分鐘後清掉顯示卡的複本，相簿會變空白。已改為保留只剩那一份的照片，並加測試（還沒跑）。

## 下一步

```
git switch p12-offset
cargo test --no-fail-fast -p deskkit-render -j 2
git switch integrate-perf
cargo test --no-fail-fast -p deskkit-render -j 2
cargo build -p deskkit-app -j 2
deskkit-app --bench-thumbnails --bench-scenario card-check --seconds 1 --packages-dir <套件> --trust-store <信任清單> --bench-wallpaper <圖片>
```
核對要顯示「不同 0」。量測把情境換成 `card-cost`、`card-pose`、`card-photo`。
