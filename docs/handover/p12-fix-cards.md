# 交接：音量卡片的裝置消失、待辦的完成統計

## 目標與分支
- 目標：修正 0.11.0 測試版的兩個問題。
- 分支：`p12-fix-cards`（從 5423f6d 開出）。最後一個 commit 以 `git log -1 p12-fix-cards` 為準；交接當下是 5114f51。
- 兩個 commit：e88dbc4（輸出裝置）、5114f51（待辦統計）。標題有 `wip:`，表示檢查還沒跑完。

## 已寫完的程式
輸出裝置
- `crates/deskkit-app/src/main.rs`：裝置清單不寫進設定檔，已存著的也不採用；重新讀設定時一律用目前的清單。清單是空的卻讀得到音量時，趁既有的取樣再讀一次。
- `crates/deskkit-app/src/host_lifecycle.rs`：解除鎖定或從睡眠醒來時再讀一次。
- `crates/deskkit-telemetry/src/audio_mixer.rs`、`audio_mixer/output_sync.rs`：一時讀不到的裝置保留最後的樣子並有限次重試。
- `crates/deskkit-telemetry/src/collectors.rs`：讀不到音量時不留下舊音量。

待辦統計
- `widgets/widget-focus/src/modes/todo.rs`、`todo/edit.rs`：記住完成的項目是哪一天的，刪除時從那一天扣掉。
- 「清除已完成項目」只整理清單，紀錄保留。

## 原因
- 裝置：在管理中心改設定時，當時的清單一起存進設定檔；之後加減卡片、換堆疊成員或再改設定，舊清單就蓋掉目前的。
- 待辦：單筆刪除沒有更新紀錄，而且完成日期只記到當天。

## 已通過的檢查
- 只有「修正前會失敗」：待辦的新測試有 3 個失敗；裝置的設定檔測試失敗（目前的清單變成空的）。

## 還沒跑的檢查
- 修正後的編譯、四個套件的測試、clippy、wasm 檢查、兩個小工具的嚴格版面稽核。`cargo fmt` 已執行。

## 已知問題與限制
- 升級前完成、沒有記下日期的項目，刪除時統計不變（不猜是哪一天）。
- 雲端項目在帳號那邊消失時不扣統計。
- 沒有看過使用者的設定檔，因此還不能確定那台電腦上就是同一個原因。

## 需要使用者實測
- 遠端桌面連線、中斷再連回後，裝置清單自己更新。
- 在管理中心改設定、加減卡片、切換堆疊後，裝置仍在。
- 刪除今天與前幾天完成的待辦，下方數字跟著變。

## 下一步
在這個分支的工作目錄執行：
    cargo test -p widget-focus -p widget-media -p deskkit-telemetry -p deskkit-app -j 2
    cargo clippy -p widget-focus -p widget-media -p deskkit-telemetry -p deskkit-app --all-targets -j 2 -- -D warnings
    cargo check -p widget-focus -p widget-media --target wasm32-unknown-unknown -j 2
再重新打包兩個小工具，用 `deskkit-app --audit-layout <資料夾> --audit-strict --packages-dir <套件>` 稽核。
