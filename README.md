# DeskKit（工作代號）

> macOS 風格、極致效能的 Windows 11 原生桌面小工具引擎與開放式原生 SDK。

## 核心架構（路線 A — v2.0 審核定案版）
- **目標平台**：Windows 11 22H2+（主力驗證 24H2+ / 26300+，已放棄 EOS 之 Windows 10）
- **核心引擎**：Rust（零 GC、單程序低記憶體）+ `windows-rs` + 獨立遙測執行緒與單一合併計時器
- **統一原生 GPU 渲染**：Taffy（搭配 DirectWrite 真實文字量測）+ Direct2D + `IDCompositionDevice3` / `IDCompositionSurface`（單次全域 `Commit()`、零 VSync 阻塞）+ 自模糊桌布快取（DWM Backdrop 對照驗證）
- **雙軌原生 SDK**：WASM Component Model（`wit/widget.wit` 扁平 UI 樹、`wasm32-wasip2`、`.cwasm` AOT 預編譯無常駐 JIT、Fuel + Epoch 雙防護）+ 可信原生除錯通道
- **桌面防干擾與無障礙**：獨立小工具視窗、圓角外 `WM_NCHITTEST` 點擊透傳、Z-Order 鎖底、`Win+D` 免疫、`IFolderView` 合法圖標避讓、UI Automation 螢幕閱讀器支援

## 專案目錄結構
- `crates/deskkit-common`：共用模型、單一網格 DIP 常數、共用 `RingBuffer`、強型別 Manifest 與頻道註冊表
- `crates/deskkit-desktop`：Win32 桌面宿主層、單螢幕全螢幕休眠、多螢幕拓撲與 DPI v2
- `crates/deskkit-render`：Direct2D / DirectWrite / `IDCompositionSurface` 統一渲染與自模糊桌布管線
- `crates/deskkit-telemetry`：集中式按需採集系統遙測核心（獨立執行緒 + 合併計時器 + 權限遮罩）
- `crates/deskkit-runtime`：WASM Component 沙盒執行期（AOT `.cwasm`、Fuel/Epoch、半開熔斷器）
- `crates/deskkit-sdk`：官方 Rust 小工具開發 SDK（含 `export_widget!` 巨集）
- `crates/deskkit-cli`：`wgt` 小工具開發、多尺寸預覽與 AOT 打包 CLI 工具
- `crates/deskkit-app`：主執行檔入口
- `widgets/`：官方內建小工具（預設經 WASM Component 載入）
- `wit/widget.wit`：WASM Component Model 原生 SDK 介面唯一真相來源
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
