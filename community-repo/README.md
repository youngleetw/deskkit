# DeskKit 社群小工具

這裡收錄使用者自己做的 [DeskKit](https://github.com/youngleetw/deskkit) 桌面小工具。每一個都有公開的原始碼、
經過人工審查，並由這個倉庫從原始碼建置。它們不是 DeskKit 官方製作的。

## 安裝

在 DeskKit 的管理中心打開「小工具庫」→「更多小工具」→「社群」。安裝前會列出它需要的每一項權限。
不必從這裡下載檔案。

## 自己做一個

1. 建立專案：`wgt new my-widget io.github.<你的帳號>.my-widget "我的小工具" --template value`
   （範本有 `value` 數值、`list` 清單、`clock` 時間）。
2. 照 [開發指南](https://github.com/youngleetw/deskkit/blob/main/docs/WIDGET_DEVELOPMENT.md) 與
   [SDK 說明](https://github.com/youngleetw/deskkit/blob/main/docs/SDK_GUIDE.md) 寫程式。
3. 照 [CONTRIBUTING.md](CONTRIBUTING.md) 送出。

`widgets/` 裡的「喝水紀錄」與「年度進度」是可以直接參考的完整例子。

## 審查看什麼

維護者照 [REVIEW.md](REVIEW.md) 看原始碼與每一張預覽圖，新上架與每次更新都要審。審查由志願者進行，沒有保證的時間。

## 沙盒保護什麼、不保護什麼

小工具在沙盒裡執行：讀不到你的檔案、不能連網、不能開啟其他程式，只拿得到你安裝時同意的資料。

沙盒管不了畫面上寫什麼，也管不了你同意過的權限怎麼用；審查可能有疏漏。**通過審查不代表保證安全。**
覺得不對勁就移除它，並回報給我們。

## 回報問題

- 小工具內容有問題：[開一個 issue](../../issues/new?template=report-widget.md)。
- 安全漏洞：見 [SECURITY.md](SECURITY.md)。

## 授權

倉庫的工具與文件採用 [Apache-2.0](LICENSE)。每個小工具各有自己的授權，見它資料夾裡的 `LICENSE`。
