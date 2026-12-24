# DeskKit 設計語言規範：Quiet Glass（極簡通透毛玻璃設計系統）

> 本文件定義 DeskKit 桌面小工具、管理中心與附屬介面之統一視覺語言 **Quiet Glass**。  
> 視覺設計原則與既有文件若有衝突，一律以本文件為準；同時嚴格保留 [技術守則](./ENGINEERING_STANDARDS.md) 所定之原生架構與無障礙底線，絕不妥協。
>
> - **目標系統**：Windows 11 22H2+（主力驗證 24H2+）
> - **常駐渲染管線**：100% 原生 Direct2D + DirectComposition（`IDCompositionSurface`）+ 自模糊桌布快取
> - **介面契約**：維持 [`wit/widget.wit`](../wit/widget.wit) `@0.3.0` 不破 ABI；擴充色 Cyan (`#64D2FF`) 與 Yellow (`#FFD60A`) 由 `deskkit-render` 內建提供
> - **全模式相容**：`Dark`、`Light`、`Tinted`、`HighContrast`、Windows UI Automation（UIA）、系統「減少動態（Reduced Motion）」與系統文字縮放

---

## 1. 產品調性與核心原則（Product Tone & Core Principles）

**Quiet Glass** 的核心精神是「**安靜、通透、克制、零干擾**」：小工具是桌面的延伸材質，而非爭奪注意力的漂浮廣告板。

1. **退居專注工作之後**：以柔和低反差的霧玻璃與純白透明層級承載資訊，讓桌布色溫自然透出，不以刺眼純黑、重霓虹或高飽和彩色卡片干擾視線。
2. **原生架構不可妥協底線**：
   - **常駐桌面小工具渲染嚴禁 WebView2 / Electron**：一律由 `deskkit-render` 以 Direct2D 繪製至 `IDCompositionSurface`，幀尾單次全域 `Commit()`。
   - **絕不影響桌面圖標**：每個小工具為獨立 `WS_POPUP` 無焦點視窗（`WS_EX_NOACTIVATE`），`24 DIP` 圓角以外之透明區域於 `WM_NCHITTEST` 強制回傳 `HTTRANSPARENT`。
   - **ABI 穩定優先**：不因配色細調破壞 `wit/widget.wit@0.3.0`；語意介面維持既有 8 色，渲染層依語意情境內建 Cyan 與 Yellow 支援。
   - **全模式與無障礙平等**：`Light`、`Tinted`、`HighContrast`（系統高對比）、UIA 螢幕閱讀器、系統「減少動態」與系統文字縮放皆屬一等公民，不可因追求玻璃美感犧牲可讀性。

---

## 2. 毛玻璃材質與 Direct2D / DComp 原生映射

Quiet Glass 的光學質感以現代玻璃系統的「高飽和柔霧底圖 + 克制著色膜 + 單層內緣折射高光 + 外緣髮絲防融化陰影」構成，並 100% 映射至 DeskKit 原生 GPU 管線：

### 2.1 材質分層與原生管線對照

| 設計概念（邏輯語意） | DeskKit 原生 Direct2D / DirectComposition 實作 | 效能與降級規範 |
| :--- | :--- | :--- |
| **柔霧桌布底層**<br>`backdrop-filter: blur(28px) saturate(180%)` | 自模糊桌布快取（`wallpaper.rs`）：透過 `IDesktopWallpaper` 讀取桌布 → WIC 1/4 降採樣解碼 → Direct2D `CLSID_D2D1GaussianBlur`（等價全解析度 `blur(28px)`）+ `CLSID_D2D1Saturation`（飽和度係數 `1.8`）**單次 GPU 運算**並寫入本機磁碟快取；各小工具每幀依螢幕座標直接裁切 | 零逐幀模糊成本；動態桌布（如 Wallpaper Engine）或無法取得靜態圖檔時優雅降級至 `surface_bg_fallback` |
| **玻璃著色基底**<br>`--surface-glass` (`surface_bg`) | 疊加於模糊桌布之上的半透明純色圓角矩形；Dark 預設 **`rgba(24, 26, 34, 0.52)`**（可依桌布明暗微調 `0.45–0.58`），Light 預設高明度霧白，Tinted 混合桌布主色調 | 由使用者的「玻璃」刻度（`glass_pct` `0–100`）連續調節，見 §2.3 |
| **方向性玻璃切邊**<br>`--border-glass` (`surface_border` → `surface_border_bottom`) | `1px` (`1 DIP`) 內縮圓角垂直漸層描邊：頂部 **`rgba(255, 255, 255, 0.22)`** 平滑過渡至底部 **`rgba(255, 255, 255, 0.04)`**（模擬自然頂光切面反射） | **禁止四邊亮度均勻的實線邊框**與厚重實心彩框；HighContrast 改為不透明 `COLOR_WINDOWTEXT` 實線邊框 |
| **頂部極細內高光**<br>`inset 0 1px 0 0 rgba(255, 255, 255, 0.14)` | 卡片頂緣 `1 DIP` 內嵌極細亮線高光（`rgba(255, 255, 255, 0.14)`），取代大面積漫射霧面柔光，強化清澈玻璃切緣質感 | Light 對應微亮白緣；HighContrast 為 `0` |
| **外緣髮絲陰影**<br>`surface_edge_shadow` | 卡片外緣 `1 DIP` 極淡暗色描邊，避免淺色卡片在白亮桌布上輪廓消失 | HighContrast 為 `0` |
| **次級容器／按鈕抬升槽**<br>`--surface-elevated` | 卡片內按鈕膠囊（`button_bg`）、次級分組底槽與管理中心側邊欄圖示底槽；Dark 靜止 **`rgba(255, 255, 255, 0.08)`**、Hover **`rgba(255, 255, 255, 0.14)`**、Pressed **`rgba(255, 255, 255, 0.20)`**，搭配微弱頂部高光邊線 | Light 對應極淡中性灰三態；HighContrast 以 `COLOR_WINDOW` + `COLOR_BTNTEXT` 邊框呈現 |
| **外陰影與雙態投影**<br>`0 8px 32px rgba(0, 0, 0, 0.24)` | 靜止態採柔和外陰影 **`0 8px 32px rgba(0, 0, 0, 0.24)`**（Dark 靜止 `shadow_alpha = 0.24`、Light `~0.18`）；拖移拿起時透過 DComp Transform 微幅抬升並加深投影 | 拖移過程零重繪；HighContrast 固定 `shadow_alpha = 0.0` |

### 2.2 系統偏好降級規則

- **系統關閉透明度效果**：卡片一律以不透明（`glass_pct = 100`）繪製，不使用玻璃。
- **高對比模式（`ThemeMode::HighContrast`）**：完全停用毛玻璃透明、鏡面柔光與投影，所有色彩直接映射 Windows 系統高對比調色盤（`HighContrastPalette`），且**不受使用者色調自訂或 Sonoma 前景淡化覆寫**。

### 2.3 玻璃刻度與陰影開關

外觀頁與每個小工具的「外觀與字型」只有一個「玻璃」選擇（透明 `0`、毛玻璃 `80`、不透明 `100`）、微調滑桿、邊框與「陰影」開關（`WidgetToneConfig`）：

| 刻度 | 卡片 |
| :--- | :--- |
| `0` | 不畫模糊桌布與底色，`DirectComposition` 直接透出真正的桌面；只有一圈均勻細邊（邊框選「無」時也不畫） |
| `0–20` | 模糊桌布由無到全、底色漸增（`20` 等於舊版不透明度 `18%`） |
| `20–80` | 模糊桌布上的底色由淡到主題預設（`80` 等於舊版 `100%`） |
| `80–100` | 底色由主題預設到完全不透明 |

- **字色**：`80` 以下依卡片後方桌布的明暗整張選白字或黑字（`glass.rs`；`backdrop.rs` 保存每格桌布的最暗、平均、最亮）。只在畫面需要重畫時計算。
- **對比**：每段文字對自己後方最不利的桌布計算，目標至少 4.5:1；不足時只在該段文字周圍加中性的淡底（`painter/glass_halo.rs`，以一半解析度計算並重複使用暫存資源）。
  有意義的顏色（漲跌、降雨機率）保留色相，放在小圓角底上；圓環、進度條與服務顏色不變，以外圍的淡底取得 3:1。
- **命中測試**與透明度無關：卡片外形內一律接收點擊，圓角外 `HTTRANSPARENT`。
- **舊設定**：讀檔時換算（簡約細線→關閉陰影、霧面實色→不透明、透光→相應刻度、緞面→開啟陰影）；`glass_pct` 存在時優先。存檔時另寫最接近的 `opacity_pct` 給舊版讀；看不懂的值只影響自己那一欄。
- **換桌布**：主迴圈與管理中心開啟期間共用 `backdrop_sync.rs`；圖片可能還在寫入，更換後 4 秒再確認一次，沒有改變的螢幕沿用原本的結果。

---

## 3. 幾何、同心圓角與 4px 間距系統

所有版面幾何皆以 **DIP（裝置獨立像素）** 定義，唯一網格真相來源位於 `deskkit-common`，渲染層與視窗層僅依螢幕 DPI 等比換算。

### 3.1 網格與標準卡片尺寸

- 基礎常數：`GRID_CELL_DIP = 72.0`、`GRID_GAP_DIP = 16.0`、`GRID_MARGIN_DIP = 20.0`、`CARD_SHADOW_OUTSET_DIP = 40.0`（供投影與拿起動畫，網格對位與命中測試一律以卡片本體矩形為準）。

| 尺寸列舉 (`WidgetSize`) | 網格跨度 | 卡片本體尺寸 (DIP) | 適用資訊密度 |
| :--- | :---: | :---: | :--- |
| `Small2x2` | 2 × 2 | `160 × 160` | 單一核心指標、單圓環或精簡圖表 |
| `Medium4x2` | 4 × 2 | `336 × 160` | 雙欄對照、主指標 + 走勢圖或 2–3 筆重點列 |
| `Large4x4` | 4 × 4 | `336 × 336` | 多筆清單、週預報、多裝置電量或細項儀表 |
| `XLarge6x4` | 6 × 4 | `512 × 336` | 寬幅綜合總覽（如多核心、進階趨勢與詳情並排） |

### 3.2 同心圓角規則（Concentric Corner Radii）

遵循同心圓角公式 `R_inner = max(R_outer - padding, 8 DIP)`，確保外框與內部元件視覺弧度平行，杜絕尖角與圓角打架：

| 層級與元件 | 圓角半徑 (DIP) | 備註 |
| :--- | :---: | :--- |
| **桌面小工具卡片外框** | **`24.0`** | `CARD_CORNER_RADIUS_DIP`；D2D 繪製與 `WM_NCHITTEST` `HTTRANSPARENT` 透傳共用 |
| **卡片內嵌區塊／圖像卡片** | `12.0 – 16.0` | 依外卡片 `16 DIP` 內距同心收斂（緊貼內邊距處建議 `8–12 DIP`） |
| **標準按鈕／膠囊控制項** | `10.0 – 12.0` 或 `height / 2` | 短文字與純圖示按鈕優先採全圓膠囊 |
| **進度條與 `RangeBar`** | `height / 2` | 採全圓膠囊端點（典型高度 `4–6 DIP`） |
| **管理中心主視窗外框** | `16.0` | 由系統合成器（`Windows.UI.Composition`）裁切 |
| **管理中心側邊欄列與圖示底槽** | 列 `8.0` / 圖示槽 `7.0 – 8.0` | 維持輕盈現代感 |

### 3.3 4px 基準間距節奏（4 DIP Grid Rhythm）

所有 `padding` 與 `gap` 應對齊 `4 DIP` 倍數（微調文字行距可視實際字體指標採 `2 DIP`）：

- **`4 DIP`**：緊密關聯元素（圖示與文字標籤、數值與單位、主副標題間距）。
- **`8 DIP`**：同群組清單列、按鈕列間隔、次級區塊間距。
- **`12 DIP`**：卡片內主要內容分區間距、雙欄水平間距。
- **`16 DIP`**：**小工具最外層標準內距（`padding = 16.0`）**、相鄰小工具網格間距（`GRID_GAP_DIP`）；巢狀容器 `padding` 一律為 `0.0`。
- **`20 DIP`**：螢幕工作區安全外邊距（`GRID_MARGIN_DIP`）。
- **`24 DIP`**：大尺寸卡片主要視覺區域之呼吸留白。

---

## 4. 色彩系統：四層純白不透明度與 Apple 校準色票

### 4.1 四層純白不透明度階梯（Dark Quiet Glass 文字與結構層級）

在深色毛玻璃卡面上，嚴格以**純白搭配四層不透明度**建立視覺階層，取代不透明死灰或偏色灰（讓底層模糊桌布色溫自然滲透）；Light 模式則以深墨灰不透明度對應：

| 層級與 Token | 語意用途 | Dark 模式嚴格值 | Light 模式目標值 | HighContrast 對應 |
| :--- | :--- | :---: | :---: | :--- |
| **Primary (`--text-primary`)** | 主數字、核心數值、主要內文 | **`rgba(255, 255, 255, 0.96)`** | `rgba(0, 0, 0, 0.88)` | `COLOR_WINDOWTEXT`（不透明） |
| **Secondary (`--text-secondary`)** | 卡片標題、裝置名稱、列表項目名 | **`rgba(255, 255, 255, 0.62)`** | `rgba(60, 60, 67, 0.78)` | `COLOR_WINDOWTEXT`（不透明） |
| **Tertiary (`--text-tertiary`)** | 單位（`KB/s`、`GB`、`%` 輔助）、時間戳、次要標籤 | **`rgba(255, 255, 255, 0.38)`** | `rgba(60, 60, 67, 0.52)` | `COLOR_WINDOWTEXT`（不透明） |
| **Quaternary (`--track-neutral`)** | 所有圓環軌道底色、進度條背景；極細分隔線用 `rgba(255, 255, 255, 0.08)` | **`rgba(255, 255, 255, 0.12)`** | `rgba(60, 60, 67, 0.14)`（分隔線 `0.10`） | `COLOR_GRAYTEXT` / `COLOR_WINDOWTEXT (0.60)` |

### 4.2 Apple 校準語意色票與多主題對照表

所有小工具僅透過 `SemanticColor` 描述語意，絕不硬編碼色碼。為維持 `wit/widget.wit@0.3.0` 零破壞性變更，**Cyan** 與 **Yellow** 作為 `deskkit-render` 內建擴充色，由渲染層在對應視覺元素（如天氣圖示、溫標、網路次線與輔助圖形）自動套用。

| 色票角色 | WIT 語意 / 渲染層來源 | Dark (Quiet Glass) | Light (圖形／文字對比保護) | Tinted (桌布著色) | HighContrast (系統色) | 典型用途 |
| :--- | :--- | :---: | :---: | :---: | :---: | :--- |
| **Primary** | `SemanticColor::Primary` | **`rgba(255, 255, 255, 0.96)`** | `#000000` (`88%`) | `#FFFFFF` (`95%`) | `COLOR_WINDOWTEXT` | 主數字、核心數值 |
| **Secondary** | `SemanticColor::Secondary` | **`rgba(255, 255, 255, 0.62)`** | `#3C3C43` (`78%`) | `#FFFFFF` (`66%`) | `COLOR_WINDOWTEXT` | 卡片標題、裝置名稱、列表項目名 |
| **Tertiary** | `SemanticColor::Tertiary` | **`rgba(255, 255, 255, 0.38)`** | `#3C3C43` (`52%`) | `#FFFFFF` (`44%`) | `COLOR_WINDOWTEXT` | 單位（`KB/s`/`GB`）、時間戳、次要標籤 |
| **Accent (Blue)** | `SemanticColor::Accent` | **`#0A84FF`**（漸層高光可搭 **`#5AC8FA`**） | **`#007AFF`** | 高明度柔白藍 | `COLOR_HIGHLIGHT` | 主要進度、CPU、重點操作 |
| **Success (Green)** | `SemanticColor::Success` | **`#30D158`** | **`#34C759`**（小字壓暗至 `~#248A3D`） | 柔和薄荷白 | `COLOR_HIGHLIGHT` | 正常狀態、電量充足、健康 |
| **Warning (Orange)** | `SemanticColor::Warning` | **`#FF9F0A`** | **`#FF9500`**（小字壓暗至 `~#9E5A00`） | 柔和暖杏白 | `COLOR_HOTLIGHT` | 警戒、中高負載、溫暖氣溫 |
| **Danger (Red)** | `SemanticColor::Danger` | **`#FF453A`** | **`#FF3B30`**（小字壓暗至 `~#D70015`） | 柔和淡珊瑚白 | `COLOR_HOTLIGHT` | 高負載、低電量、異常警示 |
| **Purple** | `SemanticColor::Purple` | **`#BF5AF2`** | **`#AF52DE`**（小字壓暗） | 柔和淡薰衣草白 | `COLOR_HIGHLIGHT` | 記憶體／第二序列、媒體點綴 |
| **Water** | `SemanticColor::Water` | **`#5CB0FF`** | **`#0066CC`** | 柔和淡藍白 | `COLOR_HIGHLIGHT` | 降雨機率、濕度（圖示與小字同色，對卡面至少 4.5:1；不受強調色影響） |
| **Cyan** *(內建)* | `deskkit-render` 內建 | **`#64D2FF`** | **`#32ADE6`**（小字壓暗） | 柔和冰藍白 | `COLOR_HIGHLIGHT` | 下載次線、冷色溫標、雨滴／風線 |
| **Yellow** *(內建)* | `deskkit-render` 內建 | **`#FFD60A`** | **`#FFCC00`**（圖示加柔邊／文字壓暗） | 柔和暖黃白 | `COLOR_HOTLIGHT` | 太陽圖示、閃電、中等暖溫標 |

> **對比度紅線**：
> - `Light` 模式下語意綠／橘／紅／紫作為小字時，由 `ThemePalette::resolve_text_semantic` 自動壓暗以滿足可讀性（圖形仍維持鮮明原色）。
> - `HighContrast` 模式下（含高對比黑與高對比白），主文字對比度必須 `>= 7.0:1`，強調色、進度條與邊框對比度必須 `>= 3.0:1`（由 `verify_high_contrast_palettes()` 自動驗證）。

---

## 5. 字體排版與數字紀律（Typography & `tabular-nums`）

1. **字族與渲染品質**：
   - 預設採用 Windows 原生無襯線系統字族（`Segoe UI Variable` / 繁體中文回落 `Microsoft JhengHei UI`），並支援使用者透過管理中心匯入免安裝開源字型（`FP-29b`）。
   - 文字繪製固定採 DirectWrite 灰階反鋸齒（`D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`），搭配 `soften_weight` 避免細小字級在透明玻璃上產生過粗毛邊。
2. **字級與字重刻度（DIP）**：

| 階層 | 字級 (DIP) | 建議字重與字距 | 建議語意色 Token | 使用場景 |
| :--- | :---: | :---: | :--- | :--- |
| **Hero Metric（主數字）** | **`28 – 36`**（單焦點時鐘／月曆可延伸至 `40 – 52`） | `500 – 600`、字距 **`-0.02em`** | `Primary` (`--text-primary`) | 卡片核心指標、雙欄主值與大尺寸單焦點數據 |
| **圓環／重點數值** | `16 – 22` | `600` | `Primary` (`--text-primary`) | `RingGauge` 中央數值（或省略交由引擎依直徑推算）、子區塊數字 |
| **Card Title（卡片標題）** | **`13 – 14`** | `600` | **`Secondary` (`--text-secondary`)** | 小工具左上角標題（克制退居主數字之後） |
| **List / Body（列表與內文）** | **`13`** | `400 – 500` | `Primary` / `Secondary` | 裝置名稱、清單項目名、行程與主要敘述 |
| **Caption / Unit（說明與單位）** | **`11 – 12`** | `400 – 500` | **`Tertiary` (`--text-tertiary`)** | 單位（`KB/s`、`GB`）、時間戳、次要補充標籤 |
| **微標籤／刻度** | `10 – 11` | `500` | `Tertiary` (`--text-tertiary`) | 座標軸刻度、極簡輔助標註 |

3. **強制等寬數字（`tabular-nums`）**：
   - 凡屬即時或週期變動之數字（百分比、時鐘、倒數、網速、流量、溫度、股價、記憶體容量），**一律設定 `tabular_nums: true`**（底層啟用 `DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES` / `tnum`），杜絕數字跳動造成的左右晃動。
4. **溢位與系統文字縮放**：
   - 可能超長的單行文字（曲目、裝置名、事件標題）一律開啟 `ellipsis: true`，以省略號收尾而不破壞列高。
   - 排版須透過 Taffy + `IDWriteTextLayout::GetMetrics` 真實量測，並支援 Windows 系統文字縮放設定，不可出現文字重疊或核心數值被裁切。

---

## 6. 圖示系統（Iconography）

1. **統一線性向量標準**：
   - 全系統圖示均以 Direct2D 向量路徑繪製（`icons.rs`），統一採用圓頭端點（`D2D1_CAP_STYLE_ROUND`）與圓角銜接（`D2D1_LINE_JOIN_ROUND`）。
   - **基準描邊寬度：`1.5 – 1.75 DIP`**（在標準 `14–20 DIP` 圖示尺寸下呈現俐落輕盈線條；特小或特大尺寸按比例微調以維持視覺均勻）。
   - **嚴禁使用系統 Emoji** 充當介面圖示（避免跨版本彩繪風格不統一、基線偏移與高對比失效）。
2. **環內純白剪影與清單單色小圖示**：
   - **環內純白剪影（In-Ring White Silhouette）**：當裝置或指標圖示置於 `RingGauge` / `ArcGauge` 中央時（例如電池、無線滑鼠、鍵盤、耳機、主機），圖示一律採用純白單色剪影 **`rgba(255, 255, 255, 0.9)`**（Light 模式為深墨單色，HighContrast 為 `COLOR_WINDOWTEXT`），由外圈進度弧承載語意色彩，避免中心與圓環色塊打架。
   - **清單小圖示**：卡片內列表與標題旁小圖示一律使用**單色微透明白**（`--text-secondary` `0.62` 或 `--text-tertiary` `0.38`），**嚴禁使用彩色描邊或套用亮色實心圓底徽章**。
3. **分層多色天氣圖示（Layered Weather Icons）**：
   - 天氣圖示屬於少數允許語意分層著色的圖示家族，直接使用 `deskkit-render` 內建色票（不需更動 WIT）：
     - **太陽／晴天**：核心與光芒採 `Yellow (#FFD60A)`（Light 模式自動加深確保白底清晰）。
     - **雲層**：採半透明純白分層疊加（前雲實、後雲淡），在 Light 模式轉為柔和冷灰帶微高光。
     - **雨滴／陣雨／雪花／微風**：採 `Cyan (#64D2FF)`（Light 模式 `#32ADE6`）。
     - **雷陣雨閃電**：採 `Yellow (#FFD60A)` 疊於深雲下緣。
     - **HighContrast 模式**：自動簡化為單色系統前景線條。
4. **按鈕與行內圖示規範**：
   - 按鈕支援三種克制樣式：`Standard`（微透明玻璃膠囊）、`:primary`（強調色實心膠囊 + 白字白圖示，僅限單一首要動作）、`:plain`（無底槽純圖示，適用於媒體播放控制等次要操作）。
   - 行內圖示標記（如 `[cpu]`、`[clock]`）僅為視覺輔助；必要語意仍須以文字或 `accessible-label` 供螢幕閱讀器識別。

---

## 7. 數據視覺化：薄圓環、中性底軌與平滑漸層折線圖

1. **薄圓環與弧形儀表（`RingGauge` / `ArcGauge` / `*Styled`）**：
   - **薄環比例**：線寬嚴格維持於圓環直徑之 **`8%–10%`**（例如直徑 `72px` → 線寬 `6–7px`），搭配圓頭端點（`Round Cap`），避免厚重甜甜圈壓迫感；小工具必要時可透過 `with_stroke_width` / `with_value_font_size` 在此比例內微調。
   - **中性白底軌（`--track-neutral`）**：圓環與進度條底軌在 Dark 模式嚴格採用 **`rgba(255, 255, 255, 0.12)`**（Light 模式為低不透明度中性灰），**嚴禁使用高飽和深色／同色重底軌**填滿未達區間，確保視覺焦點集中於實際數值弧段。
   - **高對比模式**：進度條與圓環底軌改以清楚之實線邊框軌道繪製，確保無色彩辨識依賴。
2. **平滑漸層折線圖（`Sparkline` / `SparklineStyled`）**：
   - **平滑曲線**：以平滑三次貝茲曲線連接採樣點（取代尖銳鋸齒多邊形），線寬約 `1.75–2.0 DIP`。
   - **垂直漸層面積填充**：主折線下方填以語意色垂直漸層，由頂部 **`opacity: 0.22`** 平滑過渡至底部 **`0.0`**，營造通透光學感而非不透明色塊。
   - **雙線對照與參考格線**：雙線場景（如網路下載／上傳）以清晰互補色區分（例如 `Accent` / `Cyan` 搭配 `Purple` / `Success`）；水平參考格線（`grid_lines`：`0` / `2` / `3`）採極淡 `rgba(255, 255, 255, 0.08)` 髮絲線，不搶折線焦點。
3. **進度條與溫度區間條（`ProgressBar` / `RangeBar`）**：
   - 單純進度條高度 `4–6 DIP`、全圓膠囊端點、中性底軌 `rgba(255, 255, 255, 0.12)`。
   - `RangeBar` 以全週溫域為共同座標繪製連續漸層膠囊（冷藍／Cyan → 綠 → 暖黃／橘 → 紅），今日目前數值以帶外描邊之純白圓點（`marker`）標示，確保在任何漸層位置皆清晰可讀。

---

## 8. 資訊減法與硬體名稱清洗

### 8.1 資訊減法原則（Information Subtraction）

- **一張卡片講一件事**：不要把多張儀表板硬塞進單一卡片。
- **留白保護（Breathing Room）**：卡片內實質視覺內容佔比應 **≤ 卡片面積 `65%`**（保留至少 `35%` 通透留白，以月曆組件之寬裕呼吸感作為視覺基準）。
- **移除重複狀態字**：數值與語意色已能一眼傳達狀態時，不再堆砌冗餘描述（例如綠色 `95%` 電量進度條不再重複顯示「電量正常」）。
- **尺寸分級**：
  - `2×2`：呈現 **1 個核心數字**（或 1 個核心圓環／圖表）+ 極簡標題與 1 行補充；嚴禁多欄表格。
  - `4×2`：最多兩個並排資訊焦點（如「左側主指標 + 右側歷史走勢」或雙欄數值）。
  - `4×4` / `6×4`：用於展示同主題之縱深細節（如 5 日預報、多核心柱狀／清單、多無線裝置電量），而非混搭無關功能。
- **誠實空狀態**：沒有該硬體（如桌機無電池）、驅動未回報溫度或尚未同步時，顯示簡短明確的空狀態（如「無電池」、「尚無資料」、「—」），**嚴禁以假數據或推測值填補**。
- **管理中心的預覽是唯一的例外**：小工具庫與設定頁的預覽在沒有任何真實資料時改畫固定的示意內容，並由管理中心在圖片外標示「示意」（朗讀名稱也包含）；真實資料一到就換回即時預覽。有沒有資料看宿主手上的資料，不看畫面文字。示意內容只存在於暫時的預覽沙盒，不寫入設定、快取或帳號，不連網、不發通知，也不出現在桌面上（包括從小工具庫拖出時的圖片）。需要登入的服務，設定頁的「帳號」仍寫明要登入。實作見 `sample_previews.rs`。

### 8.2 硬體與裝置名稱清洗規則（Hardware Name Sanitization）

系統 API 回傳之硬體名稱常包含大量商標、連線模式括號與冗餘詞彙，在有限卡片寬度下必須先清洗再顯示：

| 類別 | 原始系統字串範例 | 清洗後顯示規範 | 清洗規則 |
| :--- | :--- | :--- | :--- |
| **顯示卡 (GPU)** | `NVIDIA GeForce RTX 4080 SUPER` | `RTX 4080 SUPER` | 移除 `(R)`/`(TM)`/`®`/`™`，省略 `NVIDIA GeForce`、`AMD Radeon`、`Intel` 等冗長品牌前綴與尾端 `Graphics` |
| **處理器 (CPU)** | `AMD Ryzen 9 7950X 16-Core Processor` | `Ryzen 9 7950X` | 移除 `(R)`/`(TM)`、尾端 `N-Core Processor` / `CPU @ X.XXGHz` |
| **處理器 (Intel)** | `13th Gen Intel(R) Core(TM) i7-13700K` | `Core i7-13700K` | 移除世代前綴與商標字元，保留核心型號 |
| **外設連線括號** | `Rapoo VT9 PRO (USB cable)` | `Rapoo VT9 PRO` | 移除括號內之連線方式尾綴（如 `(USB cable)`、`(2.4GHz)`、`(Bluetooth)` 等） |
| **網卡／無線裝置** | `Logitech MX Master 3S Wireless Mouse #2` | `MX Master 3S` | 移除 `Wireless`、`Bluetooth`、`Adapter`、`Controller`、`HID` 及重複裝置序號 `#2`，壓縮多餘空白 |

---

## 9. 嚴格禁止事項（Strict Prohibitions / Anti-Patterns）

以下做法一律視為違反設計規範，於設計檢視或 PR 審查時直接退回：

1. **禁止霓虹發光與電競彩框**：嚴禁外發光（Glow）、RGB 彩虹描邊、重飽和彩色卡片底色或過度厚重陰影。
2. **禁止死板純黑／不透明灰底**：一般主題下禁止使用不透明 `#000000` 或無通透層次的平面純灰卡片（`HighContrast` 模式與無桌布降級除外）。
3. **禁止 Emoji 充當 UI 圖示**：所有狀態、裝置、媒體、天氣圖示皆須使用內建向量圖示。
4. **禁止跳動非等寬數字與失控換行**：變動數字未設 `tabular_nums: true`，或未開 `ellipsis: true` 導致標題折行擠壓版面。
5. **禁止未清洗的硬體長字串**：直接將含 `(R)` / `(TM)` / `16-Core Processor` 的原始 WMI/DXGI 字串塞入窄版標題。
6. **禁止以純顏色表達唯一狀態**：警戒、錯誤、連線狀態必須同時搭配文字、數值或圖示，並提供完整 `accessible-label`。
7. **禁止破壞原生效能與桌面底線**：常駐小工具嚴禁導入 WebView2、嚴禁破壞 `24 DIP` 圓角 `HTTRANSPARENT` 透傳、嚴禁搶奪前景焦點。
8. **禁止污染高對比無障礙**：`HighContrast` 模式下禁止任何毛玻璃半透明殘留、自訂色調覆寫或 Sonoma 前景淡化。

---

## 10. 管理中心與附屬 Chrome 規範（Manager Center & Auxiliary Chrome）

管理中心（設定視窗）、小工具庫與待辦輸入框屬**非常駐 UI**（按需建立、共用 `SharedGpuDevice`、關閉即釋放所有視窗與繪圖表面），視覺同樣遵循 Quiet Glass 克制美學：

1. **側邊欄與小工具庫圖示：Quiet Glass 克制風格**：
   - 側邊欄與小工具庫清單項目的圖示容器**禁止使用高飽和彩色實心圓角方塊**（避免長清單出現雜亂糖果色塊）。
   - 統一改採 **微透明玻璃底槽（`--surface-elevated`，圓角 `7–8 DIP`，帶極細內微光邊框）+ 單色純白線性向量圖示**（Light 模式為極淡中性灰玻璃底槽 + 深墨單色線性圖示；選中列時略為提亮底槽並以克制邊框與字重辨識）。
   - `manifest.toml` 的 `accent_color` 欄位保持向下相容，不作為強制高飽和實心方塊底色渲染。
2. **視窗與控制項細節**：
   - 視窗外框 `16 DIP` 圓角與進出場縮放交由 `Windows.UI.Composition` 合成器執行。
   - 開關、分段控制器、側邊欄選中指示採按需彈簧微動效，收斂即停止計時器；偵測到系統開啟「**減少動態（Reduced Motion）**」時一律改為即時狀態切換，停用縮放與彈簧動畫。
3. **互動與無障礙一致性**：
   - 支援完整鍵盤導覽（`Tab` / 方向鍵 / `Home` / `End` / `Enter` / `Esc`）與清晰焦點環（`focus_ring`），並暴露完整 UIA 樹。
   - 第三方套件安裝同意面板預設按鈕一律為「**取消**」（`Enter` 與 `Esc` 皆取消），權限以白話列出、高風險權限明確標記。

---

## 11. 交付前品質關卡（Pre-Delivery QA Gate）

凡涉及渲染層、管理中心或官方小工具的視覺與版面異動，交付前必須逐項通過以下關卡：

### 11.1 Quiet Glass 核心視覺 6 項強制核對

- [ ] **1. 材質與方向性高光邊框**：確認自模糊桌布已套用 `blur(28px) saturate(180%)`（`CLSID_D2D1GaussianBlur` + `CLSID_D2D1Saturation(1.8)`），卡片採用上亮下暗方向性漸層切邊（`rgba(255, 255, 255, 0.22)` → `rgba(255, 255, 255, 0.04)`）與頂部極細內高光（`inset 0 1px 0 0 rgba(255, 255, 255, 0.14)`），無四邊均勻實線框。
- [ ] **2. 等寬數字紀律（`tabular-nums`）**：所有動態更新數值皆啟用 `tabular_nums: true`（`DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES`），零水平跳動。
- [ ] **3. 三層純白文字不透明度區分**：Dark 模式嚴格呈現主數值 `0.96`（`--text-primary`）、標題與裝置名 `0.62`（`--text-secondary`）、單位與時間戳 `0.38`（`--text-tertiary`）之清晰層級。
- [ ] **4. 圖示克制與線寬一致**：無彩色描邊、無亮色實心圓底徽章、無系統 Emoji；線性向量圖示統一 `1.5–1.75 DIP`，環內剪影為純白 `rgba(255, 255, 255, 0.9)`，清單小圖示採單色微透明白。
- [ ] **5. 薄圓環與中性白底軌**：圓環線寬輕盈（直徑 `8%–10%`），底軌統一採中性白 `rgba(255, 255, 255, 0.12)`，嚴禁高飽和同色深底軌。
- [ ] **6. 平滑漸層折線圖**：走勢圖採平滑貝茲曲線並搭配頂部 `opacity: 0.22` 平滑過渡至底部 `0.0` 之垂直漸層面積填充。

### 11.2 工程、多主題與無障礙驗收關卡

- [ ] **靜態與單元測試全綠**：
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`（含 `verify_high_contrast_palettes()` 與 WARP 離屏渲染測試）
- [ ] **排版與多 DPI 稽核無跑版**：
  - `deskkit-app --packages-dir <dist> --dry-run` 零 `FAULTS`，且單次 `on_render` 遠低於 50 ms 與 512 節點上限
  - `deskkit-app --packages-dir <dist> --audit-layout <輸出目錄>` 在所有宣告尺寸與 100%–300% 縮放比下零跑版，並人工目視檢視輸出 PNG（確認內容留白保護 ≤ `65%` 面積、無重複狀態字、硬體與外設名稱已清洗）
- [ ] **四主題與無障礙實機檢驗**：
  - `Dark`（Quiet Glass 預設）、`Light`（文字對比壓暗正常）、`Tinted`（桌布取色柔和）、`HighContrast`（黑／白系統高對比零半透明、主字 `>= 7.0:1`、圖形/邊框 `>= 3.0:1`）
  - 系統「減少動態」停用動畫；系統「關閉透明度」與無桌布時降級清晰；Narrator / NVDA 可正確朗讀卡片摘要與按鈕
- [ ] **桌面零干擾與效能 SLA**：
  - `24 DIP` 圓角外透明角落點擊與框選完全透傳至桌面圖標（`HTTRANSPARENT`）
  - 10 個基準小工具 WASM AOT 待機 CPU `< 0.3%`、Private Bytes `< 38 MB`、全螢幕休眠 `0.0%`
