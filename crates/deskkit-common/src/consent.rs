//! 安裝同意視窗的權限白話說明。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use crate::host_actions::host_action_permission_by_name;
use crate::{FilesystemPermission, WidgetManifest};

/// 官方小工具使用的 ID 命名空間；使用者自行安裝的套件使用此前綴時，同意視窗會特別提醒。
pub const OFFICIAL_ID_PREFIX: &str = "com.deskkit.";

/// 產生小工具安裝權限確認摘要文字（純函式，供管理中心安裝對話框與 `wgt install` 共用）。
#[must_use]
pub fn format_permission_consent_text(manifest: &WidgetManifest) -> String {
    let mut out = String::with_capacity(768);
    let author = if manifest.widget.author.trim().is_empty() {
        "未署名開發者"
    } else {
        manifest.widget.author.trim()
    };
    let _ = writeln!(
        out,
        "即將安裝／升級小工具套件：{} (v{})",
        manifest.widget.name, manifest.widget.version
    );
    let _ = writeln!(out, "套件 ID：{}", manifest.widget.id);
    let _ = writeln!(out, "開發者：{author}（自行填寫，未經驗證）");
    if manifest.widget.id.starts_with(OFFICIAL_ID_PREFIX) {
        let _ = writeln!(
            out,
            "⚠ 此套件使用 DeskKit 官方小工具的 ID，但並非隨主程式發行；安裝後會取代同 ID 的官方小工具。只有在確定來源時才安裝。"
        );
    }
    let _ = writeln!(out, "\n此套件要求以下權限：");

    if manifest.permissions.telemetry.is_empty() {
        let _ = writeln!(out, "• 系統遙測：無");
    } else {
        let _ = writeln!(
            out,
            "• 系統遙測：{}",
            manifest.permissions.telemetry.join(", ")
        );
    }

    if manifest.permissions.network_http.is_empty() {
        let _ = writeln!(out, "• 網路連線：完全離線（無白名單網域）");
    } else {
        let _ = writeln!(
            out,
            "• 網路白名單：{}",
            manifest.permissions.network_http.join(", ")
        );
    }

    let fs_label = match manifest.permissions.filesystem {
        FilesystemPermission::None => "禁止本機檔案存取",
        FilesystemPermission::IsolatedData => "僅限該小工具專屬隔離資料目錄（含容量配額）",
    };
    let _ = writeln!(out, "• 檔案系統：{fs_label}");
    let _ = writeln!(
        out,
        "• 剪貼簿寫入：{}",
        if manifest.permissions.clipboard_write {
            "允許（只在你點擊小工具時）"
        } else {
            "禁止"
        }
    );
    let _ = writeln!(
        out,
        "• 開啟外部連結：{}",
        if manifest.permissions.open_uri {
            "允許（只接受 https:// 連結，且只在你點擊小工具時）"
        } else {
            "禁止"
        }
    );

    if manifest.permissions.host_actions.is_empty() {
        let _ = writeln!(out, "• 請 DeskKit 代為執行的系統動作：無");
    } else {
        let _ = writeln!(
            out,
            "• 請 DeskKit 代為執行的系統動作（同步資料以外的動作只在你點擊小工具時執行）："
        );
        for name in &manifest.permissions.host_actions {
            let description = host_action_permission_by_name(name)
                .map_or("（未知動作）", |p| p.description_zh);
            let _ = writeln!(out, "    – {description}［{name}］");
        }
    }
    let _ = write!(out, "\n確認信任此來源並授予上述權限？");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(permissions: &str, id: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            r#"
[widget]
id = "{id}"
name = "天氣預報"
version = "1.0.0"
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
        assert!(summary.contains("Example Studio"));
        assert!(summary.contains("network.throughput"));
        assert!(summary.contains("api.open-meteo.com"));
        assert!(summary.contains("隔離資料目錄"));
        assert!(summary.contains("剪貼簿寫入：允許（只在你點擊小工具時）"));
        assert!(summary.contains("開啟外部連結：禁止"));
        assert!(summary.contains("只在你點擊小工具時執行"));
        let links = parse("open_uri = true", "com.example.links");
        assert!(
            format_permission_consent_text(&links)
                .contains("只接受 https:// 連結，且只在你點擊小工具時")
        );
        assert!(summary.contains("立即鎖定這台電腦"));
        assert!(summary.contains("切換預設音訊輸出裝置"));
        assert!(!summary.contains("官方小工具的 ID"));
    }

    #[test]
    fn warns_when_third_party_package_claims_official_id() {
        let manifest = parse("telemetry = []", "com.deskkit.calendar");
        let summary = format_permission_consent_text(&manifest);
        assert!(summary.contains("官方小工具的 ID"));
        assert!(summary.contains("系統動作：無"));
    }
}
