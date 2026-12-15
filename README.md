<div align="center">

![DeskKit — Native Glass Widgets for Windows 11](./docs/images/hero-banner.png)

# DeskKit

**把 macOS 級的原生毛玻璃桌面小工具，帶到 Windows 11。**

極致輕量、零 WebView2、絕不干擾桌面圖示。內建 21 款精選小工具，並開放自由擴充。

[![Release](https://img.shields.io/github/v/release/youngleetw/deskkit?style=flat-square&color=0A84FF&label=Release)](https://github.com/youngleetw/deskkit/releases/latest)
[![Platform](https://img.shields.io/badge/Windows%2011-22H2%2B%20x64-0078D4?style=flat-square&logo=windows11&logoColor=white)](#快速安裝)
[![Native](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Direct2D-orange?style=flat-square&logo=rust&logoColor=white)](#為什麼選擇-deskkit)
[![License](https://img.shields.io/badge/License-Apache%202.0-34C759?style=flat-square)](./LICENSE)

[立即安裝](#快速安裝) · [動態展示](#動態實景展示) · [畫面預覽](#產品操作畫面) · [內建 21 款小工具](#內建-21-款精選小工具) · [未來規劃](./docs/FUTURE_PLAN.md) · [小工具開發](./docs/WIDGET_DEVELOPMENT.md)

</div>

---

## 動態實景展示

<div align="center">

![DeskKit 動態實景與色調自訂展示](./docs/images/deskkit-demo.gif)

<sub>桌面毛玻璃小工具登場 · 小工具庫實機預覽 · 11 色盤與 360° 光譜調色 · 深淺色雙重美學</sub>

</div>

---

## 為什麼選擇 DeskKit？

<table>
  <tr>
    <td width="50%">
      <h3>✨ 原生毛玻璃美感與自由調色</h3>
      以 <strong>Direct2D / DirectComposition</strong> 打造像素級整齊排版與絲滑圓角質感；支援跟隨系統深淺色、桌布著色，更內建 <strong>11 色精選色盤、360° 色相光譜與玻璃不透明度滑桿</strong>，全域與單一小工具皆可獨立微調。
    </td>
    <td width="50%">
      <h3>⚡ 真正零 WebView2，極致省資源</h3>
      放棄笨重的 Electron 與常駐瀏覽器核心，以純 <strong>Rust</strong> 原生繪製。只在資訊真正變動時重繪，鎖定畫面或全螢幕遊戲／看影片時自動暫停，常駐桌面幾乎零存在感。
    </td>
  </tr>
  <tr>
    <td width="50%">
      <h3>🖥️ 零干擾桌面圖示</h3>
      每個小工具都是獨立浮動視窗，圓角外透明區滑鼠可直接穿透點擊桌面；拖曳放手即自動吸附網格，並智慧避開所有桌面圖示與其他卡片，怎麼擺都整齊。
    </td>
    <td width="50%">
      <h3>🧩 開放外掛與安全沙盒</h3>
      所有小工具皆以獨立外掛運行於 <strong>WebAssembly 沙盒</strong> 中，安裝前清楚列出所需權限。官方 21 款小工具與社群第三方小工具完全同源，隨時自由安裝、一鍵移除。
    </td>
  </tr>
</table>

---

## 產品操作畫面

### 桌面實景 — 11 款原生毛玻璃小工具同屏展示
所有小工具皆自動對齊網格並智慧避開桌面圖示，圓角外透明區域不干擾點擊操作。

![DeskKit 桌面小工具實景展示](./docs/images/desktop-widgets-showcase.png)

### 小工具庫 — 即時預覽，一鍵放上桌面
提供各尺寸實機渲染預覽與即時搜尋，點一下想要的尺寸就能立即加入桌面或切換大小。

![管理中心 — 小工具庫](./docs/images/manager-gallery-dark.png)

### 外觀與色調自訂 — 打造專屬於你的桌面氛圍
拖曳色相、著色強度與玻璃不透明度時，桌面與預覽卡片即時絲滑連動，支援深色與淺色雙重美學。

| 深色模式 · 全域色調自訂 | 淺色模式 · 單一卡片獨立調色 |
| :---: | :---: |
| ![全域小工具色調自訂](./docs/images/manager-tone-customizer.png) | ![單一小工具獨立色調自訂](./docs/images/manager-widget-custom-light.png) |

---

## 快速安裝

需求：**Windows 11 22H2 以上（64 位元）**。不需要系統管理員權限。

### 方式一：一行指令安裝（推薦）

開啟 PowerShell 貼上並執行：

```powershell
irm https://github.com/youngleetw/deskkit/releases/latest/download/bootstrap.ps1 | iex
```

### 方式二：下載免安裝攜帶版（雙擊即可體驗）

1. 前往 [Releases 頁面](https://github.com/youngleetw/deskkit/releases/latest) 下載 `DeskKit-<版本>-windows-x64.zip`。
2. 解壓縮後，**直接雙擊 `deskkit-app.exe`** 即可立即體驗；若想安裝至開始功能表並支援開機啟動，再執行資料夾內的 `install.ps1` 即可。

> **溫馨提醒**：本專案目前為開源早期版本，執行檔尚未購買商業數位簽章，初次執行時 Windows SmartScreen 可能出現提示；可搭配同頁的 `.sha256` 校驗碼核對檔案完整性。隨時可透過「設定 → 應用程式 → DeskKit」乾淨移除。

---

## 內建 21 款精選小工具

提供 `2×2`、`4×2`、`4×4`、`6×4` 多種比例，點擊即用：

| 類別 | 包含小工具 |
| :--- | :--- |
| **系統監測** | 系統使用量 · 處理器核心 · 記憶體 · 顯示卡監測 · 磁碟活動 · 磁碟儲存空間 · 處理序排行 · 網路狀態 |
| **電力裝置** | 電池與設備電量 · 單一設備電量（支援藍牙耳機、鍵鼠等） |
| **時間效率** | 時鐘與農曆 · 行事曆 · 倒數日 · 時間進度 · 專注番茄鐘 |
| **生活與工作** | 待辦便條 · 音量與混音器 · 媒體正在播放 · 天氣預報 · 股市資訊 · AI 使用量 |

### 快捷操作
- **`Ctrl + Alt + W`**：隨時開啟管理中心（亦可點擊系統匣圖示）
- **右鍵點擊卡片**：快速切換尺寸、開啟該小工具設定或從桌面移除
- **拖曳卡片**：自由移動位置，放開自動對齊網格並避開桌面圖示

---

## 開發與開源社群

歡迎所有人一起打造更完美的 Windows 11 桌面體驗！

- **打造你的專屬小工具**：透過 `wgt` 工具與 Rust SDK，幾分鐘就能寫出並分享自己的桌面小工具 → [小工具開發指南](./docs/WIDGET_DEVELOPMENT.md) ｜ [SDK 參考](./docs/SDK_GUIDE.md)
- **看看我們接下來要做什麼**：動態全玻璃（Liquid Glass）高透明與純白色調、自訂匯入開源字型、外部瀏覽器登入升級、多實例與 Smart Stack → [未來開發規劃](./docs/FUTURE_PLAN.md)
- **開發者文件**：[架構說明](./docs/ARCHITECTURE.md) · [版本發佈流程](./docs/RELEASING.md) · [變更紀錄](./CHANGELOG.md) · [專案開發守則](./AGENTS.md)

---

## 開源授權

本專案採用 **[Apache License 2.0](./LICENSE)** 開源授權釋出。
