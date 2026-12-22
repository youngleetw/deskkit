//! 官方用量的資料模型與 `ai_live_state` 線路格式（v2，並相容舊版 v1）。

use deskkit_sdk::SemanticColor;

/// 支援官方登入同步的服務。
#[derive(Debug, Clone, Copy)]
pub struct Provider {
    /// 識別碼（與宿主 `ai_live_state`、設定鍵 `show_<key>` 及動作參數一致）
    pub key: &'static str,
    /// 區塊標題用的完整名稱
    pub title: &'static str,
    /// 窄欄與未登入清單用的名稱
    pub name: &'static str,
    /// 2×2 與 4×2 精簡列用的短名稱
    pub short: &'static str,
    /// 卡面「登入」按鈕的動作 ID
    pub login_action: &'static str,
    /// 服務圖示的圖片節點名稱
    pub icon: &'static str,
    /// 額度充足時進度條的顏色
    pub color: SemanticColor,
}

/// 卡面上的固定順序。
pub const PROVIDERS: [Provider; 4] = [
    Provider {
        key: "gemini",
        title: "Google Antigravity",
        name: "Google Antigravity",
        short: "Antigravity",
        login_action: "login_gemini",
        icon: "antigravity",
        color: SemanticColor::Accent,
    },
    Provider {
        key: "claude",
        title: "Claude 訂閱（Pro/Max）",
        name: "Claude 訂閱",
        short: "Claude",
        login_action: "login_claude",
        icon: "claude",
        color: SemanticColor::Coral,
    },
    Provider {
        key: "codex",
        title: "ChatGPT / Codex 訂閱",
        name: "ChatGPT / Codex",
        short: "ChatGPT",
        login_action: "login_codex",
        icon: "openai",
        color: SemanticColor::Teal,
    },
    Provider {
        key: "openrouter",
        title: "OpenRouter",
        name: "OpenRouter",
        short: "OpenRouter",
        login_action: "login_openrouter",
        icon: "openrouter",
        color: SemanticColor::Purple,
    },
];
pub const PROVIDER_COUNT: usize = PROVIDERS.len();

pub fn provider_index(key: &str) -> Option<usize> {
    PROVIDERS.iter().position(|p| p.key == key)
}

/// 宿主回報的單一服務狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LiveStatus {
    /// 尚未取得任何同步結果
    #[default]
    Unknown,
    Ok,
    SignedOut,
    Error,
}

/// 額度的時段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Seconds(u64),
    /// 帳戶點數：沒有時段
    Credits,
    /// 官方沒有說明長度
    Unknown,
}

const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;

impl Window {
    fn parse(token: &str) -> Self {
        if token == "credits" {
            return Self::Credits;
        }
        match token.parse::<u64>() {
            Ok(secs) if secs > 0 => Self::Seconds(secs),
            _ => Self::Unknown,
        }
    }

    /// 依長度命名（例：`5 小時`、`每週`、`每月`、`3 天`）。
    pub fn label(self) -> String {
        /// 上游的長度偶爾差幾分鐘：2% 以內視為同一種時段
        const fn near(secs: u64, wanted: u64) -> bool {
            secs.abs_diff(wanted) * 50 <= wanted
        }
        let secs = match self {
            Self::Credits => return "點數".to_string(),
            Self::Unknown => return "額度".to_string(),
            Self::Seconds(secs) => secs,
        };
        if near(secs, DAY) {
            "每日".to_string()
        } else if near(secs, 7 * DAY) {
            "每週".to_string()
        } else if (28 * DAY..=31 * DAY).contains(&secs) {
            "每月".to_string()
        } else if near(secs, 365 * DAY) {
            "每年".to_string()
        } else if secs >= 2 * DAY {
            format!("{} 天", (secs + DAY / 2) / DAY)
        } else if secs >= HOUR {
            format!("{} 小時", (secs + HOUR / 2) / HOUR)
        } else {
            format!("{} 分鐘", (secs / 60).max(1))
        }
    }
}

/// 一項額度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quota {
    /// 所屬群組（例：`Gemini`、`Claude/GPT`）；服務只有一組額度時為空字串
    pub group: String,
    pub window: Window,
    pub used_pct: u8,
    /// 官方重置時間（Unix 秒）；沒有回報時為 `None`，絕不推估
    pub reset_s: Option<u64>,
}

/// 單一服務的官方用量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderUsage {
    pub status: LiveStatus,
    /// 方案名稱；官方沒有提供時為空字串
    pub plan: String,
    pub quotas: Vec<Quota>,
}

/// 卡面對單一服務的呈現狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown<'a> {
    /// 有官方數據可顯示；`stale` 表示最近一次更新失敗、顯示的是上一次的結果
    Data {
        usage: &'a ProviderUsage,
        stale: bool,
    },
    /// 還沒有結果，宿主正在向官方網站取得用量
    Syncing,
    /// 還沒有結果，也沒有正在進行的同步
    NoData,
    /// 尚未登入（或登入已失效）
    SignedOut,
    /// 取得失敗且沒有任何先前的結果
    Failed,
}

/// 宿主回報的全部用量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveUsage {
    /// 宿主回報最近一次登入 / 同步程序失敗
    host_failed: bool,
    /// 宿主正在同步
    syncing: bool,
    /// 最近一次成功取得用量的時間（Unix 秒）
    pub updated_s: Option<u64>,
    pub providers: [ProviderUsage; PROVIDER_COUNT],
}

/// 單一服務最多接受的額度數。
const MAX_QUOTAS: usize = 8;
/// 名稱的長度上限（字元）。
const MAX_LABEL_CHARS: usize = 32;

impl LiveUsage {
    /// 解析宿主回寫的官方同步結果。
    ///
    /// - v2：`v2|<宿主狀態>|<更新時間>|<服務>;<狀態>;<方案>;<群組>,<時段>,<已用>,<重置>;…|…`，
    ///   時段是秒數、`credits` 或空字串。
    /// - v1：`v1|<宿主狀態>|<更新時間>|<服務>,<狀態>,<5h 已用>,<每週已用>,<5h 重置>,<每週重置>|…`。
    ///
    /// 宿主狀態是 `ok`、`failed` 或 `syncing`；不認得的狀態視為 `failed` 而且不採用其中的數值，
    /// 不認得的版本忽略。
    pub fn apply_wire(&mut self, wire: &str) {
        let mut parts = wire.split('|');
        let parse_entry = match parts.next() {
            Some("v2") => parse_v2_entry,
            Some("v1") => parse_v1_entry,
            _ => return,
        };
        let host_status = parts.next().unwrap_or("");
        self.host_failed = !matches!(host_status, "ok" | "syncing");
        self.syncing = host_status == "syncing";
        if self.host_failed && host_status != "failed" {
            return;
        }
        if let Some(at) = parts.next().and_then(parse_time) {
            self.updated_s = Some(at);
        }
        for (idx, incoming) in parts.filter_map(parse_entry) {
            let slot = &mut self.providers[idx];
            match incoming.status {
                // 這次失敗或沒有結果時，保留上一次成功取得的官方數值（標示為上次結果）
                LiveStatus::Error | LiveStatus::Unknown if incoming.quotas.is_empty() => {
                    slot.status = incoming.status;
                }
                _ => *slot = incoming,
            }
        }
    }

    /// 單一服務在卡面上的呈現狀態。
    pub fn shown(&self, idx: usize) -> Shown<'_> {
        let Some(usage) = self.providers.get(idx) else {
            return Shown::NoData;
        };
        match usage.status {
            LiveStatus::SignedOut => Shown::SignedOut,
            status if !usage.quotas.is_empty() => Shown::Data {
                usage,
                stale: status != LiveStatus::Ok,
            },
            _ if self.syncing => Shown::Syncing,
            LiveStatus::Error => Shown::Failed,
            LiveStatus::Unknown if self.host_failed => Shown::Failed,
            // 官方回應中沒有任何額度，或還沒同步過
            LiveStatus::Ok | LiveStatus::Unknown => Shown::NoData,
        }
    }
}

fn parse_status(text: Option<&str>) -> LiveStatus {
    match text {
        Some("ok") => LiveStatus::Ok,
        Some("signed_out") => LiveStatus::SignedOut,
        Some("error") => LiveStatus::Error,
        _ => LiveStatus::Unknown,
    }
}

fn parse_pct(text: &str) -> Option<u8> {
    text.parse::<u8>().ok().filter(|n| *n <= 100)
}

fn parse_time(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|at| *at > 0)
}

/// 宿主已清理過名稱；這裡再擋一次控制字元、卡面標記用的方括號與過長的內容。
fn label(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '[' | ']'))
        .take(MAX_LABEL_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn parse_v2_entry(entry: &str) -> Option<(usize, ProviderUsage)> {
    let mut fields = entry.split(';');
    let idx = provider_index(fields.next()?)?;
    let status = parse_status(fields.next());
    let mut usage = ProviderUsage {
        status,
        ..ProviderUsage::default()
    };
    // 未登入：不保留任何數值
    if status != LiveStatus::SignedOut {
        usage.plan = label(fields.next().unwrap_or(""));
        usage.quotas = fields.filter_map(parse_quota).take(MAX_QUOTAS).collect();
    }
    Some((idx, usage))
}

fn parse_quota(text: &str) -> Option<Quota> {
    let mut fields = text.split(',');
    let group = label(fields.next()?);
    let window = Window::parse(fields.next()?);
    let used_pct = parse_pct(fields.next()?)?;
    Some(Quota {
        group,
        window,
        used_pct,
        reset_s: fields.next().and_then(parse_time),
    })
}

fn parse_v1_entry(entry: &str) -> Option<(usize, ProviderUsage)> {
    let mut fields = entry.split(',');
    let key = fields.next()?;
    let idx = provider_index(key)?;
    let status = parse_status(fields.next());
    let mut usage = ProviderUsage {
        status,
        ..ProviderUsage::default()
    };
    if status == LiveStatus::SignedOut {
        return Some((idx, usage));
    }
    let mut next = || fields.next().unwrap_or("");
    let (session, weekly) = (parse_pct(next()), parse_pct(next()));
    let (session_reset, weekly_reset) = (parse_time(next()), parse_time(next()));
    let first = if key == "openrouter" {
        Window::Credits
    } else {
        Window::Seconds(5 * HOUR)
    };
    for (window, used, reset_s) in [
        (first, session, session_reset),
        (Window::Seconds(7 * DAY), weekly, weekly_reset),
    ] {
        usage.quotas.extend(used.map(|used_pct| Quota {
            group: String::new(),
            window,
            used_pct,
            reset_s,
        }));
    }
    Some((idx, usage))
}
