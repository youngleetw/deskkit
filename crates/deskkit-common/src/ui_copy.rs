//! 全程式共用的介面用詞（系統匣選單、卡片右鍵選單、管理中心與輔助視窗單一真相來源）。
//!
//! 區分「從桌面移除」（暫時隱藏，套件保留）與「解除安裝」（刪除套件），
//! 並統一外觀主題與桌面操作名稱，避免跨介面用詞分歧。

#![forbid(unsafe_code)]

use crate::ThemeMode;

/// 管理中心「桌面」卡片下方的註腳（`SC-08`）。
pub const NOTE_VIRTUAL_DESKTOPS: &str = "小工具會顯示在所有虛擬桌面。";
/// 自動跟隨 Windows 系統外觀的顯示名稱。
pub const THEME_AUTO_LABEL: &str = "自動（跟隨系統）";
/// 管理中心「強調色」設定列的標題（`FP-23`）。
pub const LABEL_ACCENT_COLOR: &str = "強調色";
/// 「強調色」分段控制：索引 0 跟隨 Windows 強調色，索引 1 固定使用 DeskKit 藍。
pub const ACCENT_CHOICE_LABELS: [&str; 2] = ["跟隨系統", "DeskKit 藍"];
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
/// 桌面輕量提示：系統匣「重新排列小工具」完成。
pub const TOAST_REARRANGED: &str = "已重新排列小工具";
/// 桌面輕量提示：從桌面移除（`{name}` 為小工具名稱）。
pub const TOAST_REMOVED_NAMED: &str = "已從桌面移除「{name}」";
/// 桌面輕量提示的復原按鈕。
pub const TOAST_UNDO: &str = "復原";
/// 螢幕閱讀器朗讀有「復原」的提示時接在主文字後的提示（`FP-91`）。
pub const TOAST_UNDO_SPOKEN_HINT: &str = "可按「復原」還原這個操作";
/// 右鍵選單與系統匣（`FP-95`）：60 秒內復原上一個疊放（疊成堆疊、加入堆疊）。
pub const LABEL_UNDO_STACKED: &str = "復原疊放";
/// 右鍵選單與系統匣：復原上一個移出堆疊。
pub const LABEL_UNDO_UNSTACKED: &str = "復原移出堆疊";
/// 右鍵選單與系統匣：復原上一個解散堆疊。
pub const LABEL_UNDO_DISSOLVED: &str = "復原解散堆疊";
/// 右鍵選單與系統匣：復原上一個從桌面移除。
pub const LABEL_UNDO_REMOVED: &str = "復原移除";
/// 右鍵選單與系統匣：復原上一次「重新排列小工具」。
pub const LABEL_UNDO_REARRANGED: &str = "復原重新排列";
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
/// 無法顯示的原因：這個版本被社群倉庫停用。
pub const MANAGER_STACK_REASON_DISABLED: &str = "倉庫已停用";
/// 無法顯示的原因：套件已不在電腦上。
pub const MANAGER_STACK_REASON_MISSING: &str = "套件已移除";

/// 情境（`R-27`）：系統匣子選單與管理中心群組的標題。
pub const SCENES_TITLE: &str = "情境";
/// 情境：沒有任何情境（系統匣停用項目與管理中心空狀態的標題）。
pub const SCENES_EMPTY_TITLE: &str = "尚無情境";
/// 情境：管理中心空狀態的說明。
pub const SCENES_EMPTY_BODY: &str =
    "把目前的桌面儲存為情境，之後就能在「工作」與「居家」之間一鍵切換。";
/// 情境：系統匣「將目前桌面儲存為情境…」。
pub const SCENES_SAVE_DESKTOP: &str = "將目前桌面儲存為情境…";
/// 情境：系統匣「管理情境…」。
pub const SCENES_MANAGE: &str = "管理情境…";
/// 情境：每列的小工具數（`{count}`）。
pub const SCENE_WIDGET_COUNT: &str = "{count} 個小工具";
/// 情境：列上的「刪除」。
pub const SCENE_DELETE: &str = "刪除";
/// 情境：列上的「重新命名」。
pub const SCENE_RENAME: &str = "重新命名";
/// 情境：「新增情境」。
pub const SCENE_ADD: &str = "新增情境…";
/// 情境：「匯出版面…」。
pub const SCENE_EXPORT: &str = "匯出版面…";
/// 情境：「匯入版面…」。
pub const SCENE_IMPORT: &str = "匯入版面…";
/// 情境：新增情境的名稱輸入框標題。
pub const SCENE_NAME_PROMPT_TITLE: &str = "情境名稱";
/// 情境：列內改名輸入框的無障礙名稱。
pub const SCENE_RENAME_FIELD: &str = "情境名稱";
/// 情境：列內改名輸入框的提示文字（空白時）。
pub const SCENE_RENAME_PLACEHOLDER: &str = "輸入情境名稱";
/// 情境：列內改名的「儲存」。
pub const SCENE_RENAME_SAVE: &str = "儲存";
/// 情境：列內改名的「取消」。
pub const SCENE_RENAME_CANCEL: &str = "取消";
/// 情境：列內改名「儲存」的無障礙名稱與說明。
pub const SCENE_RENAME_SAVE_A11Y: &str = "儲存情境名稱";
/// 情境：列內改名「儲存」的無障礙說明。
pub const SCENE_RENAME_SAVE_HELP: &str = "儲存目前輸入的名稱（Enter）";
/// 情境：列內改名「取消」的無障礙名稱。
pub const SCENE_RENAME_CANCEL_A11Y: &str = "取消重新命名";
/// 情境：列內改名「取消」的無障礙說明。
pub const SCENE_RENAME_CANCEL_HELP: &str = "保留原本的名稱（Esc）";
/// 情境：輸入框確認按鈕。
pub const SCENE_NAME_CONFIRM: &str = "儲存";
/// 情境：預設的新情境名稱（`{n}` 為序號）。
pub const SCENE_DEFAULT_NAME: &str = "情境 {n}";
/// 情境：匯入檔案沒有名稱時的預設名稱。
pub const SCENE_IMPORTED_DEFAULT_NAME: &str = "匯入的版面";
/// 情境：已切換（`{name}`）。
pub const SCENE_SWITCHED_NAMED: &str = "已切換到「{name}」";
/// 情境：已儲存為新情境（`{name}`）。
pub const SCENE_SAVED_NAMED: &str = "已將目前的桌面儲存為「{name}」";
/// 情境：已改名（`{name}`）。
pub const SCENE_RENAMED_NAMED: &str = "已將情境改名為「{name}」";
/// 情境：已刪除（`{name}`；橫幅附「復原」）。
pub const SCENE_DELETED_NAMED: &str = "已刪除情境「{name}」";
/// 情境：已復原刪除。
pub const SCENE_RESTORED: &str = "已復原情境";
/// 情境：已達上限。
pub const SCENE_LIMIT_REACHED: &str = "最多可以建立 12 個情境。請先刪除不需要的情境。";
/// 情境：設定寫入太久、取消了切換或匯入（桌面維持原狀）。
pub const SCENE_APPLY_TIMED_OUT: &str = "寫入小工具設定花了太久，已取消套用。桌面維持原本的樣子。";
/// 情境：已達上限時「新增情境…」旁的說明。
pub const SCENE_LIMIT_CAPTION: &str = "最多 12 個情境";
/// 情境：名稱是空的。
pub const SCENE_NAME_EMPTY: &str = "請輸入情境名稱。";
/// 情境：名稱欄空白時的提示文字。
pub const SCENE_NAME_PLACEHOLDER: &str = "例如：工作";
/// 情境：已經有同名的情境（輸入框內，不加句號）。
pub const SCENE_NAME_TAKEN: &str = "已經有同名的情境";
/// 情境：已經有同名的情境。
pub const SCENE_NAME_DUPLICATE: &str = "已經有同名的情境。";
/// 匯出成功。
pub const LAYOUT_EXPORTED: &str = "已匯出版面。密碼與帳號連線不會匯出，需要在新電腦上重新登入。";
/// 匯出：「另存新檔」對話框標題。
pub const LAYOUT_EXPORT_DIALOG_TITLE: &str = "匯出 DeskKit 版面";
/// 匯入：「開啟」對話框標題。
pub const LAYOUT_IMPORT_DIALOG_TITLE: &str = "匯入 DeskKit 版面";
/// 檔案類型篩選的名稱。
pub const LAYOUT_FILE_TYPE: &str = "DeskKit 版面 (*.deskkitlayout)";
/// 匯出的預設檔名（`{date}` 為 `YYYY-MM-DD`）。
pub const LAYOUT_DEFAULT_FILE_NAME: &str = "DeskKit 版面 {date}.deskkitlayout";
/// 匯入工作表標題（`{name}`）。
pub const LAYOUT_IMPORT_SHEET_TITLE: &str = "要匯入「{name}」嗎？";
/// 匯入工作表說明（`{count}`）。
pub const LAYOUT_IMPORT_SHEET_BODY: &str = "包含 {count} 個小工具。";
/// 匯入工作表說明的第二句：取代後可以復原、密碼不會匯入。
pub const LAYOUT_IMPORT_SHEET_NOTE: &str =
    "取代目前的桌面後可以復原。密碼與帳號連線需要在這台電腦上重新登入。";
/// 匯入工作表：取消。
pub const LAYOUT_IMPORT_CANCEL: &str = "取消";
/// 匯入工作表：加入為情境。
pub const LAYOUT_IMPORT_AS_SCENE: &str = "加入為情境";
/// 匯入工作表：取代目前的桌面（預設按鈕）。
pub const LAYOUT_IMPORT_REPLACE: &str = "取代目前的桌面";
/// 已以匯入的版面取代桌面（橫幅附「復原」）。
pub const SCENE_IMPORTED: &str = "已匯入版面";
/// 已把匯入的版面加入為情境（`{name}`）。
pub const LAYOUT_IMPORTED_AS_SCENE_NAMED: &str = "已將「{name}」加入為情境";
/// 已復原匯入。
pub const LAYOUT_IMPORT_UNDONE: &str = "已復原匯入前的桌面";
/// 匯入錯誤：無法讀取或格式錯誤。
pub const LAYOUT_ERROR_UNREADABLE: &str =
    "無法讀取這個版面檔案。檔案可能已損毀，或不是 DeskKit 的版面檔案。";
/// 匯入錯誤：檔案太大。
pub const LAYOUT_ERROR_TOO_LARGE: &str = "這個版面檔案太大，無法匯入。";
/// 匯入錯誤：較新版本。
pub const LAYOUT_ERROR_NEWER: &str = "這個版面是用較新版本的 DeskKit 建立的。請先更新 DeskKit。";
/// 匯出錯誤：無法寫入。
pub const LAYOUT_ERROR_WRITE: &str = "無法儲存版面檔案。請確認你可以寫入該資料夾。";
/// 匯入補充：有 3 個以內的小工具尚未安裝（`{count}`、`{names}` 以「、」分隔）。
pub const LAYOUT_MISSING_FEW: &str = "有 {count} 個小工具尚未安裝：{names}。";
/// 匯入補充：超過 3 個小工具尚未安裝（`{names}` 為前 3 個，`{count}` 為總數）。
pub const LAYOUT_MISSING_MANY: &str = "{names}等 {count} 個小工具尚未安裝。";
/// 名稱清單的分隔符號。
pub const NAME_LIST_SEPARATOR: &str = "、";
/// 匯入工作表：取代後會移除目前桌面上的小工具（`{count}`）。
pub const LAYOUT_IMPORT_SHEET_REMOVES: &str = "取代後，目前桌面上的 {count} 個小工具會移除。";
/// 匯入補充：版面檔裡的啟動器項目不會匯入（`{count}`；網址與路徑可能指向別人電腦上的東西或冒名的網站）。
pub const LAYOUT_LAUNCHER_ITEMS_SKIPPED: &str =
    "啟動器項目不會匯入（{count} 個），需要時請在這台電腦上重新加入。";
/// 匯入補充：有小工具放不下（`{count}`）。
pub const LAYOUT_UNPLACED: &str = "有 {count} 個小工具在這台電腦的螢幕上放不下。";
/// 匯出或匯入進行中。
pub const LAYOUT_BUSY: &str = "正在處理版面檔案，請稍候…";
/// 小工具通知（`FP-34`）：安裝同意面板的權限標題。
pub const PERM_NOTIFICATIONS_TITLE: &str = "傳送通知";
/// 小工具通知：安裝同意面板的權限說明。
pub const PERM_NOTIFICATIONS_DETAIL: &str = "在計時結束或日期到來時提醒你";
/// 通知的署名（`{name}` 為小工具名稱）：宿主一律加上，小工具無法冒充其他程式。
pub const NOTIFY_ATTRIBUTION: &str = "DeskKit · {name}";
/// 通知中心與 Windows 通知設定中顯示的程式名稱。
pub const NOTIFY_APP_DISPLAY_NAME: &str = "DeskKit";
/// 管理中心「通知」群組的標題。
pub const MANAGER_NOTIFY_TITLE: &str = "通知";
/// 管理中心：全域通知開關。
pub const MANAGER_NOTIFY_GLOBAL: &str = "允許小工具傳送通知";
/// 管理中心：全域通知開關的說明。
pub const MANAGER_NOTIFY_GLOBAL_CAPTION: &str = "關閉後，所有小工具都不會提醒你。";
/// 管理中心：各小工具通知開關的說明（小工具清單沒有填 `notifications_usage` 時）。
pub const MANAGER_NOTIFY_WIDGET_CAPTION: &str = "這個小工具可以傳送通知";
/// 管理中心：沒有小工具宣告通知權限。
pub const MANAGER_NOTIFY_EMPTY: &str = "目前沒有會傳送通知的小工具";
/// 管理中心：Windows 關閉了 DeskKit 的通知。
pub const MANAGER_NOTIFY_BLOCKED: &str = "Windows 已關閉 DeskKit 的通知";
/// 管理中心：Windows 關閉通知時的說明。
pub const MANAGER_NOTIFY_BLOCKED_CAPTION: &str =
    "小工具的提醒不會出現，在 Windows 設定中重新開啟即可。";
/// 管理中心：Windows 通知無法使用、改用系統匣通知。
pub const MANAGER_NOTIFY_FALLBACK: &str = "改用系統匣通知提醒你";
/// 管理中心：改用系統匣通知時的說明。
pub const MANAGER_NOTIFY_FALLBACK_CAPTION: &str = "Windows 通知目前無法使用，提醒仍會照常出現。";
/// 管理中心：通知設定檔讀不懂，全域開關先關閉（本次執行期間、使用者重新切換全域開關前顯示）。
pub const MANAGER_NOTIFY_RESET: &str = "通知已暫時關閉";
/// 管理中心：通知設定檔讀不懂時的說明。
pub const MANAGER_NOTIFY_RESET_CAPTION: &str =
    "通知設定無法讀取，已先關閉並備份原檔；需要時請重新開啟。";
/// 管理中心：開啟 Windows 通知設定的按鈕。
pub const MANAGER_NOTIFY_OPEN_SETTINGS: &str = "開啟 Windows 通知設定";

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

/// 小工具庫縮圖：套件已不存在（`FP-15`）。
pub const THUMB_PACKAGE_MISSING: &str = "找不到這個小工具套件";
/// 小工具庫縮圖：套件不支援要求的尺寸。
pub const THUMB_SIZE_UNSUPPORTED: &str = "這個小工具不支援此尺寸";
/// 小工具庫縮圖：沙盒或離屏繪製失敗。
pub const THUMB_RENDER_FAILED: &str = "這個小工具目前無法產生預覽";
/// 啟動器：新增項目輸入框的標題。
pub const LAUNCHER_ADD_TITLE: &str = "加入啟動器";
/// 啟動器：新增項目輸入框的提示文字（輸入框空白時顯示）。
pub const LAUNCHER_ADD_PLACEHOLDER: &str = "貼上網址，或選擇檔案、資料夾";
/// 啟動器：新增項目輸入框還沒有內容時，欄位下方的說明。
pub const LAUNCHER_ADD_HINT: &str = "可以加入網址、App、檔案或資料夾";
/// 啟動器：名稱欄的名稱（螢幕閱讀器）。
pub const LAUNCHER_NAME_LABEL: &str = "名稱";
/// 啟動器：名稱欄空白時的提示文字。
pub const LAUNCHER_NAME_PLACEHOLDER: &str = "名稱（自動帶入）";
/// 啟動器：讀到的是網址。
pub const LAUNCHER_KIND_WEB: &str = "網址";
/// 啟動器：讀到的是電子郵件。
pub const LAUNCHER_KIND_MAIL: &str = "電子郵件";
/// 啟動器：讀到的是資料夾。
pub const LAUNCHER_KIND_FOLDER: &str = "資料夾";
/// 啟動器：讀到的是 App。
pub const LAUNCHER_KIND_APP: &str = "App";
/// 啟動器：讀到的是檔案。
pub const LAUNCHER_KIND_FILE: &str = "檔案";
/// 啟動器：新增項目輸入框的送出按鈕。
pub const LAUNCHER_ADD_CONFIRM: &str = "加入";
/// 啟動器：新增項目輸入框中開啟檔案選擇器的按鈕。
pub const LAUNCHER_BROWSE_LABEL: &str = "選擇檔案…";
/// 啟動器：新增項目輸入框中開啟資料夾選擇器的按鈕。
pub const LAUNCHER_FOLDER_LABEL: &str = "選擇資料夾…";
/// 啟動器：驗證中（輸入框下方的狀態文字）。
pub const LAUNCHER_CHECKING: &str = "正在檢查…";
/// 啟動器：檔案選擇器的標題。
pub const LAUNCHER_PICK_TITLE: &str = "選擇要加入啟動器的 App、捷徑或檔案";
/// 啟動器：選擇海報圖片的視窗標題。
pub const LAUNCHER_PICK_POSTER_TITLE: &str = "選擇海報圖片";
/// 選擇海報圖片時的檔案類型。
pub const LAUNCHER_PICK_POSTER_FILTER: &str = "圖片";
/// 啟動器：資料夾選擇器的標題。
pub const LAUNCHER_PICK_FOLDER_TITLE: &str = "選擇資料夾";
/// 啟動器：檔案選擇器的「App 與捷徑」篩選。
pub const LAUNCHER_FILTER_APPS: &str = "App 與捷徑 (*.exe;*.lnk)";
/// 啟動器：檔案選擇器的「所有檔案」篩選。
pub const LAUNCHER_FILTER_ALL: &str = "所有檔案 (*.*)";
/// 啟動器：項目已滿（桌面提示）。
pub const LAUNCHER_FULL: &str = "啟動器已有 32 個項目";
/// 啟動器：項目已滿時的說明（桌面提示第二行）。
pub const LAUNCHER_FULL_DETAIL: &str = "請先在管理中心的小工具設定清除不用的項目";
/// 清單設定：沒有項目（清單沒有自己的說法時）。
pub const LIST_EMPTY: &str = "還沒有項目";
/// 清單設定：開啟新增欄位的按鈕。
pub const LIST_ADD: &str = "＋ 新增";
/// 清單設定：項目已滿。
pub const LIST_FULL: &str = "已達上限";
/// 清單設定錯誤：沒有輸入代號。
pub const LIST_ERR_SYMBOL_EMPTY: &str = "請輸入代號";
/// 清單設定錯誤：代號格式不正確。
pub const LIST_ERR_SYMBOL: &str = "代號只能有英文、數字與 ^ . - =，最多 16 字，一次輸入一個";
/// 清單設定錯誤：沒有輸入文字。
pub const LIST_ERR_TAG_EMPTY: &str = "請輸入內容";
/// 清單設定錯誤：文字太長。
pub const LIST_ERR_TAG_LONG: &str = "最多 40 個字";
/// 清單設定錯誤：含有分隔符號。
pub const LIST_ERR_TAG_SEPARATOR: &str = "一次輸入一個，不要包含逗號";
/// 清單設定錯誤：清單裡已經有了。
pub const LIST_ERR_DUPLICATE: &str = "清單裡已經有了";
/// 設定檔裡的城市不在城市表。
pub const LIST_ERR_CITY: &str = "找不到這座城市";
/// 啟動器：沒有名稱、也推不出名稱的項目（桌面提示中代替名稱）。
pub const LAUNCHER_UNNAMED_ITEM: &str = "這個項目";
/// 啟動器：點了項目但無法開啟（桌面提示主文字；`{name}` 為項目名稱）。
pub const LAUNCHER_OPEN_FAILED_NAMED: &str = "無法開啟「{name}」";
/// 啟動器：Windows 拒絕開啟（找不到關聯的 App 等）。
pub const LAUNCHER_ERR_SHELL: &str = "Windows 無法開啟它，可能沒有可開啟這種檔案的 App";
/// 啟動器目標錯誤：沒有填目標。
pub const LAUNCHER_ERR_EMPTY: &str = "請輸入網址或路徑";
/// 啟動器目標錯誤：太長。
pub const LAUNCHER_ERR_TOO_LONG: &str = "網址或路徑太長";
/// 啟動器目標錯誤：含有不允許的字元。
pub const LAUNCHER_ERR_INVALID_CHARS: &str = "含有路徑不允許的字元，或名稱以句點、空白結尾";
/// 啟動器目標錯誤：不支援的協定。
pub const LAUNCHER_ERR_SCHEME: &str = "只支援 https://、http://、mailto: 與本機路徑";
/// 啟動器目標錯誤：網址格式不正確。
pub const LAUNCHER_ERR_URL: &str = "網址格式不正確";
/// 啟動器目標錯誤：電子郵件格式不正確。
pub const LAUNCHER_ERR_MAIL: &str = "電子郵件地址格式不正確，或含有不支援的欄位";
/// 啟動器目標錯誤：不是完整路徑。
pub const LAUNCHER_ERR_RELATIVE: &str = "請填完整路徑，例如 C:\\Users\\你\\Downloads";
/// 啟動器目標錯誤：網路位置。
pub const LAUNCHER_ERR_NETWORK: &str = "不支援網路位置（網路共用資料夾或網路磁碟機）";
/// 啟動器目標錯誤：指令碼、安裝程式或系統設定檔。
pub const LAUNCHER_ERR_SCRIPT: &str = "指令碼、安裝程式與系統設定檔不能從啟動器開啟";
/// 啟動器目標錯誤：不在可開啟清單中的檔案類型。
pub const LAUNCHER_ERR_FILE_TYPE: &str = "不支援這種檔案，請選 App、捷徑、文件、圖片或影音";
/// 啟動器目標錯誤：捷徑指向不允許的目標。
pub const LAUNCHER_ERR_SHORTCUT: &str = "這個捷徑指向不支援的項目（網路位置、指令碼或命令列工具）";
/// 啟動器目標錯誤：捷徑指向 Windows 內建程式又帶參數。
pub const LAUNCHER_ERR_SYSTEM_ARGS: &str =
    "Windows 內建程式的捷徑不能帶參數；請直接釘選要開啟的檔案";
/// 啟動器目標錯誤：DeskKit 自己的資料或套件資料夾。
pub const LAUNCHER_ERR_PROTECTED: &str = "不能開啟 DeskKit 自己的資料或套件資料夾裡的項目";
/// 啟動器目標錯誤：路徑中有 Windows 保留的裝置名稱。
pub const LAUNCHER_ERR_RESERVED_NAME: &str = "路徑中有 Windows 保留的名稱（例如 CON、NUL、COM1）";
/// 啟動器目標錯誤：殼層命名空間資料夾。
pub const LAUNCHER_ERR_SHELL_FOLDER: &str = "這是由系統元件接管的特殊資料夾，啟動器不開啟";
/// 啟動器目標錯誤：環境變數不存在。
pub const LAUNCHER_ERR_VARIABLE: &str = "路徑開頭的 %環境變數% 不存在";
/// 啟動器目標錯誤：檔案或資料夾不存在。
pub const LAUNCHER_ERR_NOT_FOUND: &str = "找不到這個檔案或資料夾，請確認路徑";

/// 便條輸入框標題（卡面「+」鈕觸發的新增待辦視窗）。
pub const NOTE_ADD_TITLE: &str = "新增待辦事項";
/// 便條輸入框的確認按鈕。
pub const NOTE_ADD_CONFIRM: &str = "新增";
/// 便條輸入框的提示文字（輸入框空白時顯示）。
pub const NOTE_ADD_PLACEHOLDER: &str = "要做什麼？";
/// 通用「取消」按鈕（輔助輸入框等無脈絡用詞的情境）。
pub const LABEL_CANCEL: &str = "取消";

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

// ---- 軟體更新（`FP-24`；「系統」→「軟體更新」與「關於 DeskKit」）----

/// 更新列的預設標題。
pub const UPDATE_TITLE: &str = "軟體更新";
/// 「軟體更新」卡片內狀態列的標題（一般狀態；卡片標題已是「軟體更新」）
pub const UPDATE_ROW_TITLE: &str = "DeskKit v{version}";
/// 檢查更新按鈕。
pub const UPDATE_BUTTON_CHECK: &str = "檢查更新";
/// 檢查進行中的停用按鈕。
pub const UPDATE_BUTTON_CHECKING: &str = "檢查中…";
/// 失敗後重試的按鈕。
pub const UPDATE_BUTTON_RETRY: &str = "再試一次";
/// 有新版本時的主要動作。
pub const UPDATE_BUTTON_INSTALL: &str = "下載並安裝";
/// 下載進行中的停用按鈕。
pub const UPDATE_BUTTON_DOWNLOADING: &str = "下載中…";
/// 尚未檢查過。
pub const UPDATE_NEVER_CHECKED: &str = "尚未檢查";
/// 檢查進行中的說明。
pub const UPDATE_CHECKING: &str = "正在檢查更新…";
/// 已是最新版本（`{version}` 為目前版本，`{when}` 為「剛剛」「3 小時前」）。
pub const UPDATE_UP_TO_DATE: &str = "v{version} · {when}檢查";
/// 有新版本的標題（`{version}` 為新版本）。
pub const UPDATE_AVAILABLE_TITLE: &str = "有新版本 v{version}";
/// 新版本沒有版本說明時的說明。
pub const UPDATE_AVAILABLE_NO_NOTES: &str = "包含錯誤修正與改進；版面與設定會保留";
/// 下載中的標題（`{version}` 為新版本）。
pub const UPDATE_DOWNLOADING_TITLE: &str = "正在下載 v{version}";
/// 下載中的說明。
pub const UPDATE_DOWNLOADING: &str = "下載完成後可選擇何時安裝";
/// 交給更新程式後的標題（`{version}` 為新版本）。
pub const UPDATE_INSTALLING_TITLE: &str = "正在安裝 v{version}";
/// 交給更新程式後的說明。
pub const UPDATE_INSTALLING: &str = "DeskKit 即將關閉，並以新版本重新開啟";
/// 離線或無法連線。
pub const UPDATE_OFFLINE_TITLE: &str = "無法連線到更新伺服器";
/// 離線的說明。
pub const UPDATE_OFFLINE: &str = "請確認網路連線後再試一次";
/// 雜湊不符。
pub const UPDATE_HASH_MISMATCH_TITLE: &str = "下載的檔案校驗碼不符";
/// 雜湊不符的說明。
pub const UPDATE_HASH_MISMATCH: &str =
    "檔案可能在傳輸中損毀或遭到竄改，已刪除且沒有安裝。請稍後再試";
/// 其他失敗的標題（說明為原因）。
pub const UPDATE_FAILED_TITLE: &str = "無法完成更新";
/// 不是由安裝程式安裝（開發版），不能在應用程式內更新。
pub const UPDATE_UNSUPPORTED: &str = "這份 DeskKit 無法自動更新，請到下載頁取得新版本";
/// 上次更新成功（`{version}` 為新版本）。
pub const UPDATE_RESULT_UPDATED: &str = "已更新到 v{version}";
/// 上次更新失敗並已還原（`{version}` 為目前版本，`{reason}` 為原因）。
pub const UPDATE_RESULT_ROLLED_BACK: &str = "已還原為 v{version}。{reason}";
/// 上次更新沒有完成時更新列的標題（警示）
pub const UPDATE_RESULT_FAILED_TITLE: &str = "更新沒有完成";
/// 更新沒有完成的原因（每個都附下一步）
pub const UPDATE_REASON_NOT_NEWER: &str = "新版本不比目前的版本新，已停止更新。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_INCOMPLETE: &str = "下載的新版本不完整。請再按一次「檢查更新」重新下載。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_NOT_INSTALLED: &str =
    "這份 DeskKit 不是以安裝程式安裝的。請重新執行安裝腳本來更新。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_FOREIGN_FOLDER: &str = "安裝資料夾旁有不屬於 DeskKit 的同名資料夾，為了安全沒有更動。請移走「DeskKit.previous」後再試。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_IN_USE: &str =
    "安裝資料夾正被其他程式使用（例如檔案總管或防毒軟體）。請關閉後再試。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_MOVE_FAILED: &str =
    "無法放入新版本（磁碟空間不足或沒有權限）。請確認磁碟空間後再試。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_LAUNCH_FAILED: &str = "新版本無法啟動，請稍後再試";
/// 更新沒有完成的原因
pub const UPDATE_REASON_NOT_READY: &str = "新版本沒有在時限內完成啟動，請稍後再試";
/// 更新沒有完成的原因
pub const UPDATE_REASON_APP_DID_NOT_EXIT: &str =
    "DeskKit 沒有在時限內結束，更新已取消。請重新開啟 DeskKit 後再試。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_INTERRUPTED: &str = "更新途中電腦關機或程式中斷，已自動還原。請再試一次。";
/// 更新沒有完成的原因
pub const UPDATE_REASON_RESTORE_FAILED: &str = "無法自動還原。請重新執行安裝腳本修復 DeskKit。";
/// 換版前無法備份設定與版面
pub const UPDATE_REASON_DATA_SNAPSHOT: &str =
    "無法在更新前備份設定與版面（磁碟空間可能不足）。請清出空間後再試。";
/// 更新沒有完成：無法寫入換版記錄（沒有變更任何檔案）
pub const UPDATE_REASON_JOURNAL: &str =
    "無法寫入更新記錄，沒有變更任何檔案。請確認磁碟空間後再試一次。";
/// 更新沒有完成：另一個更新正在進行
pub const UPDATE_REASON_BUSY: &str = "另一個更新正在進行，這次沒有變更任何檔案。請稍後再試。";
/// 更新沒有完成的原因：換版前 DeskKit 又被開啟
pub const UPDATE_REASON_APP_RUNNING: &str =
    "更新途中 DeskKit 又被開啟，這次沒有變更任何檔案。請稍後再試。";
/// 資料超過快照上限：更新照常進行，但沒有還原用的資料備份
pub const UPDATE_REASON_SNAPSHOT_SKIPPED: &str = "資料超過 64 MB，這次沒有建立還原用的備份";
/// 還原舊版、但沒有換版前的資料快照（超過上限）：設定與版面沒有一起還原
pub const UPDATE_ROLLBACK_DATA_NOT_RESTORED: &str =
    "設定與版面沒有一起還原（資料超過 64 MB，沒有換版前的備份）";
/// 還原舊版、但寫回換版前的資料快照失敗：設定與版面維持目前的檔案
pub const UPDATE_ROLLBACK_DATA_RESTORE_FAILED: &str =
    "設定與版面沒能一起還原，目前的檔案保留在 DeskKit 資料夾";
/// 背景工作無法建立
pub const UPDATE_ERROR_NO_RESOURCES: &str = "系統資源不足。請關閉一些程式後再試。";
/// 背景工作意外中止
pub const UPDATE_ERROR_JOB_ABORTED: &str = "更新工作意外中止。請重新開啟 DeskKit 後再試。";
/// 新版自我檢查沒有通過
pub const UPDATE_ERROR_SELF_CHECK: &str =
    "新版本的自我檢查沒有通過，已停止更新。請稍後再試，或回報問題。";
/// 新版自我檢查逾時
pub const UPDATE_ERROR_SELF_CHECK_TIMEOUT: &str = "新版本的自我檢查逾時，已停止更新。請稍後再試。";
/// 更新程式無法啟動
pub const UPDATE_ERROR_UPDATER: &str = "無法啟動更新程式。請重新開啟 DeskKit 後再試。";
/// 檢查更新：還沒有正式版
pub const UPDATE_ERROR_NO_RELEASE: &str = "目前還沒有已發佈的正式版本。請稍後再檢查。";
/// 檢查更新：GitHub 限制查詢次數
pub const UPDATE_ERROR_RATE_LIMITED: &str = "GitHub 暫時限制查詢次數。請過一段時間再試。";
/// 檢查更新：伺服器錯誤（`{status}`）
pub const UPDATE_ERROR_SERVER: &str = "更新伺服器暫時無法使用（HTTP {status}）。請稍後再試。";
/// 版本資訊格式不符
pub const UPDATE_ERROR_BAD_INFO: &str = "無法取得正確的版本資訊，已停止更新。請稍後再試。";
/// 下載失敗
pub const UPDATE_ERROR_DOWNLOAD: &str = "下載失敗。請確認網路連線後再試。";
/// 安裝包內容不正確
pub const UPDATE_ERROR_BUNDLE: &str = "安裝包內容不正確或已損毀，已停止更新。請稍後再試。";
/// 無法寫入暫存資料夾
pub const UPDATE_ERROR_DISK: &str = "無法寫入暫存資料夾。請確認磁碟空間後再試。";
/// 「版本說明」文字按鈕
pub const UPDATE_BUTTON_NOTES: &str = "版本說明";
/// 「略過此版本」文字按鈕
pub const UPDATE_BUTTON_SKIP: &str = "略過此版本";
/// 下載中的「取消」按鈕
pub const UPDATE_BUTTON_CANCEL: &str = "取消";
/// 下載進度（MB，小數一位）
pub const UPDATE_PROGRESS: &str = "{done} / {total} MB";
/// 下載進度的剩餘時間（`{eta}`：「20 秒」「3 分鐘」，已平滑）
pub const UPDATE_PROGRESS_ETA: &str = " · 約剩 {eta}";
/// 下載完成、正在校驗與自我檢查
pub const UPDATE_VERIFYING: &str = "正在驗證…";
/// 剛更新完成的標題（`{version}` 為新版本）
pub const UPDATE_UPDATED_TITLE: &str = "已更新到 v{version}";
/// 剛更新完成的說明
pub const UPDATE_UPDATED_CAPTION: &str = "版面與設定都已保留";
/// 更新沒有完成時的文字按鈕：開啟日誌資料夾
pub const UPDATE_BUTTON_OPEN_LOGS: &str = "開啟日誌資料夾";
/// 更新沒有完成時的文字按鈕：回報問題（開啟儲存庫的新問題頁）
pub const UPDATE_BUTTON_REPORT: &str = "回報問題";
/// 已略過的版本（手動檢查時仍顯示）
pub const UPDATE_SKIPPED_CAPTION: &str = "已略過這個版本，不會再自動通知；仍可手動下載並安裝";
/// 換版重新啟動前的系統匣訊息
pub const UPDATE_RESTARTING_TITLE: &str = "DeskKit 正在更新";
/// 換版重新啟動前的系統匣訊息
pub const UPDATE_RESTARTING_BODY: &str = "馬上回來";
/// 已是最新版本時狀態列的標題
pub const UPDATE_LATEST_TITLE: &str = "DeskKit 已是最新版本";
/// 有新版時標題後的下載大小（「 · 48 MB」）
pub const UPDATE_SIZE_SUFFIX: &str = " · {size} MB";
/// 開發建置看到新版時的標題（不能在 DeskKit 裡安裝）
pub const UPDATE_DOWNLOADABLE_TITLE: &str = "v{version} 可供下載";
/// 開發建置的按鈕：開啟發行頁
pub const UPDATE_BUTTON_OPEN_DOWNLOADS: &str = "前往下載頁";
/// 已下載並校驗、等使用者同意重新啟動
pub const UPDATE_READY_TITLE: &str = "v{version} 已可安裝";
/// 已可安裝的說明
pub const UPDATE_READY_CAPTION: &str = "重新啟動 DeskKit 即可完成更新，版面與設定都會保留";
/// 使用者按了「稍後」之後的說明
pub const UPDATE_READY_DEFERRED_CAPTION: &str = "結束 DeskKit 時會自動安裝；也可以現在重新啟動";
/// 「重新啟動以更新」
pub const UPDATE_BUTTON_RESTART: &str = "重新啟動以更新";
/// 「稍後」
pub const UPDATE_BUTTON_LATER: &str = "稍後";
/// 已可安裝的系統匣通知標題
pub const UPDATE_READY_NOTIFY_TITLE: &str = "DeskKit v{version} 已可安裝";
/// 已可安裝的系統匣通知內文
pub const UPDATE_READY_NOTIFY_BODY: &str = "按一下開啟「軟體更新」，重新啟動即可完成更新。";
/// 磁碟空間不足以下載與解開更新
pub const UPDATE_ERROR_DISK_SPACE: &str = "磁碟空間不足（需要約 {need} MB）。請清出空間後再試。";
/// 系統匣選單：開啟管理中心的軟體更新
pub const TRAY_CHECK_UPDATES: &str = "檢查更新…";
/// 「自動檢查更新」開關。
pub const UPDATE_AUTO_CHECK_LABEL: &str = "自動檢查更新";
/// 「自動檢查更新」開關的說明。
pub const UPDATE_AUTO_CHECK_CAPTION: &str =
    "每天最多檢查一次，有新版本時在系統匣通知一次；不會自動安裝";
/// 裝了社群小工具時的每日檢查開關。
pub const STORE_AUTO_CHECK_LABEL: &str = "自動檢查社群小工具";
/// 「自動檢查社群小工具」開關的說明。
pub const STORE_AUTO_CHECK_CAPTION: &str =
    "裝了社群小工具時每天檢查一次更新與停用通知；不會自動安裝";
/// 自動檢查找到新版本時的系統匣通知標題。
pub const UPDATE_NOTIFY_TITLE: &str = "DeskKit 有新版本";
/// 自動檢查找到新版本時的系統匣通知內文（`{version}` 為新版本）。
pub const UPDATE_NOTIFY_BODY: &str = "v{version} 已推出，可在管理中心「系統」下載並安裝。";
/// 更新失敗並已還原時的系統匣通知標題。
pub const UPDATE_ROLLED_BACK_NOTIFY_TITLE: &str = "DeskKit 更新沒有完成";

// ---- `.dkwidget` 單檔套件（`FP-33`）----

/// 「安裝套件檔…」按鈕（在「選擇資料夾…」旁）。
pub const LABEL_INSTALL_PACKAGE_FILE: &str = "安裝套件檔…";
/// 「安裝小工具」列的說明。
pub const INSTALL_PACKAGE_CAPTION: &str = "選擇 .dkwidget 套件檔或資料夾，也可直接拖進這個視窗";
/// 一次拖進多個檔案（`{name}`：實際開啟的檔名）
pub const INSTALL_ONLY_ONE_PACKAGE: &str = "一次只能安裝一個套件，已開啟「{name}」";
/// 背景解開 `.dkwidget` 時的進度說明（`FP-33`）
pub const PACKAGE_FILE_STAGING: &str = "正在解開套件檔…";
/// 從網路位置（UNC、WebDAV）安裝套件檔
pub const PACKAGE_FILE_NETWORK_PATH: &str =
    "無法從網路位置安裝套件檔。請先把 .dkwidget 複製到這台電腦（例如「下載」資料夾）後再安裝。";
/// `.dkwidget` 錯誤：副檔名不對
pub const PACKAGE_FILE_WRONG_TYPE: &str =
    "只能安裝副檔名為 .dkwidget 的套件檔。請向作者索取 .dkwidget 檔，或改用「選擇資料夾…」。";
/// `.dkwidget` 錯誤：無法建立暫存資料夾
pub const PACKAGE_FILE_NO_STAGING: &str = "無法建立暫存資料夾。請確認磁碟空間後再試。";
/// `.dkwidget` 錯誤：太大或內容過多
pub const PACKAGE_FILE_TOO_LARGE: &str =
    "套件檔太大或內容過多，為了安全已拒絕安裝。請向作者確認檔案是否正確。";
/// `.dkwidget` 錯誤：不安全的路徑或連結
pub const PACKAGE_FILE_UNSAFE: &str =
    "套件檔內含不安全的路徑或連結，為了安全已拒絕安裝。請只安裝來源可信的套件。";
/// `.dkwidget` 錯誤：解壓縮時磁碟錯誤
pub const PACKAGE_FILE_IO: &str = "無法解開套件檔。請確認磁碟空間與權限後再試。";
/// `.dkwidget` 錯誤：損毀或不是 zip
pub const PACKAGE_FILE_CORRUPT: &str =
    "這不是有效的 .dkwidget 套件檔（檔案可能已損毀）。請重新下載後再試。";
/// `.dkwidget` 錯誤：含有多餘的檔案（`{name}`）
pub const PACKAGE_FILE_EXTRA: &str = "套件檔只能包含 manifest.toml 與 widget.wasm，卻含有「{name}」。請向作者索取以 wgt pack-dkwidget 產生的套件檔。";
/// `.dkwidget` 錯誤：缺少檔案
pub const PACKAGE_FILE_MISSING: &str =
    "套件檔缺少 manifest.toml 或 widget.wasm。請向作者索取完整的套件檔。";
/// `.dkwidget` 錯誤：找不到檔案（`{path}`）
pub const PACKAGE_FILE_NOT_FOUND: &str =
    "找不到 .dkwidget 套件檔：{path}。請確認檔案仍在原處後再試。";

// ── 正式版的安裝工具（`wgt.exe`） ──

/// 找不到或無法執行安裝工具。
pub const WGT_MISSING: &str =
    "找不到或無法執行安裝工具 wgt.exe，沒有變更任何小工具。請重新安裝 DeskKit 後再試一次。";
/// 安裝工具沒有說明原因就失敗。
pub const WGT_FAILED: &str =
    "安裝工具回報失敗，沒有變更任何小工具。請到「系統」開啟日誌資料夾查看細節。";
/// 安裝工具太久沒有結束，已停止它。
pub const WGT_TOO_SLOW: &str =
    "在這台電腦上準備小工具花了太久，已經停止，沒有變更任何小工具。請稍後再試一次。";

// ── 社群小工具 ──

/// 安裝失敗：連不上。
pub const STORE_FAIL_OFFLINE: &str = "無法連線，沒有安裝。";
/// 安裝失敗：大小或雜湊與清單不同。
pub const STORE_FAIL_MISMATCH: &str = "下載的內容與清單不符，沒有安裝。";
/// 安裝失敗：伺服器錯誤。
pub const STORE_FAIL_SERVER: &str = "GitHub 暫時無法提供檔案，沒有安裝。";
/// 安裝失敗：磁碟。
pub const STORE_FAIL_DISK: &str = "無法寫入磁碟，沒有安裝。請確認磁碟空間。";
/// 安裝失敗：背景工作無法開始或中止。
pub const STORE_FAIL_BUSY: &str = "系統資源不足，沒有安裝。請稍後再試。";
/// 安裝失敗：這個版本在同意之後被撤銷。
pub const STORE_FAIL_REVOKED: &str = "倉庫已停用這個版本，沒有安裝。";
/// 撤銷沒有寫原因時的說明。
pub const STORE_REVOKED_NO_REASON: &str = "沒有說明原因";

// ── 小對話框與卡片右鍵選單 ──

/// 小工具沒有指定時，輸入框的確認按鈕。
pub const PROMPT_CONFIRM_DEFAULT: &str = "確定";

// ── 鬧鐘 ──

/// 鬧鐘通知上的按鈕：幾分鐘後再響一次。
pub const ALARM_SNOOZE: &str = "稍後提醒";
/// 鬧鐘通知上的按鈕：停止響鈴。
pub const ALARM_DISMISS: &str = "關閉";
/// 沒有標籤的鬧鐘通知內文。
pub const ALARM_NO_LABEL: &str = "時間到了";
/// 同時到期的多則提醒合成一則時的標題（`{count}`）。
pub const REMINDERS_TITLE: &str = "{count} 個提醒";
/// 通知內文放不下全部時的結尾（`{count}` = 全部幾個）。
pub const NOTIFY_MORE: &str = "…等 {count} 個";
/// 保存的提醒文字讀不出來時的標題。
pub const REMINDER_FALLBACK_TITLE: &str = "提醒";
/// 遊戲結束後的通知標題（`{count}`）。
pub const ALARM_HELD_TITLE: &str = "玩遊戲時有 {count} 個鬧鐘沒有響";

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
