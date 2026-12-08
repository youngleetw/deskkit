# DeskKit 通用開發準則（General Development Guidelines）

> 本準則定義團隊（含人類開發者與 AI 協作代理）在專案日常開發、版控、測試、文件與發布中的標準作業流程。

---

## 1. 程式碼倉庫與模組邊界規範

- 嚴格遵守單向依賴分層，禁止循環相依：
  - `deskkit-common`：零底層系統依賴，純資料結構與契約（同時支援 Windows 與 `wasm32` 編譯）。
  - `deskkit-sdk`：僅依賴 `deskkit-common`，供所有官方與第三方小工具使用。
  - `deskkit-desktop` / `deskkit-render` / `deskkit-telemetry` / `deskkit-runtime`：各自封裝單一領域，僅依賴 `deskkit-common` 與系統庫。
  - `deskkit-app`：組裝層（Composition Root），負責串接所有模組、系統匣與主事件迴圈。
  - `widgets/*`：僅能依賴 `deskkit-sdk`，嚴禁直接依賴宿主內部 crate。

---

## 2. Git 分支模型與提交規範

### 分支策略
- `main`：隨時保持可建置、測試全綠的穩定主線。
- `feat/<scope>-<topic>`：新功能開發（例：`feat/desktop-win11-24h2-host`）。
- `fix/<scope>-<topic>`：缺陷修復（例：`fix/render-dpi-blur-edge`）。
- `perf/<scope>-<topic>`：效能最佳化（須附前後基準數據）。
- `docs/<topic>`：文件、架構與確認表更新。

### Conventional Commits 格式
所有 Commit Message 遵循 `<type>(<scope>): <subject>`：
- `feat` / `fix` / `perf` / `refactor` / `test` / `docs` / `build` / `ci` / `chore`
- 常用 Scope：`desktop`、`render`、`telemetry`、`runtime`、`sdk`、`cli`、`app`、`widget-usage`、`widget-net`、`docs`

---

## 3. 開發前、中、後標準檢核（Workflow）

1. **開發前（Design & Scope Check）**：
   - 核對 [ROADMAP_AND_PROGRESS.md](./ROADMAP_AND_PROGRESS.md) 與 [SCOPE_CHECKLIST.md](./SCOPE_CHECKLIST.md)，確認任務屬於已核准範圍。
   - 若涉及 Win32/DWM 行為、SDK 介面（`wit/widget.wit`）或權限模型變更，必須先更新規格文件再動工。
2. **開發中（Clean Code & Guardrails）**：
   - 所有新增公開型別與函式必須附帶 Rustdoc（`///`）註解。
   - 每個任務只解決單一明確目標，避免將重構與新功能混在同一個巨大 PR 中。
3. **提交前必跑驗證（Pre-Commit / Pre-PR Gate）**：
   - 執行 `.\scripts\check-all.ps1`，確保以下四關全數通過：
     1. `cargo fmt --all -- --check`（格式 100% 一致）
     2. `cargo clippy --workspace --all-targets -- -D warnings`（零警告）
     3. `cargo test --workspace`（單元與整合測試全綠）
     4. SDK 與小工具 `wasm32-unknown-unknown` 目標編譯檢查通過

---

## 4. 測試金字塔與相容性矩陣

| 層級 | 範圍 | 頻率 |
| :--- | :--- | :--- |
| **單元測試（Unit）** | `RingBuffer`、網格磁吸與防重疊算法、Build 版本分流、Manifest 校驗、UI Diff | 每次提交自動執行 |
| **整合測試（Integration）** | 遙測訂閱參考計數、WASM 沙盒權限攔截與 Fuel 熔斷、設定檔原子寫入/損毀回復 | 每次 PR 自動執行 |
| **桌面相容性手動/半自動矩陣** | Win10 22H2 / Win11 23H2 / Win11 24H2+：`Win+D`、框選圖標、多螢幕拔插、100%+150% DPI、`explorer.exe` 重啟 | 每個 Milestone 必測 |
| **效能與耐久壓測（Soak Test）** | 10 個小工具連續運行 24h / 7d 檢查記憶體增長曲線、Handle 洩漏與全螢幕遊戲 FPS 影響 | 每次 Release Candidate 必測 |

---

## 5. 文件同步原則（Docs-as-Code）

- 程式碼與文件同倉管理；每完成一個里程碑子任務，必須在同一次提交或同日內更新 `docs/ROADMAP_AND_PROGRESS.md` 的完成勾選與實測紀錄。
- 禁止出現「程式已改但文件還停留在舊規格」的技術債。

---

## 6. 版本號與發布守則

- 採用 **Semantic Versioning 2.0 (`MAJOR.MINOR.PATCH`)**：
  - `0.x.y`：Phase 0 ~ Beta 階段。
  - `1.0.0` 起：鎖定 `wit/widget.wit` 穩定 ABI，對外正式發布與數位簽章。
- 正式發布產物必須具備：
  - 數位簽章（Azure Trusted Signing）
  - 變更日誌（`CHANGELOG.md`）
  - 對應 Git Tag 與 SHA-256 校驗碼
