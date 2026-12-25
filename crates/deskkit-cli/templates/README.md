# {{NAME}}

用一兩句話告訴使用者這個小工具做什麼。

## 設定

列出使用者可以改的設定。

## 用到的權限

列出 `manifest.toml` 宣告的每一項權限，以及為什麼需要；沒有就寫「不需要任何權限」。

## 開發

```powershell
wgt check .             # 建置、測試並檢查全部規則
wgt preview .           # 產生每個樣式與尺寸的圖片，並列在一頁總覽
wgt build . --install   # 裝到自己的 DeskKit 試用
```
