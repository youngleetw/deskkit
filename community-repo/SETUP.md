# 維護者：第一次設定

照順序做。每一步沒做完時，流程會停在那裡並說明缺什麼，不會用預設值繼續。

## 1. 建立倉庫

1. 建立公開的倉庫（例如 `<組織>/deskkit-widgets`），把這個資料夾的內容當成第一個提交，
   但**先不要放 `widgets/` 與 `owners.json` 裡的兩個例子**（把 `owners.json` 的 `widgets` 改成 `{}`）。
   每個上架的小工具都要有一個審查過的 PR，例子也一樣。
2. `owners.json` 的 `maintainers` 填上維護者的 GitHub 帳號。
3. `.github/CODEOWNERS` 換成真正的團隊或帳號。

## 2. 倉庫設定

- **Settings → Rules**：`main` 必須經由 PR、至少一位核准、需要 Code Owners 核准、必須通過「範圍」與「倉庫工具的測試」、
  不可強制推送。「小工具」在只改文件的 PR 會略過，GitHub 把略過視為通過，所以也可以列為必須。
- 另一條規則保護 `index` 分支：不可強制推送、不可刪除。它必須讓 `github-actions` 可以推送。
- 標籤規則：`io.github.*` 的標籤不可更新或刪除。倉庫若有「Immutable releases」就打開。
- **Settings → Actions → General**：預設權限選「Read repository contents」；
  外部貢獻者的工作流程選「Require approval for all external contributors」。
- **Settings → Environments**：建立 `store-signing`，加上必要審查者，只允許 `main` 分支使用，關掉「Allow administrators to bypass」。
- Security 分頁打開私下回報（Private vulnerability reporting）。

## 3. 簽章金鑰

在自己的電腦、不在 CI 上產生兩把：使用中的與備用的。

```bash
umask 077
openssl genpkey -algorithm ed25519 -out store-active.pem
openssl genpkey -algorithm ed25519 -out store-backup.pem
# 公鑰的 64 個十六進位字元
openssl pkey -in store-active.pem -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
```

1. 使用中私鑰的整個內容貼進 `store-signing` 環境的密鑰 `STORE_SIGNING_KEY`（不是倉庫層級的密鑰）。
2. 使用中公鑰的 64 個字元寫進 `keys/index.pub`。
3. 兩把公鑰都內建到 DeskKit（發一個新版本）。
4. 兩把私鑰各自離線保存，之後從電腦刪除。不要寄信、不要放雲端硬碟、不要提交。

更換金鑰：先發一版內建新公鑰的 DeskKit，等使用者更新，再換掉環境裡的私鑰與 `keys/index.pub`。
換了之後上一份索引的簽章會驗不過：用新私鑰重簽 `index` 分支上原來的 `index.json`（內容不變），
以一個一般的提交推上去，再繼續發布。

## 4. 釘住工具版本

1. DeskKit 倉庫打好 SDK 標籤後，把它的提交雜湊填進 `allowed-crates.toml` 的 `[sdk] rev`：

   ```bash
   git ls-remote https://github.com/youngleetw/deskkit "refs/tags/sdk-0.6.0^{}" "refs/tags/sdk-0.6.0"
   ```

   有 `^{}` 的那一行是提交；只有一行時就是它。
2. 有 `wgt check` 的 DeskKit 正式版發行後，把版本與 zip 的 SHA-256 填進 `toolchain.toml` 的 `[deskkit]`。
3. 為 `widgets/` 的兩個例子各執行一次 `wgt build`，產生 `Cargo.lock`。

升級 DeskKit、SDK 或 Rust 時也是改這兩個檔案，並同步兩個工作流程的 `RUSTUP_TOOLCHAIN`（測試會核對）。

## 5. 第一次發布

1. 例子的 ID 要改成 `io.github.<實際擁有它的帳號>.…`（`manifest.toml`、`src/lib.rs`、資料夾、`owners.json`），
   然後一個一個開 PR 送進來，走一次完整的審查。
2. 合併後，「發布」會因為還沒有索引而停在第一步，這是預期的。到 Actions 手動執行「發布」並勾選「第一次發布」。
3. 看過摘要後核准簽章。完成後 `https://raw.githubusercontent.com/<擁有者>/<倉庫>/index/v1/index.json` 就有內容。

之後每次合併都會自動執行，只有簽章需要核准。

## 出錯時

- **上傳到一半失敗**：直接重跑失敗的工作。已上傳且內容相同的會略過。
- **整個流程重跑，而 Release 已存在且內容不同**：先確認那個版本不在已發布的索引裡，再手動刪除那個 Release 與標籤後重跑。
  已經在索引裡的檔案絕對不要換掉，請作者改版本號。
- **找不到上一份索引**：不要勾選「第一次發布」來繞過。編號會從 1 重來，使用者的 DeskKit 會拒絕它。
