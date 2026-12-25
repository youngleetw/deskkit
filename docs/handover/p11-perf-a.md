# 交接：效能第一組「看不到時休息」

- 目標：沒有人看得到卡片時少做事，看得到時的體驗完全不變。
- 分支：`p11-perf-a`（從 `5423f6d` 開始），最後一個 commit：`e4f9cf0`
- 程式已全部寫完，前四個 commit 各對應一項，可以個別拿掉（由後往前拿最不會衝突），第五個是檢視後補的修正。標題都是 `wip:`，因為檢查還沒做完。

## 已寫完的程式
1. **省電模式**（修正真正的錯誤）：`deskkit-desktop/src/power_notice.rs` 向 Windows 登記通知；`deskkit-app/src/host_lifecycle.rs` 套用。不再需要電量卡片，移除卡片後也不會卡在每 3 秒。
2. **螢幕關閉、遠端桌面中斷、螢幕保護程式也暫停**：`host_lifecycle.rs` 的 `Away`；`presence.rs` 每 60 秒確認一次使用者是否回來（只在螢幕關閉或中斷時）；`occlusion.rs` 判斷螢幕保護程式。
3. **被其他視窗整張擋住的卡片不播動畫**：`deskkit-desktop/src/window_cover.rs`（純函式判斷與唯讀查詢）、`deskkit-app/src/window_rest.rs`（何時確認）、`manager_cover.rs`（怎麼畫）。關閉方法：設定檔 `rest_behind_windows` 改成 `false`。
4. **更省**：喚醒只重建一次；全螢幕檢查平常每 5 秒；連續看不到 5 分鐘後釋放繪圖快取（`CacheRelease`、`release_rebuildable`、`release_unused`）。

## 已通過的檢查
- `rustfmt`：改過的 crate 已整理。
- 其他都還沒有通過的紀錄。`deskkit-desktop` 的 clippy 跑過一次，找到 4 個問題，已修改但還沒重跑。

## 還沒跑的檢查
- `deskkit-app`、`deskkit-render` 從未編譯過，可能有編譯錯誤。
- 全部測試（包括新寫的）、clippy、WASM 檢查。
- 耗電與喚醒次數的量測；所有數字目前都只是計算值。
- 真實桌面：`docs/ROADMAP_AND_PROGRESS.md` 4.11a 的清單，全部未勾選。

## 已知限制
- 用未公開方法做成半透明的視窗無法辨認，會被當成不透明；所以卡片在視窗後面有新資料時仍會重畫，只省掉動畫。
- Windows Terminal 與部分新式 App 自己合成畫面，無法確定不透明，在它們後面不會省。
- 用 Win+↓ 還原視窗沒有通知，動畫最多晚約 1 秒恢復；顯示的內容是最新的。
- 管理中心開著時不釋放繪圖快取。

## 需要使用者決定或實測
- 第 3 項要用眼睛確認（清單第 6～13 條）。
- 是否要把 Windows Terminal 這類視窗也當成擋得住（比較省，但半透明時卡片會少了動畫）。

## 下一步
```
git switch p11-perf-a
cargo clippy -p deskkit-desktop -p deskkit-telemetry -p deskkit-render -p deskkit-app --all-targets -- -D warnings
cargo test -p deskkit-desktop -p deskkit-telemetry -p deskkit-render -p deskkit-app
deskkit-app --bench-thumbnails --bench-scenario manager-still,manager-still-behind,manager-still-covered,manager-still-alone --seconds 60
```
通過後把四個標題的 `wip:` 與「尚未檢查」段落拿掉，再請使用者照清單實測。
