//! 以使用者自己的 API 金鑰讀取用量的服務：每個服務一列（主機、路徑、金鑰怎麼送出、讀哪些欄位）。
//!
//! 全部依各服務的官方文件製作，**還沒有用真實帳號測試過**（加入時的畫面會說明）。共同的規則：
//! - 只送出一個唯讀的 `GET`，只連到表中的主機，也不跟著轉址到別的主機；不會產生費用或用掉額度。
//! - 401 或 403 之後就停止，直到使用者更換金鑰；金鑰留著，由使用者決定更換或移除。
//! - 金鑰以 DPAPI 保存（與其他登入相同），不寫入設定、記錄、診斷資料，也不會交給小工具。
//! - 欄位缺少或不合理就是「沒有資料」，不猜測。
//!
//! 出處寫在每一列；欄位意義不明的服務不列入。

use serde_json::Value;

use super::super::{ONE_DAY, parse_iso8601_unix};
use super::{
    Call, Connector, FIVE_HOURS, Fault, Link, ONE_MONTH, ONE_WEEK, Quota, Session, Unit,
    UsageSnapshot, Window, number, percent, time_of,
};

/// 讀得到，但沒有可以顯示的用量。
pub(super) const NO_DATA: &str = "服務沒有回報這個帳號的用量";

/// 金鑰怎麼送出。
#[derive(Clone, Copy)]
enum Auth {
    /// `Authorization: Bearer <金鑰>`
    Bearer,
    /// `Authorization: <金鑰>`
    Raw,
    /// `Authorization: Key <金鑰>`
    Key,
    /// 服務自己的標頭
    Header(&'static str),
}

/// 一個以金鑰讀取用量的服務。
pub(super) struct KeyService {
    id: &'static str,
    hosts: &'static [&'static str],
    path: &'static str,
    auth: Auth,
    /// 金鑰一定以這些開頭（官方文件有說明時）；空的表示不檢查
    prefixes: &'static [&'static str],
    read: fn(&Value, i64) -> Option<UsageSnapshot>,
}

const fn bearer(
    id: &'static str,
    hosts: &'static [&'static str],
    path: &'static str,
    read: fn(&Value, i64) -> Option<UsageSnapshot>,
) -> KeyService {
    KeyService {
        id,
        hosts,
        path,
        auth: Auth::Bearer,
        prefixes: &[],
        read,
    }
}

/// 第二批服務；順序與對照表相同。
pub(super) static SERVICES: &[KeyService] = &[
    // https://api-docs.deepseek.com/api/get-user-balance
    bearer("deepseek", &["api.deepseek.com"], "/user/balance", deepseek),
    // https://platform.kimi.ai/docs/api/balance
    bearer(
        "moonshot",
        &["api.moonshot.ai"],
        "/v1/users/me/balance",
        |v, _| moonshot(v, Unit::Usd),
    ),
    // https://platform.kimi.com/docs/api/balance
    bearer(
        "moonshotcn",
        &["api.moonshot.cn"],
        "/v1/users/me/balance",
        |v, _| moonshot(v, Unit::Cny),
    ),
    // 官方外掛 https://github.com/zai-org/zai-coding-plugins 的用量查詢：金鑰前面沒有 `Bearer`
    KeyService {
        auth: Auth::Raw,
        ..bearer("zai", &["api.z.ai"], GLM_PATH, glm)
    },
    KeyService {
        auth: Auth::Raw,
        ..bearer("zhipu", &["open.bigmodel.cn"], GLM_PATH, glm)
    },
    // https://docs.ollama.com/api/balance
    bearer("ollama", &["ollama.com"], "/api/balance", ollama),
    // https://elevenlabs.io/docs/api-reference/user/subscription/get
    KeyService {
        auth: Auth::Header("xi-api-key"),
        ..bearer(
            "elevenlabs",
            &["api.elevenlabs.io"],
            "/v1/user/subscription",
            elevenlabs,
        )
    },
    // https://platform.stepfun.com/docs/zh/step-plan/usage
    bearer(
        "stepfun",
        &["api.stepfun.com"],
        "/step_plan/v1/usage",
        stepfun,
    ),
    // https://mimo.mi.com 的 Token Plan 文件；兩個地區各有自己的主機
    KeyService {
        prefixes: &["tp-"],
        ..bearer("mimo", &["token-plan-cn.xiaomimimo.com"], MIMO_PATH, mimo)
    },
    KeyService {
        prefixes: &["tp-"],
        ..bearer(
            "mimosg",
            &["token-plan-sgp.xiaomimimo.com"],
            MIMO_PATH,
            mimo,
        )
    },
    // https://docs.factory.ai 的 billing limits
    bearer(
        "factory",
        &["api.factory.ai"],
        "/api/billing/limits",
        factory,
    ),
    // https://open.manus.im/docs 的 usage.availableCredits
    KeyService {
        auth: Auth::Header("x-manus-api-key"),
        ..bearer(
            "manus",
            &["api.manus.ai"],
            "/v2/usage.availableCredits",
            |v, _| {
                let data = v.get("data").unwrap_or(v);
                money(data.get("total_credits"), Unit::Points)
            },
        )
    },
    // https://docs.venice.ai/api-reference/endpoint/api_keys/rate_limits
    bearer(
        "venice",
        &["api.venice.ai"],
        "/api/v1/api_keys/rate_limits",
        venice,
    ),
    // https://docs.siliconflow.com 的 user/info
    bearer(
        "siliconflow",
        &["api.siliconflow.com"],
        "/v1/user/info",
        |v, _| money(v.pointer("/data/totalBalance"), Unit::Usd),
    ),
    // https://vercel.com/docs/ai-gateway 的 credits
    bearer(
        "vercel",
        &["ai-gateway.vercel.sh"],
        "/v1/credits",
        |v, _| money(v.get("balance"), Unit::Usd),
    ),
    // https://docs.tavily.com/documentation/api-reference/endpoint/usage
    bearer("tavily", &["api.tavily.com"], "/usage", tavily),
    // https://dev.synthetic.new/docs/synthetic/quotas
    bearer("synthetic", &["api.synthetic.new"], "/v2/quotas", synthetic),
    // https://docs.fal.ai 的 account billing
    KeyService {
        auth: Auth::Key,
        ..bearer(
            "fal",
            &["api.fal.ai"],
            "/v1/account/billing?expand=credits",
            fal,
        )
    },
    // https://docs.linkup.so 的 credits/balance
    bearer(
        "linkup",
        &["api.linkup.so"],
        "/v1/credits/balance",
        |v, _| money(v.get("balance"), Unit::Points),
    ),
    // https://docs.meshy.ai/en/api/balance
    bearer("meshy", &["api.meshy.ai"], "/openapi/v2/balance", |v, _| {
        money(v.get("balance"), Unit::Points)
    }),
    // https://developers.tripo3d.ai 的 account/balance
    bearer(
        "tripo",
        &["openapi.tripo3d.ai"],
        "/v3/account/balance",
        |v, _| money(v.pointer("/data/balance"), Unit::Points),
    ),
    // https://soniox.com/docs 的 organization balance
    bearer(
        "soniox",
        &["api.soniox.com"],
        "/v1/organization/balance",
        |v, _| {
            // 以帳單付款時沒有餘額：不顯示成 0
            let billed = v.get("invoice_billing_enabled").and_then(Value::as_bool);
            let balance = v.get("available_balance_usd");
            money(balance.filter(|_| billed != Some(true)), Unit::Usd)
        },
    ),
    // https://trustedrouter.com 的 credits/summary
    bearer(
        "trustedrouter",
        &["trustedrouter.com"],
        "/v1/credits/summary",
        |v, _| money(v.pointer("/data/remaining"), Unit::Usd),
    ),
    // https://docs.llmgateway.io 的 /v1/key
    bearer("devpass", &["api.llmgateway.io"], "/v1/key", devpass),
    // https://portal.neuralwatt.com/docs 的 quota
    bearer(
        "neuralwatt",
        &["api.neuralwatt.com"],
        "/v1/quota",
        neuralwatt,
    ),
    // https://hyper.charm.land 的 credits
    bearer("hyper", &["hyper.charm.land"], "/v1/credits", |v, _| {
        money(v.get("balance"), Unit::Points)
    }),
    // https://docs.aiand.com 的 billing/balance
    bearer("aiand", &["api.aiand.com"], "/billing/balance", |v, _| {
        let dollars = v.get("currency").and_then(Value::as_str) == Some("usd");
        money(v.get("balance").filter(|_| dollars), Unit::Usd)
    }),
    // https://sofya.co/docs 的 auth/me（官方說明這個查詢不收費）
    bearer("sofya", &["sofya.co"], "/v1/auth/me", |v, _| {
        money(v.get("credits"), Unit::Points)
    }),
    // https://docs.trymorse.ai 的 /v1/key：金額是百萬分之一美元
    bearer("morse", &["inference.trymorse.ai"], "/v1/key", |v, _| {
        let left = number(v.pointer("/spend_remaining/micros"))
            .or_else(|| number(v.pointer("/account/balance_micros")))?;
        money_of(left / 1e6, Unit::Usd)
    }),
    // https://xkiro.com/docs 的 usage
    bearer("xkiro", &["api.xkiro.com"], "/v1/usage", xkiro),
];

const GLM_PATH: &str = "/api/monitor/usage/quota/limit";
const MIMO_PATH: &str = "/v1/platform/token_plan";

/// 金鑰的長度範圍。
const KEY_CHARS: std::ops::RangeInclusive<usize> = 8..=512;

/// 找一個以金鑰連結的服務。
pub(super) fn find(id: &str) -> Option<&'static KeyService> {
    SERVICES.iter().find(|s| s.id == id)
}

impl KeyService {
    /// 整理使用者貼上的內容；不可能是金鑰時說明原因，不連網。
    pub(super) fn clean<'k>(&self, raw: &'k str) -> Result<&'k str, String> {
        let key = raw.trim();
        // 連同變數名稱或標頭一起複製時，只看得懂單獨的金鑰
        if !KEY_CHARS.contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("這不像是 API 金鑰。請只複製金鑰本身，再貼一次。".to_string());
        }
        if !self.prefixes.is_empty() && !self.prefixes.iter().any(|p| key.starts_with(p)) {
            let wanted = self.prefixes.join(" 或 ");
            return Err(format!(
                "這不是用量需要的那一種金鑰，要用 {wanted} 開頭的。"
            ));
        }
        // 管理金鑰的權限太大，而且這些服務用一般金鑰就能讀取
        if ["sk-admin-", "sk-ant-admin"]
            .iter()
            .any(|p| key.starts_with(p))
        {
            return Err("這是管理用的金鑰，權限太大。請改用一般的 API 金鑰。".to_string());
        }
        Ok(key)
    }

    /// 送出一次唯讀的查詢。
    pub(super) fn ask(&self, link: &Link<'_>, key: &str) -> Result<UsageSnapshot, Fault> {
        let host = self.hosts.first().copied().unwrap_or_default();
        let (name, value) = match self.auth {
            Auth::Bearer => ("", String::new()),
            Auth::Raw => ("Authorization", key.to_string()),
            Auth::Key => ("Authorization", format!("Key {key}")),
            Auth::Header(name) => (name, key.to_string()),
        };
        let headers = [(name, value.as_str())];
        let call = if name.is_empty() {
            Call::get(host, self.path, key)
        } else {
            Call {
                headers: &headers,
                ..Call::get(host, self.path, "")
            }
        };
        let value = link.json(&call)?;
        (self.read)(&value, link.now()).ok_or_else(|| {
            // 部分服務以 200 回報錯誤，代碼寫在內容裡
            match value.get("code").and_then(Value::as_u64) {
                Some(401 | 403) => Fault::KeyRefused,
                _ => Fault::Failed(NO_DATA.to_string()),
            }
        })
    }
}

impl Connector for KeyService {
    fn id(&self) -> &'static str {
        self.id
    }

    fn hosts(&self) -> &'static [&'static str] {
        self.hosts
    }

    fn sign_in_domain(&self) -> &'static str {
        ""
    }

    fn sign_in(&self, _link: &Link<'_>) -> Result<Session, String> {
        Err("這個服務以 API 金鑰連結，請在設定頁加入".to_string())
    }

    fn renew(&self, _link: &Link<'_>, _session: &Session) -> Result<Session, Fault> {
        Err(Fault::KeyRefused)
    }

    /// 被拒絕過的金鑰不再送出，直到使用者更換。
    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        if session.stopped {
            return Err(Fault::KeyRefused);
        }
        match self.ask(link, &session.access) {
            Err(Fault::Expired | Fault::Refused | Fault::KeyRefused) => {
                session.stopped = true;
                Err(Fault::KeyRefused)
            }
            other => other,
        }
    }
}

/// 檢查過的金鑰要保存的內容。
pub(super) fn session_of(key: &str) -> Session {
    Session {
        access: key.to_string(),
        ..Session::default()
    }
}

/// 只有餘額的用量。
fn money(value: Option<&Value>, unit: Unit) -> Option<UsageSnapshot> {
    money_of(number(value)?, unit)
}

fn money_of(amount: f64, unit: Unit) -> Option<UsageSnapshot> {
    UsageSnapshot::new(None, vec![balance(amount, unit)?])
}

/// 欠費時沒有可以使用的餘額，就是 0。
fn balance(amount: f64, unit: Unit) -> Option<Quota> {
    let snapshot = super::balance(Some(amount.max(0.0)), unit).ok()?;
    snapshot.quotas.into_iter().next()
}

/// 已用與上限換成百分比；沒有上限時沒有這一項。
fn part(
    window: Window,
    used: Option<f64>,
    limit: Option<f64>,
    reset: Option<u64>,
) -> Option<Quota> {
    let (used, limit) = (used?, limit.filter(|l| *l > 0.0)?);
    Some(Quota::plain(window, percent(used / limit * 100.0)?, reset))
}

fn snapshot(plan: Option<&str>, quotas: Vec<Option<Quota>>) -> Option<UsageSnapshot> {
    let snapshot = UsageSnapshot::new(None, quotas.into_iter().flatten().collect())?;
    Some(snapshot.with_plan(plan.unwrap_or_default()))
}

fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer).and_then(Value::as_str)
}

/// Unix 毫秒（數字或數字字串）。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn millis(value: Option<&Value>) -> Option<u64> {
    number(value)
        .filter(|ms| (1e12..1e14).contains(ms))
        .map(|ms| (ms / 1000.0) as u64)
}

/// Unix 秒。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn seconds(value: Option<&Value>) -> Option<u64> {
    number(value)
        .filter(|s| (1e9..1e11).contains(s))
        .map(|s| s as u64)
}

/// 兩種幣別各有餘額時，取錢比較多的一種。
fn deepseek(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    fn read(info: &Value) -> Option<(f64, Unit, &Value)> {
        let unit = match info.get("currency")?.as_str()? {
            "CNY" => Unit::Cny,
            "USD" => Unit::Usd,
            _ => return None,
        };
        Some((number(info.get("total_balance"))?, unit, info))
    }
    let infos = value.get("balance_infos")?.as_array()?;
    // 兩種幣別不能比大小：有錢的在前，都有錢時固定先列人民幣
    let has = |amount: f64| amount >= 0.01;
    let mut found: Vec<_> = infos.iter().filter_map(read).collect();
    found.sort_by_key(|(amount, unit, _)| (!has(*amount), *unit != Unit::Cny));
    let (amount, unit, info) = *found.first()?;
    let other = found.iter().find(|(a, u, _)| *u != unit && has(*a));
    if let Some((more, other, _)) = other {
        // 另一種幣別的餘額各列一項，不相加也不換算
        let name = if *other == Unit::Usd {
            "美元餘額"
        } else {
            "人民幣餘額"
        };
        return snapshot_of(amount, unit, vec![balance_part(name, *more, *other)?]);
    }
    let parts = [
        ("儲值", info.get("topped_up_balance")),
        ("贈送", info.get("granted_balance")),
    ];
    split(amount, unit, &parts)
}

/// `cash_balance` 欠費時是負數：那時不列出組成。
fn moonshot(value: &Value, unit: Unit) -> Option<UsageSnapshot> {
    let amount = number(value.pointer("/data/available_balance"))?;
    let parts = [
        ("儲值", value.pointer("/data/cash_balance")),
        ("抵用金", value.pointer("/data/voucher_balance")),
    ];
    split(amount, unit, &parts)
}

/// 餘額與它的組成；有任何一部分讀不到或是負數時只有餘額。
fn split(amount: f64, unit: Unit, parts: &[(&str, Option<&Value>)]) -> Option<UsageSnapshot> {
    let read = |(name, value): &(&str, Option<&Value>)| {
        balance_part(name, number(*value).filter(|v| *v >= 0.0)?, unit)
    };
    let parts: Option<Vec<Quota>> = parts.iter().map(read).collect();
    snapshot_of(amount, unit, parts.unwrap_or_default())
}

/// 餘額底下的一項。
fn balance_part(name: &str, amount: f64, unit: Unit) -> Option<Quota> {
    let part = balance(amount, unit)?;
    let Window::Balance { hundredths, unit } = part.window else {
        return None;
    };
    Some(Quota {
        group: name.to_string(),
        window: Window::Part { hundredths, unit },
        ..part
    })
}

fn snapshot_of(amount: f64, unit: Unit, parts: Vec<Quota>) -> Option<UsageSnapshot> {
    let mut quotas = vec![balance(amount, unit)?];
    quotas.extend(parts);
    UsageSnapshot::new(None, quotas)
}

/// GLM Coding Plan：`TOKENS_LIMIT` 是 5 小時（部分方案另有每週），`TIME_LIMIT` 是 MCP 每月。
fn glm(value: &Value, now: i64) -> Option<UsageSnapshot> {
    let limits = value.pointer("/data/limits")?.as_array()?;
    let of = |kind: &str| -> Vec<(u8, Option<u64>)> {
        let mut found: Vec<_> = limits
            .iter()
            .filter(|l| l.get("type").and_then(Value::as_str) == Some(kind))
            .filter_map(|l| {
                let used = percent(number(l.get("percentage"))?)?;
                Some((used, millis(l.get("nextResetTime"))))
            })
            .collect();
        found.sort_by_key(|(_, reset)| reset.unwrap_or(0));
        found
    };
    let now = u64::try_from(now).unwrap_or(0);
    let tokens = of("TOKENS_LIMIT");
    // 重置時間在 5 小時之後的一定不是 5 小時的額度
    let far = |reset: Option<u64>| reset.is_some_and(|r| r > now + FIVE_HOURS + 600);
    let (count, weekly) = (tokens.len(), tokens.iter().filter(|t| far(t.1)).count());
    let mut quotas: Vec<Quota> = tokens
        .into_iter()
        .take(2)
        .map(|(used, reset)| {
            let window = match (far(reset), count, weekly) {
                (true, _, 1) => Window::Seconds(ONE_WEEK),
                (false, 1, _) | (false, 2, 1) => Window::Seconds(FIVE_HOURS),
                // 分不出來（例如每週的額度也在 5 小時內重置）：不寫時段，不用重置的先後猜
                _ => Window::Unknown,
            };
            Quota::plain(window, used, reset)
        })
        .collect();
    quotas.extend(
        of("TIME_LIMIT")
            .into_iter()
            .take(1)
            .map(|(used, reset)| Quota {
                group: "MCP".to_string(),
                ..Quota::plain(Window::Seconds(ONE_MONTH), used, reset)
            }),
    );
    UsageSnapshot::new(None, quotas)
}

/// 每月附贈的額度與另外購買的餘額；舊方案是工作階段與每週。
fn ollama(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let included = value.get("included");
    let get = |key: &str| included.and_then(|i| i.get(key));
    let allowance = number(get("allowance_usd"));
    let used = allowance
        .zip(number(get("balance_usd")))
        .map(|(all, left)| all - left);
    let until = time_of(value.pointer("/included/period/until"));
    let old = |key: &str, window: Window| {
        let part = get(key)?;
        let left = number(part.get("remaining_percent"))?;
        let reset = time_of(part.get("resets_at"));
        Some(Quota::plain(window, percent(100.0 - left)?, reset))
    };
    let bought = number(value.pointer("/purchased/balance_usd")).filter(|b| *b > 0.0);
    let quotas = vec![
        old("session", Window::Unknown),
        old("weekly", Window::Seconds(ONE_WEEK)),
        part(Window::Seconds(ONE_MONTH), used, allowance, until),
        bought.and_then(|b| balance(b, Unit::Usd)),
    ];
    // 沒有附贈額度，也沒有買過：餘額就是 0
    snapshot(None, quotas).or_else(|| money(value.pointer("/purchased/balance_usd"), Unit::Usd))
}

fn elevenlabs(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let reset = seconds(value.get("next_character_count_reset_unix"));
    let used = number(value.get("character_count"));
    let limit = number(value.get("character_limit"));
    snapshot(
        text(value, "/tier"),
        vec![part(Window::Credits, used, limit, reset)],
    )
}

fn stepfun(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let buckets = value.pointer("/quota/credit_buckets")?.as_array()?;
    let quotas = buckets
        .iter()
        .map(|bucket| {
            let used = number(bucket.get("used_percent")).and_then(percent);
            let reset = millis(bucket.get("resets_at_ms"));
            let left = number(bucket.get("remaining"));
            let total = number(bucket.get("total"));
            let used = used.or_else(|| {
                let (left, total) = (left?, total.filter(|t| *t > 0.0)?);
                percent((total - left) / total * 100.0)
            })?;
            Some(Quota::plain(Window::Credits, used, reset))
        })
        .take(4)
        .collect();
    snapshot(text(value, "/plan/name"), quotas)
}

fn mimo(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let value = value.get("data").unwrap_or(value);
    let get = |key: &str| number(value.pointer(&format!("/quota/{key}")));
    // `YYYY-MM-DD HH:mm:ss`，官方說明是 UTC
    let reset = text(value, "/period/end_at")
        .and_then(|t| parse_iso8601_unix(&format!("{}Z", t.replacen(' ', "T", 1))));
    let quota = part(
        Window::Credits,
        get("used_credits"),
        get("total_credits"),
        reset,
    );
    snapshot(text(value, "/plan_code"), vec![quota])
}

/// 標準額度與核心模型額度各有 5 小時、每週與每月；沒有上限的不列。
fn factory(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let limits = value.get("limits")?;
    let mut quotas = Vec::new();
    for (name, group) in [("standard", ""), ("core", "Core")] {
        for (key, window) in [
            ("fiveHour", FIVE_HOURS),
            ("weekly", ONE_WEEK),
            ("monthly", ONE_MONTH),
        ] {
            let Some(part) = limits.pointer(&format!("/{name}/{key}")) else {
                continue;
            };
            if part.get("unlimited").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let end = part.get("windowEnd");
            quotas.push(
                number(part.get("usedPercent"))
                    .and_then(percent)
                    .map(|used| Quota {
                        group: group.to_string(),
                        ..Quota::plain(
                            Window::Seconds(window),
                            used,
                            time_of(end).or_else(|| millis(end)),
                        )
                    }),
            );
        }
    }
    snapshot(None, quotas)
}

/// 先看美元餘額，再看附贈點數。
fn venice(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let get = |key: &str| number(value.pointer(&format!("/data/balances/{key}")));
    let dollars = get("USD");
    let points = get("BUNDLED_CREDITS").filter(|p| *p > 0.0);
    match (dollars, points) {
        (None | Some(0.0), Some(points)) => money_of(points, Unit::Points),
        (dollars, _) => money_of(dollars?, Unit::Usd),
    }
}

fn tavily(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let get = |key: &str| number(value.pointer(&format!("/account/{key}")));
    let quota = part(Window::Credits, get("plan_usage"), get("plan_limit"), None);
    snapshot(text(value, "/account/current_plan"), vec![quota])
}

fn synthetic(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let get = |key: &str| value.pointer(&format!("/subscription/{key}"));
    let quota = part(
        Window::Unknown,
        number(get("requests")),
        number(get("limit")),
        time_of(get("renewsAt")),
    );
    snapshot(None, vec![quota])
}

fn fal(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let currency = text(value, "/credits/currency").unwrap_or("USD");
    let amount = value.pointer("/credits/current_balance");
    money(
        amount.filter(|_| currency.eq_ignore_ascii_case("usd")),
        Unit::Usd,
    )
}

fn devpass(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let get = |key: &str| value.pointer(&format!("/data/{key}"));
    let quota = |used: &str, limit: &str, reset: &str, window: Window| {
        part(
            window,
            number(get(used)),
            number(get(limit)),
            time_of(get(reset)),
        )
    };
    let mut quotas = vec![
        quota(
            "devPlanDailyCreditsUsed",
            "devPlanDailyLimit",
            "devPlanDayResetsAt",
            Window::Seconds(ONE_DAY),
        ),
        quota(
            "devPlanCreditsUsed",
            "devPlanCreditsLimit",
            "",
            Window::Credits,
        ),
    ];
    quotas.push(
        quota(
            "devPlanPremiumCreditsUsed",
            "devPlanPremiumWeeklyLimit",
            "devPlanPremiumWeekResetsAt",
            Window::Seconds(ONE_WEEK),
        )
        .map(|q| Quota {
            group: "Premium".to_string(),
            ..q
        }),
    );
    snapshot(text(value, "/data/devPlan"), quotas)
}

fn neuralwatt(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let get = |key: &str| value.pointer(&format!("/subscription/{key}"));
    let energy = part(
        Window::Credits,
        number(get("kwh_used")),
        number(get("kwh_included")),
        time_of(get("current_period_end")),
    );
    let left = number(value.pointer("/balance/credits_remaining_usd"));
    let left = left.and_then(|b| balance(b, Unit::Usd));
    snapshot(text(value, "/subscription/plan"), vec![energy, left])
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn xkiro(value: &Value, _now: i64) -> Option<UsageSnapshot> {
    let windows = value.get("windows").and_then(Value::as_array);
    let mut quotas: Vec<Option<Quota>> = windows
        .into_iter()
        .flatten()
        .map(|w| {
            let length = number(w.get("window_sec")).filter(|s| (60.0..4e7).contains(s));
            let window = length.map_or(Window::Unknown, |s| Window::Seconds(s as u64));
            let used = number(w.get("used_pct")).and_then(percent)?;
            let end = w.get("resets_at");
            Some(Quota::plain(
                window,
                used,
                time_of(end).or_else(|| seconds(end)),
            ))
        })
        .take(4)
        .collect();
    let wallet = number(value.pointer("/wallet/available_usd"));
    quotas.push(wallet.and_then(|b| balance(b, Unit::Usd)));
    snapshot(text(value, "/plan_name"), quotas)
}
