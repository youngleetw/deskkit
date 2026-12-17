//! 全程式共用的介面用詞（系統匣選單、卡片右鍵選單、管理中心與輔助視窗單一真相來源）。
//!
//! 區分「從桌面移除」（暫時隱藏，套件保留）與「解除安裝」（刪除套件），
//! 並統一外觀主題與桌面操作名稱，避免跨介面用詞分歧。

#![forbid(unsafe_code)]

use crate::ThemeMode;

/// 自動跟隨 Windows 系統外觀的顯示名稱。
pub const THEME_AUTO_LABEL: &str = "自動（跟隨系統）";
/// 「重新排列小工具」動作名稱（管理中心與系統匣共用）。
pub const LABEL_REARRANGE_WIDGETS: &str = "重新排列小工具";
/// 將小工具自桌面隱藏（不刪除套件）的動作名稱。
pub const LABEL_REMOVE_FROM_DESKTOP: &str = "從桌面移除";
/// Smart Stack：自動輪替的開關（與宿主的輪替間隔一致）。
pub const LABEL_AUTO_ROTATE_STACK: &str = "自動輪替（每 15 分鐘）";
/// 自動輪替的間隔（分鐘）；與 [`LABEL_AUTO_ROTATE_STACK`] 的文字一致（有測試守住）。
pub const STACK_AUTO_ROTATE_MINUTES: u64 = 15;
/// Smart Stack：在堆疊中時尺寸選項的前綴。
pub const LABEL_STACK_SIZE: &str = "堆疊大小";
/// Smart Stack：移出堆疊（`{name}` 為小工具名稱）。
pub const LABEL_UNSTACK_NAMED: &str = "將「{name}」移出堆疊";
/// Smart Stack：與鄰近的小工具疊成新堆疊。
pub const LABEL_STACK_WITH: &str = "與「{name}」疊成堆疊";
/// Smart Stack：加入鄰近小工具所在的堆疊。
pub const LABEL_JOIN_STACK_OF: &str = "加入「{name}」所在的堆疊";
/// Smart Stack：整組改尺寸時，有成員不支援這個尺寸。
pub const LABEL_SIZE_UNSUPPORTED_BY: &str = "·「{name}」不支援";
/// Smart Stack：「顯示」子選單中目前無法顯示的成員（安全模式暫停、套件找不到）。
pub const LABEL_MEMBER_UNAVAILABLE: &str = "{name}（目前無法顯示）";
/// Smart Stack：列出堆疊成員、直接選擇要顯示哪一個的子選單。
pub const LABEL_SHOW_IN_STACK: &str = "顯示";
/// Smart Stack：一次把整組堆疊拆開，成員各自回到桌面上。
pub const LABEL_DISSOLVE_STACK: &str = "解散堆疊";
/// Smart Stack：拖移對準另一個小工具時的提示。
pub const HINT_DROP_TO_STACK: &str = "放開以疊成堆疊";
/// Smart Stack：拖移對準一個已在堆疊中的小工具時的提示。
pub const HINT_DROP_TO_JOIN_STACK: &str = "放開以加入堆疊";
/// 桌面輕量提示（`FP-69`）：疊成新的堆疊。
pub const TOAST_STACKED: &str = "已疊成堆疊";
/// 桌面輕量提示：加入既有的堆疊。
pub const TOAST_JOINED_STACK: &str = "已加入堆疊";
/// 桌面輕量提示：移出堆疊。
pub const TOAST_UNSTACKED: &str = "已移出堆疊";
/// 桌面輕量提示：解散堆疊。
pub const TOAST_DISSOLVED: &str = "已解散堆疊";
/// 桌面輕量提示：從桌面移除堆疊成員（`{name}` 為小工具名稱）。
pub const TOAST_REMOVED_NAMED: &str = "已從桌面移除「{name}」";
/// 桌面輕量提示的復原按鈕。
pub const TOAST_UNDO: &str = "復原";
/// 第一次疊成堆疊時附帶的一次性說明（之後不再顯示）。每句一行（`\n`），不從句中斷行。
pub const TOAST_FIRST_STACK_TIP: &str =
    "將游標停在卡片上並捲動滾輪即可切換小工具。\n按右鍵可移出或解散堆疊。";
/// 復原時桌面上已經沒有空位。
pub const TOAST_UNDO_NO_ROOM: &str = "無法復原：桌面上沒有空位";
/// 右鍵移出堆疊、解散堆疊時桌面上沒有空位（系統通知的標題與內文）。
pub const NOTICE_UNSTACK_NO_ROOM_TITLE: &str = "無法移出堆疊";
/// 右鍵解散堆疊時桌面上沒有空位。
pub const NOTICE_DISSOLVE_NO_ROOM_TITLE: &str = "無法解散堆疊";
/// 沒有空位時的說明。
pub const NOTICE_NO_ROOM_BODY: &str = "桌面上沒有空位。請先移開或縮小其他小工具，再試一次。";

/// 管理中心「堆疊」群組（`FP-70`）的標題。
pub const MANAGER_STACKS_TITLE: &str = "堆疊";
/// 管理中心：沒有任何堆疊時的說明。
pub const MANAGER_STACKS_EMPTY: &str = "把小工具拖到另一個同尺寸的小工具上，即可疊成堆疊";
/// 管理中心：堆疊的標題（`{name}` 為目前顯示的成員、`{count}` 為成員數）。
pub const MANAGER_STACK_HEADING: &str = "{name} · 共 {count} 個";
/// 管理中心：被解散的堆疊原位的說明（`{name}` 為解散前顯示中的小工具、`{count}` 為成員數）。
pub const MANAGER_STACK_DISSOLVED: &str = "已解散「{name}」等 {count} 個";
/// 管理中心：成員清單上方的小標。
pub const MANAGER_STACK_ORDER: &str = "順序";
/// 堆疊操作無法復原（之後桌面上有其他變更）。
pub const TOAST_UNDO_STALE: &str = "無法復原：桌面已有其他變更";
/// 從桌面移除堆疊成員後，接手的成員沒有空位顯示（提示的說明）。
pub const NOTICE_TAKEOVER_NO_ROOM: &str = "堆疊中的下一個小工具沒有空位顯示，已留在堆疊中。";
/// 管理中心解散堆疊時桌面上沒有空位（群組內說明）。
pub const MANAGER_STACK_NOTICE_NO_ROOM: &str = "無法解散堆疊：桌面上沒有空位";
/// 管理中心的堆疊變更沒有套用：桌面上的堆疊已改變（群組內說明）。
pub const MANAGER_STACK_NOTICE_STALE: &str = "桌面上的堆疊已有變更，清單已更新";
/// 管理中心：顯示在桌面上最上面的成員的標記。
pub const MANAGER_STACK_ON_TOP: &str = "目前顯示";
/// 管理中心：把成員換到最上面。
pub const MANAGER_STACK_SHOW_ON_TOP: &str = "設為目前顯示";
/// 管理中心：成員上移、下移（按鈕的替代文字）。
pub const MANAGER_STACK_MOVE_UP: &str = "上移";
/// 管理中心：成員下移。
pub const MANAGER_STACK_MOVE_DOWN: &str = "下移";
/// 管理中心：解散堆疊的按鈕（與右鍵選單同名）。
pub const MANAGER_STACK_DISSOLVE: &str = "解散堆疊";
/// 管理中心：目前無法顯示的成員（安全模式暫停、載入失敗、套件找不到）。
pub const MANAGER_STACK_UNAVAILABLE: &str = "目前無法顯示";
/// 無法顯示的原因：載入失敗。
pub const MANAGER_STACK_REASON_LOAD_FAILED: &str = "載入失敗";
/// 無法顯示的原因：安全模式暫停中。
pub const MANAGER_STACK_REASON_PAUSED: &str = "安全模式暫停中";
/// 無法顯示的原因：套件已不在電腦上。
pub const MANAGER_STACK_REASON_MISSING: &str = "套件已移除";

/// 代入文案範本的名稱最多幾個字（超過以「…」結尾，範本的「」等標點保持完整）。
pub const NAME_IN_TEMPLATE_MAX_CHARS: usize = 12;

/// 把名稱縮短到 `max_chars` 個字（以字元計，超過時保留 `max_chars - 1` 個字再加「…」）。
#[must_use]
pub fn shorten_name(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let mut out: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 以縮短後的名稱代入範本的 `{name}`（`G6`）。
#[must_use]
pub fn with_name(template: &str, name: &str) -> String {
    template.replace("{name}", &shorten_name(name, NAME_IN_TEMPLATE_MAX_CHARS))
}

/// 刪除套件的精簡按鈕名稱。
pub const LABEL_UNINSTALL: &str = "解除安裝";
/// 刪除套件的完整動作名稱。
pub const LABEL_UNINSTALL_WIDGET: &str = "解除安裝小工具";
/// 重新安裝套件的按鈕名稱。
pub const LABEL_REINSTALL: &str = "重新安裝…";

/// 取得 [`ThemeMode`] 的統一繁體中文顯示名稱。
#[must_use]
pub const fn theme_mode_label(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "淺色",
        ThemeMode::Dark => "深色",
        ThemeMode::Tinted => "桌布著色",
        ThemeMode::HighContrast => "高對比",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_shortened_before_they_enter_a_template() {
        assert_eq!(shorten_name("天氣", 12), "天氣");
        assert_eq!(shorten_name("一二三四五", 4), "一二三…");
        assert_eq!(shorten_name("abcd", 4), "abcd");
        let long = "非常非常非常非常長的小工具名稱";
        let filled = with_name(TOAST_REMOVED_NAMED, long);
        assert!(filled.ends_with("…」"), "引號保持完整：{filled}");
        assert_eq!(
            filled.chars().count(),
            TOAST_REMOVED_NAMED.chars().count() - "{name}".len() + NAME_IN_TEMPLATE_MAX_CHARS
        );
    }

    #[test]
    fn theme_labels_are_concise_and_consistent() {
        assert_eq!(theme_mode_label(ThemeMode::Dark), "深色");
        assert_eq!(theme_mode_label(ThemeMode::Light), "淺色");
        assert_eq!(theme_mode_label(ThemeMode::Tinted), "桌布著色");
        assert_eq!(theme_mode_label(ThemeMode::HighContrast), "高對比");
        assert_ne!(LABEL_REMOVE_FROM_DESKTOP, LABEL_UNINSTALL);
    }

    #[test]
    fn templates_carry_their_placeholders() {
        assert!(TOAST_REMOVED_NAMED.contains("{name}"));
        assert!(
            MANAGER_STACK_HEADING.contains("{name}") && MANAGER_STACK_HEADING.contains("{count}")
        );
    }
}
