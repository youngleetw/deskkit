# 交接：媒體、系統、網路的新風格

## 目標與分支
- 目標：在既有小工具加五種可用圖片選的風格，既有預設值與已存設定不變。
- 分支：`exp/island-media`；最後一個 commit：`e3be68e`（之後若有修正，以 `git log` 為準）。

## 已寫完的程式
- 四環 `chart_style=rings4`：`widgets/widget-system-monitor/src/modes/overview/four.rs`
- 唱片、歌詞、頻譜 `display_style=vinyl / lyrics / spectrum`：`widgets/widget-media/src/modes/now_playing/live.rs`、`lyrics.rs`
- 網路品質 `network_display_style=quality`：`widgets/widget-io-network/src/modes/network/quality.rs`
- 畫圖：`crates/deskkit-render/src/live_art.rs`、`painter/live_paint.rs`；記憶體圖片解碼在 `photo_decode.rs`
- 資料：`crates/deskkit-telemetry/src/media_live.rs`（位置、封面）、`spectrum.rs`（聲音分析）、`gateway_ping.rs`（路由器）
- 宿主：`crates/deskkit-app/src/media_host.rs`、`media_host/lyrics.rs`、`net_quality.rs`
- Manifest 新增 `permissions.telemetry_when`（設定符合才採集）與宿主權限 `media.lyrics`；沒有改 `wit/widget.wit`。

## 已通過的檢查
- 只有編譯：主程式（除錯版）與三個小工具的 WASM 都編得過。

## 還沒跑的檢查
- 所有單元測試、clippy、嚴格版面稽核（0 broken、0 tight）、局部重畫逐像素比較、耗電量測。
- 沒有在真正的桌面上開過；沒有實際讀取聲音、沒有實際測試網路、沒有用真正的播放器試過封面與歌詞。

## 已知限制與需要決定的事
1. 唱片每 0.25 秒轉一格、只重畫那一塊，不是合成器旋轉；要不要改成順滑轉動，需先在實機比較耗電。
2. 歌詞不上網找（會送出聆聽紀錄，也有著作權問題）；Big5 編碼的 `.lrc` 讀不懂，會當作找不到。
3. 網路品質只量到路由器，不量網際網路；要不要加對外目標由使用者決定。有些路由器不回應，卡片會寫「沒有回應」。
4. 沒有顯示卡讀數時四環只畫三個，不用電池或溫度代替。
5. 分支 `p12-media-seek` 會讓進度條可以拖曳；本分支都用共用的 `progress_bar()`、`timeline()`，合併後要重看 `4×4` 的高度。

## 下一步
在這個分支的工作目錄執行：
```
cargo test -p widget-media -p widget-io-network -p widget-system-monitor -j 2
cargo test -p deskkit-common -p deskkit-render -p deskkit-telemetry -p deskkit-app -j 2
cargo clippy -p deskkit-app -p deskkit-telemetry -p deskkit-render -p deskkit-common -p widget-media -p widget-io-network -p widget-system-monitor --all-targets -j 2 -- -D warnings
```
再打包三個小工具，用 `deskkit-app --audit-layout 目錄 --audit-strict --packages-dir … --trust-store …` 稽核。
看圖：在輸出目錄放 `cards.txt`，每行 `套件 | 設定=值; 設定=值 | 尺寸`（尺寸如 `Medium4x2`），執行 `deskkit-app --render-glass 目錄 桌布`。
全部通過並由使用者看過圖後，才把 `wip:` 的內容整理成正式 commit。
