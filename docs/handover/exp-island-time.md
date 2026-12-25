# 時間、日期與天空的新風格：交接

> 合併後的現況與檢查結果見 [exp-island-media.md](exp-island-media.md)；以下是合併前的紀錄。

- **目標**：在現有小工具裡加入新風格，用圖片選擇；原有預設與已儲存的設定不變。
- **分支**：`exp/island-time`（由 `5423f6d` 分出），最後一個 commit `0d8f1a5`，共 5 個，標題都是 `wip:`。
- **狀態**：預定的程式都寫完了，但最後一版還沒編譯。

## 已寫完的程式
- 時鐘：刻度數字、方形錶面、簡約指針（新加外框）、大數字、各地錶面（`widgets/widget-time/src/modes/clock/`）
- 直排農曆（`modes/calendar/vertical.rs`）、一年點陣（`modes/progress/dots.rs`）
- 月相、日出日落（`widgets/widget-weather/src/sky.rs`），本機推算，不多連網
- 日月推算（`crates/deskkit-common/src/sky.rs`）
- 繪圖（`crates/deskkit-render/src/`）：`scene_art.rs` 解析、`painter/scene_paint.rs` 畫錶面與曲線、`moon_bake.rs` 與 `painter/moon_paint.rs` 依月相替照片打光並快取
- 月面照片 `assets/moon.jpg`（106 KB），NASA CGI Moon Kit，公有領域；來源、標示與條款在 `docs/THIRD_PARTY_ASSETS.md`，發佈壓縮檔也會附上
- 「顯示秒針」預設開啟，只用於方形錶面、簡約指針、各地錶面；每秒只重畫指針附近

## 檢查
以下是**稍早的版本**，之後又改過程式，都要重跑：
- `deskkit-common`：全部通過，含與美國海軍天文台 248 個月相時刻的比對
- `deskkit-render`：509 通過、1 失敗（點陣畫出範圍）；`widget-time`：97 通過、1 失敗（測試輔助函式）；`widget-weather`：39 通過、1 失敗（選項清單）。三項都已修改，還沒重跑
- 九種風格的離屏圖看過；外框、新月面、暖色太陽是之後才改的，只看過月面的獨立試作圖

還沒跑：最後一版的編譯與測試、clippy、整個工作區的格式檢查、嚴格版面稽核、100 % 縮放的小錶面、耗時量測。編譯與測試已排入佇列。

## 已知問題與待決定
- 更新按鈕的測試可能要配合日出日落風格調整
- 簡約指針加外框後與「只有指針」較接近，差別在十二個圓點；看過圖再判斷是否要區隔
- 六個城市都有秒針時，重畫範圍是一個大矩形，可能等於整張卡片；耗電要量
- 待決定：原有時鐘仍寫「01:48 PM」，新風格寫「下午 1:48」，要不要統一
- 與要求不同：「刻度數字」用一圈 60 格刻度，避免和圓形時鐘重複；1×2 的一年點陣是 53 週、2×1 是 12 個月；「刻度數字」沒有指針，沿用「顯示秒數」
- 需要實機測試：秒針在被蓋住、暫停、省電模式時是否停止

## 下一步
在這個分支的工作目錄執行：
```
cargo build -p deskkit-app -p deskkit-cli -j 2
cargo build -p widget-time -p widget-weather --target wasm32-wasip2 --profile release-wasm --features wasm-component -j 2
cargo test -p deskkit-common -p deskkit-render -p widget-time -p widget-weather -j 2 --no-fail-fast
cargo clippy -p deskkit-common -p deskkit-render -p widget-time -p widget-weather -p deskkit-app --all-targets -j 2 -- -D warnings
cargo fmt --all -- --check
```
1. 修正錯誤後，用 `wgt pack-pkg` 打包兩個小工具。
2. `deskkit-app --render-glass <資料夾> <照片> --bench-scenario faces --packages-dir <套件> --trust-store <清單>` 產生圖片；先看簡約指針的外框，再看月相。
3. `deskkit-app --audit-layout --audit-strict`（同樣加上套件與清單）要 0 跑版、0 偏緊。
4. `deskkit-app --bench-thumbnails --bench-scenario card-faces` 量一個與六個錶面、秒針開與關的耗時。
5. 全部通過後，才用不帶 `wip:` 的 commit 記錄結果。
