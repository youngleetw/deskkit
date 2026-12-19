//! 官方內建小工具：AI 使用量（登入後顯示官方的已用量、剩餘量與重置時間）。
//!
//! 設計原則：
//! - **只顯示官方數據**：所有百分比與重置時間都來自使用者登入後、由宿主向官方網站
//!   取得的結果（以 `ai_live_state` 回寫）。小工具不提供任何手動輸入的數值，也不推估重置時間；
//!   官方沒有回報的欄位一律顯示破折號。
//! - **未登入就不顯示數字**：卡面改為登入引導與「登入」按鈕。
//! - **較大的卡片並列多個服務**：4×2 以上一次最多顯示三個服務（有資料者在前、其後依
//!   設定順序），每個服務各自顯示 5 小時與每週的剩餘量；2×2 維持單一服務聚焦，以標題列
//!   右側的「›」按鈕切換。
//! - 針對支援官方登入同步的服務（Codex、Claude、Gemini、`OpenRouter`）追蹤官方用量：
//!   多數服務有 5 小時與每週兩個視窗；`OpenRouter` 只有點數額度一種指標。
//! - 隱私：小工具本身不接觸帳號密碼、cookie 或權杖；它只會收到狀態、百分比與時間。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    ConfigMemory, FlatNodeKind, FlatUiNode, FrameContext, SemanticColor, UiNode, Widget,
    WidgetSize, host_open_uri,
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
    /// 短時段視窗的卡面標籤（每家服務各自擁有；`OpenRouter` 沒有 5 小時視窗）
    session_label: &'static str,
    /// 每週視窗的卡面標籤；該服務沒有每週指標時數值顯示為破折號
    weekly_label: &'static str,
}

const PROVIDERS: [Provider; 4] = [
    Provider {
        key: "codex",
        name: "Codex",
        login_action: "login_codex",
        session_label: "5 小時額度",
        weekly_label: "每週額度",
    },
    Provider {
        key: "claude",
        name: "Claude",
        login_action: "login_claude",
        session_label: "5 小時額度",
        weekly_label: "每週額度",
    },
    Provider {
        key: "gemini",
        name: "Gemini",
        login_action: "login_gemini",
        session_label: "5 小時額度",
        weekly_label: "每週額度",
    },
    Provider {
        key: "openrouter",
        name: "OpenRouter",
        login_action: "login_openrouter",
        // `OpenRouter` 沒有時間視窗：指標是帳戶點數的使用比例
        session_label: "額度",
        weekly_label: "每週額度",
    },
];
const PROVIDER_COUNT: usize = PROVIDERS.len();

/// 4×2 與更大的卡片並列顯示的服務上限（有資料者在前、其後依設定順序）。
const MAX_ACCOUNTS: usize = 3;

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

    /// 4×2 與更大的卡片並列顯示的服務索引：最多 [`MAX_ACCOUNTS`] 個，有資料者在前
    /// （依固定順序），其餘依設定順序。
    fn display_indices(&self) -> Vec<usize> {
        let mut idxs: Vec<usize> = self.enabled_indices().collect();
        idxs.sort_by_key(|idx| (!matches!(self.shown(*idx), Shown::Data { .. }), *idx));
        idxs.truncate(MAX_ACCOUNTS);
        idxs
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
    fn apply_live_state(&mut self, wire: &str) {
        let mut parts = wire.split('|');
        if parts.next() != Some("v1") {
            return;
        }
        let host_status = parts.next().unwrap_or("");
        self.host_failed = host_status == "failed";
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
            Shown::Syncing => ("同步中…", "正在向官方網站取得用量"),
            Shown::SignedOut => ("尚未登入", "登入後顯示官方用量與重置時間"),
            Shown::Failed => ("無法取得用量", "稍後會自動重試"),
        }
    }

    /// 無法顯示數值時的短提示（用於並列佈局的狀態欄）。
    const fn state_note(shown: Shown) -> &'static str {
        Self::state_message(shown).0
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
    /// 同一張卡只用一種語意：大數字、進度條與列標籤都是同一個指標，不再並列另一個指標
    /// （「每週額度 · 已用 29%」右端卻是 71% 的寫法會讓人讀錯）。
    const fn metric_word(&self) -> &'static str {
        match self.metric_mode {
            MetricMode::Remaining => "剩餘",
            MetricMode::Used => "已用",
        }
    }

    /// 進度條／列標籤：視窗名稱接指標名稱（例：`每週額度剩餘`）。
    ///
    /// 視窗名稱本身帶「額度」，「5 小時額度剩餘」不會被讀成「還剩 5 小時」。
    fn metric_label(&self, window: &str) -> String {
        format!("{window}{}", self.metric_word())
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
                        UiNode::caption("", baseline_pad_size(size), false),
                        UiNode::caption(self.metric_word(), METRIC_WORD_SIZE, false),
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

    /// 沒有官方重置時間時的說明。
    const NO_RESET: &'static str = "重置時間未提供";

    /// 上次同步失敗、卡面仍顯示上次結果時的說明。
    const STALE_NOTE: &'static str = "無法更新，為上次結果";

    /// 服務標題文字節點（13 / 600 主色）。
    fn title_node(name: &str) -> UiNode {
        UiNode::Text {
            content: name.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 焦點大數字（平時主前景色，僅在低於門檻時轉為警示色；無數值時以次要色顯示破折號）。
    fn hero_node(metric: Option<(u8, SemanticColor)>, size: f32) -> UiNode {
        let (content, color) = match metric {
            Some((value, SemanticColor::Accent)) => (format!("{value}%"), SemanticColor::Primary),
            Some((value, status)) => (format!("{value}%"), status),
            None => ("—".to_string(), SemanticColor::Secondary),
        };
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
            icon: Some("chevron_right".to_string()),
        }
    }

    /// 是否有兩個以上的服務可切換（2×2 標題列右側才有「›」切換鈕）。
    fn has_switch(&self) -> bool {
        self.enabled_indices().count() > 1
    }

    /// 進度條；無數值時為空條、右側顯示破折號。
    fn bar(label: String, metric: Option<(u8, SemanticColor)>) -> UiNode {
        match metric {
            Some((value, color)) => UiNode::ProgressBar {
                label,
                ratio: (f32::from(value) / 100.0).clamp(0.0, 1.0),
                value_text: format!("{value}%"),
                color,
            },
            None => UiNode::ProgressBar {
                label,
                ratio: 0.0,
                value_text: "—".to_string(),
                color: SemanticColor::Secondary,
            },
        }
    }

    /// 無法顯示數值時的引導區塊：狀態標題、說明，以及對應的動作按鈕（登入 / 重試）。
    fn state_panel(provider: Provider, shown: Shown, compact: bool) -> Vec<UiNode> {
        let (title, full_detail) = Self::state_message(shown);
        // 2×2 的寬度放不下完整說明：改用不會被截斷的短句
        let detail = match (compact, shown) {
            (true, Shown::SignedOut) => "登入後顯示官方用量",
            (true, Shown::Syncing) => "正在取得官方用量",
            _ => full_detail,
        };
        let mut nodes = vec![
            UiNode::Text {
                content: title.to_string(),
                size: if compact { 15.0 } else { 17.0 },
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::caption(detail, 11.0, false),
            UiNode::Spacer,
        ];
        match shown {
            Shown::SignedOut => nodes.push(UiNode::Button {
                action_id: provider.login_action.to_string(),
                label: format!("登入 {}", provider.name),
                icon: None,
            }),
            Shown::Failed => nodes.push(UiNode::Button {
                action_id: "fetch_now".to_string(),
                label: "重試".to_string(),
                icon: None,
            }),
            Shown::Data { .. } | Shown::Syncing => {}
        }
        nodes
    }

    /// 並列欄頂部的服務名稱（12 / 600 次要色）。
    fn provider_name_secondary(name: &str) -> UiNode {
        UiNode::Text {
            content: name.to_string(),
            size: 12.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 沒有資料的服務欄：名稱加狀態提示；未登入與失敗的欄底部另有登入或重試按鈕。
    fn state_column(idx: usize, shown: Shown) -> UiNode {
        let provider = PROVIDERS[idx];
        let mut children = vec![
            Self::provider_name_secondary(provider.name),
            UiNode::caption(Self::state_note(shown), 11.0, true),
            UiNode::Spacer,
        ];
        match shown {
            Shown::SignedOut => children.push(UiNode::Button {
                action_id: provider.login_action.to_string(),
                label: format!("登入 {}", provider.name),
                icon: None,
            }),
            Shown::Failed => children.push(UiNode::Button {
                action_id: "fetch_now".to_string(),
                label: "重試".to_string(),
                icon: None,
            }),
            Shown::Data { .. } | Shown::Syncing => {}
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children,
        }
    }

    /// 沒有啟用任何服務時的卡面。
    fn empty_card() -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                Self::title_node(OVERVIEW_TITLE),
                UiNode::Spacer,
                UiNode::Text {
                    content: "未選擇任何服務".to_string(),
                    size: 15.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::caption("請在設定中啟用至少一個服務", 11.0, false),
                UiNode::Spacer,
            ],
        }
    }

    /// 不帶標籤的細進度條（緊貼在大數字下方，與大數字是同一個指標）；沒有數值時不畫。
    fn hero_bar(metric: Option<(u8, SemanticColor)>) -> Option<UiNode> {
        metric.map(|(value, color)| UiNode::ProgressBar {
            label: String::new(),
            ratio: (f32::from(value) / 100.0).clamp(0.0, 1.0),
            value_text: String::new(),
            color,
        })
    }

    /// 單行的視窗數值文字（如「每週額度剩餘 71%」）：平時次要色，剩餘偏低時改用警示色；
    /// 沒有數值時顯示破折號。
    fn metric_line(&self, window: &str, metric: Option<(u8, SemanticColor)>) -> UiNode {
        let label = self.metric_label(window);
        match metric {
            Some((value, SemanticColor::Accent)) => {
                UiNode::caption(format!("{label} {value}%"), 11.0, true)
            }
            Some((value, status)) => UiNode::Text {
                content: format!("{label} {value}%"),
                size: 11.0,
                weight: 500,
                color: status,
                tabular_nums: true,
                ellipsis: true,
            },
            None => UiNode::caption(format!("{label} —"), 11.0, true),
        }
    }

    /// 2×2：單一服務的 5 小時大數字，正下方是同一個 5 小時額度的進度條；
    /// 每週額度只留底部一行文字（不再畫第二條進度條，以免被誤讀為大數字的進度）。
    fn render_small(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.shown(idx);
        // 單一服務聚焦佈局：有兩個以上服務時，標題列右側加「›」切換鈕
        let title = if self.has_switch() {
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    Self::title_node(provider.name),
                    UiNode::Spacer,
                    Self::next_button(),
                ],
            }
        } else {
            Self::title_node(provider.name)
        };
        let mut children = vec![title];
        match shown {
            Shown::Data { quota, stale } => {
                let reset = if stale {
                    "無法更新，為上次結果".to_string()
                } else {
                    Self::reset_phrase(quota.session_reset_s, ts)
                        .unwrap_or_else(|| Self::NO_RESET.to_string())
                };
                let sess = self.metric(quota.session_used_pct);
                children.push(self.hero_with_word(sess, 34.0));
                children.extend(Self::hero_bar(sess));
                children.extend([
                    UiNode::caption(provider.session_label, 11.0, true),
                    UiNode::caption(reset, 11.0, true),
                    UiNode::Spacer,
                    self.metric_line(provider.weekly_label, self.metric(quota.weekly_used_pct)),
                ]);
            }
            other => children.extend(Self::state_panel(provider, other, true)),
        }
        UiNode::VStack {
            gap: 0.0,
            padding: 16.0,
            children,
        }
    }

    /// 4×2：最多三個服務並列，每欄是 5 小時大數字、其進度條與一行每週剩餘量；
    /// 沒有資料的服務得到一個狀態欄。
    fn render_medium(&self) -> UiNode {
        let columns: Vec<UiNode> = self
            .display_indices()
            .iter()
            .map(|&idx| self.medium_column(idx))
            .collect();
        UiNode::HStack {
            gap: 8.0,
            padding: CARD_PADDING,
            children: columns,
        }
    }

    /// 4×2 單一服務欄：名稱、5 小時大數字與其進度條、每週剩餘量一行；
    /// 資料過期時多一行說明這是上次結果。
    fn medium_column(&self, idx: usize) -> UiNode {
        let provider = PROVIDERS[idx];
        match self.shown(idx) {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                let week = self.metric(quota.weekly_used_pct);
                let mut children = vec![
                    Self::provider_name_secondary(provider.name),
                    self.hero_with_word(sess, MEDIUM_HERO_SIZE),
                ];
                children.extend(Self::hero_bar(sess));
                children.push(self.metric_line("每週", week));
                if stale {
                    children.push(UiNode::caption(Self::STALE_NOTE, 11.0, true));
                }
                UiNode::VStack {
                    gap: 3.0,
                    padding: 0.0,
                    children,
                }
            }
            other => Self::state_column(idx, other),
        }
    }

    /// 4×4：最多三個服務垂直堆疊，每組是兩個視窗的完整資訊；
    /// 各組只取內容高度，剩餘高度由組間的彈性間隔吸收。
    fn render_large(&self, ts: u64) -> UiNode {
        let groups: Vec<UiNode> = self
            .display_indices()
            .iter()
            .map(|&idx| self.large_group(idx, ts))
            .collect();
        UiNode::VStack {
            gap: 0.0,
            padding: CARD_PADDING,
            children: vec![UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: spread_groups(groups),
            }],
        }
    }

    /// 4×4 單一服務組：大數字與名稱、重置倒數、5 小時進度條、
    /// 每週進度條與每週重置倒數。
    fn large_group(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        match self.shown(idx) {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                let week = self.metric(quota.weekly_used_pct);
                let session_reset = if stale {
                    Self::STALE_NOTE.to_string()
                } else {
                    Self::reset_phrase(quota.session_reset_s, ts)
                        .unwrap_or_else(|| Self::NO_RESET.to_string())
                };
                let weekly_reset = Self::reset_phrase(quota.weekly_reset_s, ts)
                    .unwrap_or_else(|| Self::NO_RESET.to_string());
                let mut children = vec![UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        // 大數字只佔內容寬度；右側的名稱與重置倒數取得其餘寬度
                        self.hero_with_word(sess, LARGE_HERO_SIZE),
                        UiNode::VStack {
                            gap: 1.0,
                            padding: 0.0,
                            children: vec![
                                Self::title_node(provider.name),
                                UiNode::caption(session_reset, 11.0, true),
                            ],
                        },
                        UiNode::Spacer,
                    ],
                }];
                children.extend(Self::hero_bar(sess));
                children.push(Self::bar(self.metric_label(provider.weekly_label), week));
                children.push(UiNode::caption(weekly_reset, 11.0, true));
                UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children,
                }
            }
            other => Self::state_column(idx, other),
        }
    }

    /// 6×4：最多三個服務各佔一直欄，每欄有兩個視窗的完整資訊與重置倒數。
    fn render_xlarge(&self, ts: u64) -> UiNode {
        let columns: Vec<UiNode> = self
            .display_indices()
            .iter()
            .map(|&idx| self.xlarge_column(idx, ts))
            .collect();
        UiNode::HStack {
            gap: 8.0,
            padding: CARD_PADDING,
            children: columns,
        }
    }

    /// 6×4 單一服務欄：名稱、大數字、兩個視窗的重置倒數與進度條。
    fn xlarge_column(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        match self.shown(idx) {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                let week = self.metric(quota.weekly_used_pct);
                let session_reset = if stale {
                    Self::STALE_NOTE.to_string()
                } else {
                    Self::reset_phrase(quota.session_reset_s, ts)
                        .unwrap_or_else(|| Self::NO_RESET.to_string())
                };
                let weekly_reset = Self::reset_phrase(quota.weekly_reset_s, ts).map_or_else(
                    || Self::NO_RESET.to_string(),
                    |p| format!("{} {p}", provider.weekly_label),
                );
                let mut children = vec![
                    Self::provider_name_secondary(provider.name),
                    self.hero_with_word(sess, XLARGE_HERO_SIZE),
                    UiNode::caption(session_reset, 11.0, true),
                    Self::bar(self.metric_label(provider.session_label), sess),
                ];
                children.push(Self::bar(self.metric_label(provider.weekly_label), week));
                children.push(UiNode::caption(weekly_reset, 11.0, true));
                UiNode::VStack {
                    gap: 3.0,
                    padding: 0.0,
                    children,
                }
            }
            other => Self::state_column(idx, other),
        }
    }

    fn request_fetch(&mut self) {
        self.last_fetch_request_ms = self.last_timestamp_ms.max(1);
        let _ = host_open_uri("deskkit-action://ai/fetch");
    }
}

/// 在各組之後各插入一個彈性間隔（`[組, 間隔, 組, 間隔, …]`）：剩餘高度平均分到
/// 各組之間與最後一組下方。
fn spread_groups(groups: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(groups.len() * 2);
    for group in groups {
        out.push(group);
        out.push(UiNode::Spacer);
    }
    out
}
/// 卡片內距 (DIP)：內容落在左上 16 DIP 內距處。
const CARD_PADDING: f32 = 16.0;
/// 4×2 並列欄大數字字級 (DIP)。
const MEDIUM_HERO_SIZE: f32 = 24.0;
/// 4×4 堆疊組大數字字級 (DIP)。
const LARGE_HERO_SIZE: f32 = 26.0;
/// 6×4 並列欄大數字字級 (DIP)。
const XLARGE_HERO_SIZE: f32 = 36.0;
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

    /// 4×4 主體直欄內的服務組只取內容高度（不均分剩餘高度），組間剩餘空間由
    /// 彈性間隔吸收（見 [`spread_groups`]）。6×4 的並列欄保持等寬伸展，不受影響。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::Large4x4 {
            // 主體直欄為根直欄的唯一子節點
            let root = flat.first().map(|n| n.id);
            let body = flat
                .iter()
                .find(|n| root.is_some() && n.parent == root)
                .map(|n| n.id);
            for group in flat.iter_mut().filter(|n| {
                body.is_some() && n.parent == body && matches!(n.kind, FlatNodeKind::VStack)
            }) {
                group.style.flex_grow = 0.0;
            }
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
        let active = self.nearest_enabled(self.active_idx);
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(active, ts),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(ts),
            WidgetSize::XLarge6x4 => self.render_xlarge(ts),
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
            assert!(
                buttons(&flat)
                    .iter()
                    .any(|(action, label)| action == "login_codex" && label == "登入 Codex"),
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
                .any(|(action, label)| action == "login_claude" && label == "登入 Claude")
        );
    }

    #[test]
    fn signed_in_shows_official_used_remaining_and_reset_time() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        let _ = w.on_wakeup(NOW_MS);

        // 4×2：三個服務並列；Codex 欄是大數字「58% 剩餘」、進度條與每週剩餘一行；
        // 未登入的 Claude 與同步中的 Gemini 欄只有狀態文字
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_hero_word(&flat, "58%", "剩餘");
        for name in ["Codex", "Claude", "Gemini"] {
            assert!(has_text(&flat, name), "{name}");
        }
        assert!(has_text(&flat, "每週剩餘 71%"));
        let b = bars(&flat);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0.is_empty() && b[0].2 == SemanticColor::Accent);
        assert!(has_text(&flat, "尚未登入"));
        assert!(has_text(&flat, "同步中…"));
        assert!(buttons(&flat).contains(&("login_claude".to_string(), "登入 Claude".to_string())));
        // 4×2 以上是並列／堆疊版面，沒有切換鈕
        assert!(buttons(&flat).iter().all(|(a, _)| a != "next_provider"));

        // 2×2：大數字正下方是 5 小時額度自己的進度條（58%），每週額度只剩一行文字
        let small = flat_for(&w, WidgetSize::Small2x2);
        assert_hero_word(&small, "58%", "剩餘");
        assert!(has_text(&small, "5 小時額度"));
        assert!(has_text(&small, "2 小時 06 分後重置"));
        assert!(has_text(&small, "每週額度剩餘 71%"));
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
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, ratio, .. }
                if label == "每週額度剩餘" && value_text == "71%" && (ratio - 0.71).abs() < 1e-4
        )));
        // 其他服務（Claude 未登入）以狀態欄呈現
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
        // 不以固定週期推估倒數（4×2 不顯示重置時間）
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
        let flat = flat_for(&fresh, WidgetSize::Medium4x2);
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
        // 只有 Codex 欄有進度條（無標籤）；Claude／Gemini 沒有數字與進度條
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

    #[test]
    fn large_groups_share_the_spare_height_between_them() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        let flat = flat_for(&w, WidgetSize::Large4x4);
        let root = &flat[0];
        assert!(matches!(root.kind, FlatNodeKind::VStack));
        // 根直欄的唯一子節點是主體直欄；主體裡三個服務組只取內容高度，
        // 每組之後一個彈性間隔（剩餘高度平均分到組間與底部，不全堆在卡片底）
        let top: Vec<&FlatUiNode> = flat.iter().filter(|n| n.parent == Some(root.id)).collect();
        assert_eq!(top.len(), 1);
        let body = top[0];
        assert!(matches!(body.kind, FlatNodeKind::VStack));
        let children: Vec<&FlatUiNode> =
            flat.iter().filter(|n| n.parent == Some(body.id)).collect();
        let kinds: Vec<&str> = children
            .iter()
            .map(|n| match n.kind {
                FlatNodeKind::VStack if n.style.flex_grow.abs() < f32::EPSILON => "G",
                FlatNodeKind::Spacer => "S",
                _ => "?",
            })
            .collect();
        assert_eq!(kinds, ["G", "S", "G", "S", "G", "S"]);
        // 三組的每週進度條依序是 71%／90%／10%
        let weekly: Vec<f32> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { label, ratio, .. } if label == "每週額度剩餘" => {
                    Some(*ratio)
                }
                _ => None,
            })
            .collect();
        assert_eq!(weekly.len(), 3, "{weekly:?}");
        assert!((weekly[0] - 0.71).abs() < 1e-4);
        assert!((weekly[1] - 0.90).abs() < 1e-4);
        assert!((weekly[2] - 0.10).abs() < 1e-4);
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

    /// Gemini 與 `OpenRouter` 的登入動作、`OpenRouter` 自己的「額度」標籤（沒有 5 小時視窗、
    /// 每週指標顯示破折號）。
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
                .any(|(action, label)| action == "login_gemini" && label == "登入 Gemini"),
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
                .any(|(action, label)| action == "login_openrouter" && label == "登入 OpenRouter"),
            "{:?}",
            buttons(&flat)
        );
        // 有數據時：指標標籤是「額度」而不是「5 小時額度」，每週指標顯示破折號
        w.apply_live_state("v1|ok|2|openrouter,ok,26,,,");
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert_hero_word(&flat, "74%", "剩餘");
        assert!(has_text(&flat, "額度"));
        assert!(!has_text(&flat, "5 小時額度"));
        assert!(has_text(&flat, "每週額度剩餘 —"));
    }

    /// 未登入的並列欄底部有一顆「登入」鈕觸發該服務的登入動作；它是無圖示的一般膠囊鈕。
    #[test]
    fn signed_out_columns_have_login_buttons() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        let row = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "Claude"))
            .and_then(|n| n.parent);
        let in_row: Vec<(String, String, Option<String>)> = flat
            .iter()
            .filter(|n| row.is_some() && n.parent == row)
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Button {
                    action_id,
                    label,
                    icon,
                    ..
                } => Some((action_id.clone(), label.clone(), icon.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            in_row,
            [("login_claude".to_string(), "登入 Claude".to_string(), None)]
        );
        assert!(!w.on_action("login_claude"));
        // 兩個服務都未登入：4×4 的兩欄各自有登入鈕
        let mut none = AiUsageWidget::default();
        assert!(
            none.on_init(&format!(
                "ai_live_state = v1|ok|{NOW_S}|codex,signed_out,,,,|claude,signed_out,,,,"
            ))
            .is_ok()
        );
        let flat = flat_for(&none, WidgetSize::Large4x4);
        assert!(buttons(&flat).contains(&("login_codex".to_string(), "登入 Codex".to_string())));
        assert!(buttons(&flat).contains(&("login_claude".to_string(), "登入 Claude".to_string())));
    }

    /// 4×2：最多三個服務並列，每欄是等寬伸展的直欄（有資料者在前、其後依設定順序）。
    #[test]
    fn medium_shows_up_to_three_equal_columns() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        let root = &flat[0];
        assert!(matches!(root.kind, FlatNodeKind::HStack));
        let columns: Vec<&FlatUiNode> = flat.iter().filter(|n| n.parent == Some(root.id)).collect();
        assert_eq!(columns.len(), 3);
        for column in &columns {
            assert!(matches!(column.kind, FlatNodeKind::VStack));
            assert!((column.style.flex_grow - 1.0).abs() < f32::EPSILON);
        }
        // 三欄依序是 Codex、Claude、Gemini（都有數據，依固定順序）
        let names: Vec<String> = columns
            .iter()
            .map(|c| {
                flat.iter()
                    .filter(|n| n.parent == Some(c.id))
                    .find_map(|n| match &n.kind {
                        FlatNodeKind::Text {
                            content,
                            weight: 600,
                            color: SemanticColor::Secondary,
                            ..
                        } => Some(content.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(names, ["Codex", "Claude", "Gemini"]);
    }

    /// 6×4：三個服務各佔一直欄，每欄有 5 小時與每週兩條進度條與重置倒數。
    #[test]
    fn xlarge_shows_three_columns_with_both_bars() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        let flat = flat_for(&w, WidgetSize::XLarge6x4);
        let root = &flat[0];
        assert!(matches!(root.kind, FlatNodeKind::HStack));
        let columns: Vec<&FlatUiNode> = flat.iter().filter(|n| n.parent == Some(root.id)).collect();
        assert_eq!(columns.len(), 3);
        for column in &columns {
            assert!(matches!(column.kind, FlatNodeKind::VStack));
            assert!((column.style.flex_grow - 1.0).abs() < f32::EPSILON);
        }
        // 每欄兩條有標籤的進度條：5 小時視窗與每週視窗
        let labels: Vec<String> = bars(&flat).iter().map(|(l, _, _)| l.clone()).collect();
        assert_eq!(
            labels.iter().filter(|l| *l == "5 小時額度剩餘").count(),
            3,
            "{labels:?}"
        );
        assert_eq!(
            labels.iter().filter(|l| *l == "每週額度剩餘").count(),
            3,
            "{labels:?}"
        );
        // 每週重置倒數：Codex 3 天、Claude 5 天、Gemini 1 天
        assert!(has_text(&flat, "每週額度 3 天 0 小時後重置"));
        assert!(has_text(&flat, "每週額度 5 天 0 小時後重置"));
        assert!(has_text(&flat, "每週額度 1 天 0 小時後重置"));
    }

    /// 「已使用」閱讀模式套用到整張卡：任何尺寸都不出現「剩餘」，大數字換成已用值。
    #[test]
    fn metric_mode_used_applies_to_every_account() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&three_signed_in()).is_ok());
        assert!(w.on_config_changed("metric_mode = used").is_ok());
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
