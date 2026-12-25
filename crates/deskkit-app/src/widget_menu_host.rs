//! 桌面小工具的右鍵選單：開啟、等待選擇與執行。主迴圈與管理中心開啟時的 `DesktopTick` 共用，
//! 選單內容與每個動作在兩種情況下完全相同。
//!
//! 選單在自己的執行緒上顯示（[`deskkit_desktop::open_widget_context_menu`]），開著時桌面照常更新，所以
//! 選擇送回來時桌面可能已經改變：對象已移除、版面剛鎖定時不執行（[`still_applies`]）。
//!
//! 需要管理中心的動作（設定、開啟管理中心）與「剛移除了什麼」以 [`MenuEffect`] 交回；管理中心沒開時由
//! 主迴圈開啟，開著時由 [`ManagerLink`] 轉給它。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use deskkit_common::{ThemeMode, WidgetSize, WidgetToneConfig};
use deskkit_desktop::{
    DropPreviewWindow, OpenWidgetMenu, PersistedLayout, SmartStackGroup, WidgetMenuCommand,
    WidgetMenuEntry, WidgetMenuPoll, WidgetMenuSpec, build_widget_menu_entries,
    open_widget_context_menu,
};
use deskkit_render::ManagerDesktopRequest;

use super::{
    ActiveWidget, InstalledApplyEnv, InstalledApplyState, InstanceAdder, ManagerActionTrigger,
    PackageRegistry, RemovalPaths, SpawnContext, StackOps, StackRequest,
    apply_widget_menu_layout_change, dispatch_manager_actions, flush_widget_storage,
    instance_count_of, persist, reload_and_rebuild, reserved_keys, save_status, scenes,
    smart_stack, stack_desktop, stack_ops, stack_with,
};
use crate::card_menu::{self, CardMenu};
use crate::instances::{RemovedInstance, desktop_name};
use crate::stack_ops::QueuedStackOp;

/// 需要管理中心的要求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ManagerRequest {
    /// 開啟，或帶到前景
    Open,
    /// 開啟並切到這個小工具的設定頁
    Settings(String),
}

/// 選單動作執行後，呼叫端要接著做的事。
#[derive(Debug, Default)]
pub(super) struct MenuEffect {
    pub manager: Option<ManagerRequest>,
    /// 剛從桌面移除的小工具（管理中心開著時提供「復原」）
    pub removed: Option<RemovedInstance>,
    /// 小工具的設定改變了：開著的管理中心要重新索取
    pub config_changed: bool,
}

/// 除了桌面狀態以外，選單動作會用到的東西。
pub(super) struct MenuTargets<'a> {
    pub ops: &'a mut StackOps,
    pub drop_preview: Option<&'a mut DropPreviewWindow>,
    pub scenes: &'a scenes::SceneHost,
    pub removal_paths: &'a RemovalPaths,
    pub data_dir: &'a Path,
}

/// 使用者按了右鍵的那個小工具，以及選單開啟當時的清單。
struct MenuSession {
    widget_id: String,
    /// 「與…疊成堆疊」的候選，順序同選單
    stack_targets: Vec<String>,
    /// 「顯示 ▸」的成員，順序同選單
    stack_members: Vec<String>,
    /// 小工具自己的動作與設定，順序同選單
    own: CardMenu,
    /// 「復原…」對應的操作
    undo_op: Option<u64>,
    menu: OpenWidgetMenu,
}

/// 目前開著的右鍵選單（最多一個）。
#[derive(Default)]
pub(super) struct WidgetMenuHost {
    session: Option<MenuSession>,
}

impl WidgetMenuHost {
    /// 處理新的右鍵與使用者的選擇；每一輪呼叫一次，不等待。
    pub(super) fn poll(
        &mut self,
        ctx: SpawnContext<'_>,
        state: &mut InstalledApplyState<'_>,
        env_: &InstalledApplyEnv<'_>,
        targets: MenuTargets<'_>,
    ) -> MenuEffect {
        let mut clicked = None;
        for (idx, w) in state.widgets.iter_mut().enumerate() {
            if let Some(point) = w.window.take_context_menu_request() {
                clicked.get_or_insert((idx, point));
            }
        }
        if let Some((idx, at)) = clicked {
            // 前一個選單由新的取代：它的選擇不再處理
            self.session = open_menu(state, ctx.configs_dir, targets.ops, env_.locked, idx, at);
        }
        let Some((session, command)) = self.take_choice() else {
            return MenuEffect::default();
        };
        if !still_applies(command, &session.widget_id, state.persisted, env_.locked) {
            tracing::info!(?command, "選單開著時桌面已改變，這個動作不再適用");
            return MenuEffect::default();
        }
        run_command(command, session, ctx, state, env_, targets)
    }

    /// 選單關閉時取走它；使用者沒有選擇時為 `None`。
    fn take_choice(&mut self) -> Option<(MenuSession, WidgetMenuCommand)> {
        let WidgetMenuPoll::Closed(choice) = self.session.as_ref()?.menu.poll() else {
            return None;
        };
        let session = self.session.take()?;
        Some((session, choice?))
    }
}

/// 「顯示 ▸」選的成員。以選單開啟當時的清單為準：開著時有成員移走，後面的序號會往前移。
/// 選的成員已經不在同一個堆疊裡時為 `None`。
fn chosen_member(
    stacks: &[SmartStackGroup],
    widget_id: &str,
    listed: &[String],
    index: u8,
) -> Option<String> {
    let target = listed.get(usize::from(index))?;
    let stack = &stacks[smart_stack::stack_index_of(stacks, widget_id)?];
    stack.widget_ids.contains(target).then(|| target.clone())
}

/// 選單開著時桌面照常運作：選好時小工具可能已移除，或版面剛鎖定。
fn still_applies(
    command: WidgetMenuCommand,
    widget_id: &str,
    persisted: &PersistedLayout,
    locked: bool,
) -> bool {
    if command == WidgetMenuCommand::OpenManager {
        return true;
    }
    let rearranges = matches!(
        command,
        WidgetMenuCommand::Resize(_)
            | WidgetMenuCommand::StackWith(_)
            | WidgetMenuCommand::Unstack
            | WidgetMenuCommand::DissolveStack
            | WidgetMenuCommand::UndoStackOp
    );
    persisted.enabled_widgets.iter().any(|k| k == widget_id) && !(rearranges && locked)
}

/// 「立即更新」：與點卡片上的更新按鈕相同；小工具依回報的狀態自己重繪。
fn refresh_now(
    widget_id: String,
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) {
    let action = state
        .widgets
        .iter()
        .find(|w| w.id() == widget_id)
        .and_then(|w| w.pkg.manifest.refresh_action(&w.config_values))
        .map(str::to_string);
    let Some(action_id) = action else {
        return;
    };
    let trigger = ManagerActionTrigger {
        widget_id,
        action_id,
        payload: None,
    };
    if dispatch_manager_actions(
        state.widgets,
        &[trigger],
        ctx.configs_dir,
        Some(env_.weather_tx),
    ) {
        state.worker.trigger_refresh();
    }
}

/// 在桌面上再放一個相同的小工具（設定與內容一起複製）。
fn duplicate(state: &mut InstalledApplyState<'_>, targets: &MenuTargets<'_>, widget_id: &str) {
    // 卡片上剛打的待辦等內容可能還沒寫入磁碟：先寫出再複製檔案
    flush_widget_storage(state.widgets);
    let _ = InstanceAdder {
        registry: state.registry,
        paths: targets.removal_paths,
        reserved: reserved_keys(
            state.persisted,
            targets.scenes,
            targets.data_dir,
            targets.removal_paths,
        ),
    }
    .duplicate(state.persisted, widget_id);
}

fn run_command(
    command: WidgetMenuCommand,
    session: MenuSession,
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    targets: MenuTargets<'_>,
) -> MenuEffect {
    let MenuSession {
        widget_id,
        stack_targets,
        stack_members,
        own,
        undo_op,
        ..
    } = session;
    let mut effect = MenuEffect::default();
    match command {
        WidgetMenuCommand::Refresh => refresh_now(widget_id, ctx, state, env_),
        WidgetMenuCommand::Action(i) => {
            if let Some(action) = own.actions.get(usize::from(i)) {
                card_menu::run_action(&widget_id, action, ctx, state, env_);
                effect.config_changed = true;
            }
        }
        WidgetMenuCommand::SetOption(i, k) => {
            if let Some((key, value)) = own.option(i, k) {
                effect.config_changed =
                    card_menu::set_option(&widget_id, key, value, ctx, state, env_);
            }
        }
        WidgetMenuCommand::OpenManager => effect.manager = Some(ManagerRequest::Open),
        WidgetMenuCommand::Configure => effect.manager = Some(ManagerRequest::Settings(widget_id)),
        WidgetMenuCommand::ToggleAutoRotate => {
            if smart_stack::toggle_auto_rotate(&mut state.persisted.smart_stacks, &widget_id)
                .is_some()
            {
                for w in state.widgets.iter_mut() {
                    w.stack.stale = true;
                }
                save_status::check_layout(persist::save_layout_debounced(
                    env_.layout_path,
                    state.persisted,
                ));
            }
        }
        WidgetMenuCommand::ShowInStack(i) => {
            let stacks = &state.persisted.smart_stacks;
            let target = chosen_member(stacks, &widget_id, &stack_members, i);
            if let (Some(target), Some(w)) = (
                target,
                state.widgets.iter_mut().find(|w| w.id() == widget_id),
            ) {
                w.stack.request = Some(StackRequest::Show(target));
            }
        }
        WidgetMenuCommand::StackWith(i) => {
            if let Some(target) = stack_targets.get(usize::from(i)) {
                stack_with(ctx.gpu, state.widgets, env_.monitors, &widget_id, target);
            }
        }
        WidgetMenuCommand::Unstack => targets.ops.push(QueuedStackOp::Unstack(widget_id)),
        WidgetMenuCommand::DissolveStack => targets.ops.push(QueuedStackOp::Dissolve(widget_id)),
        // 提示消失後 60 秒內仍可復原上一個堆疊操作（`FP-95`）；選單開著時已失效則由 `run_undo`
        // 拒絕並說明「無法復原」
        WidgetMenuCommand::UndoStackOp => {
            if let Some(op_id) = undo_op {
                targets.ops.push(QueuedStackOp::Undo(op_id));
            }
        }
        // 從桌面移除堆疊中的成員：走堆疊佇列（下一個成員在原位接手，可一步復原，`FP-69`）
        WidgetMenuCommand::RemoveFromDesktop
            if smart_stack::stack_index_of(&state.persisted.smart_stacks, &widget_id).is_some() =>
        {
            targets.ops.push(QueuedStackOp::Remove(widget_id));
        }
        WidgetMenuCommand::Resize(_)
        | WidgetMenuCommand::RemoveFromDesktop
        | WidgetMenuCommand::Duplicate => {
            let before = state.persisted.enabled_widgets.clone();
            let mut removed_notice = None;
            if command == WidgetMenuCommand::Duplicate {
                duplicate(state, &targets, &widget_id);
            } else {
                if command == WidgetMenuCommand::RemoveFromDesktop {
                    removed_notice = stack_desktop::removal_notice(state, env_, &widget_id);
                }
                apply_widget_menu_layout_change(state.persisted, &widget_id, command);
                // 堆疊整組改尺寸時，不支援這個尺寸的成員不留下無效的尺寸紀錄
                let registry = &*state.registry;
                state.persisted.widget_sizes.retain(|key, size| {
                    registry
                        .get(deskkit_common::package_of(key))
                        .is_none_or(|p| p.manifest.widget.sizes.contains(size))
                });
                effect.removed =
                    RemovedInstance::find(&before, state.persisted, &[], env_.monitor_fp);
            }
            if let Some(preview) = targets.drop_preview {
                preview.hide();
            }
            reload_and_rebuild(ctx, state, env_);
            // 與堆疊成員相同的提示與復原（管理中心沒開時也有）
            if let Some(notice) = removed_notice {
                targets.ops.notify(notice);
            }
        }
    }
    effect
}

fn open_menu(
    state: &InstalledApplyState<'_>,
    configs_dir: &Path,
    ops: &StackOps,
    locked: bool,
    idx: usize,
    (x, y): (i32, i32),
) -> Option<MenuSession> {
    let w = state.widgets.get(idx)?;
    let undo = ops.last_undo_entry(Instant::now());
    // 「復原…」只列在堆疊中的卡片與這個操作涉及的卡片（例如剛解散、移出的成員）
    let undo_label = stack_ops::menu_undo_label(
        undo,
        smart_stack::stack_index_of(&state.persisted.smart_stacks, w.id()).is_some(),
        ops.watched_members()
            .unwrap_or_default()
            .iter()
            .any(|k| k == w.id()),
    );
    let own = CardMenu::of(&w.pkg.manifest, &w.config_values);
    let (entries, stack_targets) = menu_entries(
        state.widgets,
        state.registry,
        state.persisted,
        configs_dir,
        locked,
        undo_label,
        &own,
        idx,
    )?;
    let menu = open_widget_context_menu(w.window.hwnd(), entries, x, y)?;
    let stacks = &state.persisted.smart_stacks;
    let stack_members = smart_stack::stack_index_of(stacks, w.id())
        .map(|i| stacks[i].widget_ids.clone())
        .unwrap_or_default();
    Some(MenuSession {
        widget_id: w.id().to_string(),
        stack_targets,
        stack_members,
        own,
        undo_op: undo.map(|e| e.op_id),
        menu,
    })
}

/// 第 `idx` 張卡片的選單項目，以及「與…疊成堆疊」的候選（實例鍵）。
#[allow(clippy::too_many_arguments)]
fn menu_entries(
    widgets: &[ActiveWidget],
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    configs_dir: &Path,
    locked: bool,
    undo_label: Option<&str>,
    own: &CardMenu,
    idx: usize,
) -> Option<(Vec<WidgetMenuEntry>, Vec<String>)> {
    let w = widgets.get(idx)?;
    let widget = &w.pkg.manifest.widget;
    let can_duplicate = instance_count_of(persisted, w.package_id())
        < usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
    let name = w.display_name();
    // 選單裡要從好幾個之中挑一個：同名的加上分辨文字
    let name_of = |key: &str| desktop_name(registry, persisted, configs_dir, key);
    let stack_index = smart_stack::stack_index_of(&persisted.smart_stacks, w.id());
    let stack = stack_index.map(|i| persisted.smart_stacks[i].auto_rotate);
    // 堆疊成員（「顯示 ▸」子選單）與成員不支援的尺寸（整組改尺寸時變灰並註明是誰）
    let available = if stack_index.is_some() {
        stack_desktop::available_instance_keys(registry, persisted)
    } else {
        Vec::new()
    };
    let mut stack_members: Vec<(String, bool)> = Vec::new();
    let mut size_blockers: Vec<(WidgetSize, String)> = Vec::new();
    let mut stack_current = 0;
    if let Some(i) = stack_index {
        for (pos, key) in persisted.smart_stacks[i].widget_ids.iter().enumerate() {
            if key == w.id() {
                stack_current = pos;
            }
            let pkg =
                deskkit_common::InstanceKey::parse(key).and_then(|k| registry.get(k.package()));
            let member_name = name_of(key);
            if let Some(p) = pkg {
                for &size in &widget.sizes {
                    if !p.manifest.widget.sizes.contains(&size)
                        && !size_blockers.iter().any(|(s, _)| *s == size)
                    {
                        size_blockers.push((size, member_name.clone()));
                    }
                }
            }
            stack_members.push((member_name, available.iter().any(|a| a == key)));
        }
    }
    let candidates = super::stack_menu_candidates(widgets, &persisted.smart_stacks, idx, &name_of);
    let stack_names: Vec<(String, bool)> = candidates
        .iter()
        .map(|(_, name, stacked)| (name.clone(), *stacked))
        .collect();
    let entries = build_widget_menu_entries(&WidgetMenuSpec {
        widget_name: &name,
        can_refresh: w.pkg.manifest.refresh_action(&w.config_values).is_some(),
        actions: &own.labels,
        settings: &own.settings,
        sizes: &widget.sizes,
        current: w.size,
        can_rearrange: !locked,
        can_duplicate,
        stack_auto_rotate: stack,
        stack_members: &stack_members,
        stack_current,
        size_blockers: &size_blockers,
        stack_candidates: &stack_names,
        stack_undo: undo_label,
    });
    Some((
        entries,
        candidates.into_iter().map(|(key, ..)| key).collect(),
    ))
}

/// 主迴圈與管理中心開啟時共用：不在右鍵選單裡、但同樣要開啟某個設定頁的要求（啟動器的「其他 N 個」、
/// 卡片上的登入、點了通知）。同一輪有好幾個時以最後一個為準。
pub(super) fn poll_settings_requests(
    widgets: &mut [ActiveWidget],
    persisted: &PersistedLayout,
    configs_dir: &Path,
    ops: &mut StackOps,
    notifier: &mut crate::notifications::Notifier,
    hidden_all: bool,
) -> Option<String> {
    // 啟動器（`BW-10`）：背景取得的系統圖示、無法開啟的提示與「其他 N 個」（開啟設定）
    let (notices, mut page) = crate::launcher_host::poll(widgets, configs_dir);
    for notice in notices {
        stack_desktop::notify_launcher(widgets, ops, notice);
    }
    // 剛中斷連結的帳號：同一個套件的每一個小工具都放掉存過的密碼
    crate::accounts::apply_cleared(widgets);
    // 卡片上的登入要先說明，或要新增帳號：開啟那張卡片的設定頁
    page = crate::accounts::requested_page().or(page);
    page = crate::home_host::take_page().or(page);
    // 裝置電量卡片：有裝置等著開啟讀取
    page = crate::device_options::requested_page().or(page);
    // 使用者點了通知時顯示那個小工具（或在管理中心開啟它）
    for (key, action) in notifier.take_clicks() {
        page = crate::notifications::handle_click(widgets, persisted, hidden_all, &key, action)
            .or(page);
    }
    page
}

/// 目前的桌面。
#[derive(Clone, Copy)]
pub(super) struct DeskNow<'a> {
    pub persisted: &'a PersistedLayout,
    pub locked: bool,
    pub hidden_all: bool,
}

/// 桌面上會隨管理中心的變更一起送出的部分：清單、尺寸與全域外觀。
#[derive(Debug, Clone, Default, PartialEq)]
struct DeskView {
    enabled: Vec<String>,
    sizes: HashMap<String, WidgetSize>,
    /// 鎖定、全部隱藏、外觀跟隨系統、Sonoma 淡化、強調色跟隨系統
    switches: [bool; 5],
    theme: Option<ThemeMode>,
    tone: WidgetToneConfig,
    font: String,
}

impl DeskView {
    const fn switches(now: DeskNow<'_>) -> [bool; 5] {
        [
            now.locked,
            now.hidden_all,
            now.persisted.theme_follows_system,
            now.persisted.sonoma_fade,
            now.persisted.accent_follows_system,
        ]
    }

    fn of(now: DeskNow<'_>) -> Self {
        Self {
            enabled: now.persisted.enabled_widgets.clone(),
            sizes: now.persisted.widget_sizes.clone(),
            switches: Self::switches(now),
            theme: Some(now.persisted.theme),
            tone: now.persisted.widget_tone,
            font: now.persisted.widget_font.clone(),
        }
    }

    fn matches(&self, now: DeskNow<'_>) -> bool {
        self.enabled == now.persisted.enabled_widgets
            && self.sizes == now.persisted.widget_sizes
            && self.switches == Self::switches(now)
            && self.theme == Some(now.persisted.theme)
            && self.tone == now.persisted.widget_tone
            && self.font == now.persisted.widget_font
    }
}

/// 開著的管理中心與桌面之間：管理中心看過的清單，以及還沒交給它的要求。
///
/// 管理中心每次變更都送出整份清單，所以桌面上的增刪要在它下一次送出之前先交給它，否則會被蓋回去。
#[derive(Debug, Default)]
pub(super) struct ManagerLink {
    seen: DeskView,
    pending: ManagerDesktopRequest,
    /// 已經轉交過的帳號頁要求（它留到設定頁取走為止，不重複切換）
    page_seen: Option<String>,
}

impl ManagerLink {
    /// 管理中心剛開啟，拿到的就是目前的桌面。
    pub(super) fn new(now: DeskNow<'_>) -> Self {
        Self {
            seen: DeskView::of(now),
            ..Self::default()
        }
    }

    /// 管理中心剛拿到最新的清單，或剛送出自己的變更。
    pub(super) fn synced(&mut self, now: DeskNow<'_>) {
        if !self.seen.matches(now) {
            self.seen = DeskView::of(now);
        }
    }

    /// 清單上的其他內容（例如小工具自己的設定）在桌面上改變了。
    pub(super) const fn refresh(&mut self) {
        self.pending.refresh = true;
    }

    /// 右鍵選單的動作需要管理中心做的事。
    pub(super) fn request(&mut self, request: ManagerRequest) {
        self.pending.raise = true;
        if let ManagerRequest::Settings(key) = request {
            self.pending.focus = Some(key);
        }
    }

    /// [`poll_settings_requests`] 的結果；同一個要求連續出現時只轉交一次。
    pub(super) fn settings_page(&mut self, page: Option<String>) {
        if page.is_some() && page != self.page_seen {
            if let Some(key) = page.clone() {
                self.request(ManagerRequest::Settings(key));
            }
        }
        self.page_seen = page;
    }

    /// 剛從桌面移除，管理中心提供「復原」。
    pub(super) fn removed(&mut self, key: &str) {
        self.pending.removed = Some(key.to_string());
    }

    /// 可復原的那一個又出現在桌面上（例如同一個實例鍵被「再放一個」沿用）。
    pub(super) fn drop_undo(&mut self) {
        self.pending.drop_undo = true;
    }

    /// 交給管理中心。不能切換頁面時保留設定頁的要求。
    pub(super) fn take(&mut self, now: DeskNow<'_>, can_switch: bool) -> ManagerDesktopRequest {
        let mut request = std::mem::take(&mut self.pending);
        request.refresh |= !self.seen.matches(now);
        if !can_switch {
            self.pending.focus = request.focus.take();
        }
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOCK: &str = "com.deskkit.time";
    const SECOND: &str = "com.deskkit.time#2";

    fn desk(enabled: &[&str]) -> PersistedLayout {
        PersistedLayout {
            enabled_widgets: enabled.iter().map(|k| (*k).to_string()).collect(),
            ..PersistedLayout::default()
        }
    }

    const fn now(persisted: &PersistedLayout) -> DeskNow<'_> {
        DeskNow {
            persisted,
            locked: false,
            hidden_all: false,
        }
    }

    fn host_with(choice: Option<WidgetMenuCommand>) -> WidgetMenuHost {
        WidgetMenuHost {
            session: Some(MenuSession {
                widget_id: SECOND.to_string(),
                stack_targets: Vec::new(),
                stack_members: Vec::new(),
                own: CardMenu::default(),
                undo_op: None,
                menu: OpenWidgetMenu::resolved(choice),
            }),
        }
    }

    #[test]
    fn a_closed_menu_is_handled_once() {
        let mut host = host_with(Some(WidgetMenuCommand::Configure));
        let (session, command) = host.take_choice().expect("choice");
        assert_eq!(
            (session.widget_id.as_str(), command),
            (SECOND, WidgetMenuCommand::Configure)
        );
        assert!(host.take_choice().is_none());
        // 按 Esc：沒有動作，也不留著等
        let mut dismissed = host_with(None);
        assert!(dismissed.take_choice().is_none());
        assert!(dismissed.session.is_none());
    }

    #[test]
    fn a_stack_member_is_chosen_from_the_list_the_menu_showed() {
        let ids = |keys: &[&str]| keys.iter().map(|k| (*k).to_string()).collect::<Vec<_>>();
        let listed = ids(&[CLOCK, SECOND, "com.deskkit.weather", "com.deskkit.power"]);
        let stacks = |keys: &[&str]| {
            [SmartStackGroup {
                stack_id: "s".to_string(),
                widget_ids: ids(keys),
                active_index: 0,
                auto_rotate: false,
            }]
        };
        let choose = |stacks: &[SmartStackGroup], i| chosen_member(stacks, SECOND, &listed, i);
        // 選單開著時第一個成員移走了：第三項仍是天氣，第一項不再適用
        let now = stacks(&[SECOND, "com.deskkit.weather", "com.deskkit.power"]);
        assert_eq!(choose(&now, 2).as_deref(), Some("com.deskkit.weather"));
        assert_eq!(choose(&now, 3).as_deref(), Some("com.deskkit.power"));
        assert_eq!(choose(&now, 0), None);
        assert_eq!(choose(&now, 9), None);
        // 自己移出了堆疊
        assert_eq!(choose(&stacks(&[CLOCK, "com.deskkit.weather"]), 2), None);
    }

    #[test]
    fn choices_for_a_widget_that_is_gone_or_locked_are_ignored() {
        use WidgetMenuCommand as C;
        let all = [
            C::Resize(WidgetSize::Small2x2),
            C::Action(0),
            C::SetOption(0, 0),
            C::Configure,
            C::Duplicate,
            C::RemoveFromDesktop,
            C::Unstack,
            C::ToggleAutoRotate,
            C::ShowInStack(0),
            C::DissolveStack,
            C::StackWith(0),
            C::UndoStackOp,
        ];
        let desk = desk(&[CLOCK, SECOND]);
        for command in all {
            assert!(still_applies(command, SECOND, &desk, false), "{command:?}");
            // 選單開著時在管理中心移除了它
            assert!(
                !still_applies(command, "com.deskkit.time#3", &desk, false),
                "{command:?}"
            );
        }
        // 剛鎖定：不改版面，但設定、再放一個與移除和選單上一樣可用
        let allowed: Vec<C> = all
            .into_iter()
            .filter(|c| still_applies(*c, SECOND, &desk, true))
            .collect();
        assert_eq!(
            allowed,
            [
                C::Action(0),
                C::SetOption(0, 0),
                C::Configure,
                C::Duplicate,
                C::RemoveFromDesktop,
                C::ToggleAutoRotate,
                C::ShowInStack(0)
            ]
        );
        assert!(still_applies(C::OpenManager, "gone", &desk, true));
    }

    #[test]
    fn desktop_changes_reach_the_manager_exactly_once() {
        let mut desk = desk(&[CLOCK, SECOND]);
        let mut link = ManagerLink::new(now(&desk));
        assert_eq!(
            link.take(now(&desk), true),
            ManagerDesktopRequest::default()
        );

        // 從桌面移除：重新索取清單並提供復原；管理中心拿到新清單後不再重複
        desk.enabled_widgets.pop();
        link.removed(SECOND);
        let request = link.take(now(&desk), true);
        assert!(request.refresh);
        assert_eq!(request.removed.as_deref(), Some(SECOND));
        link.synced(now(&desk));
        assert_eq!(
            link.take(now(&desk), true),
            ManagerDesktopRequest::default()
        );

        // 改尺寸
        desk.widget_sizes
            .insert(CLOCK.to_string(), WidgetSize::Large4x4);
        assert!(link.take(now(&desk), true).refresh);
        link.synced(now(&desk));
        assert!(!link.take(now(&desk), true).refresh);
    }

    #[test]
    fn tray_changes_reach_an_open_manager_before_it_sends_its_own_state() {
        let mut layout = desk(&[CLOCK]);
        let mut link = ManagerLink::new(now(&layout));
        // 系統匣「全部隱藏」與「鎖定位置」
        for (locked, hidden_all) in [(false, true), (true, true), (true, false)] {
            let state = DeskNow {
                persisted: &layout,
                locked,
                hidden_all,
            };
            assert!(link.take(state, true).refresh, "{locked} {hidden_all}");
            link.synced(state);
            assert!(!link.take(state, true).refresh);
        }
        // 系統匣的主題、情境帶來的外觀
        let edits: [fn(&mut PersistedLayout); 6] = [
            |l| l.theme = ThemeMode::Tinted,
            |l| l.theme_follows_system = !l.theme_follows_system,
            |l| l.sonoma_fade = !l.sonoma_fade,
            |l| l.accent_follows_system = !l.accent_follows_system,
            |l| l.widget_font = "Noto Sans TC".to_string(),
            |l| l.widget_tone.hue_deg += 1,
        ];
        link.synced(now(&layout));
        for (i, edit) in edits.iter().enumerate() {
            edit(&mut layout);
            assert!(link.take(now(&layout), true).refresh, "{i}");
            link.synced(now(&layout));
        }
        // 啟動器加了項目：清單本身沒變，仍要重新索取一次
        link.refresh();
        assert!(link.take(now(&layout), true).refresh);
        assert!(!link.take(now(&layout), true).refresh);
    }

    #[test]
    fn the_settings_page_waits_for_an_open_sheet_but_the_window_comes_forward() {
        let desk = desk(&[CLOCK]);
        let mut link = ManagerLink::new(now(&desk));
        link.request(ManagerRequest::Settings(CLOCK.to_string()));
        let blocked = link.take(now(&desk), false);
        assert_eq!((blocked.raise, blocked.focus), (true, None));
        let later = link.take(now(&desk), true);
        assert_eq!((later.raise, later.focus.as_deref()), (false, Some(CLOCK)));

        // 帳號頁的要求留到設定頁取走為止：每一輪都看得到，但只切換一次
        link.settings_page(Some(CLOCK.to_string()));
        assert!(link.take(now(&desk), true).raise);
        link.settings_page(Some(CLOCK.to_string()));
        assert_eq!(
            link.take(now(&desk), true),
            ManagerDesktopRequest::default()
        );
        // 處理完之後再要求一次就再切換
        link.settings_page(None);
        link.settings_page(Some(CLOCK.to_string()));
        assert!(link.take(now(&desk), true).raise);
    }

    #[test]
    fn removing_from_the_menu_can_be_undone() {
        let mut layout = desk(&[CLOCK, SECOND]);
        let before = layout.enabled_widgets.clone();
        apply_widget_menu_layout_change(&mut layout, SECOND, WidgetMenuCommand::RemoveFromDesktop);
        let removed = RemovedInstance::find(&before, &layout, &[], "monitor").expect("removed");
        assert_eq!(removed.key(), SECOND);
        removed.restore(&mut layout, "monitor");
        assert!(layout.enabled_widgets.iter().any(|k| k == SECOND));
    }
}
