# DeskKit 小工具開發指南

DeskKit 的每個小工具都是一個獨立套件：一個資料夾，裡面有 `manifest.toml` 和 `widget.wasm`
（安裝時在使用者的電腦上預編譯成 `widget.cwasm`）。
官方內建的小工具與你寫的小工具走完全相同的管線（同一份 `wit/widget.wit`、同一個沙盒、同一套權限），
主程式本身不包含任何小工具的程式碼。

這份文件帶你從零做出一個小工具並分享給別人，後半是開發守則。API 與欄位的完整參考在 [SDK 使用說明](./SDK_GUIDE.md)。

> 現況（2026-12-11）：SDK 尚未發佈到 crates.io，開發時需要一份 DeskKit 原始碼；套件沒有數位簽章與市集；
> 第三方小工具還不能連網。介面版本為 `deskkit:widget@0.6.0`，在凍結 1.0 之前可能調整。
> 以 0.5.0 或更早版本建置的小工具（含未填 `wit_version` 的套件，視為 0.2.0）不會載入，必須重新建置，見 [升級說明](./SDK_GUIDE.md#從-wit-05-升級到-06)。

## 1. 準備環境

需要 Windows 11、DeskKit、Rust（stable）與 MSVC 建置工具。不需要 DeskKit 原始碼。

```powershell
rustup target add wasm32-wasip2
```

`wgt.exe` 在 DeskKit 的安裝目錄（`%LOCALAPPDATA%\Programs\DeskKit`）；把該目錄加進 `PATH`，或以完整路徑執行。
`wgt check` 與 `wgt preview` 會呼叫同目錄的 `deskkit-app.exe`。

## 2. 建立、建置、安裝

```powershell
wgt new C:\work\hello-widget io.github.<你的帳號>.hello "Hello 小工具" --template value
wgt build C:\work\hello-widget --install
```

- `--template` 有三種，省略時是 `value`：

  | 範本 | 內容 |
  | :-- | :-- |
  | `value` | 會變動的數值：圓環與走勢圖兩種樣式、讀取遙測、超過門檻改色 |
  | `list` | 點一下打勾的清單：由設定填內容、記住狀態、空白狀態、`[preview]` |
  | `clock` | 時間：每分鐘醒來一次、當地時區、兩種樣式、`same_at` |

  每一種都有多種尺寸、測試、`LICENSE` 與 `README.md`，改成自己的內容即可。
- 專案以 git 標籤（`sdk-<WIT 版本>`）相依 `deskkit-sdk`，第一次建置時 Cargo 會自動下載。
  要用本機的 DeskKit 原始碼開發，加上 `--sdk <原始碼目錄>`，或設定環境變數 `DESKKIT_SDK_DIR`。
  從分支或自己的 fork 取得時用 `--sdk-git <網址>` 與 `--sdk-tag <標籤>`。
- `wgt build` 會編譯成 WASM Component、在本機預編譯，輸出 `dist\<widget-id>\{manifest.toml, widget.wasm, widget.cwasm}`，
  並把這份 `widget.cwasm` 的雜湊記入本機信任紀錄（所以 `--packages-dir dist` 可以直接載入）；
  加上 `--install` 會從 `widget.wasm` 編譯後安裝到 `%LOCALAPPDATA%\DeskKit\packages\<widget-id>`。
- 用到宿主動作（媒體控制、鎖定電腦、由宿主同步資料等 `deskkit-action://…`）時，要在 `[permissions] host_actions`
  宣告對應的類別；`open_uri = true` 只代表開啟外部 `https://` 連結。可用的類別見 [SDK 使用說明第 6 節](./SDK_GUIDE.md#6-宿主功能)。
  開連結、寫剪貼簿、鎖定電腦這類有副作用的請求只能在 `on_action`（使用者點擊）裡送出，其他回呼送出的會被宿主丟棄。
  一次點擊最多開 1 個連結、寫 1 次剪貼簿，多送的會被丟棄；`host_kv_set` 由宿主批次寫檔，不必自己節流。
- `wgt build --install` 與 `wgt install` 會先列出權限並要求輸入 `y`；在腳本或 CI 中執行時請加 `--yes`。
- 安裝後開啟 DeskKit 管理中心，從「小工具庫」把它加入桌面。DeskKit 執行中也可以在「系統」按
  「選擇資料夾…」選擇 `dist\<widget-id>` 資料夾，管理中心會先顯示權限同意面板，按「安裝」後立即啟用並出現在桌面。
- 管理中心設定頁的 `[[actions]]` 按鈕預設寫「執行」；請以 `button_label` 給一個 6 字以內的動詞（例如「同步」、「清除」、「登入」），
  `label` 則是這一列的標題。
- 只是在卡片上快速切換某個設定的動作（例如「切換顯示風格」），請加上 `mirrors_setting = "<config key>"`：
  管理中心的設定頁已經有同一個選項，就不會再重複顯示這顆按鈕；卡片上的按鈕照常運作。
  宿主之後重送設定時這個鍵仍是舊值，請用 `deskkit_sdk::ConfigMemory` 只套用值真的改變的鍵，否則卡片上的切換會被蓋回
  （見 [SDK 使用說明第 3 節](./SDK_GUIDE.md#3-設定)）。
- 小工具只會開到固定網站時，請在 `[permissions]` 加上 `open_uri_domains = ["example.com"]`；沒有宣告時同意面板會把
  「可開啟任何網站」標為較高風險。`network_http` 在此版本沒有作用（`http-fetch` 一律失敗）。

## 3. 改成你要的樣子

`src/lib.rs` 的骨架：

```rust
use deskkit_sdk::{FrameContext, UiNode, Widget, WidgetSize};

#[derive(Debug, Default)]
pub struct Hello { subtitle: String }

impl Widget for Hello {
    fn id(&self) -> &'static str { "com.example.hello" }

    // 設定以「key = value」逐行文字傳入；設定變更時 on_config_changed 會再呼叫一次
    fn on_init(&mut self, config: &str) -> Result<(), String> { /* 解析 */ Ok(()) }

    // 回傳 true 表示畫面需要重繪；回傳 false 時宿主完全不重繪
    fn on_wakeup(&mut self, _timestamp_ms: u64) -> bool { false }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => UiNode::text(self.subtitle.clone(), 16.0, false),
            _ => UiNode::text(format!("{}（寬版）", self.subtitle), 16.0, false),
        }
    }
}

deskkit_sdk::export_widget!(Hello);
```

三件事決定一個小工具：

1. **資料從哪來**：系統資料在 `manifest.toml` 宣告遙測頻道後由 `on_telemetry` 收到；時間由 `on_wakeup` 收到；
   使用者輸入來自設定與按鈕（`on_action`）。
2. **什麼時候重繪**：只有你回傳 `true` 的時候。
3. **畫面長怎樣**：`on_render` 回傳一棵 `UiNode` 樹（`VStack`、`HStack`、`Text`、`RingGauge`、`ProgressBar`、`Sparkline`、`Button`…），
   每個尺寸各寫一種版面。

各自的寫法、所有節點與欄位見 [SDK 使用說明](./SDK_GUIDE.md)。想看完整的例子，`widgets/` 目錄下的 15 個官方小工具都是用同一套 SDK 寫的：
`widget-launcher` 適合入門（單一畫面、不用遙測），`widget-power` 示範遙測資料與兩種模式，
`widget-time` 示範多種模式與定點喚醒。

## 4. 檢查

```powershell
wgt check C:\work\hello-widget       # 清單、建置、大小、沙盒、排版、預覽圖、測試，一次跑完
wgt preview C:\work\hello-widget     # 每個樣式 × 尺寸 × 深淺色各一張圖，加上一頁總覽
```

- 沒過的項目會寫出問題與修法，並以非零代碼結束。加上 `--store` 會再檢查社群倉庫的規則（權限範圍、名稱、相依套件、
  授權、原始碼限制…），和倉庫的自動檢查是同一個指令。`--out <目錄>` 會留下打包好的 `.dkwidget` 與預覽圖。
- 檢查在暫存資料夾進行，不會讀寫你的 DeskKit 設定，也不會安裝。
- 預覽圖的遙測與時間是固定的示意值，小工具自己存的資料是空的。想示範不同的設定，在 `manifest.toml` 加 `[preview]`，
  寫法見 [SDK 使用說明第 8 節](./SDK_GUIDE.md#8-manifesttoml-完整欄位)。

`wgt check` 的沙盒與排版兩項就是下面的指令；要看各縮放比的圖或自己除錯時可以單獨執行：

```powershell
deskkit-app --packages-dir C:\work\hello-widget\dist --dry-run        # 沙盒載入 + 排版自檢
deskkit-app --packages-dir C:\work\hello-widget\dist --audit-layout C:\work\png
```

`--audit-layout` 會以實際文字量測檢查每個尺寸與樣式：內容超出卡片、文字重疊或被壓扁會回報「跑版」並以非零代碼結束；
給目錄時另輸出 100%–300% 七種縮放比的 PNG。另外會列出「字小」（低於 11.5 DIP 的文字）與「抖動」（走勢圖的位置或寬度
隨數值長短改變）；`wgt check` 加上 `--audit-strict`，這兩類也算不通過。寬度的鎖定方式見
[SDK_GUIDE.md](./SDK_GUIDE.md) 的「寬度」一節。

## 5. 分享、升級與移除

- 分享：把 `dist\<widget-id>` 整個資料夾（可以壓成 zip）交給對方，對方以 `wgt install <資料夾>` 或管理中心「系統」的
  「選擇資料夾…」安裝。安裝時會從 `widget.wasm` 在對方的電腦重新預編譯；資料夾裡的 `widget.cwasm` 不會被使用，
  直接把資料夾指給 `--packages-dir` 也不會載入（「未經本機編譯」）。只有 `widget.cwasm` 沒有 `widget.wasm` 的套件無法安裝。
- `manifest.toml` 的 `min_host_version` 比對方的 DeskKit 新、或 `wit_version` 與對方不相容時，安裝與載入都會被拒絕並說明原因。
  建議同時提供原始碼，讓對方可以自己建置。
- 升級：提高 `manifest.toml` 的 `version` 後重新 `wgt build --install`（要裝回較舊的版本需加 `--force`）。
- 移除：管理中心 → 該小工具的設定頁 →「移除小工具」，或 `wgt uninstall <widget-id>`。
  在管理中心移除自行安裝的小工具後，20 秒內可按「復原」；之後（或 DeskKit 結束時）才刪除套件資料夾，並一併刪除
  `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`、`widget-data\<widget-id>`、該小工具的行事曆登入資料與本機信任紀錄。
  內建小工具也能解除安裝：外觀與選項保留，它自己的資料（列在 `deskkit-common/src/widget_data.rs`）在 20 秒的復原時限後刪除；可以從小工具庫的「更多小工具」裝回。
- `wgt uninstall` 只刪除套件資料夾，設定檔與資料夾會保留。

> **給使用者的提醒也請轉達**：DeskKit 只執行在使用者自己電腦上由 `widget.wasm` 編譯的 `.cwasm`（以及隨主程式發行的官方套件），
> 但套件仍沒有數位簽章：名稱、作者與 `widget-id` 都是自行填寫的。安裝前請看清楚同意面板列出的權限，只安裝來源可信的套件。

---

## 6. 開發守則

官方小工具遵守、也希望第三方小工具遵守的規則。前四條會直接影響使用者的電腦，請當成必要條件。

### 效能

1. **內容沒變就不重繪。** `on_telemetry`、`on_wakeup`、`on_action` 只有在畫面上會出現的值改變時才回傳 `true`。
   做法是把「顯示出來的值」（例如四捨五入後的百分比）存起來比對，而不是比對原始資料。
2. **不需要每秒醒來就不要每秒醒來。** 畫面每分鐘才變的小工具，在 `on_wakeup` 結尾呼叫
   `host_request_wakeup(下一個整分)`。
3. **只宣告用得到的遙測頻道。** 每個頻道都代表宿主要多收集一份資料；`cpu.cores`、`process.top`、`disk.io` 這類進階頻道成本較高。
4. **每次呼叫都要很快結束。** 不要在生命週期函式裡做大量運算；單次呼叫有運算量與時間上限，超過會被中止，連續三次就會被停用。
   `on_render` 等常態呼叫即使成功，超過 50 ms 也記一次失敗；`on_render` 最多回傳 512 個節點、文字合計 64 KiB
   （數字與其他上限見 SDK 使用說明第 9 節）。

### 權限與隱私

5. **權限用多少宣告多少。** 使用者安裝時會看到你宣告的每一項；多餘的權限只會降低信任。
6. **不要把敏感資料寫進鍵值儲存或設定。** 這些內容以明文存在使用者的電腦上。
7. **`id` 用你自己的網域**（`com.<你的名字或組織>.<小工具>`）。`com.deskkit.` 是官方保留前綴：`wgt new` 不會建立、
   `wgt install` 與管理中心不會安裝，放進使用者套件目錄也會在啟動時被略過。ID 最長 128 字元、至少兩段，以 `.` 分段，
   每段只能用小寫英數與 `-`、`_`，且開頭與結尾必須是英數（所以 `a.b.`、`.a.b`、`a..b`、`a.-b` 都不行）；
   任何一段都不能是 Windows 保留的裝置名稱（`con`、`prn`、`aux`、`nul`、`com0`–`com9`、`lpt0`–`lpt9`）。
   原因：Windows 會把路徑結尾的點去掉，`a.b.` 與 `a.b` 其實是同一個資料夾。安裝時若目的資料夾已屬於另一個 ID 的套件，也會拒絕。
   `name`／`author`／`description` 限 64／64／200 字元，且不得含換行或控制字元。

**連線設定不能靠預設值。** 使用者自行安裝的小工具，`manifest.toml` 裡的預設值（例如 `ics_url`）不會交給宿主拿去連線；
   只有使用者在管理中心親手輸入的網址或帳號才會用。宿主的對外連線只走 https，且送出前會拒絕指向本機、區域網路、
   link-local（含雲端中繼資料位址）、CGNAT 與 IPv6 ULA 的位址，每次轉址都重新檢查（最多 3 次）。

`log-info` / `log-warn` 只適合開發時除錯：每筆截到 512 字元、每分鐘最多 60 筆，使用者匯出的診斷包也不含這些行。

### 版面與外觀

> 完整的 Design Tokens（網格幾何、語意色、玻璃表面、字級字重、彈簧動效、五狀態規格）見
> [設計系統手冊](./DESIGN_SYSTEM.md)；本節只列小工具開發者的必要規則。

8. **每個宣告的尺寸都要有完整的版面**，並且都通過 `--audit-layout`（不跑版、沒有被截斷的重要資訊）。
   不想支援的尺寸就不要列在 `sizes`。
9. **只用語意色。** 不要假設背景是深色或淺色；主題、高對比都由宿主處理。
10. **一張卡片講一件事。** 2×2 放一個最重要的數字；大尺寸是補充細節，不是塞更多不相關的東西。
    標題 13、說明 11–12、主要數字 40–52，最外層內距 16。`1x2`、`2x1` 的內距是 10，沒有標題列，只放一個數字（或兩三個
    同類的小圖示）；字級下限與其他尺寸相同，放不下就少放內容。
11. **會跳動的數字開 `tabular_nums`**，避免數字寬度變化造成畫面抖動；可能過長的文字開 `ellipsis`。
12. **資料還沒到、或這台電腦沒有該硬體時，要有明確的空狀態**（例如「沒有電池」），不要留白或顯示 0。
    會向外取得資料的小工具在標題列右邊放 SDK 的「立即更新」按鈕（見 SDK 使用說明第 6 節）。
13. **讓螢幕閱讀器讀得懂。** 宿主會把每個節點的 `accessible-label`（WIT `flat-ui-node.accessible-label`）交給
    Windows UI Automation：卡片名稱後面接上文字、量表（「CPU: 42%」）等標籤組成摘要，卡片上的每個 `Button`
    則各自成為一個可「按下」的按鈕（與滑鼠點擊同一條路徑）。按鈕名稱依序取 `accessible-label`、按鈕文字、
    常見圖示的通用名稱（`refresh` →「重新整理」、`play` →「播放」……），最後才是 `action_id`。
    所以：能寫文字就寫文字；只有圖示的按鈕盡量用常見圖示名稱，或把 `action_id` 取成看得懂的名字；
    量表的 `label` 不要留空；裝飾用的圖片與文字標記不要塞進必要資訊。詳見 SDK 使用說明第 4 節「螢幕閱讀器」。
### 穩健性

14. **不要 `unwrap()` / `panic!()`。** 小工具內的 panic 會被算成一次失敗；所有 `Option` 與解析失敗都要有預設值。
15. **忽略不認得的設定鍵，容忍缺少的設定鍵。** 宿主可能附加自己的鍵（例如 `host_tz_offset_min`）。
16. **`id()` 與 `manifest.toml` 的 `id` 必須一致**；發佈新版時記得提高 `version`。
17. **寫單元測試。** 至少涵蓋：每個尺寸都能產生畫面、每個設定選項、內容沒變時不重繪。寫法見 SDK 使用說明第 10 節。

### 發佈前檢查清單

- [ ] `wgt verify manifest.toml` 通過
- [ ] `cargo test` 通過
- [ ] `deskkit-app --packages-dir dist --dry-run` 通過
- [ ] `deskkit-app --packages-dir dist --audit-layout <目錄>` 沒有「跑版」，看過輸出的 PNG
- [ ] 實際放在桌面上執行一段時間，工作管理員裡 DeskKit 的 CPU 用量沒有因為你的小工具而上升
- [ ] `description`、`author`、`version` 都填了
- [ ] 權限清單裡沒有用不到的項目

## 7. 版面規則

- 所有尺寸單位都是 DIP。卡片大小固定為（寬×高）1×2 = 72×160、2×1 = 160×72、2×2 = 160×160、4×2 = 336×160、
  2×4 = 160×336、4×4 = 336×336、6×4 = 512×336，宿主依螢幕縮放比放大，小工具不需要、也無法知道實際像素。
  內距用 `size.card_padding()`（1×2 與 2×1 為 10，其餘 16）。
- 小螢幕（邏輯解析度低於 1024×720）會等比縮小整張卡片，版面比例不變。
- 內容總高度超過卡片時，排版引擎會壓縮各列；超出的部分會被卡片裁掉。每個支援的尺寸都請用
  `--audit-layout` 檢查一次。
- 小工具的位置由宿主決定：一律對齊網格，不會與其他小工具或桌面圖示重疊。桌面沒有空位時，小工具不會顯示，
  管理中心會在該小工具旁標示「桌面已無空位，暫未顯示」，空間釋出後自動出現。

## 8. 想貢獻官方小工具

把小工具放進 `widgets/widget-<名稱>/`，並且：

1. 加入根目錄 `Cargo.toml` 的 `[workspace] members`，以及 `scripts/build-widgets-aot.ps1`、`scripts/check-all.ps1` 的清單。
2. 遵守 [ENGINEERING_STANDARDS.md](./ENGINEERING_STANDARDS.md)（`#![forbid(unsafe_code)]`、Clippy pedantic 零警告、不得 `unwrap`）。
3. 提交前執行 `.\scripts\check-all.ps1`，並更新 [BASE_WIDGETS_CHECKLIST.md](./BASE_WIDGETS_CHECKLIST.md)。
4. 分支與提交訊息格式見 [GENERAL_GUIDELINES.md](./GENERAL_GUIDELINES.md)。
