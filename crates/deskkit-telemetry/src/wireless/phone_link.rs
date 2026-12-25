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

use deskkit_battery::{Reading, Sighting, Source, merge};
use deskkit_common::{BatteryEvidence, WirelessDeviceKind};
use serde_json::Value;

/// 顯示的來源；複製裝置報告時依此略過手機名稱。
pub const LABEL: &str = "手機連結";

const FILE: &str =
    r"Packages\Microsoft.YourPhone_8wekyb3d8bbwe\LocalState\StartMenu\StartMenuCompanion.json";
/// 這麼大的檔案不讀。這張卡片主要是文字，但可能內嵌縮圖，所以留得寬；
/// 上限只是避免異常的檔案占用太多記憶體，內容讀完就釋放。
const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 檔案這麼久沒有更新就是舊值。閒置的手機一兩個小時可能只掉 1%，太短會把仍然正確的
/// 電量標成舊的；使用中的手機兩小時就會差很多，再長則會誤導。
const FRESH: Duration = Duration::from_secs(2 * 60 * 60);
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

/// 「名稱 - 已連線到您的電腦」：後段是已知的連線字樣才採用，去掉後段就是名稱。
fn connected_name(speak: &str) -> Option<String> {
    let (name, state) = speak.rsplit_once(" - ")?;
    let connected = matches!(state, "Connected to your PC" | "PC に接続しました")
        || words(state, CONNECTED).is_some_and(|found| {
            found.iter().any(|w| w.contains(['連', '连']))
                && found
                    .iter()
                    .any(|w| w.ends_with(['腦', '脑']) || *w == "PC")
        });
    let name = merge::short_name(name);
    (connected && !name.is_empty()).then_some(name)
}

/// 中文的連線字樣可以用到的詞。沒有「未」「無法」「中斷」，所以沒有連線的說法一定不符。
const CONNECTED: &[&str] = &[
    "已連線",
    "已連接",
    "已連結",
    "已连接",
    "已链接",
    "已連",
    "已连",
    "個人電腦",
    "个人电脑",
    "電腦",
    "电脑",
    "PC",
    "您的",
    "你的",
    "這台",
    "这台",
    "此",
    "至",
    "到",
    "與",
    "与",
];

/// 中文的電量字樣可以用到的詞；較長的在前。
const BATTERY: &[&str] = &[
    "尚未充電",
    "尚未充电",
    "沒有充電",
    "没有充电",
    "未在充電",
    "未在充电",
    "未充電",
    "未充电",
    "正在充電",
    "正在充电",
    "充電中",
    "充电中",
    "充電",
    "充电",
    "省電模式",
    "省电模式",
    "節電模式",
    "节电模式",
    "省電",
    "省电",
    "節電",
    "节电",
    "電池",
    "电池",
    "電量",
    "电量",
    "剩餘",
    "剩余",
    "還剩",
    "还剩",
    "剩下",
    "尚餘",
    "尚余",
    "還有",
    "还有",
    "目前",
    "手機",
    "手机",
    "為",
    "为",
    "的",
];

/// 把整段文字拆成 `known` 裡的詞；有任何一個字不屬於這些詞就回傳 `None`。
/// 不必知道「手機連結」確切的句子，也不會把訊息內文當成電量。
fn words<'a>(text: &str, known: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut rest = text;
    let mut found = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | '，' | '、' | ':' | '：' | '。' | '(' | ')' | '（' | '）'
                )
        });
        if rest.is_empty() {
            return Some(found);
        }
        let word = known.iter().find(|word| rest.starts_with(**word))?;
        rest = &rest[word.len()..];
        found.push(*word);
    }
}

type Level = (u8, Option<bool>);

/// 沿著卡片的版面找電量；遇到互相矛盾的內容時回傳 `None`，整份不採用。
fn collect(node: &Value, found: &mut Option<Level>, depth: u8) -> Option<()> {
    if depth > 32 {
        return None;
    }
    if let Some(level) = node.get("tooltip").and_then(Value::as_str).and_then(level) {
        let label = node.get("text").and_then(Value::as_str);
        let agrees = label.is_none_or(|text| percentage(text) == Some((level.0, "#".to_string())));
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

/// 整個字串都要是電量的說法；不以「有百分號的數字」猜測。
fn level(text: &str) -> Option<Level> {
    let (percent, around) = percentage(text)?;
    let charging = match around.as_str() {
        "Battery # remaining" => Some(false),
        "Battery # remaining, charging" => Some(true),
        // 日文的充電字樣沒有紀錄；省電中沒有說明是否充電
        "Battery # remaining, power saving" | "バッテリー 残量 #" => None,
        other => return chinese_level(percent, &other.replacen('#', " ", 1)),
    };
    Some((percent, charging))
}

/// 中文電量字樣的電量與充電狀態；沒有提到充電時為未知。不是電量的說法時為 `None`。
fn chinese_level(percent: u8, text: &str) -> Option<Level> {
    let found = words(text, BATTERY)?;
    if !found
        .iter()
        .any(|w| matches!(*w, "電池" | "电池" | "電量" | "电量"))
    {
        return None;
    }
    let state = found.iter().find(|w| w.contains(['充']));
    let charging = state.map(|w| !w.contains(['未', '沒', '没']));
    Some((percent, charging))
}

/// 取出唯一的百分比，並把它換成 `#`。格式跟著 Windows 的地區設定：`63%`、`63 %`、`%63`。
fn percentage(text: &str) -> Option<(u8, String)> {
    const SIGNS: [char; 2] = ['%', '％'];
    let gap = |c: char| matches!(c, ' ' | '\u{a0}' | '\u{202f}');
    if text.matches(SIGNS).count() != 1 || text.contains('#') {
        return None;
    }
    let (before, after) = text.split_once(SIGNS)?;
    let number = before.trim_end_matches(gap);
    let start = number.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, digits, tail) = if start < number.len() {
        (&number[..start], &number[start..], after)
    } else {
        let number = after.trim_start_matches(gap);
        let end = number.len()
            - number
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .len();
        (before, &number[..end], &number[end..])
    };
    // 小數、範圍或另一個數字都不採用
    let digit = |c: char| c.is_ascii_digit();
    if !(1..=3).contains(&digits.len()) || head.contains(digit) || tail.contains(digit) {
        return None;
    }
    let percent = digits.parse::<u8>().ok().filter(|p| *p <= 100)?;
    Some((percent, format!("{head}#{tail}")))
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
    fn a_very_long_phone_name_is_cut() {
        let speak = format!("{} - Connected to your PC", "n".repeat(100_000));
        let name = connected_name(&speak).expect("名稱");
        assert_eq!(name.chars().count(), merge::MAX_NAME_CHARS);
        assert_eq!(connected_name("\0\u{1} - Connected to your PC"), None);
    }

    #[test]
    fn reads_english_and_japanese() {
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

    /// 中文的確切句子還沒有在真正的「手機連結」上看過：各種合理的說法都要讀得到。
    #[test]
    fn reads_chinese_wording() {
        let phone = |p, c| Some(("測試手機".to_string(), Some(p), c));
        for speak in [
            "測試手機 - 已連線到您的電腦",
            "測試手機 - 已連線至您的電腦",
            "測試手機 - 已連接到你的 PC",
            "测试手机 - 已连接到你的电脑",
        ] {
            let read = parsed(&card(speak, &["電池剩餘 63%"])).map(|r| (r.1, r.2));
            assert_eq!(read, Some((Some(63), None)), "{speak}");
        }
        let zh = "測試手機 - 已連線到您的電腦";
        for (tooltip, percent, charging) in [
            ("電池電量剩餘 63%", 63, None),
            ("剩餘 63% 電量", 63, None),
            ("電池電量：８%", 0, None),
            ("電池剩餘 91%，充電中", 91, Some(true)),
            ("電池剩餘 91%，正在充電", 91, Some(true)),
            ("电池剩余 91%，正在充电", 91, Some(true)),
            ("電池剩餘 20%，未充電", 20, Some(false)),
            ("電池剩餘 20%，省電模式", 20, None),
        ] {
            let expected = (percent > 0).then(|| phone(percent, charging)).flatten();
            assert_eq!(parsed(&card(zh, &[tooltip])), expected, "{tooltip}");
        }
    }

    /// 百分比的寫法跟著 Windows 的地區設定。
    #[test]
    fn percent_formats_and_power_saving() {
        for text in [
            "Battery 71 % remaining",
            "Battery 71\u{a0}% remaining",
            "Battery %71 remaining",
        ] {
            assert_eq!(level(text), Some((71, Some(false))), "{text}");
        }
        assert_eq!(
            level("Battery 31% remaining, power saving"),
            Some((31, None))
        );
        assert_eq!(level("Battery 100% remaining"), Some((100, Some(false))));
    }

    #[test]
    fn anything_else_shows_nothing() {
        for speak in [
            "測試手機 - 未連線到您的電腦",
            "測試手機 - 已中斷連線",
            "測試手機 - 您的電腦",
            "測試手機 - 媽媽已連線到您的電腦",
            "Test Phone - Not connected",
            " - Connected to your PC",
            "Test Phone",
        ] {
            assert_eq!(parsed(&card(speak, &["Battery 63% remaining"])), None);
        }
        for tooltip in [
            "媽媽：電池剩餘 63%",
            "電池特價 63%",
            "剩餘 63%",
            "電池剩餘 63% 64%",
            "電池剩餘 3.63%",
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
        let fresh = read_file(&path, later(1)).expect("手機");
        assert_eq!((fresh.name.as_str(), fresh.age_ms), ("Test Phone", None));
        assert_eq!(fresh.label, LABEL);
        assert!(read_file(&path, later(3)).expect("手機").age_ms.is_some());
        let past = now - Duration::from_secs(9_000);
        assert_eq!(read_file(&path, past).expect("手機").age_ms, None);
        // 太大的檔案不讀
        let mut big = card(EN, &["Battery 63% remaining"]);
        big.push_str(&" ".repeat(8 * 1024 * 1024));
        std::fs::write(&path, big).expect("寫入");
        assert!(read_file(&path, now).is_none());
        std::fs::remove_dir_all(&dir).expect("清除");
    }
}
