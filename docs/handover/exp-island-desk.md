# 交接：桌面整理類小工具與風格

> 合併後的現況與檢查結果見 [exp-island-media.md](exp-island-media.md)；以下是合併前的紀錄。

## 目標、分支、最後一個 commit
- 目標：便條紙、啟動器「資料夾」、啟動器「海報」、快速控制，共四項。
- 分支：`exp/island-desk`（由 `5423f6d` 開出，未推送、未合併）。
- 最後一個 commit：`1fc6889`（主要內容在前一個 `32bc5c2`，四項在同一個 commit，因為共用的檔案很多；兩個都是 `wip:`）。

## 已寫完的程式
- 便條紙：`widgets/widget-sticky/`；紙的顏色在 `crates/deskkit-render/src/panel.rs`、`theme.rs`。
- 資料夾：`widgets/widget-launcher/src/folder.rs`；開啟紀錄在 `recent.rs`。
- 海報：`widgets/widget-launcher/src/posters.rs`；找圖片與解碼在 `crates/deskkit-app/src/launcher_posters.rs`；
  繪製在 `crates/deskkit-render/src/painter/poster_paint.rs`；按鈕格式在 `crates/deskkit-common/src/poster_tile.rs`。
- 快速控制：`widgets/widget-controls/`；宿主在 `crates/deskkit-app/src/controls_host.rs`；
  Windows 介面在 `crates/deskkit-desktop/src/quick_controls.rs`；新權限 `system.controls`。
- 註冊、管理中心示意資料、版面稽核樣本、說明文件與 CHANGELOG 都已加上。

## 已通過的檢查
- 較早的版本：`cargo build -p deskkit-app -p deskkit-cli` 與三個小工具的 WASM 編譯成功。
- 用那個版本輸出過四份離屏圖並看過；便條紙與小尺寸資料夾正常，其餘有問題，已改程式。
- `cargo fmt --all --check` 通過。

## 還沒跑的檢查
- 最後一輪修改還沒有編譯，也沒有新的圖。
- 單元測試、`clippy -D warnings`、嚴格版面稽核（要 0 破版、0 過緊）：全部沒跑過。
- 實機：沒有開過視窗，也沒有切換過 Wi-Fi、藍牙、HDR、亮度或音量。

## 還沒寫的部分與已知問題
- 便條紙的輸入框沿用現有的一行對話框，不能直接打多行。
- 外接螢幕的亮度不能在卡片上調；Windows 11 24H2 之前的 HDR 會改成開啟設定頁。
- 深色模式沒有公開的切換介面，按下是開啟設定頁。Wi-Fi 名稱需要位置權限，所以不顯示。
- `steam://` 與 `.url` 捷徑仍被啟動器擋下；Steam 封面只認得直接指向遊戲 `.exe` 的項目。
- 舊的四份圖是修改前的版本，不能當成現在的樣子。

## 需要使用者決定或實測
- 資料夾在 4×4、6×4 依類型自動分組是否合用；便條紙四種顏色的深淺。
- 快速控制的每個開關都要在真正的電腦上試一次（含沒有藍牙、沒有 HDR 的電腦）。

## 接手的人下一步
在分支的工作資料夾執行，都用 `-j 2`：
1. `cargo build -p deskkit-app -p deskkit-cli -j 2`
2. `cargo build -p widget-sticky -p widget-launcher -p widget-controls --target wasm32-wasip2 --profile release-wasm --features wasm-component -j 2`
3. `cargo clippy -p deskkit-common -p deskkit-sdk -p deskkit-render -p deskkit-desktop -p deskkit-app -p widget-sticky -p widget-launcher -p widget-controls --all-targets -j 2 -- -D warnings`
4. 把第 3 步的 `clippy` 換成 `test`，並拿掉 `--all-targets` 與 `-- -D warnings`。
5. 打包後以 `deskkit-app --audit-layout --audit-strict` 稽核，再用 `--render-glass` 輸出每個尺寸的圖
   （輸出資料夾放 `cards.txt` 可以只畫指定的卡片，格式寫在 `glass_preview.rs`）。
6. 都通過後另開 commit，更新 `CHANGELOG.md`；實測之前不要在確認表打勾。
