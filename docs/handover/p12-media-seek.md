# 交接：正在播放的時間前進與拖曳進度條

目標：「正在播放」的時間每秒前進；進度條可以拖曳改變播放位置。
分支：`p12-media-seek`（從 5423f6d 開始）。三個 commit：時間前進、拖曳、滑桿少重畫。最後一個見 `git log -1 p12-media-seek`。

## 已寫完的程式
- `crates/deskkit-common/src/media_timeline.rs`：時間軸格式、推算目前秒數、`media/seek?<毫秒>` 的嚴格解析
- `crates/deskkit-telemetry/src/media_clock.rs`：處理播放器不可靠的時間戳記、換歌、暫停、速度、系統時間變更、拒絕跳轉
- `media_smtc.rs`、`media_watch.rs`：讀取與監聽時間軸、送出跳轉、稍後再讀一次
- `crates/deskkit-runtime/src/component_host.rs`：以設定鍵 `media_timeline_state` 交給有宣告的小工具（WIT 不變）
- `crates/deskkit-app/src/card_drag.rs`、`main.rs`：卡片內拖曳區域，放開才生效（`drag_end`）
- `crates/deskkit-desktop/src/window.rs`：拖曳中途失去滑鼠時通知中斷
- `crates/deskkit-render`：與進度條同高的矮滑桿
- `widgets/widget-media/src/modes/now_playing/playhead.rs`：每秒前進、拖曳、放開後等待確認

## 已通過的檢查（只涵蓋「時間前進」那個 commit）
- `cargo test -p deskkit-common --lib media_timeline`：3 項通過
- `cargo test -p widget-media`：50 項通過

## 還沒跑的檢查
- 拖曳的程式尚未編譯過，所有測試都還沒跑
- telemetry、runtime、desktop、render、app 的測試；clippy；wasm 編譯；版面嚴格稽核
- 圖片（2x2、4x2、2x4、4x4、6x4，深色與淺色）、每秒成本

## 已知限制
- 2x2 與 1x2 沒有進度條，所以不能拖曳；4x2「含音量」只寫時間
- 播放器不提供跳轉、直播沒有總長、或播放器拒絕時，只有一般進度條
- `min_host_version` 改為 0.11.0，新的媒體套件不能裝在舊版

## 需要使用者實測
- 播放一首歌看時間是否每秒前進；拖曳、點擊、拖到底、按暫停、換歌
- 拖曳進度條時卡片不應移動

## 下一步
1. 在該分支的工作資料夾執行 `cargo test -p deskkit-common -p deskkit-telemetry -p deskkit-runtime -p deskkit-desktop -p deskkit-render -p deskkit-app -p widget-media -j 2`
2. `cargo clippy --workspace --all-targets -j 2 -- -D warnings`、`cargo fmt --all -- --check`
3. `scripts/check-all.ps1` 內的 wasm 檢查；打包媒體小工具後 `deskkit-app --audit-layout --audit-strict`
4. `deskkit-app --render-preview <資料夾>` 出圖並逐張看
