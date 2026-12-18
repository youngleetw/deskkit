# DeskKit 架構體檢報告（Architecture Audit — 架構組交付）

> 產出日期：2026-12-19。範圍：`deskkit` 工作區全部 10 個 crate 與 22 個官方小工具（HEAD `a36b5a2`，v0.7.0）。
> 本報告為三組派發任務中「架構組」的 Phase 1 交付物；重構路線圖與受影響檔案清單見第 7、8 節。
> 所有數字與程式碼引用均來自本機實際盤點，非文件轉述；文件與程式碼不一致處以程式碼為準（見第 6 節「文件漂移」）。

---

## 1. 現況盤點：Crate DAG 與模組結構

### 1.1 依賴分層（實際 `Cargo.toml` 盤點）

單向依賴與 `GENERAL_GUIDELINES.md` §1 宣告一致，無循環相依：

```mermaid
flowchart TD
    common[deskkit-common<br/>純資料結構 + WIT 真相]
    sdk[deskkit-sdk<br/>Widget trait + export_widget!]
    render[deskkit-render<br/>D2D + Taffy + 主題]
    desktop[deskkit-desktop<br/>Win32 視窗 + 桌面]
    telemetry[deskkit-telemetry<br/>PDH / SMTC / 音訊]
    runtime[deskkit-runtime<br/>Wasmtime 沙盒]
    connect[deskkit-connect]
    login[deskkit-login]
    cli[deskkit-cli<br/>wgt 工具]
    app[deskkit-app<br/>組裝層]
    widgets[widgets/* × 22]

    sdk --> common
    render --> common
    desktop --> common
    telemetry --> common
    runtime --> common
    connect --> common
    login --> common
    cli --> common
    app --> common & desktop & render & runtime & telemetry & connect
    widgets --> sdk
```

實測依賴總數：`cargo tree -e normal -p deskkit-app` 展開 502 個節點（含轉置依賴）。
`deskkit-sdk` 只依賴 `deskkit-common` +（選填）`wit-bindgen`；`widgets/*` 只依賴 `deskkit-sdk`——兩條邊界都守住了。

### 1.2 關鍵檔案規模（實際 `wc -l`）

| 檔案 | 行數 | 頂層函式數 | 型別數 | 備註 |
| :--- | ---: | ---: | ---: | :--- |
| `crates/deskkit-app/src/main.rs` | 12170 | 181 | 24 | 單檔主迴圈 + CLI + 安裝 + 診斷（`FP-12`） |
| `crates/deskkit-render/src/manager_center.rs` | 15062 | 86 | 52 | 管理中心全部 UI 邏輯（`FP-12`） |
| `crates/deskkit-render/src/painter.rs` | 4937 | — | 11 | D2D/DCOMP 繪製（含 `#![allow(unsafe_code)]`） |
| `crates/deskkit-runtime/src/component_host.rs` | 2570 | 107（含巢狀） | 13 | WASM 沙盒執行期 |
| `crates/deskkit-render/src/animator.rs` | 1710 | — | — | 彈簧微動畫 |
| `crates/deskkit-desktop/src/window.rs` | 1309 | — | — | 視窗與點擊透傳 |
| 全workspace 測試 | — | — | — | 971 個 `#[test]` |

`deskkit-app/src/` 已有 34 個模組檔（`scenes.rs`、`smart_stack.rs`、`thumb_disk_cache.rs` 等），但核心仍留在 `main.rs`；`deskkit-render/src/` 有 `manager_center/` 子目錄但 15k 行主檔未拆。

### 1.3 執行緒模型（`docs/ARCHITECTURE.md` §2 與實碼核對）

- **單一 UI 執行緒**：`MsgWaitForMultipleObjects` 零忙等；所有小工具回呼（`on_telemetry`/`on_wakeup`/`on_action`/`on_render`）**同步**在 UI 執行緒執行（`FP-17` 現況確認：`call_budget.rs` 註解明言「所有回呼都在 UI 執行緒同步執行」）。
- **背景執行緒**：`TelemetryWorker`（PDH/GetIfTable2/DXGI/Core Audio/HID++）、Epoch Thread（100 ms）、安装/診斷等 HostTask（`spawn_stage_job`/`poll_stage_job`）。
- **小工具庫縮圖**（`FP-11C-1` 現況）：縮圖沙盒渲染仍在 UI 執行緒，冷快取單格 70–145 ms（`FUTURE_PLAN.md` §1.3）。

### 1.4 WIT 契約與沙盒

- `wit/widget.wit` 為唯一真相：`package deskkit:widget@0.3.0`；`deskkit-common` 以 `include_str!` 直接嵌入原始檔，`host_wit_version()` 由其解析（`lib.rs:120–137`）——**這個設計正確且應保持**。
- 相容性規則（`lib.rs:152–156`）：major 相同、minor 相同（0.x 階段）、且 `widget_wit <= host_wit`。舊套件缺 `wit_version` 欄位時視為 `LEGACY_WIT_VERSION = 0.2.0`，仍可相容載入——向後相容機制健全。
- 沙盒上限（`call_budget.rs`）：`MAX_RENDER_NODES = 512`、`MAX_RENDER_TEXT_BYTES = 64 KiB`、單一字串 4 KiB、折線 1024 點；Fuel + Epoch 雙重防護、8 MiB 記憶體、熔斷器（連續三次故障停用）。
- `wasm32-wasip2` 元件 + `wgt` AOT 預編譯 `.cwasm`；安裝時在本機重新預編譯（信任紀錄以 SHA-256 雜湊為鍵）。

---

## 2. 狀態管理盤點

| 狀態域 | 現況 | 問題 |
| :--- | :--- | :--- |
| 桌面佈局 | `PersistedLayout` + `scene_store`/`layout_store`，`.tmp` 校驗 + 原子替換 | 健全 |
| 小工具設定 | 每小工具 `%LOCALAPPDATA%\DeskKit\configs\<id>.toml`，DPAPI 路徑（`load/save_widget_config_dpapi`）；宿主批次寫檔（≥2 s 間隔） | `FP-01`：模態視窗開著時登出可能遺失約 3 秒設定 |
| 小工具內狀態 | 各 widget 自己的 struct 欄位；`ConfigMemory` 供鏡像設定鍵去重回復 | 無宿主側快取，正確 |
| 喚醒排程 | `wake_plan.rs` + `next_wakeup_due`；`host_request_wakeup` 最多延後 60 s | 事件驅動已做完（Wave 11H），但隱藏態仍有 11–13 次/秒內容切換（`FP-11H-1` 未達） |
| 信任紀錄 | `TrustedArtifacts`（SHA-256 鍵） | 未簽章（`FP-123`，擁有者決策） |

**結論**：狀態持久化沒有結構性問題；問題集中在「事件觸發頻率」（§3）與「單檔巨型狀態機」（§1.2）。

---

## 3. 效能瓶頸清單（有實測數據佐證）

來源：`docs/PERF_BASELINE.md`（2026-12-17 量測）與 `docs/FUTURE_PLAN.md`。

| # | 瓶頸 | 實測 | 目標/SLA | 根線索 |
| :- | :--- | :--- | :--- | :--- |
| B1 | 縮圖沙盒渲染卡 UI 執行緒（`FP-11C-1`，**最優先**） | 冷快取單格 70–145 ms；開啟增量 +27 MiB | 冷快取 UI 執行緒單格 < 8 ms | 縮圖走完整 `component_host` 呼叫 + 離屏繪製，未移執行緒 |
| B2 | 全部隱藏時內容切換（`FP-11H-1`） | 11–13 次/秒 | < 2 次/秒 | 待 ETW 定位（COM STA、PDH、排程器）；DoD 未達不得打勾 |
| B3 | 主迴圈與管理中心單檔（`FP-12`） | 12170 / 15062 行 | — | 阻擋任何大規模重構的測試性 |
| B4 | WASM 同步執行於 UI 執行緒（`FP-17`） | `frame_us.wasm_p95` 66 µs（p95 可接受）；但單次慢呼叫即卡桌面 | 全螢幕/鎖定 0% CPU | 背景化是 `FP-32` 前置 |
| B5 | 閒置 `draw_p95` | 1769 µs（改動前 1553，Wave 11H 後退化 14%） | 「不高於改動前」未達 | 三張卡片同一次喚醒；繪製路径需剖面 |
| B6 | 模態開著時設定遺失（`FP-01`） | ~3 s | 0 | 寫檔排程未覆蓋登出/模態路徑 |

**已通過的基線**（不需動）：idle 喚醒 61/min（SLA ≤65）、私有位元組 ~28 MiB（SLA <38）、冷啟動 ~149 ms（SLA <200）、隱藏態 1 喚醒/分、`frames_per_min` 55。

---

## 4. 死碼盤點（初版；完整版隨 Phase 2 清理提交）

> 盤點方法：`#[allow(dead_code)]` 標記掃描 + 零引用 pub 符號 + 未使用 workspace 依賴。本節只列「確認可移除候選」；最終清單在 Phase 2 的清理提交中逐條記錄移除理由。

初步確認：
- `deskkit-sdk` 的 `notify_stub` 模組：原生編譯樁，僅測試使用——保留（測試需要），但應標註。
- `component_host.rs` 的 `#[allow(missing_docs, clippy::all, clippy::pedantic)] mod wit_host`：bindgen 產物，屬必要豁免，非死碼。
- 其餘候選（各 crate 的零引用 pub 函式）由 `DeadCodeScout` 盤點中，Phase 2 提交時附完整清單。

---

## 5. SDK 介面規格盤點（Phase 1 鎖定項目）

### 5.1 任務要求的統一 SDK 能力對照

| 任務要求 | 現況 | 缺口 |
| :--- | :--- | :--- |
| 生命週期 | `Widget` trait：`on_init`/`on_config_changed`/`on_telemetry`/`on_performance`/`on_wakeup`/`on_action`(+payload)/`on_render`/`on_suspend`/`on_resume` | 無缺口 |
| 四種卡片尺寸 | `WidgetSize` 4 種 + `dip_dimensions()` 由網格常數推導 | 無缺口 |
| 持久化 | `host_kv_get/set`（64 KiB、批次寫檔、重開機保留）+ `ConfigMemory` | 無缺口 |
| 事件處理 | `on_wakeup`（含 `host_request_wakeup` 預約）、`on_action`、`on_telemetry`、通知（`host_notify`/schedule/cancel） | 無缺口 |
| 錯誤邊界 | 回呼回傳 `Result`/`bool`；熔斷器 + Fuel + Epoch；小工具側禁 `unwrap`（clippy deny） | 無缺口 |
| 基礎視覺容器 | `UiNode` 樹（vstack/hstack/grid/text/ring-gauge/arc-gauge/progress-bar/range-bar/divider/sparkline/button/image）+ 語意色 | **無「卡片容器」抽象**——見 5.3 |

### 5.2 文件漂移（需修正，Phase 1 鎖定期間一併處理）

| 位置 | 現在寫 | 事實 |
| :--- | :--- | :--- |
| `docs/SDK_GUIDE.md:6` | 介面版本 `deskkit:widget@0.2.0` | WIT 實為 `0.3.0`（`host_wit_version()` 測試斷言） |
| `docs/SDK_GUIDE.md:419` | `wit_version` 省略時視為 0.2.0 | 代碼確實以 `LEGACY_WIT_VERSION=0.2.0` 為預設（`lib.rs:125`）——**敘述正確但易誤讀**，應註明「相容性規則見 §…；宿主現行版本為 0.3.0」 |
| `docs/WIDGET_DEVELOPMENT.md:11` | 介面版本 `0.2.0`（2026-12-11） | 同上，應改 0.3.0 並註明向後相容 |
| `docs/ROADMAP_AND_PROGRESS.md:22` | 「工作區 0.6.0」 | 工作區 `Cargo.toml` 為 `0.7.0` |

### 5.3 SDK 補強提案（Phase 2 實作範圍）

1. **`UiNode::card` 容器節點之設計決策**：目前卡片視覺（圓角 24 DIP、玻璃底、邊光）由宿主 `painter.rs` 統一繪製，小工具回傳的根節點直接畫在卡片上。這已經是「基礎視覺容器」的正確實作——**不需要新增節點種類**；需要的是把 `docs/DESIGN_SYSTEM.md` 的 Design Tokens（語意色、邊距、字級、彈簧參數）寫進 SDK 文件，讓小工具不再假設背景深淺（`WIDGET_DEVELOPMENT.md` §6.9 規則的機械化檢查：掃描小工具原始碼中的硬編碼色）。
2. **文件修正**：上表 4 處漂移。
3. **不做**：不改 WIT 介面（0.3.0 已凍結、1.0 前可用；`NW-B4` 的 Slider/Toggle 等原語留待 Wave 13）。

---

## 6. 文件漂移彙總（除 §5.2 外）

- `docs/ARCHITECTURE.md` 與代碼一致（執行緒模型、自癒矩經核對無誤）。
- `component_host.rs` 檔頭註解仍寫「`wit/widget.wit` v0.2」，實際 bindgen 世界以 0.3.0 的 WIT 編譯——註解過時（應改）。
- `docs/PERF_BASELINE.md` 的 `FP-11H-1`、`FP-11C-1` 維持 `[ ]`（未達）——正確，不動。

---

## 7. 重構路線圖（按投報比排序）

### Wave A（本任務 Phase 2 執行，低风险）
1. 文件漂移修正（§5.2、§6）：`SDK_GUIDE.md`、`WIDGET_DEVELOPMENT.md`、`ROADMAP_AND_PROGRESS.md`、`component_host.rs` 檔頭。
2. 死碼清理（§4 完整清單 + 移除理由）。
3. `docs/DESIGN_SYSTEM.md` 落地 + SDK 文件引用（UI/UX 組交付）。

### Wave B（`FP-11C-1`，最優先效能項，L）
- 縮圖沙盒渲染與離屏繪製移到專用執行緒池；UI 執行緒只收最終點陣圖。
- 驗收：冷快取單格 UI 阻塞 < 8 ms；`FP-11C-1` 才可打勾。
- 受影響：`crates/deskkit-app/src/thumbnails.rs`、`thumb_disk_cache.rs`、`thumb_bench.rs`、`crates/deskkit-runtime/src/component_host.rs`（縮圖呼叫路径）。

### Wave C（`FP-12` 主迴圈重構，L，Wave 13B 已排）
- `main.rs` 181 個頂層函式拆為 `host_state`、`event_handlers`、`install_jobs`、`diagnostics` 等模組；狀態收進 `HostState`。
- `manager_center.rs` 15k 行依「設定頁／套件管理／診斷／捷徑」四區拆分。
- 驗收：單檔 < 3000 行；事件處理函式可單元測試。

### Wave D（`FP-17` WASM 背景化，L，`FP-32` 前置）
- 將 `on_render` 等回呼移到工作執行緒 + 結果回投 UI 執行緒；需解決 `Store` 非 Send 的限制（每 worker 一個 Store 或序列化呼叫佇列）。
- 受影響：`component_host.rs`、`main.rs` 主迴圈、`call_budget.rs`。

### 不提議改動的
- WIT 契約結構（0.3.0 凍結前穩定）、熔斷器設計、`.cwasm` 信任模型、自模糊桌布快取（`ENGINEERING_STANDARDS.md` §4.1 已決策）、`deskkit-common` 的 WIT 嵌入手法。

---

## 8. 受影響檔案清單（本任務實際動到的範圍）

| 檔案 | 動作 | 所屬 Wave |
| :--- | :--- | :--- |
| `docs/ARCHITECTURE_AUDIT.md` | 新增（本檔） | A |
| `docs/DESIGN_SYSTEM.md` | 新增（UI/UX 組） | A |
| `docs/SDK_GUIDE.md` | 版本號修正 + Design Tokens 章節引用 | A |
| `docs/WIDGET_DEVELOPMENT.md` | 版本號修正 | A |
| `docs/ROADMAP_AND_PROGRESS.md` | 工作區版本 0.6.0 → 0.7.0 | A |
| `crates/deskkit-runtime/src/component_host.rs` | 檔頭註解 v0.2 → v0.3 | A |
| 死碼清單所及各 crate 原始碼 | 移除 + 理由記錄 | A |
| `widgets/*`（五狀態補強） | 依 `WidgetStateScout` 報告逐項修 | Phase 3 |

Wave B–D 的完整影響清單在各自提交時記錄，不在本輪執行範圍。

---

## 9. 驗證基線

所有改動以 `scripts/check-all.ps1` 為綠燈關卡：
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. `cargo check -p deskkit-common -p deskkit-sdk -p widget-* --target wasm32-unknown-unknown`（小工具全清單見 `check-all.ps1` 步驟 4）

本輪（Phase 1–2）不改行為，只改文件與死碼，關卡 1–4 全數通過即可；行為改動（Wave B–D）另附 `perf-baseline.ps1` 前後數據。

---

## 10. 死碼清理記錄（Wave 12）

清理原則：整模組零引用 → 刪除；僅內部使用 → 降級 `pub(crate)`／私有；pub 簽名回傳型別（隱式使用）→ 保留 pub 並記錄；僅測試使用 → 降級＋`#[allow(dead_code)]`。`widgets/`、WIT、SDK 公開面不動。

### 10.1 刪除（零引用）

| 標的 | 位置 | 處理 |
|---|---|---|
| `manager_dialog` 整模組 | `deskkit-desktop/src/manager_dialog.rs` | 刪除；`MANAGER_WINDOW_CLASS`／`MANAGER_DIALOG_CLASS_NAME` 兩常數移入 `occlusion.rs`（僅此二檔引用） |
| `WidgetCircuitBreaker::new` | `deskkit-runtime/src/lib.rs` | 刪除（構造僅測試路徑使用，測試改用其他構造路徑） |
| `highlight_tint` | `deskkit-render/src/theme.rs` | 刪除（零引用） |

### 10.2 降級（僅內部使用）

| Crate | 降級符號（摘要） |
|---|---|
| `deskkit-common` | `fs_lock` 模組 → `pub(crate)`；`MAX_CATEGORY_NAME_CHARS`、`CATEGORY_*`、`BUILTIN_CATEGORIES`、`validate_category_name`、`infer_builtin_category`；font／tone／host_actions 內部符號；`is_wit_version_compatible`、`KNOWN_TELEMETRY_CHANNELS` 私有化 |
| `deskkit-desktop` | `LAYOUT_SCHEMA_VERSION`；actions／desktop_icons／grid／health_monitor／launcher_shell／layout_store／occlusion／runtime_loop／single_instance／system_toast／toast_window／tray／window 的大量 re-export 修剪；test-only 項（`detect_flavor_from_build`、`resolve_drag_position`、`build_monitor_fingerprint`、`MANAGER_WINDOW_CLASS`）加 `#[allow(dead_code)]` |
| `deskkit-render` | layout／manager_center／stack_dots／toast／theme 降級；`platter`（stack_dots）僅測試使用 → `pub(crate)`＋`#[allow(dead_code)]` |
| `deskkit-runtime` | call_budget／component_host／isolation／link_policy 降級；`HttpTrafficQuota::new` 僅測試 → `#[allow(dead_code)]` |
| `deskkit-telemetry` | `sample_current_media`、`LOW_BATTERY_THRESHOLD_PCT`、`is_low_battery` 降級＋re-export 修剪 |
| `deskkit-connect` | `ai_login`／`secret_store`／`stocks` → `pub(crate)`（內部 dispatch／oauth 使用） |

### 10.3 保留 pub（隱式使用，跨 crate 回溯發現）

| 符號 | 外部使用端 |
|---|---|
| `find_builtin_category`、`BuiltinCategory` | `deskkit-desktop` `layout_bundle.rs:21/806` |
| `parse_font_names`、`FontNames` | `deskkit-render` `typography.rs:16` |
| `LayoutIssue` | `deskkit-app` `main.rs:8961`（`audit_layout` 回傳型別） |
| `toast::with_system_accent` | `deskkit-render` 整合測試 `toast_accent.rs` |
| `PersistedLayout::widget_prefs`（欄位）＋`WidgetPreferences`（型別） | `deskkit-app` 以結構體更新語法 `..PersistedLayout::default()` 初始化（E0451：欄位與型別均需 `pub`） |

### 10.4 驗證

逐 crate `check`／`clippy --all-targets -D warnings`／`test`／`fmt`；最終以 §9 全 workspace 關卡收斂。