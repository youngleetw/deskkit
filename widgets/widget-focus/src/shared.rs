//! 兩種模式共用的識別碼、模式判斷與文字節點。

#![forbid(unsafe_code)]

use deskkit_sdk::{FlatNodeKind, FlatUiNode, SemanticColor, UiNode};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.focus";

/// 目前顯示的模式（`mode` 設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusMode {
    /// 待辦清單（預設）
    #[default]
    Todo,
    /// 專注番茄鐘
    Pomodoro,
}

impl FocusMode {
    /// 從設定字串取出模式：沒有 `mode` 行時回傳 `None`（宿主只推送部分設定時維持原模式），
    /// 無法辨識的值一律視為第一個模式。
    #[must_use]
    pub fn from_config(config: &str) -> Option<Self> {
        config
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == "mode")
            .map(|(_, value)| match value.trim() {
                "pomodoro" => Self::Pomodoro,
                _ => Self::Todo,
            })
    }
}

/// Manifest 設定與宿主回寫狀態的鍵；其他行都是待辦內容。
const CONFIG_KEYS: [&str; 12] = [
    "mode",
    "display_style",
    "todo_layout",
    "phase",
    "work_minutes",
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
    "apple_id",
    "apple_app_password",
    "todo_state",
    "todo_account_state",
];
/// 待辦內容在宿主設定中的鍵。
const NOTES_KEY: &str = "notes_raw";

/// 分成設定與待辦內容的宿主設定字串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitConfig<'a> {
    /// 設定行，每個鍵最多一行
    pub settings: String,
    /// 待辦內容行；`None` 表示這次推送沒有待辦內容，應保留現有清單
    pub notes: Option<Vec<&'a str>>,
}

/// 把宿主的設定字串分成設定與待辦內容，讓「phase=…」這類待辦文字不會被當成設定。
///
/// 宿主以兩種形式之一提供待辦：
/// - 每行 `notes_raw=<內容>`：鍵名明確，沒有歧義；只有一行空值表示清單已清空。
/// - 不帶鍵名：設定依鍵名排序、每個鍵一行，待辦夾在 `notes_raw` 的位置。同一個鍵出現多次時，
///   排在它之前的鍵以第一行為設定，之後的鍵以最後一行為設定，其餘都是待辦。
#[must_use]
pub fn split_config(config: &str) -> SplitConfig<'_> {
    let lines: Vec<&str> = config
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let key_of = |line: &str| {
        let (key, _) = line.split_once('=')?;
        CONFIG_KEYS.into_iter().find(|known| *known == key.trim())
    };
    let explicit_note = |line: &'_ str| -> Option<usize> {
        let (key, value) = line.split_once('=')?;
        (key.trim() == NOTES_KEY).then_some(line.len() - value.len())
    };
    let explicit = lines.iter().any(|line| explicit_note(line).is_some());
    let mut settings = String::new();
    let mut notes = Vec::new();
    for (idx, line) in lines.iter().copied().enumerate() {
        if let Some(start) = explicit_note(line) {
            let note = line[start..].trim();
            if !note.is_empty() {
                notes.push(note);
            }
            continue;
        }
        let is_setting = key_of(line).is_some_and(|key| {
            let repeated = |other: &&str| key_of(other) == Some(key);
            if key < NOTES_KEY {
                !lines[..idx].iter().any(repeated)
            } else {
                !lines[idx + 1..].iter().any(repeated)
            }
        });
        if is_setting {
            settings.push_str(line);
            settings.push('\n');
        } else if !explicit {
            notes.push(line);
        }
    }
    SplitConfig {
        settings,
        notes: (explicit || !notes.is_empty()).then_some(notes),
    }
}

/// 卡片標題（13 / 600 次要色，過長時省略）。
#[must_use]
pub fn card_title(text: &str) -> UiNode {
    UiNode::Text {
        content: text.to_string(),
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 展開成扁平節點，並讓所有橫列與直欄只佔內容大小。
///
/// 引擎預設讓每個巢狀容器平分剩餘空間，列距會隨項目多寡忽大忽小；這裡改為只有 `Spacer`
/// 與明確以 `with_flex_share` 指定份數的容器才伸展。
#[must_use]
pub fn flatten(root: &UiNode) -> Vec<FlatUiNode> {
    let mut flat = root.to_flat_nodes();
    for node in &mut flat {
        let container = matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack);
        if container && !node.style.flex_basis_zero {
            node.style.flex_grow = 0.0;
        }
    }
    flat
}

/// 直欄。
#[must_use]
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 橫列。
#[must_use]
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 水平置中的單一節點。
#[must_use]
pub fn centered(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}
