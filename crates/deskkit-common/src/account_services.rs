//! 「帳號」清單的服務目錄：哪個官方套件可以連結哪些服務（全部集中在這一個地方）。
//!
//! 只有靜態資料：名稱、圖示、對應的顯示開關與登入前的說明。不含權杖、不讀檔；
//! 目前的連結狀態由宿主另外提供。manifest 以 `presentation = "account_source"` 的欄位啟用清單。
#![forbid(unsafe_code)]

use crate::{ConfigPresentation, WidgetManifest};

/// 一個可以連結的服務。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountService {
    /// 識別碼
    pub id: &'static str,
    /// 顯示名稱
    pub name: &'static str,
    /// 圖示名稱（依序取第一個支援的）
    pub icons: &'static [&'static str],
    /// 控制「顯示在卡片上」的布林設定
    pub show_key: Option<&'static str>,
    /// 登出或中斷連結的用詞
    pub sign_out: &'static str,
    /// 可以用瀏覽器登入；`false` 為只保留給已經連結的使用者，不能新增或重新登入
    pub sign_in: bool,
    /// 每次登入前都要先讓使用者看過的說明（一行一個重點）；宿主沒有收到確認就不會開始登入
    /// （替其他服務加上說明只要填這一欄）
    pub notice: Option<&'static str>,
    /// 中斷連結時一併清空的設定（舊版存在設定裡的帳號與密碼），複製出來的每一份都清空。
    /// 使用者自己的 Google 用戶端不列在這裡：它不是帳號，而且沒有地方可以重新輸入
    pub clear_keys: &'static [&'static str],
    /// 以使用者自己的 API 金鑰讀取用量；其他服務為 `None`
    pub key: Option<KeyAccess>,
    /// 依官方文件製作，還沒有用真實帳號測試過（只在加入時說明）
    pub untested: bool,
}

/// 以 API 金鑰連結的服務要讓使用者知道的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyAccess {
    /// 服務自己建立金鑰的頁面（`https`）
    pub page: &'static str,
    /// 需要的最小權限；只有一般金鑰的服務說明它也能花費
    pub advice: &'static str,
    /// 搜尋服務時也認得的名稱
    pub aliases: &'static str,
}

/// 沒有唯讀金鑰的服務。
const ORDINARY_KEY: &str = "這個服務只有一般金鑰：同一把也能付費使用模型。建議另外建一把只給 DeskKit 用，不再使用時到網站刪除。";

/// 加入尚未以真實帳號測試的服務時的說明。
pub const UNTESTED: &str = "依官方文件製作，尚未實測";

/// 一個套件的帳號清單。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountGroup {
    /// 套件 ID
    pub package: &'static str,
    /// 可連結的服務（依「新增帳號」選單的順序）
    pub services: &'static [AccountService],
    /// 存放行事曆訂閱網址的設定鍵
    pub feeds_key: Option<&'static str>,
    /// 由這份清單取代、不再另外列在「動作」的動作 ID（卡片上的按鈕照常可用）
    pub actions: &'static [&'static str],
}

/// 使用裝置授權登入時，授權頁上會出現的代碼（只顯示與複製）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    /// 代碼
    pub text: String,
    /// 開啟的網址已經帶入代碼：使用者只要核對，不必輸入
    pub prefilled: bool,
}

/// 登入前說明的標題。
pub const NOTICE_TITLE: &str = "登入前請先了解";
// 每則說明是三個重點，一行一點：風險、權限或限制、DeskKit 會做什麼。
const CODEX_NOTICE: &str = "OpenAI 允許開放原始碼程式使用 ChatGPT 登入，但沒有公開查詢剩餘用量的方式。\n\
     DeskKit 讀取的是未公開的資料來源，之後可能失效，或被 OpenAI 停用。\n\
     登入後會定期在背景更新，只讀取用量與方案名稱，不會送出任何對話。登入資料加密保存在這台電腦。";
const CLAUDE_NOTICE: &str = "Anthropic 不允許第三方程式用 Claude 帳號登入，而 DeskKit 會使用官方程式 Claude Code 的登入身分（用戶端 ID）。帳號可能受到限制，由你自行決定是否繼續。\n\
     登入的權限包含用你的帳號使用 Claude。\n\
     DeskKit 只讀取用量，不會送出任何對話，登入資料加密保存在這台電腦。Anthropic 也可能拒絕連線，這時用量無法更新。";
const ANTIGRAVITY_NOTICE: &str = "Google 表示不允許第三方程式用個人 Antigravity 帳號登入，而 DeskKit 會使用官方程式 Antigravity 的登入身分（用戶端 ID）。帳號可能受到限制，由你自行決定是否繼續。\n\
     Google 沒有只能讀取用量的權限：這項權限可以查看、編輯、設定和刪除你的 Google Cloud 資料，並查看你的電子郵件地址。\n\
     DeskKit 只讀取用量與方案名稱，登入資料加密保存在這台電腦；帳號還沒開通 Antigravity 時，會先以預設方案替你開通。Google 也可能拒絕連線，這時用量無法更新。";
const KIMI_NOTICE: &str = "Kimi 的使用守則要求不要冒用用戶端身分，而 DeskKit 會使用 Kimi Code 的登入身分。\n\
     登入後帳號可能受到限制，由你自行決定是否繼續。\n\
     DeskKit 只讀取用量，登入資料加密保存在這台電腦。";
const OPENCODE_NOTICE: &str = "DeskKit 會使用 OpenCode 的登入身分，OpenCode 沒有明確允許這種做法。\n\
     登入後帳號可能受到限制，由你自行決定是否繼續。\n\
     DeskKit 只讀取用量，登入資料加密保存在這台電腦。";
const MISTRAL_NOTICE: &str = "DeskKit 會使用 Mistral Vibe 的登入身分，Mistral 沒有明確允許這種做法。\n\
     登入後帳號可能受到限制，由你自行決定是否繼續。\n\
     DeskKit 只讀取用量，登入資料加密保存在這台電腦。";
const MINIMAX_NOTICE: &str = "DeskKit 會使用 MiniMax CLI 的登入身分，MiniMax 沒有明確允許這種做法。\n\
     登入後帳號可能受到限制，由你自行決定是否繼續。\n\
     DeskKit 只讀取用量，登入資料加密保存在這台電腦。";
const POE_NOTICE: &str = "Poe 只提供可以使用點數的 API 金鑰，沒有只能讀取餘額的登入方式。\n\
     DeskKit 只用這把金鑰讀取餘額，不會使用點數。\n\
     金鑰加密保存在這台電腦；登出後請到 Poe 網站刪除金鑰。";

const fn ai(
    id: &'static str,
    name: &'static str,
    icons: &'static [&'static str],
    show_key: &'static str,
    notice: Option<&'static str>,
) -> AccountService {
    AccountService {
        id,
        name,
        icons,
        show_key: Some(show_key),
        sign_out: "登出",
        sign_in: true,
        notice,
        clear_keys: &[],
        key: None,
        untested: false,
    }
}

/// 貼上 API 金鑰連結的服務。
const fn keyed(
    id: &'static str,
    name: &'static str,
    icons: &'static [&'static str],
    show_key: &'static str,
    key: KeyAccess,
) -> AccountService {
    AccountService {
        sign_out: "移除",
        key: Some(key),
        untested: true,
        ..ai(id, name, icons, show_key, None)
    }
}

/// 只能從官方程式讀取的服務：沒有瀏覽器登入。
const fn local(
    id: &'static str,
    name: &'static str,
    icons: &'static [&'static str],
    show_key: &'static str,
) -> AccountService {
    AccountService {
        sign_out: "移除",
        sign_in: false,
        untested: true,
        ..ai(id, name, icons, show_key, None)
    }
}

/// 行事曆與待辦：以套件為單位連結，沒有顯示開關。
const fn oauth(
    id: &'static str,
    name: &'static str,
    icons: &'static [&'static str],
) -> AccountService {
    AccountService {
        id,
        name,
        icons,
        show_key: None,
        sign_out: "中斷連結",
        sign_in: true,
        notice: None,
        clear_keys: &[],
        key: None,
        untested: false,
    }
}

const GROUPS: &[AccountGroup] = &[
    AccountGroup {
        package: "com.deskkit.ai-usage",
        services: &[
            ai(
                "codex",
                "ChatGPT / Codex",
                &["openai", "spark"],
                "show_codex",
                Some(CODEX_NOTICE),
            ),
            ai(
                "claude",
                "Claude",
                &["claude", "spark"],
                "show_claude",
                Some(CLAUDE_NOTICE),
            ),
            ai(
                "gemini",
                "Google Antigravity",
                &["antigravity", "gemini", "spark"],
                "show_gemini",
                Some(ANTIGRAVITY_NOTICE),
            ),
            ai(
                "openrouter",
                "OpenRouter",
                &["openrouter", "spark"],
                "show_openrouter",
                None,
            ),
            ai(
                "kimi",
                "Kimi Code",
                &["kimi", "spark"],
                "show_kimi",
                Some(KIMI_NOTICE),
            ),
            ai(
                "opencode",
                "OpenCode",
                &["opencode", "spark"],
                "show_opencode",
                Some(OPENCODE_NOTICE),
            ),
            ai(
                "mistral",
                "Mistral",
                &["mistral", "spark"],
                "show_mistral",
                Some(MISTRAL_NOTICE),
            ),
            ai(
                "minimax",
                "MiniMax",
                &["minimax", "spark"],
                "show_minimax",
                Some(MINIMAX_NOTICE),
            ),
            // Hugging Face 與 Poe：編譯時沒有提供用戶端識別碼的版本，選單不會列出
            ai(
                "huggingface",
                "Hugging Face",
                &["huggingface", "spark"],
                "show_huggingface",
                None,
            ),
            ai("kilo", "Kilo Code", &["kilo", "spark"], "show_kilo", None),
            ai(
                "poe",
                "Poe",
                &["poe", "spark"],
                "show_poe",
                Some(POE_NOTICE),
            ),
            // 只能從這台電腦上的官方程式讀取
            local(
                "doubao",
                "豆包（火山方舟）",
                &["doubao", "spark"],
                "show_doubao",
            ),
            local("muse", "Muse Code", &["muse", "spark"], "show_muse"),
            AccountService {
                untested: true,
                ..ai(
                    "parallel",
                    "Parallel",
                    &["parallel", "spark"],
                    "show_parallel",
                    None,
                )
            },
            keyed(
                "deepseek",
                "DeepSeek",
                &["deepseek", "spark"],
                "show_deepseek",
                KeyAccess {
                    page: "https://platform.deepseek.com/api_keys",
                    advice: ORDINARY_KEY,
                    aliases: "深度求索",
                },
            ),
            keyed(
                "moonshot",
                "Moonshot AI",
                &["moonshot", "spark"],
                "show_moonshot",
                KeyAccess {
                    page: "https://platform.kimi.ai/console/api-keys",
                    advice: ORDINARY_KEY,
                    aliases: "kimi 月之暗面 國際 platform",
                },
            ),
            keyed(
                "moonshotcn",
                "Moonshot AI（中國）",
                &["moonshotcn", "spark"],
                "show_moonshotcn",
                KeyAccess {
                    page: "https://platform.kimi.com/console/api-keys",
                    advice: ORDINARY_KEY,
                    aliases: "kimi 月之暗面 china",
                },
            ),
            keyed(
                "zai",
                "Z.ai Coding Plan",
                &["zai", "spark"],
                "show_zai",
                KeyAccess {
                    page: "https://z.ai/manage-apikey/apikey-list",
                    advice: ORDINARY_KEY,
                    aliases: "glm 智譜 國際",
                },
            ),
            keyed(
                "zhipu",
                "智譜 GLM Coding Plan",
                &["zhipu", "spark"],
                "show_zhipu",
                KeyAccess {
                    page: "https://open.bigmodel.cn/usercenter/apikeys",
                    advice: ORDINARY_KEY,
                    aliases: "zhipu bigmodel glm 智谱 中國",
                },
            ),
            keyed(
                "ollama",
                "Ollama Cloud",
                &["ollama", "spark"],
                "show_ollama",
                KeyAccess {
                    page: "https://ollama.com/settings/keys",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "elevenlabs",
                "ElevenLabs",
                &["elevenlabs", "spark"],
                "show_elevenlabs",
                KeyAccess {
                    page: "https://elevenlabs.io/app/settings/api-keys",
                    advice: "建立金鑰時開啟權限限制，只給「User」的讀取權限就夠了。",
                    aliases: "語音",
                },
            ),
            keyed(
                "stepfun",
                "StepFun 階躍星辰",
                &["stepfun", "spark"],
                "show_stepfun",
                KeyAccess {
                    page: "https://platform.stepfun.com/interface-key",
                    advice: ORDINARY_KEY,
                    aliases: "阶跃星辰",
                },
            ),
            keyed(
                "mimo",
                "小米 MiMo",
                &["mimo", "spark"],
                "show_mimo",
                KeyAccess {
                    page: "https://mimo.mi.com/platform/console/plan-manage",
                    advice: "這裡要用 Token Plan 專用的金鑰（tp- 開頭），同一把也能使用方案的額度。",
                    aliases: "xiaomi 小米 中國",
                },
            ),
            keyed(
                "mimosg",
                "小米 MiMo（新加坡）",
                &["mimosg", "spark"],
                "show_mimosg",
                KeyAccess {
                    page: "https://mimo.mi.com/platform/console/plan-manage",
                    advice: "這裡要用 Token Plan 專用的金鑰（tp- 開頭），同一把也能使用方案的額度。",
                    aliases: "xiaomi 小米 singapore",
                },
            ),
            keyed(
                "factory",
                "Factory Droid",
                &["factory", "spark"],
                "show_factory",
                KeyAccess {
                    page: "https://app.factory.ai/settings/api-keys",
                    advice: ORDINARY_KEY,
                    aliases: "droid",
                },
            ),
            keyed(
                "manus",
                "Manus",
                &["manus", "spark"],
                "show_manus",
                KeyAccess {
                    page: "https://manus.im/app#settings/developers",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "venice",
                "Venice",
                &["venice", "spark"],
                "show_venice",
                KeyAccess {
                    page: "https://venice.ai/settings/api",
                    advice: "建立金鑰時選「Inference Only」。這種金鑰仍能付費使用模型，但不能管理帳號。",
                    aliases: "",
                },
            ),
            keyed(
                "siliconflow",
                "SiliconFlow 硅基流動",
                &["siliconflow", "spark"],
                "show_siliconflow",
                KeyAccess {
                    page: "https://cloud.siliconflow.com/account/ak",
                    advice: ORDINARY_KEY,
                    aliases: "硅基流动 矽基流動 國際",
                },
            ),
            keyed(
                "vercel",
                "Vercel AI Gateway",
                &["vercel", "spark"],
                "show_vercel",
                KeyAccess {
                    page: "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai-gateway%2Fapi-keys",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "tavily",
                "Tavily",
                &["tavily", "spark"],
                "show_tavily",
                KeyAccess {
                    page: "https://app.tavily.com",
                    advice: ORDINARY_KEY,
                    aliases: "搜尋",
                },
            ),
            keyed(
                "synthetic",
                "Synthetic",
                &["synthetic", "spark"],
                "show_synthetic",
                KeyAccess {
                    page: "https://synthetic.new/user-settings/api",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "fal",
                "fal",
                &["fal", "spark"],
                "show_fal",
                KeyAccess {
                    page: "https://fal.ai/dashboard/keys",
                    advice: "建立金鑰時選「READONLY」：只能查看，不能花費點數。",
                    aliases: "圖片",
                },
            ),
            keyed(
                "deepinfra",
                "DeepInfra",
                &["deepinfra", "spark"],
                "show_deepinfra",
                KeyAccess {
                    page: "https://deepinfra.com/dash/keys",
                    advice: "建立金鑰時只給「billing:read」權限就夠了。",
                    aliases: "",
                },
            ),
            keyed(
                "linkup",
                "Linkup",
                &["linkup", "spark"],
                "show_linkup",
                KeyAccess {
                    page: "https://app.linkup.so",
                    advice: ORDINARY_KEY,
                    aliases: "搜尋",
                },
            ),
            keyed(
                "meshy",
                "Meshy",
                &["meshy", "spark"],
                "show_meshy",
                KeyAccess {
                    page: "https://www.meshy.ai/developers/keys",
                    advice: ORDINARY_KEY,
                    aliases: "3d",
                },
            ),
            keyed(
                "tripo",
                "Tripo",
                &["tripo", "spark"],
                "show_tripo",
                KeyAccess {
                    page: "https://developers.tripo3d.ai/en/keys",
                    advice: ORDINARY_KEY,
                    aliases: "3d",
                },
            ),
            keyed(
                "soniox",
                "Soniox",
                &["soniox", "spark"],
                "show_soniox",
                KeyAccess {
                    page: "https://console.soniox.com",
                    advice: "請建立「Organization API key」，只勾選「Balance and spend」：只能查看，不能花費。",
                    aliases: "語音",
                },
            ),
            keyed(
                "trustedrouter",
                "TrustedRouter",
                &["trustedrouter", "spark"],
                "show_trustedrouter",
                KeyAccess {
                    page: "https://trustedrouter.com/console/api-keys",
                    advice: "建立金鑰時只給「balance:read」：只能查看餘額，不能花費。",
                    aliases: "",
                },
            ),
            keyed(
                "devpass",
                "DevPass（LLM Gateway）",
                &["devpass", "spark"],
                "show_devpass",
                KeyAccess {
                    page: "https://llmgateway.io/dashboard",
                    advice: ORDINARY_KEY,
                    aliases: "llmgateway",
                },
            ),
            keyed(
                "neuralwatt",
                "Neuralwatt",
                &["neuralwatt", "spark"],
                "show_neuralwatt",
                KeyAccess {
                    page: "https://portal.neuralwatt.com/dashboard",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "hyper",
                "Charm Hyper",
                &["hyper", "spark"],
                "show_hyper",
                KeyAccess {
                    page: "https://hyper.charm.land/app",
                    advice: ORDINARY_KEY,
                    aliases: "charm",
                },
            ),
            keyed(
                "aiand",
                "ai&",
                &["aiand", "spark"],
                "show_aiand",
                KeyAccess {
                    page: "https://console.aiand.com",
                    advice: "建立受限制的金鑰，只給「Balance API」。要由 Owner 或 Admin 建立才讀得到。",
                    aliases: "aiand",
                },
            ),
            keyed(
                "sofya",
                "Sofya",
                &["sofya", "spark"],
                "show_sofya",
                KeyAccess {
                    page: "https://sofya.co/dashboard#keys",
                    advice: ORDINARY_KEY,
                    aliases: "搜尋",
                },
            ),
            keyed(
                "morse",
                "Morse",
                &["morse", "spark"],
                "show_morse",
                KeyAccess {
                    page: "https://console.trymorse.ai/keys",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
            keyed(
                "xkiro",
                "xKiro",
                &["xkiro", "spark"],
                "show_xkiro",
                KeyAccess {
                    page: "https://xkiro.com/dashboard/api/keys",
                    advice: ORDINARY_KEY,
                    aliases: "",
                },
            ),
        ],
        feeds_key: None,
        actions: &[
            "login_codex",
            "login_claude",
            "login_gemini",
            "login_openrouter",
            "login_kimi",
            "login_opencode",
            "login_mistral",
            "login_minimax",
            "login_huggingface",
            "login_kilo",
            "login_poe",
            "fetch_now",
            "logout_all",
        ],
    },
    AccountGroup {
        package: "com.deskkit.time",
        services: &[
            oauth("calendar_google", "Google 日曆", &["google", "calendar"]),
            oauth(
                "calendar_microsoft",
                "Microsoft 365",
                &["microsoft", "calendar"],
            ),
        ],
        feeds_key: Some("ics_url"),
        actions: &[
            "connect_google",
            "disconnect_google",
            "connect_microsoft",
            "disconnect_microsoft",
            "sync_calendar",
        ],
    },
    AccountGroup {
        package: "com.deskkit.focus",
        services: &[
            oauth("todo_google", "Google 工作", &["google", "checklist"]),
            oauth(
                "todo_microsoft",
                "Microsoft To Do",
                &["microsoft", "checklist"],
            ),
            // 沒有瀏覽器登入可用：只保留給已經連結的使用者（繼續同步、可以中斷連結）
            AccountService {
                sign_in: false,
                clear_keys: &["apple_id", "apple_app_password"],
                ..oauth("todo_apple", "iCloud 提醒事項", &["icloud", "checklist"])
            },
        ],
        feeds_key: None,
        actions: &[
            "connect_google",
            "disconnect_google",
            "connect_microsoft",
            "disconnect_microsoft",
            "disconnect_apple",
            "sync_todo",
        ],
    },
];

impl AccountGroup {
    /// 以識別碼找服務。
    #[must_use]
    pub fn service(&self, id: &str) -> Option<&'static AccountService> {
        self.services.iter().find(|s| s.id == id)
    }
}

/// 全部套件的帳號清單。
#[must_use]
pub fn groups() -> &'static [AccountGroup] {
    GROUPS
}

/// 登入這個服務之前要先讓使用者看過的說明；不需要時為 `None`。
#[must_use]
pub fn notice_for(service_id: &str) -> Option<&'static str> {
    GROUPS.iter().find_map(|g| g.service(service_id))?.notice
}

/// 這個小工具的帳號清單；目錄裡沒有，或 manifest 沒有宣告 `account_source` 欄位時為 `None`。
#[must_use]
pub fn group_for(manifest: &WidgetManifest) -> Option<&'static AccountGroup> {
    let declared = manifest
        .config
        .iter()
        .any(|f| f.presentation == Some(ConfigPresentation::AccountSource));
    GROUPS
        .iter()
        .find(|g| declared && g.package == manifest.widget.id)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn official(dir: &str) -> WidgetManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../widgets")
            .join(dir)
            .join("manifest.toml");
        let text = std::fs::read_to_string(path).expect("manifest");
        WidgetManifest::from_toml_str(&text).expect("valid manifest")
    }

    #[test]
    fn every_reference_exists_in_the_official_manifests() {
        for dir in ["widget-ai-usage", "widget-time", "widget-focus"] {
            let manifest = official(dir);
            let group = group_for(&manifest).expect(dir);
            let has_key = |key: &str| manifest.config.iter().any(|f| f.key == key);
            for service in group.services {
                assert!(!service.icons.is_empty() && !service.name.is_empty());
                // 每個服務有自己的標誌，不共用內容的圖示
                assert!(!["calendar", "checklist", "link"].contains(&service.icons[0]));
                let same = group
                    .services
                    .iter()
                    .filter(|s| s.icons[0] == service.icons[0]);
                assert_eq!(same.count(), 1, "{}", service.id);
                for key in service.clear_keys {
                    assert!(has_key(key), "{dir} {key}");
                }
                if let Some(key) = service.show_key {
                    assert!(has_key(key), "{dir} {key}");
                }
            }
            if let Some(key) = group.feeds_key {
                assert!(has_key(key), "{dir} {key}");
            }
            for id in group.actions {
                assert!(manifest.actions.iter().any(|a| a.id == *id), "{dir} {id}");
            }
        }
    }

    /// AI 服務清單與對照表一致：開放登入的都選得到，設定鍵與動作依識別碼命名。
    #[test]
    fn ai_services_match_the_provider_table() {
        use crate::ai_providers::{ai_provider_index, offered_ai_providers};
        let group = group_for(&official("widget-ai-usage")).expect("AI");
        for provider in offered_ai_providers() {
            assert!(group.service(provider.id).is_some(), "{}", provider.id);
        }
        for service in group.services {
            assert!(ai_provider_index(service.id).is_some(), "{}", service.id);
            let show = format!("show_{}", service.id);
            assert_eq!(service.show_key, Some(show.as_str()));
            // 卡片上的登入動作只給瀏覽器登入的服務；金鑰與官方程式一律在設定頁加入
            let login = format!("login_{}", service.id);
            let browser = service.sign_in && service.key.is_none() && service.id != "parallel";
            assert_eq!(group.actions.contains(&login.as_str()), browser, "{login}");
        }
    }

    #[test]
    fn key_services_say_where_to_get_a_key_and_what_it_can_do() {
        let services = GROUPS.iter().flat_map(|g| g.services);
        let keyed: Vec<_> = services.filter_map(|s| Some((s, s.key?))).collect();
        assert!(keyed.len() > 25);
        for (service, key) in keyed {
            let page = crate::net_guard::parse_outbound_url(key.page);
            assert!(
                page.is_ok() && key.page.starts_with("https://"),
                "{}",
                service.id
            );
            assert!(key.advice.ends_with('。'), "{}", service.id);
            assert!(service.sign_in && service.untested && service.notice.is_none());
        }
    }

    #[test]
    fn credentials_are_kept_but_never_asked_for() {
        // 鍵還在（舊值繼續有效），但設定頁不列出
        for (dir, keys) in [
            (
                "widget-time",
                &["google_client_id", "google_client_secret", "ms_client_id"][..],
            ),
            (
                "widget-focus",
                &[
                    "google_client_id",
                    "google_client_secret",
                    "ms_client_id",
                    "apple_id",
                    "apple_app_password",
                ][..],
            ),
        ] {
            let manifest = official(dir);
            for key in keys {
                let field = manifest.config.iter().find(|f| f.key == *key).expect(key);
                assert_eq!(field.tier, crate::ConfigTier::Internal, "{dir} {key}");
                assert_eq!(field.default, "");
            }
            assert!(!manifest.actions.iter().any(|a| a.id == "connect_apple"));
            for action in &manifest.actions {
                assert!(!action.description.contains("填入"), "{}", action.id);
            }
        }
    }

    #[test]
    fn services_without_clear_permission_need_a_notice() {
        let ids: Vec<&str> = GROUPS
            .iter()
            .flat_map(|g| g.services)
            .filter(|s| s.notice.is_some())
            .map(|s| s.id)
            .collect();
        assert_eq!(
            ids,
            [
                "codex", "claude", "gemini", "kimi", "opencode", "mistral", "minimax", "poe"
            ]
        );
        assert!(notice_for("claude").is_some_and(|t| t.starts_with("Anthropic 不允許")));
        // 使用官方程式的登入身分時一定要說，權限很大也要說
        for (id, words) in [
            ("claude", &["Claude Code 的登入身分", "使用 Claude"][..]),
            (
                "gemini",
                &["Antigravity 的登入身分", "刪除你的 Google Cloud 資料"],
            ),
            ("kimi", &["Kimi Code 的登入身分"]),
        ] {
            let text = notice_for(id).unwrap_or_default();
            assert!(words.iter().all(|w| text.contains(w)), "{id}");
        }
        // 每則三個重點，一行一點
        for service in GROUPS.iter().flat_map(|g| g.services) {
            let points = service.notice.map_or(3, |text| text.lines().count());
            assert_eq!(points, 3, "{}", service.id);
        }
        assert_eq!(notice_for("openrouter"), None);
        assert_eq!(notice_for("unknown"), None);
    }

    #[test]
    fn other_widgets_do_not_get_an_account_list() {
        assert_eq!(group_for(&official("widget-weather")), None);
        let mut time = official("widget-time");
        for field in &mut time.config {
            field.presentation = None;
        }
        assert_eq!(group_for(&time), None);
    }
}
