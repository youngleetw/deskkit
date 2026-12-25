# 提交小工具

## 需要準備

- 有 `wgt` 與 `deskkit-app` 的 DeskKit（版本見 [toolchain.toml](toolchain.toml)）。
- Rust（版本見 [toolchain.toml](toolchain.toml)）與 `rustup target add wasm32-wasip2`。

## 第一次提交

1. Fork 這個倉庫，把專案放進 `widgets/io.github.<你的帳號>.<名稱>/`。資料夾名稱、`manifest.toml` 的 `id`
   要完全相同，帳號一律小寫。
2. 在 `owners.json` 的 `widgets` 加一行自己的小工具，其他內容不要動：

   ```json
   "io.github.<你的帳號>.<名稱>": { "owner": "<你的帳號>" }
   ```

3. 執行檢查，並看過每一張預覽圖：

   ```powershell
   wgt check widgets/io.github.<你的帳號>.<名稱> --store
   wgt preview widgets/io.github.<你的帳號>.<名稱>
   ```

   這和 PR 上跑的是同一個指令。每個沒過的項目都會寫出怎麼修。
4. 把 `Cargo.lock` 一起提交，開一個 PR，填好範本。一個 PR 只放一個小工具。

## 更新

改完後把 `manifest.toml` 的 `version` 調高，再開一個 PR。只有擁有者（或 `owners.json` 裡的 `editors`）送的 PR 會通過。
要加共同編輯者、轉讓或下架，請開 issue。

## 規則

| 項目 | 規則 |
| :-- | :-- |
| ID | `io.github.<帳號>.<名稱>`，必須是你自己的帳號 |
| 名稱 | 不能與官方或已上架的小工具相同（不看空白、大小寫與全半形），不能有「DeskKit」「官方」「Official」 |
| 版本 | 三個數字，例如 `1.2.0` |
| 權限 | 系統資料、自己的資料夾、剪貼簿、列出網域的連結、媒體與音量控制。目前不收連網、通知與其他宿主動作 |
| 原始碼 | `src/lib.rs` 宣告禁止 `unsafe`；沒有 `build.rs`、`include!`、`#[path]`、`env!`；不讀專案以外的檔案 |
| 相依套件 | `deskkit-sdk` 與 [allowed-crates.toml](allowed-crates.toml) 列出的套件 |
| 檔案 | `Cargo.toml`、`Cargo.lock`、`manifest.toml`、`README.md`、`LICENSE`、`src/`、`tests/`、`assets/`（PNG） |
| 大小 | 套件 2 MiB 以下；原始檔合計 1 MiB 以下 |
| 畫面 | 每個尺寸與樣式都放得下、字不會太小、空白狀態看得懂 |
| 授權 | 開源授權：建議 Apache-2.0 或 MIT；目前不收 GPL 類授權。圖示與文字不能用別人的商標 |

預覽圖裡小工具自己存的資料是空的。想示範不同的設定，可以在 `manifest.toml` 加 `[preview.all]` 或 `[preview.<樣式>]`。

## 之後會發生什麼

自動檢查通過後，由維護者審查。合併之後倉庫會重新建置、簽章並發布，你不必上傳任何檔案。
