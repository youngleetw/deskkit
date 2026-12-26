//! 安裝同意的權限白話說明。
//!
//! 權限先整理成結構化清單（[`ConsentSummary`]），再由兩個地方各自呈現：
//! 管理中心的自繪同意面板，以及 `wgt install` 的終端機文字（[`format_consent_summary_text`]）。
//! 兩者讀同一份資料，因此文字永遠一致。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use semver::Version;

use crate::host_actions::host_action_permission_by_name;
use crate::{FilesystemPermission, ManifestPermissionsSection, WidgetManifest};

/// 官方小工具使用的 ID 命名空間；使用者自行安裝的套件使用此前綴時，同意視窗會特別提醒。
pub const OFFICIAL_ID_PREFIX: &str = "com.deskkit.";

/// 作者欄位旁固定附上的提醒。
pub const AUTHOR_UNVERIFIED_NOTE: &str = "作者為自行填寫、未經驗證";

/// 使用官方 ID 的第三方套件會顯示的警告。
pub const OFFICIAL_ID_WARNING: &str = "此套件使用 DeskKit 官方小工具的 ID，但並非隨主程式發行；安裝後會取代同 ID 的官方小工具。只有在確定來源時才安裝。";

/// 權限的類別（決定面板上的分組與圖示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionCategory {
    /// 讀取系統狀態（遙測頻道）
    SystemInfo,
    /// 連線到網路
    Network,
    /// 在本機保存資料
    Storage,
    /// 寫入剪貼簿
    Clipboard,
    /// 開啟外部連結
    ExternalLink,
    /// 請 DeskKit 代為執行的系統動作
    HostAction,
    /// 傳送通知（`FP-34`）
    Notification,
}

/// 一項權限的白話說明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionItem {
    /// 穩定鍵值（比較升級前後新增了哪些權限時使用），例如 `telemetry:cpu.utility`
    pub key: String,
    /// 類別
    pub category: PermissionCategory,
    /// 白話標題（主要文字）
    pub title: String,
    /// 白話補充說明（次要文字，可為空）
    pub detail: String,
    /// 原始識別字（只當作次要資訊顯示，例如 `cpu.utility`、網域名稱）
    pub raw_id: String,
    /// 升級時：已安裝版本沒有這項權限
    pub newly_added: bool,
    /// 較高風險（例如可開啟任何網站）：面板與終端文字特別標示
    pub high_risk: bool,
}

/// 較高風險權限在面板與終端文字前的標示。
pub const HIGH_RISK_MARK: &str = "較高風險";

/// `network_http` 權限的補充說明：這一版的宿主沒有對外連線，宣告了也不會生效。
pub const NETWORK_NOT_AVAILABLE_NOTE: &str = "此版本尚未開放連網，這項權限目前不會生效";

/// 同意畫面所需的全部資料（面板與終端機文字共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentSummary {
    /// 小工具 ID
    pub widget_id: String,
    /// 顯示名稱
    pub name: String,
    /// 即將安裝的版本
    pub version: Version,
    /// 作者（未填寫時為 `None`）
    pub author: Option<String>,
    /// 升級時，目前已安裝的版本
    pub replaces_version: Option<Version>,
    /// 第三方套件宣告了官方保留 ID
    pub claims_official_id: bool,
    /// 權限清單（未要求任何權限時為空）
    pub items: Vec<PermissionItem>,
    /// 升級時：新版本不再要求的權限（白話標題）
    pub removed_titles: Vec<String>,
}

impl ConsentSummary {
    /// 「取代 vA → vB」字樣（非升級時為 `None`）。
    #[must_use]
    pub fn replace_line(&self) -> Option<String> {
        self.replaces_version
            .as_ref()
            .map(|old| format!("取代 v{old} → v{}", self.version))
    }

    /// 安裝之後會換成較新的版本（重裝同一版或換回舊版不算）。
    #[must_use]
    pub fn is_update(&self) -> bool {
        self.replaces_version
            .as_ref()
            .is_some_and(|old| *old < self.version)
    }

    /// 同意面板的標題。
    #[must_use]
    pub fn question(&self) -> String {
        format!("要{}「{}」嗎？", self.confirm_label(), self.name)
    }

    /// 同意面板上確認按鈕的文字。
    #[must_use]
    pub fn confirm_label(&self) -> &'static str {
        if self.is_update() { "更新" } else { "安裝" }
    }

    /// 升級時新增的權限數量。
    #[must_use]
    pub fn added_count(&self) -> usize {
        self.items.iter().filter(|i| i.newly_added).count()
    }

    /// 作者顯示文字（含未驗證提醒）。
    #[must_use]
    pub fn author_line(&self) -> String {
        match &self.author {
            Some(author) => format!("{author}（{AUTHOR_UNVERIFIED_NOTE}）"),
            None => "未署名開發者".to_string(),
        }
    }
}

/// 遙測頻道的白話說明 `(標題, 說明)`；未知頻道回傳 `None`。
#[must_use]
pub fn telemetry_channel_description_zh(channel: &str) -> Option<(&'static str, &'static str)> {
    Some(match channel {
        "cpu.utility" => ("處理器使用率", "整體 CPU 使用百分比"),
        "cpu.cores" => ("各核心使用率", "每個處理器核心各自的使用百分比"),
        "memory.summary" => ("記憶體用量", "已使用與總記憶體容量"),
        "memory.detail" => ("記憶體詳細資訊", "已認可、快取、分頁檔等記憶體細項"),
        "network.throughput" => ("網路傳輸速度", "目前的上傳與下載速度，不含連線內容"),
        "network.interfaces" => ("網路介面卡", "網卡名稱、連線狀態與本機 IP 位址"),
        "network.wifi" => ("Wi‑Fi 狀態", "目前連線的 Wi‑Fi 名稱與訊號強度"),
        "network.latency" => ("網路延遲", "對外連線的延遲時間"),
        "power.battery" => ("電池狀態", "電量百分比與是否正在充電"),
        "power.wireless_devices" => ("無線裝置電量", "藍牙耳機、滑鼠、鍵盤等裝置的名稱與電量"),
        "gpu.engine" => ("顯示卡使用率", "顯示卡各引擎的使用百分比"),
        "gpu.detail" => ("顯示卡詳細資訊", "顯示卡型號與顯示記憶體用量"),
        "disk.io" => ("磁碟讀寫速度", "目前的磁碟讀取與寫入速度"),
        "disk.space" => ("磁碟空間", "各磁碟機的名稱、容量與剩餘空間"),
        "audio.volume" => ("系統音量", "目前的音量大小與是否靜音"),
        "media.now_playing" => ("正在播放的媒體", "歌曲名稱、演出者、專輯封面與播放進度"),
        "system.uptime" => ("開機時間", "這台電腦已連續開機多久"),
        "process.top" => ("執行中的程式", "佔用最多資源的程式名稱與用量"),
        "sensors.thermal" => ("溫度感測器", "處理器等元件的溫度讀數"),
        _ => return None,
    })
}

/// 把 Manifest 宣告的權限整理成白話清單（未要求的權限不列出）。
#[must_use]
pub fn permission_items(manifest: &WidgetManifest) -> Vec<PermissionItem> {
    permission_items_of(&manifest.permissions)
}

/// 同 [`permission_items`]，只需要權限區段（社群清單在下載套件前就要顯示權限）。
#[must_use]
pub fn permission_items_of(perms: &ManifestPermissionsSection) -> Vec<PermissionItem> {
    let mut items = Vec::new();
    let mut push = |key: String, category, title: String, detail: &str, raw_id: &str| {
        items.push(PermissionItem {
            key,
            category,
            title,
            detail: detail.to_string(),
            raw_id: raw_id.to_string(),
            newly_added: false,
            high_risk: false,
        });
    };
    for channel in &perms.telemetry {
        let (title, detail) =
            telemetry_channel_description_zh(channel).unwrap_or(("未知的系統資訊", ""));
        push(
            format!("telemetry:{channel}"),
            PermissionCategory::SystemInfo,
            format!("讀取{title}"),
            detail,
            channel,
        );
    }
    for domain in &perms.network_http {
        push(
            format!("network:{domain}"),
            PermissionCategory::Network,
            format!("連線到 {domain}"),
            NETWORK_NOT_AVAILABLE_NOTE,
            domain,
        );
    }
    if perms.filesystem == FilesystemPermission::IsolatedData {
        push(
            "filesystem:isolated_data".to_string(),
            PermissionCategory::Storage,
            "在本機保存自己的資料".to_string(),
            "只能存取此小工具專屬的資料夾（有容量上限），看不到你的其他檔案",
            "isolated_data",
        );
    }
    if perms.clipboard_write {
        push(
            "clipboard_write".to_string(),
            PermissionCategory::Clipboard,
            "把文字複製到剪貼簿".to_string(),
            "只在你點擊小工具時；無法讀取剪貼簿",
            "clipboard_write",
        );
    }
    let open_any_site = perms.open_uri && perms.open_uri_domains.is_empty();
    if open_any_site {
        push(
            "open_uri:any".to_string(),
            PermissionCategory::ExternalLink,
            "可開啟任何網站".to_string(),
            "沒有限制可前往的網站：點擊小工具時可能帶著畫面上的資料開啟任何 https:// 網址",
            "open_uri",
        );
    } else if perms.open_uri {
        for domain in &perms.open_uri_domains {
            push(
                format!("open_uri:{}", domain.trim().to_ascii_lowercase()),
                PermissionCategory::ExternalLink,
                format!("在瀏覽器開啟 {} 的網頁", domain.trim()),
                "只接受 https:// 連結，且只在你點擊小工具時",
                domain,
            );
        }
    }
    for name in &perms.host_actions {
        let title =
            host_action_permission_by_name(name).map_or("（未知動作）", |p| p.description_zh);
        push(
            format!("host_action:{name}"),
            PermissionCategory::HostAction,
            title.to_string(),
            "由 DeskKit 代為執行；同步資料以外的動作只在你點擊小工具時執行",
            name,
        );
    }
    if perms.notifications {
        push(
            "notifications".to_string(),
            PermissionCategory::Notification,
            crate::ui_copy::PERM_NOTIFICATIONS_TITLE.to_string(),
            crate::ui_copy::PERM_NOTIFICATIONS_DETAIL,
            "notifications",
        );
    }
    if open_any_site {
        for item in items.iter_mut().filter(|i| i.key == "open_uri:any") {
            item.high_risk = true;
        }
    }
    items
}

/// 新版本的權限清單（標出已安裝版本沒有的項目，排在最前面）與不再需要的項目標題。
pub(crate) fn compare_permissions(
    candidate: &ManifestPermissionsSection,
    installed: Option<&ManifestPermissionsSection>,
) -> (Vec<PermissionItem>, Vec<String>) {
    let mut items = permission_items_of(candidate);
    let Some(old) = installed else {
        return (items, Vec::new());
    };
    let old_items = permission_items_of(old);
    for item in &mut items {
        item.newly_added = !old_items.iter().any(|o| o.key == item.key);
    }
    // 清單很長時要捲動才看得完：新增的不能藏在下面
    items.sort_by_key(|item| !item.newly_added);
    let removed = old_items
        .into_iter()
        .filter(|o| !items.iter().any(|i| i.key == o.key))
        .map(|o| o.title)
        .collect();
    (items, removed)
}

/// 建立同意畫面資料；`installed` 為目前已安裝的版本（升級時提供，用來標出新增的權限）。
#[must_use]
pub fn build_consent_summary(
    candidate: &WidgetManifest,
    installed: Option<&WidgetManifest>,
) -> ConsentSummary {
    let (items, removed_titles) = compare_permissions(
        &candidate.permissions,
        installed.map(|manifest| &manifest.permissions),
    );
    let author = candidate.widget.author.trim();
    ConsentSummary {
        widget_id: candidate.widget.id.clone(),
        name: candidate.widget.name.clone(),
        version: candidate.widget.version.clone(),
        author: (!author.is_empty()).then(|| author.to_string()),
        replaces_version: installed.map(|m| m.widget.version.clone()),
        claims_official_id: candidate.widget.id.starts_with(OFFICIAL_ID_PREFIX),
        items,
        removed_titles,
    }
}

/// 以終端機／純文字呈現同意畫面（`wgt install` 使用；與管理中心面板讀同一份資料）。
#[must_use]
pub fn format_consent_summary_text(summary: &ConsentSummary) -> String {
    let mut out = String::with_capacity(768);
    let _ = writeln!(
        out,
        "即將安裝／升級小工具套件：{} (v{})",
        summary.name, summary.version
    );
    if let Some(line) = summary.replace_line() {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out, "套件 ID：{}", summary.widget_id);
    let _ = writeln!(out, "開發者：{}", summary.author_line());
    if summary.claims_official_id {
        let _ = writeln!(out, "⚠ {OFFICIAL_ID_WARNING}");
    }
    if summary.items.is_empty() {
        let _ = writeln!(
            out,
            "\n此套件不要求任何權限：只能顯示畫面，無法連網、讀取系統資訊或執行系統動作。"
        );
    } else {
        let _ = writeln!(out, "\n此套件要求以下權限：");
        for item in &summary.items {
            let mark = if item.newly_added { "［新增］" } else { "" };
            let risk = if item.high_risk {
                format!("［{HIGH_RISK_MARK}］")
            } else {
                String::new()
            };
            let _ = write!(out, "• {mark}{risk}{}", item.title);
            if !item.detail.is_empty() {
                let _ = write!(out, "：{}", item.detail);
            }
            let _ = writeln!(out, "（{}）", item.raw_id);
        }
    }
    if summary.replaces_version.is_some() {
        if summary.added_count() == 0 {
            let _ = writeln!(out, "與已安裝版本相比沒有新增權限。");
        }
        for title in &summary.removed_titles {
            let _ = writeln!(out, "• ［不再需要］{title}");
        }
    }
    let _ = write!(out, "\n確認信任此來源並授予上述權限？");
    out
}

/// 產生小工具安裝權限確認摘要文字（全新安裝；與 [`format_consent_summary_text`] 相同格式）。
#[must_use]
pub fn format_permission_consent_text(manifest: &WidgetManifest) -> String {
    format_consent_summary_text(&build_consent_summary(manifest, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KNOWN_TELEMETRY_CHANNELS;
    use crate::host_actions::KNOWN_HOST_ACTION_PERMISSIONS;

    fn parse_with_version(permissions: &str, id: &str, version: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            r#"
[widget]
id = "{id}"
name = "天氣預報"
version = "{version}"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
author = "Example Studio"

[permissions]
{permissions}

[refresh]
mode = "interval"
preferred_interval_ms = 60000
"#
        ))
        .expect("valid manifest")
    }

    fn parse(permissions: &str, id: &str) -> WidgetManifest {
        parse_with_version(permissions, id, "1.0.0")
    }

    #[test]
    fn every_known_channel_and_host_action_has_plain_language() {
        for channel in KNOWN_TELEMETRY_CHANNELS {
            let described = telemetry_channel_description_zh(channel);
            assert!(described.is_some(), "missing description for {channel}");
            let (title, detail) = described.unwrap_or_default();
            assert!(!title.is_empty() && !detail.is_empty(), "{channel}");
            assert!(!title.contains('.'), "{channel} title leaks raw id");
        }
        for perm in KNOWN_HOST_ACTION_PERMISSIONS {
            assert!(!perm.description_zh.is_empty(), "{}", perm.name);
        }
        assert!(telemetry_channel_description_zh("made.up").is_none());
    }

    #[test]
    fn notifications_permission_is_listed_and_flagged_when_an_update_adds_it() {
        let old = parse("", "com.example.timer");
        let new = parse_with_version("notifications = true", "com.example.timer", "1.1.0");
        let summary = build_consent_summary(&new, Some(&old));
        assert_eq!(summary.items.len(), 1);
        let item = &summary.items[0];
        assert_eq!(item.category, PermissionCategory::Notification);
        assert_eq!(item.title, crate::ui_copy::PERM_NOTIFICATIONS_TITLE);
        assert!(item.newly_added);
        assert!(!item.high_risk);
        assert!(
            format_consent_summary_text(&summary)
                .contains("傳送通知：在計時結束或日期到來時提醒你")
        );
        assert_eq!(permission_items(&old).len(), 0);
    }

    #[test]
    fn lists_every_host_action_in_plain_language() {
        let manifest = parse(
            r#"telemetry = ["network.throughput"]
network_http = ["api.open-meteo.com"]
filesystem = "isolated_data"
clipboard_write = true
host_actions = ["power.lock", "audio.control"]"#,
            "com.example.weather",
        );
        let summary = format_permission_consent_text(&manifest);
        assert!(summary.contains("com.example.weather"));
        assert!(summary.contains("Example Studio（作者為自行填寫、未經驗證）"));
        assert!(summary.contains("讀取網路傳輸速度"));
        assert!(summary.contains("（network.throughput）"));
        assert!(summary.contains("連線到 api.open-meteo.com"));
        assert!(summary.contains("專屬的資料夾"));
        assert!(summary.contains("把文字複製到剪貼簿：只在你點擊小工具時"));
        assert!(!summary.contains("外部連結"));
        assert!(summary.contains("只在你點擊小工具時執行"));
        // network_http：這一版沒有連網，面板與終端文字都要說清楚
        assert!(summary.contains(NETWORK_NOT_AVAILABLE_NOTE));
        // open_uri 沒有列網域：可開啟任何網站，標示為較高風險
        let links = parse("open_uri = true", "com.example.links");
        let any = build_consent_summary(&links, None);
        assert_eq!(any.items.len(), 1);
        assert!(any.items[0].high_risk);
        assert!(format_consent_summary_text(&any).contains("［較高風險］可開啟任何網站"));
        // 列了網域：逐一列出，不標示較高風險
        let listed = parse(
            "open_uri = true\nopen_uri_domains = [\"example.com\", \"*.docs.example.org\"]",
            "com.example.links",
        );
        let listed = build_consent_summary(&listed, None);
        let titles: Vec<&str> = listed.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "在瀏覽器開啟 example.com 的網頁",
                "在瀏覽器開啟 *.docs.example.org 的網頁"
            ]
        );
        assert!(listed.items.iter().all(|i| !i.high_risk));
        assert!(
            format_consent_summary_text(&listed)
                .contains("只接受 https:// 連結，且只在你點擊小工具時")
        );
        assert!(summary.contains("立即鎖定這台電腦"));
        assert!(summary.contains("切換預設音訊輸出裝置"));
        assert!(!summary.contains("官方小工具的 ID"));
        assert!(!summary.contains("取代 v"));
    }

    #[test]
    fn package_without_permissions_says_so() {
        let manifest = parse("telemetry = []", "com.example.plain");
        let summary = build_consent_summary(&manifest, None);
        assert_eq!(summary.items, Vec::new());
        assert!(format_consent_summary_text(&summary).contains("不要求任何權限"));
    }

    #[test]
    fn warns_when_third_party_package_claims_official_id() {
        let manifest = parse("telemetry = []", "com.deskkit.calendar");
        let summary = format_permission_consent_text(&manifest);
        assert!(summary.contains("官方小工具的 ID"));
    }

    #[test]
    fn upgrade_marks_new_and_removed_permissions() {
        let old = parse_with_version(
            r#"telemetry = ["cpu.utility", "disk.space"]
clipboard_write = true"#,
            "com.example.w",
            "1.0.0",
        );
        let new = parse_with_version(
            r#"telemetry = ["cpu.utility"]
clipboard_write = true
network_http = ["example.com"]"#,
            "com.example.w",
            "1.2.0",
        );
        let summary = build_consent_summary(&new, Some(&old));
        assert_eq!(
            summary.replace_line().as_deref(),
            Some("取代 v1.0.0 → v1.2.0")
        );
        let added: Vec<&str> = summary
            .items
            .iter()
            .filter(|i| i.newly_added)
            .map(|i| i.key.as_str())
            .collect();
        assert_eq!(added, ["network:example.com"]);
        assert!(summary.items[0].newly_added, "新增的排在最前面");
        assert_eq!(summary.question(), "要更新「天氣預報」嗎？");
        assert_eq!(summary.confirm_label(), "更新");
        assert_eq!(summary.removed_titles, ["讀取磁碟空間"]);
        let text = format_consent_summary_text(&summary);
        assert!(text.contains("取代 v1.0.0 → v1.2.0"));
        assert!(text.contains("［新增］連線到 example.com"));
        assert!(text.contains("［不再需要］讀取磁碟空間"));

        let same = build_consent_summary(&old, Some(&old));
        assert_eq!(same.added_count(), 0);
        // 重裝同一版與換回舊版都不是更新
        assert_eq!(same.confirm_label(), "安裝");
        assert!(!build_consent_summary(&old, Some(&new)).is_update());
        assert!(!build_consent_summary(&new, None).is_update());
        assert!(format_consent_summary_text(&same).contains("沒有新增權限"));
    }
}
