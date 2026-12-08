# DeskKit AI 與協作開發入口守則（AGENTS.md）

本專案採用 **路線 A：Rust 原生核心 + Direct2D/DirectComposition + WASM Component Model / Native C-ABI 雙軌 SDK**。

在修改任何程式碼或新增功能前，必須先閱讀並嚴格遵循以下專案規範文件：
1. 技術紅線與架構守則：[docs/ENGINEERING_STANDARDS.md](./docs/ENGINEERING_STANDARDS.md)
2. 通用開發與流程準則：[docs/GENERAL_GUIDELINES.md](./docs/GENERAL_GUIDELINES.md)
3. 開發進度與里程碑：[docs/ROADMAP_AND_PROGRESS.md](./docs/ROADMAP_AND_PROGRESS.md)
4. 開發內容確認表：[docs/SCOPE_CHECKLIST.md](./docs/SCOPE_CHECKLIST.md)
5. 基礎小工具確認表：[docs/BASE_WIDGETS_CHECKLIST.md](./docs/BASE_WIDGETS_CHECKLIST.md)

## 核心不可妥協底線（Non-Negotiables）
- **絕不影響桌面圖標**：嚴禁使用全螢幕透明覆蓋視窗攔截桌面空白點擊；嚴禁對 `explorer.exe` 使用記憶體注入讀取圖標。
- **極致效能優先**：禁止引入 WebView2 / Electron 作為小工具主渲染引擎；禁止常駐空轉重繪迴圈。
- **原生 SDK 同源（Dogfooding）**：所有內建小工具一律透過 `deskkit-sdk` 與 `wit/widget.wit` 實作。
- **安全與零 Panic**：非底層 FFI crate 一律 `#![forbid(unsafe_code)]`；正式程式碼禁止 `.unwrap()` / `panic!()`。
