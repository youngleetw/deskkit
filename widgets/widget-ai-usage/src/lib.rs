//! 官方內建小工具：AI 使用量（登入後顯示官方的已用量、剩餘量與重置時間）。
//!
//! 設計原則：
//! - **只顯示官方數據**：所有百分比與重置時間都來自使用者登入後、由宿主向官方網站
//!   取得的結果（以 `ai_live_state` 回寫）。小工具不提供任何手動輸入的數值，也不推估重置時間；
//!   官方沒有回報的欄位一律顯示破折號。
//! - **未登入就不顯示數字**：卡面只有安靜的一列「尚未登入」與「›」，不以大按鈕打斷桌面。
//! - **較大的卡片並列所有服務**：有資料的服務佔用主要版面，沒有資料的收成清單列；
//!   2×2 維持單一服務聚焦，以標題列右側的「›」切換。
//! - **登入後預覽**：宿主把 `ai_live_state` 的狀態欄寫成 `preview` 時，內容是示意資料，
//!   卡面與登入後完全相同，且不要求同步、不觸發登入；離開預覽時示意數值全部清除。
//! - 針對支援官方登入同步的服務（Codex、Claude、Gemini、`OpenRouter`）追蹤官方用量：
//!   多數服務有 5 小時與每週兩個視窗；`OpenRouter` 只有點數額度一種指標。
//! - 隱私：小工具本身不接觸帳號密碼、cookie 或權杖；它只會收到狀態、百分比與時間。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_DIP, ConfigMemory,
    FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode, FrameContext,
    SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

/// 可被卡片動作（「切換服務」）改變的設定鍵：只在設定值與上次收到的不同時才套用，
/// 背景同步結果帶著舊的 `active_provider` 進來時不會把卡片切到的服務改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["active_provider"];

/// 卡面百分比的語意：「剩餘」（預設）或「已用」；整張卡只用其中一種，不並列另一個數值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetricMode {
    Remaining,
    Used,
}

/// 宿主回報的單一服務狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LiveStatus {
    /// 尚未取得任何同步結果
    #[default]
    Unknown,
    Ok,
    SignedOut,
    Error,
}

/// 官方回報的單一服務額度（缺少的欄位保持 `None`，絕不臆測）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LiveQuota {
    status: LiveStatus,
    session_used_pct: Option<u8>,
    weekly_used_pct: Option<u8>,
    session_reset_s: Option<u64>,
    weekly_reset_s: Option<u64>,
}

impl LiveQuota {
    const fn has_data(&self) -> bool {
        self.session_used_pct.is_some() || self.weekly_used_pct.is_some()
    }
}

/// 卡面對單一服務的呈現狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// 有官方數據可顯示；`stale` 表示最近一次更新失敗、顯示的是上一次的結果
    Data { quota: LiveQuota, stale: bool },
    /// 已要求同步，尚未收到結果
    Syncing,
    /// 尚未登入（或登入已失效）
    SignedOut,
    /// 取得失敗且沒有任何先前的結果
    Failed,
}

/// 支援官方登入同步的服務。
#[derive(Debug, Clone, Copy)]
struct Provider {
    /// 識別碼（與宿主 `ai_live_state` 及動作參數一致）
    key: &'static str,
    /// 卡面顯示名稱
    name: &'static str,
    /// 卡面「登入」按鈕的動作 ID
    login_action: &'static str,
    /// 大數字所指的額度，接在服務名稱之後（例：`5 小時`）；`OpenRouter` 只有點數額度
    session_window: &'static str,
    /// 官方是否有每週額度與重置時間（`OpenRouter` 只有點數）
    has_windows: bool,
}

const PROVIDERS: [Provider; 4] = [
    Provider {
        key: "codex",
        name: "Codex",
        login_action: "login_codex",
        session_window: "5 小時",
        has_windows: true,
    },
    Provider {
        key: "claude",
        name: "Claude",
        login_action: "login_claude",
        session_window: "5 小時",
        has_windows: true,
    },
    Provider {
        key: "gemini",
        name: "Gemini",
        login_action: "login_gemini",
        session_window: "5 小時",
        has_windows: true,
    },
    Provider {
        key: "openrouter",
        name: "OpenRouter",
        login_action: "login_openrouter",
        // `OpenRouter` 沒有時間視窗：指標是帳戶點數的使用比例
        session_window: "點數",
        has_windows: false,
    },
];
const PROVIDER_COUNT: usize = PROVIDERS.len();

/// 背景同步的最短 / 預設間隔（分鐘）。
const MIN_SYNC_INTERVAL_MIN: u16 = 10;
const DEFAULT_SYNC_INTERVAL_MIN: u16 = 15;
/// 空卡片的標題（沒有啟用任何服務時的提示文字）。
const OVERVIEW_TITLE: &str = "AI 使用量";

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
    /// 宿主回報最近一次登入 / 同步程序失敗
    host_failed: bool,
    /// 宿主標記目前的 `ai_live_state` 是「登入後預覽」的示意資料
    preview: bool,
    live: [LiveQuota; PROVIDER_COUNT],
    last_fetch_request_ms: u64,
    config_memory: ConfigMemory,
}

impl Default for AiUsageWidget {
    fn default() -> Self {
        Self {
            active_idx: 0,
            metric_mode: MetricMode::Remaining,
            last_timestamp_ms: 0,
            last_minute_bucket: 0,
            enabled: [true; PROVIDER_COUNT],
            sync_interval_min: DEFAULT_SYNC_INTERVAL_MIN,
            host_failed: false,
            preview: false,
            live: [LiveQuota::default(); PROVIDER_COUNT],
            last_fetch_request_ms: 0,
            config_memory: ConfigMemory::default(),
        }
    }
}

impl AiUsageWidget {
    fn apply_config(&mut self, config: &str) {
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
                    if let Some(idx) = PROVIDERS.iter().position(|p| p.key == val) {
                        self.active_idx = idx;
                    }
                }
                "show_codex" => self.set_enabled(0, val == "true"),
                "show_claude" => self.set_enabled(1, val == "true"),
                "show_gemini" => self.set_enabled(2, val == "true"),
                "show_openrouter" => self.set_enabled(3, val == "true"),
                "sync_interval_min" => {
                    if let Ok(n) = val.parse::<u16>() {
                        self.sync_interval_min = n.clamp(MIN_SYNC_INTERVAL_MIN, 240);
                    }
                }
                "ai_live_state" => self.apply_live_state(val),
                _ => {}
            }
        }
        self.active_idx = self.nearest_enabled(self.active_idx);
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

    /// 較大卡片上的服務：（有資料者, 沒有資料者），各依固定順序。預覽時只列有示意資料的服務。
    fn split_indices(&self) -> (Vec<usize>, Vec<usize>) {
        let (data, mut rest): (Vec<usize>, Vec<usize>) = self
            .enabled_indices()
            .partition(|idx| matches!(self.shown(*idx), Shown::Data { .. }));
        if self.preview && !data.is_empty() {
            rest.clear();
        }
        (data, rest)
    }

    /// `idx` 已啟用時回傳它，否則回傳第一個已啟用的服務（都沒有時維持原值）。
    fn nearest_enabled(&self, idx: usize) -> usize {
        if self.enabled.get(idx).copied().unwrap_or(false) {
            idx
        } else {
            self.enabled_indices().next().unwrap_or(idx)
        }
    }

    /// 解析宿主回寫的官方同步結果：
    /// `v1|<宿主狀態>|<更新時間>|<服務>,<狀態>,<5h 已用>,<每週已用>,<5h 重置>,<每週重置>|…`。
    ///
    /// 宿主狀態為 `preview` 時是「登入後預覽」的示意資料；進出預覽都先清空既有數值，
    /// 示意數值不會在之後被當成「上次結果」留在真實卡面上，反之亦然。
    fn apply_live_state(&mut self, wire: &str) {
        let mut parts = wire.split('|');
        if parts.next() != Some("v1") {
            return;
        }
        let host_status = parts.next().unwrap_or("");
        self.host_failed = host_status == "failed";
        let preview = host_status == "preview";
        if preview != self.preview {
            self.preview = preview;
            self.live = [LiveQuota::default(); PROVIDER_COUNT];
        }
        let _updated_at = parts.next();
        for entry in parts {
            let mut fields = entry.split(',');
            let Some(idx) = fields
                .next()
                .and_then(|key| PROVIDERS.iter().position(|p| p.key == key))
            else {
                continue;
            };
            let status = match fields.next() {
                Some("ok") => LiveStatus::Ok,
                Some("signed_out") => LiveStatus::SignedOut,
                Some("error") => LiveStatus::Error,
                _ => LiveStatus::Unknown,
            };
            let mut pct = || {
                fields
                    .next()
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|n| *n <= 100)
            };
            let (session_used_pct, weekly_used_pct) = (pct(), pct());
            let mut secs = || fields.next().and_then(|v| v.parse::<u64>().ok());
            let incoming = LiveQuota {
                status,
                session_used_pct,
                weekly_used_pct,
                session_reset_s: secs(),
                weekly_reset_s: secs(),
            };
            let previous = self.live[idx];
            self.live[idx] = match status {
                // 這次失敗或沒有結果時，保留上一次成功取得的官方數值（標示為無法更新）
                LiveStatus::Error | LiveStatus::Unknown
                    if !incoming.has_data() && previous.has_data() =>
                {
                    LiveQuota { status, ..previous }
                }
                // 未登入：不保留任何數值
                LiveStatus::SignedOut => LiveQuota {
                    status,
                    ..LiveQuota::default()
                },
                _ => incoming,
            };
        }
    }

    /// 單一服務在卡面上的呈現狀態。
    fn shown(&self, idx: usize) -> Shown {
        let quota = self.live.get(idx).copied().unwrap_or_default();
        match quota.status {
            LiveStatus::Ok => Shown::Data {
                quota,
                stale: false,
            },
            LiveStatus::SignedOut => Shown::SignedOut,
            LiveStatus::Error | LiveStatus::Unknown if quota.has_data() => {
                Shown::Data { quota, stale: true }
            }
            LiveStatus::Error => Shown::Failed,
            LiveStatus::Unknown if self.host_failed => Shown::Failed,
            LiveStatus::Unknown => Shown::Syncing,
        }
    }

    /// 無法顯示數值時的（標題, 說明）。
    const fn state_message(shown: Shown) -> (&'static str, &'static str) {
        match shown {
            Shown::Data { .. } => ("", ""),
            Shown::Syncing => ("同步中…", "正在取得官方用量"),
            Shown::SignedOut => ("尚未登入", "登入後顯示官方用量"),
            Shown::Failed => ("無法取得用量", "稍後會自動重試"),
        }
    }

    /// 依閱讀模式把「已用 %」轉成（大數字, 語意色）；平時強調藍，剩餘低於 20% 轉橘、低於 10% 轉紅。
    const fn display_metric(&self, used_pct: u8) -> (u8, SemanticColor) {
        let left = 100u8.saturating_sub(used_pct);
        let color = if left < 10 {
            SemanticColor::Danger
        } else if left < 20 {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        };
        match self.metric_mode {
            MetricMode::Remaining => (left, color),
            MetricMode::Used => (used_pct, color),
        }
    }

    fn metric(&self, used_pct: Option<u8>) -> Option<(u8, SemanticColor)> {
        used_pct.map(|used| self.display_metric(used))
    }

    /// 卡面上所有百分比共用的指標名稱（預設「剩餘」；設定為已使用時才是「已用」）。
    ///
    /// 同一張卡只用一種語意：大數字、進度條與每週額度都是同一個指標，不再並列另一個指標。
    const fn metric_word(&self) -> &'static str {
        match self.metric_mode {
            MetricMode::Remaining => "剩餘",
            MetricMode::Used => "已用",
        }
    }

    /// 每週額度的標籤（`每週剩餘`／`每週已用`）。
    fn weekly_label(&self) -> String {
        format!("每週{}", self.metric_word())
    }

    /// 焦點大數字 + 緊接其後的指標名稱（13 DIP 次要色，貼齊數字基線，如 `58% 剩餘`）；
    /// 沒有數值時只有破折號。
    ///
    /// 與網路狀態的「數值 + 單位」寫法一致：橫列只能垂直置中，因此在指標名稱上方墊一個空白文字，
    /// 把它往下推到大數字的基線。
    fn hero_with_word(&self, metric: Option<(u8, SemanticColor)>, size: f32) -> UiNode {
        let hero = Self::hero_node(metric, size);
        if metric.is_none() {
            return hero;
        }
        UiNode::HStack {
            gap: 5.0,
            padding: 0.0,
            children: vec![
                hero,
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        note_text("", baseline_pad_size(size), false),
                        note_text(self.metric_word(), METRIC_WORD_SIZE, false),
                    ],
                },
                UiNode::Spacer,
            ],
        }
    }

    /// 距離官方重置時間的倒數（例：`2 小時 06 分後重置`、`3 天 11 小時後重置`）。
    ///
    /// 只使用官方回報的重置時間；沒有回報時回傳 `None`，已過期時回傳「即將重置」。
    fn reset_phrase(reset_s: Option<u64>, timestamp_ms: u64) -> Option<String> {
        let at = reset_s?;
        let Some(remain) = at
            .checked_sub(timestamp_ms / 1_000)
            .filter(|secs| *secs > 0)
        else {
            return Some("即將重置".to_string());
        };
        let days = remain / 86_400;
        let hrs = (remain % 86_400) / 3_600;
        let mins = (remain % 3_600) / 60;
        Some(if days > 0 {
            format!("{days} 天 {hrs} 小時後重置")
        } else if hrs > 0 {
            format!("{hrs} 小時 {mins:02} 分後重置")
        } else {
            format!("{} 分鐘後重置", mins.max(1))
        })
    }

    /// 只有最大單位的倒數（例：`2 小時後重置`），用於 4×2 三欄並列的窄欄。
    fn short_reset_phrase(reset_s: Option<u64>, timestamp_ms: u64) -> Option<String> {
        let remain = reset_s?.saturating_sub(timestamp_ms / 1_000);
        Some(match remain {
            0 => "即將重置".to_string(),
            s if s >= 86_400 => format!("{} 天後重置", s / 86_400),
            s if s >= 3_600 => format!("{} 小時後重置", s / 3_600),
            s => format!("{} 分鐘後重置", (s / 60).max(1)),
        })
    }

    /// 沒有官方重置時間時的說明。
    const NO_RESET: &'static str = "重置時間未提供";

    /// 上次同步失敗、卡面仍顯示上次結果時的說明。
    const STALE_NOTE: &'static str = "無法更新，為上次結果";

    /// 窄欄版的 [`Self::STALE_NOTE`]。
    const STALE_NOTE_SHORT: &'static str = "上次結果";

    /// 服務標題文字節點（13 / 600 次要色）。
    fn title_node(name: &str) -> UiNode {
        UiNode::Text {
            content: name.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 百分比文字與顏色：平時主色，剩餘偏低時為警示色，沒有數值時為次要色破折號。
    fn value_text(metric: Option<(u8, SemanticColor)>) -> (String, SemanticColor) {
        match metric {
            Some((value, SemanticColor::Accent)) => (format!("{value}%"), SemanticColor::Primary),
            Some((value, status)) => (format!("{value}%"), status),
            None => ("—".to_string(), SemanticColor::Secondary),
        }
    }

    /// 焦點大數字（平時主前景色，僅在低於門檻時轉為警示色；無數值時以次要色顯示破折號）。
    fn hero_node(metric: Option<(u8, SemanticColor)>, size: f32) -> UiNode {
        let (content, color) = Self::value_text(metric);
        UiNode::Text {
            content,
            size,
            weight: 500,
            color,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 右上角「切換服務」純圖示鈕。
    fn next_button() -> UiNode {
        UiNode::Button {
            action_id: "next_provider".to_string(),
            label: String::new(),
            icon: Some("chevron_right:plain".to_string()),
        }
        .with_size_hint(ROW_BUTTON_DIP)
        .with_width(ROW_BUTTON_DIP)
    }

    /// 是否有兩個以上的服務可切換（2×2 標題列右側才有「›」切換鈕）。
    fn has_switch(&self) -> bool {
        self.enabled_indices().count() > 1
    }

    /// 卡面說明文字（字重 500）：重置時間用次要色、每週數值用主色，比輔助標註更清楚。
    fn info(content: impl Into<String>, size: f32, color: SemanticColor) -> UiNode {
        UiNode::Text {
            content: content.into(),
            size,
            weight: 500,
            color,
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 「左 …… 右」一列。
    fn spread_row(left: UiNode, right: UiNode) -> UiNode {
        UiNode::HStack {
            gap: CARD_GAP_COMPACT_DIP,
            padding: 0.0,
            children: vec![left, UiNode::Spacer, right],
        }
    }

    /// 服務名稱與大數字所指的額度（例：`Codex` `5 小時`）。
    fn provider_title(provider: Provider) -> UiNode {
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                Self::title_node(provider.name),
                note_text(provider.session_window, FONT_SECONDARY_MIN_DIP, false),
                UiNode::Spacer,
            ],
        }
    }

    /// 不帶標籤的進度條；沒有數值時不畫（空條會被看成剩 0%）。
    fn plain_bar(metric: Option<(u8, SemanticColor)>) -> Option<UiNode> {
        metric.map(|(value, color)| UiNode::ProgressBar {
            label: String::new(),
            ratio: (f32::from(value) / 100.0).clamp(0.0, 1.0),
            value_text: String::new(),
            color,
        })
    }

    /// 一行每週額度（如 `每週剩餘 71%`）：平時主色，剩餘偏低時改用警示色，沒有數值時為破折號。
    fn weekly_line(&self, metric: Option<(u8, SemanticColor)>, size: f32) -> UiNode {
        let (value, color) = Self::value_text(metric);
        Self::info(format!("{} {value}", self.weekly_label()), size, color)
    }

    /// 這個服務是否要顯示每週額度與重置時間（官方沒有這些欄位的服務不留破折號）。
    const fn shows_windows(provider: Provider, quota: &LiveQuota) -> bool {
        provider.has_windows || quota.weekly_used_pct.is_some()
    }

    /// 大數字下方的說明：重置倒數；資料過期時改為上次結果的說明。
    fn session_note(provider: Provider, quota: &LiveQuota, stale: bool, ts: u64) -> String {
        if stale {
            Self::STALE_NOTE.to_string()
        } else if !provider.has_windows && quota.session_reset_s.is_none() {
            "帳戶點數額度".to_string()
        } else {
            Self::reset_phrase(quota.session_reset_s, ts)
                .unwrap_or_else(|| Self::NO_RESET.to_string())
        }
    }

    /// 窄欄版的 [`Self::session_note`]。
    fn short_session_note(provider: Provider, quota: &LiveQuota, stale: bool, ts: u64) -> String {
        if stale {
            Self::STALE_NOTE_SHORT.to_string()
        } else if !provider.has_windows && quota.session_reset_s.is_none() {
            "帳戶點數".to_string()
        } else {
            Self::short_reset_phrase(quota.session_reset_s, ts)
                .unwrap_or_else(|| "重置時間 —".to_string())
        }
    }

    fn weekly_note(quota: &LiveQuota, ts: u64) -> String {
        Self::reset_phrase(quota.weekly_reset_s, ts).unwrap_or_else(|| Self::NO_RESET.to_string())
    }

    /// 清單列右側的「›」（登入）或重新整理（重試）圖示鈕，平時不畫底色；同步中沒有動作。
    fn row_action(provider: Provider, shown: Shown) -> Option<UiNode> {
        let (action_id, icon) = match shown {
            Shown::SignedOut => (provider.login_action, "chevron_right:plain"),
            Shown::Failed => ("fetch_now", "refresh:plain"),
            Shown::Data { .. } | Shown::Syncing => return None,
        };
        Some(
            UiNode::Button {
                action_id: action_id.to_string(),
                label: String::new(),
                icon: Some(icon.to_string()),
            }
            .with_size_hint(ROW_BUTTON_DIP)
            .with_width(ROW_BUTTON_DIP),
        )
    }

    /// 沒有資料的服務：一列「名稱 …… 狀態 ›」；`note` 為 `None` 時顯示完整狀態。
    fn quiet_row(idx: usize, shown: Shown, note: Option<&str>) -> UiNode {
        let provider = PROVIDERS[idx];
        let mut children = vec![
            Self::title_node(provider.name),
            UiNode::Spacer,
            note_text(
                note.unwrap_or(Self::state_message(shown).0),
                FONT_SECONDARY_MIN_DIP,
                false,
            ),
        ];
        children.extend(Self::row_action(provider, shown));
        UiNode::HStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: 0.0,
            children,
        }
    }

    /// 兩行式的安靜列：名稱在上、狀態在下，右側有「›」。
    fn quiet_block(idx: usize, shown: Shown) -> UiNode {
        let provider = PROVIDERS[idx];
        let text = UiNode::VStack {
            gap: 1.0,
            padding: 0.0,
            children: vec![
                Self::title_node(provider.name),
                note_text(Self::state_message(shown).0, FONT_SECONDARY_MIN_DIP, false),
            ],
        };
        let mut children = vec![text, UiNode::Spacer];
        children.extend(Self::row_action(provider, shown));
        UiNode::HStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: 0.0,
            children,
        }
    }

    /// 窄格版的安靜列（三格並排約 93 DIP 寬）：名稱獨佔一行，「›」緊接在下一行的狀態之後。
    fn quiet_cell(idx: usize, shown: Shown) -> UiNode {
        let provider = PROVIDERS[idx];
        let state = if shown == Shown::Failed {
            "無法取得"
        } else {
            Self::state_message(shown).0
        };
        let mut children = vec![note_text(state, FONT_SECONDARY_MIN_DIP, false)];
        children.extend(Self::row_action(provider, shown));
        children.push(UiNode::Spacer);
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                Self::title_node(provider.name),
                UiNode::HStack {
                    gap: 0.0,
                    padding: 0.0,
                    children,
                },
            ],
        }
    }

    /// 沒有資料的服務清單，列與列之間以細分隔線區隔。
    fn quiet_list(&self, rest: &[usize]) -> Vec<UiNode> {
        separated(
            rest.iter()
                .map(|&idx| Self::quiet_row(idx, self.shown(idx), None))
                .collect(),
        )
    }

    fn headline(content: &str, size: f32) -> UiNode {
        UiNode::Text {
            content: content.to_string(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 沒有啟用任何服務時的卡面。
    fn empty_card() -> UiNode {
        UiNode::VStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![
                Self::title_node(OVERVIEW_TITLE),
                UiNode::Spacer,
                Self::headline("未選擇任何服務", 15.0),
                note_text("請在設定中啟用服務", FONT_SECONDARY_MIN_DIP, false),
                UiNode::Spacer,
            ],
        }
    }

    /// 所有服務都沒有資料時的整體狀態：有服務尚未登入時以登入引導為主，其次是取得失敗。
    fn overall_state(&self, rest: &[usize]) -> Shown {
        let any = |wanted: Shown| rest.iter().any(|&idx| self.shown(idx) == wanted);
        if any(Shown::SignedOut) {
            Shown::SignedOut
        } else if any(Shown::Failed) {
            Shown::Failed
        } else {
            Shown::Syncing
        }
    }

    /// 較大的卡片上沒有任何服務有資料：狀態標題與說明，加上每個服務一列。
    fn render_no_data(&self, rest: &[usize], size: WidgetSize) -> UiNode {
        let (title, detail) = Self::state_message(self.overall_state(rest));
        let rows = separated(
            rest.iter()
                .map(|&idx| {
                    let shown = self.shown(idx);
                    let note = match shown {
                        Shown::SignedOut => Some("登入"),
                        Shown::Failed => Some("重試"),
                        Shown::Data { .. } | Shown::Syncing => None,
                    };
                    Self::quiet_row(idx, shown, note)
                })
                .collect(),
        );
        let (title_size, detail_size) = if size == WidgetSize::Medium4x2 {
            (15.0, FONT_SECONDARY_MIN_DIP)
        } else {
            (20.0, FONT_BODY_MIN_DIP)
        };
        let intro = vec![
            Self::title_node(OVERVIEW_TITLE),
            UiNode::Spacer,
            Self::headline(title, title_size),
            note_text(detail, detail_size, false),
            UiNode::Spacer,
        ];
        if size == WidgetSize::Large4x4 {
            let mut children = intro;
            children.push(UiNode::divider());
            children.extend(rows);
            return UiNode::VStack {
                gap: CARD_GAP_COMPACT_DIP,
                padding: CARD_PADDING_DIP,
                children,
            };
        }
        let stack = |gap: f32, children: Vec<UiNode>| {
            UiNode::VStack {
                gap,
                padding: 0.0,
                children,
            }
            .with_flex_share(1.0)
        };
        let mut list = vec![UiNode::Spacer];
        list.extend(rows);
        list.push(UiNode::Spacer);
        let row_gap = if size == WidgetSize::Medium4x2 {
            2.0
        } else {
            CARD_GAP_DIP
        };
        UiNode::HStack {
            gap: COLUMN_GAP,
            padding: CARD_PADDING_DIP,
            children: vec![stack(CARD_GAP_TIGHT_DIP, intro), stack(row_gap, list)],
        }
    }

    /// 2×2：單一服務的大數字、進度條與重置倒數，底部一行每週額度。
    fn render_small(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.shown(idx);
        let mut title = vec![Self::title_node(provider.name)];
        if matches!(shown, Shown::Data { .. }) && provider.has_windows {
            title.push(note_text(
                provider.session_window,
                FONT_SECONDARY_MIN_DIP,
                false,
            ));
        }
        title.push(UiNode::Spacer);
        if self.has_switch() {
            title.push(Self::next_button());
        }
        let mut children = vec![UiNode::HStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: 0.0,
            children: title,
        }];
        match shown {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                children.push(self.hero_with_word(sess, 32.0));
                children.extend(Self::plain_bar(sess));
                children.push(Self::info(
                    Self::session_note(provider, &quota, stale, ts),
                    FONT_SECONDARY_MIN_DIP,
                    SemanticColor::Secondary,
                ));
                children.push(UiNode::Spacer);
                if Self::shows_windows(provider, &quota) {
                    children.push(
                        self.weekly_line(
                            self.metric(quota.weekly_used_pct),
                            FONT_SECONDARY_MIN_DIP,
                        ),
                    );
                }
            }
            other => {
                let (headline, detail) = Self::state_message(other);
                children.extend([
                    UiNode::Spacer,
                    Self::headline(headline, 15.0),
                    note_text(detail, FONT_SECONDARY_MIN_DIP, false),
                    UiNode::Spacer,
                ]);
                let button = match other {
                    Shown::SignedOut => Some((provider.login_action, "登入")),
                    Shown::Failed => Some(("fetch_now", "重試")),
                    Shown::Data { .. } | Shown::Syncing => None,
                };
                children.extend(button.map(|(action_id, label)| UiNode::Button {
                    action_id: action_id.to_string(),
                    label: label.to_string(),
                    icon: None,
                }));
            }
        }
        UiNode::VStack {
            gap: 1.0,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 4×2：最多三欄等寬。有資料的服務各佔一欄，其餘服務收在最後一欄的安靜清單；
    /// 三欄放不下所有已啟用的服務時改為 2×2 四格，任何服務都不會被略過。
    fn render_medium(&self, data: &[usize], rest: &[usize], ts: u64) -> UiNode {
        if data.len() > 3 || (data.len() == 3 && !rest.is_empty()) {
            let cells: Vec<usize> = data.iter().chain(rest).copied().collect();
            return UiNode::VStack {
                gap: CARD_GAP_DIP,
                padding: CARD_PADDING_DIP,
                children: cells
                    .chunks(2)
                    .map(|pair| UiNode::HStack {
                        gap: COLUMN_GAP,
                        padding: 0.0,
                        children: pair
                            .iter()
                            .map(|&idx| self.medium_cell(idx, ts).with_flex_share(1.0))
                            .collect(),
                    })
                    .collect(),
            };
        }
        let with_rest = !rest.is_empty();
        let narrow = data.len() + usize::from(with_rest) > 2;
        let mut columns: Vec<UiNode> = data
            .iter()
            .map(|&idx| self.medium_column(idx, narrow, ts).with_flex_share(1.0))
            .collect();
        if with_rest {
            let rows = rest
                .iter()
                .map(|&idx| {
                    if narrow {
                        Self::quiet_cell(idx, self.shown(idx))
                    } else {
                        Self::quiet_block(idx, self.shown(idx))
                    }
                })
                .collect();
            columns.push(
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: spread(rows),
                }
                .with_flex_share(1.0),
            );
        }
        UiNode::HStack {
            gap: if narrow { CARD_GAP_DIP } else { COLUMN_GAP },
            padding: CARD_PADDING_DIP,
            children: columns,
        }
    }

    /// 4×2 單一服務欄：名稱、大數字、進度條與重置倒數，底部一行每週額度。
    fn medium_column(&self, idx: usize, narrow: bool, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let Shown::Data { quota, stale } = self.shown(idx) else {
            return Self::quiet_block(idx, self.shown(idx));
        };
        let sess = self.metric(quota.session_used_pct);
        let title = if narrow && !provider.has_windows {
            Self::title_node(provider.name)
        } else {
            Self::provider_title(provider)
        };
        // 窄欄的字級以「100% 剩餘」放得下為準：每一欄都寫明指標，數字也一樣大
        let hero_size = if narrow {
            NARROW_HERO_SIZE
        } else {
            MEDIUM_HERO_SIZE
        };
        let hero = self.hero_with_word(sess, hero_size);
        let note = if narrow {
            Self::short_session_note(provider, &quota, stale, ts)
        } else {
            Self::session_note(provider, &quota, stale, ts)
        };
        let mut children = vec![title, UiNode::Spacer, hero];
        children.extend(Self::plain_bar(sess));
        children.push(Self::info(
            note,
            FONT_SECONDARY_MIN_DIP,
            SemanticColor::Secondary,
        ));
        children.push(UiNode::Spacer);
        if Self::shows_windows(provider, &quota) {
            children
                .push(self.weekly_line(self.metric(quota.weekly_used_pct), FONT_SECONDARY_MIN_DIP));
        }
        UiNode::VStack {
            gap: 1.0,
            padding: 0.0,
            children,
        }
    }

    /// 4×2 四格版面的一格：名稱與重置倒數（或「上次結果」），其下每個額度一列
    /// （見 [`Self::quota_row`]）。沒有資料的服務是名稱與狀態。
    fn medium_cell(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let Shown::Data { quota, stale } = self.shown(idx) else {
            return UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![Self::quiet_block(idx, self.shown(idx))],
            };
        };
        let mut children = vec![
            Self::spread_row(
                Self::title_node(provider.name),
                note_text(
                    Self::short_session_note(provider, &quota, stale, ts),
                    FONT_SECONDARY_MIN_DIP,
                    true,
                ),
            ),
            self.quota_row(provider.session_window, self.metric(quota.session_used_pct)),
        ];
        if Self::shows_windows(provider, &quota) {
            children.push(self.quota_row("每週", self.metric(quota.weekly_used_pct)));
        }
        UiNode::VStack {
            gap: 1.0,
            padding: 0.0,
            children,
        }
    }

    /// 四格版面的一列額度：時段名稱、進度條、指標與數值（例：`5 小時 ▬▬▬ 剩餘 58%`）。
    /// 名稱與數值欄寬固定，各列的進度條等長對齊；沒有數值時不畫進度條。
    fn quota_row(&self, window: &str, metric: Option<(u8, SemanticColor)>) -> UiNode {
        let (value, color) = Self::value_text(metric);
        let bar = Self::plain_bar(metric).map_or(UiNode::Spacer, |bar| bar.with_flex_share(1.0));
        UiNode::HStack {
            gap: CARD_GAP_TIGHT_DIP,
            padding: 0.0,
            children: vec![
                note_text(window, FONT_SECONDARY_MIN_DIP, false).with_width(CELL_WINDOW_WIDTH),
                bar,
                UiNode::HStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        Self::info(
                            format!("{} {value}", self.metric_word()),
                            FONT_SECONDARY_MIN_DIP,
                            color,
                        ),
                    ],
                }
                .with_width(CELL_VALUE_WIDTH),
            ],
        }
    }

    /// 4×4：一個服務有資料時是完整的直欄（短時段與每週各有大數字）；兩個以上時各服務一組
    /// 上下堆疊，數量越多每組越精簡。沒有資料的服務並排收在底部一列，不各自佔掉一大列。
    fn render_large(&self, data: &[usize], rest: &[usize], ts: u64) -> UiNode {
        // 主體取得頁尾以外的全部高度
        let body = if let [only] = data {
            self.tall_column(*only, 48.0, ts)
        } else {
            let density = match (data.len(), rest.is_empty()) {
                (0..=2, true) => Density::Roomy,
                (0..=2, false) => Density::Full,
                (3, true) => Density::WeeklyLine,
                _ => Density::Compact,
            };
            let groups = data
                .iter()
                .map(|&idx| self.group(idx, density, ts))
                .collect();
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: spread(separated(groups)),
            }
        };
        let mut children = vec![body];
        if !rest.is_empty() {
            children.push(UiNode::divider());
            children.push(self.quiet_footer(rest));
        }
        UiNode::VStack {
            gap: CARD_GAP_COMPACT_DIP,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 4×4 底部的其他服務：一個時為單列，兩三個時並排等寬。
    fn quiet_footer(&self, rest: &[usize]) -> UiNode {
        if let [only] = rest {
            return Self::quiet_row(*only, self.shown(*only), None);
        }
        let cells = rest.iter().map(|&idx| {
            let cell = if rest.len() > 2 {
                Self::quiet_cell(idx, self.shown(idx))
            } else {
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![Self::quiet_block(idx, self.shown(idx))],
                }
            };
            cell.with_flex_share(1.0)
        });
        UiNode::HStack {
            gap: CARD_GAP_DIP,
            padding: 0.0,
            children: cells.collect(),
        }
    }

    /// 橫排版面的服務組：標題列右側是重置倒數、大數字，之後依密度顯示每週額度。
    fn group(&self, idx: usize, density: Density, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let Shown::Data { quota, stale } = self.shown(idx) else {
            return Self::quiet_row(idx, self.shown(idx), None);
        };
        let sess = self.metric(quota.session_used_pct);
        let week = self.metric(quota.weekly_used_pct);
        let windows = Self::shows_windows(provider, &quota);
        let note = Self::info(
            Self::session_note(provider, &quota, stale, ts),
            FONT_SECONDARY_MIN_DIP,
            SemanticColor::Secondary,
        );
        let mut header = vec![Self::title_node(provider.name)];
        if provider.has_windows {
            header.push(note_text(
                provider.session_window,
                FONT_SECONDARY_MIN_DIP,
                false,
            ));
        }
        header.extend([UiNode::Spacer, note]);
        let hero_size = match density {
            Density::Roomy => 40.0,
            Density::Full => 28.0,
            Density::WeeklyLine => 24.0,
            Density::Compact => 22.0,
        };
        let hero = if density == Density::Compact && windows {
            Self::spread_row(
                self.hero_with_word(sess, hero_size),
                self.weekly_line(week, FONT_SECONDARY_MIN_DIP),
            )
        } else {
            self.hero_with_word(sess, hero_size)
        };
        let mut children = vec![
            UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: header,
            },
            hero,
        ];
        children.extend(Self::plain_bar(sess));
        if windows && density != Density::Compact {
            children.push(Self::spread_row(
                self.weekly_line(week, FONT_SECONDARY_MIN_DIP),
                Self::info(
                    Self::weekly_note(&quota, ts),
                    FONT_SECONDARY_MIN_DIP,
                    SemanticColor::Secondary,
                ),
            ));
            if matches!(density, Density::Roomy | Density::Full) {
                children.extend(Self::plain_bar(week));
            }
        }
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children,
        }
    }

    /// 6×4：三格以內為等高直欄（沒有資料的服務合為一格清單），四格時排成 2×2。
    fn render_xlarge(&self, data: &[usize], rest: &[usize], ts: u64) -> UiNode {
        let cells = data.len() + usize::from(!rest.is_empty());
        if cells <= 3 {
            let hero = if cells <= 2 { 48.0 } else { 36.0 };
            let mut children = Vec::with_capacity(5);
            for &idx in data {
                if !children.is_empty() {
                    children.push(UiNode::v_divider());
                }
                children.push(self.tall_column(idx, hero, ts).with_flex_share(1.0));
            }
            if !rest.is_empty() {
                children.push(UiNode::v_divider());
                // 列與分隔線之間均分剩餘高度，清單填滿整欄
                let mut list = vec![Self::title_node("其他服務"), UiNode::Spacer];
                list.extend(spread(separated(
                    rest.iter()
                        .map(|&idx| Self::quiet_block(idx, self.shown(idx)))
                        .collect(),
                )));
                list.push(UiNode::Spacer);
                children.push(
                    UiNode::VStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: list,
                    }
                    .with_flex_share(1.0),
                );
            }
            return UiNode::HStack {
                gap: if cells <= 2 { COLUMN_GAP } else { 14.0 },
                padding: CARD_PADDING_DIP,
                children,
            };
        }
        let mut quadrants: Vec<UiNode> = data
            .iter()
            .map(|&idx| self.group(idx, Density::Roomy, ts))
            .collect();
        if !rest.is_empty() {
            quadrants.push(UiNode::VStack {
                gap: CARD_GAP_COMPACT_DIP,
                padding: 0.0,
                children: self.quiet_list(rest),
            });
        }
        let mut rows = Vec::with_capacity(3);
        let mut cells = quadrants.into_iter();
        while let Some(left) = cells.next() {
            if !rows.is_empty() {
                rows.push(UiNode::divider());
            }
            let right = cells.next().unwrap_or(UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: Vec::new(),
            });
            rows.push(UiNode::HStack {
                gap: COLUMN_GAP,
                padding: 0.0,
                children: vec![
                    left.with_flex_share(1.0),
                    UiNode::v_divider(),
                    right.with_flex_share(1.0),
                ],
            });
        }
        UiNode::VStack {
            gap: CARD_GAP_DIP,
            padding: CARD_PADDING_DIP,
            children: rows,
        }
    }

    /// 單一服務的完整直欄：上半是短時段額度，下半是每週額度，各有進度條與重置倒數。
    fn tall_column(&self, idx: usize, hero_size: f32, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let Shown::Data { quota, stale } = self.shown(idx) else {
            return Self::quiet_block(idx, self.shown(idx));
        };
        let sess = self.metric(quota.session_used_pct);
        let week = self.metric(quota.weekly_used_pct);
        let mut children = vec![
            Self::provider_title(provider),
            UiNode::Spacer,
            self.hero_with_word(sess, hero_size),
        ];
        children.extend(Self::plain_bar(sess));
        children.push(Self::info(
            Self::session_note(provider, &quota, stale, ts),
            FONT_BODY_MIN_DIP,
            SemanticColor::Secondary,
        ));
        children.push(UiNode::Spacer);
        if Self::shows_windows(provider, &quota) {
            children.push(note_text("每週", FONT_SECONDARY_MIN_DIP, false));
            children.push(self.hero_with_word(week, WEEKLY_HERO_SIZE));
            children.extend(Self::plain_bar(week));
            children.push(Self::info(
                Self::weekly_note(&quota, ts),
                FONT_BODY_MIN_DIP,
                SemanticColor::Secondary,
            ));
        }
        UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children,
        }
    }

    fn request_fetch(&mut self) {
        if self.preview {
            return;
        }
        self.last_fetch_request_ms = self.last_timestamp_ms.max(1);
        let _ = host_open_uri("deskkit-action://ai/fetch");
    }
}

/// 讀者會看的小字（狀態、視窗名稱、指標名稱）：次要色而非更淡的三級色，淺色主題下也清楚。
fn note_text(content: impl Into<String>, size: f32, tabular_nums: bool) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight: 500,
        color: SemanticColor::Secondary,
        tabular_nums,
        ellipsis: true,
    }
}

/// 服務組的精簡程度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Density {
    /// 同 [`Density::Full`]，大數字更大
    Roomy,
    /// 每週額度有自己的進度條
    Full,
    /// 每週額度只有一行文字與重置倒數
    WeeklyLine,
    /// 每週額度與大數字同列
    Compact,
}

/// 在各節點之間插入彈性間隔：首尾貼齊上下緣，剩餘高度平均分到各節點之間。
fn spread(nodes: Vec<UiNode>) -> Vec<UiNode> {
    intersperse(nodes, || UiNode::Spacer)
}

/// 在各節點之間插入細分隔線。
fn separated(nodes: Vec<UiNode>) -> Vec<UiNode> {
    intersperse(nodes, UiNode::divider)
}

fn intersperse(nodes: Vec<UiNode>, separator: impl Fn() -> UiNode) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(nodes.len() * 2);
    for node in nodes {
        if !out.is_empty() {
            out.push(separator());
        }
        out.push(node);
    }
    out
}

/// 並列兩欄之間的距離 (DIP)。
const COLUMN_GAP: f32 = 20.0;
/// 四格版面時段名稱欄的寬度 (DIP)：放得下「5 小時」。
const CELL_WINDOW_WIDTH: f32 = 36.0;
/// 四格版面數值欄的寬度 (DIP)：放得下「剩餘 100%」。
const CELL_VALUE_WIDTH: f32 = 60.0;
/// 清單列與標題列圖示鈕的高度 (DIP)。
const ROW_BUTTON_DIP: f32 = 24.0;
/// 直欄下半每週額度的字級 (DIP)。
const WEEKLY_HERO_SIZE: f32 = 24.0;
/// 4×2 並列欄大數字字級 (DIP)。
const MEDIUM_HERO_SIZE: f32 = 28.0;
/// 4×2 三欄並列時的大數字字級 (DIP)。
const NARROW_HERO_SIZE: f32 = 24.0;
/// 大數字後指標名稱（「剩餘」／「已用」）的字級 (DIP)。
const METRIC_WORD_SIZE: f32 = 13.0;

/// 指標名稱上方墊高用空白文字的字級：使 [`METRIC_WORD_SIZE`] 的小字基線與 `hero_size` 大數字的基線對齊。
///
/// 橫列內的子節點垂直置中；以行高約 1.33 倍字級、基線約在 1.08 倍字級處估算，
/// 墊高量為 `0.83 ×（大字級 − 小字級）`，換算成空白文字字級再除以行高倍數。
fn baseline_pad_size(hero_size: f32) -> f32 {
    ((hero_size - METRIC_WORD_SIZE) * 0.62).max(1.0)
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
        if !self.preview && self.enabled_indices().next().is_some() {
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
            // 只在至少一個顯示中的服務有未過期的重置時間時才要求重繪：
            // 否則卡面只有常數文字（「重置時間未提供」之類），每分鐘重繪是浪費
            self.enabled_indices().any(|idx| {
                matches!(
                    self.shown(idx),
                    Shown::Data {
                        quota,
                        stale: false
                    } if quota.session_reset_s.is_some() || quota.weekly_reset_s.is_some()
                )
            })
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        // 登入後預覽只是示意：不開啟登入頁、不登出、不同步
        if self.preview && action_id != "next_provider" {
            return false;
        }
        match action_id {
            "next_provider" => {
                let next = (1..=PROVIDER_COUNT)
                    .map(|step| (self.active_idx + step) % PROVIDER_COUNT)
                    .find(|idx| self.enabled[*idx]);
                match next {
                    Some(idx) if idx != self.active_idx => {
                        self.active_idx = idx;
                        true
                    }
                    _ => false,
                }
            }
            "login_codex" => {
                let _ = host_open_uri("deskkit-action://ai/login?codex");
                false
            }
            "login_claude" => {
                let _ = host_open_uri("deskkit-action://ai/login?claude");
                false
            }
            "login_gemini" => {
                let _ = host_open_uri("deskkit-action://ai/login?gemini");
                false
            }
            "login_openrouter" => {
                let _ = host_open_uri("deskkit-action://ai/login?openrouter");
                false
            }
            "fetch_now" => {
                self.request_fetch();
                false
            }
            "logout_all" => {
                let _ = host_open_uri("deskkit-action://ai/logout?all");
                false
            }
            _ => false,
        }
    }

    /// 只有彈性間隔、含彈性間隔的直欄與並列多欄的橫列會伸展：文字列、服務組與 4×4 頁尾
    /// 一律只取內容高度，剩餘高度全部留給 [`UiNode::Spacer`]。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let root = flat.first().map(|n| n.id);
        let is_stack = |id: Option<u32>| {
            flat.iter()
                .any(|n| Some(n.id) == id && matches!(n.kind, FlatNodeKind::VStack))
        };
        let fixed: Vec<u32> = flat
            .iter()
            .filter(|n| match n.kind {
                FlatNodeKind::VStack => {
                    is_stack(n.parent)
                        && !flat.iter().any(|c| {
                            c.parent == Some(n.id) && matches!(c.kind, FlatNodeKind::Spacer)
                        })
                }
                FlatNodeKind::HStack => {
                    (ctx.size == WidgetSize::Large4x4 && n.parent == root)
                        || flat.iter().any(|c| {
                            c.parent == Some(n.id)
                                && matches!(
                                    c.kind,
                                    FlatNodeKind::Text { .. } | FlatNodeKind::Spacer
                                )
                        })
                }
                _ => false,
            })
            .map(|n| n.id)
            .collect();
        for node in flat.iter_mut().filter(|n| fixed.contains(&n.id)) {
            node.style.flex_grow = 0.0;
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let ts = if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        if self.enabled_indices().next().is_none() {
            return Self::empty_card();
        }
        let (data, rest) = self.split_indices();
        if ctx.size == WidgetSize::Small2x2 {
            let active = self.nearest_enabled(self.active_idx);
            // 預覽沒有提供這個服務的示意資料時，改顯示第一個有資料的服務
            let idx = match data.first() {
                Some(&first) if self.preview && !data.contains(&active) => first,
                _ => active,
            };
            return self.render_small(idx, ts);
        }
        if data.is_empty() {
            return self.render_no_data(&rest, ctx.size);
        }
        match ctx.size {
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => self.render_medium(&data, &rest, ts),
            WidgetSize::Large4x4 => self.render_large(&data, &rest, ts),
            WidgetSize::XLarge6x4 => self.render_xlarge(&data, &rest, ts),
        }
    }
}

deskkit_sdk::export_widget!(AiUsageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    /// 2026-12-27 左右的固定時間（毫秒），測試用。
    const NOW_MS: u64 = 1_767_000_000_000;
    const NOW_S: u64 = NOW_MS / 1_000;

    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

    fn flat_for(w: &AiUsageWidget, size: WidgetSize) -> Vec<FlatUiNode> {
        let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        ctx.timestamp_ms = NOW_MS;
        w.on_render_flat(&ctx)
    }

    fn texts(flat: &[FlatUiNode]) -> Vec<String> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    fn has_text(flat: &[FlatUiNode], wanted: &str) -> bool {
        texts(flat).iter().any(|t| t == wanted)
    }

    fn buttons(flat: &[FlatUiNode]) -> Vec<(String, String)> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Button {
                    action_id, label, ..
                } => Some((action_id.clone(), label.clone())),
                _ => None,
            })
            .collect()
    }

    fn bars(flat: &[FlatUiNode]) -> Vec<(String, String, SemanticColor)> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar {
                    label,
                    value_text,
                    color,
                    ..
                } => Some((label.clone(), value_text.clone(), *color)),
                _ => None,
            })
            .collect()
    }

    /// Codex 已登入：5 小時已用 42%（2 小時 6 分後重置）、每週已用 29%（3 天 11 小時後重置）。
    fn signed_in_codex() -> String {
        format!(
            "ai_live_state = v1|ok|{NOW_S}|codex,ok,42,29,{},{}|claude,signed_out,,,,",
            NOW_S + 2 * 3_600 + 6 * 60,
            NOW_S + 3 * 86_400 + 11 * 3_600
        )
    }

    /// 三個服務都已登入：Codex 58%/71%、Claude 50%/90%、Gemini 5%/10%，各有官方重置時間。
    fn three_signed_in() -> String {
        format!(
            "ai_live_state = v1|ok|{NOW_S}|codex,ok,42,29,{a},{b}|claude,ok,50,10,{c},{d}|gemini,ok,95,90,{e},{f}",
            a = NOW_S + 7_200,
            b = NOW_S + 259_200,
            c = NOW_S + 3_600,
            d = NOW_S + 432_000,
            e = NOW_S + 600,
            f = NOW_S + 86_400
        )
    }

    #[test]
    fn sync_result_with_unchanged_settings_keeps_the_provider_picked_on_the_card() {
        let saved =
            "active_provider = codex\nview_mode = focus\nshow_codex = true\nshow_claude = true";
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(saved).is_ok());
        assert_eq!(w.active_idx, 0);
        // 卡片上切到 Claude
        assert!(w.on_action("next_provider"));
        assert_eq!(w.active_idx, 1);
        // 背景同步結果寫回 ai_live_state：宿主推送完整設定，active_provider 仍是舊值
        let with_sync = format!("{saved}\n{}", signed_in_codex());
        assert!(w.on_config_changed(&with_sync).is_ok());
        assert_eq!(w.active_idx, 1, "內容不變的設定不能把卡片切到的服務改回去");
        // 同步結果確實套用了
        assert_eq!(w.live[0].session_used_pct, Some(42));
        // 使用者在管理中心真的改了服務：套用
        let changed = format!(
            "active_provider = claude\nview_mode = focus\nshow_codex = true\nshow_claude = true\n{}",
            signed_in_codex()
        );
        assert!(w.on_config_changed(&changed).is_ok());
        assert_eq!(w.active_idx, 1);
        let back = changed.replace("active_provider = claude", "active_provider = codex");
        assert!(w.on_config_changed(&back).is_ok());
        assert_eq!(w.active_idx, 0);
    }

    #[test]
    fn nothing_is_shown_before_official_data_arrives() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init("").is_ok());
        // 第一次喚醒就要求宿主向官方同步
        let _ = w.on_wakeup(NOW_MS);
        assert_eq!(w.last_fetch_request_ms, NOW_MS);
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            // 沒有任何百分比數字，也沒有進度條數值
            assert!(
                texts(&flat).iter().all(|t| !t.contains('%')),
                "{size:?}: {:?}",
                texts(&flat)
            );
            assert!(bars(&flat).iter().all(|(_, value, _)| !value.contains('%')));
            assert!(has_text(&flat, "同步中…"), "{size:?}");
        }
    }

    #[test]
    fn legacy_manual_usage_keys_are_ignored() {
        // 舊版設定檔殘留的手動數值與已移除的開關不再有任何作用
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init(
                "codex_session = 92\ncodex_weekly = 40\nclaude_pct = 10\nreset_hours = 3\n\
                 account_sync = off\nsync_codex = false"
            )
            .is_ok()
        );
        assert_eq!(w.shown(0), Shown::Syncing);
        assert_eq!(w.shown(1), Shown::Syncing);
        assert!(w.enabled[0]);
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(texts(&flat).iter().all(|t| !t.contains('%')));
        // 已移除的動作不再受理
        assert!(!w.on_action("reset_cycle"));
        assert!(!w.on_action("sync_local"));
    }

    #[test]
    fn signed_out_shows_login_guidance_with_a_login_button() {
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init("ai_live_state = v1|ok|1|codex,signed_out,,,,|claude,signed_out,,,,")
                .is_ok()
        );
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            assert!(has_text(&flat, "尚未登入"), "{size:?}");
            // 2×2 是一顆「登入」鈕；較大的卡片每個服務一列，右側只有不畫底色的「›」
            let label = if size == WidgetSize::Small2x2 {
                "登入"
            } else {
                ""
            };
            assert!(
                buttons(&flat).contains(&("login_codex".to_string(), label.to_string())),
                "{size:?}: {:?}",
                buttons(&flat)
            );
            assert!(texts(&flat).iter().all(|t| !t.contains('%')), "{size:?}");
        }
        // 切到 Claude：按鈕換成 Claude 的登入
        assert!(w.on_action("next_provider"));
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert!(
            buttons(&flat)
                .iter()
                .any(|(action, label)| action == "login_claude" && label == "登入")
        );
    }

    #[test]
    fn signed_in_shows_official_used_remaining_and_reset_time() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        let _ = w.on_wakeup(NOW_MS);

        // 4×2：Codex 欄是大數字「58% 剩餘」、進度條、重置倒數與每週剩餘一行；
        // 未登入的 Claude 與同步中的服務在右欄只有狀態文字
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_hero_word(&flat, "58%", "剩餘");
        for name in ["Codex", "Claude", "Gemini", "OpenRouter"] {
            assert!(has_text(&flat, name), "{name}");
        }
        assert!(has_text(&flat, "每週剩餘 71%"));
        assert!(has_text(&flat, "2 小時 06 分後重置"));
        let b = bars(&flat);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0.is_empty() && b[0].2 == SemanticColor::Accent);
        assert!(has_text(&flat, "尚未登入"));
        assert!(has_text(&flat, "同步中…"));
        assert!(buttons(&flat).contains(&("login_claude".to_string(), String::new())));
        // 4×2 以上是並列／堆疊版面，沒有切換鈕
        assert!(buttons(&flat).iter().all(|(a, _)| a != "next_provider"));

        // 2×2：大數字正下方是 5 小時額度自己的進度條（58%），每週額度只剩一行文字
        let small = flat_for(&w, WidgetSize::Small2x2);
        assert_hero_word(&small, "58%", "剩餘");
        assert!(has_text(&small, "5 小時"));
        assert!(has_text(&small, "2 小時 06 分後重置"));
        assert!(has_text(&small, "每週剩餘 71%"));
        let small_bars: Vec<(String, f32)> = small
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { label, ratio, .. } => Some((label.clone(), *ratio)),
                _ => None,
            })
            .collect();
        assert_eq!(small_bars.len(), 1, "{small_bars:?}");
        assert!(small_bars[0].0.is_empty() && (small_bars[0].1 - 0.58).abs() < 1e-4);
        // 進度條緊接在大數字那一列之後
        let hero_row = small
            .iter()
            .position(|n| {
                matches!(&n.kind, FlatNodeKind::HStack) && small.iter().any(|c| {
                    c.parent == Some(n.id)
                        && matches!(&c.kind, FlatNodeKind::Text { content, .. } if content == "58%")
                })
            })
            .and_then(|i| small.get(i).map(|n| n.id));
        let next_sibling = small
            .iter()
            .filter(|n| n.parent == Some(0))
            .skip_while(|n| Some(n.id) != hero_row)
            .nth(1);
        assert!(next_sibling.is_some_and(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. })));

        // 4×4：Codex 組有大數字、名稱、兩個視窗的重置倒數與進度條
        let large = flat_for(&w, WidgetSize::Large4x4);
        assert_hero_word(&large, "58%", "剩餘");
        assert!(has_text(&large, "Codex"));
        assert!(has_text(&large, "2 小時 06 分後重置"));
        assert!(has_text(&large, "3 天 11 小時後重置"));
        // 只有它有資料：每週額度也是大數字
        assert!(has_text(&large, "每週"));
        assert!(has_text(&large, "71%"));
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { ratio, .. } if (ratio - 0.71).abs() < 1e-4
        )));
        // 其他服務（Claude 未登入）各佔一列
        assert!(has_text(&large, "Claude"));
        assert!(has_text(&large, "尚未登入"));
        // 任何尺寸都不再並列「已用 N%」
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            assert!(
                texts(&flat)
                    .iter()
                    .chain(bars(&flat).iter().map(|(label, _, _)| label))
                    .all(|t| !t.contains("已用")),
                "{size:?}"
            );
        }

        // 「已使用」閱讀模式：整張卡改為「已用」語意（同樣不並列剩餘）
        assert!(
            w.on_config_changed(&format!("metric_mode = used\n{}", signed_in_codex()))
                .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_hero_word(&flat, "42%", "已用");
        assert!(has_text(&flat, "每週已用 29%"));
        assert!(texts(&flat).iter().all(|t| !t.contains("剩餘")));
    }

    /// 大數字與指標名稱同在一列：數字之後緊接 13 DIP 次要色的指標名稱。
    fn assert_hero_word(flat: &[FlatUiNode], number: &str, word: &str) {
        let hero = flat.iter().find(|n| {
            matches!(&n.kind, FlatNodeKind::Text { content, size, .. }
                if content == number && *size >= 18.0)
        });
        let row = hero.and_then(|n| n.parent);
        let in_row: Vec<&FlatUiNode> = flat
            .iter()
            .filter(|n| {
                n.parent == row
                    || flat
                        .iter()
                        .any(|p| p.parent == row && n.parent == Some(p.id))
            })
            .collect();
        assert!(
            in_row.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, size, color: SemanticColor::Secondary, .. }
                    if content == word && (*size - 13.0).abs() < 0.01
            )),
            "{number} {word}: {:?}",
            texts(flat)
        );
    }

    #[test]
    fn missing_official_fields_show_dashes_and_no_estimated_reset() {
        let mut w = AiUsageWidget::default();
        // 官方只回報 5 小時已用量：沒有每週數值、沒有任何重置時間
        assert!(
            w.on_init("ai_live_state = v1|ok|1|codex,ok,17,,,|claude,ok,250,7,,")
                .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(has_text(&flat, "83%"));
        // 缺少的每週數值以破折號呈現
        assert!(has_text(&flat, "每週剩餘 —"));
        // 不以固定週期推估倒數
        assert!(texts(&flat).iter().all(|t| !t.contains("後重置")));
        // 4×4：官方沒有回報重置時間時，明說未提供
        let large = flat_for(&w, WidgetSize::Large4x4);
        assert!(has_text(&large, "重置時間未提供"));
        assert!(texts(&large).iter().all(|t| !t.contains("後重置")));
        // 超出 0–100 的數值視為缺失
        assert_eq!(
            w.live[1],
            LiveQuota {
                status: LiveStatus::Ok,
                session_used_pct: None,
                weekly_used_pct: Some(7),
                session_reset_s: None,
                weekly_reset_s: None,
            }
        );
        // 已過期的重置時間不顯示負數倒數
        assert_eq!(
            AiUsageWidget::reset_phrase(Some(NOW_S - 5), NOW_MS).as_deref(),
            Some("即將重置")
        );
        assert_eq!(AiUsageWidget::reset_phrase(None, NOW_MS), None);
        assert_eq!(
            AiUsageWidget::reset_phrase(Some(NOW_S + 125), NOW_MS).as_deref(),
            Some("2 分鐘後重置")
        );
    }

    #[test]
    fn failed_update_keeps_last_official_values_and_says_so() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        // 之後一次同步失敗：沿用上一次的官方數值，並標示無法更新
        w.apply_live_state("v1|failed|5|codex,error,,,,|claude,unknown,,,,");
        assert_eq!(
            w.shown(0),
            Shown::Data {
                quota: LiveQuota {
                    status: LiveStatus::Error,
                    ..w.live[0]
                },
                stale: true
            }
        );
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(has_text(&flat, "58%"));
        assert!(has_text(&flat, "無法更新，為上次結果"));
        // 從未成功過的服務：顯示失敗與重試按鈕
        let mut fresh = AiUsageWidget::default();
        fresh.apply_live_state("v1|failed||codex,error,,,,|claude,unknown,,,,");
        assert_eq!(fresh.shown(0), Shown::Failed);
        assert_eq!(fresh.shown(1), Shown::Failed);
        let flat = flat_for(&fresh, WidgetSize::Small2x2);
        assert!(has_text(&flat, "無法取得用量"));
        assert!(
            buttons(&flat)
                .iter()
                .any(|(a, l)| a == "fetch_now" && l == "重試")
        );
        // 登出後不保留任何數值
        w.apply_live_state("v1|ok|6|codex,signed_out,,,,");
        assert_eq!(w.shown(0), Shown::SignedOut);
        assert!(!w.live[0].has_data());
        // 宿主回報同步失敗且沒有舊資料：顯示無法取得
        let mut missing = AiUsageWidget::default();
        missing.apply_live_state("v1|failed||codex,unknown,,,,|claude,unknown,,,,");
        assert_eq!(missing.shown(1), Shown::Failed);
        // 版本不符的線路格式一律忽略
        missing.apply_live_state("v9|ok|5|claude,ok,1,2,,");
        assert_eq!(missing.shown(1), Shown::Failed);
    }

    #[test]
    fn low_quota_turns_orange_below_twenty_and_red_below_ten() {
        let mut w = AiUsageWidget::default();
        assert_eq!(w.display_metric(80), (20, SemanticColor::Accent));
        assert_eq!(w.display_metric(81), (19, SemanticColor::Warning));
        assert_eq!(w.display_metric(90), (10, SemanticColor::Warning));
        assert_eq!(w.display_metric(91), (9, SemanticColor::Danger));
        // 「已使用」閱讀模式的門檻相同：剩餘不到 20% / 10%
        assert!(w.on_config_changed("metric_mode = used").is_ok());
        assert_eq!(w.display_metric(80), (80, SemanticColor::Accent));
        assert_eq!(w.display_metric(81), (81, SemanticColor::Warning));
        assert_eq!(w.display_metric(91), (91, SemanticColor::Danger));
    }

    #[test]
    fn medium_lists_each_enabled_provider_with_both_windows() {
        let mut w = AiUsageWidget::default();
        let cfg = format!(
            "ai_live_state = v1|ok|{NOW_S}|codex,ok,85,36,{},|claude,ok,95,29,{},",
            NOW_S + 3_600,
            NOW_S + 30 * 60
        );
        assert!(w.on_init(&cfg).is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        // 兩家都有數據：各欄一個大數字與進度條；沒有「AI 使用量」標題
        assert_hero_word(&flat, "15%", "剩餘");
        assert_hero_word(&flat, "5%", "剩餘");
        assert!(has_text(&flat, "每週剩餘 64%"));
        assert!(has_text(&flat, "每週剩餘 71%"));
        assert!(!has_text(&flat, "AI 使用量"));
        // 兩條無標籤進度條：剩餘偏低時改用警示色（15% 橘色、5% 紅色）
        let b: Vec<(f32, SemanticColor)> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar {
                    label,
                    ratio,
                    color,
                    ..
                } if label.is_empty() => Some((*ratio, *color)),
                _ => None,
            })
            .collect();
        assert_eq!(b.len(), 2, "{b:?}");
        assert!((b[0].0 - 0.15).abs() < 1e-4 && b[0].1 == SemanticColor::Warning);
        assert!((b[1].0 - 0.05).abs() < 1e-4 && b[1].1 == SemanticColor::Danger);

        // 只留 Codex：4×2 只剩 Codex 一欄，也沒有切換鈕
        assert!(
            w.on_config_changed(&format!(
                "{cfg}\nshow_claude = false\nshow_gemini = false\nshow_openrouter = false"
            ))
            .is_ok()
        );
        let solo = flat_for(&w, WidgetSize::Medium4x2);
        assert_eq!(bars(&solo).len(), 1);
        assert!(buttons(&solo).iter().all(|(a, _)| a != "next_provider"));
        assert!(!w.on_action("next_provider"));

        // 全部停用：提示到設定啟用，且不再要求同步
        assert!(
            w.on_config_changed(
                "show_codex = false\nshow_claude = false\nshow_gemini = false\nshow_openrouter = false"
            )
            .is_ok()
        );
        assert!(has_text(
            &flat_for(&w, WidgetSize::Small2x2),
            "未選擇任何服務"
        ));
        w.last_fetch_request_ms = 0;
        let _ = w.on_wakeup(NOW_MS);
        assert_eq!(w.last_fetch_request_ms, 0);
    }

    /// 沒有數據的服務得到一個狀態欄（名稱加次要色狀態），不畫看起來像剩 0% 的空進度條。
    #[test]
    fn signed_out_provider_shows_a_state_column_without_a_bar() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        // 只有 Codex 欄有進度條；Claude／Gemini 沒有數字與進度條
        let b = bars(&flat);
        assert_eq!(b.len(), 1, "{b:?}");
        assert_eq!(b[0].0, "");
        // 「Claude」與「尚未登入」同在一欄，狀態為次要色
        let row = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "Claude"))
            .and_then(|n| n.parent);
        assert!(flat.iter().any(|n| n.parent == row
            && matches!(
                &n.kind,
                FlatNodeKind::Text { content, color: SemanticColor::Secondary, .. }
                    if content == "尚未登入"
            )));
        assert!(has_text(&flat, "每週剩餘 71%"));
        // 兩家都沒有數據：沒有任何進度條
        let mut none = AiUsageWidget::default();
        assert!(
            none.on_init("ai_live_state = v1|ok|1|codex,signed_out,,,,|claude,signed_out,,,,")
                .is_ok()
        );
        let flat = flat_for(&none, WidgetSize::Medium4x2);
        assert_eq!(bars(&flat), Vec::new());
        assert!(has_text(&flat, "Codex") && has_text(&flat, "Claude"));
    }

    #[test]
    fn fetch_requests_are_rate_limited_by_the_widget() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init("sync_interval_min = 1").is_ok());
        // 間隔下限 10 分鐘
        assert_eq!(w.sync_interval_min, 10);
        let _ = w.on_wakeup(NOW_MS);
        assert_eq!(w.last_fetch_request_ms, NOW_MS);
        let _ = w.on_wakeup(NOW_MS + 9 * 60_000);
        assert_eq!(w.last_fetch_request_ms, NOW_MS);
        let _ = w.on_wakeup(NOW_MS + 10 * 60_000);
        assert_eq!(w.last_fetch_request_ms, NOW_MS + 10 * 60_000);
    }

    /// 4×4：各服務組只取內容高度，之間以「彈性間隔、分隔線、彈性間隔」隔開，首尾貼齊上下緣。
    #[test]
    fn large_groups_share_the_spare_height_between_them() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        assert!(w.on_config_changed("show_openrouter = false").is_ok());
        let flat = flat_for(&w, WidgetSize::Large4x4);
        assert!(matches!(flat[0].kind, FlatNodeKind::VStack));
        // 沒有未登入的服務時，根節點只有服務組所在的主體
        let body = flat
            .iter()
            .find(|n| n.parent == Some(flat[0].id))
            .map(|n| n.id);
        assert!(body.is_some());
        let kinds: String = flat
            .iter()
            .filter(|n| n.parent == body)
            .map(|n| match n.kind {
                FlatNodeKind::VStack if n.style.flex_grow.abs() < f32::EPSILON => 'G',
                FlatNodeKind::Spacer => 's',
                FlatNodeKind::Divider { .. } => '-',
                _ => '?',
            })
            .collect();
        assert_eq!(kinds, "Gs-sGs-sG");
        for weekly in ["每週剩餘 71%", "每週剩餘 90%", "每週剩餘 10%"] {
            assert!(has_text(&flat, weekly), "{weekly}");
        }
    }

    /// 4×4 只有一個服務有資料：它是完整的直欄（短時段與每週各一條進度條），
    /// 其餘服務全部列在底部的一列，不略過任何一個。
    #[test]
    fn large_with_one_service_gives_it_the_whole_body() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        assert!(
            w.on_config_changed("show_gemini = true\nshow_openrouter = true")
                .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Large4x4);
        assert_eq!(bars(&flat).len(), 2);
        for name in ["Codex", "Claude", "Gemini", "OpenRouter"] {
            assert!(has_text(&flat, name), "{name}");
        }
        let footer = flat
            .iter()
            .rfind(|n| n.parent == Some(flat[0].id))
            .filter(|n| matches!(n.kind, FlatNodeKind::HStack));
        assert!(footer.is_some_and(|n| n.style.flex_grow.abs() < f32::EPSILON));
        let cells = flat
            .iter()
            .filter(|n| n.parent == footer.map(|f| f.id))
            .count();
        assert_eq!(cells, 3);
    }

    /// 「›」切換鈕只在 2×2 的標題列（與服務名稱同列）；4×2 以上是並列／堆疊版面，
    /// 沒有切換鈕；只啟用一個服務時 2×2 也沒有。
    #[test]
    fn switch_button_only_sits_on_the_small_card_title() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        let small = flat_for(&w, WidgetSize::Small2x2);
        let button = small.iter().find(|n| {
            matches!(
                &n.kind,
                FlatNodeKind::Button { action_id, .. } if action_id == "next_provider"
            )
        });
        let row = button.and_then(|n| n.parent);
        assert!(row.is_some());
        // 切換鈕與標題「Codex」同列
        assert!(small.iter().any(|n| n.parent == row
            && matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "Codex")));
        // 4×2／4×4／6×4 都沒有切換鈕
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = flat_for(&w, size);
            assert!(
                buttons(&flat).iter().all(|(a, _)| a != "next_provider"),
                "{size:?}"
            );
        }
        // 只啟用一個服務：沒有切換鈕
        assert!(
            w.on_config_changed(
                "show_claude = false\nshow_gemini = false\nshow_openrouter = false"
            )
            .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert_eq!(buttons(&flat), Vec::new());
    }

    /// Gemini 與 `OpenRouter` 的登入動作；`OpenRouter` 只有點數額度，不留 5 小時與每週的破折號。
    #[test]
    fn gemini_and_openrouter_have_login_actions_and_own_labels() {
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init(
                "ai_live_state = v1|ok|1|codex,signed_out,,,,|claude,signed_out,,,,\
                 |gemini,signed_out,,,,|openrouter,signed_out,,,,"
            )
            .is_ok()
        );
        // 切到 Gemini（索引 2）：卡面按鈕是 Gemini 的登入
        assert!(w.on_action("next_provider"));
        assert!(w.on_action("next_provider"));
        assert_eq!(w.active_idx, 2);
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert!(
            buttons(&flat)
                .iter()
                .any(|(action, label)| action == "login_gemini" && label == "登入"),
            "{:?}",
            buttons(&flat)
        );
        // 切到 OpenRouter（索引 3）：未登入時一樣有登入引導
        assert!(w.on_action("next_provider"));
        assert_eq!(w.active_idx, 3);
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert!(
            buttons(&flat)
                .iter()
                .any(|(action, label)| action == "login_openrouter" && label == "登入"),
            "{:?}",
            buttons(&flat)
        );
        // 有數據時：說明是帳戶點數額度，沒有 5 小時視窗與每週一行
        w.apply_live_state("v1|ok|2|openrouter,ok,26,,,");
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert_hero_word(&flat, "74%", "剩餘");
        assert!(has_text(&flat, "帳戶點數額度"));
        assert!(!has_text(&flat, "5 小時"));
        assert!(texts(&flat).iter().all(|t| !t.contains("每週")));
    }

    /// 有服務已登入時，未登入的服務只有一列名稱、次要色狀態與不畫底色的「›」，沒有文字按鈕。
    #[test]
    fn signed_out_services_are_quiet_rows() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = flat_for(&w, size);
            let found: Vec<(&str, &str, Option<&str>)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Button {
                        action_id,
                        label,
                        icon,
                        ..
                    } => Some((action_id.as_str(), label.as_str(), icon.as_deref())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                found,
                [("login_claude", "", Some("chevron_right:plain"))],
                "{size:?}"
            );
            assert!(has_text(&flat, "尚未登入"), "{size:?}");
        }
        assert!(!w.on_action("login_claude"));
    }

    /// 4×2：只有三個服務時是三個等寬直欄，寬度與內容長短無關；四個時為 2×2 四格。
    #[test]
    fn medium_columns_are_equal_and_four_services_become_a_grid() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        assert!(w.on_config_changed("show_openrouter = false").is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(matches!(flat[0].kind, FlatNodeKind::HStack));
        let columns: Vec<&FlatUiNode> = flat
            .iter()
            .filter(|n| n.parent == Some(flat[0].id))
            .collect();
        assert_eq!(columns.len(), 3);
        for column in &columns {
            assert!(matches!(column.kind, FlatNodeKind::VStack));
            assert!(column.style.flex_basis_zero);
            assert!((column.style.flex_grow - 1.0).abs() < f32::EPSILON);
        }
        // 窄欄的倒數只留最大單位
        assert!(has_text(&flat, "2 小時後重置"));
        // 第四個服務尚未登入時也不會被略過
        w.apply_live_state(&format!("v1|ok|{NOW_S}|openrouter,signed_out,,,,"));
        assert!(w.on_config_changed("show_openrouter = true").is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_eq!(bars(&flat).len(), 6);
        assert!(has_text(&flat, "OpenRouter"));
        assert!(
            buttons(&flat)
                .iter()
                .any(|(action, _)| action == "login_openrouter")
        );
        w.apply_live_state(&format!("v1|ok|{NOW_S}|openrouter,ok,26,,,"));
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(matches!(flat[0].kind, FlatNodeKind::VStack));
        assert_eq!(bars(&flat).len(), 7);
        for name in ["Codex", "Claude", "Gemini", "OpenRouter"] {
            assert!(has_text(&flat, name), "{name}");
        }
        // 每一列額度都寫明時段與指標
        for wanted in [
            "剩餘 58%",
            "剩餘 74%",
            "剩餘 71%",
            "5 小時",
            "每週",
            "點數",
            "2 小時後重置",
            "帳戶點數",
        ] {
            assert!(has_text(&flat, wanted), "{wanted}");
        }
        // 沒有每週額度的服務不留每週一列
        let count = |wanted: &str| texts(&flat).iter().filter(|t| *t == wanted).count();
        assert_eq!((count("5 小時"), count("每週"), count("點數")), (3, 3, 1));
        // 更新失敗的服務保留數值並標示為上次結果，其他服務不受影響
        w.apply_live_state(&format!("v1|ok|{NOW_S}|codex,error,,,,"));
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert!(has_text(&flat, "剩餘 58%"));
        let stale = texts(&flat).iter().filter(|t| *t == "上次結果").count();
        assert_eq!(stale, 1);
        assert!(w.on_config_changed("metric_mode = used").is_ok());
        assert!(has_text(&flat_for(&w, WidgetSize::Medium4x2), "已用 42%"));
    }

    /// 6×4：三個服務各佔一直欄，每欄有 5 小時與每週兩條進度條與重置倒數。
    #[test]
    fn xlarge_shows_three_columns_with_both_bars() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        assert!(w.on_config_changed("show_openrouter = false").is_ok());
        let flat = flat_for(&w, WidgetSize::XLarge6x4);
        assert!(matches!(flat[0].kind, FlatNodeKind::HStack));
        let columns = flat
            .iter()
            .filter(|n| {
                n.parent == Some(flat[0].id)
                    && matches!(n.kind, FlatNodeKind::VStack)
                    && n.style.flex_basis_zero
            })
            .count();
        assert_eq!(columns, 3);
        assert_eq!(bars(&flat).len(), 6);
        for reset in [
            "3 天 0 小時後重置",
            "5 天 0 小時後重置",
            "1 天 0 小時後重置",
        ] {
            assert!(has_text(&flat, reset), "{reset}");
        }
    }

    /// 四個服務的示意資料（`status` 為宿主狀態欄）。
    fn four_services(status: &str) -> String {
        format!(
            "ai_live_state = v1|{status}|{NOW_S}|codex,ok,42,29,{a},{b}|claude,ok,50,36,{a},{b}|gemini,ok,15,12,{a},{b}|openrouter,ok,26,,,",
            a = NOW_S + 7_200,
            b = NOW_S + 259_200,
        )
    }

    /// 登入後預覽：卡面與真正登入後完全相同；不要求同步、不觸發登入；
    /// 離開預覽後示意數值全部消失，不會變成「上次結果」。
    #[test]
    fn preview_state_renders_signed_in_layout_and_leaves_no_values_behind() {
        let mut real = AiUsageWidget::default();
        assert!(real.on_init(&four_services("ok")).is_ok());
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&four_services("preview")).is_ok());
        assert!(w.preview && !real.preview);
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            assert_eq!(flat, flat_for(&real, size), "{size:?}");
            assert!(
                buttons(&flat).iter().all(|(a, _)| a == "next_provider"),
                "{size:?}"
            );
        }
        // 同步、登入與登出都不動作；切換服務仍可用
        let _ = w.on_wakeup(NOW_MS);
        assert!(!w.on_action("fetch_now"));
        assert!(!w.on_action("login_codex"));
        assert_eq!(w.last_fetch_request_ms, 0);
        assert!(w.on_action("next_provider"));
        // 同步失敗的真實狀態取代預覽：沒有任何示意數值殘留
        w.apply_live_state("v1|failed|5|codex,error,,,,|claude,unknown,,,,");
        assert!(!w.preview);
        assert!(w.live.iter().all(|q| !q.has_data()));
        let _ = w.on_wakeup(NOW_MS + 60_000);
        assert_eq!(w.last_fetch_request_ms, NOW_MS + 60_000);
    }

    /// 預覽只提供部分服務時，不顯示沒有示意資料的服務。
    #[test]
    fn preview_hides_services_without_sample_data() {
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init("active_provider = gemini\nai_live_state = v1|preview|1|codex,ok,42,29,,")
                .is_ok()
        );
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            assert!(has_text(&flat, "Codex"), "{size:?}");
            assert!(!has_text(&flat, "Gemini"), "{size:?}");
            assert!(!has_text(&flat, "同步中…"), "{size:?}");
        }
    }

    /// 任何狀態與尺寸的文字都不低於次要文字下限（墊高基線用的空白文字除外）。
    #[test]
    fn text_is_never_smaller_than_the_secondary_minimum() {
        for config in [
            String::new(),
            signed_in_codex(),
            three_signed_in(),
            four_services("ok"),
        ] {
            let mut w = AiUsageWidget::default();
            assert!(w.on_init(&config).is_ok());
            for card in ALL_SIZES {
                for node in flat_for(&w, card) {
                    if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                        assert!(
                            content.is_empty() || *size >= FONT_SECONDARY_MIN_DIP,
                            "{card:?} {content}: {size}"
                        );
                    }
                }
            }
        }
    }

    /// 既有使用者的設定鍵、選項值與預設值不變；更新間隔改為下拉選單後，
    /// 舊的數值欄位存得出來的每個值（10–120、每 5 分鐘）仍是合法選項。
    #[test]
    fn manifest_keeps_every_saved_key_and_value() {
        let manifest = include_str!("../manifest.toml").replace("\r\n", "\n");
        let blocks: Vec<&str> = manifest
            .split("[[actions]]")
            .next()
            .unwrap_or("")
            .split("[[config]]\n")
            .skip(1)
            .collect();
        let owned =
            |values: &[&str]| -> Vec<String> { values.iter().map(ToString::to_string).collect() };
        let intervals: Vec<String> = (10..=120).step_by(5).map(|n: u16| n.to_string()).collect();
        let expected = [
            (
                "metric_mode",
                "choice",
                "remaining",
                owned(&["remaining", "used"]),
            ),
            (
                "active_provider",
                "choice",
                "codex",
                owned(&["codex", "claude", "gemini", "openrouter"]),
            ),
            ("show_codex", "bool", "true", Vec::new()),
            ("show_claude", "bool", "true", Vec::new()),
            ("show_gemini", "bool", "true", Vec::new()),
            ("show_openrouter", "bool", "true", Vec::new()),
            ("sync_interval_min", "choice", "15", intervals.clone()),
        ];
        assert_eq!(blocks.len(), expected.len());
        for (key, kind, default, options) in expected {
            let block = blocks
                .iter()
                .find(|b| b.contains(&format!("key = \"{key}\"\n")))
                .copied()
                .unwrap_or("");
            assert!(block.contains(&format!("type = \"{kind}\"\n")), "{key}");
            assert!(
                block.contains(&format!("default = \"{default}\"\n")),
                "{key}"
            );
            assert_eq!(
                block.contains("presentation = \"account_source\"\n"),
                key.starts_with("show_"),
                "{key}"
            );
            let values: Vec<&str> = block
                .lines()
                .filter_map(|l| l.strip_prefix("value = \"")?.strip_suffix('"'))
                .collect();
            assert_eq!(values, options, "{key}");
        }
        for minutes in intervals {
            let mut w = AiUsageWidget::default();
            assert!(w.on_init(&format!("sync_interval_min = {minutes}")).is_ok());
            assert_eq!(w.sync_interval_min.to_string(), minutes);
        }
    }

    /// 「已使用」閱讀模式套用到整張卡：任何尺寸都不出現「剩餘」，大數字換成已用值。
    #[test]
    fn metric_mode_used_applies_to_every_account() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        assert!(
            w.on_config_changed("metric_mode = used\nshow_openrouter = false")
                .is_ok()
        );
        for size in ALL_SIZES {
            let flat = flat_for(&w, size);
            assert!(texts(&flat).iter().all(|t| !t.contains("剩餘")), "{size:?}");
        }
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_hero_word(&flat, "42%", "已用");
        assert_hero_word(&flat, "50%", "已用");
        assert_hero_word(&flat, "95%", "已用");
    }
}
