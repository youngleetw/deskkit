//! 管理中心以外的小對話框（加入啟動器、新增待辦、情境名稱、卡片要求的文字輸入），以及管理中心自己的文字
//! 輸入框：同一種面板。
//!
//! - [`model`]：狀態、版面與檢查時機（純邏輯）；
//! - [`paint`]：以管理中心相同的顏色、字型與按鈕畫出面板；
//! - [`window`]：透明的小視窗。文字欄位是真的 `EDIT`（輸入法、選取、游標交給系統），按鈕背後各有一個看不見的
//!   `BUTTON`（鍵盤焦點與螢幕閱讀器用系統自己的實作）。
//!
//! [`open_sheet`] 在專用執行緒上顯示並立即返回，桌面照常更新；[`show_sheet`] 以管理中心為擁有者，等到使用者
//! 完成才返回（期間由管理中心以計時器推進桌面）。

mod model;
mod paint;
mod window;

use std::path::PathBuf;
use std::sync::Arc;

use deskkit_common::category::MAX_CATEGORY_NAME_CHARS;
use deskkit_common::launcher::MAX_TARGET_CHARS;
use deskkit_common::{PromptKind, ThemeMode, WidgetActionDecl, time_text, ui_copy};

pub use window::{OpenSheet, SheetPoll, open_sheet};
pub(super) use window::{dismiss_popup, show_sheet};

use crate::TileImage;

/// 檢查輸入的文字：`None` 表示可以送出，否則為要顯示的說明。必須立即返回。
pub type SheetCheck = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// 在背景執行緒檢查啟動器目標並取得圖示；`Err` 為要顯示的原因。
pub type TargetInspect = Arc<dyn Fn(&str) -> Result<Option<TileImage>, String> + Send + Sync>;
/// 開啟系統的選擇視窗：(擁有者, 選資料夾)。
pub type TargetPicker = Arc<dyn Fn(isize, bool) -> Option<PathBuf> + Send + Sync>;

/// 一個對話框的內容。
#[derive(Clone)]
pub struct SheetRequest {
    /// 標題
    pub title: String,
    /// 欄位空白時的提示字
    pub placeholder: String,
    /// 預填文字（全選）
    pub initial: String,
    /// 主要按鈕
    pub confirm: String,
    /// 欄位的長度上限
    pub max_chars: usize,
    /// 送出前的檢查；停止打字一會兒後也會執行
    pub check: Option<SheetCheck>,
    /// 「加入啟動器」多出來的部分
    pub launcher: Option<LauncherSheet>,
    /// DeskKit 目前的主題
    pub theme: ThemeMode,
}

/// 待辦與一般文字的長度上限。
const MAX_TEXT_CHARS: usize = 200;
/// 情境名稱的長度上限（與情境檔相同）。
const MAX_SCENE_NAME_CHARS: usize = 24;
/// 時長、時刻的長度上限。
const MAX_TIME_CHARS: usize = 16;

impl SheetRequest {
    fn new(title: impl Into<String>, confirm: &str, max_chars: usize, theme: ThemeMode) -> Self {
        Self {
            title: title.into(),
            placeholder: String::new(),
            initial: String::new(),
            confirm: confirm.to_string(),
            max_chars,
            check: None,
            launcher: None,
            theme,
        }
    }

    /// 新增待辦。
    #[must_use]
    pub fn todo(theme: ThemeMode) -> Self {
        Self {
            placeholder: ui_copy::NOTE_ADD_PLACEHOLDER.to_string(),
            ..Self::new(
                ui_copy::NOTE_ADD_TITLE,
                ui_copy::NOTE_ADD_CONFIRM,
                MAX_TEXT_CHARS,
                theme,
            )
        }
    }

    /// 加入啟動器。
    #[must_use]
    pub fn launcher(launcher: LauncherSheet, theme: ThemeMode) -> Self {
        Self {
            placeholder: ui_copy::LAUNCHER_ADD_PLACEHOLDER.to_string(),
            launcher: Some(launcher),
            ..Self::new(
                ui_copy::LAUNCHER_ADD_TITLE,
                ui_copy::LAUNCHER_ADD_CONFIRM,
                MAX_TARGET_CHARS,
                theme,
            )
        }
    }

    /// 情境名稱；`taken` 為已經用掉的名稱（不分大小寫）。
    #[must_use]
    pub fn scene_name(initial: String, taken: &[&str], theme: ThemeMode) -> Self {
        let taken: Vec<String> = taken.iter().map(|n| n.to_lowercase()).collect();
        Self {
            initial,
            placeholder: ui_copy::SCENE_NAME_PLACEHOLDER.to_string(),
            check: Some(Arc::new(move |name| {
                taken
                    .contains(&name.to_lowercase())
                    .then(|| ui_copy::SCENE_NAME_TAKEN.to_string())
            })),
            ..Self::new(
                ui_copy::SCENE_NAME_PROMPT_TITLE,
                ui_copy::SCENE_NAME_CONFIRM,
                MAX_SCENE_NAME_CHARS,
                theme,
            )
        }
    }

    /// 小工具要輸入文字的動作：標題、提示字、按鈕與檢查方式取自 manifest。
    #[must_use]
    pub fn action(action: &WidgetActionDecl, initial: String, theme: ThemeMode) -> Self {
        let kind = action.prompt_kind;
        let max_chars = match kind {
            PromptKind::Text => MAX_TEXT_CHARS,
            PromptKind::Duration => MAX_TIME_CHARS,
            PromptKind::Clock => MAX_TIME_CHARS + time_text::MAX_CLOCK_LABEL_CHARS,
        };
        Self {
            initial,
            placeholder: action.prompt_placeholder.clone(),
            check: Some(Arc::new(move |text| kind.problem(text).map(str::to_string))),
            ..Self::new(
                action.prompt_heading(),
                action.effective_prompt_confirm(),
                max_chars,
                theme,
            )
        }
    }

    /// 小工具類別的名稱；`check` 回傳不能使用的原因。
    pub(super) fn category(
        title: &str,
        confirm: &str,
        initial: String,
        check: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        theme: ThemeMode,
    ) -> Self {
        Self {
            initial,
            check: Some(Arc::new(check)),
            ..Self::new(title, confirm, MAX_CATEGORY_NAME_CHARS, theme)
        }
    }
}

/// 「加入啟動器」：名稱欄、圖示預覽與選擇檔案、資料夾。
#[derive(Clone)]
pub struct LauncherSheet {
    /// 已經沒有空位：照樣開啟，說明原因，不能加入
    pub full: bool,
    /// 背景檢查與圖示
    pub inspect: TargetInspect,
    /// 系統的選擇視窗
    pub pick: TargetPicker,
}
