# 第三方素材

程式碼以外、取自他人的素材列在這裡；沒有列出的圖形都是 DeskKit 自己畫的。

## 月面照片

- **檔案**：`crates/deskkit-render/assets/moon.jpg`（512×1024 灰階：上半是反照率，下半是高度）
- **來源**：CGI Moon Kit，<https://science.nasa.gov/svs/cgi-moon-kit>（`lroc_color_2k.jpg` 與 `ldem_16_uint.tif`，2026-12-25 下載）
- **標示**：NASA's Scientific Visualization Studio（Ernie Wright、Noah Petro）；資料來自月球勘測軌道飛行器（LRO）的 LROC（亞利桑那州立大學）與 LOLA
- **條款**：NASA 科學視覺化工作室的常見問題載明其內容除另有註明外屬於公有領域，可以為任何目的下載、使用與再散布（<https://science.nasa.gov/svs/svs-faq>）；另依 NASA 的影像使用準則標示來源（<https://www.nasa.gov/nasa-brand-center/images-and-media/>）。這一頁沒有另外註明限制
- **修改**：換成由地球看去的正射投影、轉為灰階並縮小；高度只取相對起伏
- **聲明**：沒有使用 NASA 的標誌，NASA 與上述單位沒有認可或贊助 DeskKit

## 服務的標誌

標誌與商標屬於各服務的擁有者，DeskKit 只用它們指出是哪一個服務；這些公司沒有認可、贊助 DeskKit，也沒有合作關係。圖檔的授權（MIT、CC0）只涵蓋圖檔本身，不包含商標的使用權。

**規則**：規範要求事先取得同意的標誌不收錄，程式碼裡也不放路徑資料，一律使用字母標誌（自己畫的圓角色塊加上第一個字母，底色不用品牌色）。不能改色的標誌只用品牌提供的顏色；沒有資料時改用品牌的黑白版本，沒有的用字母。Windows 高對比為了看得清楚，一律使用系統色。

目前畫出的標誌（`crates/deskkit-render/src/icons_services.rs` 與 `icons_brands.rs`；規範的頁面在 2026-12-27 查看）：

| 服務 | 圖形來源 | 規範 | 用法 |
|---|---|---|---|
| ChatGPT／Codex（OpenAI） | 自行描繪的近似圖形 | <https://openai.com/brand/>（要求依使用條款或取得同意；尚未取得） | 文字色 |
| Claude（Anthropic） | 自行描繪的近似圖形 | <https://www.anthropic.com/legal/trademark-guidelines>（要求使用前取得核可；尚未取得） | 陶土色；沒有資料時為灰色 |
| Google Antigravity、Gemini | 自行描繪的近似圖形 | <https://about.google/brand-resource-center/>（產品圖示要提出申請；尚未申請） | 原色；沒有資料時為灰色 |
| OpenRouter | 官方 Glyph，<https://openrouter.ai/brand> | 同左：不可變形、改色或改造 | 只用官方的 Ink 與 Cloud |
| Mistral | 自行描繪的近似圖形 | <https://mistral.ai/brand> | 原色；沒有資料時為黑或白 |
| OpenCode | 依官方標誌的比例描繪 | <https://opencode.ai/brand> | 官方的深、淺兩種配色；沒有資料時只有外框 |
| Venice | `@lobehub/icons-static-svg` | <https://venice.ai/brand> | 只用 Deep Blue 與 Off White |
| Manus | `@lobehub/icons-static-svg` | <https://manus.im/brand> | 只用品牌的黑與白 |
| Tavily | `@lobehub/icons-static-svg` | <https://www.tavily.com/brand>（一般使用要書面同意；為了指出服務的引用是例外，但不可修改） | 原色；沒有資料時為字母 |
| ElevenLabs | `@lobehub/icons-static-svg` | <https://elevenlabs.io/brand> | 黑與白 |
| Parallel | CodexBar | <https://parallel.ai/brand> | 黑與白 |
| Soniox | CodexBar | <https://soniox.com/brand>（建議單色） | 文字色 |
| Hugging Face | 自行描繪的近似圖形 | <https://huggingface.co/brand> | 原色；沒有資料時為單色 |
| Kilo Code | 自行描繪的近似圖形 | 沒有找到公開的規範 | 文字色 |
| Factory Droid | <https://factory.ai/favicon.svg>，去掉黑色底 | 沒有找到公開的規範 | 文字色 |
| Meshy、Tripo | `@lobehub/icons-static-svg` | 沒有找到公開的規範 | 原色；沒有資料時為單色 |
| TrustedRouter | CodexBar | 沒有找到公開的規範 | 文字色 |
| Google、Microsoft（行事曆與待辦） | 自行描繪的近似圖形 | <https://about.google/brand-resource-center/>、<https://www.microsoft.com/legal/intellectualproperty/trademarks> | 原色 |
| Grok、GitHub Copilot（目前沒有開放，畫面上不會出現） | 自行描繪的近似圖形 | <https://x.ai/legal/brand-guidelines>、<https://brand.github.com/> | 文字色 |

- **`@lobehub/icons-static-svg` 1.107.0**，Copyright (c) 2023 LobeHub，MIT 授權，<https://github.com/lobehub/lobe-icons>（2026-12-26 下載）
- **CodexBar**，Copyright (c) 2026 Peter Steinberger，MIT 授權，<https://github.com/steipete/CodexBar>；它的 `docs/provider-brand-icons.md` 記載圖形取自各服務的官方網站
- **使用字母**：
  - 需要事先同意：DeepSeek、Moonshot AI（兩區）、Kimi Code、Z.ai、智譜、Ollama、豆包、小米 MiMo（兩區）、StepFun、SiliconFlow、fal、Morse、MiniMax、Vercel AI Gateway（<https://vercel.com/geist/brands>）、Muse Code（<https://www.meta.com/brand/resources/meta/company-brand/>）
  - 沒有找到適合小尺寸而且來源清楚的標誌：Linkup、Synthetic、DevPass、Neuralwatt、Charm Hyper、ai&、Sofya、xKiro
  - Poe 的授權只限宣傳自己的機器人，使用字母 P。iCloud 用一般的雲朵圖形，不是 Apple 的標誌

上述 MIT 授權的內容依下列條款使用：

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## 參考的文件（沒有複製程式碼）

- **CodexBar**，Copyright (c) 2026 Peter Steinberger，MIT 授權，<https://github.com/steipete/CodexBar>。讀取官方程式用量的做法（`agy` 輸出的欄位變化、Claude Code 文字報告的段落與用量畫面的操作方式、Codex 的安裝位置）參考它的文件；`crates/deskkit-connect/src/ai/` 的程式碼為自行撰寫。
