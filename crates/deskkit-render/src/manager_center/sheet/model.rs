//! 對話框的狀態、版面與檢查時機（純邏輯，時間由呼叫端傳入）。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::launcher::{self, LABEL_SEPARATOR, MAX_LABEL_CHARS, TargetKind};
use deskkit_common::ui_copy;

use super::SheetRequest;
use crate::TileImage;
use crate::focus::FocusRect;

/// 一般對話框與「加入啟動器」的寬度（DIP）。
const WIDTH: f32 = 360.0;
const LAUNCHER_WIDTH: f32 = 440.0;
const PAD_X: f32 = 22.0;
const TITLE_TOP: f32 = 20.0;
const TITLE_H: f32 = 20.0;
const FIELD_TOP: f32 = 54.0;
const FIELD_H: f32 = 30.0;
const MESSAGE_TOP: f32 = 90.0;
const MESSAGE_H: f32 = 16.0;
/// 名稱與圖示那一列（只有「加入啟動器」）
const NAME_TOP: f32 = 116.0;
const ICON: f32 = 28.0;
const BUTTON_H: f32 = 24.0;
const BUTTON_MIN_W: f32 = 76.0;
const BUTTON_GAP: f32 = 10.0;
const SIDE_BUTTON_GAP: f32 = 8.0;
const PAD_BOTTOM: f32 = 18.0;

/// 停止打字多久後開始檢查（圖示預覽）。
const INSPECT_AFTER: Duration = Duration::from_millis(300);
/// 停止打字多久後才顯示問題：打到一半不跳紅字。
const COMPLAIN_AFTER: Duration = Duration::from_millis(500);

/// 可以取得焦點的項目，依 Tab 順序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Field,
    Name,
    Browse,
    Folder,
    Cancel,
    Confirm,
}

impl Control {
    pub(super) const BUTTONS: [Self; 4] = [Self::Browse, Self::Folder, Self::Cancel, Self::Confirm];
    const ORDER: [Self; 6] = [
        Self::Field,
        Self::Name,
        Self::Browse,
        Self::Folder,
        Self::Cancel,
        Self::Confirm,
    ];

    const fn launcher_only(self) -> bool {
        matches!(self, Self::Name | Self::Browse | Self::Folder)
    }
}

/// 面板內每一塊的位置（DIP，左上角為面板的左上角）。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub title: FocusRect,
    pub field: FocusRect,
    pub message: FocusRect,
    /// 圖示預覽與名稱欄
    pub name: Option<(FocusRect, FocusRect)>,
    pub buttons: Vec<(Control, FocusRect)>,
}

impl Layout {
    /// `label_widths` 為 [`Control::BUTTONS`] 各按鈕的文字寬度。
    pub(super) fn new(launcher: bool, label_widths: [f32; 4]) -> Self {
        let width = if launcher { LAUNCHER_WIDTH } else { WIDTH };
        let right = width - PAD_X;
        let line = |top: f32, h: f32| FocusRect::new(PAD_X, top, right, top + h);
        let name = launcher.then(|| {
            let icon_top = NAME_TOP + (FIELD_H - ICON) * 0.5;
            (
                FocusRect::new(PAD_X, icon_top, PAD_X + ICON, icon_top + ICON),
                FocusRect::new(PAD_X + ICON + 10.0, NAME_TOP, right, NAME_TOP + FIELD_H),
            )
        });
        let buttons_top = if launcher {
            NAME_TOP + FIELD_H + 18.0
        } else {
            MESSAGE_TOP + MESSAGE_H + 16.0
        };
        let [browse_w, folder_w, cancel_w, confirm_w] =
            label_widths.map(|w| (w + 24.0).ceil().max(BUTTON_MIN_W));
        let button =
            |left: f32, w: f32| FocusRect::new(left, buttons_top, left + w, buttons_top + BUTTON_H);
        let mut buttons = Vec::with_capacity(4);
        if launcher {
            buttons.push((Control::Browse, button(PAD_X, browse_w)));
            let folder_left = PAD_X + browse_w + SIDE_BUTTON_GAP;
            buttons.push((Control::Folder, button(folder_left, folder_w)));
        }
        let confirm_left = right - confirm_w;
        let cancel_left = confirm_left - BUTTON_GAP - cancel_w;
        buttons.push((Control::Cancel, button(cancel_left, cancel_w)));
        buttons.push((Control::Confirm, button(confirm_left, confirm_w)));
        Self {
            width,
            height: buttons_top + BUTTON_H + PAD_BOTTOM,
            title: line(TITLE_TOP, TITLE_H),
            field: line(FIELD_TOP, FIELD_H),
            message: line(MESSAGE_TOP, MESSAGE_H),
            name,
            buttons,
        }
    }

    /// 在 `(x, y)` 的按鈕。
    pub(super) fn button_at(&self, x: f32, y: f32) -> Option<Control> {
        self.buttons
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(c, _)| *c)
    }
}

/// 螢幕座標的矩形（實體像素；左邊或上面的螢幕為負數）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// 面板左上角：置中在 `anchor` 上，再推回工作區；工作區比面板小時貼齊左上角。
pub(super) fn place(anchor: PxRect, work: PxRect, (w, h): (i32, i32)) -> (i32, i32) {
    let axis = |a0: i32, a1: i32, w0: i32, w1: i32, size: i32| {
        let centred = a0 + (a1 - a0 - size).div_euclid(2);
        centred.min(w1 - size).max(w0)
    };
    (
        axis(anchor.left, anchor.right, work.left, work.right, w),
        axis(anchor.top, anchor.bottom, work.top, work.bottom, h),
    )
}

/// 欄位下方的一行字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Message {
    None,
    Hint(String),
    Error(String),
}

impl Message {
    pub(super) fn text(&self) -> &str {
        match self {
            Self::None => "",
            Self::Hint(t) | Self::Error(t) => t,
        }
    }
}

/// 視窗要接著做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Effect {
    /// 把自動名稱寫進名稱欄
    SetName(String),
    /// 焦點回到欄位並全選
    SelectField,
    /// 在背景檢查這段文字，結果附上編號送回 [`Model::inspected`]
    Inspect(u64, String),
    /// 完成
    Submit(String),
}

/// 啟動器目標的檢查進度（只看目前這段文字）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Progress {
    /// 還沒開始（等停止打字，或欄位是空的）
    Idle,
    Running,
    Passed,
    /// 有問題；還沒到顯示的時間時先留著
    Failed(String),
}

/// 對話框的狀態。
pub(super) struct Model {
    pub request: SheetRequest,
    pub text: String,
    pub name: String,
    pub icon: Option<TileImage>,
    pub message: Message,
    pub focus: Control,
    /// 以鍵盤移動過焦點：畫出焦點外框
    pub ring: bool,
    pub hover: Option<Control>,
    pub pressed: Option<Control>,
    /// 名稱欄的內容是自動帶出的（跟著欄位改變）
    auto_name: bool,
    /// 目標的種類（還讀不懂時為 `None`）
    pub kind: Option<TargetKind>,
    progress: Progress,
    /// 目前這段文字的編號：較舊的檢查結果不採用
    generation: u64,
    edited: Option<Instant>,
    submitting: bool,
}

impl Model {
    pub(super) fn new(request: SheetRequest) -> Self {
        let mut model = Self {
            text: request.initial.clone(),
            request,
            name: String::new(),
            icon: None,
            message: Message::None,
            focus: Control::Field,
            ring: false,
            hover: None,
            pressed: None,
            auto_name: true,
            kind: None,
            progress: Progress::Idle,
            generation: 0,
            edited: None,
            submitting: false,
        };
        model.message = model.resting_message();
        model
    }

    pub(super) const fn is_launcher(&self) -> bool {
        self.request.launcher.is_some()
    }

    fn is_full(&self) -> bool {
        self.request.launcher.as_ref().is_some_and(|l| l.full)
    }

    /// 沒有錯誤時的那一行：啟動器寫出讀到的是什麼，其他對話框留白。
    fn resting_message(&self) -> Message {
        if self.is_full() {
            return Message::Error(ui_copy::LAUNCHER_FULL.to_string());
        }
        if !self.is_launcher() {
            return Message::None;
        }
        let hint = match self.kind {
            _ if self.text.trim().is_empty() => ui_copy::LAUNCHER_ADD_HINT,
            Some(TargetKind::Web) => ui_copy::LAUNCHER_KIND_WEB,
            Some(TargetKind::Mail) => ui_copy::LAUNCHER_KIND_MAIL,
            Some(TargetKind::Folder) => ui_copy::LAUNCHER_KIND_FOLDER,
            Some(TargetKind::App) => ui_copy::LAUNCHER_KIND_APP,
            Some(TargetKind::Document) => ui_copy::LAUNCHER_KIND_FILE,
            None => return Message::None,
        };
        Message::Hint(hint.to_string())
    }

    /// 主要按鈕現在能不能按。
    pub(super) fn can_confirm(&self) -> bool {
        !self.text.trim().is_empty()
            && !self.is_full()
            && !self.submitting
            && !matches!(self.message, Message::Error(_))
    }

    /// 欄位內容改變。
    pub(super) fn field_changed(&mut self, text: String, now: Instant) -> Vec<Effect> {
        if text == self.text {
            return Vec::new();
        }
        self.text = text;
        self.generation += 1;
        self.progress = Progress::Idle;
        self.submitting = false;
        self.icon = None;
        self.edited = (!self.text.trim().is_empty()).then_some(now);
        let mut effects = Vec::new();
        if self.is_launcher() {
            let entry = launcher::parse_entry(&self.text).and_then(Result::ok);
            self.kind = entry.as_ref().map(|e| e.kind);
            effects.extend(self.follow_name(entry.map(|e| e.label).unwrap_or_default()));
        }
        self.message = self.resting_message();
        effects
    }

    /// 自動名稱改變；使用者自己打過名稱時不動。
    fn follow_name(&mut self, name: String) -> Option<Effect> {
        if !self.auto_name || self.name == name {
            return None;
        }
        self.name.clone_from(&name);
        Some(Effect::SetName(name))
    }

    /// 名稱欄內容改變。清空後恢復自動帶出（目標下次改變時）。
    pub(super) fn name_changed(&mut self, name: String) {
        if name != self.name {
            self.auto_name = name.trim().is_empty();
            self.name = name;
        }
    }

    /// 下一次需要 [`Self::tick`] 的時間；沒有要等的事時為 `None`。
    pub(super) fn next_due(&self) -> Option<Instant> {
        let edited = self.edited?;
        match &self.progress {
            Progress::Idle if self.is_launcher() => Some(edited + INSPECT_AFTER),
            Progress::Failed(_) => Some(edited + COMPLAIN_AFTER),
            Progress::Idle if self.request.check.is_some() => Some(edited + COMPLAIN_AFTER),
            Progress::Idle | Progress::Running | Progress::Passed => None,
        }
    }

    /// 停止打字一段時間後：開始檢查，或顯示問題。
    pub(super) fn tick(&mut self, now: Instant) -> Vec<Effect> {
        if self.next_due().is_none_or(|due| now < due) {
            return Vec::new();
        }
        if let Progress::Failed(reason) = &self.progress {
            let reason = reason.clone();
            self.edited = None;
            return self.complain(reason).into_iter().collect();
        }
        if self.is_launcher() {
            return vec![self.start_inspection()];
        }
        self.edited = None;
        if let Some(reason) = self.problem() {
            self.message = Message::Error(reason);
        }
        Vec::new()
    }

    fn problem(&self) -> Option<String> {
        self.request.check.as_ref()?(self.text.trim())
    }

    fn start_inspection(&mut self) -> Effect {
        self.progress = Progress::Running;
        Effect::Inspect(self.generation, self.text.trim().to_string())
    }

    /// 顯示啟動器目標的問題；自動帶出的名稱一併收回。
    fn complain(&mut self, reason: String) -> Option<Effect> {
        self.message = Message::Error(reason);
        self.follow_name(String::new())
    }

    /// 背景檢查的結果。
    pub(super) fn inspected(
        &mut self,
        generation: u64,
        result: Result<Option<TileImage>, String>,
        now: Instant,
    ) -> Vec<Effect> {
        if generation != self.generation {
            return Vec::new();
        }
        let submitting = std::mem::take(&mut self.submitting);
        match result {
            Ok(icon) => {
                self.icon = icon;
                self.progress = Progress::Passed;
                self.message = self.resting_message();
                if submitting {
                    return vec![Effect::Submit(self.answer())];
                }
                Vec::new()
            }
            Err(reason) if submitting => {
                self.progress = Progress::Failed(reason.clone());
                self.edited = None;
                let mut effects: Vec<_> = self.complain(reason).into_iter().collect();
                effects.push(Effect::SelectField);
                effects
            }
            Err(reason) => {
                self.progress = Progress::Failed(reason);
                self.tick(now)
            }
        }
    }

    /// 按下主要按鈕。
    pub(super) fn confirm(&mut self) -> Vec<Effect> {
        if !self.can_confirm() {
            return Vec::new();
        }
        if self.is_launcher() {
            return match &self.progress {
                Progress::Passed => vec![Effect::Submit(self.answer())],
                Progress::Failed(reason) => {
                    let reason = reason.clone();
                    self.edited = None;
                    let mut effects: Vec<_> = self.complain(reason).into_iter().collect();
                    effects.push(Effect::SelectField);
                    effects
                }
                running => {
                    let start = *running == Progress::Idle;
                    self.submitting = true;
                    self.message = Message::Hint(ui_copy::LAUNCHER_CHECKING.to_string());
                    start.then(|| self.start_inspection()).into_iter().collect()
                }
            };
        }
        self.edited = None;
        if let Some(reason) = self.problem() {
            self.message = Message::Error(reason);
            return vec![Effect::SelectField];
        }
        vec![Effect::Submit(self.answer())]
    }

    /// 送出的文字。啟動器自訂了名稱時為「名稱 | 目標」（與設定中的格式相同）。
    fn answer(&self) -> String {
        let text = self.text.trim();
        let name: String = self
            .name
            .replace(LABEL_SEPARATOR, " ")
            .trim()
            .chars()
            .take(MAX_LABEL_CHARS)
            .collect();
        if !self.is_launcher() || self.auto_name || name.is_empty() {
            return text.to_string();
        }
        let (_, target) = launcher::split_entry(text);
        format!("{name} {LABEL_SEPARATOR} {}", target.trim())
    }

    /// Tab（`back` 為 Shift+Tab）之後的焦點；跳過不能按的主要按鈕。
    pub(super) fn next_focus(&self, back: bool) -> Control {
        let available: Vec<Control> = Control::ORDER
            .into_iter()
            .filter(|c| self.is_launcher() || !c.launcher_only())
            .filter(|c| *c != Control::Confirm || self.can_confirm())
            .collect();
        let at = available.iter().position(|c| *c == self.focus);
        let n = available.len();
        let next = match (at, back) {
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
            (None, _) => 0,
        };
        available[next]
    }

    /// Enter 按下的按鈕：焦點在按鈕上時是那一顆，否則是主要按鈕。
    pub(super) const fn enter_target(&self) -> Control {
        match self.focus {
            Control::Field | Control::Name => Control::Confirm,
            button => button,
        }
    }

    pub(super) fn label(&self, control: Control) -> &str {
        match control {
            Control::Field => &self.request.title,
            Control::Name => ui_copy::LAUNCHER_NAME_LABEL,
            Control::Browse => ui_copy::LAUNCHER_BROWSE_LABEL,
            Control::Folder => ui_copy::LAUNCHER_FOLDER_LABEL,
            Control::Cancel => ui_copy::LABEL_CANCEL,
            Control::Confirm => &self.request.confirm,
        }
    }
}

/// 進場經過 `elapsed` 後的（不透明度, 縮放）：臨界阻尼彈簧 ω15，由 97% 放大；減少動態效果時只淡入。
/// 結束後為 `None`。
pub(super) fn entrance(elapsed: Duration, reduce_motion: bool) -> Option<(f32, f32)> {
    const OMEGA: f32 = 15.0;
    const LENGTH: Duration = Duration::from_millis(420);
    if elapsed >= LENGTH {
        return None;
    }
    let t = OMEGA * elapsed.as_secs_f32();
    let progress = 1.0 - (1.0 + t) * (-t).exp();
    let scale = if reduce_motion {
        1.0
    } else {
        0.97 + 0.03 * progress
    };
    Some((progress, scale))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::LauncherSheet;
    use super::*;
    use deskkit_common::ThemeMode;

    fn plain(check: Option<super::super::SheetCheck>) -> Model {
        Model::new(SheetRequest {
            title: "情境名稱".to_string(),
            placeholder: String::new(),
            initial: String::new(),
            confirm: "儲存".to_string(),
            max_chars: 24,
            check,
            launcher: None,
            theme: ThemeMode::Dark,
        })
    }

    fn launcher(full: bool) -> Model {
        let mut request = plain(None).request;
        request.launcher = Some(LauncherSheet {
            full,
            inspect: Arc::new(|_| Ok(None)),
            pick: Arc::new(|_, _| None),
        });
        Model::new(request)
    }

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn sheets_have_the_agreed_size_and_equal_side_margins() {
        for (launcher, w, h) in [(false, 360.0, 164.0), (true, 440.0, 206.0)] {
            let l = Layout::new(launcher, [65.0, 78.0, 26.0, 26.0]);
            assert!(
                (l.width - w).abs() < 0.01 && (l.height - h).abs() < 0.01,
                "{l:?}"
            );
            assert!((l.field.left - (w - l.field.right)).abs() < 0.01);
            // 主要按鈕在最右、「取消」在它左邊 10；沒有兩顆相疊
            let confirm = l.buttons.last().map(|(c, r)| (*c, r.right));
            assert_eq!(confirm, Some((Control::Confirm, w - 22.0)));
            for pair in l.buttons.windows(2) {
                assert!(pair[1].1.left - pair[0].1.right >= 8.0, "{pair:?}");
            }
            assert!(
                l.buttons
                    .iter()
                    .all(|(_, r)| (r.height() - 24.0).abs() < 0.01)
            );
        }
    }

    #[test]
    fn the_sheet_stays_inside_the_work_area_of_any_screen() {
        let rect = |left, top, right, bottom| PxRect {
            left,
            top,
            right,
            bottom,
        };
        let main = rect(0, 0, 1920, 1040);
        assert_eq!(
            place(rect(800, 400, 1000, 600), main, (360, 164)),
            (720, 418)
        );
        // 靠邊的卡片
        assert_eq!(place(rect(0, 0, 72, 160), main, (360, 164)), (0, 0));
        assert_eq!(
            place(rect(1850, 1000, 1920, 1040), main, (360, 164)),
            (1560, 876)
        );
        // 主螢幕左邊、上面的螢幕
        let left = rect(-1920, -200, 0, 880);
        assert_eq!(
            place(rect(-1900, -190, -1828, -30), left, (360, 164)),
            (-1920, -192)
        );
        assert_eq!(
            place(rect(-300, 100, -141, 260), left, (360, 164)),
            (-401, 98)
        );
        // 工作區比面板小
        assert_eq!(place(main, rect(10, 20, 200, 100), (360, 164)), (10, 20));
    }

    #[test]
    fn empty_fields_cannot_be_sent() {
        let now = Instant::now();
        let mut m = plain(None);
        assert!(!m.can_confirm());
        assert_eq!(m.confirm(), []);
        m.field_changed("   ".to_string(), now);
        assert!(!m.can_confirm());
        assert_eq!(m.next_due(), None);
        m.field_changed(" 工作 ".to_string(), now);
        assert_eq!(m.confirm(), [Effect::Submit("工作".to_string())]);
    }

    #[test]
    fn problems_wait_until_typing_stops_and_clear_on_the_next_edit() {
        let check: super::super::SheetCheck =
            Arc::new(|t| (t == "工作").then(|| "重複".to_string()));
        let t0 = Instant::now();
        let mut m = plain(Some(check));
        m.field_changed("工作".to_string(), t0);
        assert_eq!(m.tick(t0 + ms(499)), []);
        assert_eq!(m.message, Message::None);
        assert!(m.can_confirm());
        m.tick(t0 + ms(500));
        assert_eq!(m.message, Message::Error("重複".to_string()));
        assert!(!m.can_confirm());
        assert_eq!(m.next_due(), None, "閒置時沒有計時器");
        m.field_changed("工作 2".to_string(), t0 + ms(900));
        assert_eq!(m.message, Message::None);
        assert!(m.can_confirm());

        // 太快按下送出：立即說明原因並全選，不關閉
        m.field_changed("工作".to_string(), t0 + ms(1_000));
        assert_eq!(m.confirm(), [Effect::SelectField]);
        assert_eq!(m.message, Message::Error("重複".to_string()));
    }

    #[test]
    fn launcher_names_follow_the_target_until_the_user_edits_them() {
        let now = Instant::now();
        let mut m = launcher(false);
        assert_eq!(
            m.field_changed("https://github.com/".to_string(), now),
            [Effect::SetName("Github".to_string())]
        );
        assert_eq!(m.message.text(), ui_copy::LAUNCHER_KIND_WEB);
        // 視窗把自動名稱寫回欄位後的通知不算使用者輸入
        m.name_changed("Github".to_string());
        m.inspected(m.generation, Ok(None), now);
        assert_eq!(
            m.confirm(),
            [Effect::Submit("https://github.com/".to_string())]
        );

        m.name_changed("程式|碼".to_string());
        assert_eq!(m.field_changed("https://gitlab.com/".to_string(), now), []);
        m.inspected(m.generation, Ok(None), now);
        assert_eq!(
            m.confirm(),
            [Effect::Submit("程式 碼 | https://gitlab.com/".to_string())]
        );
        // 清空名稱：恢復自動
        m.name_changed(String::new());
        assert_eq!(m.answer(), "https://gitlab.com/");
        assert_eq!(
            m.field_changed("https://example.com/".to_string(), now),
            [Effect::SetName("Example".to_string())]
        );
    }

    #[test]
    fn launcher_targets_are_checked_in_the_background() {
        let t0 = Instant::now();
        let mut m = launcher(false);
        m.field_changed(r"D:\old\list.txt".to_string(), t0);
        assert_eq!(m.tick(t0 + ms(299)), []);
        let started = m.tick(t0 + ms(300));
        assert_eq!(
            started,
            [Effect::Inspect(1, r"D:\old\list.txt".to_string())]
        );
        // 結果到了，但還沒停止打字夠久：先不顯示
        assert_eq!(m.inspected(1, Err("找不到".to_string()), t0 + ms(320)), []);
        assert!(!matches!(m.message, Message::Error(_)));
        assert_eq!(m.next_due(), Some(t0 + ms(500)));
        // 顯示時收回自動名稱
        assert_eq!(m.tick(t0 + ms(500)), [Effect::SetName(String::new())]);
        assert_eq!(m.message, Message::Error("找不到".to_string()));
        assert!(!m.can_confirm());

        // 較舊的結果不影響新的文字
        m.field_changed("https://example.com/".to_string(), t0 + ms(900));
        m.inspected(1, Err("舊的".to_string()), t0 + ms(2_000));
        assert_eq!(m.message.text(), ui_copy::LAUNCHER_KIND_WEB);
    }

    #[test]
    fn adding_before_the_check_finishes_waits_for_it_once() {
        let t0 = Instant::now();
        let mut m = launcher(false);
        m.field_changed("https://example.com/".to_string(), t0);
        assert!(matches!(m.confirm()[..], [Effect::Inspect(1, _)]));
        assert_eq!(m.message.text(), ui_copy::LAUNCHER_CHECKING);
        assert_eq!(m.confirm(), [], "再按一次不會送出兩次");
        assert_eq!(
            m.inspected(1, Ok(None), t0),
            [Effect::Submit("https://example.com/".to_string())]
        );

        m.field_changed("https://example.org/".to_string(), t0);
        m.confirm();
        let failed = m.inspected(2, Err("不行".to_string()), t0);
        assert_eq!(failed.last(), Some(&Effect::SelectField));
        assert_eq!(m.message, Message::Error("不行".to_string()));
    }

    #[test]
    fn a_full_launcher_says_so_and_never_adds() {
        let mut m = launcher(true);
        assert_eq!(
            m.message,
            Message::Error(ui_copy::LAUNCHER_FULL.to_string())
        );
        m.field_changed("https://example.com/".to_string(), Instant::now());
        assert_eq!(
            m.message,
            Message::Error(ui_copy::LAUNCHER_FULL.to_string())
        );
        assert!(!m.can_confirm());
    }

    #[test]
    fn tab_visits_every_usable_control_and_enter_presses_the_focused_button() {
        use Control as C;
        let mut m = launcher(false);
        let walk = |m: &mut Model, back: bool, steps: usize| -> Vec<Control> {
            (0..steps)
                .map(|_| {
                    m.focus = m.next_focus(back);
                    m.focus
                })
                .collect()
        };
        // 不能按的「加入」跳過
        assert_eq!(
            walk(&mut m, false, 5),
            [C::Name, C::Browse, C::Folder, C::Cancel, C::Field]
        );
        m.field_changed("https://example.com/".to_string(), Instant::now());
        assert_eq!(walk(&mut m, true, 2), [C::Confirm, C::Cancel]);
        assert_eq!(m.enter_target(), C::Cancel);
        m.focus = C::Name;
        assert_eq!(m.enter_target(), C::Confirm);
        let mut simple = plain(None);
        assert_eq!(walk(&mut simple, false, 2), [C::Cancel, C::Field]);
    }

    #[test]
    fn the_entrance_only_grows_and_ends_at_full_size() {
        let steps: Vec<_> = (0..50).map_while(|i| entrance(ms(i * 10), false)).collect();
        assert_eq!(steps.first(), Some(&(0.0, 0.97)));
        assert!(
            steps
                .windows(2)
                .all(|w| w[1].0 >= w[0].0 && w[1].1 >= w[0].1)
        );
        assert!(steps.last().is_some_and(|(o, s)| *o > 0.98 && *s > 0.999));
        assert!((0..42).all(|i| entrance(ms(i * 10), true).is_some_and(|(_, s)| s >= 1.0)));
    }

    #[test]
    fn every_launcher_reason_fits_on_its_line() {
        // 12 DIP 的中文字約 12 寬、英數約 7
        let line = LAUNCHER_WIDTH - PAD_X * 2.0;
        for text in [
            ui_copy::LAUNCHER_ADD_HINT,
            ui_copy::LAUNCHER_FULL,
            ui_copy::LAUNCHER_ERR_EMPTY,
            ui_copy::LAUNCHER_ERR_TOO_LONG,
            ui_copy::LAUNCHER_ERR_INVALID_CHARS,
            ui_copy::LAUNCHER_ERR_SCHEME,
            ui_copy::LAUNCHER_ERR_URL,
            ui_copy::LAUNCHER_ERR_MAIL,
            ui_copy::LAUNCHER_ERR_RELATIVE,
            ui_copy::LAUNCHER_ERR_NETWORK,
            ui_copy::LAUNCHER_ERR_SCRIPT,
            ui_copy::LAUNCHER_ERR_FILE_TYPE,
            ui_copy::LAUNCHER_ERR_SHORTCUT,
            ui_copy::LAUNCHER_ERR_SYSTEM_ARGS,
            ui_copy::LAUNCHER_ERR_PROTECTED,
            ui_copy::LAUNCHER_ERR_RESERVED_NAME,
            ui_copy::LAUNCHER_ERR_SHELL_FOLDER,
            ui_copy::LAUNCHER_ERR_VARIABLE,
            ui_copy::LAUNCHER_ERR_NOT_FOUND,
        ] {
            let width: f32 = text
                .chars()
                .map(|c| if c.is_ascii() { 7.0 } else { 12.0 })
                .sum();
            assert!(width <= line, "{text}: {width}");
        }
    }
}
