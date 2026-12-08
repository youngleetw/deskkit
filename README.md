# DeskKit（工作代號）

> macOS 風格、極致效能的 Windows 原生桌面小工具引擎與開放式原生 SDK。

## 核心架構（路線 A）
- **核心引擎**：Rust（零 GC、單程序低記憶體）+ `windows-rs`
- **統一原生 GPU 渲染**：Taffy（Flexbox/Grid 排版）+ Direct2D + DirectWrite + DirectComposition（支援 Windows 11 Acrylic 毛玻璃與按需重繪）
- **雙軌原生 SDK**：WASM Component Model（`wit/widget.wit` 安全沙盒、跨語言開發）+ 官方可信 Native C-ABI 通道
- **桌面防干擾**：獨立小工具視窗、Z-Order 鎖底、`Win+D` 免疫、Win11 24H2+ 適配、`IFolderView` 合法圖標避讓

## 專案目錄結構
- `crates/deskkit-common`：共用模型、宣告式 UI 樹、Manifest Schema
- `crates/deskkit-desktop`：Win32 桌面宿主層、多螢幕拓撲與 DPI v2
- `crates/deskkit-render`：Direct2D / DirectWrite / DirectComposition 統一渲染管線
- `crates/deskkit-telemetry`：集中式按需採集系統遙測核心
- `crates/deskkit-runtime`：WASM 沙盒執行期與權限控管
- `crates/deskkit-sdk`：官方 Rust 小工具開發 SDK
- `crates/deskkit-cli`：`wgt` 小工具開發與打包 CLI 工具
- `crates/deskkit-app`：主執行檔入口
- `widgets/`：官方內建小工具（系統使用量、網路狀態等）
- `wit/widget.wit`：WASM Component Model 原生 SDK 介面定義
- `docs/`：技術守則、通用開發準則、進度表與確認表

## 快速開始（開發環境設定）
1. 檢查並安裝 Rust 與 MSVC C++ Build Tools：
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\scripts\setup-env.ps1
   ```
2. 執行全套格式、Lint、測試與 WASM 相容性檢查：
   ```powershell
   powershell -ExecutionPolicy Bypass -File .\scripts\check-all.ps1
   ```

## 核心文件導覽
- [開發技術守則](./docs/ENGINEERING_STANDARDS.md)
- [通用開發準則](./docs/GENERAL_GUIDELINES.md)
- [開發進度與里程碑](./docs/ROADMAP_AND_PROGRESS.md)
- [開發內容確認表](./docs/SCOPE_CHECKLIST.md)
- [基礎小工具確認表](./docs/BASE_WIDGETS_CHECKLIST.md)
