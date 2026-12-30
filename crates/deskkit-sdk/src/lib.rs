//! DeskKit 官方原生小工具開發 SDK（Rust）。
//!
//! 開發者實作 [`Widget`] trait，透過宣告式 [`UiNode`] / [`FlatUiNode`] 構建介面，
//! 並透過 [`export_widget!`] 巨集一鍵編譯為 `wasm32-wasip2` WASM Component（支援 AOT `.cwasm`）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod config_memory;
mod data_wait;
mod empty_state;
#[cfg(not(feature = "wasm-component"))]
pub mod notify_stub;
pub mod refresh;
pub mod time;
#[cfg(feature = "wasm-component")]
#[doc(hidden)]
pub mod wit_guest;

pub use config_memory::ConfigMemory;
pub use data_wait::{DataWait, NO_DATA_TEXT, UPDATING_TEXT};
/// 開啟輸入框的 `deskkit-action://card/prompt` URI（需要 `card.prompt` 權限）。
pub use deskkit_common::host_actions::card_prompt_uri;
pub use deskkit_common::notify_policy::{
    ClickAction, MAX_PENDING_PER_INSTANCE, NOTIFY_EVENTS_CONFIG_KEY, Notification, NotifyError,
    NotifyEvent, NotifyOutcome, SHARED_ID_PREFIX, Urgency, parse_events as parse_notify_events,
};
pub use deskkit_common::{
    AlignMode, AudioSnapshot, BatterySnapshot, CARD_CORNER_RADIUS_DIP, ColorRgba, CpuSnapshot,
    DiskSnapshot, DiskVolumeSnapshot, FlatNodeKind, FlatUiNode, GRID_CELL_DIP, GRID_GAP_DIP,
    GRID_MARGIN_DIP, GpuSnapshot, Hue, JustifyMode, MaskedTelemetryBatch, MediaSnapshot,
    MemorySnapshot, NO_SAMPLE, NetworkSnapshot, NodeWidth, RingBuffer, SemanticColor, StyleProps,
    SystemSnapshot, ThemeMode, UiNode, WidgetManifest, WidgetSize, WirelessDeviceBattery,
    WirelessDeviceKind,
};
pub use deskkit_common::{
    BatteryPart, BatteryPartKind, BatteryPrecision, UNKNOWN_PCT, WirelessBatteryDetails, known_pct,
};
/// 字級下限、卡片內距與間距常數（單位 DIP）。
pub use deskkit_common::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_COMPACT_DIP,
    CARD_PADDING_DIP, CARD_PADDING_RELAXED_DIP, CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SPACING_UNIT_DIP,
};
pub use deskkit_common::{
    CpuCoreSample, CpuCoresSnapshot, DiskIoDevice, DiskIoSnapshot, GpuDetailSnapshot,
    GpuEngineUsage, MemoryDetailSnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot,
    ThermalZone,
};
pub use deskkit_common::{
    ai_providers, cities, host_options, launcher, media_timeline, poster_tile, sky, tile_icon,
    time_text, todo_wire,
};
pub use empty_state::empty_state;
pub use refresh::Refresh;

/// 呼叫宿主開啟外部 `https://` 連結，或請宿主執行 `deskkit-action://<動作>` 宿主動作。
///
/// - 外部連結需於 `manifest.toml` 宣告 `open_uri = true`；
/// - 每一類宿主動作需於 `[permissions] host_actions = [...]` 宣告對應權限（例如 `"media.control"`），
///   `open_uri` 不再隱含任何宿主動作。可用的權限名稱見 `deskkit_common::host_actions::KNOWN_HOST_ACTION_PERMISSIONS`。
///
/// # Errors
/// 未獲授權或宿主拒絕時回傳錯誤訊息。
pub fn host_open_uri(uri: &str) -> Result<(), String> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::host_api::open_uri(uri)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        notify_stub::record_open_uri(uri);
        Ok(())
    }
}

/// 預約下一次 `on_wakeup` 的時間點（UNIX ms）。
///
/// 喚醒型小工具預設每秒被喚醒一次。畫面每分鐘甚至每天才變一次的小工具，
/// 應在 `on_wakeup` 結尾預約下一個真正需要更新的時刻，宿主在那之前不會再跨越沙盒邊界。
/// 預約只對下一次喚醒有效；宿主最多延後 60 秒，設定或時區變更時會立即喚醒。
///
/// # Errors
/// 宿主拒絕時回傳錯誤訊息。
pub fn host_request_wakeup(at_ms: u64) -> Result<(), String> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::host_api::request_wakeup(at_ms)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        let _ = at_ms;
        Ok(())
    }
}

/// 立即送出一則通知（需於 `manifest.toml` 宣告 `[permissions] notifications = true`，WIT 0.2.1）。
///
/// 宿主一律以「DeskKit · 小工具名稱」署名，並套用頻率上限（每個小工具連發 3 則、每 5 分鐘回補 1 則、
/// 每天 96 則）。使用者關閉通知時仍回傳 `Ok`。計時類小工具請改用 [`host_schedule_notification`]：
/// 排程由宿主保存，小工具被收進堆疊或卸載時照樣準時提醒。
///
/// # Errors
/// 未宣告權限、內容無效或超出頻率上限時回傳 [`NotifyError`]。
pub fn host_notify(n: &Notification) -> Result<(), NotifyError> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::notifications::notify(&wit_guest::to_wit_notification(n))
            .map_err(wit_guest::from_wit_notify_error)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        notify_stub::record_notify(n)
    }
}

/// 預約在 `at_ms`（UNIX ms）送出通知；同一個 `id` 覆寫前一個排程。
///
/// 時間已過時，還在逾時（`expires_after_secs`）之內就立即送出，超過逾時則直接丟掉。
/// 內容與現有排程完全相同時不做任何事；變更排程有額度（連續 20 次、每 15 秒回補 1 次）。
/// `id` 為 1 到 64 個 ASCII 可見字元；每個實例最多 8 個排程。
///
/// # Errors
/// 未宣告權限、內容或 id 無效、排程已滿、變更排程的額度用完時回傳 [`NotifyError`]。
pub fn host_schedule_notification(
    id: &str,
    at_ms: u64,
    n: &Notification,
) -> Result<(), NotifyError> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::notifications::schedule_notification(
            id,
            at_ms,
            &wit_guest::to_wit_notification(n),
        )
        .map_err(wit_guest::from_wit_notify_error)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        notify_stub::record_schedule(id, at_ms, n)
    }
}

/// 取消一個排程；回傳是否真的有取消。
#[must_use]
pub fn host_cancel_notification(id: &str) -> bool {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::notifications::cancel_notification(id)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        notify_stub::record_cancel(id)
    }
}

/// 取消這個實例的所有排程。
pub fn host_cancel_all_notifications() {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::notifications::cancel_all_notifications();
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        notify_stub::record_cancel_all();
    }
}

/// 呼叫宿主將文字寫入系統剪貼簿（需於 `manifest.toml` 宣告 `clipboard_write = true`）。
///
/// # Errors
/// 未獲授權或剪貼簿寫入失敗時回傳錯誤訊息。
pub fn host_clipboard_write_text(text: &str) -> Result<(), String> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::host_api::clipboard_write_text(text)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        let _ = text;
        Ok(())
    }
}

/// 讀取宿主為此小工具隔離保存的 KV 值。
#[must_use]
pub fn host_kv_get(key: &str) -> Option<String> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::host_api::kv_get(key)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        let _ = key;
        None
    }
}

/// 寫入宿主為此小工具隔離保存的 KV 值（受配額上限保護）。
///
/// # Errors
/// 超出配額或寫入失敗時回傳錯誤訊息。
pub fn host_kv_set(key: &str, value: &str) -> Result<(), String> {
    #[cfg(feature = "wasm-component")]
    {
        wit_guest::host_api::kv_set(key, value)
    }
    #[cfg(not(feature = "wasm-component"))]
    {
        let _ = (key, value);
        Ok(())
    }
}

/// 渲染幀上下文（對應 `wit/widget.wit` `frame-context`）。
#[derive(Debug, Clone, Copy)]
pub struct FrameContext {
    /// 當前小工具網格尺寸
    pub size: WidgetSize,
    /// 邏輯寬度 (DIP)
    pub width_dip: f32,
    /// 邏輯高度 (DIP)
    pub height_dip: f32,
    /// 螢幕 DPI 縮放比例
    pub dpi_scale: f32,
    /// 當前視覺主題
    pub theme: ThemeMode,
    /// 系統強調色 (`0xRRGGBBAA`)
    pub accent_rgba: u32,
    /// 目前時間戳 (UNIX ms)
    pub timestamp_ms: u64,
}

impl FrameContext {
    /// 依標準網格尺寸建立預設測試或渲染上下文。
    #[must_use]
    pub const fn for_size(size: WidgetSize, theme: ThemeMode, dpi_scale: f32) -> Self {
        let (width_dip, height_dip) = size.dip_dimensions();
        Self {
            size,
            width_dip,
            height_dip,
            dpi_scale,
            theme,
            accent_rgba: 0x007A_FFFF,
            timestamp_ms: 0,
        }
    }
}

/// 所有 DeskKit 小工具皆須實作的標準生命週期介面。
pub trait Widget {
    /// 回傳此小工具之唯一識別碼。
    fn id(&self) -> &'static str;

    /// 初始化小工具並套用設定（TOML/JSON）。
    ///
    /// # Errors
    /// 設定解析失敗或初始化異常時回傳錯誤訊息。
    fn on_init(&mut self, config: &str) -> Result<(), String>;

    /// 設定變更時呼叫。
    ///
    /// # Errors
    /// 設定無效時回傳錯誤訊息。
    fn on_config_changed(&mut self, _config: &str) -> Result<(), String> {
        Ok(())
    }

    /// 接收宿主依 Manifest 權限遮罩後的分段系統遙測批次；回傳 `true` 表示需觸發重繪。
    fn on_telemetry(&mut self, _batch: &MaskedTelemetryBatch) -> bool {
        false
    }

    /// 接收宿主依 Manifest 權限遮罩後的進階效能批次（每核心、處理序排行、磁碟活動、GPU 細項等）；
    /// 僅在批次含有至少一個分段時呼叫，回傳 `true` 表示需觸發重繪。
    fn on_performance(&mut self, _batch: &PerformanceBatch) -> bool {
        false
    }

    /// 預約喚醒回呼（適用時鐘、番茄鐘等非輪詢小工具）；回傳 `true` 表示需觸發重繪。
    fn on_wakeup(&mut self, _timestamp_ms: u64) -> bool {
        false
    }

    /// 根據目前狀態與渲染上下文產出宣告式 UI 樹。
    fn on_render(&self, ctx: &FrameContext) -> UiNode;

    /// 產出 WIT 0.3.0 扁平化 UI 節點陣列（預設由 [`Self::on_render`] 自動扁平化）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        self.on_render(ctx).to_flat_nodes()
    }

    /// 處理互動動作，回傳 `true` 表示需要觸發畫面重繪。
    fn on_action(&mut self, _action_id: &str) -> bool {
        false
    }

    /// 處理附帶文字載荷之互動動作（例如標準控制項便條輸入框送回的新增內容）。
    fn on_action_with_payload(&mut self, action_id: &str, _payload: Option<&str>) -> bool {
        self.on_action(action_id)
    }

    /// 當進入全螢幕遊戲或鎖屏休眠時呼叫。
    fn on_suspend(&mut self) {}

    /// 當從休眠恢復時呼叫。
    fn on_resume(&mut self) {}
}

/// 將實作 [`Widget`] + [`Default`] 的小工具型別自動匯出為符合 `wit/widget.wit` v0.3.0 規格之 WASM Component。
///
/// - 編譯至 `wasm32-wasip2`（啟用 `wasm-component` feature）時，由 `wit-bindgen` 自動產生標準元件匯出。
/// - 原生編譯（單元測試 / `--trusted-native` 除錯）時為零成本空巨集。
#[cfg(feature = "wasm-component")]
#[macro_export]
macro_rules! export_widget {
    ($widget_ty:ty) => {
        struct __DeskKitWasmComponentGuest;

        fn __deskkit_widget_slot() -> &'static ::std::sync::Mutex<$widget_ty> {
            static INSTANCE: ::std::sync::OnceLock<::std::sync::Mutex<$widget_ty>> =
                ::std::sync::OnceLock::new();
            INSTANCE.get_or_init(|| ::std::sync::Mutex::new(<$widget_ty as Default>::default()))
        }

        impl $crate::wit_guest::Guest for __DeskKitWasmComponentGuest {
            fn on_init(config_toml: ::std::string::String) -> ::std::result::Result<(), ::std::string::String> {
                let mut guard = __deskkit_widget_slot()
                    .lock()
                    .map_err(|_| ::std::string::String::from("widget mutex poisoned"))?;
                <$widget_ty as $crate::Widget>::on_init(&mut *guard, &config_toml)
            }

            fn on_config_changed(
                config_toml: ::std::string::String,
            ) -> ::std::result::Result<(), ::std::string::String> {
                let mut guard = __deskkit_widget_slot()
                    .lock()
                    .map_err(|_| ::std::string::String::from("widget mutex poisoned"))?;
                <$widget_ty as $crate::Widget>::on_config_changed(&mut *guard, &config_toml)
            }

            fn on_telemetry(
                batch: $crate::wit_guest::wit_telemetry::MaskedTelemetryBatch,
            ) -> bool {
                let (converted, performance) = $crate::wit_guest::from_wit_batch(batch);
                __deskkit_widget_slot()
                    .lock()
                    .map(|mut guard| {
                        let dirty =
                            <$widget_ty as $crate::Widget>::on_telemetry(&mut *guard, &converted);
                        if performance.is_empty() {
                            dirty
                        } else {
                            <$widget_ty as $crate::Widget>::on_performance(
                                &mut *guard,
                                &performance,
                            ) || dirty
                        }
                    })
                    .unwrap_or(false)
            }

            fn on_wakeup(timestamp_ms: u64) -> bool {
                __deskkit_widget_slot()
                    .lock()
                    .map(|mut guard| {
                        <$widget_ty as $crate::Widget>::on_wakeup(&mut *guard, timestamp_ms)
                    })
                    .unwrap_or(false)
            }

            fn on_action(event: $crate::wit_guest::wit_types::ActionEvent) -> bool {
                __deskkit_widget_slot()
                    .lock()
                    .map(|mut guard| {
                        <$widget_ty as $crate::Widget>::on_action_with_payload(
                            &mut *guard,
                            &event.action_id,
                            event.payload.as_deref(),
                        )
                    })
                    .unwrap_or(false)
            }

            fn on_render(
                ctx: $crate::wit_guest::wit_types::FrameContext,
            ) -> ::std::vec::Vec<$crate::wit_guest::wit_types::UiNode> {
                let converted = $crate::wit_guest::from_wit_ctx(ctx);
                let flat = __deskkit_widget_slot()
                    .lock()
                    .map(|guard| {
                        <$widget_ty as $crate::Widget>::on_render_flat(&*guard, &converted)
                    })
                    .unwrap_or_default();
                $crate::wit_guest::to_wit_nodes(flat)
            }

            fn on_suspend() {
                if let Ok(mut guard) = __deskkit_widget_slot().lock() {
                    <$widget_ty as $crate::Widget>::on_suspend(&mut *guard);
                }
            }

            fn on_resume() {
                if let Ok(mut guard) = __deskkit_widget_slot().lock() {
                    <$widget_ty as $crate::Widget>::on_resume(&mut *guard);
                }
            }
        }

        #[allow(unsafe_code)]
        mod __deskkit_wit_export_glue {
            use super::__DeskKitWasmComponentGuest;
            $crate::wit_guest::__export_wit_widget!(
                __DeskKitWasmComponentGuest with_types_in $crate::wit_guest
            );
        }
    };
}

/// 原生編譯目標下為零成本空巨集。
#[cfg(not(feature = "wasm-component"))]
#[macro_export]
macro_rules! export_widget {
    ($widget_ty:ty) => {};
}
