# DeskKit Design System — Quiet Glass（極簡通透毛玻璃）設計與開發手冊

> 產出日期：2026-12-19；2026-12-20 合併 **Quiet Glass 設計語言**（極簡通透毛玻璃）。
> 兩份語言衝突時，**以本文件（Quiet Glass）章節為準**。
> 本手冊是 DeskKit 的實作級設計規格：每一項原則都對應到 `crates/deskkit-render/src/theme.rs`、
> `animator.rs`、`typography.rs`、`layout.rs`、`painter.rs`、`icons.rs` 與 `deskkit-common` 中
> **已存在的常數或程式碼路徑**，不是抽象形容詞。
> 目標讀者：小工具開發者（§2、§9、§10）與宿主渲染實作者（§1–§8、§11–§15）。
> 設計基準：Apple macOS / visionOS 原生級「克制、通透、精密」美學，實現在 Windows 11 的
> D2D + DirectComposition 管線上（Liquid Glass、Vibrancy、Dynamic Type）。

---

## 1. 產品調性與核心原則 (Product Tone & North Star)

本產品追求 **Apple macOS / visionOS 原生級的「克制、通透、精密」美學**。所有 UI 開發與重構必須嚴格遵守以下四項原則：

1. **內容優先，容器退後 (Content First, Chrome Second)**：卡片與圖示是襯托數據的載體，不可喧賓奪主。
2. **光學通透，而非深灰遮罩 (Optical Glass, Not Dark Plastic)**：透過高飽和背景模糊與方向性邊緣高光，營造真實玻璃折射層次。
3. **極度克制的色彩 (Color Restraint)**：超過 85% 的畫面由「半透明玻璃」與「多層級純白／灰階」構成；彩色僅用於「核心狀態、進度條、漲跌與重點提示」。
4. **資訊減法 (Subtractive Design)**：能用圖形或顏色表達的狀態，絕不重複撰寫說明文字。

### 1.1 實作原則（全部可驗證）

1. **卡片是玻璃，不是貼紙。** 每張卡片是一層半透明材質：底色、頂緣高光、邊框、底部陰影四層疊出「厚度」。
   實作：`ThemePalette` 的 `surface_bg` / `surface_top_sheen` / `surface_border` / `surface_edge_shadow` / `shadow_alpha` 五個欄位（`theme.rs`），缺一層就會「扁」。
2. **內容比卡片重要。** 卡片底透明度由使用者調整（18–100%），但文字對比度靠語意色自動加深（`resolve_text_semantic`），不靠加大字級。
3. **狀態用動線表達，不用圖示堆疊。** 所有狀態轉換走彈簧（零過衝或受控過衝），見 §12 參數表。
4. **四種尺寸是四種版面，不是縮放。** 每個宣告尺寸都必須是獨立完整的版面（`WIDGET_DEVELOPMENT.md` §6.8），通過 `--audit-layout`。
5. **小工具只說語意，不說顏色。** 小工具回傳 `SemanticColor::*` 與節點樹；深色、淺色、tinted、高對比、玻璃_boost 全部由宿主決定（`WIDGET_DEVELOPMENT.md` §6.9）。15 個官方小工具的原始碼沒有硬編碼 RGB（§10 例外清單）。

---

## 2. 材質、光影與幾何 Token (Surface & Geometry)

### 2.1 毛玻璃表面 (Glass Surface)

禁止使用不透明深灰底色或單純的 `blur()`。所有主卡片必須同時具備「半透明底色 + 飽和度濾鏡 + 頂部高光邊緣」：

- **卡片底色 (`--surface-glass`)**：`rgba(24, 26, 34, 0.52)`（可依背景明暗微調透明度於 `0.45`–`0.58` 之間；使用者可用「玻璃」調到完全透明或不透明，見 [DESIGN_LANGUAGE.md](./DESIGN_LANGUAGE.md) §2.3）
- **背景濾鏡 (`--glass-blur`)**：`backdrop-filter: blur(28px) saturate(180%)`
- **次級容器 / 按鈕底色 (`--surface-elevated`)**：`rgba(255, 255, 255, 0.08)`；Hover 狀態為 `rgba(255, 255, 255, 0.14)`
- **方向性玻璃切邊（Top Specular Border）**：
  - 禁止使用四邊亮度均勻的實線邊框。
  - 邊框需呈垂直漸層：頂部 `rgba(255, 255, 255, 0.22)` 過渡至底部 `rgba(255, 255, 255, 0.04)`（線寬 `1px`）。
  - 搭配頂部極細內陰影：`box-shadow: inset 0 1px 0 0 rgba(255, 255, 255, 0.14), 0 8px 32px rgba(0, 0, 0, 0.24)`。

**實作對照（`theme.rs` `ThemePalette::for_mode_with_tint`，深色模式現行值）**：

| 層 | Dark（現行） | 對應 spec |
| :--- | :--- | :--- |
| `surface_bg` | (0.094,0.102,0.133) **α=0.52** | `--surface-glass` rgba(24,26,34,0.52) |
| `surface_bg_fallback` | 同 RGB **α=0.86** | 無自模糊快取時的降級底 |
| `surface_top_sheen` | 白 **α=0.14** | `inset 0 1px 0 rgba(255,255,255,0.14)` |
| `surface_border` / `_bottom` | 白 **α=0.22 → 0.04** | 頂亮底暗漸層邊框 |
| `surface_edge_shadow` | 黑 **α=0.36** | 內緣暗邊厚度 |
| `shadow_alpha` | **0.24** | `0 8px 32px rgba(0,0,0,0.24)` |
| `separator` | 白 **α=0.11** | 極細分隔線（見 §3.1 例外） |
| 按鈕底／Hover／Pressed | 白 **α=0.08／0.14／0.22** | `--surface-elevated` 三態 |
| `gauge_track` | 白 **α=0.12** | `--track-neutral` |
| 文字三層 | 白 **α=0.96／0.62／0.38** | §3.1 四層制前三層 |

- **Tinted 模式**：桌布色調基 ×0.35+0.08/0.10，α=0.50；玻璃圖層（sheen 0.14、邊框 0.22→0.04、按鈕三態、軌道 0.12）與深色同源——桌布只染底色與語意色，不染玻璃結構。
- **Light 模式**：維持 Apple 淺色毛玻璃調校（surface α=0.86、sheen 0.14、邊框 0.82→0.44、按鈕灰 0.12/0.22/0.32、軌道 0.16）。Quiet Glass 語彙以深色玻璃為主；淺色玻璃的「上亮下暗」方向性邊框語意相同。
- **玻璃合成管線**（`painter.rs` 卡片繪製路徑）：底色 → 頂緣 sheen 漸層 → 外緣陰影髮絲線 → 內緣漸層邊框 → 內容。四層缺一即「扁」。

### 2.2 同心圓角與間距系統 (Concentric Radius & Spacing)

- **網格基準**：嚴格遵守 `4px` 倍數間距系統（卡片內距 Padding 固定為 `16px` 或 `20px`，卡片之間 Gap 固定為 `12px` 或 `16px`）。
- **同心圓角法則 (Concentricity)**：
  - 外層卡片圓角：`--radius-card: 24px`
  - 內層元件圓角公式：`R_inner = max(8px, R_outer - Padding)`（例如內距 `12px` 時，內部按鈕或區塊圓角為 `12px`；膠囊按鈕則使用 `9999px`）。

**實作對照（`deskkit-common/src/lib.rs`，單一真相）**：

| Token | 值（DIP） | 常數 | 用途 |
| :--- | ---: | :--- | :--- |
| 網格單元 | 72 | `GRID_CELL_DIP` | 所有尺寸的推導基底 |
| 網格間距 | 16 | `GRID_GAP_DIP` | 卡片與卡片、卡片與邊 |
| 桌面邊距 | 20 | `GRID_MARGIN_DIP` | 安全區 |
| **卡片圓角** | **24** | `CARD_CORNER_RADIUS_DIP` | 唯一卡片圓角（DWM `DWMWCP_ROUND` 約 8px 與此衝突，故玻璃邊緣自繪，見 `ENGINEERING_STANDARDS.md` §4.1） |
| 陰影外擴 | 40 | `CARD_SHADOW_OUTSET_DIP` | 投影暈開範圍 |

卡片尺寸公式：`n × 72 + (n − 1) × 16`（`WidgetSize::dip_dimensions`）：

| 尺寸 | 格數 | DIP |
| :--- | :--- | :--- |
| Narrow 1×2 | 1×2 | 72×160 |
| Short 2×1 | 2×1 | 160×72 |
| Small 2×2 | 2×2 | 160×160 |
| Medium 4×2 | 4×2 | 336×160 |
| Tall 2×4 | 2×4 | 160×336 |
| Large 4×4 | 4×4 | 336×336 |
| XLarge 6×4 | 6×4 | 512×336 |

**小工具內部間距**：最外層內距 16 DIP（`1×2`、`2×1` 為 10 DIP，`CARD_PADDING_SLIM_DIP`）；群組間距 8–12 DIP；圖示與文字間距 6–8 DIP。膠囊按鈕半徑 = 短邊 × 0.5（`painter.rs` 按鈕路徑，9999px 語意）。

### 2.3 玻璃管線在 Windows 的落地決策

| 方案 | 結論 | 原因 |
| :--- | :--- | :--- |
| DWM Acrylic／Mica | **不使用** | `WS_EX_NOACTIVATE` 視窗上降級；`DWMWCP_ROUND` 約 8px 與 24 DIP 圓角衝突 |
| 自模糊桌布快取 | **採用** | `WallpaperBlurCache`：WIC 1/4 降採樣 + D2D Gaussian Blur，桌布變更時算一次、磁碟快取，熱啟動 < 2 ms |
| 動態桌布 | 降級 | 無法快取 → 半透明備用底（α=0.90/0.86，見 §2.1） |

`saturate(180%)` 語意由自模糊快取 + sheen 高光帶實現（無 web CSS 的 backdrop-filter 可用）。對小工具開發者：這層完全透明——你只需要回傳 `UiNode`，玻璃由宿主合成。

---

## 3. 色彩系統 (Color Tokens — Dark Mode)

### 3.1 文字與元素四層不透明度（禁止自行發明灰階 Hex）

所有黑白文字與次要線條統一使用純白搭配不透明度，以確保在不同桌布背景下自然融合：

- **Primary (`--text-primary`)**：`rgba(255, 255, 255, 0.96)` — 核心大數字（溫度、百分比、股價）、主內容
- **Secondary (`--text-secondary`)**：`rgba(255, 255, 255, 0.62)` — 卡片標題、裝置名稱、列表項目名
- **Tertiary (`--text-tertiary`)**：`rgba(255, 255, 255, 0.38)` — 單位（`KB/s`、`GB`）、時間戳記、次要標籤
- **Quaternary (`--track-neutral`)**：`rgba(255, 255, 255, 0.12)` — 所有圓環軌道底色、進度條背景、極細分隔線（分隔線可用 `0.08`）

**實作例外（記錄在案，評審不得要求「修正」）**：
- `separator` 現行 **0.11**（非 0.08）：类比時鐘極簡面盤外環以 `palette.separator` 繪製（`painter.rs` `warp_minimal_face_keeps_outer_ring` 測試釘住），0.08 在外環上過淡。
- Tinted 模式文字為桌布染調（0.95/0.62/0.38），語意色由桌布主色推導。
- HighContrast 模式全部不透明系統色（§2.1 高對比路徑）。

### 3.2 語意強調色 (Apple-Calibrated Semantic Accents)

禁止使用高飽和螢光色或電競風格 RGB 霓虹色。統一採用以下校準色票：

- **Accent Blue（系統／網路／互動主色）**：`#0A84FF`（漸層高光可搭配 `#5AC8FA`）
- **Accent Green（電量／健康／正常狀態）**：`#30D158`
- **Accent Red（警示／今日焦點／漲幅）**：`#FF453A`
- **Accent Amber（中度負載／警告／太陽元素）**：`#FFD60A` / `#FF9F0A`
- **Accent Cyan（次要數據線／雨滴）**：`#64D2FF`

**實作對照（`theme.rs` 深色模式）**：`accent` (0.039,0.518,1.0) = #0A84FF；`success` (0.188,0.82,0.345) = #30D158；`warning` (1.0,0.624,0.039) = #FF9F0A；`danger` (1.0,0.271,0.227) = #FF453A；`purple` (0.749,0.353,0.949) = #BF5AF2（記憶體等非 spec 色票用途，沿用 Apple System Purple）。小工具一律引用 `SemanticColor::*`，hex 僅存在宿主。

**Manifest 強調色（`manifest.toml`，§3.2 色票）**：system-monitor、io-network、ai-usage、launcher #0A84FF；power、stocks #30D158；time #FF9F0A；focus #FFD60A；media #FF453A；weather #38BDF8。目前沒有任何介面使用這個欄位（側邊欄圖示為單色）。

### 3.3 透明度與 Liquid Glass（`tone.rs` + `apply_widget_tone_with_backdrop`）

- 使用者卡片透明度 18–100%（`MIN_CARD_OPACITY_PCT = 18`），**單調映射**到實際底 α：深/淺色 0.13–base，tinted 0.12–0.50。
- **`LIQUID_GLASS_THRESHOLD_PCT = 52`**：透明度 ≤52% 進入 Liquid Glass 模式，宿主自動：
  - 邊框高光 +0.55 混合、頂緣 sheen +0.50（玻璃感強化）；
  - 次要文字 α 拉高至 ≥0.76（低透明度下保持可讀）；
  - 文字陰影：整張卡片的文字合併投影一次，參數見 [DESIGN_LANGUAGE.md](./DESIGN_LANGUAGE.md) §2.3（`glass.rs`、`painter/text_layer.rs`）。
- 高對比模式（`high_contrast_from`）：全部不透明、`surface_bg` = 系統 COLOR_WINDOW α=0.96、邊框 = WINDOWTEXT、**關閉 sheen 與陰影**。

### 3.4 語意色對比補償（`resolve_text_semantic`，Light 底自動加深）

| 色 | 加深係數 | 結果 |
| :--- | :--- | :--- |
| success | ×(0.70,0.70,0.70) | 深綠 |
| warning | ×(0.62,0.62,0.60) | ≈#9E5A00 深琥珀 |
| danger | ×(0.84,0.30,0.45) | 深紅 |
| purple | ×(0.78,0.78,0.78) | 深紫 |

**開發者規則**：在 Light 模式寫 `SemanticColor::Warning` 不需要自己調暗——宿主會做。反過來說，小工具**不要**自己從 `ctx.accent_rgba` 反推其他顏色。

---

## 4. 字體與排版規範 (Typography Contract)

- **字體堆疊**：英文與數字優先使用無襯線幾何／系統字體（`SF Pro Display`, `Inter`, `Segoe UI Variable`），中文搭配 `PingFang TC`, `Noto Sans TC`, `Microsoft JhengHei`。
- **等寬數字鎖定（強制）**：凡是會動態跳動的數值（CPU、網速、記憶體、電量、股價、時間），必須套用 `font-variant-numeric: tabular-nums`，杜絕數字更新時的水平抖動。
- **字級層級**：
  - **Hero Metric（主數據）**：`28px`–`36px`，Font Weight `500`–`600`，字距 `-0.02em`
  - **Card Title（卡片標題）**：`13px`–`14px`，Font Weight `600`，使用 `--text-secondary`
  - **List / Body（清單與數值）**：`13px`，Font Weight `400`–`500`
  - **Caption / Unit（單位與輔助字）**：`11px`–`12px`，使用 `--text-tertiary`

**實作對照**：
- **字距層（`typography.rs` `tracking_for_size`）**：≥40 DIP −0.024em；**28–36 DIP −0.020em（Hero 帶，符合 spec）**；≥20 −0.014；≥15 −0.006；≥12 0；<12 +0.012。
- **Hero 升重（`layout.rs` `hero_data_weight`）**：24–64 DIP 的數字開頭資料字升重至 **540**（spec w500–600 帶），`:`/`°` 開頭除外——Apple 的時鐘與氣溫巨字也是細字。
- **例外（記錄在案）**：時鐘巨字 96 DIP 為文件化例外（超出 28–36 Hero 帶，Apple 時鐘 precedent）；小工具側 Hero 帶一律 clamp 28–36。
- 光學規則：`DISPLAY_OPTICAL_MIN_SIZE = 20.0`（小於 20 DIP 不用顯示字距）；**CJK 光學縮放 `CJK_OPTICAL_SCALE = 0.97`**；**CJK 字重軟化 `soften_weight`／`cjk_effective_weight`**。
- 滾動數字開 `tabular_nums`；可能過長的文字開 `ellipsis`（收縮權重 `TEXT_ELLIPSIS_SHRINK = 1000.0`）。
- 卡片標題（`UiNode::caption` → Tertiary 僅用於說明；卡片名稱由宿主以 Secondary 繪製，見 §9.1 與各小工具「card title → Secondary」記錄）。

---

## 5. 圖示系統規範 (Iconography Contract)

圖示是決定是否具備 Apple 質感的關鍵，必須遵守以下鐵律：

1. **單一圖示家族**：全專案統一使用單一開源圖示庫（優先推薦 **Lucide Icons** 或 **SF Symbols 風格 SVG** / **Phosphor**），嚴禁混用不同圓角或筆畫風格的圖示。
2. **筆畫統一**：線性圖示統一使用 `stroke-width: 1.5px` 至 `1.75px`，且端點與轉角皆為圓角（`stroke-linecap="round"`, `stroke-linejoin="round"`）。
3. **色彩極度克制**：
   - **進度環內部的裝置圖示**（如滑鼠、手把、耳機）：必須為**純白實心簡約剪影**（`rgba(255, 255, 255, 0.9)`），**禁止**跟隨外圈進度條染成螢光綠或藍。
   - **清單與標籤旁的小圖示**（硬碟、上傳／下載箭頭、裝置清單）：使用單色微透明白（`--text-secondary` 或 `--text-tertiary`），**禁止**再套一層彩色圓底徽章（Badge）。
   - **例外 — 天氣圖示**：採用柔和分層設計（半透明雲朵 + 暖黃 `#FFD60A` 柔光太陽 + 天藍 `#64D2FF` 雨滴），不得使用單調的純白舊式符號。

**實作對照**：
- 圖示庫：`crates/deskkit-render/src/icons.rs`（內建單一家族，`split_inline_icon` 解析 `[name]` 前綴；`down`/`up` 為極簡細箭頭、圓端圓角——§9.3 已合規）。筆畫粗細 `(s × 0.115).clamp(1.35, 2.5)`，接近 §5.2 帶。
- 環心裝置圖示（`painter.rs` RingGauge 路徑）：純白 **α0.9**；高對比模式改用 `palette.text_primary`。
- 清單／標籤圖示（`painter.rs` ProgressBar inline-icon 路徑與 RingGauge label-icon 路徑）：`drive` → **Tertiary 38%**（§9.2 明確），其餘 → **Secondary ≈65%**（§9.1「純白 65%」≈ 深色 `text_secondary` α0.62–0.64）。無彩色圓底徽章。
- 電池清單圖示（`widget-power`）：純白線性 @32/@28；外圈進度條 `#30D158`（Success）。
- **記錄在案的例外**：電池 `[bolt]` 維持 Success 綠（充電狀態指示，非清單圖示，§9.1 綠底禁令只約束環內圖示）；磁碟方向箭頭維持色彩（[down] Accent / [up] Success——圖例↔折線同色是功能性映射，§9.2 未禁止）。
- 天氣（`icons_weather.rs`）：太陽 #FFD60A、雨滴 #64D2FF、雲朵柔和分層（§9.4 已合規）。

---

## 6. 數據視覺化組件規範 (Data Visualization)

### 6.1 圓環進度條 (Progress Rings)

- **線條比例**：環寬不可過厚（建議為直徑的 `8%`–`10%`，例如直徑 `72px` 的圓環，線寬為 `6px`–`7px`），避免笨重的工業／電競感。
- **軌道底色**：一律使用中性的 `--track-neutral`（`rgba(255, 255, 255, 0.12)`），**禁止**使用同色系深藍／深綠底軌。
- **端點樣式**：進度弧線兩端強制圓角（`round`）。

**實作對照（`painter.rs` `draw_radial_gauge`）**：
- 引擎預設線寬 `(avail × 0.092).clamp(5.0, 12.0)`；小工具可明確覆蓋。合併前的套件實測環寬佔可用直徑 **3.5%–9.3%**（§9.2「縮細 25–30%」以 GPU 為參考基準，GPU 已是最輕；永久守門測試 `ring_gauge_strokes_stay_light`（`layout.rs` tests）釘住 3%–10% 帶）。
- 軌道：非高對比一律 `palette.gauge_track`（白 α0.12）；高對比改實線外框軌道。
- 端點：圓角（round caps）；頂亮底暗漸層套用於 arcs。

### 6.2 迷你折線圖 (Sparklines & Trend Charts)

- **曲線平滑化**：採用平滑貝茲曲線（Cubic Bezier / Catmull-Rom），線寬 `1.75px`–`2px`。
- **漸層面積填充（強制）**：折線下方必須加上同色系垂直漸層填充，頂部 `opacity: 0.22` 平滑過渡至底部 `opacity: 0.0`，避免單薄乾澀的細線感。

**實作對照**：股票／網路／磁碟折線走 `painter.rs` sparkline 路徑——平滑曲線 + 漸層填充；填充頂部 stop **0.22**（§6.2 為規範值，§9.3 的「20%」以 §6.2 為準）。車道圖（`render_medium_gauges`）RX_COLOR = Accent / TX_COLOR = Success 維持語意色（§6.2 圖表線語意，非清單圖示）。

---

## 7. 資訊減法與文案規則 (Copywriting & Density)

- **移除重複資訊**：同一畫面中已透過顏色／圖形表達的狀態（例如綠色 95% 進度條），不再顯示冗餘字樣（如「電量正常」）。
- **清理硬體技術贅詞**：外設名稱自動清洗或隱藏連線方式括號（例如 `Rapoo VT9 PRO (USB cable)` → 僅顯示 `Rapoo VT9 PRO`，必要時以極簡 `12px` 灰色 USB／藍牙小圖示取代文字）。
- **留白保護**：元件內容佔比不超過卡片面積的 65%，確保數據周圍有足夠的呼吸空間（參考「月曆組件」的留白密度）。

**實作記錄（2026-12-20 已完成）**：
- 電池組件：「電量正常」冗餘字樣移除；`(USB cable)` 括號清除（`clean_hardware_name` 名稱清洗）。
- 裝置電池：狀態精簡 + hero 36 帶收斂。
- Notes：`+3` pin 修正（釘選計數顯示）。
- 各卡片留白對齊月曆基準（§9.6）。

---

## 8. 嚴格禁止事項 (Strict Anti-Patterns / DO NOTs)

AI 代理在產出或修改任何程式碼時，**絕對不可出現以下特徵**：

- ❌ 禁止使用外發光（Neon Box-Shadow / Drop-Shadow Glow）或電競 HUD 風格。
- ❌ 禁止對四邊使用相同亮度的厚實邊框（如 `border: 1px solid #444`）。
- ❌ 禁止將圓環底軌設為飽和深色（如深藍、深綠）。
- ❌ 禁止在清單圖示外層再包一層亮色圓圈底色。
- ❌ 禁止在圖表中使用生硬的純折線而無漸層面積填充。
- ❌ 禁止主標題、輔助標籤與主數據使用相同或過於接近的文字亮度。

---

## 9. 組件重構指引 (Refactoring Targets — 2026-12-20 已全部完成)

1. **電池組件 (Battery Widgets)**：進度環內 Xbox 手把與滑鼠圖示 → 純白實心剪影；綠色僅保留外圈進度條（#30D158）；裝置清單移除外層綠色圓底 → 純白 65% 極簡線性圖示；移除 `(USB cable)` 與「電量正常」。✅
2. **磁碟與系統監控 (Disk & System Widgets)**：圓環線寬縮細（實測 3.5–9.3% 帶，見 §6.1）；未填滿軌道 → 白 α0.12；硬碟小圖示 → Tertiary 38%。✅
3. **股票與乙太網路 (Stocks & Network Widgets)**：平滑曲線 + 漸層面積填充（§6.2）；網路 `↓ 下載` / `↑ 上傳` 箭頭 → 主圖示庫極簡細箭頭、顏色降 Tertiary；「下載／上傳」與 `KB/s` 文字 → 次級／三級。✅
4. **天氣組件 (Weather Widget)**：分層半透明漸層天氣圖示（太陽黃 + 淡陰影雲層 + 天藍雨滴）。✅
5. **AI 額度組件 (Gemini / Codex / Claude Widget)**：底部登入膠囊按鈕 → `--surface-elevated`（白 α0.08）+ 微弱頂部高光邊線（`painter.rs` pill rim 漸層：頂 0.14 → 0.65 處 0.03 → 底 0）。✅
6. **全局容器 (All Cards)**：全面套用 §2.1 毛玻璃與頂部漸層高光邊框；以「月曆組件」對比度與留白節奏為全站基準。✅

---

## 10. 交付前自我檢查 (Pre-Delivery QA Gate)

每次新增或修改組件後，逐項核對以下條件才可輸出最終程式碼：

- [ ] 是否套用了 `saturate(180%)` 毛玻璃與「上亮下暗」漸層邊框？
- [ ] 所有動態數字是否加上 `tabular-nums`？
- [ ] 文字是否嚴格區分 Primary / Secondary / Tertiary 三層不透明度？
- [ ] 圖示是否無多餘彩色描邊、無外層亮色圓底，且線寬統一？
- [ ] 進度環軌道是否為中性白半透明（`rgba(255,255,255,0.12)`）且線寬輕盈？
- [ ] 折線圖是否具備平滑曲線與下方漸層面積填充？
- [ ] 零硬編碼色（`rg "ColorRgba|0x[0-9A-Fa-f]{6,8}" src/lib.rs` 無 hits；`INVALID_TINT`（`deskkit-common/src/launcher.rs:815`）類共用常數除外）
- [ ] 零 `unwrap`／`panic!`（`#[cfg(test)]` 外）；`unsafe` 皆附 `// SAFETY:`
- [ ] 五狀態齊全（§11 表格逐列檢查）
- [ ] 每個宣告尺寸獨立版面，`--audit-layout` 通過
- [ ] `on_wakeup` 有 `host_request_wakeup` 或 `local_time` 排程；內容沒變回傳 `false`
- [ ] 量表 `label` 不留空（無障礙）
- [ ] `wgt verify` + `deskkit-app --dry-run` 通過

**例外登記簿（評審已知，勿要求「修正」）**：時鐘 96 DIP（§4）；`separator` 0.11（§3.1）；`INVALID_TINT` 共用常數（上）；磁碟方向箭頭色彩（§5）；電池 `[bolt]` 綠（§5）；Light 主題維持 Apple 調校（§2.1）；Tinted 桌布染調（§3.1）。

---

## 11. 狀態設計（五狀態規格，供小工具組逐項對照）

每個小工具在**每個宣告尺寸**下必須處理：

| 狀態 | 規格 | 既有典範（照這個做） |
| :--- | :--- | :--- |
| **正常** | 語意色、`tabular_nums`、無硬編碼色 | `stocks` |
| **載入中** | 等待期間一律「更新中…」，逾時仍沒有資料改為「無資料」（`deskkit_sdk::DataWait`）；讀不到的單一數值顯示「--」；**不得用 0 或空值冒充** | `system-monitor`、`io-network`、`power`、`ai-usage` `Shown::Syncing` |
| **空** | 說明「為什麼是空的」（沒有硬體／尚未設定／無資料），給下一步動作 | `power` 的單一裝置（說明找不到哪一部裝置）、`launcher` 的 `render_empty` 新增提示 |
| **錯誤降級** | 保留舊資料＋標記「已 N 天未更新／無法取得」；不閃退、不空白 | `stocks`：`last_failed` →「無法取得報價」、stale →「已 N 天未更新」；`time` 行事曆的 `SyncStatus::Failed` |
| **尺寸變體** | manifest 宣告的每個尺寸都是獨立完整版面；代碼分支與 manifest 一致 | 全部 15 個（`--audit-layout --audit-strict` 檢查） |

上表規定桌面上的卡片。管理中心的預覽在沒有資料時改用標示「示意」的示意內容，規則見 `DESIGN_LANGUAGE.md` 的「誠實空狀態」。

更新頻率規則（效能面）：
- 畫面每分鐘才變 → `on_wakeup` 尾端 `host_request_wakeup(下一個整分)`。
- 內容沒變 → 回傳 `false`（比對「顯示值」而非原始值）。
- 隱藏／鎖定 → 宿主觸發 `on_suspend`，停止一切排程；解鎖 `on_resume`。

---

## 12. 動效 Tokens（`animator.rs`）

位置、大小與數值的變化是**解析臨界阻尼彈簧**（`advance`：零過衝）或受控欠阻尼（`advance_bouncy`：指定 ζ）；
只有淡入淡出、轉場、走勢圖與轉動用固定時間（下表以 ms 標示）。

| 動效 | 常數 | 值 | 語意 |
| :--- | :--- | ---: | :--- |
| 卡片進場 | `ENTRANCE_OMEGA` / `ENTRANCE_START_SCALE` | 15.0 / 0.94 | 由 94% 縮放浮現＋淡入（「浮現」不「閃現」）。啟動時依序錯開 45 ms；之後新增、改尺寸或復原的卡片同時出現 |
| 卡片退場 | `EXIT_OMEGA` | 26.0 | 移除、改尺寸、切換情境：原地淡出並縮到 94%，約 0.23 秒；先釋放沙盒，內容不重畫（`leaving.rs`） |
| 卡片滑移 | `WindowGlide::OMEGA`（`main.rs`） | 16.5 | 放開後滑到格線；只移動視窗，不重畫 |
| 桌面淡化 | `SONOMA_OMEGA` | 14.0 | 使用其他程式時卡片變淡 |
| 內容淡化 | `CONTENT_FADE` | 180 ms | 點按鈕使節點結構改變、換設定、換深淺色：新舊畫面交叉淡化，沒有改變的部分不動。每秒的資料更新不觸發 |
| 開關 | `SWITCH_OMEGA` / `KNOB_STRETCH` | 30.0 / 3 DIP | 圓鈕約 0.2 秒滑到另一邊，底色跟著變；按著時圓鈕變寬，外框不動 |
| 照片按鈕 | `CARD_HOVER_IN` / `CARD_HOVER_OUT` | 120 / 200 ms | 滑鼠移入卡片才出現的按鈕 |
| 拖移拿起 | `LIFT_OMEGA` / `LIFT_DAMPING_RATIO` / `LIFT_SCALE_DELTA` | 26.0 / 0.82（ζ）/ +0.04 | 卡片浮起靠近使用者，放開彈回 |
| 按鈕懸停 | `HOVER_OMEGA` | 34.0 | |
| 按鈕按壓下／回 | `PRESS_DOWN_OMEGA` / `PRESS_UP_OMEGA` | 60.0 / 24.0 | 下壓快、回彈慢（實體感） |
| 按壓縮小 | `PRESS_SOFT` / `PRESS_ICON`（`control_paint.rs`） | 3% / 6% | 只有兩級：有文字的鍵與底板 3%（底板每邊最多 1.5 DIP）；只有圖示的鍵、勾選圈與圖示磚 6% |
| 更新中 | `SPIN_TURN` / `CHECK_SHOWN` / `CHECK_FADE` | 1000 / 1600 / 180 ms | 更新鍵轉完整圈才停，接著短暫顯示勾號 |
| 儀表平滑 | `GAUGE_OMEGA` / `GAUGE_STEP` | 15.0 / 33 ms | 圓環、弧形、進度條、區間條（起點、終點與圓點）與滑桿；只需 ~30 fps，不鎖 VSync。滑桿拖曳時直接跟手 |
| 儀表（使用者造成的大幅變動） | `USER_CHANGE` / `BRISK_DISTANCE` | 1.5 s / 0.15 | 剛操作過，而且離目標超過 15% 時跟著垂直同步（每格至少 11 ms），接近後回到 33 ms |
| 儀表吸附／靜止 | `GAUGE_SNAP_DELTA` / `GAUGE_REST_VELOCITY` | 0.02 / 0.01 | |
| 走勢圖 | `chart_motion::SLIDE` | 360 ms | 新的一點由右邊推進來 |
| 響鈴 | `RING_EVERY` / `RING_REPEATS` | 2 s / 5 | 鬧鐘與計時響鈴時，浮起一次後再重複最多 5 次；停止、點卡片、隱藏或鎖定就不再播，也不補播 |
| 通知浮起提示 | `ATTENTION_OMEGA` / `ATTENTION_SCALE_DELTA` / `ATTENTION_LIFT` | 16.0 / 0.03 / 0.6 | ~0.6 秒來回；減少動態效果時只加深投影 |
| 堆疊目標卡 | `STACK_FEEDBACK_OMEGA` | 20.0 | 下沉＋變淡（sink 0.05 / fade 0.25） |
| 內容轉場 | `CONTENT_OUT` / `CONTENT_IN` / `CONTENT_SHIFT_DIP` | 90 ms / 210 ms / 14 DIP | 堆疊換頁：舊收起→新進入，垂直滑動 |
| 到底回彈 | `CONTENT_BOUNCE` / `BOUNCE_SHIFT_DIP` | 180 ms / 4 DIP | |
| 小工具庫卡片傾斜 | `card_tilt.rs`：`TILT_OMEGA` / `MAX_ROTATE_X_DEG` / `MAX_ROTATE_Y_DEG` / `LIFT_SCALE_DELTA` / `SETTLE_LIMIT` | 24.0 / 5.5° / 6.5° / +0.022 / 360 ms | 滑鼠停在卡片上時朝游標傾斜並浮起，投影反向位移 6 DIP、下移 8 DIP；減少動態效果與高對比改為 2 DIP 靜態外框；鍵盤焦點不傾斜 |
| 頁碼圓點 | `INDICATOR_POSITION_SPAN` | 9.0 | 最多 10 成員 |

**設計規則**：
- ω 與速度的關係：ω 越大越「俐急」；同一互動家族內（press down 60 > press up 24）維持非對稱，模擬實體。
- 減少動態效果（系統設定）：沒有位移、縮放與滑動。進場、退場與內容淡化只留淡入淡出；開關、儀表、區間條、滑桿、走勢圖與卡片滑移直接到位；通知提示只加深投影、響鈴不重複。
- 看不到的卡片（隱藏、鎖定、被擋住）不播動畫，再看到時直接是最新的樣子。
- 靜止判定：彈簧必須收斂到 `GAUGE_REST_VELOCITY` 等級才停止重繪——這是「內容沒變就不重繪」的動效側基礎。

---

## 13. Design Tokens 與 SDK 的接縫（小工具開發者唯一需要知道的）

```text
ThemePalette (theme.rs)  ──宿主──▶  卡片玻璃合成（painter.rs）
SemanticColor (common)   ──WIT──▶    小工具 only sees these
WidgetAnimator           ──宿主──▶    所有狀態轉換動效
```

- 小工具**取得**：`ctx.theme`（ThemeMode）、`ctx.accent_rgba`（單一強调色）、`SemanticColor` 列舉。
- 小工具**不取得**：玻璃參數、彈簧、字重決策——這些由宿主在繪製時套用。
- 因此「把 Design Tokens 建進 SDK」的正確落點是：
  1. `deskkit-common` 的幾何／色調常數（已存在，唯一真相）；
  2. `theme.rs` 的 `ThemePalette`（已存在）；
  3. `animator.rs` 的彈簧常數（已存在）；
  4. **本文件**作為這些常數的人類可讀規格 + 小工具側使用規則。
- 不需要新增第二套 token 系統（避免漂移）。

---

## 14. 與 Apple 原型對照表（供審視）

| Apple 概念 | DeskKit 實作 | 位置 |
| :--- | :--- | :--- |
| Liquid Glass | ≤52% 透明度玻璃模式（sheen/邊框增強） | `tone.rs`、`apply_widget_tone_with_backdrop` |
| Quiet Glass 玻璃四層 | 底色＋sheen＋漸層邊框＋陰影 | `theme.rs` `ThemePalette`、`painter.rs` 卡片路徑 |
| Vibrancy | 語意色 + 合併的文字陰影 | `resolve_text_semantic`、`glass.rs` `TextShadow` |
| Dynamic Type | 光學尺寸規則（DISPLAY_OPTICAL_MIN_SIZE、CJK 0.97） | `typography.rs` |
| SF Pro 光學字重 | `soften_weight` / `cjk_effective_weight` | `typography.rs` |
| Hero 字距（−0.02em） | `tracking_for_size` 28–36 帶 | `typography.rs` |
| 小工具進場動畫 | 0.94→1.0 彈簧浮現 | `ENTRANCE_*` |
| 堆疊（Smart Stack） | 下沉＋變淡＋90/210 ms 垂直轉場 | `STACK_*`、`CONTENT_*` |
| 高對比辅助模式 | 全不透明系統色、無陰影 | `high_contrast_from` |

---

## 15. 管理中心（原生 Win32 視窗，`manager_center.rs`）

管理中心是宿主側的設定介面：與桌面小工具卡片共用同一組 tokens（§2、§12），另有以下規則。

### 15.1 資訊架構
- 三個主要頁面（側邊欄固定列，`SYS_NAV_LABELS`）：**小工具**（小工具庫＋每個小工具的獨立設定頁）、**外觀**（主題、強調色、色調、字型、桌面與自動啟動）、**系統**（軟體更新、通知、情境、堆疊、套件、診斷與關於）。
- 小工具庫是一面圖片牆（`gallery.rs`／`gallery_paint.rs`）：一種顯示內容（套件＋模式）一張卡片，全部同一層；側邊欄的類別只篩選，
  不增加層級。頁首一個尺寸選擇（`size_picker.rs`：先選小／中／大，再選形狀；設定頁共用）套用整頁（`manager_shelf_size` 記住），沒有該尺寸的內容用最接近的。點卡片最多深入一層（各尺寸並排），
  「‹ 清單名稱」或 Esc 回到原來的捲動位置與焦點。
- 小工具設定頁的順序：預覽 → 顯示內容 → 尺寸 → 其他設定。內容的名稱與圖示只有一份（`instances::content_name`／`content_icon`）。
- 初始頁面：`initial_widget_id` 指定且存在時切到該小工具的設定頁；`@appearance` 切到外觀；其餘為小工具。
- 次要內容收進可收合群組（漸進式揭露）：情境／堆疊／通知預設收合；已安裝與自訂類別預設展開。收合時內容不繪製，但浮動復原提示與復原時限不受影響；收合狀態跨重新整理保留。

### 15.2 色彩
- `ManagerColors` 由 `ThemePalette::for_mode` 派生（`base_for_theme`）：玻璃圖層（卡片底、邊框、頂部鏡面光、邊緣陰影）與 `separator`、文字色與小工具卡片同源（§2.1）——Quiet Glass tokens 自動流進管理中心。
- 視窗與側邊欄底色是管理中心專有的版面色（維持不透明）；控制項幾何色（軌道、圓鈕等）沿用調校過的灰階。
- Windows 強調色經過對比度守門（`with_accent`）：填色上的文字 ≥4.5:1、圓鈕對軌道 ≥3:1、外框對卡片 ≥3:1。
- 高對比軌道：只用 `GetSysColor` 系統色、全部不透明；玻璃圖層（鏡面光、邊緣陰影）alpha 為 0，繪製時整層跳過。
- 硬編碼值僅限宿主 chrome（記錄在案）：視窗底、側邊欄、seg 軌道、toast、視窗邊緣高光、復原徽章（#FF9F0A/#30D158 家族）、關閉鈕紅。原生 Win32 面板（`deskkit-desktop/src/actions.rs` 錯誤文字色）在玻璃管線之外。

### 15.3 幾何與卡片
- 圓角層級：視窗 16 DIP（`MANAGER_RADIUS_DIP`）＞面板 14 DIP（`SHEET_RADIUS_DIP`）＞群組卡片 10 DIP（`CARD_RADIUS_DIP`）——同心圓角法則（§2.2）的宿主側實踐。
- 群組卡片四層：底色 → 頂部鏡面柔光（至 55% 高度淡出）→ 外緣極淡陰影髮絲線 → 內緣髮絲邊框（inset 0.5 DIP）。卡片內的分隔一律用 `separator` 語意色，不疊第二層邊框。

### 15.4 字體
- 頁面標題 16/600；群組標題與列標題 13/500；說明文字 12/400；右側數值 13/400 次要色；側邊欄列 13/400（選取時圖示改用 `badge_glyph` 白色）。

### 15.5 動效
- 入場彈簧 ω 15.0，與 `animator.rs` 的 `ENTRANCE_OMEGA` 一致（§12）；入場位移 `(1−t)·10` DIP。
- 內容淡入 α 22.0、滑入 24.0；捲動 28.0；開關 24/60。減少動態時全部直接到位，只保留淡入淡出。

### 15.6 狀態與回饋
- 零 `MessageBoxW`：錯誤與結果一律走 `status_banner`；復原受時限窗口限制。
- 五狀態（§11）同樣適用：懸停色 `accent_hover_for`（淺色底變深、深色底變亮）；選取列為強調色底＋白字；停用時 `disabled_controls()` 把文字與外框都換成停用色。

### 小對話框（`manager_center/sheet/`）

加入啟動器、新增待辦、情境名稱、類別名稱與小工具的文字輸入共用同一個面板；顏色、字型、按鈕與焦點環都取自管理中心，不另外定義。

| 項目 | 值（DIP） |
|---|---|
| 寬 × 高 | 一般 360 × 164；加入啟動器 440 × 206 |
| 圓角、內距 | 14；左右 22、上 20、下 18 |
| 欄位 | 高 30、圓角 7；取得焦點時邊改 1.5 `accent_ui` |
| 訊息行 | 永遠保留 16 高，按鈕不會因為訊息出現而移動 |
| 按鈕 | 高 24、最少寬 76；「取消」在左、主要按鈕在最右；輔助按鈕靠左 |
| 進場 | 淡入加 97% → 100%（ω15）；減少動態效果時只淡入 |
| 高對比 | 系統色、2 的實線邊、沒有投影 |

- 欄位空白或有問題時主要按鈕停用；停止打字 500 ms 後才顯示問題，修改文字就清掉。
- 沒有 ✕，點外面不會關；Esc 或「取消」關閉。同時只開一個。
- 比對圖：`DESKKIT_SHEET_OUT=<資料夾> cargo test -p deskkit-render --lib sheet::paint`。
