//! AI 服務的對照表：識別碼、名稱、圖示、顏色與額度種類的唯一來源。
//!
//! 連線模組、AI 使用量小工具與宿主共用這一份，不另外維護清單。這裡只有靜態資料，不含網址與權杖。
//!
//! - `id` 是線路格式、設定鍵（`show_<id>`）、動作參數與登入資料檔名（`ai-<id>`）共用的識別碼，
//!   發行後不得更改；線路中不在表內的識別碼由讀取端略過。
//! - 表的順序就是卡面上的固定順序。
//! - 只有 `offered` 的服務會出現在登入清單並由宿主同步；其餘只備妥名稱、圖示與顏色。
//!   需要自己登錄用戶端的服務，編譯時有提供識別碼才開放。
#![forbid(unsafe_code)]

use crate::{Hue, SemanticColor};

/// 服務回報的額度種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiQuotaKind {
    /// 每段時間重置的額度（5 小時、每週、每月…）
    Windows,
    /// 帳戶點數的已用比例，沒有時段
    Credits,
    /// 沒有上限的餘額：只有數量，沒有比例
    Balance,
}

/// 一個 AI 服務。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiProvider {
    /// 識別碼
    pub id: &'static str,
    /// 區塊標題用的完整名稱
    pub title: &'static str,
    /// 一般名稱（清單與朗讀）
    pub name: &'static str,
    /// 窄欄用的短名稱（圖示加名稱要放進 92 DIP）
    pub short: &'static str,
    /// 圖示名稱；加上 `-mono` 為單色版
    pub icon: &'static str,
    /// 額度充足時進度條的顏色。服務比顏色多，後來加入的服務會重複；同一張卡片上由小工具避開
    pub color: SemanticColor,
    /// 額度種類
    pub quota: AiQuotaKind,
    /// 是否開放登入與同步
    pub offered: bool,
}

/// 編譯時提供的 Hugging Face 用戶端識別碼（`DESKKIT_HF_CLIENT_ID`；公開資訊，不是密鑰）。
pub const HUGGINGFACE_CLIENT_ID: Option<&str> = filled(option_env!("DESKKIT_HF_CLIENT_ID"));
/// 編譯時提供的 Poe 用戶端識別碼（`DESKKIT_POE_CLIENT_ID`；公開資訊，不是密鑰）。
pub const POE_CLIENT_ID: Option<&str> = filled(option_env!("DESKKIT_POE_CLIENT_ID"));

/// 空字串（發行流程沒有設定變數）視為沒有提供。
const fn filled(value: Option<&'static str>) -> Option<&'static str> {
    match value {
        Some(id) if !id.is_empty() => Some(id),
        _ => None,
    }
}

/// 完整名稱與一般名稱相同的服務。
const fn service(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    icon: &'static str,
    hue: Hue,
    quota: AiQuotaKind,
    offered: bool,
) -> AiProvider {
    AiProvider {
        id,
        title: name,
        name,
        short,
        icon,
        color: SemanticColor::Hue(hue),
        quota,
        offered,
    }
}

/// 全部服務，依卡面上的固定順序。
pub const AI_PROVIDERS: [AiProvider; 47] = {
    use AiQuotaKind::{Balance, Credits, Windows};
    [
        AiProvider {
            id: "gemini",
            title: "Google Antigravity",
            name: "Google Antigravity",
            short: "Antigravity",
            icon: "antigravity",
            color: SemanticColor::Accent,
            quota: Windows,
            offered: true,
        },
        AiProvider {
            id: "claude",
            title: "Claude 訂閱（Pro/Max）",
            name: "Claude 訂閱",
            short: "Claude",
            icon: "claude",
            color: SemanticColor::Coral,
            quota: Windows,
            offered: true,
        },
        AiProvider {
            id: "codex",
            title: "ChatGPT / Codex 訂閱",
            name: "ChatGPT / Codex",
            short: "ChatGPT",
            icon: "openai",
            color: SemanticColor::Teal,
            quota: Windows,
            offered: true,
        },
        AiProvider {
            id: "openrouter",
            title: "OpenRouter",
            name: "OpenRouter",
            short: "OpenRouter",
            icon: "openrouter",
            color: SemanticColor::Purple,
            quota: Credits,
            offered: true,
        },
        service(
            "copilot",
            "GitHub Copilot",
            "Copilot",
            "copilot",
            Hue::Leaf,
            Windows,
            false,
        ),
        service(
            "grok",
            "Grok",
            "Grok",
            "grok",
            Hue::Graphite,
            Windows,
            false,
        ),
        service("kimi", "Kimi", "Kimi", "kimi", Hue::Sky, Windows, true),
        service(
            "opencode",
            "OpenCode",
            "OpenCode",
            "opencode",
            Hue::Bronze,
            Windows,
            true,
        ),
        service(
            "mistral",
            "Mistral",
            "Mistral",
            "mistral",
            Hue::Indigo,
            Windows,
            true,
        ),
        service(
            "minimax",
            "MiniMax",
            "MiniMax",
            "minimax",
            Hue::Pink,
            Windows,
            true,
        ),
        service(
            "huggingface",
            "Hugging Face",
            "Hugging Face",
            "huggingface",
            Hue::Lime,
            Balance,
            HUGGINGFACE_CLIENT_ID.is_some(),
        ),
        service(
            "kilo",
            "Kilo Code",
            "Kilo",
            "kilo",
            Hue::Cyan,
            Balance,
            true,
        ),
        service(
            "poe",
            "Poe",
            "Poe",
            "poe",
            Hue::Violet,
            Balance,
            POE_CLIENT_ID.is_some(),
        ),
        // 從這台電腦上的官方程式讀取（依官方文件製作，尚未以真實帳號實測）
        service(
            "doubao",
            "豆包（火山方舟）",
            "豆包",
            "doubao",
            Hue::Sky,
            Windows,
            true,
        ),
        service(
            "muse",
            "Muse Code",
            "Muse Code",
            "muse",
            Hue::Indigo,
            Windows,
            true,
        ),
        // 官方 OAuth（依官方文件製作，尚未以真實帳號實測）
        service(
            "parallel",
            "Parallel",
            "Parallel",
            "parallel",
            Hue::Bronze,
            Balance,
            true,
        ),
        // 使用者自己的 API 金鑰（依官方文件製作，尚未以真實帳號實測）
        service(
            "deepseek",
            "DeepSeek",
            "DeepSeek",
            "deepseek",
            Hue::Indigo,
            Balance,
            true,
        ),
        service(
            "moonshot",
            "Moonshot AI",
            "Moonshot",
            "moonshot",
            Hue::Graphite,
            Balance,
            true,
        ),
        service(
            "moonshotcn",
            "Moonshot AI（中國）",
            "月之暗面",
            "moonshotcn",
            Hue::Bronze,
            Balance,
            true,
        ),
        service(
            "zai",
            "Z.ai Coding Plan",
            "Z.ai",
            "zai",
            Hue::Sky,
            Windows,
            true,
        ),
        service(
            "zhipu",
            "智譜 GLM Coding Plan",
            "智譜",
            "zhipu",
            Hue::Cyan,
            Windows,
            true,
        ),
        service(
            "ollama",
            "Ollama Cloud",
            "Ollama",
            "ollama",
            Hue::Graphite,
            Credits,
            true,
        ),
        service(
            "elevenlabs",
            "ElevenLabs",
            "ElevenLabs",
            "elevenlabs",
            Hue::Violet,
            Credits,
            true,
        ),
        service(
            "stepfun",
            "StepFun 階躍星辰",
            "StepFun",
            "stepfun",
            Hue::Sky,
            Credits,
            true,
        ),
        service(
            "mimo",
            "小米 MiMo",
            "MiMo",
            "mimo",
            Hue::Bronze,
            Credits,
            true,
        ),
        service(
            "mimosg",
            "小米 MiMo（新加坡）",
            "MiMo SG",
            "mimosg",
            Hue::Pink,
            Credits,
            true,
        ),
        service(
            "factory",
            "Factory Droid",
            "Factory",
            "factory",
            Hue::Bronze,
            Windows,
            true,
        ),
        service("manus", "Manus", "Manus", "manus", Hue::Leaf, Balance, true),
        service(
            "venice",
            "Venice",
            "Venice",
            "venice",
            Hue::Pink,
            Balance,
            true,
        ),
        service(
            "siliconflow",
            "SiliconFlow 硅基流動",
            "SiliconFlow",
            "siliconflow",
            Hue::Violet,
            Balance,
            true,
        ),
        service(
            "vercel",
            "Vercel AI Gateway",
            "Vercel AI",
            "vercel",
            Hue::Graphite,
            Balance,
            true,
        ),
        service(
            "tavily",
            "Tavily",
            "Tavily",
            "tavily",
            Hue::Cyan,
            Credits,
            true,
        ),
        service(
            "synthetic",
            "Synthetic",
            "Synthetic",
            "synthetic",
            Hue::Lime,
            Windows,
            true,
        ),
        service("fal", "fal", "fal", "fal", Hue::Violet, Balance, true),
        service(
            "deepinfra",
            "DeepInfra",
            "DeepInfra",
            "deepinfra",
            Hue::Indigo,
            Balance,
            true,
        ),
        service(
            "linkup",
            "Linkup",
            "Linkup",
            "linkup",
            Hue::Sky,
            Balance,
            true,
        ),
        service("meshy", "Meshy", "Meshy", "meshy", Hue::Lime, Balance, true),
        service("tripo", "Tripo", "Tripo", "tripo", Hue::Lime, Balance, true),
        service(
            "soniox",
            "Soniox",
            "Soniox",
            "soniox",
            Hue::Leaf,
            Balance,
            true,
        ),
        service(
            "trustedrouter",
            "TrustedRouter",
            "TrustedRouter",
            "trustedrouter",
            Hue::Cyan,
            Balance,
            true,
        ),
        service(
            "devpass",
            "DevPass（LLM Gateway）",
            "DevPass",
            "devpass",
            Hue::Leaf,
            Windows,
            true,
        ),
        service(
            "neuralwatt",
            "Neuralwatt",
            "Neuralwatt",
            "neuralwatt",
            Hue::Leaf,
            Credits,
            true,
        ),
        service(
            "hyper",
            "Charm Hyper",
            "Hyper",
            "hyper",
            Hue::Pink,
            Balance,
            true,
        ),
        service("aiand", "ai&", "ai&", "aiand", Hue::Sky, Balance, true),
        service("sofya", "Sofya", "Sofya", "sofya", Hue::Pink, Balance, true),
        service(
            "morse",
            "Morse",
            "Morse",
            "morse",
            Hue::Indigo,
            Balance,
            true,
        ),
        service(
            "xkiro",
            "xKiro",
            "xKiro",
            "xkiro",
            Hue::Violet,
            Windows,
            true,
        ),
    ]
};

/// 識別碼在表中的位置；不認得時為 `None`。
#[must_use]
pub fn ai_provider_index(id: &str) -> Option<usize> {
    AI_PROVIDERS.iter().position(|p| p.id == id)
}

/// 開放登入與同步的服務。
pub fn offered_ai_providers() -> impl Iterator<Item = &'static AiProvider> {
    AI_PROVIDERS.iter().filter(|p| p.offered)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_provider_has_its_own_id_icon_and_colour() {
        let ids: BTreeSet<&str> = AI_PROVIDERS.iter().map(|p| p.id).collect();
        let icons: BTreeSet<&str> = AI_PROVIDERS.iter().map(|p| p.icon).collect();
        for unique in [ids.len(), icons.len()] {
            assert_eq!(unique, AI_PROVIDERS.len());
        }
        // 最早的服務各有一色；之後的服務沿用這些顏色
        let colors: BTreeSet<String> = AI_PROVIDERS[..13]
            .iter()
            .map(|p| format!("{:?}", p.color))
            .collect();
        assert_eq!(colors.len(), 13);
        for provider in &AI_PROVIDERS {
            // 識別碼直接寫進線路格式、設定鍵與檔名
            assert!(provider.id.chars().all(|c| c.is_ascii_lowercase()));
            assert!(!matches!(
                provider.color,
                SemanticColor::Warning | SemanticColor::Danger
            ));
        }
        assert_eq!(ai_provider_index("nobody"), None);
    }

    /// 已發行的識別碼不得更改；沒有登入流程或沒有用戶端識別碼的服務不開放。
    #[test]
    fn only_services_that_can_sign_in_are_offered() {
        let ids: Vec<&str> = AI_PROVIDERS[..13]
            .iter()
            .filter(|p| p.offered)
            .map(|p| p.id)
            .filter(|id| !matches!(*id, "huggingface" | "poe"))
            .collect();
        assert_eq!(
            ids,
            [
                "gemini",
                "claude",
                "codex",
                "openrouter",
                "kimi",
                "opencode",
                "mistral",
                "minimax",
                "kilo"
            ]
        );
        let offered = |id: &str| offered_ai_providers().any(|p| p.id == id);
        assert_eq!(offered("huggingface"), HUGGINGFACE_CLIENT_ID.is_some());
        assert_eq!(offered("poe"), POE_CLIENT_ID.is_some());
        assert_eq!(filled(Some("")), None);
    }
}
