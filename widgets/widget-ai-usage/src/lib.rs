//! 官方內建小工具：AI 使用量（登入後顯示官方的剩餘量、已用量與重置時間）。
//!
//! 設計原則：
//! - **只顯示官方數據**：所有百分比、方案名稱與重置時間都來自使用者登入後、由宿主向官方網站
//!   取得的結果（以 `ai_live_state` 回寫）。小工具不推估任何數值；官方沒有回報的重置時間
//!   與方案名稱直接省略。
//! - **每個服務一個區塊**：服務圖示、名稱與方案名稱在上，額度排成等寬兩欄，每項是時段、
//!   百分比、同色系底軌的細進度條與重置倒數；區塊之間以細分隔線隔開。
//! - **放不下時先精簡**：依序省略次要額度的重置倒數、其餘重置倒數，最後才收起剩餘量最多的
//!   額度並寫明「另有 N 項」；任何文字都不會被裁切。
//! - **沒有資料就不顯示數字**：沒有任何服務登入時是同一套版面的空骨架，寫明「請登入帳號」並附
//!   登入鈕；有服務登入時不列出未登入的服務，取得失敗或還沒有結果的服務合併為安靜的一列。
//!   「更新中…」只在宿主確實正在同步時出現。
//! - 「Google Antigravity」的內部識別碼沿用 `gemini`，使用者既有的設定不受影響。
//! - 隱私：小工具本身不接觸帳號密碼、cookie 或權杖；它只會收到狀態、名稱、百分比與時間。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod data;
mod view;

use deskkit_sdk::{
    ConfigMemory, FlatNodeKind, FlatUiNode, FrameContext, UiNode, Widget, WidgetSize,
    host_open_uri, time::parse_host_tz,
};

use data::{LiveUsage, PROVIDER_COUNT, PROVIDERS, Shown};
use view::MetricMode;

/// 可被卡片動作（「切換服務」）改變的設定鍵：只在設定值與上次收到的不同時才套用，
/// 背景同步結果帶著舊的 `active_provider` 進來時不會把卡片切到的服務改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["active_provider"];

/// 背景同步的最短 / 預設間隔（分鐘）。
const MIN_SYNC_INTERVAL_MIN: u16 = 10;
const DEFAULT_SYNC_INTERVAL_MIN: u16 = 15;
/// 預設顯示的服務（與 Manifest 的 `active_provider` 預設值相同）。
const DEFAULT_PROVIDER: &str = "codex";

/// AI 使用量小工具實例狀態。
#[derive(Debug)]
pub struct AiUsageWidget {
    active_idx: usize,
    metric_mode: MetricMode,
    last_timestamp_ms: u64,
    last_minute_bucket: u64,
    /// 各服務是否顯示（並納入背景同步）
    enabled: [bool; PROVIDER_COUNT],
    /// 背景同步間隔（分鐘，不得低於 [`MIN_SYNC_INTERVAL_MIN`]）
    sync_interval_min: u16,
    /// 宿主回報的官方用量
    usage: LiveUsage,
    /// 本機時區（相對 UTC 的分鐘數）；宿主未提供時不顯示更新時間
    tz_offset_min: Option<i32>,
    last_fetch_request_ms: u64,
    config_memory: ConfigMemory,
}

impl Default for AiUsageWidget {
    fn default() -> Self {
        Self {
            active_idx: data::provider_index(DEFAULT_PROVIDER).unwrap_or(0),
            metric_mode: MetricMode::Remaining,
            last_timestamp_ms: 0,
            last_minute_bucket: 0,
            enabled: [true; PROVIDER_COUNT],
            sync_interval_min: DEFAULT_SYNC_INTERVAL_MIN,
            usage: LiveUsage::default(),
            tz_offset_min: None,
            last_fetch_request_ms: 0,
            config_memory: ConfigMemory::default(),
        }
    }
}

impl AiUsageWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.tz_offset_min = Some(offset);
        }
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let val = v.trim();
            match k.trim() {
                "metric_mode" => {
                    self.metric_mode = if val == "used" {
                        MetricMode::Used
                    } else {
                        MetricMode::Remaining
                    };
                }
                "active_provider" => {
                    if let Some(idx) = data::provider_index(val) {
                        self.active_idx = idx;
                    }
                }
                "sync_interval_min" => {
                    if let Ok(n) = val.parse::<u16>() {
                        self.sync_interval_min = n.clamp(MIN_SYNC_INTERVAL_MIN, 240);
                    }
                }
                "ai_live_state" => self.usage.apply_wire(val),
                key => {
                    if let Some(idx) = key.strip_prefix("show_").and_then(data::provider_index) {
                        self.set_enabled(idx, val == "true");
                    }
                }
            }
        }
    }

    fn set_enabled(&mut self, idx: usize, on: bool) {
        if on && !self.enabled[idx] {
            // 剛啟用的服務：下一次喚醒立即同步一次
            self.last_fetch_request_ms = 0;
        }
        self.enabled[idx] = on;
    }

    /// 已啟用的服務索引（依固定順序）。
    fn enabled_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..PROVIDER_COUNT).filter(|idx| self.enabled[*idx])
    }

    /// 卡面上的服務（依固定順序）：略過未登入的；全部未登入時才列出全部，用來引導登入。
    fn visible_indices(&self) -> Vec<usize> {
        let signed_in: Vec<usize> = self
            .enabled_indices()
            .filter(|idx| self.usage.shown(*idx) != Shown::SignedOut)
            .collect();
        if signed_in.is_empty() {
            self.enabled_indices().collect()
        } else {
            signed_in
        }
    }

    /// 2×2 顯示的服務：使用者選擇的服務不在卡面上時，改用第一個。
    fn current(&self, visible: &[usize]) -> Option<usize> {
        if visible.contains(&self.active_idx) {
            Some(self.active_idx)
        } else {
            visible.first().copied()
        }
    }

    fn request_fetch(&mut self) {
        self.last_fetch_request_ms = self.last_timestamp_ms.max(1);
        let _ = host_open_uri("deskkit-action://ai/fetch");
    }
}

impl Widget for AiUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.ai-usage"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        self.last_timestamp_ms = timestamp_ms;
        if self.enabled_indices().next().is_some() {
            let interval_ms = u64::from(self.sync_interval_min.max(MIN_SYNC_INTERVAL_MIN)) * 60_000;
            if self.last_fetch_request_ms == 0
                || timestamp_ms.saturating_sub(self.last_fetch_request_ms) >= interval_ms
            {
                self.request_fetch();
            }
        }
        let bucket = timestamp_ms / 60_000;
        if bucket == self.last_minute_bucket {
            false
        } else {
            self.last_minute_bucket = bucket;
            // 只有卡面上有重置倒數時才需要每分鐘重繪，否則內容都是常數
            self.enabled_indices().any(|idx| {
                matches!(
                    self.usage.shown(idx),
                    Shown::Data { usage, .. } if usage.quotas.iter().any(|q| q.reset_s.is_some())
                )
            })
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "next_provider" => {
                let visible = self.visible_indices();
                let current = self.current(&visible);
                let at = visible.iter().position(|idx| Some(*idx) == current);
                match at.map(|at| visible[(at + 1) % visible.len()]) {
                    Some(idx) if Some(idx) != current => {
                        self.active_idx = idx;
                        true
                    }
                    _ => false,
                }
            }
            "fetch_now" => {
                self.request_fetch();
                false
            }
            "logout_all" => {
                let _ = host_open_uri("deskkit-action://ai/logout?all");
                false
            }
            _ => {
                if let Some(provider) = PROVIDERS.iter().find(|p| p.login_action == action_id) {
                    let _ = host_open_uri(&format!("deskkit-action://ai/login?{}", provider.key));
                }
                false
            }
        }
    }

    /// 只有彈性間隔、含彈性間隔的直欄與並列多欄的橫列會伸展，其餘容器一律只取內容高度；
    /// 另外把每項額度整理成一句完整的朗讀文字。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let has_spacer = |id: u32| {
            flat.iter()
                .any(|c| c.parent == Some(id) && matches!(c.kind, FlatNodeKind::Spacer))
        };
        let columns_row = |id: u32| {
            let mut children = flat
                .iter()
                .filter(|c| c.parent == Some(id))
                .filter(|c| !matches!(c.kind, FlatNodeKind::Divider { .. }))
                .peekable();
            children.peek().is_some()
                && children.all(|c| matches!(c.kind, FlatNodeKind::VStack) && has_spacer(c.id))
        };
        let fixed: Vec<u32> = flat
            .iter()
            .filter(|n| match n.kind {
                // 橫列中的直欄用 `flex_grow` 分配寬度，不能清掉
                FlatNodeKind::VStack => {
                    !has_spacer(n.id)
                        && flat.iter().any(|p| {
                            Some(p.id) == n.parent && matches!(p.kind, FlatNodeKind::VStack)
                        })
                }
                FlatNodeKind::HStack => {
                    !columns_row(n.id)
                        && flat.iter().any(|p| {
                            Some(p.id) == n.parent && matches!(p.kind, FlatNodeKind::VStack)
                        })
                }
                _ => false,
            })
            .map(|n| n.id)
            .collect();
        for node in flat.iter_mut().filter(|n| fixed.contains(&n.id)) {
            node.style.flex_grow = 0.0;
        }
        view::describe(&mut flat);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let view = view::View {
            usage: &self.usage,
            mode: self.metric_mode,
            now_ms: if ctx.timestamp_ms > 0 {
                ctx.timestamp_ms
            } else {
                self.last_timestamp_ms
            },
            tz_offset_min: self.tz_offset_min,
        };
        let visible = self.visible_indices();
        let Some(current) = self.current(&visible) else {
            return view::empty_card();
        };
        if ctx.size == WidgetSize::Small2x2 {
            return view.small(current, visible.len() > 1);
        }
        let (data, rest): (Vec<usize>, Vec<usize>) = visible
            .into_iter()
            .partition(|idx| matches!(self.usage.shown(*idx), Shown::Data { .. }));
        match ctx.size {
            _ if data.is_empty() => view.skeleton(&rest, ctx.size),
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => view.medium(&data, &rest),
            WidgetSize::Large4x4 => view.large(&data, &rest),
            WidgetSize::XLarge6x4 => view.xlarge(&data, &rest),
        }
    }
}

deskkit_sdk::export_widget!(AiUsageWidget);

#[cfg(test)]
mod tests;
