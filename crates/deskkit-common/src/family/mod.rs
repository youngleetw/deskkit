//! 小工具「家族 → 款式 → 實例」核心資料契約（管理中心資訊架構重構 Phase 1）。
//!
//! - [`registry`]：10 個官方套件（家族）× 22 個內建模式（款式）的靜態註冊表、查詢與搜尋。
//! - [`migration`]：舊 22 套件 → 新 10 套件的對照表與冪等、無損的實例遷移。
//! - [`instance`]：契約的 [`instance::WidgetInstance`] 視圖模型（由呼叫端從版面與設定檔組裝）。
//!
//! 設計原則：`layout.json`（schema v3）的**格式**不變，遷移只改寫實例鍵並在實例設定寫入 `mode`；
//! 遷移是純函數且冪等，由宿主決定執行時機與落盤順序（詳見 [`migration`] 模組說明）。

#![forbid(unsafe_code)]

/// 官方套件與模式的靜態註冊表（10 套件 × 22 模式）與搜尋。
pub mod registry;

/// 舊套件 ID 對照表與實例遷移（版面與設定一起換鍵）。
pub mod migration;

/// 契約的 [`WidgetInstance`](instance::WidgetInstance) 視圖模型與依家族排序。
pub mod instance;
