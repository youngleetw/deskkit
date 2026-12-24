//! 手機電量：Microsoft「手機連結」留在這台電腦上的一個檔案。
//!
//! 有自己的設定，預設關閉；關閉時連檔案是否存在都不看。只取手機名稱、電量與充電，
//! 其餘內容（可能有訊息與照片）在解析後立刻丟棄，不記錄、不儲存，也不寫進錯誤訊息。
//! 不碰手機、不連網、不啟動「手機連結」，也不列出它的資料夾。

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::Read as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deskkit_battery::{Reading, Sighting, Source};
use deskkit_common::{BatteryEvidence, WirelessDeviceKind};
use serde_json::Value;

/// 顯示的來源；複製裝置報告時依此略過手機名稱。
pub const LABEL: &str = "手機連結";

const FILE: &str =
    r"Packages\Microsoft.YourPhone_8wekyb3d8bbwe\LocalState\StartMenu\StartMenuCompanion.json";
/// 這麼大的檔案不讀。
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// 檔案這麼久沒有更新就是舊值。
const FRESH: Duration = Duration::from_secs(3 * 60 * 60);
/// 允許別人同時讀、寫、刪除。
const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

/// 目前這支手機的電量；沒有連線、內容不認得或檔案正在改寫時為 `None`。
pub fn phone() -> Option<Sighting> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|dir| !dir.is_empty())?;
    read_file(&PathBuf::from(base).join(FILE), SystemTime::now())
}

fn read_file(path: &Path, now: SystemTime) -> Option<Sighting> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_ALL)
        .open(path)
        .ok()?;
    let about = file.metadata().ok()?;
    if about.len() == 0 || about.len() >= MAX_BYTES {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_BYTES).read_to_string(&mut text).ok()?;
    let card: Value = serde_json::from_str(&text).ok()?;
    drop(text);
    let (name, reading) = parse(&card)?;
    // 寫入時間在未來時當作剛寫入
    let age = now
        .duration_since(about.modified().ok()?)
        .unwrap_or_default();
    Some(Sighting {
        name,
        evidence: BatteryEvidence::Observed,
        age_ms: (age > FRESH).then(|| u64::try_from(age.as_millis()).unwrap_or(u64::MAX)),
        ..super::sighting(Source::Vendor, LABEL, WirelessDeviceKind::Other, reading)
    })
}

fn parse(card: &Value) -> Option<(String, Reading)> {
    let name = connected_name(card.get("speak")?.as_str()?)?;
    let mut found = None;
    collect(card, &mut found, 0)?;
    let (percent, charging) = found?;
    Some((name, Reading::percent(percent).charging(charging)))
}

/// 只認得英文與日文的「已連線」；其他語言（包含中文）沒有實際的字串可以比對。
fn connected_name(speak: &str) -> Option<String> {
    [" - Connected to your PC", " - PC に接続しました"]
        .iter()
        .find_map(|end| speak.strip_suffix(end))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

type Level = (u8, Option<bool>);

/// 沿著卡片的版面找電量；遇到互相矛盾的內容時回傳 `None`，整份不採用。
fn collect(node: &Value, found: &mut Option<Level>, depth: u8) -> Option<()> {
    if depth > 32 {
        return None;
    }
    if let Some(level) = node.get("tooltip").and_then(Value::as_str).and_then(level) {
        let label = node.get("text").and_then(Value::as_str);
        let agrees = label.is_none_or(|text| text == format!("{}%", level.0));
        if !agrees || found.is_some_and(|other| other != level) {
            return None;
        }
        *found = Some(level);
    }
    for key in ["body", "items", "columns"] {
        for child in node
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            collect(child, found, depth + 1)?;
        }
    }
    Some(())
}

/// 整個字串都要相符；不以「有百分號的數字」猜測。
fn level(text: &str) -> Option<Level> {
    let (digits, charging) = if let Some(rest) = text.strip_prefix("Battery ") {
        match rest.strip_suffix("% remaining, charging") {
            Some(digits) => (digits, Some(true)),
            None => (rest.strip_suffix("% remaining")?, Some(false)),
        }
    } else {
        // 日文的充電字樣沒有紀錄
        let rest = text.strip_prefix("バッテリー 残量 ")?;
        (rest.strip_suffix('%')?, None)
    };
    let plain = (1..=3).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    let percent = digits.parse::<u8>().ok().filter(|p| plain && *p <= 100)?;
    Some((percent, charging))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(speak: &str, tooltips: &[&str]) -> String {
        let items: Vec<Value> = tooltips
            .iter()
            .map(|t| serde_json::json!({"type": "Image", "tooltip": t}))
            .collect();
        serde_json::json!({
            "type": "AdaptiveCard",
            "speak": speak,
            "actions": [{"tooltip": "Battery 1% remaining"}],
            "body": [{"type": "ColumnSet", "columns": [{"type": "Column", "items": items}]}],
        })
        .to_string()
    }

    fn parsed(text: &str) -> Option<(String, Option<u8>, Option<bool>)> {
        let (name, reading) = parse(&serde_json::from_str(text).ok()?)?;
        Some((name, reading.percent, reading.charging))
    }

    const EN: &str = "Test Phone - Connected to your PC";

    /// 規格範例 1–4（自行編寫，不是擷取的內容）。
    #[test]
    fn reads_only_the_two_known_languages() {
        let phone = |name: &str, p, c| Some((name.to_string(), Some(p), c));
        let plain = r#"{"type":"AdaptiveCard","speak":"Test Phone - Connected to your PC","body":[{"type":"Image","tooltip":"Battery 63% remaining"}]}"#;
        assert_eq!(parsed(plain), phone("Test Phone", 63, Some(false)));
        let charging = card(EN, &["Battery 91% remaining, charging"]);
        assert_eq!(parsed(&charging), phone("Test Phone", 91, Some(true)));
        let japanese = card("予備機 - PC に接続しました", &["バッテリー 残量 27%"]);
        assert_eq!(parsed(&japanese), phone("予備機", 27, None));
        let two = card(EN, &["Battery 63% remaining", "Battery 64% remaining"]);
        assert_eq!(parsed(&two), None);
        let same = card(EN, &["Battery 63% remaining", "Battery 63% remaining"]);
        assert!(parsed(&same).is_some());
    }

    #[test]
    fn anything_else_shows_nothing() {
        for speak in [
            "測試手機 - 已連線到您的電腦",
            "Test Phone - Not connected",
            " - Connected to your PC",
            "Test Phone",
        ] {
            assert_eq!(parsed(&card(speak, &["Battery 63% remaining"])), None);
        }
        for tooltip in [
            "電池電量剩餘 63%",
            "Battery 101% remaining",
            "Battery +63% remaining",
            "Battery 0063% remaining",
            "Battery % remaining",
            "Mom: Battery 63% remaining",
            "Battery 63% remaining!",
            "63%",
        ] {
            assert_eq!(parsed(&card(EN, &[tooltip])), None, "{tooltip}");
        }
        let odd = r#"{"speak":"T - Connected to your PC","body":[{"tooltip":"Battery 63% remaining","text":"64%"}]}"#;
        assert_eq!(parsed(odd), None);
        // 完整的 JSON 才解析：檔案可能正在改寫
        assert_eq!(parsed(&card(EN, &["Battery 63% remaining"])[..60]), None);
    }

    /// 測試用的檔案，與真正的「手機連結」無關。
    #[test]
    fn file_size_and_age() {
        let dir = std::env::temp_dir().join(format!("deskkit-phone-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("資料夾");
        let path = dir.join("invented.json");
        let now = SystemTime::now();
        let later = |hours: u64| now + Duration::from_secs(hours * 3_600);
        assert!(read_file(&path, now).is_none(), "沒有檔案");
        std::fs::write(&path, "").expect("寫入");
        assert!(read_file(&path, now).is_none());
        std::fs::write(&path, card(EN, &["Battery 63% remaining"])).expect("寫入");
        let fresh = read_file(&path, later(2)).expect("手機");
        assert_eq!((fresh.name.as_str(), fresh.age_ms), ("Test Phone", None));
        assert_eq!(fresh.label, LABEL);
        assert!(read_file(&path, later(4)).expect("手機").age_ms.is_some());
        let past = now - Duration::from_secs(9_000);
        assert_eq!(read_file(&path, past).expect("手機").age_ms, None);
        // 太大的檔案不讀
        let mut big = card(EN, &["Battery 63% remaining"]);
        big.push_str(&" ".repeat(4 * 1024 * 1024));
        std::fs::write(&path, big).expect("寫入");
        assert!(read_file(&path, now).is_none());
        std::fs::remove_dir_all(&dir).expect("清除");
    }
}
