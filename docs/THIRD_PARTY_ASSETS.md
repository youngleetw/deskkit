# 第三方素材

程式碼以外、取自他人的素材列在這裡；沒有列出的圖形都是 DeskKit 自己畫的。

## 月面照片

- **檔案**：`crates/deskkit-render/assets/moon.jpg`（512×1024 灰階：上半是反照率，下半是高度）
- **來源**：CGI Moon Kit，<https://science.nasa.gov/svs/cgi-moon-kit>（`lroc_color_2k.jpg` 與 `ldem_16_uint.tif`，2026-12-25 下載）
- **標示**：NASA's Scientific Visualization Studio（Ernie Wright、Noah Petro）；資料來自月球勘測軌道飛行器（LRO）的 LROC（亞利桑那州立大學）與 LOLA
- **條款**：NASA 科學視覺化工作室的常見問題載明其內容除另有註明外屬於公有領域，可以為任何目的下載、使用與再散布（<https://science.nasa.gov/svs/svs-faq>）；另依 NASA 的影像使用準則標示來源（<https://www.nasa.gov/nasa-brand-center/images-and-media/>）。這一頁沒有另外註明限制
- **修改**：換成由地球看去的正射投影、轉為灰階並縮小；高度只取相對起伏
- **聲明**：沒有使用 NASA 的標誌，NASA 與上述單位沒有認可或贊助 DeskKit

## 參考的文件（沒有複製程式碼）

- **CodexBar**，Copyright (c) 2026 Peter Steinberger，MIT 授權，<https://github.com/steipete/CodexBar>。讀取官方程式用量的做法（`agy` 輸出的欄位變化、Claude Code 文字報告的段落、Codex 的安裝位置）參考它的文件；`crates/deskkit-connect/src/ai/` 的程式碼為自行撰寫。
