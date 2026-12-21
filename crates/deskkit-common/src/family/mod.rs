//! 小工具「家族 → 款式 → 實例」核心資料契約（管理中心資訊架構重構 Phase 1）。
//!
//! - [`registry`]：10 個官方家族 × 22 個內建款式的靜態註冊表、查詢與搜尋。
//! - [`migration`]：舊套件 ID →（家族、款式）的無痛向後相容對照表與冪等遷移。
//! - [`instance`]：契約的 [`instance::WidgetInstance`] 視圖模型（由呼叫端從版面與設定檔組裝）。
//!
//! 設計原則：`layout.json`（schema v3）格式**不變**——家族與款式是「載入時推導」的純函數結果，
//! 因此遷移天然冪等、零遺失風險，舊版 DeskKit 讀新檔亦不受影響（詳見 [`migration`] 模組說明）。

#![forbid(unsafe_code)]

/// 家族與款式靜態註冊表（10 官方家族 × 22 內建款式）與搜尋。
pub mod registry;

/// 舊套件 ID 對照表與冪等遷移報告。
pub mod migration;

/// 契約的 [`WidgetInstance`](instance::WidgetInstance) 視圖模型與依家族排序。
pub mod instance;
