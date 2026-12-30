//! 官方用量的資料模型與 `ai_live_state` 線路格式（v2，並相容舊版 v1）。

use deskkit_sdk::SemanticColor;
pub use deskkit_sdk::ai_providers::{
    AI_PROVIDERS as PROVIDERS, AiProvider as Provider, AiQuotaKind, ai_provider_index,
};

pub const PROVIDER_COUNT: usize = PROVIDERS.len();

/// 前面幾個服務各有專屬的顏色。
const OWN_COLORS: usize = 13;

/// 宿主回報的單一服務狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LiveStatus {
    /// 宿主沒有提到這個服務
    #[default]
    Absent,
    /// 尚未取得任何同步結果
    Unknown,
    Ok,
    SignedOut,
    Error,
    /// 服務拒絕了 `DeskKit` 的連線
    Refused,
}

/// 額度的時段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Seconds(u64),
    /// 帳戶點數：沒有時段
    Credits,
    /// 隨使用往後推移的時段，官方沒有說明長度
    Rolling,
    /// 官方沒有說明長度
    Unknown,
}

const HOUR: u64 = 3_600;
const DAY: u64 = 24 * HOUR;

impl Window {
    fn parse(token: &str) -> Self {
        match token {
            "credits" => return Self::Credits,
            "rolling" => return Self::Rolling,
            _ => {}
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
            Self::Rolling => return "滾動時段".to_string(),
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

/// 沒有上限的餘額（單位的百分之一為單位，避免浮點誤差）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Balance {
    hundredths: u64,
    unit: Unit,
}

/// 餘額的單位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Points,
    /// 美元
    Usd,
    /// 人民幣
    Cny,
}

impl Unit {
    const fn sign(self) -> &'static str {
        match self {
            Self::Points => "",
            Self::Usd => "$",
            Self::Cny => "¥",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Points => "點",
            Self::Usd => "美元",
            Self::Cny => "人民幣",
        }
    }
}

impl Balance {
    /// `1250`、`12.5`；負數、過大或不是數字的內容視為沒有。
    fn parse(amount: &str, unit: &str) -> Option<Self> {
        let unit = match unit {
            "usd" => Unit::Usd,
            "cny" => Unit::Cny,
            "points" => Unit::Points,
            _ => return None,
        };
        let (whole, cents) = amount.split_once('.').unwrap_or((amount, "0"));
        let digits = |text: &str, max: usize| {
            (1..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
        };
        if !digits(whole, 9) || !digits(cents, 2) {
            return None;
        }
        let scale = if cents.len() == 1 { 10 } else { 1 };
        Some(Self {
            hundredths: whole.parse::<u64>().ok()? * 100 + cents.parse::<u64>().ok()? * scale,
            unit,
        })
    }

    /// 1×2 用的短寫與單位（無條件捨去，不多報）：`1,250` 點、`3.4 萬` 點、`$12.50`。
    pub fn brief(self) -> (String, &'static str) {
        let whole = self.hundredths / 100;
        let sign = self.unit.sign();
        let scaled = |unit: u64, name: &str| {
            let (int, tenth) = (whole / unit, whole % unit * 10 / unit);
            if int >= 100 || tenth == 0 {
                format!("{sign}{int} {name}")
            } else {
                format!("{sign}{int}.{tenth} {name}")
            }
        };
        let amount = if whole >= 100_000_000 {
            scaled(100_000_000, "億")
        } else if whole >= 10_000 {
            scaled(10_000, "萬")
        } else if whole >= 100 {
            let cents = 100 * whole;
            let text = Self {
                hundredths: cents,
                unit: Unit::Points,
            }
            .text();
            format!("{sign}{}", text.trim_end_matches(" 點"))
        } else {
            let text = self.text();
            text.trim_end_matches(" 點").to_string()
        };
        (amount, self.unit.name())
    }

    /// 占兩筆總和的比例；幣別不同或有一筆是 0 時為 `None`。
    pub fn share_with(self, other: Self) -> Option<f32> {
        if self.unit != other.unit || self.hundredths == 0 || other.hundredths == 0 {
            return None;
        }
        let total = self.hundredths + other.hundredths;
        let share = u16::try_from(self.hundredths * 1_000 / total).ok()?;
        Some(f32::from(share) / 1_000.0)
    }

    /// `1,250 點`、`$12.50`。
    pub fn text(self) -> String {
        let whole = (self.hundredths / 100).to_string();
        let mut out = String::new();
        for (at, digit) in whole.chars().enumerate() {
            if at > 0 && (whole.len() - at) % 3 == 0 {
                out.push(',');
            }
            out.push(digit);
        }
        let cents = self.hundredths % 100;
        if self.unit != Unit::Points {
            format!("{}{out}.{cents:02}", self.unit.sign())
        } else if cents == 0 {
            format!("{out} 點")
        } else {
            format!("{out}.{cents:02} 點")
        }
    }
}

/// 單一服務的官方用量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderUsage {
    pub status: LiveStatus,
    /// 方案名稱；官方沒有提供時為空字串
    pub plan: String,
    pub quotas: Vec<Quota>,
    /// 沒有上限的餘額：只寫數量，不畫進度條也不換算百分比
    pub balance: Option<Balance>,
    /// 餘額的組成（例：儲值、贈送）；服務有回報時才有
    pub parts: Vec<(String, Balance)>,
}

impl ProviderUsage {
    /// 沒有任何可以顯示的內容。
    pub fn is_empty(&self) -> bool {
        self.quotas.is_empty() && self.balance.is_none()
    }

    /// 除了 `balance`，還有沒有另一種幣別的餘額（寫在 `parts`，不是組成）。
    pub fn has_other_balance(&self) -> bool {
        let main = self.balance.map(|b| b.unit);
        main.is_some_and(|unit| self.parts.iter().any(|(_, part)| part.unit != unit))
    }

    /// 可以顯示的項目數。
    pub fn items(&self) -> usize {
        self.quotas.len() + usize::from(self.balance.is_some())
    }
}

/// 卡面對單一服務的呈現狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown<'a> {
    /// 有官方數據可顯示；`stale` 表示最近一次更新失敗、顯示的是上一次的結果
    Data {
        usage: &'a ProviderUsage,
        stale: bool,
        /// 最近一次更新是被服務拒絕連線
        refused: bool,
    },
    /// 還沒有結果，宿主正在向官方網站取得用量
    Syncing,
    /// 還沒有結果，也沒有正在進行的同步
    NoData,
    /// 尚未登入（或登入已失效）
    SignedOut,
    /// 宿主沒有提到的服務：不出現在卡面上
    Absent,
    /// 取得失敗且沒有任何先前的結果
    Failed,
    /// 服務拒絕連線，也沒有任何先前的結果
    Refused,
}

/// 宿主回報的全部用量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveUsage {
    /// 宿主回報最近一次登入 / 同步程序失敗
    host_failed: bool,
    /// 宿主正在同步
    syncing: bool,
    /// 最近一次成功取得用量的時間（Unix 秒）
    pub updated_s: Option<u64>,
    pub providers: [ProviderUsage; PROVIDER_COUNT],
    /// 改用其他顏色的服務（見 [`Self::provider`]）
    colors: Vec<(usize, SemanticColor)>,
}

impl Default for LiveUsage {
    fn default() -> Self {
        Self {
            host_failed: false,
            syncing: false,
            updated_s: None,
            providers: std::array::from_fn(|_| ProviderUsage::default()),
            colors: Vec::new(),
        }
    }
}

/// 單一服務最多接受的額度數。
const MAX_QUOTAS: usize = 8;
/// 餘額最多列出的組成數。
const MAX_PARTS: usize = 2;
/// 名稱的長度上限（字元）。
const MAX_LABEL_CHARS: usize = 32;

impl LiveUsage {
    /// 解析宿主回寫的官方同步結果。
    ///
    /// - v2：`v2|<宿主狀態>|<更新時間>|<服務>;<狀態>;<方案>;<群組>,<時段>,<已用>,<重置>;…|…`，
    ///   時段是秒數、`credits`、`rolling` 或空字串。沒有上限的餘額寫成
    ///   `,balance,,,<數量>,<points、usd 或 cny>`（已用百分比留空，舊版讀取端會略過）；
    ///   它的組成寫成 `<名稱>,part,,,<數量>,<單位>`。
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
                LiveStatus::Error
                | LiveStatus::Refused
                | LiveStatus::Unknown
                | LiveStatus::Absent
                    if incoming.is_empty() =>
                {
                    slot.status = incoming.status;
                }
                _ => *slot = incoming,
            }
        }
        self.pick_colors();
    }

    /// 服務與它在卡片上的顏色。
    ///
    /// 服務比顏色多：最早的服務固定用自己的顏色；之後的服務與前面已連結的服務同色時，
    /// 改用下一個沒有人用的顏色，同一張卡片上才分得出來。
    pub fn provider(&self, idx: usize) -> Provider {
        let provider = PROVIDERS[idx];
        let picked = self.colors.iter().find(|(at, _)| *at == idx);
        Provider {
            color: picked.map_or(provider.color, |(_, color)| *color),
            ..provider
        }
    }

    /// 替後來加入、顏色重複的服務挑選顏色。
    fn pick_colors(&mut self) {
        self.colors.clear();
        let own: Vec<SemanticColor> = PROVIDERS[..OWN_COLORS].iter().map(|p| p.color).collect();
        let mut used = Vec::new();
        for (at, usage) in self.providers.iter().enumerate() {
            if matches!(usage.status, LiveStatus::Absent | LiveStatus::SignedOut) {
                continue;
            }
            let mut color = PROVIDERS[at].color;
            if at >= OWN_COLORS && used.contains(&color) {
                let free = own.iter().find(|free| !used.contains(*free));
                color = free.copied().unwrap_or(color);
                self.colors.push((at, color));
            }
            // 全部顏色都用過就不必再找
            if used.len() < OWN_COLORS {
                used.push(color);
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
            LiveStatus::Absent => Shown::Absent,
            status if !usage.is_empty() => Shown::Data {
                usage,
                stale: status != LiveStatus::Ok,
                refused: status == LiveStatus::Refused,
            },
            _ if self.syncing => Shown::Syncing,
            LiveStatus::Error => Shown::Failed,
            LiveStatus::Refused => Shown::Refused,
            LiveStatus::Unknown if self.host_failed => Shown::Failed,
            // 官方回應中沒有任何額度，或還沒同步過
            LiveStatus::Ok | LiveStatus::Unknown => Shown::NoData,
        }
    }

    /// 沒有任何已連結的服務時整張卡的狀態。
    pub fn overall(&self) -> Shown<'_> {
        let signed_out = self
            .providers
            .iter()
            .any(|usage| usage.status == LiveStatus::SignedOut);
        if signed_out {
            Shown::SignedOut
        } else if self.syncing {
            Shown::Syncing
        } else if self.host_failed {
            Shown::Failed
        } else {
            Shown::NoData
        }
    }
}

fn parse_status(text: Option<&str>) -> LiveStatus {
    match text {
        Some("ok") => LiveStatus::Ok,
        Some("signed_out") => LiveStatus::SignedOut,
        Some("error") => LiveStatus::Error,
        Some("refused") => LiveStatus::Refused,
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
    let idx = ai_provider_index(fields.next()?)?;
    let status = parse_status(fields.next());
    let mut usage = ProviderUsage {
        status,
        ..ProviderUsage::default()
    };
    // 未登入：不保留任何數值
    if status != LiveStatus::SignedOut {
        usage.plan = label(fields.next().unwrap_or(""));
        for item in fields {
            if let Some(balance) = parse_amount(item, "balance") {
                usage.balance = Some(balance);
            } else if let Some(part) = parse_amount(item, "part") {
                let name = label(item.split(',').next().unwrap_or(""));
                if !name.is_empty() && usage.parts.len() < MAX_PARTS {
                    usage.parts.push((name, part));
                }
            } else if let Some(quota) = parse_quota(item)
                && usage.quotas.len() < MAX_QUOTAS
            {
                usage.quotas.push(quota);
            }
        }
    }
    Some((idx, usage))
}

fn parse_amount(text: &str, kind: &str) -> Option<Balance> {
    let mut fields = text.split(',').skip(1);
    if fields.next()? != kind {
        return None;
    }
    let mut fields = fields.skip(2);
    Balance::parse(fields.next()?, fields.next()?)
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
    let idx = ai_provider_index(fields.next()?)?;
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
    let first = if PROVIDERS[idx].quota == AiQuotaKind::Credits {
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
