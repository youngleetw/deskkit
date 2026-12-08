# DeskKit AI 與協作開發入口守則（AGENTS.md）

本專案採用 **路線 A：Rust 原生核心 + Direct2D/DirectComposition (`IDCompositionSurface`) + WASM Component Model AOT (`.cwasm`) 雙軌 SDK**，目標系統為 **Windows 11 22H2+**（已放棄 Windows 10）。

在修改任何程式碼或新增功能前，必須先閱讀並嚴格遵循以下專案規範文件：
1. 技術紅線與架構守則：[docs/ENGINEERING_STANDARDS.md](./docs/ENGINEERING_STANDARDS.md)
2. 通用開發與流程準則：[docs/GENERAL_GUIDELINES.md](./docs/GENERAL_GUIDELINES.md)
3. 開發進度與里程碑：[docs/ROADMAP_AND_PROGRESS.md](./docs/ROADMAP_AND_PROGRESS.md)
4. 開發內容確認表：[docs/SCOPE_CHECKLIST.md](./docs/SCOPE_CHECKLIST.md)
5. 基礎小工具確認表：[docs/BASE_WIDGETS_CHECKLIST.md](./docs/BASE_WIDGETS_CHECKLIST.md)

## 核心不可妥協底線（Non-Negotiables）
- **絕不影響桌面圖標**：獨立小工具視窗 + 圓角外透明區 `WM_NCHITTEST` 回傳 `HTTRANSPARENT`；嚴禁全螢幕透明覆蓋層；嚴禁對 `explorer.exe` 使用記憶體注入。
- **常駐小工具極致效能**：**常駐桌面小工具渲染**嚴禁 WebView2 / Electron，採 `IDCompositionSurface` + 自模糊桌布快取 + 合併計時器；設定面板/小工具庫/便條輸入框等非常駐 UI 允許採標準控制項（用完即關）。
- **真正的原生 SDK 同源（Dogfooding）**：`wit/widget.wit` 為唯一真相來源，官方小工具預設一律編譯為 WASM Component（`.cwasm` AOT）並經 `deskkit-runtime` 權限遮罩與沙盒載入（原生直連僅供 `--trusted-native` 除錯）。
- **誠實進度與嚴格安全**：DoD 未實測前絕不打勾；非底層 FFI 模組一律 `#![forbid(unsafe_code)]`，每個 `unsafe` 必須附 `// SAFETY:`；正式程式碼禁止 `.unwrap()` / `panic!()`。
