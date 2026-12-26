# 第三方素材

程式碼以外、取自他人的素材列在這裡；沒有列出的圖形都是 DeskKit 自己畫的。

## 月面照片

- **檔案**：`crates/deskkit-render/assets/moon.jpg`（512×1024 灰階：上半是反照率，下半是高度）
- **來源**：CGI Moon Kit，<https://science.nasa.gov/svs/cgi-moon-kit>（`lroc_color_2k.jpg` 與 `ldem_16_uint.tif`，2026-12-25 下載）
- **標示**：NASA's Scientific Visualization Studio（Ernie Wright、Noah Petro）；資料來自月球勘測軌道飛行器（LRO）的 LROC（亞利桑那州立大學）與 LOLA
- **條款**：NASA 科學視覺化工作室的常見問題載明其內容除另有註明外屬於公有領域，可以為任何目的下載、使用與再散布（<https://science.nasa.gov/svs/svs-faq>）；另依 NASA 的影像使用準則標示來源（<https://www.nasa.gov/nasa-brand-center/images-and-media/>）。這一頁沒有另外註明限制
- **修改**：換成由地球看去的正射投影、轉為灰階並縮小；高度只取相對起伏
- **聲明**：沒有使用 NASA 的標誌，NASA 與上述單位沒有認可或贊助 DeskKit

## AI 服務的標誌

- **檔案**：`crates/deskkit-render/src/icons_brands.rs`（由下列 SVG 轉成路徑，2026-12-26 下載；只改了大小與位置，另有註明的除外）
- **用途**：在 AI 使用量小工具與設定頁指出是哪一個服務。標誌與商標屬於各服務，它們沒有認可或贊助 DeskKit
- **`@lobehub/icons-static-svg` 1.107.0**，Copyright (c) 2023 LobeHub，MIT 授權，<https://github.com/lobehub/lobe-icons>：DeepSeek、Moonshot AI、Z.ai、智譜、Ollama、ElevenLabs、豆包、StepFun、SiliconFlow、Venice、Manus、Tavily、fal、DeepInfra、Meshy、Tripo。StepFun 的漸層改為左右方向；DeepInfra 只用它兩種顏色中在背景上看得清楚的一種；SiliconFlow、智譜與豆包的藍（紫）色在深色主題稍微調亮
- **Simple Icons 16.41.0**，CC0 1.0，<https://simpleicons.org>：小米（用於小米 MiMo）
- **CodexBar**，Copyright (c) 2026 Peter Steinberger，MIT 授權，<https://github.com/steipete/CodexBar>；它的 `docs/provider-brand-icons.md` 記載取自各服務的官方網站：Parallel（<https://parallel.ai/>）、Soniox（<https://soniox.com/>）、TrustedRouter（<https://trustedrouter.com/>）、Morse（<https://trymorse.ai/>）。一律用文字色繪製
- **Factory**：<https://factory.ai/favicon.svg>，去掉黑色底，用文字色繪製
- **看過的品牌規範**：ElevenLabs（<https://elevenlabs.io/brand>）與 Manus（<https://manus.im/brand>）沒有禁止這種用法，標誌只用黑、白、灰。Vercel（<https://vercel.com/geist/brands>）與 Meta（<https://www.meta.com/brand/resources/meta/company-brand/>）要求事先取得同意，因此 Vercel AI Gateway 與 Muse Code 使用字母。其他服務沒有找到公開的規範
- **使用字母的其他服務**：Linkup、Synthetic、DevPass、Neuralwatt、Charm Hyper、ai&、Sofya、xKiro（沒有找到適合小尺寸而且來源清楚的標誌）

上述 MIT 授權的內容依下列條款使用：

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## 參考的文件（沒有複製程式碼）

- **CodexBar**，Copyright (c) 2026 Peter Steinberger，MIT 授權，<https://github.com/steipete/CodexBar>。讀取官方程式用量的做法（`agy` 輸出的欄位變化、Claude Code 文字報告的段落、Codex 的安裝位置）參考它的文件；`crates/deskkit-connect/src/ai/` 的程式碼為自行撰寫。
