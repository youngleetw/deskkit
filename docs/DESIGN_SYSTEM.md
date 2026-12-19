# DeskKit Design System — Apple 級桌面小工具設計與開發手冊（UI/UX 組交付）

> 產出日期：2026-12-19。本手冊是 DeskKit 的實作級設計規格：每一項原則都對應到 `crates/deskkit-render/src/theme.rs`、
> `animator.rs`、`typography.rs`、`layout.rs` 與 `deskkit-common` 中**已存在的常數或程式碼路徑**，不是抽象形容詞。
> 目標讀者：小工具開發者（第 2、8、9 節）與宿主渲染實作者（第 3–7 節）。
> 設計基準：Apple macOS Sonoma／iOS 17+ 的小工具視覺語言（Liquid Glass、Vibrancy、Dynamic Type），
> 實現在 Windows 11 的 D2D + DirectComposition 管線上。

---

## 1. 設計原則（五條，全部可驗證）

1. **卡片是玻璃，不是貼紙。** 每張卡片是一層半透明材質：底色、頂緣高光、邊框、底部陰影四層疊出「厚度」。
   實作：`ThemePalette` 的 `surface_bg` / `surface_top_sheen` / `surface_border` / `surface_edge_shadow` / `shadow_alpha` 五個欄位（`theme.rs`），缺一層就會「扁」。
2. **內容比卡片重要。** 卡片底透明度介於 18–86%，但文字對比度靠語意色自動加深（`resolve_text_semantic`），不靠加大字級。
3. **狀態用動線表達，不用圖示堆疊。** 所有狀態轉換走彈簧（零過衝或受控過衝），見第 6 節參數表。
4. **四種尺寸是四種版面，不是縮放。** 每個宣告尺寸都必須是獨立完整的版面（`WIDGET_DEVELOPMENT.md` §6.8），通過 `--audit-layout`。
5. **小工具只說語意，不說顏色。** 小工具回傳 `SemanticColor::*` 與節點樹；深色、淺色、 tinted、高對比、玻璃_boost 全部由宿主決定（`WIDGET_DEVELOPMENT.md` §6.9）。實測：22 個官方小工具零硬編碼 RGB。

---

## 2. 幾何與尺寸 Tokens（`deskkit-common/src/lib.rs`，單一真相）

| Token | 值（DIP） | 常數 | 用途 |
| :--- | ---: | :--- | :--- |
| 網格單元 | 72 | `GRID_CELL_DIP` | 所有尺寸的推導基底 |
| 網格間距 | 16 | `GRID_GAP_DIP` | 卡片與卡片、卡片與邊 |
| 桌面邊距 | 20 | `GRID_MARGIN_DIP` | 安全區 |
| **卡片圓角** | **24** | `CARD_CORNER_RADIUS_DIP` | 唯一圓角值（DWM `DWMWCP_ROUND` 約 8px 與此衝突，故玻璃邊緣自繪，見 `ENGINEERING_STANDARDS.md` §4.1） |
| 陰影外擴 | 40 | `CARD_SHADOW_OUTSET_DIP` | 投影暈開範圍 |

卡片尺寸公式：`n × 72 + (n − 1) × 16`（`WidgetSize::dip_dimensions`，`lib.rs:372–377`）：

| 尺寸 | 格數 | DIP |
| :--- | :--- | :--- |
| Small 2×2 | 2×2 | 160×160 |
| Medium 4×2 | 4×2 | 336×160 |
| Large 4×4 | 4×4 | 336×336 |
| XLarge 6×4 | 6×4 | 512×336 |

**小工具內部間距建議**（與 Apple 小工具內距一致）：最外層內距 16 DIP；群組間距 8–12 DIP；圖示與文字間距 6–8 DIP。

---

## 3. 色彩 Tokens（`theme.rs` `ThemePalette::for_mode_with_tint`）

### 3.1 語意色（四模式通用名称、各模式數值）

| SemanticColor | Light（RGB, α） | Dark（RGB, α） | 十六進位（Dark 近似） |
| :--- | :--- | :--- | :--- |
| `primary` | 黑 0.88 | 白 0.96 | #FFFFFF f2 |
| `secondary` | (0.235,0.235,0.263) 0.78 | (0.92,0.92,0.96) 0.64 | #EAEAF5 |
| `tertiary` | 同 secondary ×0.52 α | 同 ×0.42 α | — |
| `accent` | (0,0.478,1.0) | (0.039,0.518,1.0) | #0A84FF |
| `success` | (0.204,0.78,0.349) | (0.188,0.82,0.345) | #30D158 |
| `warning` | (1.0,0.584,0.0) | (1.0,0.624,0.039) | #FF9F0A |
| `danger` | (1.0,0.231,0.188) | (1.0,0.271,0.227) | #FF453A |
| `purple` | (0.686,0.322,0.871) | (0.749,0.353,0.949) | #BF5AF2 |

（以上為 Apple 系統色在深色模式的標準值；Light 模式的精確 α 與 RGB 以 `theme.rs:64–360` 為準。）

### 3.2 玻璃表面（卡片底、高光、邊框、陰影）

| 層 | Light | Dark | Tinted | 說明 |
| :--- | :--- | :--- | :--- | :--- |
| `surface_bg` | (0.985,0.988,0.995) **α=0.86** | (0.11,0.114,0.128) **α=0.84** | 桌布色調基 ×0.35+0.08/0.10，**α=0.50** | 卡片底；tinted 預設基色 (0.13,0.145,0.19) |
| 備用底（無自模糊快取時） | 同上 α=0.90 | 同上 α=0.88 | — | 動態桌布無法快取時的降級 |
| `surface_top_sheen` | 白 α=0.14 | 白 α=0.075 | — | 頂緣 1–2 DIP 高光帶 |
| `surface_border` | 白 α=0.82 | 白 α=0.18 | — | 1 DIP 邊框；底邊另減為 α=0.44／0.06（光從上方來） |
| `surface_edge_shadow` | 黑 α=0.05 | 黑 α=0.36 | — | 內緣暗邊，製造厚度 |
| `shadow_alpha` | 0.18 | 0.30 | — | 外投影 |
| `separator` | (0.235,0.235,0.263) α=0.14 | 白 α=0.11 | — | 分隔線 |
| 按鈕底／Hover／Pressed | 灰 α=0.12／0.22／0.32 | 白 α=0.12／0.20／0.30 | — | 三態 |
| `gauge_track` | α=0.16 | 白 α=0.13 | tint α=0.28 | 儀表軌道 |

### 3.3 透明度與 Liquid Glass（`tone.rs` + `apply_widget_tone_with_backdrop`）

- 使用者卡片透明度 18–100%（`MIN_CARD_OPACITY_PCT = 18`），**單調映射**到實際底 α：深/淺色 0.13–base，tinted 0.12–0.50。
- **`LIQUID_GLASS_THRESHOLD_PCT = 52`**：透明度 ≤52% 進入 Liquid Glass 模式，宿主自動：
  - 邊框高光 +0.55 混合、頂緣 sheen +0.50（玻璃感強化）；
  - 次要文字 α 拉高至 ≥0.76（低透明度下保持可讀）；
  - `text_shadow_alpha = glass_boost × 0.24` —— **零模糊_shader_的可讀性手段**：不用昂貴模糊，用文字陰影維持對比。
- 高對比模式（`high_contrast_from`）：全部不透明、`surface_bg` = 系統 COLOR_WINDOW α=0.96、邊框 = WINDOWTEXT、**關閉 sheen 與陰影**。

### 3.4 語意色對比補償（`resolve_text_semantic`，Light 底自動加深）

| 色 | 加深係數 | 結果 |
| :--- | :--- | :--- |
| success | ×(0.70,0.70,0.70) | 深綠 |
| warning | ×(0.62,0.62,0.60) | ≈#9E5A00 深琥珀 |
| danger | ×(0.84,0.30,0.45) | 深紅 |
| purple | ×(0.78,0.78,0.78) | 深紫 |

（原列於此表的 `highlight_tint`（每通道 +0.18）已於 Wave 12 死碼清理刪除——`resolve_text_semantic` 從不呼叫它。）

**開發者規則**：在 Light 模式寫 `SemanticColor::Warning` 不需要自己調暗——宿主會做。反過來說，小工具**不要**自己從 `ctx.accent_rgba` 反推其他顏色。

---

## 4. 字體（`typography.rs` + `layout.rs`）

| 階層 | 字級（DIP） | 字重 | 對應 |
| :--- | :--- | :--- | :--- |
| 標題（卡片名稱） | 13 | Medium（宿主處理） | `WIDGET_DEVELOPMENT.md` §6.10 |
| 說明文字 | 11–12 | Regular | 同上 |
| **主數字（hero）** | **40–52** | **540**（`HERO_DATA_WEIGHT`，`layout.rs:24`） | 24–64 DIP、數字開頭、非時間/溫度的自動升重 |
| 小計數字下限 | 16 | — | `COUNTER_MIN_FONT` |

光學規則（Apple 的「光學尺寸」概念的實作）：
- `DISPLAY_OPTICAL_MIN_SIZE = 20.0`：小於 20 DIP 的字不用顯示字距處理。
- **CJK 光學縮放 `CJK_OPTICAL_SCALE = 0.97`**：中文字形視覺體積大於拉丁字，自動乘 0.97 補償。
- **CJK 字重軟化 `soften_weight`／`cjk_effective_weight`**：CJK 沒有 Medium 真字重時，以光學手段模擬，不硬選錯誤字重。
- 時間（含「:」）與溫度（含「°」）維持原字重——Apple 的時鐘與氣溫巨字也是細字（`layout.rs:29–30` 註解）。
- 滾動數字開 `tabular_nums`；可能過長的文字開 `ellipsis`（收縮權重 `TEXT_ELLIPSIS_SHRINK = 1000.0`，`layout.rs:17`）。

---

## 5. 玻璃管線在 Windows 的落地決策（`ENGINEERING_STANDARDS.md` §4.1 摘要）

| 方案 | 結論 | 原因 |
| :--- | :--- | :--- |
| DWM Acrylic／Mica | **不使用** | `WS_EX_NOACTIVATE` 視窗上降級；`DWMWCP_ROUND` 約 8px 與 24 DIP 圓角衝突 |
| 自模糊桌布快取 | **採用** | `WallpaperBlurCache`：WIC 1/4 降採樣 + D2D Gaussian Blur，桌布變更時算一次、磁碟快取，熱啟動 < 2 ms |
| 動態桌布 | 降級 | 無法快取 → 半透明備用底（α=0.90/0.88，見 §3.2） |

對小工具開發者：這層完全透明——你只需要回傳 `UiNode`，玻璃由宿主合成。

---

## 6. 動效 Tokens（`animator.rs`，全部為解析彈簧）

所有動畫是**解析臨界阻尼彈簧**（`advance`：零過衝）或受控欠阻尼（`advance_bouncy`：指定 ζ），非關鍵幀、非贝塞尔曲線。

| 動效 | 常數 | 值 | 語意 |
| :--- | :--- | ---: | :--- |
| 卡片進場 | `ENTRANCE_OMEGA` / `ENTRANCE_START_SCALE` | 15.0 / 0.94 | 由 94% 縮放浮現＋淡入（「浮現」不「閃現」） |
| 拖移拿起 | `LIFT_OMEGA` / `LIFT_DAMPING_RATIO` / `LIFT_SCALE_DELTA` | 26.0 / 0.82（ζ）/ +0.04 | 卡片浮起靠近使用者，放開彈回 |
| 按鈕懸停 | `HOVER_OMEGA` | 34.0 | |
| 按鈕按壓下／回 | `PRESS_DOWN_OMEGA` / `PRESS_UP_OMEGA` | 60.0 / 24.0 | 下壓快、回彈慢（實體感） |
| 儀表平滑 | `GAUGE_OMEGA` / `GAUGE_STEP` | 15.0 / 33 ms | 儀表只需 ~30 fps，不鎖 VSync |
| 儀表吸附／靜止 | `GAUGE_SNAP_DELTA` / `GAUGE_REST_VELOCITY` | 0.02 / 0.01 | |
| 通知浮起提示 | `ATTENTION_OMEGA` / `ATTENTION_SCALE_DELTA` / `ATTENTION_LIFT` | 16.0 / 0.03 / 0.6 | ~0.6 秒來回；減少動態效果時只加深投影 |
| 堆疊目標卡 | `STACK_FEEDBACK_OMEGA` | 20.0 | 下沉＋變淡（sink 0.05 / fade 0.25） |
| 內容轉場 | `CONTENT_OUT` / `CONTENT_IN` / `CONTENT_SHIFT_DIP` | 90 ms / 210 ms / 14 DIP | 堆疊換頁：舊收起→新進入，垂直滑動 |
| 到底回彈 | `CONTENT_BOUNCE` / `BOUNCE_SHIFT_DIP` | 180 ms / 4 DIP | |
| 頁碼圓點 | `INDICATOR_POSITION_SPAN` | 9.0 | 最多 10 成員 |

**設計規則**：
- ω 與速度的關係：ω 越大越「俐急」；同一互動家族內（press down 60 > press up 24）維持非對稱，模擬實體。
- 減少動態效果（高對比／系統設定）：進場縮放降為純淡入；attention 只加深投影。實作在 `WidgetAnimator` 的 `new_with_entrance(false)` 路徑。
- 靜止判定：彈簧必須收斂到 `GAUGE_REST_VELOCITY` 等級才停止重繪——這是「內容沒變就不重繪」的動效側基礎。

---

## 7. 狀態設計（五狀態規格，供小工具組逐項對照）

每個小工具在**每個宣告尺寸**下必須處理：

| 狀態 | 規格 | 既有典範（照這個做） |
| :--- | :--- | :--- |
| **正常** | 語意色、`tabular_nums`、無硬編碼色 | `stocks` |
| **載入中** | 明確的「等待資料」或進度指示；**不得用 0 或空值冒充** | `cpu-cores`「等待資料」(`:147`)、`memory`「等待資料」+「--」(`:141–154`)、`ai-usage` `Shown::Syncing` (`:63`) |
| **空** | 說明「為什麼是空的」（沒有硬體／尚未設定／無資料），給下一步動作 | `device-battery` 的 `EmptyReason` 三分支 (`:164–244`)、`launcher` 的 `render_empty` 新增提示 (`:183–203`) |
| **錯誤降級** | 保留舊資料＋標記「已 N 天未更新／無法取得」；不閃退、不空白 | `stocks`：`last_failed` →「無法取得報價」、stale →「已 N 天未更新」(`:636–642`)；`calendar` 的 `SyncStatus::Failed` |
| **尺寸變體** | manifest 宣告的每個尺寸都是獨立完整版面；代碼分支與 manifest 一致 | 全部 22 個（實測一致） |

更新頻率規則（效能面）：
- 畫面每分鐘才變 → `on_wakeup` 尾端 `host_request_wakeup(下一個整分)`。
- 內容沒變 → 回傳 `false`（比對「顯示值」而非原始值）。
- 隱藏／鎖定 → 宿主觸發 `on_suspend`，停止一切排程；解鎖 `on_resume`。

---

## 8. Design Tokens 與 SDK 的接縫（小工具開發者唯一需要知道的）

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
  不需要新增第二套 token 系統（避免漂移）。

---

## 9. 驗收清單（每張小工具提交前）

- [ ] 零硬編碼色（`rg "ColorRgba|0x[0-9A-Fa-f]{6,8}" src/lib.rs` 無 hits，`INVALID_TINT` 類共用常數除外）
- [ ] 零 `unwrap`／`panic!`（`#[cfg(test)]` 外）
- [ ] 五狀態齊全（§7 表格逐列檢查；典範見 `stocks`／`device-battery`／`ai-usage`）
- [ ] 每個宣告尺寸獨立版面，`--audit-layout` 通過
- [ ] `on_wakeup` 有 `host_request_wakeup` 或 `local_time` 排程；內容沒變回傳 `false`
- [ ] 會跳動的數字開 `tabular_nums`；量表 `label` 不留空（無障礙）
- [ ] `wgt verify` + `deskkit-app --dry-run` 通過

---

## 10. 與 Apple 原型對照表（供審視）

| Apple 概念 | DeskKit 實作 | 位置 |
| :--- | :--- | :--- |
| Liquid Glass | ≤52% 透明度玻璃模式（sheen/邊框增強） | `tone.rs:22`、`apply_widget_tone_with_backdrop` |
| Vibrancy | 語意色 + 文字陰影補償（零模糊 shader） | `resolve_text_semantic`、`text_shadow_alpha` |
| Dynamic Type | 光學尺寸規則（DISPLAY_OPTICAL_MIN_SIZE、CJK 0.97） | `typography.rs:31,848` |
| SF Pro 光學字重 | `soften_weight` / `cjk_effective_weight` | `typography.rs:712–739` |
| 小工具進場動畫 | 0.94→1.0 彈簧浮現 | `ENTRANCE_*` |
| 堆疊（Smart Stack） | 下沉＋變淡＋90/210 ms 垂直轉場 | `STACK_*`、`CONTENT_*` |
| 高對比辅助模式 | 全不透明系統色、無陰影 | `high_contrast_from` |

---

## 11. 管理中心（原生 Win32 視窗，`manager_center.rs`）

管理中心是宿主側的設定介面：與桌面小工具卡片共用同一組 tokens（§3、§6），另有以下規則。

### 11.1 資訊架構
- 三個主要頁面（側邊欄固定列，`SYS_NAV_LABELS`）：**小工具**（小工具庫＋每個小工具的獨立設定頁）、**外觀**（主題、強調色、色調、字型、桌面與自動啟動）、**系統**（軟體更新、通知、情境、堆疊、套件、診斷與關於）。
- 初始頁面：`initial_widget_id` 指定且存在時切到該小工具的設定頁；`@appearance` 切到外觀；其餘為小工具。
- 次要內容收進可收合群組（漸進式揭露）：情境／堆疊／通知預設收合；已安裝與自訂類別預設展開。收合時內容不繪製，但浮動復原提示與復原時限不受影響；收合狀態跨重新整理保留。

### 11.2 色彩
- `ManagerColors` 由 `ThemePalette::for_mode` 派生（`base_for_theme`）：玻璃圖層（卡片底、邊框、頂部鏡面光、邊緣陰影）與 `separator`、文字色與小工具卡片同源（§3.2）。
- 視窗與側邊欄底色是管理中心專有的版面色（維持不透明）；控制項幾何色（軌道、圓鈕等）沿用調校過的灰階。
- Windows 強調色經過對比度守門（`with_accent`）：填色上的文字 ≥4.5:1、圓鈕對軌道 ≥3:1、外框對卡片 ≥3:1。
- 高對比軌道：只用 `GetSysColor` 系統色、全部不透明；玻璃圖層（鏡面光、邊緣陰影）alpha 為 0，繪製時整層跳過。

### 11.3 幾何與卡片
- 圓角層級：視窗 16 DIP（`MANAGER_RADIUS_DIP`）＞面板 14 DIP（`SHEET_RADIUS_DIP`）＞群組卡片 10 DIP（`CARD_RADIUS_DIP`）。
- 群組卡片四層：底色 → 頂部鏡面柔光（至 55% 高度淡出）→ 外緣極淡陰影髮絲線 → 內緣髮絲邊框（inset 0.5 DIP）。卡片內的分隔一律用 `separator` 語意色，不疊第二層邊框。

### 11.4 字體
- 頁面標題 16/600；群組標題與列標題 13/500；說明文字 12/400；右側數值 13/400 次要色；側邊欄列 13/400（選取時圖示改用 `badge_glyph` 白色）。

### 11.5 動效
- 入場彈簧 ω 15.0，與 `animator.rs` 的 `ENTRANCE_OMEGA` 一致（§6）；入場位移 `(1−t)·10` DIP。
- 內容淡入 α 22.0、滑入 24.0；捲動 28.0；開關 24/60。減少動態時全部直接到位，只保留淡入淡出。

### 11.6 狀態與回饋
- 零 `MessageBoxW`：錯誤與結果一律走 `status_banner`；復原受時限窗口限制。
- 五狀態（§7）同樣適用：懸停色 `accent_hover_for`（淺色底變深、深色底變亮）；選取列為強調色底＋白字；停用時 `disabled_controls()` 把文字與外框都換成停用色。