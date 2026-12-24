//! 官方內建小工具：AI 使用量（登入後顯示官方的剩餘量、已用量與重置時間）。
//!
//! 設計原則：
//! - **只顯示官方數據**：所有百分比、方案名稱與重置時間都來自使用者登入後、由宿主向官方網站
//!   取得的結果（以 `ai_live_state` 回寫）。小工具不預測之後的用量；
//!   重置時刻、週期已過、用量快慢與每天可用只是這些數值的加減乘除。官方沒有回報的重置時間
//!   與方案名稱直接省略。
//! - **每個服務一個區塊**：服務圖示、名稱與方案名稱在上，額度排成等寬兩欄，每項是時段、
//!   百分比、同色系底軌的細進度條與重置倒數；區塊之間以細分隔線隔開。
//! - **放不下時先精簡**：依序省略次要額度的重置倒數、其餘重置倒數，最後才收起剩餘量最多的
//!   額度並寫明「另有 N 項」；任何文字都不會被裁切。
//! - **尺寸各有用途**：1×2 與 2×1 只看最緊的一項；2×4 是服務清單；4×4 與 6×4 另外寫出
//!   剩餘最少的一項、接下來的重置時間、用量快慢與走勢，不是把小卡片放大。
//! - **只列出已連結的服務**，順序固定。四個以內是上述的區塊；更多時每張卡先精簡為一個服務一列，
//!   仍放不下就分頁，並寫明「另有 N 個服務」。
//! - **沒有資料就不顯示數字**：沒有任何服務登入時寫明「請登入帳號」並附一個「新增帳號」鈕
//!   （開啟設定頁，不直接登入）；取得失敗或還沒有結果的服務合併為安靜的一列。
//!   「更新中…」只在宿主確實正在同步時出現。
//! - 「Google Antigravity」的內部識別碼沿用 `gemini`，使用者既有的設定不受影響。
//! - **走勢來自自己的紀錄**：每次成功更新記下百分比（見 [`history`]），累積夠了才畫圖。
//! - 隱私：小工具本身不接觸帳號密碼、cookie 或權杖；它只會收到狀態、名稱、百分比與時間。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod data;
mod history;
mod view;

use deskkit_sdk::{
    ConfigMemory, FlatNodeKind, FlatUiNode, FrameContext, Refresh, UiNode, Widget, WidgetSize,
    host_kv_get, host_kv_set, host_open_uri, host_request_wakeup, refresh, time::parse_host_tz,
};

use data::{LiveUsage, PROVIDER_COUNT, PROVIDERS, Shown};
use history::History;
use view::MetricMode;

/// 可被卡片動作（「切換服務」）改變的設定鍵：只在設定值與上次收到的不同時才套用，
/// 背景同步結果帶著舊的 `active_provider` 進來時不會把卡片切到的服務改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["active_provider"];

/// 背景同步的最短 / 預設間隔（分鐘）。
const MIN_SYNC_INTERVAL_MIN: u16 = 10;
const DEFAULT_SYNC_INTERVAL_MIN: u16 = 15;
/// 兩次「立即更新」的最短間隔：與宿主端的下限一致。
const REFRESH_GAP_MS: u64 = 60_000;
/// 預設顯示的服務（與 Manifest 的 `active_provider` 預設值相同）。
const DEFAULT_PROVIDER: &str = "codex";

/// AI 使用量小工具實例狀態。
#[derive(Debug)]
pub struct AiUsageWidget {
    active_idx: usize,
    /// 較大的卡片目前翻到第幾頁（超過頁數時從頭算起）
    page: usize,
    metric_mode: MetricMode,
    last_timestamp_ms: u64,
    last_minute_bucket: u64,
    /// 各服務是否顯示（並納入背景同步）
    enabled: [bool; PROVIDER_COUNT],
    /// 背景同步間隔（分鐘，不得低於 [`MIN_SYNC_INTERVAL_MIN`]）
    sync_interval_min: u16,
    /// 宿主回報的官方用量
    usage: LiveUsage,
    /// 本機保存的用量紀錄
    history: History,
    /// 本機時區（相對 UTC 的分鐘數）；宿主未提供時不顯示更新時間
    tz_offset_min: Option<i32>,
    last_fetch_request_ms: u64,
    /// 「立即更新」按鈕
    refresh: Refresh,
    config_memory: ConfigMemory,
}

impl Default for AiUsageWidget {
    fn default() -> Self {
        Self {
            active_idx: data::ai_provider_index(DEFAULT_PROVIDER).unwrap_or(0),
            page: 0,
            metric_mode: MetricMode::Remaining,
            last_timestamp_ms: 0,
            last_minute_bucket: 0,
            enabled: [true; PROVIDER_COUNT],
            sync_interval_min: DEFAULT_SYNC_INTERVAL_MIN,
            usage: LiveUsage::default(),
            history: History::default(),
            tz_offset_min: None,
            last_fetch_request_ms: 0,
            refresh: Refresh::new("fetch_now", REFRESH_GAP_MS),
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
                    if let Some(idx) = data::ai_provider_index(val) {
                        self.active_idx = idx;
                    }
                }
                "sync_interval_min" => {
                    if let Ok(n) = val.parse::<u16>() {
                        self.sync_interval_min = n.clamp(MIN_SYNC_INTERVAL_MIN, 240);
                    }
                }
                "ai_live_state" => {
                    self.usage.apply_wire(val);
                    if self.history.record(&self.usage, self.last_timestamp_ms) {
                        // 寫不進去時只是少一段走勢，用量照常顯示
                        let _ = host_kv_set(history::KV_KEY, &self.history.to_text());
                    }
                }
                refresh::RESULT_KEY => self.refresh.apply_result(Some(val)),
                key => {
                    if let Some(idx) = key.strip_prefix("show_").and_then(data::ai_provider_index) {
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

    /// 是否啟用了任何可以登入的服務。
    fn any_enabled(&self) -> bool {
        self.enabled_indices().any(|idx| PROVIDERS[idx].offered)
    }

    /// 卡面上的服務：已啟用而且已連結的，依固定順序。
    fn visible_indices(&self) -> Vec<usize> {
        self.enabled_indices()
            .filter(|idx| !matches!(self.usage.shown(*idx), Shown::SignedOut | Shown::Absent))
            .collect()
    }

    /// 有已登入的服務，只是都沒有顯示在卡片上。
    fn only_hidden_linked(&self) -> bool {
        (0..PROVIDER_COUNT)
            .filter(|idx| !self.enabled[*idx])
            .any(|idx| {
                matches!(
                    self.usage.providers[idx].status,
                    data::LiveStatus::Ok | data::LiveStatus::Error | data::LiveStatus::Refused
                )
            })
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

    /// 下一次需要醒來的時間：下一分鐘（重置倒數）、下次同步、更新按鈕的說明收起，取最早的一個。
    fn next_wakeup(&self, now_ms: u64) -> u64 {
        let mut at = (now_ms / 60_000 + 1) * 60_000;
        if self.any_enabled() {
            at = at.min(self.last_fetch_request_ms + self.sync_interval_ms());
        }
        at = self.refresh.next_wakeup().map_or(at, |note| at.min(note));
        // 進位到整秒，與其他小工具一起醒來
        at.div_ceil(1_000) * 1_000
    }

    /// 背景同步的間隔。
    fn sync_interval_ms(&self) -> u64 {
        u64::from(self.sync_interval_min.max(MIN_SYNC_INTERVAL_MIN)) * 60_000
    }

    /// 更新按鈕的說明到時要收起、宿主沒有回應要結束：只在這段期間預約喚醒。
    fn wake_for_refresh(&self) {
        if let Some(at_ms) = self.refresh.next_wakeup() {
            let _ = host_request_wakeup(at_ms);
        }
    }
}

impl Widget for AiUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.ai-usage"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        if let Some(saved) = host_kv_get(history::KV_KEY) {
            self.history = History::parse(&saved);
        }
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        self.wake_for_refresh();
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        self.last_timestamp_ms = timestamp_ms;
        let refreshed = self.refresh.observe(timestamp_ms);
        if self.any_enabled()
            && (self.last_fetch_request_ms == 0
                || timestamp_ms.saturating_sub(self.last_fetch_request_ms)
                    >= self.sync_interval_ms())
        {
            self.request_fetch();
        }
        let _ = host_request_wakeup(self.next_wakeup(timestamp_ms));
        let bucket = timestamp_ms / 60_000;
        if bucket == self.last_minute_bucket {
            refreshed
        } else {
            self.last_minute_bucket = bucket;
            // 只有卡面上有重置倒數時才需要每分鐘重繪，否則內容都是常數
            refreshed || self.enabled_indices().any(|idx| {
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
            "next_page" => {
                self.page = self.page.wrapping_add(1);
                true
            }
            "open_accounts" => {
                let _ = host_open_uri("deskkit-action://ai/accounts");
                false
            }
            "fetch_now" => {
                if self.refresh.request() {
                    self.request_fetch();
                }
                self.wake_for_refresh();
                true
            }
            "logout_all" => {
                let _ = host_open_uri("deskkit-action://ai/logout?all");
                false
            }
            _ => {
                if let Some(provider) = action_id
                    .strip_prefix("login_")
                    .and_then(|id| PROVIDERS.iter().find(|p| p.offered && p.id == id))
                {
                    let _ = host_open_uri(&format!("deskkit-action://ai/login?{}", provider.id));
                }
                false
            }
        }
    }

    /// 只有彈性間隔、含彈性間隔的直欄與並列多欄的橫列會伸展，其餘容器一律只取內容高度；
    /// 另外把每項額度整理成一句完整的朗讀文字。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        // 節點依前序排列，編號就是索引：各走訪一次即可（沙盒的運算量有上限）
        let parent_of = |node: &FlatUiNode| node.parent.and_then(|id| usize::try_from(id).ok());
        let mut has_spacer = vec![false; flat.len()];
        for node in &flat {
            if let (FlatNodeKind::Spacer | FlatNodeKind::Sparkline { .. }, Some(parent)) =
                (&node.kind, parent_of(node))
            {
                has_spacer[parent] = true;
            }
        }
        let mut only_columns = vec![true; flat.len()];
        for (at, node) in flat.iter().enumerate() {
            let column = matches!(node.kind, FlatNodeKind::VStack) && has_spacer[at];
            if let (false, Some(parent)) = (column, parent_of(node))
                && !matches!(node.kind, FlatNodeKind::Divider { .. })
            {
                only_columns[parent] = false;
            }
        }
        for at in 0..flat.len() {
            // 橫列中的直欄用 `flex_grow` 分配寬度，不能清掉
            let in_column = parent_of(&flat[at])
                .is_some_and(|parent| matches!(flat[parent].kind, FlatNodeKind::VStack));
            let fixed = match flat[at].kind {
                FlatNodeKind::VStack => !has_spacer[at],
                FlatNodeKind::HStack => !only_columns[at],
                _ => false,
            };
            // 橫列中沒有彈性間隔的橫列只取內容寬度（頁尾的服務數與翻頁鈕）
            let in_row = parent_of(&flat[at])
                .is_some_and(|parent| matches!(flat[parent].kind, FlatNodeKind::HStack));
            let snug = in_row && matches!(flat[at].kind, FlatNodeKind::HStack) && !has_spacer[at];
            if (in_column && fixed) || snug {
                flat[at].style.flex_grow = 0.0;
            }
        }
        view::describe(&mut flat);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let view = view::View {
            usage: &self.usage,
            history: &self.history,
            mode: self.metric_mode,
            now_ms: if ctx.timestamp_ms > 0 {
                ctx.timestamp_ms
            } else {
                self.last_timestamp_ms
            },
            tz_offset_min: self.tz_offset_min,
            refresh: &self.refresh,
        };
        if !self.any_enabled() {
            return view::empty_card(ctx.size);
        }
        let visible = self.visible_indices();
        let Some(current) = self.current(&visible) else {
            // 已登入的服務都設為不顯示：不能說還沒登入
            if self.only_hidden_linked() {
                return view::empty_card(ctx.size);
            }
            if ctx.size.is_slim() {
                return view.slim(&visible, ctx.size);
            }
            return view.unlinked(ctx.size);
        };
        if ctx.size.is_slim() {
            return view.slim(&visible, ctx.size);
        }
        if ctx.size == WidgetSize::Small2x2 {
            return view.small(current, visible.len());
        }
        let (data, rest): (Vec<usize>, Vec<usize>) = visible
            .into_iter()
            .partition(|idx| matches!(self.usage.shown(*idx), Shown::Data { .. }));
        if data.is_empty() {
            return if ctx.size == WidgetSize::Tall2x4 {
                view.tall_skeleton(&rest)
            } else {
                view.skeleton(&rest, ctx.size)
            };
        }
        let page = view::Page::new(&data, !rest.is_empty(), ctx.size, self.page);
        match ctx.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Medium4x2 => view.medium(&page, &rest),
            WidgetSize::Tall2x4 => view.tall(&page, &rest),
            WidgetSize::Large4x4 => view.large(&page, &rest),
            WidgetSize::XLarge6x4 => view.xlarge(&page, &rest),
        }
    }
}

deskkit_sdk::export_widget!(AiUsageWidget);

#[cfg(test)]
mod tests;
