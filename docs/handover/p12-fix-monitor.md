# 交接：系統監測的數字消失、開啟慢、走勢圖跳動

- 目標：找出並修正使用者試用 0.11.0 時回報的三個問題
- 分支：`p12-fix-monitor`（起點 `5423f6d`）；最後一個 commit：`b091f4c`

## 已寫完的程式（都還沒編譯）
- `96d8ca8` GPU 使用率空白
  - `crates/deskkit-telemetry/src/perf_collectors.rs`：沒有實體顯示卡回報時才看軟體顯示卡；連線、中斷時穩定切換；閒置的引擎列 0%
  - `widgets/widget-system-monitor/src/gap.rs`、`modes/gpu.rs`、`modes/overview.rs`：漏讀時保留上一次的值，滿 5 秒才清除
- `a2b89e0` 只有診斷，沒有修正任何問題
  - `crates/deskkit-app/src/card_replay.rs`：用真實讀數離屏重播九張卡片
  - `crates/deskkit-telemetry/examples/first_read.rs`：量每個頻道第一次讀取的時間

- `13d5ae0`＋`38d2fee`：走勢圖分格的修改與它的還原（說明不成立，兩個要一起合併）
- `cc27cd5`：已還原，同一個問題由 `p12-offset` 的 `fad2780` 修正
- `8a85e3c` 較早有數字：`hub.rs`、`worker.rs`、`live_thumbs.rs`、`main.rs`

## 已通過的檢查
- 只跑過 `cargo fmt`。
- 修改前量過一次真實讀數（90 秒、每秒一拍）：處理器與記憶體每一拍都有值；GPU 引擎與視訊記憶體一直是空的；第一拍花 1482 毫秒，之後 72–162 毫秒。

## 還沒跑的檢查
- 編譯、`deskkit-telemetry` 與 `widget-system-monitor`、`deskkit-render`、`deskkit-app` 的測試、clippy、wasm 檢查、嚴格版面稽核
- 重播（修改前的版本還在編譯，沒有結果）

## 已知問題
1. **處理器與記憶體數字消失一拍（最優先）：原因未證實，沒有修正。**
   - 已排除一個：小工具逾時後重建會清空內容，12 月 24 日的紀錄裡發生過多次；但使用者這次執行 0.11.0 期間的紀錄一次都沒有，所以不能解釋這次的現象。它本身仍是弱點（系統忙碌時逾時，重建後沒有補送最近的讀數）。
   - 還沒查明：文字是從內容裡消失，還是繪製時漏掉。
2. GPU 空白：原因已證實，是 0.11.0 新出現的，在遠端桌面與虛擬機器上持續發生。
3. 開啟慢：程式寫在 `8a85e3c`，修改後的時間還沒有量。第一拍 1482 毫秒是哪個頻道造成的還沒查，用 `first_read` 量。
4. 走勢圖跳動：GPU 漏讀造成的已寫在 `96d8ca8`；其餘沒有重現。懷疑磁碟與網路的合併走勢圖在尖峰進出時整條重新縮放（`widgets/widget-io-network/src/shared.rs`）。

## 需要使用者實測
- 遠端桌面下「系統監測」是否出現 GPU 使用率
- 數字消失時是哪一張卡片、哪種樣式、當時是否正在開啟管理中心

## 下一步
在分支的工作資料夾執行（`-j 2`，不使用增量編譯）：
```
cargo test -p widget-system-monitor -p deskkit-telemetry -p deskkit-render -p deskkit-app -j 2
cargo clippy -p widget-system-monitor -p deskkit-telemetry -p deskkit-app --all-targets -j 2 -- -D warnings
cargo run --release -p deskkit-telemetry --example first_read -- cpu mem gpu gpud proc memd net disk
cargo build --release -p deskkit-app -j 2
deskkit-app --bench-thumbnails --bench-scenario card-replay --seconds 600 --packages-dir <套件資料夾> --trust-store <信任紀錄>
```
重播輸出看 `BLANK`、`gone`（內容裡沒有數字）與 `PIXELS`（內容有、畫面漏掉）。
