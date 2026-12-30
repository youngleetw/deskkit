# DeskKit SDK 使用說明

這份文件是 `deskkit-sdk`、`manifest.toml` 與 `wgt` 的參考手冊。第一次寫小工具請先看
[小工具開發指南](./WIDGET_DEVELOPMENT.md)，那裡有從零開始的流程與開發守則。

- 介面版本：`deskkit:widget@0.6.0`（定義在 [`wit/widget.wit`](../wit/widget.wit)，是宿主與小工具之間唯一的契約）。
  1.0 凍結之前仍可能調整。
- SDK 還沒有發佈到 crates.io，目前以路徑相依的方式使用 DeskKit 原始碼內的 `crates/deskkit-sdk`。
- 小工具編譯目標是 `wasm32-wasip2`；同一份程式碼也能以原生方式編譯來跑單元測試。
- 設計與視覺規格（Design Tokens、五狀態規格、動效參數）見 [設計系統手冊](./DESIGN_SYSTEM.md)；
  小工具只使用語意色與節點樹，玻璃、動效與主題由宿主統一處理。

## 目錄

1. [專案長什麼樣子](#1-專案長什麼樣子)
2. [`Widget` 介面與生命週期](#2-widget-介面與生命週期)
3. [設定](#3-設定)
4. [畫面：`UiNode`](#4-畫面uinode)
5. [系統資料：遙測](#5-系統資料遙測)
6. [宿主功能](#6-宿主功能)
7. [時間與日期](#7-時間與日期)
8. [`manifest.toml` 完整欄位](#8-manifesttoml-完整欄位)
9. [沙盒限制](#9-沙盒限制)
10. [測試](#10-測試)
11. [`wgt` 指令](#11-wgt-指令)
12. [目前做不到的事](#12-目前做不到的事)

---

## 1. 專案長什麼樣子

`wgt new` 產生的專案：

```text
hello-widget/
├── Cargo.toml        # crate-type = ["rlib", "cdylib"]，feature wasm-component
├── manifest.toml     # 套件資訊、權限、設定項目
├── README.md         # 給使用者看的說明
├── LICENSE           # 預設 Apache-2.0
└── src/lib.rs        # 實作 Widget 與測試，export_widget! 匯出
```

```toml
# Cargo.toml（重點）
[lib]
crate-type = ["rlib", "cdylib"]

[features]
default = []
wasm-component = ["deskkit-sdk/wasm-component"]

[dependencies]
deskkit-sdk = { git = "https://github.com/youngleetw/deskkit", tag = "sdk-0.6.0" }
```

`wasm-component` feature 由 `wgt build` 自動開啟；沒開的時候 `export_widget!` 是空巨集，所以 `cargo test` 可以直接在本機跑。

小工具可以使用其他 crate，但要能編譯到 `wasm32-wasip2`，而且不能依賴檔案系統、網路、執行緒或時區資料庫。

Rust 預設給每個 WASM 元件 1 MiB 堆疊，在 Windows 上每張卡片都會實際占用。官方小工具只用 256 KiB；自己的專案可以加一個
`build.rs`，內容照 [`widgets/stack_size.rs`](../widgets/stack_size.rs)（`rerun-if-changed` 改成 `build.rs`）。

## 2. `Widget` 介面與生命週期

```rust
use deskkit_sdk::{FrameContext, UiNode, Widget};

#[derive(Debug, Default)]
pub struct Hello { subtitle: String }

impl Widget for Hello {
    fn id(&self) -> &'static str { "com.example.hello" }       // 必須與 manifest.toml 的 id 相同
    fn on_init(&mut self, config: &str) -> Result<(), String> { /* 讀設定 */ Ok(()) }
    fn on_render(&self, _ctx: &FrameContext) -> UiNode {
        UiNode::text(self.subtitle.clone(), 16.0, false)
    }
}

deskkit_sdk::export_widget!(Hello);   // 型別必須實作 Default
```

只有 `id`、`on_init`、`on_render` 是必要的，其餘都有預設實作。

| 方法 | 何時被呼叫 | 回傳值 |
| :--- | :--- | :--- |
| `on_init(config)` | 載入時一次 | `Err` 會讓小工具顯示錯誤卡片 |
| `on_config_changed(config)` | 使用者在管理中心改了設定；時區變動（有宣告 `local_time` 時） | 同上 |
| `on_telemetry(batch)` | 宿主收集到新的系統資料，而且你宣告了對應頻道 | `true` = 需要重繪 |
| `on_performance(batch)` | 進階效能資料（每核心、處理序、磁碟、GPU 細項） | `true` = 需要重繪 |
| `on_wakeup(timestamp_ms)` | 計時喚醒（預設每秒一次，可用 `host_request_wakeup` 延後） | `true` = 需要重繪 |
| `on_action(id)` / `on_action_with_payload(id, payload)` | 使用者按了卡片上的 `Button`，或管理中心裡 `[[actions]]` 宣告的按鈕 | `true` = 需要重繪 |
| `on_render(ctx)` | 上面任何一個回傳 `true` 之後；尺寸、主題改變時 | 整張卡片的 UI 樹 |
| `on_suspend()` / `on_resume()` | 鎖定畫面、睡眠、全螢幕時暫停與恢復 | — |

**最重要的規則：內容沒變就回傳 `false`。** 宿主只在回傳 `true` 時呼叫 `on_render` 並重繪；
一個每秒被喚醒但每分鐘才變一次的小工具，應該自己比對「畫面上會出現的值」是否改變。

`on_render` 拿到的是 `&self`，不能修改狀態：狀態更新放在 `on_telemetry` / `on_wakeup` / `on_action`。

### `FrameContext`

| 欄位 | 說明 |
| :--- | :--- |
| `size` | `WidgetSize::Narrow1x2` / `Short2x1` / `Small2x2` / `Medium4x2` / `Tall2x4` / `Large4x4` / `XLarge6x4`（全部：`WidgetSize::ALL`） |
| `width_dip`, `height_dip` | 卡片大小（DIP，寬×高）：72×160、160×72、160×160、336×160、160×336、336×336、512×336 |
| `dpi_scale` | 螢幕縮放比；排版一律用 DIP，通常用不到 |
| `theme` | 目前主題；顏色請用語意色，通常用不到 |
| `accent_rgba` | 系統強調色 `0xRRGGBBAA` |
| `timestamp_ms` | 目前時間（UNIX 毫秒） |

每個支援的尺寸通常需要不同的版面：

```rust
fn on_render(&self, ctx: &FrameContext) -> UiNode {
    match ctx.size {
        WidgetSize::Small2x2 => self.render_small(),
        WidgetSize::Medium4x2 => self.render_medium(),
        WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(),
        WidgetSize::Narrow1x2 => self.render_narrow(),
        WidgetSize::Short2x1 => self.render_short(),
        WidgetSize::Tall2x4 => self.render_tall(),
    }
}
```

宿主只會用 `manifest.toml` 的 `sizes` 列出的尺寸呼叫。尺寸的名稱是「欄 × 列」：`1x2` 是一欄寬、兩列高。
`size.card_padding()` 是標準內距（`1x2`、`2x1` 為 10，其餘為 16），`size.content_dimensions()` 是扣掉內距後
內容可用的寬與高，`size.is_slim()` 判斷是不是 `1x2` 或 `2x1`。

## 3. 設定

`manifest.toml` 的每個 `[[config]]` 會自動變成管理中心裡的一列控制項。設定值以「每行一個 `key = value`」的文字傳給
`on_init` 與 `on_config_changed`（每次都是完整的一份，不是差異）：

```text
subtitle = Hello
show_seconds = true
interval = 5
```

用 `deskkit_sdk::time::config_pairs` 解析（會去掉空白與外層引號）：

```rust
use deskkit_sdk::time::config_pairs;

fn apply_config(&mut self, config: &str) {
    for (key, value) in config_pairs(config) {
        match key {
            "subtitle" => self.subtitle = value.to_string(),
            "show_seconds" => self.show_seconds = value != "false",
            "interval" => self.interval = value.parse().unwrap_or(5),
            _ => {}                       // 不認得的鍵一律忽略：宿主可能附加自己的鍵
        }
    }
}
```

- 值一律是字串：`bool` 是 `true` / `false`，`number` 是整數，`choice` 是選項的 `value`。
- 不要假設每個鍵都存在；缺少時沿用預設值。
- 設定存在 `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`，移除套件時不會刪除。

### 卡片上也能切換的設定

如果某個設定也能在卡片上直接切換（例如番茄鐘的階段、時鐘的秒數），並在 `[[actions]]` 用 `mirrors_setting` 標註，
請注意：宿主每次都送**完整**的設定，使用者在管理中心改了別的設定、或時區改變時，這個鍵也會帶著**舊值**再送一次。
直接套用會把卡片上剛切換的狀態蓋回去（例如短休息計時中被重設成專注）。

用 `deskkit_sdk::ConfigMemory` 只處理「跟上一次收到的值不同」的鍵：

```rust
use deskkit_sdk::{ConfigMemory, time::config_pairs};

const ACTION_MIRRORED_KEYS: &[&str] = &["phase"];

fn apply_config(&mut self, config: &str) {
    // 回傳過濾後的設定：ACTION_MIRRORED_KEYS 內、值沒變的鍵被拿掉，其他鍵原樣保留
    let changed = self.config_memory.changed_only(config, ACTION_MIRRORED_KEYS);
    for (key, value) in config_pairs(&changed) {
        // ...
    }
}
```

第一次收到（`on_init`）時所有鍵都算改變。管理中心會在設定頁註明「已在卡片上切換過」，直到使用者在管理中心
重新選了這個設定為止。

## 4. 畫面：`UiNode`

畫面是一棵宣告式的樹。宿主負責排版（flexbox 模型）、文字量測、顏色、動畫與高 DPI；小工具只描述「要放什麼」。

### 容器

| 節點 | 欄位 | 說明 |
| :--- | :--- | :--- |
| `VStack` | `gap`, `padding`, `children` | 由上到下排列 |
| `HStack` | `gap`, `padding`, `children` | 由左到右排列 |
| `Grid` | `columns`, `gap`, `padding`, `children` | 固定欄數的格狀排列 |
| `Spacer` | — | 吃掉剩餘空間（把後面的內容推到底部或右側） |

最外層容器的 `padding` 建議用 `CARD_PADDING_DIP`（16）到 `CARD_PADDING_RELAXED_DIP`（18），巢狀容器用 `0.0`。

### 寬度（WIT 0.6.0 起）

`HStack` 預設依內容分配寬度，所以數值從「0 KB/s」變成「1,024 MB/s」時，旁邊的欄位會跟著變窄。需要固定的欄位請鎖定寬度：

| 方法 | 對應的 `style-props` | 作用 |
| :--- | :--- | :--- |
| `.with_width(124.0)` | `width-dip` | 固定寬度；在 `HStack` 中不伸展也不收縮 |
| `.with_width_range(Some(80.0), Some(160.0))` | `min-width-dip`, `max-width-dip` | 限制寬度範圍；上限小於下限時以下限為準 |
| `.with_flex_share(2.0)` | `flex-grow` + `flex-basis-zero` | 在 `HStack` 中只依比例分配寬度，不看內容長度，例如兩欄 `2.0` 與 `1.0` 固定為 2:1；數值須大於 0。容器放在 `VStack` 裡時則是分配剩餘高度的比例 |
| `.clickable("open:1")` | `cursor-pointer` + `hover:bg-*` | 整塊可以點：滑鼠移上去時變淡色，點擊時以這個 `action_id` 呼叫 `on_action`；排版不變。裡面原有的按鈕會被蓋住，不能一起用 |

```rust
UiNode::HStack {
    gap: CARD_GAP_DIP,
    padding: CARD_PADDING_DIP,
    children: vec![
        UiNode::VStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: 0.0,
            children: vec![UiNode::text(speed, 28.0, true)],
        }
        .with_width(124.0),
        UiNode::Sparkline {
            points: self.history.clone(),
            secondary: None,
            auto_scale: true,
            color: SemanticColor::Accent,
        },
    ],
}
```

- 最外層節點、`Spacer` 與 `Divider` 會忽略這些設定。
- 同時指定固定寬度與比例時，以固定寬度為準。固定寬度的總和超過卡片時內容會溢出，不會自動縮小。
- 子節點全是 `VStack` 的 `HStack` 若含有 `Sparkline`，會伸展的欄位自動只依 `flex-grow` 比例分配；`flex-grow` 為 0 的欄位仍跟著內容變寬，請用 `.with_width(...)`。
- NaN、負值與無限大的寬度視為未指定；`gap`、`padding`、`flex-grow` 的這類數值視為 0。
- 自行產生 `FlatUiNode` 時，直接設定 `style.width_dip`、`style.min_width_dip`、`style.max_width_dip` 與 `style.flex_basis_zero`。

### 內容

| 節點 | 欄位 | 說明 |
| :--- | :--- | :--- |
| `Text` | `content`, `size`, `weight`, `color`, `tabular_nums`, `ellipsis` | 文字。`weight` 400 / 500 / 600；數字會跳動時開 `tabular_nums`（等寬數字）；`ellipsis` 讓過長的文字以「…」結尾而不是換行 |
| `RingGauge` | `label`, `ratio`, `value_text`, `color` | 圓環量表，`ratio` 為 0.0–1.0。高度至少 64 DIP；`with_width(寬)` 小於 56 時是固定大小的正方形，可放進 `1x2`、`2x1` 與清單列 |
| `ArcGauge` | `label`, `ratio`, `value_text`, `color` | 半圓弧量表 |
| `ProgressBar` | `label`, `ratio`, `value_text`, `color` | 進度條；`label` 與 `value_text` 都留空時是較粗的純進度條 |
| `Sparkline` | `points`, `secondary`, `auto_scale`, `color` | 走勢線；`secondary` 是第二條線（例如上傳與下載） |
| `Button` | `action_id`, `label`, `icon` | 按鈕；按下後呼叫 `on_action(action_id)` |
| `Slider` | `action_id`, `label`, `ratio`, `color` | 拖曳滑桿（填充槽＋圓形滑鈕）；搭配 `[[actions]].drag = true` 時成為卡片內拖曳區域，水平軸 `ratio` 為 0.0–1.0。高 28 DIP；扁平節點的 `style.padding` 為上下各讓出的高度，6 時與純進度條同高（16 DIP）、旋鈕較小，按得到的範圍仍至少 24 DIP |
| `Image` | `asset_id`, `corner_radius` | 宿主提供的圖像資源 |

宿主另外會畫幾種帶參數的圖形，寫成 `Image` 的 `asset_id`：`icon:<名稱>:<參數>@<寬>x<高>`（12–480 DIP）。
小工具只給算好的數字，線寬與顏色由宿主依主題與玻璃決定；請自行設定 `accessible_label`。參數不對時不會畫出圖形。

| 名稱 | 參數 | 例子 |
| :--- | :--- | :--- |
| `dial_digits`、`dial_square`、`dial_simple` | `時.分[.秒]`，之後可加 `:night`（深色錶面）、`:day`（淺色錶面）、`:am` 或 `:pm` | `icon:dial_square:19.56@128x128` |
| `moon` | 月相（0 為朔、0.5 為望），之後可加傾角（度，南半球為 180） | `icon:moon:0.37@96x96` |
| `sun_arc` | `日出,日落,現在`，皆為一天的比例 | `icon:sun_arc:0.275,0.716,0.48@304x76` |
| `year_dots` | `欄.列.已過.總數`，之後可加 `:months`（一列一個月）與 `:labels`（列首月份） | `icon:year_dots:23.16.358.365@128x98` |
| `day_bar` | `現在,起-迄[,起-迄]`，皆為一天的比例 | `icon:day_bar:0.5,0.33-0.71@160x14` |

捷徑：`UiNode::text(內容, 字級, tabular_nums)` 是主色、Semibold 的文字；`UiNode::caption(...)` 是次要色的說明文字。

```rust
UiNode::VStack {
    gap: 6.0,
    padding: 16.0,
    children: vec![
        UiNode::Text {
            content: "處理器".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        },
        UiNode::text(format!("{:.0}%", self.cpu_pct), 40.0, true),
        UiNode::Spacer,
        UiNode::ProgressBar {
            label: String::new(),
            ratio: self.cpu_pct / 100.0,
            value_text: String::new(),
            color: SemanticColor::Accent,
        },
    ],
}
```

### 顏色

只能用語意色，實際色值由宿主依主題（深色、淺色、高對比）決定：

| `SemanticColor` | 用途 |
| :--- | :--- |
| `Primary` | 主要文字 |
| `Secondary` | 說明文字 |
| `Accent` | 強調（進度、連結） |
| `Success` / `Warning` / `Danger` | 正常／警戒／錯誤或高負載 |

### 文字標記

`Text` 的內容開頭可以加標記：`[center]文字` 會水平置中。另有一組行內圖示標記（例如 `[cpu]`、`[clock]`），
清單見 `crates/deskkit-render/src/icons.rs`；這部分還沒有列入穩定介面。

### 版面要點

- 單位一律是 DIP。內容總高度超過卡片時，排版引擎會壓縮各列，超出的部分會被裁掉。
- 常用字級：標題與正文至少 `FONT_BODY_MIN_DIP`（13）、次要資訊至少 `FONT_SECONDARY_MIN_DIP`（12）、輔助標註至少 `FONT_CAPTION_MIN_DIP`（11.5）、主要數字 40–52。
- 每個尺寸都用 `deskkit-app --packages-dir <dist> --audit-layout <輸出目錄>` 檢查一次。
  結果中的「字小」是低於 11.5 DIP 的文字，「抖動」是走勢圖的位置或寬度會隨數值長短改變。

### 螢幕閱讀器（`accessible-label`）

`to_flat_nodes()` 會為每個節點填入 WIT 的 `accessible-label`，宿主再透過 Windows UI Automation 提供給 Narrator、NVDA：

| 節點 | `accessible-label` | 螢幕閱讀器看到的 |
| :--- | :--- | :--- |
| `Text` | 文字內容 | 卡片摘要的一部分 |
| `RingGauge` / `ArcGauge` / `ProgressBar` | `「label: value_text」` | 卡片摘要的一部分（例如「CPU: 42%」） |
| `Sparkline` | 「歷史走勢圖」 | 不讀（裝飾） |
| `Button` | 按鈕文字 | 卡片底下的一個「按鈕」，可直接按下（等同滑鼠點擊，算使用者操作） |
| `Slider` | `label`（例如「音量」） | 卡片底下的一個「滑桿」，可拖曳或點擊調整（等同滑鼠拖曳，算使用者操作） |
| `Image` | 資源 ID | 卡片摘要的一部分 |

- 卡片本身是一個 Pane，名稱是「小工具名稱，」加上前 8 個不重複的標籤；按鈕的標籤不重複放進摘要。
- 按鈕名稱的退路：按鈕文字空白時，用常見圖示的通用名稱（`refresh`、`plus`、`check`、`circle`、`play`、`pause`、
  `next`、`prev`、`stop`、`lock`、`copy`、`chevron_right`、`vol_up`、`vol_down`、`settings`、`close`），
  再不行才唸 `action_id`。所以純圖示按鈕請用上述圖示，或把 `action_id` 取成看得懂的英文。
- 撰寫建議：量表一定要有 `label`；數字旁的單位寫進 `value_text`（「42%」而不是「42」）；狀態用文字表達，
  不要只靠顏色；行內圖示標記（`[cpu]` 等）只是裝飾，必要的資訊要另外寫成文字。
- 小工具卡片不接受鍵盤焦點（不能搶走使用者正在用的視窗），所以鍵盤使用者無法用 Tab 走到卡片上；
  需要調整的東西請做成 `[[config]]` 或 `[[actions]]`，它們會出現在管理中心，可完整用鍵盤與螢幕閱讀器操作。
## 5. 系統資料：遙測

先在 `manifest.toml` 宣告頻道，再把 `[refresh] mode` 設為 `telemetry_push`，就會收到資料：

```toml
[permissions]
telemetry = ["cpu.utility", "memory.summary"]

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
```

```rust
fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
    let Some(cpu) = batch.cpu.as_ref() else { return false };
    // 更新狀態；只有顯示的值變了才回傳 true
    true
}
```

**沒宣告的頻道，對應欄位一律是 `None`**，就算宿主其實有那份資料。每個欄位都要處理 `None`
（例如桌上型電腦沒有電池）。

`on_telemetry` 收到的 `MaskedTelemetryBatch`：

| 欄位 | 需要的頻道 | 內容 |
| :--- | :--- | :--- |
| `cpu` | `cpu.utility` | 處理器整體使用率 |
| `memory` | `memory.summary` | 記憶體使用量 |
| `network` | `network.throughput` | 上傳、下載速率 |
| `network` 內的 Wi-Fi 名稱與訊號 | 另加 `network.wifi` | |
| `network` 內的延遲 | 另加 `network.latency` | |
| `network` 內的本機 IP | 另加 `network.interfaces` | |
| `battery` | `power.battery` | 本機電池 |
| `wireless_devices` | `power.wireless_devices` | 無線滑鼠、鍵盤、耳機電量 |
| `disk` | `disk.space` | 各磁碟空間 |
| `audio` | `audio.volume` | 音量 |
| `system` | `system.uptime` | 開機時間 |
| `gpu` | `gpu.engine` | 顯示卡使用率與顯示記憶體 |
| `media` | `media.now_playing` | 正在播放的媒體；`position_secs` 是取樣當時的位置（約每 2 秒一次）。要每秒前進時見下方「播放位置」 |

`on_performance` 收到的 `PerformanceBatch`（資料量較大，只在有宣告時才收集）：

| 欄位 | 需要的頻道 |
| :--- | :--- |
| `cpu_cores` | `cpu.cores` |
| `processes` | `process.top` |
| `disk_io` | `disk.io` |
| `gpu_detail` | `gpu.detail` |
| `memory_detail` | `memory.detail` |
| 溫度區域 | `sensors.thermal` |

各快照的欄位定義在 `crates/deskkit-common/src/lib.rs`，SDK 已全部重新匯出（`deskkit_sdk::CpuSnapshot` 等）。
需要保留歷史值畫走勢圖時，可以用 `deskkit_sdk::RingBuffer`。

`wireless_devices` 的每一部裝置除了代表電量 `percent` 與 `charging`，還有選填的細節（0.6 起）。
沒有回報的項目不會補數字，以這些方法讀取：

| 方法 | WIT 欄位 | 內容 |
| :--- | :--- | :--- |
| `part(BatteryPartKind::Left)`、`Right`、`Case` | `left`、`right`、`case` | 左耳、右耳、充電盒各自的電量與是否充電中；整項或其中一個值都可能是 `None` |
| `age_secs(batch.timestamp_ms)` | `age-secs` | 裝置睡眠或沒有回應時沿用的舊讀數是幾秒前讀到的；目前的讀數為 `None`。請標明時間，不要當成現在的電量 |
| `charging_unknown()` | `charging-unknown` | `true` 表示來源沒有說明是否充電中，此時 `charging` 為 `false` 但不代表沒有在充電 |
| `level_text()`、`precision()` | `protocol` 的結尾 | 實測百分比、固定刻度（「約 N%」）或只有低／中／高 |

**播放位置**：播放器大多只在播放、暫停或跳轉時回報位置。想每秒前進的小工具宣告
`[[config]] key = "media_timeline_state"`（`type = "text"`、`tier = "internal"`）與 `media.now_playing`，宿主會在時間軸改變時
單獨送出這一行設定（`on_config_changed`，緊接著才是遙測）；沒有宣告的小工具不受影響。內容是
`位置毫秒|當時的 UNIX 毫秒|速度（千分之一，暫停為 0）|總長毫秒|可否跳轉（0／1）|播放器與曲名的代號|往回跳的次數`，沒有播放器或不知道總長時為 `none`，空字串請忽略。
`deskkit_sdk::media_timeline::MediaTimeline` 提供 `parse`、`position_at(now)` 與 `next_second_at(now)`（交給 `host_request_wakeup`，
需要 `[refresh].mode = "on_wakeup"`；在 `on_telemetry` 裡的預約比原本的早時也有效）。WIT 介面沒有改變。

未知的頻道名稱會讓 `wgt verify` 失敗。

## 6. 宿主功能

| 函式 | 需要的權限 | 說明 |
| :--- | :--- | :--- |
| `host_request_wakeup(at_ms)` | — | 預約下一次 `on_wakeup` 的時間（UNIX 毫秒）。只對下一次有效；宿主最多延後 60 秒，設定或時區變更時會立即喚醒 |
| `host_kv_get(key)` / `host_kv_set(key, value)` | — | 每個小工具各自隔離的鍵值儲存，總量上限 64 KiB，重開機後仍在。`host_kv_set` 只更新記憶體並標記有變更，宿主在回呼結束時寫檔（兩次寫檔至少間隔 2 秒；暫停、重建、移除與結束前一律寫入），所以一次回呼內呼叫很多次也只寫一次檔 |
| `host_open_uri("https://…")` | `open_uri = true` | 請宿主開啟外部連結（只接受 `https://`；只在使用者點擊時執行；有宣告 `open_uri_domains` 時只能開到那些網域） |
| `host_open_uri("deskkit-action://…")` | `host_actions` 內對應的類別 | 請宿主代為執行系統動作（見下表） |
| `host_clipboard_write_text(text)` | `clipboard_write = true` | 寫入剪貼簿（只在使用者點擊時執行） |

這些函式在原生編譯（單元測試）時不做任何事：`host_kv_get` 回傳 `None`，其餘回傳 `Ok(())`。

**什麼時候可以呼叫**：有副作用的請求（開外部連結、寫剪貼簿，以及下表標示「點擊」的宿主動作）只在使用者實際點擊
小工具、宿主呼叫你的 `on_action` 的那一次之內有效；在 `on_init`、`on_wakeup`、`on_telemetry`、`on_config_changed`
裡送出的這類請求會被宿主丟棄並寫入日誌（函式本身仍回傳 `Ok(())`）。標示「背景」的同步動作任何時候都能送出，但
同一個小工具同一個動作在背景每 30 秒最多執行一次（`audio/refresh-devices`、`notes/save` 為 2 秒），期間的請求
合併成最新一筆延後送出；使用者點擊時送出的不受此限。分類定義在 `deskkit_common::host_actions::host_action_gate`。

**一次點擊的額度**：同一次 `on_action` 裡，每個小工具最多開啟 1 個外部連結、寫入 1 次剪貼簿（會寫剪貼簿的宿主動作，
例如 `devices/copy-report`，也算在剪貼簿額度內）；多出的請求被丟棄並寫入日誌。每次回呼最多排隊 8 個宿主動作。
宿主動作 URI 與剪貼簿內容最長 16 KiB（`deskkit_runtime::MAX_HOST_ACTION_BYTES`），超過的請求會回傳錯誤並寫入日誌。

**外部連結的網址規則**：宿主以 WHATWG URL 解析器解析網址，只接受 `https://`，拒絕含帳密（`https://user@host/`）、
IP 位址、反斜線、空白或控制字元的網址。主機名稱會轉小寫、去掉結尾的點、國際化網域轉為 `xn--` 形式，實際開啟的是
正規化後的網址。在 Manifest 宣告 `open_uri_domains` 後，主機必須完全等於其中一項，或符合 `*.example.com`
（只比對子網域，不含 `example.com` 本身）；`open_uri_domains` 的每一項必須是小寫網域名稱或 `*.` 加網域，
寫錯或在 `open_uri = false` 時宣告都會讓 `wgt verify` 失敗。沒有宣告網域時，安裝同意面板會以
「可開啟任何網站」並標示「較高風險」列出這項權限。

**日誌限制**（WIT 匯入 `log-info` / `log-warn`；SDK 目前沒有包裝函式）：每筆最多保留 512 個字元；換行、定位與其他控制字元會被轉成 `\n`、`\u{..}` 等可見文字，整筆一定是一行；
每個小工具每分鐘最多 60 筆，超過的只計數，下一分鐘開頭記一行「已抑制 N 筆」。這些行帶有 `deskkit::widget_log`
標記，使用者匯出診斷包時一律不收，所以不要依賴它們回報問題。

宿主動作（`deskkit-action://<類別>/<動作>`）逐類授權：`open_uri` 不包含任何宿主動作。沙盒在佇列請求時、
主程式在執行前都會以呼叫者的 Manifest 檢查，未宣告的動作會回傳錯誤並寫入日誌。每一類都會以白話列在安裝同意面板。

| `host_actions` 權限 | 允許的動作 | 觸發 | 說明 |
| :--- | :--- | :--- | :--- |
| `media.control` | `media/play-pause`、`media/next`、`media/prev`、`media/seek` | 點擊 | 控制正在播放的媒體。`media/seek?<毫秒>&<代號>&<總長毫秒>` 以 `MediaTimeline::seek_to(毫秒).to_action()` 產生；已經換了一首或換了播放器時不執行，播放器也可能拒絕 |
| `audio.control` | `audio/vol-up`、`vol-down`、`mute`、`toggle-mute`、`set-default`、`device-adjust`、`device-mute`、`refresh-devices` | 點擊（`refresh-devices` 為背景） | 調整音量與切換音訊裝置；`set-default?<裝置代碼>` 只接受 `audio_devices_state` 目前列出的裝置，沒有成功時下一次推送的清單以 `;!switch-failed` 結尾。清單每筆為 `代碼\|名稱\|音量\|靜音\|預設`，Windows 有回報時再加 `\|headphones` 或 `\|display` |
| `power.lock` | `power/lock` | 點擊 | 鎖定電腦 |
| `disk.open` | `disk/open?C` | 點擊 | 在檔案總管開啟一顆磁碟；只接受目前偵測到的磁碟機代號 |
| `calendar.open` | `calendar/open?https://…` | 點擊 | 用瀏覽器開啟行程的網頁；只接受這個小工具收到的行程所附的 `https` 連結 |
| `system.task_manager` | `system/taskmgr` | 點擊 | 開啟工作管理員 |
| `devices.refresh` | `devices/refresh`、`devices/settings` | 點擊 | 立即重新讀取電池與已連接裝置的電量（下一批遙測就是結果）；開啟這個小工具自己的設定頁 |
| `devices.copy_report` | `devices/copy-report` | 點擊 | 把設備電量報告複製到剪貼簿（另需 `clipboard_write = true`） |
| `notes.storage` | `notes/save`、`notes/add` | `save` 背景、`add` 點擊 | 由宿主儲存便條內容 |
| `weather.sync` / `stocks.sync` / `calendar.sync` | `weather/…`、`stocks/sync`、`calendar/sync` | 背景 | 由宿主代為下載天氣、股價、行事曆資料 |
| `calendar.accounts` | `calendar/connect`、`calendar/disconnect` | 點擊 | 登入或登出行事曆帳號（憑證依小工具隔離） |
| `card.prompt` | `card/prompt?action=<動作 ID>&initial=<文字>` | 點擊 | 開啟文字輸入框：標題、提示字、按鈕與檢查方式取自該 `[[actions]]`（必須有 `prompt_text = true`），送出後以 `on_action_with_payload(id, 文字)` 送回。用 `deskkit_sdk::card_prompt_uri(id, initial)` 組出網址 |
| `ai.usage` | `ai/fetch`、`ai/login`、`ai/logout`、`ai/accounts` | `fetch` 背景、其他點擊 | 讀取 AI 服務用量（目前只開放官方小工具）；`ai/accounts` 開啟設定頁的「新增帳號」 |
| `album.control` | `album/next`、`prev`、`toggle`、`pick-folder`、`rescan` | 點擊 | 換照片、暫停與選擇照片資料夾（目前只開放官方小工具） |
| `home.control` | `home/set`、`power`、`run`、`scene`、`refresh`、`manage` | 點擊 | 操作使用者加入的家庭裝置與場景（實驗中，目前只開放官方小工具） |
| `media.lyrics` | `lyrics/pick-folder` | 點擊 | 選擇放 `.lrc` 歌詞檔的資料夾（目前只開放官方小工具） |
| `launcher.open` | `launcher/open?slot=N`、`add`、`more`、`poster?slot=N`、`reload-posters` | 點擊 | 開啟第 N 個項目、開啟設定；`poster` 只開啟選圖片的視窗，小工具拿不到路徑與圖片 |
| `system.controls` | `controls/switch?wifi=on`、`controls/brightness?62`、`controls/settings?colors` | 點擊 | 切換 `wifi`、`bluetooth`、`hdr`（要寫明 `on` 或 `off`），設定內建螢幕亮度，開啟 `wifi`、`bluetooth`、`display`、`colors`、`sound` 設定頁（目前只開放官方小工具）。宿主以設定鍵 `controls_state` 送回 `wifi:on;bluetooth:off~;hdr:none;dark:on;light:62;screen:2560x1440@144`：`~` 是切換中，`!` 是上一次沒有成功，`locked` 是要到設定切換，`none` 是這台電腦沒有 |

完整定義在 `crates/deskkit-common/src/host_actions.rs`（`KNOWN_HOST_ACTION_PERMISSIONS`）；未知的權限名稱會讓 `wgt verify` 失敗。

### 立即更新

取得外部資訊（天氣、報價、用量、電量…）的小工具除了自動更新，也讓使用者按一下就更新。SDK 的 `Refresh` 管理按鈕的
外觀與狀態，宿主把結果寫進設定鍵 `refresh_result` 送回來：

```toml
[[actions]]
id = "refresh"
label = "立即更新報價"
button_label = "立即更新"
refresh = true              # 右鍵選單列出「立即更新」；可搭配 visible_when 只在某個模式提供
```

```rust
use deskkit_sdk::{Refresh, refresh};

// 欄位：第二個參數是兩次要求的最短間隔（毫秒），與資料來源的限制一致
refresh: Refresh::new("refresh", 20_000),

// on_action：更新中或太快再按時 request() 為 false；卡片仍會改變，所以一律回傳 true
"refresh" => {
    if self.refresh.request() { let _ = host_open_uri("deskkit-action://stocks/sync?2330"); }
    true
}
// 讀設定時
refresh::RESULT_KEY => self.refresh.apply_result(Some(value)),
// on_wakeup / on_telemetry：25 秒沒有結果算失敗，說明 5 秒後收起
dirty |= self.refresh.observe(now_ms);
// on_render：標題列的最後一個；沒有標題的卡片放在頁尾列
children.push(self.refresh.button());
```

- 平時是 14 DIP 的淡色箭頭，點擊範圍 24 DIP；滑鼠移上去才變清楚。更新中箭頭轉動（減少動態效果時改為變淡），成功時短暫顯示勾號。
  按鈕不會讓標題列變高，圖形右緣自動對齊內距。
- 失敗、剛更新過或正在忙時，`note()` 回傳一句短句，放在更新時間或來源等次要文字的位置；平時為 `None`。
- `1x2` 與 `2x1` 通常放不下按鈕：省略即可，右鍵選單仍有「立即更新」。
- 會自己預約喚醒的小工具，把 `refresh.next_wakeup()` 與自己的時間取較早的一個，說明才會準時收起。
- 宿主動作 `weather/sync`、`stocks/sync`、`calendar/sync`、`ai/fetch` 會送回結果；`devices/refresh` 之後的下一批遙測就是結果，
  收到時呼叫 `refresh.finish(Outcome::Done)`。

降低喚醒頻率的標準寫法（畫面每分鐘才變一次）：

```rust
fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
    let _ = deskkit_sdk::host_request_wakeup((timestamp_ms / 60_000 + 1) * 60_000);   // 下一個整分
    let shown = self.compute_shown_values(timestamp_ms);
    if self.last_shown == Some(shown) { return false; }
    self.last_shown = Some(shown);
    true
}
```

## 7. 時間與日期

沙盒內沒有時區資料庫，`std::time` 也拿不到本機時區。需要當地時間時：

```toml
[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
local_time = true          # 宿主會在設定字串附加 host_tz_offset_min=<相對 UTC 的分鐘數，已含日光節約>
```

```rust
use deskkit_sdk::time::{LocalDateTime, parse_host_tz};

if let Some(offset) = parse_host_tz(config) { self.offset_min = offset; }      // 在 on_init / on_config_changed
let now = LocalDateTime::from_unix_ms(timestamp_ms, self.offset_min);          // year, month, day, hour, minute, second, weekday
```

`deskkit_sdk::time` 另外提供純整數運算的曆法工具：`civil_from_days`、`days_from_civil`、`is_leap_year`、
`days_in_month`、`weekday_from_days`（0 = 週一）、`parse_date("YYYY-MM-DD")`、`LocalDateTime::day_of_year`、
`seconds_of_day`。

同時宣告 `local_time = true` 與通知權限的小工具另外收到：

- `host_tz_next=<UNIX ms>;<之後的分鐘數>`：下一次時差變動（日光節約），以 `parse_tz_next` 解析；沒有時為空。預約未來的通知時用
  `deskkit_sdk::time::Zone { offset, next }.at(day, hour, minute)` 換算，變動之後的時間才會正確。
- `host_clock_step_ms=<毫秒>`：系統時間被往前（正）或往回（負）調整的累計量，以 `parse_clock_step` 解析；沒有調整過時不附加，睡眠不算。
  以時間長度計時的小工具記住上次的值，把差額加到自己記著的時間點上。

鬧鐘（`[notifications] style = "alarm"`）只開放給官方小工具：通知會留在畫面上並持續響鈴，宿主把每次的結果以
`notify_events=<序號>;<排程 id>;<結果>;<UNIX ms>|…` 附在設定字串後面。
`games_setting` 指向一個 `bool` 設定：值為 `true` 時，全螢幕遊戲進行中到期的鬧鐘不響，結果為 `in-game`（之後不補響）；沒有填時照常響。
其他小工具宣告這個樣式時，manifest 驗證會失敗。

## 8. `manifest.toml` 完整欄位

```toml
[widget]
id = "com.example.hello"              # 反向網域格式，只能用小寫英數與 . - _；全域唯一；必須與 Widget::id() 相同
name = "Hello 小工具"                  # 顯示名稱，最多 64 字元
version = "0.1.0"                     # SemVer；升級時必須提高
min_host_version = "0.1.0"            # 需要的最低 DeskKit 版本；比目前主程式新時，安裝與載入都會被拒絕
wit_version = "0.6.0"                 # 編譯時使用的 deskkit:widget 介面版本（wit/widget.wit）；省略時視為 0.2.0，目前的宿主（0.6.0）會拒絕載入
sizes = ["small_2x2", "medium_4x2"]   # 由小到大：narrow_1x2 / short_2x1 / small_2x2 / medium_4x2 / tall_2x4 / large_4x4 / xlarge_6x4（也可只寫 "2x2"）
default_size = "small_2x2"            # 必須在 sizes 內
description = "一句話說明"             # 顯示在管理中心，最多 200 字元
author = "你的名字"                     # 最多 64 字元
accent_color = "#0A84FF"              # 選填。舊套件相容欄位：仍會解析，但目前沒有任何介面使用（側邊欄圖示為單色）

[permissions]
telemetry = []                        # 見第 5 節
network_http = []                     # 保留欄位，目前沒有作用（見第 12 節）
filesystem = "none"                   # "none" 或 "isolated_data"（專屬資料夾，上限 4 MiB）
clipboard_write = false
open_uri = false                      # 只代表開啟外部 https 連結
open_uri_domains = []                 # 選填：限制外部連結的網域，例如 ["example.com", "*.example.com"]；需 open_uri = true
host_actions = []                     # 宿主動作權限，見第 6 節，例如 ["media.control"]

# [permissions.telemetry_by_mode]     # 選填：各模式實際需要的頻道，見下方說明
# overview = ["cpu.utility"]

[refresh]
mode = "on_wakeup"                    # "on_wakeup" / "telemetry_push" / "interval"
preferred_interval_ms = 60000
local_time = false                    # 見第 7 節

[[config]]                            # 可以有多個
key = "style"
label = "顯示樣式"
description = ""                      # 選填，顯示在標籤下方
type = "choice"                       # bool / choice / text / number
default = "bars"
presentation = "tiles"                # 選填：控制項樣式（dropdown / segmented / tiles / toggle / stepper / text / list / folder），見下方說明
tier = "basic"                        # 選填：advanced 收在「進階設定」；internal 不在設定頁顯示（小工具自己維護的狀態）
host_only = false                     # 選填：true 表示只有宿主使用（例如資料夾路徑），不會送給小工具，也不隨版面檔匯出或匯入
[[config.options]]                    # 只有 choice 需要
value = "bars"
label = "進度條"
picture = "bars_three"                # 選填：tiles 的示意圖名稱，見下方說明
description = ""                      # 選填：一句話說明這個選項顯示什麼；`mode` 的選項會列在小工具庫
# same_at = ["small_2x2"]             # 選填：在這些尺寸看起來與前面的樣式相同，見下方「小工具庫的樣式」
[[config.options]]
value = "rings"
label = "圓環"
legacy = false                        # 選填：true 表示只為舊設定保留的選項，見下方說明
# options_from = "power.devices"      # 選填（寫在 [[config]]）：再加上宿主提供的選項，見下方「由宿主提供的選項」

[[config]]
key = "interval"
label = "更新間隔（分鐘）"             # 標籤結尾括號內的文字會被當成單位顯示在數值旁
type = "number"
default = "5"
min = 1
max = 60
step = 1

[[actions]]                           # 管理中心設定頁裡的按鈕
id = "reset"                          # 按下後呼叫 on_action("reset")
label = "重設計數"                    # 這一列的標題
button_label = "重設"                 # 按鈕上的動詞（選填，最多 6 字；省略時顯示「執行」）
mirrors_setting = ""                  # 選填：這個動作只是在卡片上快速切換某個 [[config]]（填它的 key）時，
                                      # 管理中心的動作區不顯示它（設定頁已經有同一個選項）；卡片上的按鈕照常運作
description = ""
primary = false                       # true 時以強調色呈現
prompt_text = false                   # true 時先跳出文字輸入框，內容經 on_action_with_payload 傳入
prompt_title = ""                     # 輸入框標題；省略時用 label
prompt_placeholder = ""               # 輸入框空白時的提示字
prompt_confirm = ""                   # 確認按鈕（最多 6 字；省略時為「確定」）
prompt_kind = "text"                  # 送出前的檢查：text、duration（25、3:30、1:30:00）、clock（7:30 起床）；
                                      # 小工具用 deskkit_sdk::time_text 的同一個函式解析
menu = false                          # true 時列在卡片的右鍵選單（同時最多 6 個，遵守 visible_when）；
                                      # 帶 prompt_text 的先開輸入框。[[config]] 的 choice 也能寫 menu = true，
                                      # 會列成子選單、目前的值打勾（最多 2 個）
refresh = false                       # true 表示這個動作是「立即更新」，右鍵選單也會列出，見第 6 節「立即更新」
card_only = false                     # true 時只在卡片上使用（例如「下一首」），管理中心不列出
drag = false                          # true 時卡片上同 id 的 Button 或 Slider 成為卡片內拖曳區域（見下方說明）
drag_end = false                      # 與 drag 一起使用，true 時放開才生效（見下方說明）
visible_when = { key = "style", equals = "bars" }   # 選填：這個動作只在設定符合時才有意義，見下方說明

[preview.all]                         # 選填：預覽圖（`wgt preview`、社群倉庫）使用的設定，套用到全部樣式；
city = "臺北"                         # 鍵必須是上面宣告過的 [[config]]。不影響使用者的預設值
[preview.trend]                       # 只套用到這一種樣式，優先於 all。名稱是樣式選項的 value；
city = "東京"                         # 有 mode 時是「<mode>-<樣式>」，沒有樣式選項時是 default
```

`wgt verify manifest.toml` 會檢查語法、ID 格式、版本號、尺寸、頻道名稱、宿主動作權限、設定項目，
以及 `min_host_version` / `wit_version` 與目前 DeskKit 是否相容。`name`、`author`、`description` 會顯示在管理中心的
安裝同意面板與 `wgt install` 的權限說明，因此除了長度上限，也不得含換行、控制字元或改變文字方向的 Unicode 字元（例如 U+202E）；
`[[actions]].button_label` 同樣受此限制。`[[actions]].mirrors_setting` 必須是同一份 Manifest 已宣告的 `[[config]]` 鍵，
否則 `wgt verify` 失敗。

`[[actions]].drag = true` 時，卡片上同 `id` 的 `Button` 或 `Slider` 原語會成為卡片內拖曳區域：在裡面按住拖曳時，
宿主抑制視窗移動，並持續以 `on_action_with_payload(id, "pos:<rx>:<ry>")` 通知小工具（`rx`、`ry` 為游標位置
相對按鈕矩形的比例，0.0–1.0，四位小數）；放開滑鼠時再通知一次最終位置；純點擊（沒有移動）也帶相同的負載
（點擊即設定）。同一個值可能在同一幀抵達最多三次（拖曳取樣、放開與純點擊均可能抵達），處理函數應為冪等。
適合音量條、刷具粗細等拖曳式控制。若 manifest 沒有任何 `drag` 動作，這組機制完全不啟用；
動作沒有對應的 `Button` 或 `Slider` 原語時，卡片上點不到它（點擊判定只認 `Button` 與 `Slider` 原語），
只能從管理中心的動作區觸發，且不會帶位置負載。

要等放開才生效的拖曳（例如播放位置）再加上 `drag_end = true`：按住時照樣送 `pos:<rx>:<ry>`，放開時改送
`end:<rx>:<ry>`，中途失去滑鼠或控制項消失時送 `cancel`，每次拖曳只會有其中一種結尾；純點擊是一次 `pos:` 加一次 `end:`。

**圖磚選項（`presentation = "tiles"`）**：選項「選了看起來會不同」時，用圖片讓使用者一眼看出差別；
單位、間隔、排序這類純數值請用 `segmented` 或 `dropdown`。每個選項以 `picture` 指定示意圖，標籤請控制在 5 個字以內。
省略 `picture` 或名稱不認得時，該選項改以文字顯示；全部選項都沒有可用的圖時，整個設定改用一般的分段控制或下拉選單，
因此 Manifest 可以放心使用較新版本才有的名稱。圖片由管理中心依主題色繪製，可用的名稱：

| 用途 | `picture` |
| :--- | :--- |
| 日期與時鐘 | `date_agenda`、`month_grid`、`date_lunar`、`clock_split`、`clock_world`、`clock_large`、`clock_lunar`、`dial_details`、`dial`、`digits`、`dial_ticks`、`dial_square`、`dial_simple`、`clock_big`、`dials_world`、`date_vertical` |
| 倒數與進度 | `countdown_bar`、`countdown_ring`、`countdown_precise`、`progress_bars`、`rings_four`、`dots_year`、`timer_ring`、`timer_value` |
| 圓環、橫條、走勢、清單 | `rings_three`、`rings_two`、`ring_details`、`ring_bars`、`ring_lines`、`bars_three`、`bar_grid`、`value_bar`、`value_bars`、`value_trend`、`values_trend`、`values_two`、`lines_two`、`lines_split`、`link_quality`、`top_list`、`list_bars` |
| 待辦版面 | `todo_list`、`todo_grid`、`todo_focus` |
| 啟動器 | `launcher_folder`、`launcher_posters` |
| 便條紙 | `sticky_yellow`、`sticky_pink`、`sticky_green`、`sticky_blue` |
| 相簿 | `album_collage`、`album_single`、`album_fade`、`album_slide`、`album_zoom`、`album_none` |
| 家庭 | `home_overview`、`home_device`、`home_scenes` |
| 電池 | `battery_bars`、`battery_rings`、`battery_nested`、`battery_columns`、`battery_value` |
| 媒體 | `player`、`player_volume`、`player_cover`、`vinyl`、`lyrics`、`spectrum` |
| 天氣與股市 | `weather_forecast`、`weather_now`、`weather_details`、`moon_disc`、`sun_curve`、`quotes_list`、`quote_chart`、`up_red`、`up_green` |
| 內容種類（較矮的圖示） | `icon:activity`、`icon:battery`、`icon:bell`、`icon:calendar`、`icon:checklist`、`icon:clock`、`icon:cloud_sun`、`icon:cpu`、`icon:devices`、`icon:disk_io`、`icon:drive`、`icon:gpu`、`icon:hourglass`、`icon:music`、`icon:photo`、`icon:processes`、`icon:progress`、`icon:ram`、`icon:speaker`、`icon:stocks`、`icon:stopwatch`、`icon:timer`、`icon:tomato`、`icon:wifi` |

**資料夾（`presentation = "folder"`）**：設定頁顯示路徑與「選擇資料夾…」。只能用在 `type = "text"`，而且必須同時寫
`host_only = true`：小工具不會收到路徑，由宿主讀取內容。DeskKit、Windows 與程式安裝資料夾、
以及 `\\伺服器\共用` 這類網路位置不能選（連線成磁碟機代號後可以）。只在雲端的檔案會略過，不會觸發下載。

**照片**：`photo:<格>:fill` 或 `photo:<格>:<左>,<上>,<寬>,<高>`（DIP，格為 0–2）的 `Image` 由宿主畫上目前的照片，後面加 `:shade`
會依亮度壓暗上緣讓文字清楚，加 `:probe` 只告訴宿主格子大小。宿主以設定鍵 `album_state` 送回
`v1;狀態;第幾張;總數;暫停;日期;略過數`。按鈕圖示加 `:hover`（例如 `next:hover`）時只在滑鼠移入卡片時出現。目前只有官方相簿會有照片。

**色底**：`panel:<色調>[:solid]` 的 `Image` 鋪滿所在的容器、不占位置，畫在同一個容器的其他內容後面。色調為 `tray`（中性收納格）、
`handle`（小把手）、`key`（與按鈕相同的底）、`accent`、`yellow`、`pink`、`green`、`blue`；濃淡由宿主依主題與玻璃透明度決定，
`:solid` 是實色。四種顏色放在卡片最外層就是一張便條紙：淡色紙配深色字，深色主題稍深；全透明玻璃沒有紙，只在左緣留一小條顏色。
`accent:solid` 上面的文字與圖示自動換成白色。

**海報按鈕**：`Button` 的 `icon` 寫 `poster:<寬>x<高>:<圓角>:<0|1>:<sym|txt>:<內容>`（用 `deskkit_sdk::poster_tile::PosterTile` 組出）。
宿主有直式圖片時裁切填滿，沒有時以程式圖示的顏色為底、畫上圖示或字符，第四欄為 `1` 就在格子裡寫名稱。目前只有官方啟動器會有海報圖片。

**清單（`presentation = "list"`）**：讓使用者逐項新增、編輯、排序與移除，不必在一格文字裡自己打分隔符號。
只能用在 `type = "text"`，細節寫在 `list`：

```toml
[[config]]                            # 一個設定鍵存整份清單，值以逗號分隔："2330,0050,AAPL"
key = "symbols"
label = "股票"
type = "text"
default = "2330,0050"
presentation = "list"
list = { item = "symbol", max_items = 12, empty = "還沒有股票" }
```

| `list` 的欄位 | 說明 |
| :--- | :--- |
| `item` | `tag`（預設，一段文字，最多 40 字元、不含逗號）、`symbol`（英數字與 `^ . - =`，最多 16 字元，存成大寫）、`city`（從內建城市表挑選，存識別碼如 `taipei`；小工具以 `deskkit_sdk::cities::find` 換回名稱與時差）或 `link`（名稱與目標，存成 `名稱 \| 目標`；目標可以是網址、App、資料夾或檔案） |
| `max_items` | 最多幾項，1–32，預設 12 |
| `empty` | 沒有項目時顯示的文字，最多 24 字元；省略時為「還沒有項目」 |
| `slots` | 每項各存一個設定鍵時的鍵名前綴。`link` 必填，其他種類選填 |

使用 `slots = "item_"` 時，`presentation = "list"` 寫在 `item_1`，`item_2` 到 `item_<max_items>` 也都要宣告成
`type = "text"`、`tier = "internal"`，否則 `wgt verify` 失敗。使用者修改清單後，項目從 `item_1` 起依序存放，
用不到的鍵寫成空字串。`tag`、`symbol` 與 `city` 顯示成可移除的標籤，`link` 每項一列。

清單只改變設定頁的操作方式，小工具收到的值與一般文字設定相同，所以既有的文字設定改成清單時不必轉換舊值。
小工具仍要檢查內容：舊版存下的值可能不符合規則，設定頁會保留並標出原因，不會自動刪除。
不認得 `list` 的舊版 DeskKit 會拒絕這份 Manifest，請把 `min_host_version` 設成你測試過、支援清單的版本。

**由宿主提供的選項（`options_from`）**

`type = "choice"` 的下拉選單可以再列出目前實際有的東西，不必在資訊清單寫死「裝置 #1」：

```toml
[permissions]
telemetry = ["power.wireless_devices"]

[[config]]
key = "shown_devices"
label = "顯示裝置"
type = "choice"
default = "auto_lowest"
presentation = "dropdown"
options_from = "power.devices"
[[config.options]]
value = "auto_lowest"
label = "電量最低的裝置"
```

- `options` 排在前面，宿主的選項接在後面；不認得的來源只是沒有額外的選項。只能用在下拉選單。
- 目前的來源只有 `power.devices`（需要 `power.wireless_devices` 權限）：有電池的電腦先列「本機電池」，接著是現在讀得到電量的無線裝置，附圖示與電量。清單來自宿主已經讀到的資料，選單開著時也會更新，不會另外輪詢。
- 存下來的值：`host` 為本機電池，`device:名稱` 為那一部，`device#2:名稱` 為同名的第 2 部；沒有路徑、序號或位址。小工具用 `deskkit_sdk::host_options::DeviceChoice` 解析，再以 `position()` 對照遙測裡的裝置名稱。
- 選了的裝置不在時選項仍然留著，寫成「名稱（沒有連線）」。`position()` 會回傳 `None`：請說明那一部沒有連線，不要改成顯示別的裝置。
- 值相同的 `legacy` 選項會在宿主提供時列出（例如「本機電池」）。`slot_1`～`slot_3` 與 `match:部分名稱` 是舊的寫法，宿主找到裝置後會換成 `device:名稱`。
- 宿主程式以 `deskkit_common::host_options::fill()` 把清單併進欄位；任何列出設定選項的地方（管理中心、卡片右鍵選單）呼叫同一個函式就會有相同的內容。

### 多模式小工具的欄位

一個套件用鍵名為 `mode` 的 `choice` 設定提供多種模式時，可以再宣告以下欄位：

```toml
[permissions]
telemetry = ["disk.space", "disk.io"]          # 權限仍以這份清單為準，使用者同意的也是這份

[permissions.telemetry_by_mode]
disk-space = ["disk.space"]                    # 鍵是 mode 的選項值

[permissions.telemetry_hidden_at.all]          # 選填：mode = "all" 時，某些尺寸看不到的頻道
"disk.io" = ["small_2x2"]

[permissions.telemetry_when."disk.io"]         # 選填：設定符合時才採集
key = "mode"
any_of = ["disk-io", "all"]

[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "disk-space"
options = [
    { value = "disk-space", label = "儲存空間" },
    { value = "disk-io", label = "磁碟活動" },
    { value = "all", label = "全部", legacy = true },
]

[[config]]
key = "sort_by"
label = "排序"
type = "choice"
default = "name"
options = [{ value = "name", label = "名稱" }, { value = "free", label = "剩餘空間" }]
visible_when = { key = "mode", equals = "disk-space" }

[[actions]]
id = "reset_peak"
label = "重設峰值"
visible_when = { key = "mode", any_of = ["disk-io", "all"] }
```

- **`[permissions.telemetry_by_mode]`**：宿主只採集桌面上各小工具「目前模式」列出的頻道，省下用不到的背景工作。
  沒有列出的模式（上例的 `disk-io`、`all`）沿用整份 `telemetry`；設定裡還沒有 `mode` 時以它的 `default` 判斷。
  這個區段不會擴大權限：鍵必須是 `mode` 的選項，頻道必須已寫在 `telemetry`，否則 `wgt verify` 失敗。
  其他小工具也在用的頻道照樣會採集，你的小工具仍可能在別的模式收到有權限的資料。
- **`[permissions.telemetry_hidden_at.<mode>]`**：`頻道 = [尺寸]`，宿主在這些尺寸不為這張卡片採集該頻道
  （例如小卡片放不下程式排行）。只列出任何設定下都看不到的組合；同樣只影響採集，不改變權限。
- **`[permissions.telemetry_when."頻道"]`**：選填，寫法與 `visible_when` 相同（`key` 加 `equals` 或 `any_of`）。設定符合時才採集這個頻道，
  例如只有某一種顯示風格用得到的磁碟空間；同樣只影響採集，不改變權限。
- **選項 `legacy = true`**：只為已存過這個值的使用者保留。小工具庫不列出標成 `legacy` 的 `mode` 選項；
  設定頁同樣只在目前的值就是它時才列出。小工具仍須照常處理這個值。
- **小工具庫的樣式**：小工具庫把每種顯示內容（`mode`）的每個樣式都列成一張可以直接加入的預覽，不必另外登記。
  樣式取自該內容看得見的第一個基本設定：`type = "choice"`、`presentation = "tiles"`、鍵以 `style` 或 `layout` 結尾，
  而且有兩個以上不是 `legacy` 的選項；名稱就是選項的 `label`，搜尋也找得到。某個樣式在某些尺寸和前面的樣式看起來一樣時，
  用 `same_at` 列出那些尺寸，就不會重複出現；排在最前面的選項不能寫 `same_at`。
- **`visible_when`**（`[[config]]` 與 `[[actions]]`）：`key` 是同一份 Manifest 已宣告的設定；`equals`（單一值）與
  `any_of`（多個值，任一相符）必須恰好填一個，而且值必須是該設定可能出現的值，否則 `wgt verify` 失敗。
  設定欄位不符條件時從設定頁隱藏，已存的值保留；它依賴的欄位被隱藏時也一起隱藏，條件不可互相循環。
  動作不符條件時不列在設定頁；卡片上的按鈕不受影響，所以 `on_action` 仍要能在任何模式下安全地收到這個動作。

介面版本相容規則：主版號相同；`0.x` 期間次版號也必須相同；且小工具的版本不能比主程式的介面版本新。
`min_host_version` 只比較 `主.次.修`（忽略 `-beta` 等預先發行標記）。

### 從 WIT 0.5 升級到 0.6

以 0.5.0 或更早版本建置的小工具，新版 DeskKit 會拒絕安裝與載入，並說明需要重新建置。

1. 更新 DeskKit 原始碼（`crates/deskkit-sdk` 與 `wit/widget.wit`），`wgt.exe` 也換成同一版。
2. `manifest.toml` 改成 `wit_version = "0.6.0"`，`min_host_version` 改成你測試過、支援 WIT 0.6 的 DeskKit 版本，並提高 `version`。
3. 自行建立 `StyleProps` 或 `FlatUiNode` 的程式要補上新欄位：`width_dip`、`min_width_dip`、`max_width_dip` 填 `None`，
   `flex_basis_zero` 填 `false`，效果與以前相同。只用 `UiNode` 的程式不必改。
4. `match ctx.size` 補上新的尺寸 `Narrow1x2`、`Short2x1`、`Tall2x4`。沒有列在 `sizes` 的尺寸不會收到，可以與最接近的尺寸共用版面。
5. 重新執行 `wgt build`，再以 `--dry-run` 與 `--audit-layout` 檢查每個尺寸。

0.6 新增：固定與限制欄寬（見第 4 節「寬度」），三種卡片尺寸 `1x2`、`2x1`、`2x4`，分類用的語意色 `Coral` 與 `Teal`，以及無線裝置的左右耳、充電盒、舊讀數時間與充電未知（見第 5 節 `wireless_devices`）。

安裝第三方套件時，管理中心會在視窗內的同意面板列出名稱、版本、作者（標示「作者為自行填寫、未經驗證」）、來源資料夾，
以及每項權限的白話說明（原始識別字以次要文字顯示）；升級時顯示「取代 vA → vB」並標出新增的權限。按鈕為左「取消」、右「安裝」，預設按鈕是「取消」（Enter 與 Esc 都是取消），
要按「安裝」才會開始。`wgt install` 在終端機輸出同一份內容。

`com.deskkit.` 是官方小工具保留的 ID 前綴：使用者安裝目錄（`%LOCALAPPDATA%\DeskKit\packages`）內的套件若使用這個前綴，
管理中心與 `wgt install` 會拒絕安裝，`wgt new` 會拒絕建立專案，啟動時探索與載入也會略過並在 `wgt list` 列出原因。
官方建置（`scripts\build-widgets-aot.ps1` → `target\packages`、發行包的 `packages`）以 `wgt pack-pkg` 產生，
屬於「內建」來源，不受影響。判斷依據是套件所在的目錄（來源），不是任何命令列旗標：旗標可以被任何人加上，
而使用者安裝目錄只有安裝流程會寫入。

管理中心會在顯示同意面板**之前**計算 `manifest.toml` 與 `widget.wasm` 的 SHA-256，安裝時再比對一次；
使用者同意之後檔案若被換掉，安裝會中止並要求重新檢視。正式版交給 `wgt.exe` 安裝時以
`--expect-manifest-sha256` / `--expect-wasm-sha256` 傳入同一組雜湊。

## 9. 沙盒限制

| 項目 | 上限 | 超過時 |
| :--- | :--- | :--- |
| 記憶體 | 8 MiB | 該次呼叫失敗 |
| 單次呼叫的運算量 | 200 萬步（fuel） | 該次呼叫中止 |
| 單次呼叫的時間：`on_render`、`on_telemetry`、`on_wakeup`、`on_suspend`／`on_resume` | 約 100–200 ms（時鐘每 100 ms 一跳、2 跳）；到時自己用掉的處理器時間還不到 50 ms 就延長，最久約 1 秒 | 該次呼叫中止；因延長到底而中止的不算失敗 |
| 單次呼叫的時間：`on_init`、`on_config_changed`、`on_action` | 約 1 秒（10 跳）；到時處理器時間還不到 500 ms 就延長，最久約 1.8 秒 | 同上 |
| 在回呼裡睡眠（`std::thread::sleep` 等） | 不允許 | 該次呼叫中止；要在之後醒來請用 `host_request_wakeup` |
| 成功但太慢的呼叫：`on_render` 等常態呼叫 | 50 ms 處理器時間 | 回傳結果照用，但記一次失敗 |
| 成功但太慢的呼叫：`on_init` 等偶發呼叫 | 500 ms 處理器時間 | 回傳結果照用，但記一次失敗 |
| `on_render` 回傳的節點數 | 512 | 整次輸出作廢並記一次失敗（不會截斷） |
| `on_render` 回傳的文字總量 | 64 KiB | 同上 |
| `on_render` 單一字串（文字、圖示、顏色） | 4 KiB | 同上 |
| 走勢圖點數 | 1024 | 同上 |
| 單次呼叫往宿主傳的資料（參數與回傳值，wasmtime hostcall fuel） | 1 MiB | 該次呼叫中止 |
| 鍵值儲存 | 64 KiB | `host_kv_set` 回傳錯誤 |
| `host_log_*` | 每行 512 字、每分鐘 60 行 | 截斷／丟棄 |
| `host_open_uri`、剪貼簿 | 16 KiB | 拒絕 |
| `host_request_wakeup` | 最短 100 ms、最長 60 秒後 | 夾到範圍內 |
| 專屬資料夾 | 4 MiB | 寫入失敗 |

合併為 10 個之前的 21 個官方小工具實測（`--dry-run` 每個尺寸 × 深／淺／高對比各 12 輪）：`on_render` 最多 112 個節點（行事曆）、
文字最多 2206 位元組、最長單一字串 63 位元組；`on_render` 最慢 0.87 ms（debug 建置），遠低於上述上限。
發佈前請以 `deskkit-app --dry-run --packages-dir <目錄>` 檢查自己的小工具：每個小工具會列出一行 `[TIMING]`，
有失敗時加上 `FAULTS n`。

60 秒內失敗 3 次（中間有成功的呼叫也照算），宿主會暫停該小工具、顯示錯誤卡片，管理中心也會標示「已暫停」
（可手動重試）。30 秒後宿主只放行一次試探呼叫：成功就恢復，再失敗則暫停時間加倍，最長 10 分鐘。
呼叫被中止或發生陷阱後，宿主會在下一次呼叫前把小工具重建成新的沙盒實例（連續故障時重建也會退避，最長 30 秒），
並以目前的設定重新呼叫 `on_init`：
記憶體中的狀態會遺失，需要保留的資料請放在 `host_kv_set` 或專屬資料夾。
一個小工具出錯不會影響其他小工具或宿主。

沙盒內沒有：任意檔案系統、網路、執行緒、環境變數、時區資料庫。

## 10. 測試

小工具是普通的 Rust 型別，可以直接寫單元測試（不需要 WASM）：

```rust
#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, FrameContext, ThemeMode, Widget, WidgetSize};
    use super::*;

    #[test]
    fn shows_subtitle_from_config() {
        let mut w = Hello::default();
        assert!(w.on_init("subtitle = 你好").is_ok());
        let nodes = w
            .on_render(&FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0))
            .to_flat_nodes();
        assert!(nodes.iter().any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "你好")));
    }
}
```

值得測的事：每個尺寸都能產生畫面、設定的每個選項都有效果、內容沒變時 `on_wakeup` / `on_telemetry` 回傳 `false`、
資料是 `None` 時不會出錯。

在真正的沙盒與排版引擎裡檢查：

```powershell
wgt build C:\work\hello-widget
deskkit-app --packages-dir C:\work\hello-widget\dist --dry-run               # 能否在沙盒內載入
deskkit-app --packages-dir C:\work\hello-widget\dist --audit-layout C:\work\png   # 各尺寸、各縮放比是否跑版 + PNG
deskkit-app --packages-dir C:\work\hello-widget\dist --debug                 # 實際顯示在桌面上，日誌另寫到 deskkit-debug.log
```

## 11. `wgt` 指令

| 指令 | 說明 |
| :--- | :--- |
| `wgt new <目錄> <widget-id> <顯示名稱> [--template value\|list\|clock]` | 以範本建立專案。SDK 預設取自公開儲存庫的標籤；`--sdk <原始碼目錄>`（或環境變數 `DESKKIT_SDK_DIR`）改用本機原始碼，`--sdk-git`、`--sdk-tag` 指定其他來源 |
| `wgt check [專案目錄] [--store] [--skip-tests] [--out <目錄>] [--app <deskkit-app.exe>]` | 清單、建置、大小、沙盒、排版、預覽圖與測試。`--store` 加上社群倉庫的規則；`--official` 只給官方小工具使用（允許保留的 ID 前綴） |
| `wgt preview [專案目錄] [--out <目錄>] [--app <deskkit-app.exe>]` | 每個樣式 × 尺寸 × 深淺色各一張 PNG 與 `overview.html`；預設放在 `dist\previews` |
| `wgt describe [專案目錄]` | 以 JSON 印出清單的內容（社群倉庫的索引產生器使用） |
| `wgt build [專案目錄] [--install] [--force]` | 編譯、預編譯並輸出 `dist\<widget-id>\{manifest.toml, widget.wasm, widget.cwasm}`；`--install` 順便安裝；`--force` 允許裝回較舊的版本 |
| `wgt verify <manifest.toml>` | 檢查 Manifest 與版本相容性 |
| `wgt install <套件資料夾> [--force] [--yes] [--packages-root <目錄>] [--expect-manifest-sha256 <hex>] [--expect-wasm-sha256 <hex>]` | 從 `widget.wasm` 在本機預編譯，安裝或升級到 `%LOCALAPPDATA%\DeskKit\packages\<widget-id>`；給了 `--expect-*` 時，檔案雜湊不符就中止。`com.deskkit.` 開頭的 ID 一律拒絕。顯示權限說明後需輸入 `y` 同意；非互動環境（腳本、CI）需加 `--yes`，或同時給兩個 `--expect-*`，否則不安裝也不寫入任何檔案 |
| `wgt upgrade <套件資料夾> [--force] [--yes]` | 升級（檢查版本號有提高；同意規則同 `install`） |
| `wgt uninstall <widget-id>` | 移除自行安裝的套件 |
| `wgt list` | 列出找得到的所有套件與版本，以及因不相容被略過的套件 |
| `wgt pack <widget.wasm> <output.cwasm> [--trust-manifest <manifest.toml>]` | 只做預編譯；加 `--trust-manifest` 才會把這份 `.cwasm` 連同該 Manifest 記入本機信任紀錄 |
| `wgt pack-pkg <widget.wasm> <manifest.toml> <輸出資料夾>` | 由現成的 `.wasm` 組出套件資料夾，並把本機編譯的 `.cwasm` 記入信任紀錄 |

所有指令都接受 `--trust-store <檔案>`，改用指定的信任紀錄（預設 `%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`）。

`wgt.exe` 隨安裝包提供（在 DeskKit 的安裝目錄內），也可以從原始碼建置：`cargo build --release -p deskkit-cli`。
發行版主程式沒有編譯器，管理中心安裝套件時會在背景呼叫同目錄的 `wgt.exe` 在本機預編譯（含 JIT 的開發版則在背景執行緒編譯）；
編譯期間管理中心與桌面小工具照常運作，安裝按鈕顯示「處理中…」。

### 預編譯檔的信任規則

`widget.cwasm` 是原生機器碼，載入時無法在沙盒內檢查，所以主程式在反序列化之前會比對它的 SHA-256，只接受：

1. 這台電腦由 `widget.wasm` 編譯出來的（`wgt install`、`wgt build`、`wgt pack-pkg`、管理中心安裝都會記錄）；
2. 隨主程式發行、列在 `deskkit-app.exe` 同目錄 `bundled-packages.sha256` 的官方小工具。

每筆紀錄同時綁定 `widget.cwasm` 與 `manifest.toml` 的 SHA-256（格式：`<cwasm 雜湊>  <manifest 雜湊>  <widget-id>`）：
安裝後改動 Manifest（例如加權限）同樣會被拒絕，必須重新安裝並再次同意。舊版只有兩欄的紀錄一律視為不受信任，
開發環境重新執行 `scripts\build-widgets-aot.ps1` 即可。

套件資料夾裡的任何清單都不會被採信；別人給你的 `.cwasm` 一律拒絕，管理中心會標示「未經本機編譯」，重新安裝一次即可。
分享套件時請交出含 `widget.wasm` 的整個資料夾。`widget.cwasm` 也與產生它的 wasmtime 版本綁定：
DeskKit 更新後若載入失敗，重新安裝或用新版的 `wgt` 重新 `build` 即可。

## 12. 目前做不到的事

寫小工具之前先確認需求不在這張清單上：

- **連網**：`network_http` 欄位與 WIT 的 `http-fetch` 已定義，但宿主尚未開放，呼叫一律失敗（錯誤訊息含
  「此版本尚未開放連網」，不會扣任何配額）。安裝同意面板與 `wgt install` 的說明也會註明這項權限目前不會生效。
  官方的天氣、股市、行事曆、AI 用量小工具目前是由宿主端的 `deskkit-connect` 代為連線，這條路徑沒有開放給第三方。
- **自訂繪圖**：只能用第 4 節列出的節點，沒有畫布或自訂向量圖。
- **多語系**：介面文字與 Manifest 標籤目前只有一種語言。
- **Rust 以外的語言**：介面本身是標準的 WASM Component（WIT），理論上任何能產生 Component 的語言都可以，
  但目前只有 Rust SDK，其他語言沒有範本也沒有測試過。
- **簽章與市集**：套件沒有數位簽章，也沒有集中的下載來源。社群倉庫的設計見 [WIDGET_STORE_DESIGN.md](./WIDGET_STORE_DESIGN.md)，還沒有上線。

這些項目的規劃見 [ROADMAP_AND_PROGRESS.md](./ROADMAP_AND_PROGRESS.md)。
