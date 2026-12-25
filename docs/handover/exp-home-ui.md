# 家庭小工具（卡片端）交接

## 目標、分支
- 目標：卡片上看得到家裡的燈、插座與電器，點一下開關、拖滑桿調整、執行場景。三種樣式，七種尺寸。
- 分支：`exp/home-ui`（從 `phase1-scaffold` 的 5423f6d 分出）。最後一個 commit：見檔案最下面。
- 裝置的連線、金鑰與管理中心頁面在另一個分支 `exp/home`，兩邊的約定寫在 `CONTRACT.md`。

## 已寫完的程式
- `widgets/widget-home/src/json.rs`：寬容但有上限的 JSON 讀取。
- `model.rs`：裝置、控制項、場景，以及「按了但還沒確認」的變更。
- `lib.rs`：設定、動作（只在使用者點擊時送出 `deskkit-action://home/…`）。
- `view.rs`、`overview.rs`、`single.rs`、`scenes.rs`：共用元件與三種樣式的版面。
- `tests.rs`：解析、動作、等待、分頁、按鍵位置固定。
- `crates/deskkit-render/src/icons_home.rs`：18 個自己畫的線條圖示。
- `crates/deskkit-render`：底板樣式 `panel:cover`（圓角 14 的磚底）、三張選項圖片。
- `crates/deskkit-app/src/home_samples.rs`：示意的房子與稽核用的狀態。

## 檢查
- 見最下面「檢查結果」；沒有列在那裡的都還沒跑。

## 還沒寫的部分與已知問題
- 卡片沒有計時器：宿主一定要在每個動作之後回一次最新狀態（逾時由宿主負責），否則會一直停在「切換中…」。
- 「裝置」下拉選單要由宿主提供 `home.devices` 清單；在那之前只有「自動」。
- 1×2、2×1 的總覽與場景固定顯示第一台／第一個；用管理中心的「不顯示」調整。
- 變更紀錄（CHANGELOG）等功能確定要發佈時再寫。

## 需要使用者決定或實測
- 真實裝置的開關、滑桿、場景與斷線；桌面上滑桿拖曳的手感。
- 裝置磚點一下就切換，沒有再確認：電暖器、插座是否要多一步。

## 接手的人下一步
1. `cargo test -p widget-home`
2. `cargo clippy -p widget-home -p deskkit-render -p deskkit-app --all-targets -- -D warnings`
3. `cargo test -p deskkit-common -p deskkit-render -p deskkit-app`
4. `scripts/build-widgets-aot.ps1`，再執行 `deskkit-app --audit-layout <資料夾> --audit-strict`
5. 把 `exp/home-ui` 併進 `exp/home`，用一台真的裝置走一遍開、關、調整、斷線。

## 檢查結果
- 最後一個 commit：1787aef（wip）。
- d6bed3a：小工具、主程式與繪圖可以編譯；「裝置總覽」七種尺寸已出圖。24 台裝置的狀態當時超過沙盒運算上限，出圖中斷。
- 1787aef 改寫了讀取方式、開著的磚改成點亮、版面用滿：還沒編譯、測試、稽核或出圖。
- 出圖用的 glass_preview.rs 修改只留在工作目錄，不要提交。
