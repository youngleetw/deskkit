<div align="center">

![DeskKit：Windows 11 的桌面小工具](./docs/images/hero.webp)

# DeskKit

**Windows 11 的原生毛玻璃桌面小工具。**

看一眼就知道時間、天氣、待辦和電腦狀態，不擋住桌面圖示。內建 16 款小工具，也可以自己做。

[![Release](https://img.shields.io/github/v/release/youngleetw/deskkit?style=flat-square&color=0A84FF&label=Release)](https://github.com/youngleetw/deskkit/releases/latest)
[![Platform](https://img.shields.io/badge/Windows%2011-22H2%2B%20x64-0078D4?style=flat-square)](#快速安裝)
[![Native](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Direct2D-orange?style=flat-square&logo=rust&logoColor=white)](#為什麼選擇-deskkit)
[![License](https://img.shields.io/badge/License-Apache%202.0-34C759?style=flat-square)](./LICENSE)

[立即安裝](#快速安裝) · [0.12 重點](#012-重點) · [畫面](#畫面) · [16 款小工具](#內建-16-款小工具) · [自己做小工具](./docs/WIDGET_DEVELOPMENT.md)

</div>

---

<div align="center">

[![DeskKit 介紹影片](./docs/images/intro.webp)](https://github.com/youngleetw/deskkit/releases/download/v0.11.0/deskkit-0.11.0-intro.mp4)

<sub>點圖片看完整影片（MP4，無聲）。這一頁的圖片都是 DeskKit 自己畫出來的卡片與視窗，排在示意的背景上；內容是示意資料。</sub>

</div>

---

## 為什麼選擇 DeskKit？

<table>
  <tr>
    <td width="50%">
      <h3>✨ 毛玻璃或全透明</h3>
      以 <strong>Direct2D / DirectComposition</strong> 繪製。跟隨深淺色、桌布與 Windows 強調色，每張卡片也能單獨調色。
    </td>
    <td width="50%">
      <h3>⚡ 不用 WebView2，閒著就休息</h3>
      純 <strong>Rust</strong> 原生程式，內容有變才重畫；鎖定、全螢幕與全部隱藏時自動暫停。
    </td>
  </tr>
  <tr>
    <td width="50%">
      <h3>🖥️ 不干擾桌面圖示</h3>
      每張卡片都是獨立視窗，圓角外可以直接點到桌面；放開時對齊格線，並避開圖示與其他卡片。
    </td>
    <td width="50%">
      <h3>🧩 每個小工具都在沙盒裡</h3>
      官方與第三方都在 <strong>WebAssembly 沙盒</strong>中執行，安裝前列出所需權限。開啟程式、系統控制、相簿操作、歌詞與家庭裝置只開放給內建小工具。
    </td>
  </tr>
</table>

---

## 0.12 重點

> **0.12.1（2027-01-01）**：PMO Aurora80 鍵盤用 2.4G 時可以顯示電量（接收器韌體要先升級到 1.07）。

| | |
| :-- | :-- |
| **排版重新調整** | 16 款小工具逐一檢查：標題、數字與說明的層級一致，大卡片的資訊更完整。 |
| **管理中心更好找** | 小工具庫依用途重新分類；選尺寸先選小、中、大，再選形狀。 |
| **裝置電量合併成一個** | 可以顯示全部、電量最低或指定的裝置；清單、圓環、同心圓、直條與大數字五種風格。 |
| **動畫更連貫** | 開關、按鈕、換尺寸與換深淺色都有平順的過渡。 |
| **更省資源** | 放很多卡片時 CPU 用量比 0.11.1 少約三成，關閉管理中心後會歸還記憶體。 |

> 下方的畫面截自 0.11，部分排版已經不同。

### 0.11 帶來的功能

| | |
| :-- | :-- |
| **16 款小工具** | 原本的 22 款整理成 10 款，再加上鬧鐘、計時、相簿、便條紙、快速控制與選用的家庭。設定、待辦與桌面位置會保留。 |
| **七種尺寸** | 新增直條 `1×2`、橫條 `2×1` 與高型 `2×4`；大卡片有自己的版面，資訊更多。 |
| **更多風格** | 新的錶面、直排農曆、月相、日出日落、唱片、歌詞、頻譜、海報與資料夾。 |
| **全透明卡片** | 文字會依後方的桌布選亮色或深色。 |
| **AI 使用量** | 直接讀取這台電腦上已登入的官方程式，不必再登入；也可以貼上 API 金鑰加入更多服務。 |
| **裝置電量** | 支援更多滑鼠、鍵盤、耳機與手把；耳機分開顯示左耳、右耳與充電盒，電量低時通知。 |
| **小工具庫** | 看圖挑選、用關鍵字搜尋；小工具可以分開安裝與移除。 |
| **更順、更省電** | 拖曳、時鐘走動與大卡片的重畫都比較輕。 |

> **還沒有用真正的帳號或裝置試過**（只通過自動化測試）：用 API 金鑰加入的 AI 服務、家庭、快速控制的切換，以及 Aurora80 以外的 PMO 鍵盤 2.4G 接收器。這一版也還不能新增 Google 與 Microsoft 的行事曆和待辦帳號，以前連結的照常同步。細節見[變更紀錄](./CHANGELOG.md)。

---

## 畫面

### 桌面

![深色桌面上的小工具](./docs/images/desktop-dark.webp)

![淺色桌面上的小工具](./docs/images/desktop-light.webp)

### 樣式

同一款小工具有好幾種樣式，在設定裡看圖挑選。上：毛玻璃；下：全透明。

![毛玻璃的各種樣式](./docs/images/styles-frosted.webp)

![全透明的各種樣式](./docs/images/styles-clear.webp)

### 小工具庫

依類別瀏覽或搜尋，按「加入」放上桌面，也可以直接拖到桌面。

![小工具庫](./docs/images/gallery.webp)

### 設定與外觀

| 每張卡片的設定 | 整體外觀 |
| :---: | :---: |
| ![時鐘的設定](./docs/images/settings.webp) | ![外觀](./docs/images/appearance.webp) |

### AI 使用量

![AI 使用量](./docs/images/ai-usage.webp)

---

## 快速安裝

需要 **Windows 11 22H2 以上（64 位元）**，不需要系統管理員權限。在 PowerShell 執行：

```powershell
irm https://github.com/youngleetw/deskkit/releases/latest/download/bootstrap.ps1 | iex
```

**免安裝**：從 [Releases](https://github.com/youngleetw/deskkit/releases/latest) 下載 `DeskKit-<版本>-windows-x64.zip`，解壓縮後開啟 `deskkit-app.exe`。要加入開始功能表、開機啟動與 `.dkwidget` 檔案關聯，再執行資料夾裡的 `install.ps1`。

> 執行檔**還沒有數位簽章**，第一次開啟時 Windows 可能會提醒；同一頁有 `.sha256` 可以核對檔案。之後在管理中心的「軟體更新」就能更新，移除則到 Windows「設定 → 應用程式」。

---

## 內建 16 款小工具

每款都有七種尺寸：`1×2`、`2×1`、`2×2`、`4×2`、`2×4`、`4×4`、`6×4`。同一款可以放好幾個，各自選擇要顯示的內容。

| 小工具 | 可以顯示 |
| :--- | :--- |
| **系統監測** | 系統總覽 · 處理器 · 記憶體 · 顯示卡 · 程式排行 |
| **磁碟與網路** | 磁碟活動 · 儲存空間 · 網路狀態與品質 |
| **電力與裝置** | 筆電、滑鼠、鍵盤、耳機與手把的電量 |
| **日期與時間** | 行事曆 · 時鐘與農曆 · 倒數日 · 時間進度 |
| **鬧鐘** | 最多 8 個鬧鐘，直接在卡片上調整 |
| **計時** | 倒數計時 · 碼錶 · 番茄鐘 |
| **待辦** | 待辦清單與到期日 |
| **便條紙** | 四種顏色的便條紙，大張的可以放好幾則 |
| **媒體與音效** | 正在播放 · 歌詞 · 頻譜 · 音量與輸出裝置 |
| **天氣預報** | 目前天氣、逐時與 10 天預報 · 月相 · 日出日落 |
| **相簿** | 輪流顯示你選的資料夾裡的照片 |
| **股市資訊** | 台股與美股報價、漲跌幅與走勢 |
| **AI 使用量** | 各服務的剩餘額度與重置時間（[支援的服務](#ai-使用量支援的服務)） |
| **啟動器** | 常用的 App、資料夾與網址；可以用海報或資料夾排列 |
| **快速控制** | Wi-Fi、藍牙、深色模式、HDR、亮度與音量 |
| **家庭**（預設不安裝，實驗） | 你自己加入的米家 Wi-Fi 裝置與場景；從「更多小工具」安裝 |

### AI 使用量支援的服務

<!-- AI 服務清單：README 只在這一段列出目前支援的服務；新增或移除服務時改這裡 -->

| 加入方式 | 服務 |
| :--- | :--- |
| **官方程式**（已在這台電腦登入，不必再登入） | Claude Code · Codex · Antigravity CLI · 豆包（火山方舟） · Muse Code |
| **瀏覽器登入** | ChatGPT／Codex · Claude · Google Antigravity · OpenRouter · Kimi Code · OpenCode Go · Mistral · MiniMax · Kilo Code · Parallel |
| **API 金鑰**（加密存在這台電腦） | DeepSeek · Moonshot AI · Z.ai · 智譜 GLM · Ollama Cloud · ElevenLabs · 小米 MiMo · StepFun · Vercel AI Gateway · SiliconFlow · Factory Droid · Manus · Venice · Tavily · Synthetic · fal · Linkup · Meshy · Tripo · Soniox · TrustedRouter · DevPass · Neuralwatt · Charm Hyper · ai& · Sofya · Morse · xKiro |

部分服務沒有公開的登入方式，加入前會先說明風險。

<!-- AI 服務清單結束 -->

### 裝置電量

- **不必設定**：筆電電池，以及 Windows 已經提供電量的藍牙裝置。
- **2.4G 接收器與有線裝置**：Logitech、Razer、SteelSeries、HyperX、Corsair、ASUS、雷柏、Pulsar、ZOWIE、Keychron 等品牌的部分型號。
- 使用者回報能顯示的只有雷柏 VT9 Pro 與 PMO Aurora80（接線，或韌體 1.07 的 2.4G 接收器），其餘型號還沒有實測；需要詢問的型號要先在設定頁開啟「嘗試讀取未實測的裝置」。

### 快捷操作

- `Ctrl + Alt + W`：開啟管理中心（或點系統匣圖示）
- `Ctrl + Alt + H`：隱藏所有小工具；`Ctrl + Alt + P`：暫時顯示在最上層
- 右鍵卡片：切換尺寸、設定、疊成堆疊、再放一個、從桌面移除
- 拖曳卡片：放開自動對齊；拖到同尺寸的卡片上停一下就疊在一起

---

## 開發與社群

- **自己做小工具**：`wgt` 工具與 Rust SDK → [開發指南](./docs/WIDGET_DEVELOPMENT.md) · [SDK 參考](./docs/SDK_GUIDE.md)
- **開發者文件**：[架構](./docs/ARCHITECTURE.md) · [效能基線](./docs/PERF_BASELINE.md) · [發佈流程](./docs/RELEASING.md) · [進度](./docs/ROADMAP_AND_PROGRESS.md) · [未來規劃](./docs/FUTURE_PLAN.md) · [開發守則](./AGENTS.md)

---

## 開源授權

本專案採用 **[Apache License 2.0](./LICENSE)** 授權。取自他人的素材與來源列在[第三方素材](./docs/THIRD_PARTY_ASSETS.md)；月相的月面照片來自 NASA's Scientific Visualization Studio。
