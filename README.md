<div align="center">

![DeskKit — Native Glass Widgets for Windows 11](./docs/images/hero-banner.png)

# DeskKit

**把 macOS 級的原生毛玻璃桌面小工具，帶到 Windows 11。**

極致輕量、零 WebView2、絕不干擾桌面圖示。內建 13 款小工具，開放自由擴充。

[![Release](https://img.shields.io/github/v/release/youngleetw/deskkit?style=flat-square&color=0A84FF&label=Release)](https://github.com/youngleetw/deskkit/releases/latest)
[![Platform](https://img.shields.io/badge/Windows%2011-22H2%2B%20x64-0078D4?style=flat-square&logo=windows11&logoColor=white)](#快速安裝)
[![Native](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Direct2D-orange?style=flat-square&logo=rust&logoColor=white)](#為什麼選擇-deskkit)
[![License](https://img.shields.io/badge/License-Apache%202.0-34C759?style=flat-square)](./LICENSE)

[立即安裝](#快速安裝) · [v0.8.0 新功能](#v080-新功能) · [畫面預覽](#產品畫面) · [內建小工具](#內建-10-款小工具) · [未來規劃](./docs/FUTURE_PLAN.md) · [小工具開發](./docs/WIDGET_DEVELOPMENT.md)

</div>

---

<div align="center">

![DeskKit 動態展示](./docs/images/deskkit-demo.gif)

<sub>桌面小工具 · 小工具庫 · 情境與通知 · 軟體更新 · 跟隨系統強調色（皆為 DeskKit 渲染器的實際輸出）</sub>

</div>

---

## 為什麼選擇 DeskKit？

<table>
  <tr>
    <td width="50%">
      <h3>✨ 原生毛玻璃與自由調色</h3>
      以 <strong>Direct2D / DirectComposition</strong> 繪製，圓角、排版與動畫一致細緻。跟隨深淺色、桌布著色、Windows 強調色，也能為每張卡片單獨調色。
    </td>
    <td width="50%">
      <h3>⚡ 零 WebView2，閒置幾乎不耗電</h3>
      純 <strong>Rust</strong> 原生繪製，只在資訊變動時重繪；鎖定、全螢幕與全部隱藏時自動暫停。
    </td>
  </tr>
  <tr>
    <td width="50%">
      <h3>🖥️ 不干擾桌面圖示</h3>
      每張卡片都是獨立視窗，圓角外的透明區直接穿透；放開即對齊網格，並自動避開桌面圖示與其他卡片。
    </td>
    <td width="50%">
      <h3>🧩 安全沙盒，官方與第三方同源</h3>
      每個小工具都在 <strong>WebAssembly 沙盒</strong>中執行，安裝前列出所需權限；官方小工具與第三方走同一條管線。
    </td>
  </tr>
</table>

---

## v0.8.0 新功能

| | |
| :-- | :-- |
| **管理中心重新設計** | 側邊欄簡化為「小工具」「外觀」「系統」三組；「情境」「堆疊」「通知」預設收合；色彩與字重對齊設計系統，高對比模式全部使用系統色彩。 |
| **AI 使用量：四家供應商、三帳號並列** | 新增 Gemini（Antigravity OAuth）與 OpenRouter（API 權杖、永不逾期）。`4×2`、`4×4` 與 `6×4` 尺寸同時顯示最多三個已登入帳號的 5 小時與每週額度；新增 `6×4` 尺寸。 |
| **待辦雲端同步** | Google 工作與 Microsoft To Do：雲端項目接在本機項目之後顯示，勾選、修改文字與到期日即樂觀更新並回寫帳號；提供立即更新與帳號管理。 |
| **快捷動作音量拖曳** | 預設輸出裝置的音量條按住即可拖曳調整，拖曳中顯示百分比。 |
| **時鐘表面升級** | 「指針」風格一律顯示外環（高對比加粗）；完整表面顯示 1–12 數字；純數字時間真正置中。 |
| **排版與右鍵修正** | 停用或解除安裝的小工具位置保存在獨立的「休眠位置」表，重新啟用、復原解除安裝或重新啟動後回到原位；左鍵按住或拖曳中按右鍵不再被吞掉，所有小工具一律顯示右鍵選單。 |
| **Codex 登入更穩定** | 授權等待上限 180 → 600 秒（與官方 Codex CLI 一致），並新增回呼診斷記錄。 |

> 0.8.0 的全部變更見 [CHANGELOG](./CHANGELOG.md)；已通過自動化測試與離屏預覽，多項修正已在實體硬體驗證，進度見 [ROADMAP](./docs/ROADMAP_AND_PROGRESS.md)。

---

## v0.6.0 新功能

| | |
| :-- | :-- |
| **軟體更新** | 在管理中心檢查、下載並安裝新版，不經同意不會重新啟動；校驗不符就不安裝，新版沒有正常開啟時自動還原舊版，版面與設定都保留。 |
| **`.dkwidget` 單檔套件** | 一個檔案分享小工具：雙擊或拖到管理中心，先看權限再安裝。 |
| **啟動器** | 把 App、資料夾、網址與郵件釘在桌面，顯示系統圖示，點一下開啟。 |
| **情境與版面匯出／匯入** | 把桌面存成「工作」「居家」，從系統匣或管理中心一鍵切換；`.deskkitlayout` 可帶到另一台電腦，不含密碼與帳號。 |
| **堆疊與復原** | 同尺寸小工具疊成堆疊，以滾輪切換；疊放、移出、解散後 60 秒內可從提示、右鍵或系統匣復原。 |
| **小工具通知** | 番茄鐘結束、倒數日當天以 Windows 通知提醒，點通知直接找到那張卡片；可逐一關閉。 |
| **跟隨 Windows** | 強調色、「減少動態」與「文字大小」即時套用；小工具顯示在每一個虛擬桌面。 |
| **更省電** | 閒置時每秒只醒一次，全部隱藏時不再以螢幕更新頻率空轉。 |

**閒置效率實測**（[`PERF_BASELINE.md`](./docs/PERF_BASELINE.md)；一台第 9 代 Intel 桌機、release 建置、3 個預設小工具、5 次 × 60 秒中位數，與 v0.5.0 在同一工作階段交錯量測）：

- 閒置：每分鐘喚醒 **61 次**（v0.5.0 為 121 次），CPU 週期約為 v0.5.0 的 **1/7**，私有記憶體約 **28 MiB**。
- 全部隱藏：每分鐘喚醒 **1 次**，CPU 週期約為 v0.5.0 的 **1/30**。每秒仍有約 11–13 次內容切換，**尚未達到** < 2 的目標。

> 0.6.0 的新功能都已通過自動化測試與離屏預覽，多數尚待在實體硬體上逐項驗證，進度見 [ROADMAP](./docs/ROADMAP_AND_PROGRESS.md)。

---

## 產品畫面

> 以下圖片是 0.9.0 以前的畫面；小工具合併之後的新畫面尚未補上。

### 桌面
卡片對齊網格、避開桌面圖示；左側第二列是新的啟動器。

![DeskKit 桌面小工具](./docs/images/desktop-widgets-showcase.png)

### 小工具庫
每一種顯示內容一張即時預覽，一頁就能瀏覽全部，也可以依類別篩選或搜尋；按「加入」放上桌面，或把卡片拖到桌面。點卡片可以並排比較各種尺寸。

![管理中心 — 小工具庫](./docs/images/manager-gallery-dark.png)

### 情境、通知與軟體更新

| 情境與通知 · 一鍵切換桌面、逐一選擇提醒 | 軟體更新 · 檢查、下載並安裝 |
| :---: | :---: |
| ![情境與通知](./docs/images/manager-scenes-dark.png) | ![軟體更新](./docs/images/manager-update-light.png) |

### 外觀

| 跟隨 Windows 強調色 | 單一卡片獨立調色 |
| :---: | :---: |
| ![跟隨系統強調色](./docs/images/manager-appearance-accent-light.png) | ![單一卡片色調](./docs/images/manager-widget-tone-dark.png) |

---

## 快速安裝

需求：**Windows 11 22H2 以上（64 位元）**，不需要系統管理員權限。

**一行指令（推薦）**：在 PowerShell 執行

```powershell
irm https://github.com/youngleetw/deskkit/releases/latest/download/bootstrap.ps1 | iex
```

**免安裝**：從 [Releases](https://github.com/youngleetw/deskkit/releases/latest) 下載 `DeskKit-<版本>-windows-x64.zip`，解壓縮後雙擊 `deskkit-app.exe`。要加入開始功能表、開機啟動與 `.dkwidget` 檔案關聯，再執行資料夾內的 `install.ps1`。

> 執行檔目前**尚未數位簽章**，初次執行時 SmartScreen 可能提示；可用同頁的 `.sha256` 核對檔案。之後的版本可直接在管理中心「系統 › 軟體更新」安裝。可從「設定 → 應用程式 → DeskKit」移除。

---

## 內建 13 款小工具

七種尺寸 `1×2`、`2×1`、`2×2`、`4×2`、`2×4`、`4×4`、`6×4`，同一小工具可放多個，每個各自選擇要顯示的內容。

| 小工具 | 可以顯示 |
| :--- | :--- |
| **系統監測** | 系統總覽 · 處理器 · 記憶體 · 顯示卡 · 程式排行 |
| **磁碟與網路** | 磁碟活動 · 儲存空間 · 網路狀態 |
| **電力與裝置** | 裝置電量 · 單一裝置（藍牙耳機、鍵盤、滑鼠等） |
| **日期與時間** | 行事曆 · 時鐘與農曆 · 倒數日 · 時間進度 |
| **鬧鐘** | 最多 8 個鬧鐘，可以直接在卡片上調整 |
| **待辦** | 待辦清單（清單、雙欄、焦點三種版面） |
| **計時** | 倒數計時 · 碼錶 · 番茄鐘 |
| **媒體與音效** | 正在播放 · 音量（可選擇輸出裝置） |
| **天氣預報** | 目前天氣、24 小時逐時與最多 10 天預報 |
| **相簿** | 輪流顯示你選的資料夾裡的照片 |
| **股市資訊** | 台股與美股報價、漲跌幅與走勢 |
| **AI 使用量** | 各服務的剩餘額度與重置時間（[支援的服務](#ai-使用量支援的服務)） |
| **啟動器** | 常用的 App、資料夾與網址 |

從 0.10.0 或更早的版本更新時，原本的 22 款會自動換成對應的小工具，設定、待辦內容與桌面位置都會保留。

### AI 使用量支援的服務

<!-- AI 服務清單：README 只在這一段列出目前支援的服務；新增或移除服務時改這裡 -->

ChatGPT／Codex · Claude · Google Antigravity · OpenRouter · Kimi Code · OpenCode Go · Mistral · MiniMax · Kilo Code

Hugging Face 與 Poe 需要另外登錄的用戶端識別碼，只有內建識別碼的版本才會出現在「新增帳號」選單。

<!-- AI 服務清單結束 -->

**快捷操作**

- `Ctrl + Alt + W`：開啟管理中心（或點系統匣圖示）
- `Ctrl + Alt + H`：隱藏所有小工具；`Ctrl + Alt + P`：暫時顯示在最上層
- 右鍵卡片：切換尺寸、設定、疊成堆疊、再放一個、從桌面移除
- 拖曳卡片：放開自動對齊網格；拖到同尺寸卡片上停一下即疊成堆疊

---

## 開發與社群

- **寫自己的小工具**：`wgt` 工具與 Rust SDK，`wgt pack-dkwidget` 打包成單檔分享 → [小工具開發指南](./docs/WIDGET_DEVELOPMENT.md) ｜ [SDK 參考](./docs/SDK_GUIDE.md)
- **接下來**：實機驗證衝刺、`deskkit://` 與命令列控制、資料夾同步、第三方連網 → [未來規劃](./docs/FUTURE_PLAN.md) ｜ [進度](./docs/ROADMAP_AND_PROGRESS.md)
- **開發者文件**：[架構](./docs/ARCHITECTURE.md) · [效能基線](./docs/PERF_BASELINE.md) · [發佈流程](./docs/RELEASING.md) · [變更紀錄](./CHANGELOG.md) · [開發守則](./AGENTS.md)

---

## 開源授權

本專案採用 **[Apache License 2.0](./LICENSE)** 授權。取自他人的素材與來源列在 [第三方素材](./docs/THIRD_PARTY_ASSETS.md)。
