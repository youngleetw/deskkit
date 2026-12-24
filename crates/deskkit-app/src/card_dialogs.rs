//! 由桌面卡片與系統匣開啟的文字輸入框：開啟、等待輸入與套用結果。主迴圈與管理中心開啟時的
//! `DesktopTick` 共用。
//!
//! 輸入框在自己的執行緒上顯示（[`deskkit_desktop::text_dialog`]），桌面照常更新，所以送出時桌面可能已經改變：
//!
//! - 小工具已移除：輸入框跟著關閉，內容不套用；
//! - 小工具在堆疊中被換走：先換回它，掛載後才套用；
//! - 已經有輸入框開著：把它帶到前景，不再開第二個。
//!
//! 小工具在處理點擊的途中被借用著，所以點擊只以 [`request`] 登記，下一輪由 [`CardDialogs::poll`] 開啟。

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::{Mutex, PoisonError, mpsc};

use deskkit_common::{PromptKind, WidgetActionDecl, WidgetManifest};
use deskkit_connect::LiveUpdate;
use deskkit_desktop::text_dialog::{
    OpenTextDialog, TextDialogKind, TextDialogPoll, open_text_dialog,
};
use deskkit_desktop::{LaunchValidator, PersistedLayout, is_system_light_theme};

use super::{
    ActiveWidget, ManagerActionTrigger, StackRequest, dispatch_host_actions,
    dispatch_manager_actions, launcher_host, scenes, smart_stack,
};

/// 輸入的文字要交給誰。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DialogTarget {
    /// 便條的新增待辦（實例鍵）
    Note(String),
    /// 啟動器的新增項目（實例鍵）
    Launcher(String),
    /// 小工具自己的動作（實例鍵, 動作 ID）：文字以 `on_action(id, Some(文字))` 送回
    Action(String, String),
    /// 把目前桌面存成情境的名稱
    SceneName,
}

impl DialogTarget {
    fn widget(&self) -> Option<&str> {
        match self {
            Self::Note(key) | Self::Launcher(key) | Self::Action(key, _) => Some(key),
            Self::SceneName => None,
        }
    }

    /// 對象還在桌面上（包含在堆疊中被蓋住的）。
    fn exists(&self, persisted: &PersistedLayout) -> bool {
        self.widget()
            .is_none_or(|key| persisted.enabled_widgets.iter().any(|k| k == key))
    }
}

/// 點擊卡片時登記的要求。
struct DialogRequest {
    target: DialogTarget,
    kind: TextDialogKind,
}

static REQUEST: Mutex<Option<DialogRequest>> = Mutex::new(None);

fn request(target: DialogTarget, kind: TextDialogKind) {
    *REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = Some(DialogRequest { target, kind });
    // 主迴圈可能沒有其他期限：確保下一輪立即開始
    deskkit_desktop::runtime_loop::wake_ui_thread();
}

/// 便條卡片上的「+」。
pub(super) fn request_note(widget: &ActiveWidget) {
    let card = widget.window.hwnd().0 as isize;
    request(
        DialogTarget::Note(widget.id().to_string()),
        TextDialogKind::Note { card },
    );
}

/// 啟動器卡片上的「+」。
pub(super) fn request_launch_target(widget: &ActiveWidget, validator: LaunchValidator) {
    request(
        DialogTarget::Launcher(widget.id().to_string()),
        TextDialogKind::LaunchTarget { validator },
    );
}

/// 小工具的動作要先輸入文字（右鍵選單，或小工具以 `card/prompt` 要求）。標題、提示字、按鈕與檢查方式
/// 取自 manifest。
pub(super) fn request_action(widget: &ActiveWidget, action: &WidgetActionDecl, initial: String) {
    request(
        DialogTarget::Action(widget.id().to_string(), action.id.clone()),
        TextDialogKind::Text {
            card: widget.window.hwnd().0 as isize,
            title: action.prompt_heading().to_string(),
            placeholder: action.prompt_placeholder.clone(),
            check: action.prompt_kind,
            initial,
            confirm: action.effective_prompt_confirm().to_string(),
        },
    );
}

/// 小工具在卡片上請宿主開輸入框（`card/prompt`）；不是這個動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub(super) fn handle_prompt(widget: &ActiveWidget, action_path: &str) -> bool {
    let Some(prompt) = deskkit_common::host_actions::parse_card_prompt(action_path) else {
        return false;
    };
    if let Some(action) = prompt_action(&widget.pkg.manifest, &prompt.action) {
        request_action(widget, action, prompt.initial);
    } else {
        tracing::warn!(
            widget_id = widget.id(),
            "card/prompt 指定的動作不存在，或沒有宣告 prompt_text"
        );
    }
    true
}

/// manifest 中可以帶文字的動作。
fn prompt_action<'a>(manifest: &'a WidgetManifest, id: &str) -> Option<&'a WidgetActionDecl> {
    manifest
        .actions
        .iter()
        .find(|a| a.prompt_text && a.id == id)
}

/// 已送出、等小工具掛載的文字。
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    target: DialogTarget,
    text: String,
    /// 已經要求堆疊換回這個成員（只要求一次；換不回來時留著等它掛載）
    asked: bool,
}

/// 套用結果時會用到的東西。
pub(super) struct DialogTargets<'a> {
    pub widgets: &'a mut [ActiveWidget],
    pub persisted: &'a PersistedLayout,
    pub scenes: &'a mut scenes::SceneHost,
    pub configs_dir: &'a Path,
    pub weather_tx: &'a mpsc::Sender<LiveUpdate>,
}

/// 套用之後呼叫端要接著做的事。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct DialogEffect {
    /// 小工具的設定改變了：開著的管理中心要重新索取
    pub config_changed: bool,
    pub refresh_telemetry: bool,
}

/// 目前開著的輸入框（最多一個），以及還沒套用的內容。
#[derive(Default)]
pub(super) struct CardDialogs {
    session: Option<(DialogTarget, OpenTextDialog)>,
    answers: Vec<Answer>,
}

impl CardDialogs {
    /// 「將目前桌面儲存為情境…」。
    pub(super) fn ask_scene_name(&mut self, default_name: String, dark: bool) {
        self.open(
            DialogTarget::SceneName,
            |kind| open_text_dialog(kind, dark),
            TextDialogKind::Text {
                card: 0,
                placeholder: String::new(),
                check: PromptKind::Text,
                title: deskkit_common::ui_copy::SCENE_NAME_PROMPT_TITLE.to_string(),
                initial: default_name,
                confirm: deskkit_common::ui_copy::SCENE_NAME_CONFIRM.to_string(),
            },
        );
    }

    fn open(
        &mut self,
        target: DialogTarget,
        show: impl FnOnce(TextDialogKind) -> Option<OpenTextDialog>,
        kind: TextDialogKind,
    ) {
        if let Some((_, open)) = &self.session {
            open.focus();
            return;
        }
        self.session = show(kind).map(|dialog| (target, dialog));
    }

    /// 對象已移除的不再等；輸入框關閉時收下文字。
    fn collect(&mut self, persisted: &PersistedLayout) {
        // 移除 `OpenTextDialog` 即關閉視窗
        self.session
            .take_if(|(target, _)| !target.exists(persisted));
        self.answers.retain(|a| a.target.exists(persisted));
        let Some((_, dialog)) = &self.session else {
            return;
        };
        let TextDialogPoll::Closed(text) = dialog.poll() else {
            return;
        };
        if let (Some((target, _)), Some(text)) = (self.session.take(), text) {
            self.answers.push(Answer {
                target,
                text,
                asked: false,
            });
        }
    }

    /// 取出現在可以套用的內容；`mounted` 為目前掛載在桌面上的實例。
    /// 對象被堆疊蓋住時留著，並以第二個值回傳要換回來的成員。
    fn take_ready(&mut self, mounted: impl Fn(&str) -> bool) -> (Vec<Answer>, Vec<String>) {
        let (ready, waiting) = std::mem::take(&mut self.answers)
            .into_iter()
            .partition(|a| a.target.widget().is_none_or(&mounted));
        self.answers = waiting;
        let wanted = self
            .answers
            .iter_mut()
            .filter_map(|a| {
                let asked = std::mem::replace(&mut a.asked, true);
                a.target.widget().filter(|_| !asked).map(str::to_string)
            })
            .collect();
        (ready, wanted)
    }

    /// 開啟剛登記的輸入框，並套用已送出的內容；每一輪呼叫一次，不等待。
    pub(super) fn poll(&mut self, t: &mut DialogTargets<'_>) -> DialogEffect {
        let requested = REQUEST
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(DialogRequest { target, kind }) = requested {
            let dark = !is_system_light_theme();
            self.open(target, |kind| open_text_dialog(kind, dark), kind);
        }
        self.collect(t.persisted);
        let (ready, wanted) = self.take_ready(|key| t.widgets.iter().any(|w| w.id() == key));
        for key in wanted {
            show_stack_member(t.widgets, t.persisted, key);
        }
        let mut effect = DialogEffect::default();
        for Answer { target, text, .. } in ready {
            match target {
                DialogTarget::SceneName => t
                    .scenes
                    .enqueue_from_tray(deskkit_render::ManagerSceneCommand::Add { name: text }),
                DialogTarget::Note(key) => {
                    if let Some(w) = t.widgets.iter_mut().find(|w| w.id() == key) {
                        effect.refresh_telemetry |= add_note(w, &text, t.configs_dir, t.weather_tx);
                        effect.config_changed = true;
                    }
                }
                DialogTarget::Action(widget_id, action_id) => {
                    let trigger = ManagerActionTrigger {
                        widget_id,
                        action_id,
                        payload: Some(text),
                    };
                    effect.refresh_telemetry |= dispatch_manager_actions(
                        t.widgets,
                        &[trigger],
                        t.configs_dir,
                        Some(t.weather_tx),
                    );
                    effect.config_changed = true;
                }
                DialogTarget::Launcher(key) => {
                    if let Some(w) = t.widgets.iter_mut().find(|w| w.id() == key) {
                        launcher_host::add_vetted_item(w, text, t.configs_dir);
                        effect.config_changed = true;
                    }
                }
            }
        }
        effect
    }
}

/// 請堆疊換回 `key`。
fn show_stack_member(widgets: &mut [ActiveWidget], persisted: &PersistedLayout, key: String) {
    let Some(members) = smart_stack::stack_index_of(&persisted.smart_stacks, &key)
        .map(|i| &persisted.smart_stacks[i].widget_ids)
    else {
        return;
    };
    if let Some(shown) = widgets
        .iter_mut()
        .find(|w| members.iter().any(|m| m == w.id()))
    {
        shown.stack.request = Some(StackRequest::Show(key));
    }
}

/// 把一筆待辦交給便條；回傳是否需要刷新遙測。
fn add_note(
    widget: &mut ActiveWidget,
    text: &str,
    configs_dir: &Path,
    weather_tx: &mpsc::Sender<LiveUpdate>,
) -> bool {
    if widget
        .sandbox
        .on_action("add_item", Some(text))
        .is_ok_and(|(dirty, _)| dirty)
    {
        widget.dirty = true;
    }
    let follow_up = widget.sandbox.take_host_actions();
    dispatch_host_actions(widget, &follow_up, configs_dir, Some(weather_tx))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "com.deskkit.notes";
    const NONE: [Answer; 0] = [];

    fn desk(enabled: &[&str]) -> PersistedLayout {
        PersistedLayout {
            enabled_widgets: enabled.iter().map(|k| (*k).to_string()).collect(),
            ..PersistedLayout::default()
        }
    }

    /// 開一個不顯示視窗的輸入框；傳回模擬使用者送出的傳送端。
    fn open(
        dialogs: &mut CardDialogs,
        target: DialogTarget,
    ) -> Option<mpsc::Sender<Option<String>>> {
        let mut sender = None;
        dialogs.open(
            target,
            |_| {
                let (tx, dialog) = OpenTextDialog::scripted();
                sender = Some(tx);
                Some(dialog)
            },
            TextDialogKind::Note { card: 0 },
        );
        sender
    }

    fn note() -> DialogTarget {
        DialogTarget::Note(NOTE.to_string())
    }

    #[test]
    fn the_text_is_delivered_once_after_the_dialog_closes() {
        let desk = desk(&[NOTE]);
        let mut dialogs = CardDialogs::default();
        let tx = open(&mut dialogs, note()).expect("opened");
        // 還在輸入：不等待，每一輪都立即返回
        dialogs.collect(&desk);
        assert_eq!(dialogs.take_ready(|_| true).0, NONE);
        assert!(dialogs.session.is_some());

        tx.send(Some("買牛奶".to_string())).expect("send");
        dialogs.collect(&desk);
        assert!(dialogs.session.is_none());
        let (ready, wanted) = dialogs.take_ready(|_| true);
        assert_eq!(ready.len(), 1);
        assert_eq!(
            (&ready[0].target, ready[0].text.as_str()),
            (&note(), "買牛奶")
        );
        assert_eq!(wanted, Vec::<String>::new());
        dialogs.collect(&desk);
        assert_eq!(dialogs.take_ready(|_| true).0, NONE);

        // 取消：沒有內容，也可以再開
        let tx = open(&mut dialogs, note()).expect("opened again");
        tx.send(None).expect("send");
        dialogs.collect(&desk);
        assert!(dialogs.session.is_none() && dialogs.answers.is_empty());
    }

    #[test]
    fn a_removed_widget_closes_its_dialog_and_drops_the_text() {
        let mut dialogs = CardDialogs::default();
        let tx = open(&mut dialogs, note()).expect("opened");
        // 輸入框開著時在桌面或管理中心移除了它
        dialogs.collect(&desk(&["com.deskkit.time"]));
        assert!(dialogs.session.is_none());
        assert!(tx.send(Some("太晚了".to_string())).is_err());

        // 已送出、還在等它換回來時移除：同樣不套用
        let tx = open(&mut dialogs, note()).expect("opened");
        tx.send(Some("x".to_string())).expect("send");
        dialogs.collect(&desk(&[NOTE]));
        let _ = dialogs.take_ready(|_| false);
        assert_eq!(dialogs.answers.len(), 1);
        dialogs.collect(&desk(&[]));
        assert_eq!(dialogs.answers, NONE);

        // 情境名稱不屬於任何小工具
        let _tx = open(&mut dialogs, DialogTarget::SceneName).expect("opened");
        dialogs.collect(&desk(&[]));
        assert!(dialogs.session.is_some());
    }

    #[test]
    fn a_member_rotated_away_is_brought_back_before_the_text_is_used() {
        let desk = desk(&[NOTE]);
        let mut dialogs = CardDialogs::default();
        let tx = open(&mut dialogs, note()).expect("opened");
        tx.send(Some("x".to_string())).expect("send");
        dialogs.collect(&desk);
        let (ready, wanted) = dialogs.take_ready(|_| false);
        assert_eq!(ready, NONE);
        assert_eq!(wanted, [NOTE]);
        // 只要求一次，不會每一輪都催堆疊
        assert_eq!(dialogs.take_ready(|_| false).1, Vec::<String>::new());
        assert_eq!(dialogs.take_ready(|key| key == NOTE).0.len(), 1);
    }

    #[test]
    fn only_actions_that_take_text_can_be_prompted_for() {
        let manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.prompt"
name = "P"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
[permissions]
host_actions = ["card.prompt"]
[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
[[actions]]
id = "set_time"
label = "設定時間…"
prompt_text = true
[[actions]]
id = "reset"
label = "重設"
"#,
        )
        .expect("valid");
        assert!(prompt_action(&manifest, "set_time").is_some());
        assert!(prompt_action(&manifest, "reset").is_none());
        assert!(prompt_action(&manifest, "missing").is_none());

        // 結果跟著實例走：卡片移除後不套用
        let target = DialogTarget::Action(NOTE.to_string(), "set_time".to_string());
        assert!(target.exists(&desk(&[NOTE])));
        assert!(!target.exists(&desk(&[])));
    }

    #[test]
    fn a_second_request_keeps_the_open_dialog() {
        let mut dialogs = CardDialogs::default();
        let _tx = open(&mut dialogs, note()).expect("opened");
        assert!(open(&mut dialogs, DialogTarget::SceneName).is_none());
        assert!(matches!(&dialogs.session, Some((t, _)) if *t == note()));
    }
}
