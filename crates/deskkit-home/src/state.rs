//! 給畫面用的狀態，以及傳給卡片的一行 JSON（`home_state`）。
//!
//! 這裡的型別沒有金鑰、位址與裝置原本的編號：`id` 是加入時隨機產生的本機編號。

use std::collections::BTreeSet;

use serde::Serialize;

use crate::controls::Control;

/// 一張卡片最多幾台裝置。
pub const MAX_CARD_DEVICES: usize = 24;
/// 一張卡片最多幾個場景。
pub const MAX_CARD_SCENES: usize = 12;
/// 名稱與房間的長度上限（字元）。
pub const MAX_NAME_CHARS: usize = 24;
/// `home_state` 的長度上限（位元組）。
pub const MAX_STATE_BYTES: usize = 32 * 1024;

/// 裝置目前的連線狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    /// 還沒有結果
    #[default]
    Checking,
    /// 有回應
    Online,
    /// 沒有回應
    Offline,
    /// 有回應，但金鑰不正確（要重新貼上）
    TokenInvalid,
}

/// 一台裝置。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[allow(clippy::struct_excessive_bools)] // 互不相關的狀態
pub struct DeviceView {
    /// 本機編號
    pub id: String,
    /// 名稱
    pub name: String,
    /// 房間；沒有指定時為空字串
    pub room: String,
    /// 種類
    pub kind: &'static str,
    /// 連線狀態
    pub link: Link,
    /// 主電源；沒有或還不知道時為 `null`
    pub on: Option<bool>,
    /// 有指令正在等裝置確認
    pub busy: bool,
    /// 等使用者再點一次才會執行（打開電暖器）
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ask: bool,
    /// 上一個指令失敗的原因；沒有時為空字串
    pub error: String,
    /// 最近一次回應的時間（unix 毫秒）；沒有回應過為 0
    pub seen: u64,
    /// 控制項
    pub controls: Vec<Control>,
    /// 只有內建的基本功能，可以取得完整規格（只給管理中心）
    #[serde(skip)]
    pub basic: bool,
    /// 不支援這個型號：沒有任何控制項（卡片以 [`Self::error`] 說明）
    #[serde(skip)]
    pub unsupported: bool,
}

/// 一個場景。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SceneView {
    /// 本機編號
    pub id: String,
    /// 名稱
    pub name: String,
    /// 圖示
    pub icon: &'static str,
    /// 正在執行
    pub busy: bool,
    /// 等使用者再點一次才會執行（會打開電暖器）
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ask: bool,
}

/// 整體狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// 有裝置
    Ok,
    /// 還沒有加入裝置
    #[default]
    NoDevices,
    /// 這台電腦沒有連上區域網路
    NetworkOff,
}

/// 引擎目前的全部內容。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// 整體狀態
    pub status: Status,
    /// 最近一次改變的時間（unix 毫秒）
    pub updated: u64,
    /// 裝置，依房間與名稱排列
    pub devices: Vec<DeviceView>,
    /// 場景，依加入順序
    pub scenes: Vec<SceneView>,
}

/// 這張卡片不顯示什麼（設定值：逗號分隔的本機編號），以及一定要送出的那一台。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardChoice {
    hidden: BTreeSet<String>,
    keep: String,
}

impl CardChoice {
    /// 由設定值建立。
    #[must_use]
    pub fn new(hidden: &str, keep: &str) -> Self {
        Self {
            hidden: ids(hidden),
            keep: keep.to_string(),
        }
    }

    /// 是否不顯示。
    #[must_use]
    pub fn hides(&self, id: &str) -> bool {
        self.hidden.contains(id)
    }
}

/// 設定值中的編號（只接受本機編號的寫法）。
#[must_use]
pub fn ids(text: &str) -> BTreeSet<String> {
    text.split(',')
        .map(str::trim)
        .filter(|id| is_local_id(id))
        .take(256)
        .map(str::to_string)
        .collect()
}

/// 本機編號的寫法：16 個小寫十六進位字元。
#[must_use]
pub fn is_local_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 去掉控制字元與多餘空白，並截短。
#[must_use]
pub fn clean_text(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        // 會改變文字方向的字元
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'))
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

impl Snapshot {
    /// 傳給一張卡片的 `home_state`：單行 JSON，不超過 [`MAX_STATE_BYTES`]。
    #[must_use]
    pub fn card_json(&self, choice: &CardChoice) -> String {
        #[derive(Serialize)]
        struct Wire<'a> {
            v: u8,
            status: Status,
            updated: u64,
            devices: &'a [&'a DeviceView],
            scenes: &'a [&'a SceneView],
        }
        let mut devices: Vec<&DeviceView> = self
            .devices
            .iter()
            .filter(|d| !choice.hides(&d.id) || d.id == choice.keep)
            .collect();
        // 超過上限時，使用者替這張卡片選的那一台仍然要在
        let kept = devices.iter().skip(MAX_CARD_DEVICES - 1);
        let kept = kept.copied().find(|d| d.id == choice.keep);
        devices.truncate(MAX_CARD_DEVICES);
        if let Some((kept, last)) = kept.zip(devices.last_mut()) {
            *last = kept;
        }
        let mut scenes: Vec<&SceneView> = self
            .scenes
            .iter()
            .filter(|s| !choice.hides(&s.id))
            .collect();
        scenes.truncate(MAX_CARD_SCENES);
        loop {
            let wire = Wire {
                v: 1,
                status: self.status,
                updated: self.updated,
                devices: &devices,
                scenes: &scenes,
            };
            let text = serde_json::to_string(&wire).unwrap_or_default();
            if text.len() <= MAX_STATE_BYTES || devices.is_empty() {
                return text;
            }
            // 太長時從後面減少；最後一台可能是使用者選的
            devices.swap_remove(devices.len().saturating_sub(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str) -> DeviceView {
        DeviceView {
            id: id.to_string(),
            name: name.to_string(),
            room: String::new(),
            kind: "light",
            link: Link::Online,
            on: Some(true),
            busy: false,
            ask: false,
            error: String::new(),
            seen: 5,
            controls: Vec::new(),
            basic: true,
            unsupported: false,
        }
    }

    const A: &str = "00000000000000aa";
    const B: &str = "00000000000000bb";

    #[test]
    fn a_card_gets_its_own_choice_and_order_on_one_line() {
        let snapshot = Snapshot {
            status: Status::Ok,
            updated: 9,
            devices: vec![device(A, "甲"), device(B, "乙\n換行")],
            scenes: Vec::new(),
        };
        let both = snapshot.card_json(&CardChoice::default());
        assert!(!both.contains('\n') && both.contains(A) && both.contains(B));
        let chosen = snapshot.card_json(&CardChoice::new(&format!("{A},{B}"), B));
        assert!(
            !chosen.contains(A) && chosen.contains(B),
            "選來顯示的那一台"
        );
        assert!(!both.contains("basic"));
        let one = snapshot.card_json(&CardChoice::new(&format!("{A},junk"), ""));
        assert!(!one.contains(A) && one.contains(B));
        assert!(one.contains(r#""status":"ok""#) && one.contains(r#""link":"online""#));
    }

    #[test]
    fn the_line_never_exceeds_its_limit() {
        let mut big = device(A, "名");
        big.controls = (0..8)
            .map(|i| Control {
                key: format!("2.{i}"),
                label: "模式",
                role: "mode",
                kind: crate::controls::ControlType::Choice,
                value: serde_json::Value::Null,
                min: None,
                max: None,
                step: None,
                unit: "",
                options: (0..12)
                    .map(|v| crate::controls::Choice {
                        v,
                        label: "十二個字的選項說明文字喔".to_string(),
                    })
                    .collect(),
            })
            .collect();
        let snapshot = Snapshot {
            status: Status::Ok,
            updated: 0,
            devices: vec![big; 30],
            scenes: Vec::new(),
        };
        let mut many = snapshot.clone();
        many.devices.push(device(B, "最後一台"));
        let many = many.card_json(&CardChoice::new("", B));
        assert!(many.contains(B) && many.matches("seen").count() <= MAX_CARD_DEVICES);
        let text = snapshot.card_json(&CardChoice::default());
        assert!(text.len() <= MAX_STATE_BYTES);
        assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
    }

    #[test]
    fn names_lose_control_and_direction_characters() {
        assert_eq!(clean_text(" a\u{202E}b\r\nc ", 10), "ab  c");
        assert_eq!(clean_text("一二三四", 2), "一二");
    }
}
