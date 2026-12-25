//! 宿主動作（`deskkit-action://<路徑>`）權限註冊表。
//!
//! 小工具透過 `open-uri` 送出 `deskkit-action://` 開頭的 URI，請宿主代為執行沙盒外的動作
//! （控制媒體、調整音量、鎖定電腦、代為連網同步等）。每一類動作都對應一個獨立的 Manifest 權限，
//! 宣告於 `[permissions] host_actions = [...]`；宿主在執行前以**送出動作的小工具**之 Manifest
//! 檢查，未宣告者一律拒絕並記錄。`open_uri = true` 只代表可以開啟外部 `https://` 連結，
//! 不再隱含任何宿主動作。
//!
//! **觸發條件**（[`HostActionGate`]）：權限只說明「可以做什麼」，觸發條件另外限制「什麼時候可以做」。
//! 有副作用的動作（鎖定電腦、開工作管理員、寫剪貼簿、開外部連結、連結帳號、登入網站、控制媒體與音量）
//! 只接受使用者實際點擊時（`on-action` 那一次呼叫內）送出的請求；`on-wakeup`、`on-telemetry`、
//! `on-init` 等背景回呼送出的一律丟棄並記錄。代為同步類動作（天氣、股價、行事曆、AI 用量）
//! 任何回呼都可送出，但背景來源每個小工具每個動詞有最小間隔，期間的請求合併為最新一筆延後送出。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use thiserror::Error;

use crate::WidgetManifest;

/// 宿主動作 URI 的固定前綴。
pub const HOST_ACTION_SCHEME: &str = "deskkit-action://";

/// 權限名稱：控制正在播放的媒體。
pub const PERM_MEDIA_CONTROL: &str = "media.control";
/// 權限名稱：調整音量、靜音與切換預設音訊輸出裝置。
pub const PERM_AUDIO_CONTROL: &str = "audio.control";
/// 權限名稱：鎖定電腦。
pub const PERM_POWER_LOCK: &str = "power.lock";
/// 權限名稱：開啟工作管理員。
pub const PERM_SYSTEM_TASK_MANAGER: &str = "system.task_manager";
/// 權限名稱：把無線裝置電量報告複製到剪貼簿（另需 `clipboard_write = true`）。
pub const PERM_DEVICES_COPY_REPORT: &str = "devices.copy_report";
/// 立即重新讀取電池與已連接裝置的電量（`devices/refresh`），並開啟這個小工具的設定頁
/// （`devices/settings`）。
pub const PERM_DEVICES_REFRESH: &str = "devices.refresh";
/// 權限名稱：保存便條內容並開啟文字輸入框。
pub const PERM_NOTES_STORAGE: &str = "notes.storage";
/// 權限名稱：由宿主代為連線取得天氣。
pub const PERM_WEATHER_SYNC: &str = "weather.sync";
/// 權限名稱：由宿主代為連線取得股價。
pub const PERM_STOCKS_SYNC: &str = "stocks.sync";
/// 權限名稱：讀取此小工具設定的 ICS 訂閱與它自己連結的行事曆帳號之行程。
pub const PERM_CALENDAR_SYNC: &str = "calendar.sync";
/// 權限名稱：連結或中斷 Google / Microsoft 行事曆帳號。
pub const PERM_CALENDAR_ACCOUNTS: &str = "calendar.accounts";
/// 權限名稱：讀取此小工具連結的 Google 工作、Microsoft To Do 與 iCloud 提醒事項。
pub const PERM_TODO_SYNC: &str = "todo.sync";
/// 權限名稱：連結或中斷 Google / Microsoft To Do 帳號。
pub const PERM_TODO_ACCOUNTS: &str = "todo.accounts";
/// 權限名稱：把待辦事項的完成狀態回寫到已連結的帳號。
pub const PERM_TODO_WRITE: &str = "todo.write";
/// 權限名稱：登入 `ChatGPT` / Claude 網站並讀取用量。
pub const PERM_AI_USAGE: &str = "ai.usage";
/// 權限名稱：開啟使用者在此小工具設定中釘選的 App、資料夾與網址，並開啟新增項目的輸入框。
///
/// 小工具只送出項目序號（`launcher/open?slot=N`），實際目標一律由宿主從該實例的設定檔讀取，
/// 沙盒無法指定任意路徑或網址（見 `crate::launcher`）。v1 只開放給內建套件（宿主另行檢查）。
pub const PERM_LAUNCHER_OPEN: &str = "launcher.open";
/// 權限名稱：在檔案總管開啟卡片上列出的磁碟。
///
/// 只收磁碟機代號（`disk/open?C`），而且必須是 DeskKit 量到容量的本機磁碟；不接受任何路徑。
pub const PERM_DISK_OPEN: &str = "disk.open";
/// 權限名稱：以瀏覽器開啟行程的網頁。
///
/// 只能開啟宿主自己同步回來、寫在這張卡片行程資料裡的 `https://` 連結（`calendar/open?<連結>`）。
pub const PERM_CALENDAR_OPEN: &str = "calendar.open";
/// 權限名稱：請宿主替自己的動作開啟文字輸入框。
pub const PERM_CARD_PROMPT: &str = "card.prompt";
/// 權限名稱：切換自己卡片上的照片，並開啟資料夾選擇視窗（小工具拿不到路徑與照片內容）。
pub const PERM_ALBUM_CONTROL: &str = "album.control";
/// 權限名稱：操作使用者在管理中心加入的家庭裝置與場景（小工具拿不到位址與金鑰）。
pub const PERM_HOME_CONTROL: &str = "home.control";
/// 讀取使用者選的資料夾裡的歌詞檔（只有內建的媒體小工具）。
pub const PERM_MEDIA_LYRICS: &str = "media.lyrics";

/// 權限名稱：切換這台電腦的 Wi-Fi、藍牙與 HDR、調整內建螢幕亮度，並開啟對應的 Windows 設定頁。
///
/// 三個動詞都只接受使用者實際點擊；要切換的狀態寫在動作裡（`controls/switch?wifi=off`）。
pub const PERM_SYSTEM_CONTROLS: &str = "system.controls";

/// `card/prompt` 的動詞。
const CARD_PROMPT_VERB: &str = "card/prompt";
/// 輸入框預填文字的長度上限（字元）。
pub const MAX_PROMPT_INITIAL_CHARS: usize = 500;

/// 小工具請宿主開啟的輸入框：標題、提示字、按鈕與檢查方式取自 `[[actions]]` 中 `action` 的欄位
/// （必須宣告 `prompt_text = true`），結果以 `on_action(action, Some(文字))` 送回。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardPrompt {
    /// `[[actions]]` 的 `id`
    pub action: String,
    /// 預填文字（全選）；可為空
    pub initial: String,
}

/// 組出開啟輸入框的完整 URI，交給 SDK 的 `host_open_uri`；需要 `card.prompt` 權限與使用者點擊。
#[must_use]
pub fn card_prompt_uri(action: &str, initial: &str) -> String {
    let mut uri = format!("{HOST_ACTION_SCHEME}{CARD_PROMPT_VERB}?action={action}&initial=");
    for c in initial.chars().take(MAX_PROMPT_INITIAL_CHARS) {
        // 其他字元（含中文）原樣傳遞；只有會被誤讀的才編碼
        match c {
            '%' => uri.push_str("%25"),
            '&' => uri.push_str("%26"),
            '\n' | '\r' => uri.push_str("%20"),
            _ => uri.push(c),
        }
    }
    uri
}

/// 解析 `card/prompt?action=<動作 id>&initial=<文字>`（`initial` 可省略）；不是這個動作或沒有寫
/// `action` 時回傳 `None`。
#[must_use]
pub fn parse_card_prompt(action_path: &str) -> Option<CardPrompt> {
    let query = action_path.trim().strip_prefix(CARD_PROMPT_VERB)?;
    let query = query.strip_prefix('?')?;
    let mut prompt = CardPrompt {
        action: String::new(),
        initial: String::new(),
    };
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some(("action", id)) => prompt.action = percent_decode(id).trim().to_string(),
            Some(("initial", text)) => {
                prompt.initial = percent_decode(text)
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_PROMPT_INITIAL_CHARS)
                    .collect();
            }
            _ => {}
        }
    }
    (!prompt.action.is_empty()).then_some(prompt)
}

/// `disk/open?C` 的磁碟機代號；不是單一英文字母時為 `None`。
#[must_use]
pub fn parse_disk_open(action_path: &str) -> Option<char> {
    let mut letters = action_path.trim().strip_prefix("disk/open?")?.chars();
    match (letters.next(), letters.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// `%XX` 還原成原本的位元組；不完整的 `%` 照原樣保留。
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let decoded = (b == b'%')
            .then(|| text.get(i + 1..i + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|h| h.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(decoded.unwrap_or(b));
        i += if decoded.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 單一宿主動作權限的定義。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostActionPermission {
    /// Manifest 中使用的權限名稱（如 `"media.control"`）
    pub name: &'static str,
    /// 給使用者看的白話說明（顯示於安裝同意視窗）
    pub description_zh: &'static str,
    /// 此權限涵蓋的動作動詞（`deskkit-action://` 之後、`?` 或換行之前的部分）
    pub verbs: &'static [&'static str],
    /// 執行此動作是否另需 `clipboard_write = true`
    pub requires_clipboard_write: bool,
}

/// 全部合法宿主動作權限（`[permissions].host_actions` 只能使用此表內的名稱）。
pub(crate) const KNOWN_HOST_ACTION_PERMISSIONS: &[HostActionPermission] = &[
    HostActionPermission {
        name: PERM_MEDIA_CONTROL,
        description_zh: "控制正在播放的媒體（播放／暫停、上一首、下一首、改變播放位置）",
        verbs: &[
            "media/play-pause",
            "media/next",
            "media/prev",
            crate::media_timeline::SEEK_VERB,
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_AUDIO_CONTROL,
        description_zh: "調整系統與各輸出裝置的音量、靜音，切換預設音訊輸出裝置，並讀取輸出裝置名稱",
        verbs: &[
            "audio/device-adjust",
            "audio/device-mute",
            "audio/set-default",
            "audio/set-volume",
            "audio/mute",
            "audio/toggle-mute",
            "audio/vol-down",
            "audio/vol-up",
            "audio/refresh-devices",
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_POWER_LOCK,
        description_zh: "立即鎖定這台電腦（回到登入畫面）",
        verbs: &["power/lock"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_SYSTEM_TASK_MANAGER,
        description_zh: "開啟 Windows 工作管理員",
        verbs: &["system/taskmgr"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_DEVICES_COPY_REPORT,
        description_zh: "把無線裝置（滑鼠、鍵盤、耳機等）的名稱與電量報告複製到剪貼簿",
        verbs: &["devices/copy-report"],
        requires_clipboard_write: true,
    },
    HostActionPermission {
        name: PERM_DEVICES_REFRESH,
        description_zh: "立即重新讀取電池與已連接裝置的電量，並在你點擊時開啟這個小工具的設定頁",
        verbs: &["devices/refresh", "devices/settings"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_NOTES_STORAGE,
        description_zh: "把便條內容保存到此小工具自己的設定檔，並開啟文字輸入框",
        verbs: &["notes/save", "notes/add"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_WEATHER_SYNC,
        description_zh: "由 DeskKit 代為連線 Open-Meteo 取得天氣（會送出你設定的城市名稱）",
        verbs: &["weather/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_STOCKS_SYNC,
        description_zh: "由 DeskKit 代為連線取得股價（會送出你設定的股票代號）",
        verbs: &["stocks/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CALENDAR_SYNC,
        description_zh: "會連線到你設定的行事曆網址（ICS 訂閱）與你在此小工具連結的行事曆帳號，讀取行程",
        verbs: &["calendar/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CALENDAR_ACCOUNTS,
        description_zh: "開啟瀏覽器連結或中斷 Google／Microsoft 行事曆帳號（權杖只供此小工具使用）",
        verbs: &["calendar/connect", "calendar/disconnect"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_TODO_SYNC,
        description_zh: "會連線到你在此小工具連結的 Google 工作、Microsoft To Do 與 iCloud 提醒事項帳號，讀取待辦項目",
        verbs: &["todo/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_TODO_ACCOUNTS,
        description_zh: "開啟瀏覽器連結或中斷 Google／Microsoft To Do 帳號（憑證只供此小工具使用）",
        verbs: &["todo/connect", "todo/disconnect"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_TODO_WRITE,
        description_zh: "把待辦事項的完成狀態、文字與到期日回寫到你已連結的帳號",
        verbs: &["todo/set_done", "todo/edit", "todo/resolve"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_AI_USAGE,
        description_zh: "以預設瀏覽器登入 ChatGPT／Claude 網站，並讀取你的用量與額度",
        verbs: &["ai/fetch", "ai/login", "ai/logout", "ai/accounts"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_LAUNCHER_OPEN,
        description_zh: "開啟你在此小工具設定中釘選的 App、資料夾與網址（只能開啟你自己填入的項目）",
        verbs: &[
            "launcher/open",
            "launcher/add",
            "launcher/more",
            "launcher/poster",
            "launcher/reload-posters",
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_DISK_OPEN,
        description_zh: "在你點磁碟時，用檔案總管開啟卡片上列出的本機磁碟",
        verbs: &["disk/open"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CALENDAR_OPEN,
        description_zh: "在你點行程時，用瀏覽器開啟該行程自己附的網頁（只限 https）",
        verbs: &["calendar/open"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CARD_PROMPT,
        description_zh: "在你點擊小工具時開啟文字輸入框，並取得你在裡面輸入的文字",
        verbs: &[CARD_PROMPT_VERB],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_ALBUM_CONTROL,
        description_zh: "由 DeskKit 在這張卡片顯示你選的資料夾裡的照片（小工具拿不到路徑與照片內容）",
        verbs: &[
            "album/next",
            "album/prev",
            "album/toggle",
            "album/pick-folder",
            "album/rescan",
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_HOME_CONTROL,
        description_zh: "在你點擊時，由 DeskKit 經區域網路操作你加入的家庭裝置與場景（小工具拿不到位址與金鑰）",
        verbs: &[
            "home/set",
            "home/power",
            "home/run",
            "home/scene",
            "home/refresh",
            "home/manage",
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_MEDIA_LYRICS,
        description_zh: "由 DeskKit 在你選的資料夾裡找目前這首歌的歌詞檔（.lrc），並把歌詞交給這張卡片",
        verbs: &["lyrics/pick-folder"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_SYSTEM_CONTROLS,
        description_zh: "在你按下時切換 Wi-Fi、藍牙與 HDR，調整內建螢幕亮度，並開啟對應的 Windows 設定頁",
        verbs: &[
            "controls/switch",
            "controls/brightness",
            "controls/settings",
        ],
        requires_clipboard_write: false,
    },
];

/// 宿主動作被拒絕的原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostActionDenied {
    /// 動作路徑不屬於任何已知宿主動作
    #[error("unknown host action '{0}'")]
    UnknownAction(String),
    /// 小工具未宣告此動作所需的權限
    #[error(
        "host action '{verb}' requires permission '{permission}' in [permissions].host_actions"
    )]
    MissingPermission {
        /// 動作動詞
        verb: String,
        /// 所需權限名稱
        permission: &'static str,
    },
    /// 此動作會寫入剪貼簿，但小工具未宣告 `clipboard_write = true`
    #[error("host action '{0}' writes the clipboard and requires clipboard_write = true")]
    MissingClipboardWrite(String),
}

/// 取出動作路徑的動詞部分（`?` 或換行之前，去除前後空白）。
#[must_use]
pub fn host_action_verb(action_path: &str) -> &str {
    let end = action_path.find(['?', '\n']).unwrap_or(action_path.len());
    action_path[..end].trim()
}

/// 依動作路徑找出所需的宿主動作權限；未知動作回傳 `None`。
#[must_use]
pub(crate) fn find_host_action_permission(
    action_path: &str,
) -> Option<&'static HostActionPermission> {
    let verb = host_action_verb(action_path);
    KNOWN_HOST_ACTION_PERMISSIONS
        .iter()
        .find(|perm| perm.verbs.contains(&verb))
}

/// 依權限名稱查詢定義。
#[must_use]
pub fn host_action_permission_by_name(name: &str) -> Option<&'static HostActionPermission> {
    KNOWN_HOST_ACTION_PERMISSIONS
        .iter()
        .find(|perm| perm.name == name)
}

/// 檢查權限名稱是否存在於 [`KNOWN_HOST_ACTION_PERMISSIONS`]。
#[must_use]
pub fn is_known_host_action_permission(name: &str) -> bool {
    host_action_permission_by_name(name).is_some()
}

/// 背景來源（非點擊）的代為連網同步請求，同一小工具同一動詞的最小間隔。
pub const BACKGROUND_SYNC_MIN_INTERVAL_MS: u64 = 30_000;
/// 背景來源的本機輕量動作（重新讀取音訊裝置、拖曳調整主音量、保存便條）的最小間隔。
pub const BACKGROUND_LOCAL_MIN_INTERVAL_MS: u64 = 2_000;

/// 宿主動作的觸發條件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostActionGate {
    /// 有副作用：只接受使用者實際點擊（`on-action`）當次產生的請求，其他來源丟棄
    UserGesture,
    /// 同步或只影響小工具自己的動作：任何來源都接受；背景來源同一動詞每 `min_interval_ms` 最多一次，
    /// 間隔內的請求合併為最新一筆，到期後送出
    Throttled {
        /// 背景來源的最小間隔 (ms)
        min_interval_ms: u64,
    },
}

/// 寫入剪貼簿的觸發條件（只接受點擊）。
pub const CLIPBOARD_WRITE_GATE: HostActionGate = HostActionGate::UserGesture;
/// 開啟外部 `https://` 連結的觸發條件（只接受點擊）。
pub const EXTERNAL_URI_GATE: HostActionGate = HostActionGate::UserGesture;

/// 依動作路徑（`deskkit-action://` 之後的部分）決定觸發條件；未列出的動詞一律視為有副作用。
#[must_use]
pub fn host_action_gate(action_path: &str) -> HostActionGate {
    match host_action_verb(action_path) {
        "weather/sync" | "stocks/sync" | "calendar/sync" | "todo/sync" | "ai/fetch" => {
            HostActionGate::Throttled {
                min_interval_ms: BACKGROUND_SYNC_MIN_INTERVAL_MS,
            }
        }
        "audio/refresh-devices" | "audio/set-volume" | "notes/save" => HostActionGate::Throttled {
            min_interval_ms: BACKGROUND_LOCAL_MIN_INTERVAL_MS,
        },
        _ => HostActionGate::UserGesture,
    }
}

/// 外部連結允許的最長長度（字元）。
pub const MAX_EXTERNAL_URI_CHARS: usize = 2_048;

/// 外部連結是否可以交給系統瀏覽器開啟：只接受 `https://`、主機名稱非空、
/// 不含空白與控制字元，且長度不超過 [`MAX_EXTERNAL_URI_CHARS`]。
#[must_use]
pub fn is_safe_external_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    let Some(prefix) = trimmed.get(..8) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("https://") {
        return false;
    }
    let rest = &trimmed[8..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
        && !host.starts_with(':')
        && trimmed.chars().count() <= MAX_EXTERNAL_URI_CHARS
        && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `[permissions].open_uri_domains` 的單一項目是否合法：`example.com` 或 `*.example.com`，
/// 只能是 ASCII 字母、數字、連字號與點（國際化網域請寫 `xn--` 形式），至少兩段、每段 1–63 字元、
/// 不以連字號開頭或結尾，總長不超過 253。
#[must_use]
pub fn is_valid_link_domain_pattern(pattern: &str) -> bool {
    let trimmed = pattern.trim();
    let domain = trimmed.strip_prefix("*.").unwrap_or(trimmed);
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// 已正規化的主機名稱（小寫、`xn--` 形式、無結尾點）是否符合 `open_uri_domains` 的一個項目。
///
/// `example.com` 只比對它自己；`*.example.com` 比對任何一層子網域（不含 `example.com` 本身）。
#[must_use]
pub fn link_host_matches(host: &str, pattern: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    let pattern = pattern.strip_suffix('.').unwrap_or(&pattern);
    let host = host.strip_suffix('.').unwrap_or(host);
    match pattern.strip_prefix("*.") {
        Some(parent) => host
            .strip_suffix(parent)
            .and_then(|rest| rest.strip_suffix('.'))
            .is_some_and(|sub| !sub.is_empty()),
        None => host == pattern,
    }
}

/// 觸發條件檢查結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision<T> {
    /// 立即執行
    Dispatch(T),
    /// 背景請求太頻繁：已保留為最新一筆，於 `due_ms` 後由 [`HostActionThrottle::take_due`] 取出
    Deferred {
        /// 預定送出時間 (UNIX ms)
        due_ms: u64,
    },
    /// 拒絕：需要使用者點擊，但請求來自背景回呼
    RequiresUserGesture,
}

/// 單一小工具的宿主動作觸發條件狀態（純邏輯，時間由呼叫端傳入，可單元測試）。
///
/// 以字串鍵（通常是動作動詞）分別記錄最近一次送出時間與延後中的請求。
#[derive(Debug, Clone)]
pub struct HostActionThrottle<T> {
    last_dispatch_ms: BTreeMap<String, u64>,
    deferred: BTreeMap<String, (u64, T)>,
}

impl<T> Default for HostActionThrottle<T> {
    fn default() -> Self {
        Self {
            last_dispatch_ms: BTreeMap::new(),
            deferred: BTreeMap::new(),
        }
    }
}

impl<T> HostActionThrottle<T> {
    /// 建立空狀態。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 依觸發條件決定一筆請求的處置。
    ///
    /// `user_gesture` 為 `true` 代表請求是在使用者點擊觸發的 `on-action` 呼叫內產生。
    pub fn submit(
        &mut self,
        gate: HostActionGate,
        key: &str,
        user_gesture: bool,
        now_ms: u64,
        item: T,
    ) -> GateDecision<T> {
        match gate {
            HostActionGate::UserGesture => {
                if user_gesture {
                    GateDecision::Dispatch(item)
                } else {
                    GateDecision::RequiresUserGesture
                }
            }
            HostActionGate::Throttled { min_interval_ms } => {
                if !user_gesture {
                    if let Some(&last) = self.last_dispatch_ms.get(key) {
                        let due_ms = last.saturating_add(min_interval_ms);
                        // 上次的時間在未來：系統時間被往回調，不再等
                        if (last..due_ms).contains(&now_ms) {
                            self.deferred.insert(key.to_string(), (due_ms, item));
                            return GateDecision::Deferred { due_ms };
                        }
                    }
                }
                // 使用者點擊或已過間隔：立即送出，並取代任何延後中的同類請求
                self.deferred.remove(key);
                self.last_dispatch_ms.insert(key.to_string(), now_ms);
                GateDecision::Dispatch(item)
            }
        }
    }

    /// 取出已到期的延後請求（並把它們記為剛送出）。
    pub fn take_due(&mut self, now_ms: u64) -> Vec<T> {
        let due_keys: Vec<String> = self
            .deferred
            .iter()
            .filter(|(key, (due, _))| {
                // 上次送出的時間在未來：系統時間被往回調，不等到原本的時間
                *due <= now_ms
                    || self
                        .last_dispatch_ms
                        .get(*key)
                        .is_some_and(|last| *last > now_ms)
            })
            .map(|(key, _)| key.clone())
            .collect();
        let mut out = Vec::with_capacity(due_keys.len());
        for key in due_keys {
            if let Some((_, item)) = self.deferred.remove(&key) {
                self.last_dispatch_ms.insert(key, now_ms);
                out.push(item);
            }
        }
        out
    }

    /// 最早一筆延後請求的預定時間。
    #[must_use]
    pub fn next_due_ms(&self) -> Option<u64> {
        self.deferred.values().map(|(due, _)| *due).min()
    }
}

impl WidgetManifest {
    /// 此小工具是否宣告了指定的宿主動作權限。
    #[must_use]
    pub(crate) fn has_host_action_permission(&self, name: &str) -> bool {
        self.permissions.host_actions.iter().any(|p| p == name)
    }

    /// 以此小工具的 Manifest 檢查是否可以執行指定的宿主動作路徑（`deskkit-action://` 之後的部分）。
    ///
    /// # Errors
    /// 未知動作、未宣告所需權限，或動作會寫入剪貼簿但未宣告 `clipboard_write` 時回傳 [`HostActionDenied`]。
    pub fn authorize_host_action(
        &self,
        action_path: &str,
    ) -> Result<&'static HostActionPermission, HostActionDenied> {
        let verb = host_action_verb(action_path);
        let perm = find_host_action_permission(action_path)
            .ok_or_else(|| HostActionDenied::UnknownAction(verb.to_string()))?;
        if !self.has_host_action_permission(perm.name) {
            return Err(HostActionDenied::MissingPermission {
                verb: verb.to_string(),
                permission: perm.name,
            });
        }
        if perm.requires_clipboard_write && !self.permissions.clipboard_write {
            return Err(HostActionDenied::MissingClipboardWrite(verb.to_string()));
        }
        Ok(perm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with(host_actions: &str, clipboard_write: bool) -> WidgetManifest {
        let raw = format!(
            r#"
[widget]
id = "com.example.actions"
name = "Actions"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
host_actions = [{host_actions}]
clipboard_write = {clipboard_write}
open_uri = true

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#
        );
        WidgetManifest::from_toml_str(&raw).expect("valid manifest")
    }

    #[test]
    fn every_permission_has_unique_name_and_verbs() {
        let mut names = std::collections::HashSet::new();
        let mut verbs = std::collections::HashSet::new();
        for perm in KNOWN_HOST_ACTION_PERMISSIONS {
            assert!(names.insert(perm.name), "duplicate {}", perm.name);
            assert_ne!(perm.description_zh, "");
            for verb in perm.verbs {
                assert!(verbs.insert(*verb), "verb {verb} mapped twice");
            }
        }
    }

    #[test]
    fn verb_parsing_ignores_query_and_payload() {
        assert_eq!(host_action_verb("weather/sync?Taipei"), "weather/sync");
        assert_eq!(host_action_verb("notes/save\n- [ ] a?b"), "notes/save");
        assert_eq!(host_action_verb(" power/lock "), "power/lock");
        assert_eq!(
            find_host_action_permission("audio/set-default?{id}").map(|p| p.name),
            Some(PERM_AUDIO_CONTROL)
        );
        assert!(find_host_action_permission("power/shutdown").is_none());
    }

    #[test]
    fn only_a_drive_letter_can_be_opened() {
        assert_eq!(parse_disk_open("disk/open?C"), Some('C'));
        assert_eq!(parse_disk_open("disk/open?d"), Some('D'));
        for bad in [
            "disk/open",
            "disk/open?",
            "disk/open?C:",
            "disk/open?C:\\Windows",
            "disk/open?\\\\server\\share",
            "disk/open?1",
            "disk/open?磁",
            "disk/openX?C",
        ] {
            assert_eq!(parse_disk_open(bad), None, "{bad}");
        }
    }

    #[test]
    fn link_domain_patterns_are_validated_and_matched_exactly_or_by_subdomain() {
        for ok in [
            "example.com",
            "*.example.com",
            "Docs.Example.COM",
            "xn--fiqs8s.example",
            "example.com.",
        ] {
            assert!(is_valid_link_domain_pattern(ok), "{ok}");
        }
        for bad in [
            "",
            "*",
            "*.com.",
            "com",
            "https://example.com",
            "example.com/path",
            "user@example.com",
            "example.com:443",
            "-bad.com",
            "bad-.com",
            "a..com",
            "例子.com",
            "*.*.example.com",
            "ex ample.com",
        ] {
            assert!(!is_valid_link_domain_pattern(bad), "{bad}");
        }
        assert!(link_host_matches("example.com", "example.com"));
        assert!(link_host_matches("example.com", "EXAMPLE.com."));
        assert!(!link_host_matches("www.example.com", "example.com"));
        assert!(link_host_matches("www.example.com", "*.example.com"));
        assert!(link_host_matches("a.b.example.com", "*.example.com"));
        assert!(!link_host_matches("example.com", "*.example.com"));
        assert!(!link_host_matches("badexample.com", "*.example.com"));
        assert!(!link_host_matches("example.com.evil.net", "example.com"));
        assert!(!link_host_matches("example.com.evil.net", "*.example.com"));
    }

    #[test]
    fn open_uri_alone_no_longer_grants_host_actions() {
        // 只宣告 open_uri（舊版行為）的小工具：鎖定電腦、媒體、音訊裝置、剪貼簿報告全部被拒
        let manifest = manifest_with("", false);
        for path in [
            "power/lock",
            "media/play-pause",
            "media/seek?98000&7&243000",
            "audio/set-default?dev",
            "devices/copy-report",
            "calendar/sync",
            "ai/fetch",
        ] {
            assert!(
                matches!(
                    manifest.authorize_host_action(path),
                    Err(HostActionDenied::MissingPermission { .. })
                ),
                "{path} should be denied"
            );
        }
        assert!(matches!(
            manifest.authorize_host_action("system/format-c"),
            Err(HostActionDenied::UnknownAction(_))
        ));
    }

    #[test]
    fn granted_permission_only_covers_its_own_actions() {
        let manifest = manifest_with(r#""media.control""#, false);
        assert_eq!(
            manifest.authorize_host_action("media/next").map(|p| p.name),
            Ok(PERM_MEDIA_CONTROL)
        );
        assert_eq!(
            manifest
                .authorize_host_action("media/seek?98000&7&243000")
                .map(|p| p.name),
            Ok(PERM_MEDIA_CONTROL)
        );
        assert!(manifest.authorize_host_action("power/lock").is_err());
        assert!(manifest.authorize_host_action("audio/vol-up").is_err());
    }

    #[test]
    fn copy_report_also_requires_clipboard_write() {
        let without = manifest_with(r#""devices.copy_report""#, false);
        assert_eq!(
            without.authorize_host_action("devices/copy-report"),
            Err(HostActionDenied::MissingClipboardWrite(
                "devices/copy-report".to_string()
            ))
        );
        let with = manifest_with(r#""devices.copy_report""#, true);
        assert!(with.authorize_host_action("devices/copy-report").is_ok());
    }

    #[test]
    fn side_effect_actions_require_a_user_gesture() {
        // 每個已知動詞都有明確分類；新增動詞時必須在這裡決定
        let throttled = [
            "weather/sync",
            "stocks/sync",
            "calendar/sync",
            "todo/sync",
            "ai/fetch",
            "audio/refresh-devices",
            "audio/set-volume",
            "notes/save",
        ];
        for perm in KNOWN_HOST_ACTION_PERMISSIONS {
            for verb in perm.verbs {
                let gate = host_action_gate(verb);
                if throttled.contains(verb) {
                    assert!(matches!(gate, HostActionGate::Throttled { .. }), "{verb}");
                } else {
                    assert_eq!(gate, HostActionGate::UserGesture, "{verb}");
                }
            }
        }
        for path in [
            "power/lock",
            "system/taskmgr",
            "calendar/connect?google",
            "calendar/disconnect?microsoft",
            "ai/login?claude",
            "ai/logout?all",
            "ai/accounts",
            "devices/copy-report",
            "devices/refresh",
            "devices/settings",
            "media/play-pause",
            "media/seek?98000&7&243000",
            "audio/set-default?{dev}",
            "notes/add",
            "launcher/open?slot=1",
            "launcher/add",
            "launcher/more",
            "launcher/poster?slot=1",
            "launcher/reload-posters",
            "controls/switch?wifi=off",
            "controls/brightness?40",
            "controls/settings?colors",
            "card/prompt?action=label",
            "disk/open?C",
            "calendar/open?https://example.com/",
            "unknown/verb",
        ] {
            let mut throttle = HostActionThrottle::new();
            assert_eq!(
                throttle.submit(host_action_gate(path), path, false, 1_000, ()),
                GateDecision::RequiresUserGesture,
                "{path} from a background callback must be dropped"
            );
            assert_eq!(
                throttle.submit(host_action_gate(path), path, true, 1_000, ()),
                GateDecision::Dispatch(())
            );
        }
        assert_eq!(CLIPBOARD_WRITE_GATE, HostActionGate::UserGesture);
        assert_eq!(EXTERNAL_URI_GATE, HostActionGate::UserGesture);
    }

    #[test]
    fn background_sync_is_rate_limited_and_coalesced() {
        let gate = host_action_gate("weather/sync?Taipei");
        let mut throttle = HostActionThrottle::new();
        assert_eq!(
            throttle.submit(gate, "weather/sync", false, 10_000, "Taipei"),
            GateDecision::Dispatch("Taipei")
        );
        // 間隔內的背景請求延後，只保留最新一筆
        let due = 10_000 + BACKGROUND_SYNC_MIN_INTERVAL_MS;
        assert_eq!(
            throttle.submit(gate, "weather/sync", false, 11_000, "Tokyo"),
            GateDecision::Deferred { due_ms: due }
        );
        assert_eq!(
            throttle.submit(gate, "weather/sync", false, 12_000, "Osaka"),
            GateDecision::Deferred { due_ms: due }
        );
        assert_eq!(throttle.next_due_ms(), Some(due));
        assert_eq!(throttle.take_due(due - 1), Vec::<&str>::new());
        assert_eq!(throttle.take_due(due), vec!["Osaka"]);
        assert_eq!(throttle.take_due(due + 100_000), Vec::<&str>::new());
        // 剛送出延後的那一筆：下一筆背景請求再等一個間隔
        assert!(matches!(
            throttle.submit(gate, "weather/sync", false, due + 1, "x"),
            GateDecision::Deferred { .. }
        ));
        // 使用者點擊「立即同步」：不受間隔限制，並取代延後中的請求
        assert_eq!(
            throttle.submit(gate, "weather/sync", true, due + 2, "now"),
            GateDecision::Dispatch("now")
        );
        assert_eq!(throttle.next_due_ms(), None);
        // 不同動詞各自計算
        assert!(matches!(
            throttle.submit(
                host_action_gate("stocks/sync?2330"),
                "stocks/sync",
                false,
                due + 3,
                "s"
            ),
            GateDecision::Dispatch("s")
        ));
    }

    #[test]
    fn a_clock_set_back_releases_background_requests() {
        let gate = host_action_gate("weather/sync?Taipei");
        let start = 7_200_000;
        let mut throttle = HostActionThrottle::new();
        let _ = throttle.submit(gate, "weather/sync", false, start, "Taipei");
        assert!(matches!(
            throttle.submit(gate, "weather/sync", false, start + 1, "Tokyo"),
            GateDecision::Deferred { .. }
        ));
        // 往回調一小時：延後中的立即送出，之後照新的時間計算間隔
        let back = start - 3_600_000;
        assert_eq!(throttle.take_due(back), vec!["Tokyo"]);
        assert!(matches!(
            throttle.submit(gate, "weather/sync", false, back + 1, "Osaka"),
            GateDecision::Deferred { .. }
        ));
        assert_eq!(
            throttle.submit(gate, "weather/sync", false, back - 1, "Kyoto"),
            GateDecision::Dispatch("Kyoto")
        );
    }

    #[test]
    fn external_links_must_be_https() {
        for ok in [
            "https://example.com",
            "HTTPS://Example.com/path?q=1#frag",
            "  https://example.com/a  ",
        ] {
            assert!(is_safe_external_uri(ok), "{ok}");
        }
        for bad in [
            "http://example.com",
            "https://",
            "https:///path",
            "https://:443/x",
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "https://exa mple.com",
            "https://example.com/\nnext",
            "deskkit-action://power/lock",
        ] {
            assert!(!is_safe_external_uri(bad), "{bad}");
        }
        assert!(!is_safe_external_uri(&format!(
            "https://example.com/{}",
            "a".repeat(MAX_EXTERNAL_URI_CHARS)
        )));
    }

    #[test]
    fn manifest_rejects_unknown_host_action_permission() {
        let raw = r#"
[widget]
id = "com.example.bad"
name = "Bad"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
host_actions = ["power.shutdown"]

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#;
        assert!(WidgetManifest::from_toml_str(raw).is_err());
    }

    #[test]
    fn card_prompts_round_trip_their_text() {
        for initial in ["", "07:30 起床", "A&B=100%", "50%25", "?a=b"] {
            let uri = card_prompt_uri("edit_label", initial);
            let path = uri.strip_prefix(HOST_ACTION_SCHEME).unwrap_or_default();
            assert_eq!(host_action_verb(path), "card/prompt");
            let prompt = parse_card_prompt(path).expect(initial);
            assert_eq!(
                (prompt.action.as_str(), prompt.initial.as_str()),
                ("edit_label", initial)
            );
        }
        // 手寫的網址：沒有編碼、沒有預填、不完整的百分號
        let plain = parse_card_prompt("card/prompt?action=set&initial=5% 折扣%2").expect("plain");
        assert_eq!(plain.initial, "5% 折扣%2");
        assert_eq!(
            parse_card_prompt("card/prompt?action=set").map(|p| p.initial),
            Some(String::new())
        );
        let long = "字".repeat(MAX_PROMPT_INITIAL_CHARS + 50);
        let capped = parse_card_prompt(&format!("card/prompt?action=set&initial={long}"));
        assert_eq!(
            capped.map(|p| p.initial.chars().count()),
            Some(MAX_PROMPT_INITIAL_CHARS)
        );
        for bad in [
            "card/prompt",
            "card/prompt?initial=x",
            "card/other?action=x",
            "notes/add",
        ] {
            assert_eq!(parse_card_prompt(bad), None, "{bad}");
        }
        let without = manifest_with("", false);
        assert!(
            without
                .authorize_host_action("card/prompt?action=x")
                .is_err()
        );
        let with = manifest_with(r#""card.prompt""#, false);
        assert!(with.authorize_host_action("card/prompt?action=x").is_ok());
    }
}
