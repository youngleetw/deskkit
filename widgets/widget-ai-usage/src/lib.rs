//! 官方內建小工具：AI 使用量（登入後顯示官方的已用量、剩餘量與重置時間）。
//!
//! 設計原則：
//! - **只顯示官方數據**：所有百分比與重置時間都來自使用者登入後、由宿主向官方網站
//!   取得的結果（以 `ai_live_state` 回寫）。小工具不提供任何手動輸入的數值，也不推估重置時間；
//!   官方沒有回報的欄位一律顯示破折號。
//! - **未登入就不顯示數字**：卡面改為登入引導與「登入」按鈕。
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

/// 顯示佈局模式：單一服務的兩個視窗，或並列各服務。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Focus,
    Overview,
}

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
    /// 短時段視窗的卡面標籤（與 [`SESSION_WINDOW`] 同義，但每家服務各自擁有）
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

/// 背景同步的最短 / 預設間隔（分鐘）。
const MIN_SYNC_INTERVAL_MIN: u16 = 10;
const DEFAULT_SYNC_INTERVAL_MIN: u16 = 15;
/// 一般性的短時段標籤（僅用於總覽標題列與「其他服務」區塊標題：並列多家服務，
/// 沒有單一服務的標籤可用；各服務自己的標籤在 [`Provider::session_label`]）。
///
/// 一律寫「額度」：「5 小時剩餘」緊接「2 小時 06 分後重置」會被讀成「還剩 5 小時」。
const SESSION_WINDOW: &str = "5 小時額度";
/// 一般性的每週標籤（僅用於總覽的每週數值列；各服務自己的標籤在 [`Provider::weekly_label`]）。
const WEEKLY_WINDOW: &str = "每週額度";
/// 總覽版面的卡片標題（並列多家服務，無單一服務名稱可作標題）。
const OVERVIEW_TITLE: &str = "AI 使用量";

/// AI 使用量小工具實例狀態。
#[derive(Debug)]
pub struct AiUsageWidget {
    active_idx: usize,
    view_mode: ViewMode,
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
            view_mode: ViewMode::Focus,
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
                "view_mode" => {
                    self.view_mode = if val == "overview" {
                        ViewMode::Overview
                    } else {
                        ViewMode::Focus
                    };
                }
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

    /// 無法顯示數值時的短提示（用於總覽與其他服務列）。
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

    /// 是否有兩個以上的服務可切換（標題列右側才有「›」切換鈕）。
    fn has_switch(&self) -> bool {
        self.enabled_indices().count() > 1
    }

    /// 標題列：服務名稱；有兩個以上的服務可切換時右側附切換鈕。
    ///
    /// 有切換鈕時為 `[左緣留白, 標題, 間距, 「›」圓鍵, 右緣留白]` 五格單欄格線（同便條的「+」鈕）：
    /// `on_render_flat` 依卡片寬度設定五格的伸展係數（見 [`header_shares`]），「›」鈕收成
    /// 30 DIP 圓鍵並與標題垂直置中，左右留白格把標題與圓鍵推回 16 DIP 內距線上。
    fn header(&self, name: &str) -> UiNode {
        if !self.has_switch() {
            return UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![Self::title_node(name), UiNode::Spacer],
            };
        }
        let cell = |children: Vec<UiNode>| UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children,
        };
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                cell(Vec::new()),
                cell(vec![UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![Self::title_node(name), UiNode::Spacer],
                }]),
                cell(Vec::new()),
                cell(vec![Self::next_button()]),
                cell(Vec::new()),
            ],
        }
    }

    /// 帶標題列的卡片外框：`[標題列, 主體直欄]`，標題列與主體之間為 `gap`。
    ///
    /// 有切換鈕時根直欄內距少 [`HEADER_LIFT`]（30 DIP 圓鍵與標題置中，標題仍落在左上 16 DIP 內距處），
    /// 主體直欄再補回同量內距，四邊仍在 16 DIP 內距線上。
    fn framed(&self, name: &str, gap: f32, body_gap: f32, body: Vec<UiNode>) -> UiNode {
        let lifted = self.has_switch();
        UiNode::VStack {
            gap,
            padding: if lifted {
                CARD_PADDING - HEADER_LIFT
            } else {
                CARD_PADDING
            },
            children: vec![
                self.header(name),
                UiNode::VStack {
                    gap: body_gap,
                    padding: if lifted { HEADER_LIFT } else { 0.0 },
                    children: body,
                },
            ],
        }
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

    /// 其他服務的純文字列：「名稱 …… 百分比」；無數值時右側以次要色顯示狀態。
    ///
    /// `primary_login`：未登入列尾的「登入」是否為卡面的主要動作（強調色實心膠囊）。
    /// 焦點服務本身也未登入時，卡面主體已有「登入 …」引導按鈕，列尾維持一般灰色膠囊，
    /// 不讓較小的列尾按鈕比主體按鈕更搶眼。
    fn other_row(&self, idx: usize, primary_login: bool) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.shown(idx);
        let (value, color, weight) = match shown {
            Shown::Data { quota, .. } => match self.metric(quota.session_used_pct) {
                Some((value, SemanticColor::Accent)) => {
                    (format!("{value}%"), SemanticColor::Primary, 500)
                }
                Some((value, status)) => (format!("{value}%"), status, 500),
                None => ("—".to_string(), SemanticColor::Secondary, 400),
            },
            other => (
                Self::state_note(other).to_string(),
                SemanticColor::Secondary,
                400,
            ),
        };
        let mut children = vec![
            UiNode::Text {
                content: provider.name.to_string(),
                size: 12.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::Spacer,
            UiNode::Text {
                content: value,
                size: 12.0,
                weight,
                color,
                tabular_nums: true,
                ellipsis: false,
            },
        ];
        // 未登入：列尾一顆「登入」膠囊鈕，直接開啟該服務的官方登入視窗；為卡面主要動作時
        // 以純文字主要按鈕（圖示只寫樣式後綴 `:primary`）畫成強調色實心膠囊、白字
        if shown == Shown::SignedOut {
            children.push(UiNode::Button {
                action_id: provider.login_action.to_string(),
                label: "登入".to_string(),
                icon: primary_login.then(|| PRIMARY_STYLE.to_string()),
            });
        }
        UiNode::HStack {
            gap: 8.0,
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
        let mut children = vec![Self::title_node(provider.name)];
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

    /// 4×2 焦點：左側 5 小時大數字與重置倒數，右側兩個視窗的進度條與每週重置倒數。
    fn render_medium_focus(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.shown(idx);
        let body = match shown {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                let week = self.metric(quota.weekly_used_pct);
                let session_reset = if stale {
                    "無法更新，為上次結果".to_string()
                } else {
                    Self::reset_phrase(quota.session_reset_s, ts)
                        .unwrap_or_else(|| Self::NO_RESET.to_string())
                };
                let weekly_reset = Self::reset_phrase(quota.weekly_reset_s, ts).map_or_else(
                    || Self::NO_RESET.to_string(),
                    |p| format!("{} {p}", provider.weekly_label),
                );
                UiNode::HStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: vec![
                                self.hero_with_word(sess, 36.0),
                                UiNode::caption(provider.session_label, 11.0, true),
                                UiNode::caption(session_reset, 11.0, true),
                            ],
                        },
                        UiNode::VStack {
                            gap: 6.0,
                            padding: 0.0,
                            children: vec![
                                Self::bar(self.metric_label(provider.session_label), sess),
                                Self::bar(self.metric_label(provider.weekly_label), week),
                                UiNode::caption(weekly_reset, 11.0, true),
                            ],
                        },
                    ],
                }
            }
            other => UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: Self::state_panel(provider, other, false),
            },
        };
        self.framed(provider.name, 6.0, 0.0, vec![body])
    }

    /// 4×2 總覽：每個有數據的服務一條 5 小時進度條（標籤附重置倒數），底部一行每週數值。
    ///
    /// 沒有數據的服務（未登入、同步中、失敗）只佔一行「名稱 …… 狀態」，不畫空進度條
    /// （空條看起來像剩 0%）。標題、服務列與每週數值之間以彈性間隔平分剩餘高度，
    /// 收合後的內容在卡片內上下平衡，不把空白全堆在底部。
    fn render_medium_overview(&self, ts: u64) -> UiNode {
        let mut children = vec![
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    Self::title_node(OVERVIEW_TITLE),
                    UiNode::Spacer,
                    UiNode::caption(self.metric_label(SESSION_WINDOW), 11.0, true),
                ],
            },
            UiNode::Spacer,
        ];
        let mut weekly_parts: Vec<String> = Vec::new();
        for idx in self.enabled_indices() {
            let provider = PROVIDERS[idx];
            match self.shown(idx) {
                Shown::Data { quota, stale } => {
                    let suffix = if stale {
                        "無法更新".to_string()
                    } else {
                        Self::reset_phrase(quota.session_reset_s, ts)
                            .unwrap_or_else(|| Self::NO_RESET.to_string())
                    };
                    children.push(Self::bar(
                        format!("{} · {suffix}", provider.name),
                        self.metric(quota.session_used_pct),
                    ));
                    if let Some((value, _)) = self.metric(quota.weekly_used_pct) {
                        weekly_parts.push(format!("{} {value}%", provider.name));
                    }
                }
                _ => children.push(self.other_row(idx, true)),
            }
        }
        children.push(UiNode::Spacer);
        if !weekly_parts.is_empty() {
            children.push(UiNode::caption(
                format!(
                    "{}  {}",
                    self.metric_label(WEEKLY_WINDOW),
                    weekly_parts.join(" · ")
                ),
                11.0,
                true,
            ));
        }
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children,
        }
    }

    /// 4×4：焦點服務的兩個視窗完整資訊，下方列出其他服務。
    fn render_large(&self, idx: usize, ts: u64) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.shown(idx);
        let mut groups: Vec<UiNode> = Vec::with_capacity(3);
        // 標題列與焦點群組的間距：有數據時大數字緊貼標題列（2 DIP），引導區塊略鬆（4 DIP）
        let header_gap = if matches!(shown, Shown::Data { .. }) {
            2.0
        } else {
            4.0
        };
        match shown {
            Shown::Data { quota, stale } => {
                let sess = self.metric(quota.session_used_pct);
                let week = self.metric(quota.weekly_used_pct);
                let session_reset = if stale {
                    "無法更新，顯示上次結果".to_string()
                } else {
                    Self::reset_phrase(quota.session_reset_s, ts)
                        .unwrap_or_else(|| Self::NO_RESET.to_string())
                };
                // 焦點群組：大數字與說明就是下方短時段進度條的標籤，三者緊貼成一組
                groups.push(UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 12.0,
                            padding: 0.0,
                            children: vec![
                                // 「58% 剩餘」只佔內容寬度（巢狀橫列不伸展），右側說明欄取得其餘寬度
                                self.hero_with_word(sess, LARGE_HERO_SIZE),
                                UiNode::VStack {
                                    gap: 1.0,
                                    padding: 0.0,
                                    children: vec![
                                        UiNode::Text {
                                            content: provider.session_label.to_string(),
                                            size: 12.0,
                                            weight: 500,
                                            color: SemanticColor::Primary,
                                            tabular_nums: true,
                                            ellipsis: true,
                                        },
                                        UiNode::caption(session_reset, 11.0, true),
                                    ],
                                },
                            ],
                        },
                        UiNode::ProgressBar {
                            label: String::new(),
                            ratio: sess
                                .map_or(0.0, |(v, _)| (f32::from(v) / 100.0).clamp(0.0, 1.0)),
                            value_text: String::new(),
                            color: sess.map_or(SemanticColor::Secondary, |(_, c)| c),
                        },
                    ],
                });
                // 每週群組：進度條標籤與右端數值、填色長度是同一個指標（例：「每週額度剩餘 … 71%」），
                // 重置倒數緊接在下方
                let weekly_reset = Self::reset_phrase(quota.weekly_reset_s, ts)
                    .unwrap_or_else(|| Self::NO_RESET.to_string());
                groups.push(UiNode::VStack {
                    gap: 3.0,
                    padding: 0.0,
                    children: vec![
                        Self::bar(self.metric_label(provider.weekly_label), week),
                        UiNode::caption(weekly_reset, 11.0, true),
                    ],
                });
            }
            other => groups.push(UiNode::VStack {
                gap: 4.0,
                padding: 0.0,
                children: Self::state_panel(provider, other, false),
            }),
        }
        // 其餘服務的短時段額度：純文字列
        let others: Vec<usize> = self.enabled_indices().filter(|i| *i != idx).collect();
        if !others.is_empty() {
            let mut rows = vec![UiNode::caption(
                format!("其他服務 · {}", self.metric_label(SESSION_WINDOW)),
                11.0,
                true,
            )];
            let primary_login = shown != Shown::SignedOut;
            rows.extend(others.into_iter().map(|i| self.other_row(i, primary_login)));
            groups.push(UiNode::VStack {
                gap: 10.0,
                padding: 0.0,
                children: rows,
            });
        }
        self.framed(
            provider.name,
            header_gap,
            LARGE_GROUP_GAP / 2.0,
            spread_groups(groups),
        )
    }

    fn request_fetch(&mut self) {
        self.last_fetch_request_ms = self.last_timestamp_ms.max(1);
        let _ = host_open_uri("deskkit-action://ai/fetch");
    }
}

/// 4×4 / 6×4 主區塊、本週區塊與其他服務區塊之間的最小間距 (DIP)：區塊只取內容高度
/// （見 `on_render_flat`），主體直欄的列距為其一半，區塊之間與最後一組下方各夾一個彈性間隔
/// （見 [`spread_groups`]），卡高剩餘的空白平均分到各組之間與底部，不全堆在卡片底。
const LARGE_GROUP_GAP: f32 = 20.0;
/// 純文字主要按鈕的圖示欄位：只有樣式後綴，宿主畫成強調色實心膠囊、白字、不預留圖示寬度。
const PRIMARY_STYLE: &str = ":primary";

/// 在各區塊之後各插入一個彈性間隔（`[組, 間隔, 組, 間隔, …]`）：剩餘高度平均分到
/// 區塊之間與最後一組下方，第一組仍緊貼標題列。
fn spread_groups(groups: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(groups.len() * 2);
    for group in groups {
        out.push(group);
        out.push(UiNode::Spacer);
    }
    out
}
/// 卡片內距 (DIP)：標題落在左上 16 DIP 內距處。
const CARD_PADDING: f32 = 16.0;
/// 「›」切換鈕高出標題文字的一半 (DIP)：30 DIP 圓鍵與約 18 DIP 高的標題垂直置中時的上下差。
const HEADER_LIFT: f32 = 6.0;
/// 標題列右上「›」圓鍵的邊長 (DIP)：宿主純圖示鈕的最小寬度，與高度相同即為圓形。
const SWITCH_KEY_DIP: f32 = 30.0;
/// 標題區與「›」圓鍵之間的間距 (DIP)。
const SWITCH_KEY_GAP: f32 = 8.0;

/// 有切換鈕時標題列五格的伸展係數（格寬與係數成正比，總和即標題列寬度 DIP）。
fn header_shares(card_width: f32) -> [f32; 5] {
    let row = (card_width - 2.0 * (CARD_PADDING - HEADER_LIFT)).max(0.0);
    [
        HEADER_LIFT,
        (row - 2.0 * HEADER_LIFT - SWITCH_KEY_GAP - SWITCH_KEY_DIP).max(1.0),
        SWITCH_KEY_GAP,
        SWITCH_KEY_DIP,
        HEADER_LIFT,
    ]
}
/// 4×4 / 6×4 焦點大數字字級 (DIP)。
const LARGE_HERO_SIZE: f32 = 56.0;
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

    /// 標題列五格依卡片寬度分配（見 [`header_shares`]）：「›」切換鈕收成 30 DIP 圓鍵、
    /// 與標題垂直置中，標題與圓鍵都落在 16 DIP 內距線上。
    ///
    /// 4×4 / 6×4 的主區塊、本週區塊與其他服務區塊只取內容高度（不均分剩餘高度），
    /// 區塊之間恰為固定間距，剩餘空間留在卡片底部。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let root = flat.first().map(|n| n.id);
        if matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            // 主體直欄為根直欄的最後一個子節點（標題列之後）
            let body = flat
                .iter()
                .rev()
                .find(|n| root.is_some() && n.parent == root)
                .map(|n| n.id);
            for group in flat.iter_mut().filter(|n| {
                body.is_some() && n.parent == body && matches!(n.kind, FlatNodeKind::VStack)
            }) {
                group.style.flex_grow = 0.0;
            }
        }
        let key_cell = flat
            .iter()
            .find(|n| {
                matches!(
                    &n.kind,
                    FlatNodeKind::Button { action_id, .. } if action_id == "next_provider"
                )
            })
            .and_then(|n| n.parent);
        let header = flat
            .iter()
            .find(|n| key_cell == Some(n.id))
            .and_then(|n| n.parent);
        let mut shares = header_shares(ctx.width_dip).into_iter();
        for cell in flat
            .iter_mut()
            .filter(|n| header.is_some() && n.parent == header)
        {
            if let Some(share) = shares.next() {
                cell.style.flex_grow = share;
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
            WidgetSize::Medium4x2 => match self.view_mode {
                ViewMode::Focus => self.render_medium_focus(active, ts),
                ViewMode::Overview => self.render_medium_overview(ts),
            },
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(active, ts),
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

    const ALL_SIZES: [WidgetSize; 3] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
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

        // 4×2：大數字「58%」後接「剩餘」、5 小時與每週的官方重置倒數；進度條標籤寫明「剩餘」
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        assert_hero_word(&flat, "58%", "剩餘");
        assert!(has_text(&flat, "5 小時額度"));
        assert!(has_text(&flat, "2 小時 06 分後重置"));
        assert!(has_text(&flat, "每週額度 3 天 11 小時後重置"));
        let b = bars(&flat);
        assert!(b.contains(&(
            "5 小時額度剩餘".to_string(),
            "58%".to_string(),
            SemanticColor::Accent
        )));
        assert!(b.contains(&(
            "每週額度剩餘".to_string(),
            "71%".to_string(),
            SemanticColor::Accent
        )));
        // 已登入時卡面沒有登入按鈕
        assert!(buttons(&flat).iter().all(|(a, _)| a == "next_provider"));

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
        let large = flat_for(&w, WidgetSize::Large4x4);
        assert_hero_word(&large, "58%", "剩餘");
        assert!(has_text(&large, "5 小時額度"));
        assert!(has_text(&large, "2 小時 06 分後重置"));
        assert!(has_text(&large, "3 天 11 小時後重置"));
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, ratio, .. }
                if label == "每週額度剩餘" && value_text == "71%" && (ratio - 0.71).abs() < 1e-4
        )));
        // 其他服務（Claude 未登入）以狀態文字呈現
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
        assert!(bars(&flat).contains(&(
            "每週額度已用".to_string(),
            "29%".to_string(),
            SemanticColor::Accent
        )));
        assert!(texts(&flat).iter().all(|t| !t.contains("剩餘")));
    }

    /// 大數字與指標名稱同在一列：數字之後緊接 13 DIP 次要色的指標名稱。
    fn assert_hero_word(flat: &[FlatUiNode], number: &str, word: &str) {
        let hero = flat.iter().find(|n| {
            matches!(&n.kind, FlatNodeKind::Text { content, size, .. }
                if content == number && *size >= 34.0)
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
        assert!(
            bars(&flat)
                .iter()
                .any(|(l, v, _)| l == "每週額度剩餘" && v == "—")
        );
        // 不以固定週期推估倒數
        assert!(texts(&flat).iter().all(|t| !t.contains("後重置")));
        assert!(has_text(&flat, "重置時間未提供"));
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
    fn overview_lists_each_enabled_provider_with_its_own_reset_time() {
        let mut w = AiUsageWidget::default();
        let cfg = format!(
            "view_mode = overview\nai_live_state = v1|ok|{NOW_S}|codex,ok,85,36,{},|claude,ok,95,29,{},",
            NOW_S + 3_600,
            NOW_S + 30 * 60
        );
        assert!(w.on_init(&cfg).is_ok());
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        let b = bars(&flat);
        assert_eq!(b.len(), 2);
        assert!(b.contains(&(
            "Codex · 1 小時 00 分後重置".to_string(),
            "15%".to_string(),
            SemanticColor::Warning
        )));
        assert!(b.contains(&(
            "Claude · 30 分鐘後重置".to_string(),
            "5%".to_string(),
            SemanticColor::Danger
        )));
        assert!(has_text(&flat, "AI 使用量"));
        assert!(has_text(&flat, "5 小時額度剩餘"));
        assert!(has_text(&flat, "每週額度剩餘  Codex 64% · Claude 71%"));

        // 標題列與每週數值之間，服務列上下各有一個彈性間隔（內容在卡片內上下平衡）。
        // 沒有數據的 Gemini 與 OpenRouter 各佔一列文字列（同步中）。
        let root_kinds: Vec<&str> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| match n.kind {
                FlatNodeKind::Spacer => "S",
                FlatNodeKind::ProgressBar { .. } => "B",
                FlatNodeKind::HStack => "H",
                _ => "T",
            })
            .collect();
        assert_eq!(root_kinds, ["H", "S", "B", "B", "H", "H", "S", "T"]);

        // 只留 Codex：總覽只剩 Codex，焦點版面也不再有切換鈕
        assert!(
            w.on_config_changed(&format!(
                "{cfg}\nshow_claude = false\nshow_gemini = false\nshow_openrouter = false"
            ))
            .is_ok()
        );
        assert_eq!(bars(&flat_for(&w, WidgetSize::Medium4x2)).len(), 1);
        assert!(w.on_config_changed("view_mode = focus").is_ok());
        let focus = flat_for(&w, WidgetSize::Large4x4);
        assert_eq!(buttons(&focus), Vec::new());
        assert!(!has_text(&focus, "Claude"));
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

    /// 總覽中沒有數據的服務只佔一行「名稱 …… 次要色狀態」，不畫看起來像剩 0% 的空進度條。
    #[test]
    fn overview_shows_signed_out_provider_as_a_text_row_without_a_bar() {
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init(&format!("view_mode = overview\n{}", signed_in_codex()))
                .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Medium4x2);
        let b = bars(&flat);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0.starts_with("Codex"));
        assert!(b.iter().all(|(label, _, _)| !label.contains("Claude")));
        // 「Claude」與「尚未登入」同在一列，狀態為次要色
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
        assert!(has_text(&flat, "每週額度剩餘  Codex 71%"));
        // 兩家都沒有數據：沒有任何進度條
        let mut none = AiUsageWidget::default();
        assert!(
            none.on_init(
                "view_mode = overview\nai_live_state = v1|ok|1|codex,signed_out,,,,|claude,signed_out,,,,"
            )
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
        assert!(w.on_init(&signed_in_codex()).is_ok());
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = flat_for(&w, size);
            let root = &flat[0];
            assert!(matches!(root.kind, FlatNodeKind::VStack));
            // 根直欄：[標題列, 主體直欄]；主體直欄列距 10 DIP（組與組之間至少 20 DIP）
            let top: Vec<&FlatUiNode> = flat.iter().filter(|n| n.parent == Some(root.id)).collect();
            assert_eq!(top.len(), 2, "{size:?}");
            let body = top[1];
            assert!(matches!(body.kind, FlatNodeKind::VStack));
            assert!(
                (body.style.gap * 2.0 - LARGE_GROUP_GAP).abs() < 0.01,
                "{size:?}"
            );
            assert!((LARGE_GROUP_GAP - 20.0).abs() < f32::EPSILON);
            let children: Vec<&FlatUiNode> =
                flat.iter().filter(|n| n.parent == Some(body.id)).collect();
            // 主區塊、每週區塊、其他服務區塊：三組只取內容高度，每組之後一個彈性間隔
            // （剩餘高度平均分到組間與底部，不全堆在卡片底）
            let kinds: Vec<&str> = children
                .iter()
                .map(|n| match n.kind {
                    FlatNodeKind::VStack if n.style.flex_grow.abs() < f32::EPSILON => "G",
                    FlatNodeKind::Spacer => "S",
                    _ => "?",
                })
                .collect();
            assert_eq!(kinds, ["G", "S", "G", "S", "G", "S"], "{size:?}");
        }
    }

    /// 「›」切換鈕是 30 DIP 圓鍵、與標題垂直置中：標題列為五格單欄格線（伸展係數依卡片寬度），
    /// 根直欄內距少 6 DIP、主體直欄補回 6 DIP，標題與圓鍵都落在 16 DIP 內距線上。
    #[test]
    fn switch_button_is_a_round_key_centred_on_the_title() {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&signed_in_codex()).is_ok());
        for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
            let flat = flat_for(&w, size);
            let width = FrameContext::for_size(size, ThemeMode::Dark, 1.0).width_dip;
            let parent_of = |id: Option<u32>| {
                flat.iter()
                    .find(|n| Some(n.id) == id)
                    .and_then(|n| n.parent)
            };
            let button = flat.iter().find(|n| {
                matches!(
                    &n.kind,
                    FlatNodeKind::Button { action_id, .. } if action_id == "next_provider"
                )
            });
            let header = parent_of(button.and_then(|n| n.parent));
            let cells: Vec<f32> = flat
                .iter()
                .filter(|n| header.is_some() && n.parent == header)
                .inspect(|n| assert!(matches!(n.kind, FlatNodeKind::Grid { columns: 1 })))
                .map(|n| n.style.flex_grow)
                .collect();
            assert_eq!(cells, header_shares(width), "{size:?}");
            assert!((cells[3] - SWITCH_KEY_DIP).abs() < 0.01);
            assert!((cells.iter().sum::<f32>() - (width - 20.0)).abs() < 0.01);
            // 標題在標題列第二格內
            let title = flat.iter().find(|n| {
                matches!(&n.kind, FlatNodeKind::Text { content, weight: 600, .. } if content == "Codex")
            });
            let title_cell = parent_of(title.and_then(|n| n.parent));
            assert!(title_cell.is_some() && parent_of(title_cell) == header);
            // 根直欄內距 10、主體直欄內距 6：四邊仍在 16 DIP 內距線上
            assert_eq!(header, Some(flat[1].id));
            assert!((flat[0].style.padding - 10.0).abs() < 0.01);
            let body = flat.iter().rev().find(|n| n.parent == Some(flat[0].id));
            assert!(body.is_some_and(|n| (n.style.padding - 6.0).abs() < 0.01));
        }
        // 只啟用一個服務：沒有切換鈕，標題列維持一般 16 DIP 內距
        assert!(
            w.on_config_changed(
                "show_claude = false\nshow_gemini = false\nshow_openrouter = false"
            )
            .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Large4x4);
        assert_eq!(buttons(&flat), Vec::new());
        assert!((flat[0].style.padding - CARD_PADDING).abs() < 0.01);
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

    /// 其他服務列未登入時，列尾有一顆「登入」鈕觸發該服務的登入動作；它是卡面唯一的主要動作，
    /// 以純文字主要按鈕（圖示只有 `:primary` 樣式後綴）畫成強調色實心膠囊。
    #[test]
    fn signed_out_other_row_has_a_login_button() {
        for (view, size) in [
            ("overview", WidgetSize::Medium4x2),
            ("focus", WidgetSize::Large4x4),
        ] {
            let mut w = AiUsageWidget::default();
            assert!(
                w.on_init(&format!("view_mode = {view}\n{}", signed_in_codex()))
                    .is_ok()
            );
            let flat = flat_for(&w, size);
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
                [(
                    "login_claude".to_string(),
                    "登入".to_string(),
                    Some(":primary".to_string())
                )],
                "{view}"
            );
            assert!(!w.on_action("login_claude"));
        }
        // 兩個服務都未登入：主體已有「登入 Codex」引導鈕，列尾「登入」維持一般膠囊
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init(&format!(
                "ai_live_state = v1|ok|{NOW_S}|codex,signed_out,,,,|claude,signed_out,,,,"
            ))
            .is_ok()
        );
        let flat = flat_for(&w, WidgetSize::Large4x4);
        assert!(buttons(&flat).contains(&("login_codex".to_string(), "登入 Codex".to_string())));
        let row_login = flat.iter().find_map(|n| match &n.kind {
            FlatNodeKind::Button {
                action_id, icon, ..
            } if action_id == "login_claude" => Some(icon.clone()),
            _ => None,
        });
        assert_eq!(row_login, Some(None));
    }
}
