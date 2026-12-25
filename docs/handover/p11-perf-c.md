# 性能 C 組：記憶體與採集

- 目標：少用記憶體、少做重複工作，畫面一個像素都不變。
- 分支：`p11-perf-c`（從 `5423f6d` 開出）；最後一個提交：`563ecea`。

## 已寫完的程式（每項一個提交）

| 項目 | 主要檔案 | 作用 |
|---|---|---|
| 字型 | `deskkit-render/src/font_bytes.rs`、`typography.rs` | 本機硬碟上的字型直接對映，不複製；網路、隨身碟照舊 |
| WASM 堆疊 | `widgets/stack_size.rs`、13 個 `widgets/*/Cargo.toml` | 1 MiB 改 256 KiB |
| 相簿 | `deskkit-render/src/photo.rs`、`painter/photo_paint.rs`、`album_host/player.rs` | 照片放上 GPU 後放掉像素；裝置遺失時重新解碼 |
| 放不下的卡片 | `deskkit-app/src/unplaced.rs`、`main.rs` | 桌面有變才重試，另外每 60 秒一次；名單變了才寫日誌 |
| 曲名 | `deskkit-telemetry/src/media_names.rs`、`media_smtc.rs` | 有通知、換內容或滿 30 秒才重讀 |
| 網路 | `deskkit-telemetry/src/network_rows.rs`、`collectors.rs` | 每拍只讀使用中的網卡 |

## 沒有做

- 機器碼改為對映檔案（記憶體報告第 3 項）：檔案開著時 Windows 不准改名它所在的資料夾，安裝新版、
  重新打包都會失敗，會改變行為，所以不做。

## 檢查

- 已通過：`cargo fmt`。
- 還沒跑：編譯、clippy、測試、wasm、像素比對、記憶體與啟動時間的前後量測。編譯與測試改由 A、B、C 合併後的分支一起檢查。

## 已知問題、要注意的事

- 新的小工具套件要在 `Cargo.toml` 加一行 `build = "../stack_size.rs"`，忘了也能用，只是多占記憶體。
- 堆疊大小會改變每個官方套件的雜湊，要跟著一次正式建置。
- GPU 裝置重建（少見，例如更新顯示驅動程式）後，照片要重新解碼，那一瞬間會先看到底色。
- 與 `p12-media-seek` 合併時 `media_smtc.rs` 會衝突：保留那邊的時間軸，把開頭讀曲名的那段換成
  `names.get(signs, told, …)`，長度與位置取自它的 `read_timeline`。
- 真正拔網路線、開關 VPN、播放音樂、更新顯示驅動程式都沒有實機試過。

## 下一步

1. 看共用檢查的結果，修正本組檔案的錯誤，去掉提交標題的 `wip:`。
2. 建置三組套件（1 MiB、256 KiB、64 KiB 堆疊），再量測，都不開視窗：

```
bash r2/perf-c/c.sh bash r2/perf-c/packs.sh
bash r2/perf-c/measure.sh <deskkit-app 測試檔> <deskkit-telemetry 測試檔> <deskkit-app.exe>
bash r2/perf-c/pixels.sh <舊版 exe> <新版 exe>
```

3. 64 KiB 那組必須全部通過，256 KiB 才算留有 4 倍餘裕；沒通過就把 `widgets/stack_size.rs` 調大。
4. 冷啟動的總時間要在桌面上實測（離屏量不到）；啟動時每張卡片重複讀檔與雜湊（記憶體報告第 6 項）不在本組範圍。
