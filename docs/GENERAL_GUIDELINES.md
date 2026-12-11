# DeskKit 通用開發準則（General Development Guidelines — v2.0）

> 本準則定義團隊（含人類開發者與 AI 協作代理）在專案日常開發、版控、CI 驗證、依賴維護與發布中的標準作業流程。

---

## 1. 程式碼倉庫與模組邊界規範

- 嚴格遵守單向依賴分層，禁止循環相依：
  - `deskkit-common`：純資料結構、單一網格 DIP 常數、共用 `RingBuffer`、強型別 Manifest 與頻道註冊表（無 Win32 依賴，支援 `wasm32-wasip2`）。
  - `deskkit-sdk`：基於 `wit/widget.wit` 提供 `Widget` trait 與 `export_widget!` 巨集（WASM Component 為主、原生 Adapter 供測試/除錯）。
  - `deskkit-desktop` / `deskkit-render` / `deskkit-telemetry` / `deskkit-runtime`：各自封裝單一領域，僅依賴 `deskkit-common` 與系統庫。
  - `deskkit-app`：組裝層（Composition Root），預設透過 `deskkit-runtime` 載入編譯好的 `.wasm` / `.cwasm` 官方與第三方小工具（`--trusted-native` 僅供開發除錯）。
  - `widgets/*`：僅能依賴 `deskkit-sdk`，嚴禁直接依賴宿主內部 crate。

---

## 2. Git 分支模型與提交規範

- **分支**：`main`（隨時可建置且 CI 全綠）、`feat/<scope>-<topic>`、`fix/<scope>-<topic>`、`perf/<scope>-<topic>`（須附前後數據）、`docs/<topic>`。
- **Conventional Commits**：`<type>(<scope>): <subject>`（常用 Scope：`desktop`、`render`、`telemetry`、`runtime`、`sdk`、`wit`、`cli`、`app`、`widget-usage`、`widget-net`、`ci`、`docs`）。

---

## 3. 提交前與 GitHub Actions CI 驗證關卡

所有提交與 PR 必須通過本地 `powershell -ExecutionPolicy Bypass -File .\scripts\check-all.ps1` 與 GitHub Actions（`windows-latest`）以下關卡：

1. **格式檢查**：`cargo fmt --all -- --check`
2. **嚴格靜態分析**：`cargo clippy --workspace --all-targets -- -D warnings`
3. **單元與整合測試**：`cargo test --workspace`（含 WARP 離屏渲染測試、`.cwasm` 信任驗證與熔斷器測試，以及已建置官方小工具時的 `.wasm` 端對端元件測試；元件宿主的 Fuel／Epoch／記憶體上限目前沒有專屬的自動化測試，見 `ROADMAP_AND_PROGRESS.md` 的 `R-16`）
4. **WASM Component 驗證**：`check-all.ps1` 以 `wasm32-unknown-unknown` 檢查 SDK 與全部官方小工具可編譯；CI 另執行 `build-widgets-aot.ps1`，對每個官方小工具執行 `wgt verify`（Manifest 與 WIT 相容性），再建置 `wasm32-wasip2` 元件並由 `wgt` 以 wasmtime 載入、AOT 預編譯成 `.cwasm`（載入時即做完整的元件結構驗證，不合法的元件會讓建置失敗）。CI **目前沒有**另外執行 `wasm-tools validate`。
5. **冒煙測試**：CI 以正式版組態（`--no-default-features`，無 JIT）建置 `deskkit-app` 並執行 `--dry-run --packages-dir target\packages`，載入並驗證全部官方套件
6. **供應鏈與依賴衛生**：CI 在 Ubuntu 上執行 `cargo-deny`（授權與安全漏洞檢查），並以 Dependabot 每週跟進 Cargo 依賴（`wasmtime`、`windows`、`taffy` 等）與 GitHub Actions 新版。CI **目前沒有**執行 `cargo-machete`；未使用依賴請在審查時以 `cargo machete`（本機選用工具）自行確認。

---

## 4. 測試金字塔與相容性矩陣

| 層級 | 範圍 | 頻率 |
| :--- | :--- | :--- |
| **單元測試（Unit）** | 網格計算、Manifest 強型別與頻道註冊表、UI 扁平樹 Diff、Taffy 文字量測、LUID 網速差值、熔斷器半開恢復 | 每次提交 |
| **離屏渲染與快照測試（WARP）** | 以 D3D11 WARP 軟體裝置離屏繪製 `UiNode` → PNG Golden Image 比對（確保無真實螢幕的 CI 也能測 GPU 管線） | 每次 PR |
| **WASM Component 端對端測試** | 編譯官方小工具為 `wasm32-wasip2` / `.cwasm`，在宿主驗證 `init → telemetry(權限遮罩) → render → action` | 每次 PR |
| **實機桌面相容性矩陣** | Win11 22H2 / 23H2 / 24H2+ (26300+)：`Win+D`、圓角透明點擊透傳、框選圖標、自模糊桌布、100%+150% DPI、`explorer.exe` 重啟、單螢幕全螢幕遊戲 | 每個 Milestone |
| **7×24 耐久與基準壓測** | 10 個指定組合小工具（WASM AOT 模式）連續運行 24h/7d，監控 Private Bytes、Working Set、Handle/GDI/USER 物件曲線與全螢幕遊戲 FPS | 每個 RC |

---

## 5. 文件誠實度與同步原則（Docs-as-Code）

- **DoD 未完全達成絕不打勾**：任何里程碑項目若僅完成骨架或未跑完驗收條件（例如未實機驗證、未走過真實 WASM 閉環），一律維持 `[ ]` 並如實標註目前子階段。
- 程式碼與文件同倉同步更新；重大架構決策須先更新 `docs/ENGINEERING_STANDARDS.md` 與 `docs/SCOPE_CHECKLIST.md` 再動工。

---

## 6. 版本號與發布守則

- 遵循 **SemVer 2.0**：`0.x.y` 為 PoC ~ Beta；`1.0.0` 起凍結 `wit/widget.wit` 穩定 ABI。
- Phase 1 即建立 MSIX / Sparse Package Identity；正式發布須附 Azure Trusted Signing 數位簽章、`CHANGELOG.md` 與 SHA-256 校驗碼。
