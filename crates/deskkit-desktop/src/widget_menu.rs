//! 桌面小工具的右鍵選單（調整大小、設定此小工具、從桌面移除、開啟管理中心）。
//!
//! 選單項目由純函式 [`build_widget_menu_entries`] 產生（可單元測試）；[`open_widget_context_menu`]
//! 在專用執行緒上顯示（見 [`crate::popup_menu`]），選擇以 [`OpenWidgetMenu::poll`] 取得，選單開著時
//! 小工具照常更新。右鍵訊息只會在卡片本體上收到
//! （圓角外與投影外擴邊在 `WM_NCHITTEST` 已回傳 `HTTRANSPARENT`），桌面圖示的右鍵選單不受影響。

#![allow(unsafe_code)]

use std::sync::mpsc::{self, Receiver, TryRecvError};

use deskkit_common::WidgetSize;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_TOPALIGN,
};
use windows::core::{HSTRING, PCWSTR};

use crate::popup_menu::{self, MenuPlacement};

/// 右鍵選單的指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetMenuCommand {
    /// 立即更新這個小工具的資料
    Refresh,
    /// 小工具自己的第 n 個動作（清單由呼叫端提供；manifest `[[actions]] menu = true`）
    Action(u8),
    /// 把第 n 個設定改成第 m 個選項（清單由呼叫端提供；manifest `[[config]] menu = true`）
    SetOption(u8, u8),
    /// 改為指定尺寸
    Resize(WidgetSize),
    /// 開啟管理中心並切到此小工具的設定頁
    Configure,
    /// 在桌面上再放一個同樣的小工具（沿用這一個的設定；`FP-30`）
    Duplicate,
    /// 從桌面移除（停用；不刪除套件）
    RemoveFromDesktop,
    /// 移出 Smart Stack：這一個回到桌面上單獨顯示（`FP-31`）
    Unstack,
    /// 開關 Smart Stack 的自動輪替（`FP-31`）
    ToggleAutoRotate,
    /// 顯示堆疊中的第 n 個成員（「顯示」子選單；沒有滾輪的裝置也能切換；`FP-31`）
    ShowInStack(u8),
    /// 解散整組堆疊：成員各自回到桌面上（`FP-31`）
    DissolveStack,
    /// 與桌面上第 n 個候選小工具疊成堆疊（候選清單由呼叫端提供；`FP-31`）
    StackWith(u8),
    /// 復原上一個堆疊操作（提示消失後 60 秒內；`FP-95`）
    UndoStackOp,
    /// 開啟管理中心
    OpenManager,
}

/// 一個選單項目；`command` 為 `None` 且沒有子選單時表示分隔線。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetMenuEntry {
    /// 子選單項目（非空時這一項是子選單，`command` 為 `None`）
    pub submenu: Vec<WidgetMenuEntry>,
    /// 顯示文字
    pub label: String,
    /// 指令（分隔線為 `None`）
    pub command: Option<WidgetMenuCommand>,
    /// 是否打勾（目前尺寸）
    pub checked: bool,
    /// 是否可點選
    pub enabled: bool,
}

impl WidgetMenuEntry {
    fn item(label: impl Into<String>, command: WidgetMenuCommand) -> Self {
        Self {
            submenu: Vec::new(),
            label: label.into(),
            command: Some(command),
            checked: false,
            enabled: true,
        }
    }

    fn separator() -> Self {
        Self {
            submenu: Vec::new(),
            label: String::new(),
            command: None,
            checked: false,
            enabled: false,
        }
    }
}

/// 右鍵選單中的一個設定子選單。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetMenuSetting {
    /// 設定的顯示名稱
    pub label: String,
    /// 選項：(顯示名稱, 是目前的值)
    pub options: Vec<(String, bool)>,
}

/// 產生右鍵選單所需的狀態。
#[derive(Debug, Clone, Copy)]
pub struct WidgetMenuSpec<'a> {
    /// 小工具顯示名稱（額外的實例為「名稱 2」）
    pub widget_name: &'a str,
    /// 這個小工具目前的內容可以「立即更新」
    pub can_refresh: bool,
    /// 小工具自己的動作（顯示名稱）
    pub actions: &'a [String],
    /// 可以直接在選單上改的設定
    pub settings: &'a [WidgetMenuSetting],
    /// 支援的尺寸
    pub sizes: &'a [WidgetSize],
    /// 目前尺寸
    pub current: WidgetSize,
    /// 版面未鎖定（可改尺寸、疊放、移出堆疊）
    pub can_rearrange: bool,
    /// 未達同一小工具的數量上限（可「再放一個」）
    pub can_duplicate: bool,
    /// 在 Smart Stack 中時為 `Some(是否自動輪替)`
    pub stack_auto_rotate: Option<bool>,
    /// 堆疊成員：(顯示名稱, 可以顯示)，依堆疊順序
    pub stack_members: &'a [(String, bool)],
    /// 顯示中的是 `stack_members` 的第幾個
    pub stack_current: usize,
    /// 堆疊中有成員不支援的尺寸：(尺寸, 不支援的成員名稱)；這些尺寸變灰並註明原因
    pub size_blockers: &'a [(WidgetSize, String)],
    /// 可以一起疊成堆疊的鄰近小工具：(顯示名稱, 對方已在堆疊中)，依距離排序
    pub stack_candidates: &'a [(String, bool)],
    /// 「復原疊放」等（`FP-95`）：上一個堆疊操作還能復原、而且與這張卡片有關時為它的文字（由宿主依
    /// 操作種類從 `ui_copy` 選擇）；`None` = 不列出
    pub stack_undo: Option<&'a str>,
}

/// 產生右鍵選單項目，依「復原 → 這一個 → 堆疊 → 移除 → 管理中心」分組：
///
/// - 能復原上一個堆疊操作時，第一項是「復原疊放」等（後接分隔線；版面鎖定時變灰），與 macOS「編輯」
///   選單的「復原」相同位置。
/// - 「立即更新」（取得外部資訊的小工具；最小的尺寸放不下按鈕時也能更新）。
/// - 小工具自己的動作與設定子選單（目前的值打勾），上下各一條分隔線。
/// - 「大小 ▸」由小到大列出支援的尺寸（目前尺寸打勾）；在堆疊中時改稱「堆疊大小」，整組一起改。
/// - 設定與「再放一個」。
/// - 堆疊：在堆疊中時「顯示 ▸（成員清單）」「自動輪替」「將「X」移出堆疊」「解散堆疊」；不在堆疊中時列出可以
///   一起疊成堆疊的鄰近小工具。
/// - 「從桌面移除」（在堆疊中時寫出是哪一個）。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn build_widget_menu_entries(spec: &WidgetMenuSpec<'_>) -> Vec<WidgetMenuEntry> {
    let mut entries = Vec::with_capacity(16);
    let name = spec.widget_name.trim();
    let stacked = spec.stack_auto_rotate.is_some();
    if let Some(label) = spec.stack_undo {
        entries.push(WidgetMenuEntry {
            enabled: spec.can_rearrange,
            ..WidgetMenuEntry::item(label, WidgetMenuCommand::UndoStackOp)
        });
        entries.push(WidgetMenuEntry::separator());
    }
    if spec.can_refresh {
        entries.push(WidgetMenuEntry::item(
            deskkit_common::refresh::LABEL,
            WidgetMenuCommand::Refresh,
        ));
    }
    let own = own_entries(spec);
    if !own.is_empty() {
        if spec.can_refresh {
            entries.push(WidgetMenuEntry::separator());
        }
        entries.extend(own);
        entries.push(WidgetMenuEntry::separator());
    }
    if spec.sizes.len() > 1 {
        let sizes = WidgetSize::ALL
            .into_iter()
            .filter(|size| spec.sizes.contains(size))
            .map(|size| {
                let blocker = spec
                    .size_blockers
                    .iter()
                    .find(|(s, _)| *s == size)
                    .map(|(_, who)| who.as_str());
                let label = match blocker {
                    Some(who) => format!(
                        "{}{}",
                        size.display_name(),
                        deskkit_common::ui_copy::with_name(
                            deskkit_common::ui_copy::LABEL_SIZE_UNSUPPORTED_BY,
                            who
                        )
                    ),
                    None => size.display_name().to_string(),
                };
                WidgetMenuEntry {
                    checked: size == spec.current,
                    enabled: spec.can_rearrange && size != spec.current && blocker.is_none(),
                    ..WidgetMenuEntry::item(label, WidgetMenuCommand::Resize(size))
                }
            })
            .collect();
        entries.push(WidgetMenuEntry {
            submenu: sizes,
            label: if stacked {
                deskkit_common::ui_copy::LABEL_STACK_SIZE.to_string()
            } else {
                "大小".to_string()
            },
            command: None,
            checked: false,
            enabled: true,
        });
    }
    if spec.sizes.len() > 1 || entries.last().is_some_and(|e| e.command.is_some()) {
        entries.push(WidgetMenuEntry::separator());
    }
    let configure = if name.is_empty() {
        "設定此小工具…".to_string()
    } else {
        format!("設定「{name}」…")
    };
    entries.push(WidgetMenuEntry::item(
        configure,
        WidgetMenuCommand::Configure,
    ));
    entries.push(WidgetMenuEntry {
        enabled: spec.can_duplicate,
        ..WidgetMenuEntry::item("再放一個到桌面", WidgetMenuCommand::Duplicate)
    });
    if let Some(auto_rotate) = spec.stack_auto_rotate {
        entries.push(WidgetMenuEntry::separator());
        let members: Vec<WidgetMenuEntry> = spec
            .stack_members
            .iter()
            .enumerate()
            .map(|(i, (member, available))| WidgetMenuEntry {
                // 目前這一個可選並打勾（選了不做事，與 macOS 慣例相同）；無法顯示的變灰並寫原因
                checked: i == spec.stack_current,
                enabled: *available,
                ..WidgetMenuEntry::item(
                    if *available {
                        member.clone()
                    } else {
                        deskkit_common::ui_copy::with_name(
                            deskkit_common::ui_copy::LABEL_MEMBER_UNAVAILABLE,
                            member,
                        )
                    },
                    WidgetMenuCommand::ShowInStack(u8::try_from(i).unwrap_or(u8::MAX)),
                )
            })
            .collect();
        if !members.is_empty() {
            entries.push(WidgetMenuEntry {
                submenu: members,
                label: deskkit_common::ui_copy::LABEL_SHOW_IN_STACK.to_string(),
                command: None,
                checked: false,
                enabled: true,
            });
        }
        entries.push(WidgetMenuEntry {
            checked: auto_rotate,
            ..WidgetMenuEntry::item(
                deskkit_common::ui_copy::LABEL_AUTO_ROTATE_STACK,
                WidgetMenuCommand::ToggleAutoRotate,
            )
        });
        entries.push(WidgetMenuEntry {
            enabled: spec.can_rearrange,
            ..WidgetMenuEntry::item(
                if name.is_empty() {
                    "移出堆疊".to_string()
                } else {
                    deskkit_common::ui_copy::with_name(
                        deskkit_common::ui_copy::LABEL_UNSTACK_NAMED,
                        name,
                    )
                },
                WidgetMenuCommand::Unstack,
            )
        });
        entries.push(WidgetMenuEntry {
            enabled: spec.can_rearrange,
            ..WidgetMenuEntry::item(
                deskkit_common::ui_copy::LABEL_DISSOLVE_STACK,
                WidgetMenuCommand::DissolveStack,
            )
        });
    } else if !spec.stack_candidates.is_empty() {
        entries.push(WidgetMenuEntry::separator());
        for (i, (other, other_stacked)) in spec.stack_candidates.iter().take(3).enumerate() {
            let template = if *other_stacked {
                deskkit_common::ui_copy::LABEL_JOIN_STACK_OF
            } else {
                deskkit_common::ui_copy::LABEL_STACK_WITH
            };
            let label = deskkit_common::ui_copy::with_name(template, other);
            entries.push(WidgetMenuEntry {
                enabled: spec.can_rearrange,
                ..WidgetMenuEntry::item(
                    label,
                    WidgetMenuCommand::StackWith(u8::try_from(i).unwrap_or(0)),
                )
            });
        }
    }
    entries.push(WidgetMenuEntry::separator());
    let remove = if stacked && !name.is_empty() {
        format!(
            "{}「{name}」",
            deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP
        )
    } else {
        deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP.to_string()
    };
    entries.push(WidgetMenuEntry::item(
        remove,
        WidgetMenuCommand::RemoveFromDesktop,
    ));
    entries.push(WidgetMenuEntry::separator());
    entries.push(WidgetMenuEntry::item(
        "開啟管理中心…",
        WidgetMenuCommand::OpenManager,
    ));
    entries
}

/// 小工具自己的動作與設定子選單。
fn own_entries(spec: &WidgetMenuSpec<'_>) -> Vec<WidgetMenuEntry> {
    let index = |i: usize| u8::try_from(i).unwrap_or(u8::MAX);
    let actions = spec
        .actions
        .iter()
        .enumerate()
        .map(|(i, label)| WidgetMenuEntry::item(label, WidgetMenuCommand::Action(index(i))));
    let settings = spec
        .settings
        .iter()
        .enumerate()
        .filter(|(_, setting)| !setting.options.is_empty())
        .map(|(i, setting)| WidgetMenuEntry {
            submenu: setting
                .options
                .iter()
                .enumerate()
                .map(|(k, (label, current))| WidgetMenuEntry {
                    checked: *current,
                    ..WidgetMenuEntry::item(label, WidgetMenuCommand::SetOption(index(i), index(k)))
                })
                .collect(),
            label: setting.label.clone(),
            command: None,
            checked: false,
            enabled: true,
        });
    actions.chain(settings).collect()
}

/// 開著的右鍵選單；丟掉它不會關閉選單，只是不再理會選擇。
#[derive(Debug)]
pub struct OpenWidgetMenu {
    choice: Receiver<Option<WidgetMenuCommand>>,
}

/// [`OpenWidgetMenu::poll`] 的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetMenuPoll {
    /// 使用者還沒選
    Open,
    /// 選單已關閉；按 Esc 或點選單外為 `None`
    Closed(Option<WidgetMenuCommand>),
}

impl OpenWidgetMenu {
    /// 使用者選了什麼（不等待）。
    #[must_use]
    pub fn poll(&self) -> WidgetMenuPoll {
        match self.choice.try_recv() {
            Ok(choice) => WidgetMenuPoll::Closed(choice),
            Err(TryRecvError::Empty) => WidgetMenuPoll::Open,
            Err(TryRecvError::Disconnected) => WidgetMenuPoll::Closed(None),
        }
    }

    /// 已經有結果的選單（測試宿主的處理流程用，不顯示任何視窗）。
    #[doc(hidden)]
    #[must_use]
    pub fn resolved(choice: Option<WidgetMenuCommand>) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(choice);
        Self { choice: rx }
    }
}

/// 在螢幕座標 `(x, y)`（實體像素）打開右鍵選單並立即返回；使用者選好後喚醒 UI 執行緒，
/// 以 [`OpenWidgetMenu::poll`] 取得結果。
///
/// `card` 為收到右鍵的小工具視窗，選單關閉後取回焦點。無法開啟選單時回傳 `None`。
#[must_use]
pub fn open_widget_context_menu(
    card: HWND,
    entries: Vec<WidgetMenuEntry>,
    x: i32,
    y: i32,
) -> Option<OpenWidgetMenu> {
    let commands = selectable_commands(&entries);
    let (tx, choice) = mpsc::channel();
    popup_menu::show(
        MenuPlacement {
            align: TPM_LEFTALIGN | TPM_TOPALIGN,
            at: (x, y),
            focus_after: card,
        },
        move || {
            // SAFETY: 剛建立的有效選單；交給 `popup_menu` 顯示並銷毀。
            unsafe {
                let menu = CreatePopupMenu().ok()?;
                append_menu_entries(menu, &entries, &mut 0);
                Some(menu)
            }
        },
        move |id| {
            let _ = tx.send(command_for_id(&commands, id));
            crate::runtime_loop::wake_ui_thread();
        },
    )
    .then_some(OpenWidgetMenu { choice })
}

/// 依選單 ID 的順序（從 1 開始，子選單項目依攤平後的順序）列出每個項目的指令；變灰的為 `None`。
fn selectable_commands(entries: &[WidgetMenuEntry]) -> Vec<Option<WidgetMenuCommand>> {
    let mut out = Vec::new();
    for entry in entries {
        if !entry.submenu.is_empty() {
            out.extend(selectable_commands(&entry.submenu));
        } else if entry.command.is_some() {
            out.push(entry.command.filter(|_| entry.enabled));
        }
    }
    out
}

/// 選單 ID 對應的指令（0 = 沒有選擇）。
fn command_for_id(commands: &[Option<WidgetMenuCommand>], id: usize) -> Option<WidgetMenuCommand> {
    commands.get(id.checked_sub(1)?).copied().flatten()
}

/// 把項目加入選單（子選單遞迴建立）；`last_id` 為上一個用掉的 ID，編號順序同 [`selectable_commands`]。
///
/// # Safety
/// `menu` 必須是有效的選單控制代碼。
unsafe fn append_menu_entries(menu: HMENU, entries: &[WidgetMenuEntry], last_id: &mut usize) {
    for entry in entries {
        let label = HSTRING::from(entry.label.as_str());
        // SAFETY: `menu` 由呼叫端保證有效；字串在 `AppendMenuW` 返回前存活；子選單交給父選單擁有，
        // 父選單 `DestroyMenu` 時一併銷毀。
        unsafe {
            if !entry.submenu.is_empty() {
                let Ok(sub) = CreatePopupMenu() else {
                    // 編號仍要往前走，後面的項目才對得上
                    *last_id += selectable_commands(&entry.submenu).len();
                    continue;
                };
                append_menu_entries(sub, &entry.submenu, last_id);
                if AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(label.as_ptr())).is_err() {
                    // 沒有交給父選單擁有：自己銷毀，不外洩
                    let _ = DestroyMenu(sub);
                }
                continue;
            }
            if entry.command.is_none() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                continue;
            }
            let mut flags: MENU_ITEM_FLAGS = MF_STRING;
            flags |= if entry.checked {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            if !entry.enabled {
                flags |= MF_GRAYED;
            }
            *last_id += 1;
            let _ = AppendMenuW(menu, flags, *last_id, PCWSTR(label.as_ptr()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(entries: &[WidgetMenuEntry]) -> Vec<Option<WidgetMenuCommand>> {
        entries.iter().map(|e| e.command).collect()
    }

    fn spec<'a>(
        name: &'a str,
        sizes: &'a [WidgetSize],
        current: WidgetSize,
        candidates: &'a [(String, bool)],
    ) -> WidgetMenuSpec<'a> {
        WidgetMenuSpec {
            widget_name: name,
            can_refresh: false,
            actions: &[],
            settings: &[],
            sizes,
            current,
            can_rearrange: true,
            can_duplicate: true,
            stack_auto_rotate: None,
            stack_members: &[],
            stack_current: 0,
            size_blockers: &[],
            stack_candidates: candidates,
            stack_undo: None,
        }
    }

    #[test]
    fn menu_ids_match_the_commands_including_submenus_and_greyed_items() {
        use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};

        let members = [("天氣".to_string(), true), ("股市".to_string(), false)];
        let mut stacked = spec("天氣", &[WidgetSize::Small2x2], WidgetSize::Small2x2, &[]);
        stacked.stack_auto_rotate = Some(true);
        stacked.stack_members = &members;
        stacked.can_rearrange = false;
        let entries = build_widget_menu_entries(&stacked);
        let commands = selectable_commands(&entries);
        // 沒有選擇、超出範圍
        assert_eq!(command_for_id(&commands, 0), None);
        assert_eq!(command_for_id(&commands, commands.len() + 1), None);
        // 設定、再放一個、子選單的兩個成員（第二個變灰）、自動輪替…
        assert_eq!(
            commands[..5],
            [
                Some(WidgetMenuCommand::Configure),
                Some(WidgetMenuCommand::Duplicate),
                Some(WidgetMenuCommand::ShowInStack(0)),
                None,
                Some(WidgetMenuCommand::ToggleAutoRotate),
            ]
        );
        assert_eq!(
            command_for_id(&commands, commands.len()),
            Some(WidgetMenuCommand::OpenManager)
        );

        // 真正的選單使用相同的編號（只建立、不顯示）
        // SAFETY: 本測試建立的選單，檢查後立即銷毀。
        unsafe {
            let menu = CreatePopupMenu().expect("menu");
            let mut last = 0;
            append_menu_entries(menu, &entries, &mut last);
            assert_eq!(last, commands.len());
            let bottom = GetMenuItemCount(Some(menu)) - 1;
            assert_eq!(GetMenuItemID(menu, bottom) as usize, commands.len());
            let _ = DestroyMenu(menu);
        }
    }

    #[test]
    fn an_open_menu_reports_its_choice_once_it_closes() {
        let (tx, choice) = mpsc::channel();
        let menu = OpenWidgetMenu { choice };
        assert_eq!(menu.poll(), WidgetMenuPoll::Open);
        tx.send(Some(WidgetMenuCommand::Configure)).expect("send");
        assert_eq!(
            menu.poll(),
            WidgetMenuPoll::Closed(Some(WidgetMenuCommand::Configure))
        );
        // 選單執行緒意外結束：視為沒有選擇，不會一直等
        drop(tx);
        assert_eq!(menu.poll(), WidgetMenuPoll::Closed(None));
    }

    #[test]
    fn lists_supported_sizes_with_current_checked() {
        let entries = build_widget_menu_entries(&spec(
            "時鐘",
            &[
                WidgetSize::Medium4x2,
                WidgetSize::Small2x2,
                WidgetSize::Narrow1x2,
            ],
            WidgetSize::Medium4x2,
            &[],
        ));
        assert_eq!(
            commands(&entries),
            [
                None,
                None,
                Some(WidgetMenuCommand::Configure),
                Some(WidgetMenuCommand::Duplicate),
                None,
                Some(WidgetMenuCommand::RemoveFromDesktop),
                None,
                Some(WidgetMenuCommand::OpenManager),
            ]
        );
        // 子選單由小到大；目前尺寸打勾且不可再選
        assert_eq!(entries[0].label, "大小");
        let sizes = &entries[0].submenu;
        assert_eq!(
            sizes.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["直條 1×2", "小型 2×2", "中型 4×2"]
        );
        assert_eq!(
            sizes[0].command,
            Some(WidgetMenuCommand::Resize(WidgetSize::Narrow1x2))
        );
        assert!(!sizes[0].checked && sizes[0].enabled);
        assert!(sizes[2].checked && !sizes[2].enabled);
        assert_eq!(entries[2].label, "設定「時鐘」…");
    }

    #[test]
    fn refresh_comes_first_for_widgets_that_fetch_information() {
        let entries = build_widget_menu_entries(&WidgetMenuSpec {
            can_refresh: true,
            ..spec("天氣", &[WidgetSize::Small2x2], WidgetSize::Small2x2, &[])
        });
        assert_eq!(entries[0].command, Some(WidgetMenuCommand::Refresh));
        assert_eq!(entries[0].label, "立即更新");
        assert!(entries[0].enabled);
        assert_eq!(entries[1].command, None);
    }

    #[test]
    fn the_widgets_own_actions_sit_between_refresh_and_size() {
        use WidgetMenuCommand as C;
        let actions = ["開始／暫停".to_string(), "設定時間…".to_string()];
        let settings = [WidgetMenuSetting {
            label: "模式".to_string(),
            options: vec![("倒數計時".to_string(), true), ("碼錶".to_string(), false)],
        }];
        let sizes = [WidgetSize::Small2x2, WidgetSize::Medium4x2];
        let full = WidgetMenuSpec {
            can_refresh: true,
            actions: &actions,
            settings: &settings,
            ..spec("計時", &sizes, WidgetSize::Small2x2, &[])
        };
        let entries = build_widget_menu_entries(&full);
        assert_eq!(
            commands(&entries)[..9],
            [
                Some(C::Refresh),
                None,
                Some(C::Action(0)),
                Some(C::Action(1)),
                None, // 模式 ▸
                None,
                None, // 大小 ▸
                None,
                Some(C::Configure),
            ]
        );
        let mode = &entries[4];
        assert_eq!(mode.label, "模式");
        assert_eq!(
            commands(&mode.submenu),
            [Some(C::SetOption(0, 0)), Some(C::SetOption(0, 1))]
        );
        assert!(mode.submenu[0].checked && !mode.submenu[1].checked);
        // 選單編號與子選單的順序一致
        let flat = selectable_commands(&entries);
        assert_eq!(command_for_id(&flat, 5), Some(C::SetOption(0, 1)));

        // 任何組合都不會有相連或開頭的分隔線
        for (can_refresh, actions, sizes) in [
            (false, &actions[..], &sizes[..1]),
            (false, &actions[..], &sizes[..]),
            (true, &actions[..], &sizes[..1]),
            (true, &[][..], &sizes[..1]),
        ] {
            let entries = build_widget_menu_entries(&WidgetMenuSpec {
                can_refresh,
                actions,
                settings: &[],
                sizes,
                ..full
            });
            let line = |e: &WidgetMenuEntry| e.command.is_none() && e.submenu.is_empty();
            assert!(!line(&entries[0]));
            assert!(entries.windows(2).all(|w| !(line(&w[0]) && line(&w[1]))));
        }
    }

    #[test]
    fn single_size_widget_has_no_size_items_and_locked_greys_sizes() {
        let single = build_widget_menu_entries(&WidgetMenuSpec {
            can_duplicate: false,
            ..spec("  ", &[WidgetSize::Small2x2], WidgetSize::Small2x2, &[])
        });
        // 已達數量上限：「再放一個」變灰色
        assert!(
            single
                .iter()
                .filter(|e| e.command == Some(WidgetMenuCommand::Duplicate))
                .all(|e| !e.enabled)
        );
        assert_eq!(single[0].command, Some(WidgetMenuCommand::Configure));
        assert_eq!(single[0].label, "設定此小工具…");
        assert!(single.iter().all(|e| e.submenu.is_empty()));

        let candidates = [("天氣".to_string(), false)];
        let locked = build_widget_menu_entries(&WidgetMenuSpec {
            can_rearrange: false,
            ..spec(
                "X",
                &[WidgetSize::Small2x2, WidgetSize::Large4x4],
                WidgetSize::Small2x2,
                &candidates,
            )
        });
        // 鎖定時尺寸與疊放都變灰色；移除與管理中心不受影響
        assert!(
            locked
                .iter()
                .flat_map(|e| std::iter::once(e).chain(&e.submenu))
                .filter(|e| matches!(
                    e.command,
                    Some(WidgetMenuCommand::Resize(_) | WidgetMenuCommand::StackWith(_))
                ))
                .all(|e| !e.enabled)
        );
        assert!(
            locked
                .iter()
                .filter(|e| e.command == Some(WidgetMenuCommand::RemoveFromDesktop))
                .all(|e| e.enabled)
        );
    }

    #[test]
    fn stacked_widgets_group_stack_actions_and_name_the_member() {
        let members = [
            ("時鐘".to_string(), true),
            ("天氣".to_string(), true),
            ("行事曆".to_string(), false),
        ];
        let blockers = [(WidgetSize::Medium4x2, "時鐘".to_string())];
        let entries = build_widget_menu_entries(&WidgetMenuSpec {
            stack_auto_rotate: Some(true),
            stack_members: &members,
            stack_current: 1,
            size_blockers: &blockers,
            ..spec(
                "天氣",
                &[WidgetSize::Small2x2, WidgetSize::Medium4x2],
                WidgetSize::Small2x2,
                &[],
            )
        });
        assert_eq!(
            commands(&entries),
            [
                None,
                None,
                Some(WidgetMenuCommand::Configure),
                Some(WidgetMenuCommand::Duplicate),
                None,
                None,
                Some(WidgetMenuCommand::ToggleAutoRotate),
                Some(WidgetMenuCommand::Unstack),
                Some(WidgetMenuCommand::DissolveStack),
                None,
                Some(WidgetMenuCommand::RemoveFromDesktop),
                None,
                Some(WidgetMenuCommand::OpenManager),
            ]
        );
        // 有成員不支援的尺寸變灰並註明是誰
        assert_eq!(entries[0].label, "堆疊大小");
        assert_eq!(entries[0].submenu[1].label, "中型 4×2·「時鐘」不支援");
        assert!(!entries[0].submenu[1].enabled);
        // 「顯示」子選單：目前的打勾、不可用的變灰
        let show = &entries[5];
        assert_eq!(show.label, "顯示");
        assert_eq!(
            commands(&show.submenu),
            [
                Some(WidgetMenuCommand::ShowInStack(0)),
                Some(WidgetMenuCommand::ShowInStack(1)),
                Some(WidgetMenuCommand::ShowInStack(2)),
            ]
        );
        assert!(show.submenu[0].enabled && !show.submenu[0].checked);
        assert!(show.submenu[1].checked && show.submenu[1].enabled);
        assert!(!show.submenu[2].enabled);
        assert_eq!(show.submenu[2].label, "行事曆（目前無法顯示）");
        assert!(entries[6].checked);
        assert_eq!(entries[7].label, "將「天氣」移出堆疊");
        assert_eq!(entries[8].label, "解散堆疊");
        assert_eq!(entries[10].label, "從桌面移除「天氣」");
    }

    #[test]
    fn undo_is_the_first_entry_only_when_offered() {
        // 能復原：第一項、後接分隔線
        let entries = build_widget_menu_entries(&WidgetMenuSpec {
            stack_undo: Some("復原解散堆疊"),
            ..spec("時鐘", &[WidgetSize::Small2x2], WidgetSize::Small2x2, &[])
        });
        assert_eq!(
            commands(&entries),
            [
                Some(WidgetMenuCommand::UndoStackOp),
                None,
                Some(WidgetMenuCommand::Configure),
                Some(WidgetMenuCommand::Duplicate),
                None,
                Some(WidgetMenuCommand::RemoveFromDesktop),
                None,
                Some(WidgetMenuCommand::OpenManager),
            ]
        );
        assert_eq!(entries[0].label, "復原解散堆疊");
        assert!(entries[0].enabled);
        // 版面鎖定：變灰
        let locked = build_widget_menu_entries(&WidgetMenuSpec {
            stack_undo: Some("復原移出堆疊"),
            can_rearrange: false,
            ..spec("時鐘", &[WidgetSize::Small2x2], WidgetSize::Small2x2, &[])
        });
        assert!(!locked[0].enabled);
        // 不能復原：不出現
        let plain = build_widget_menu_entries(&spec(
            "時鐘",
            &[WidgetSize::Small2x2],
            WidgetSize::Small2x2,
            &[],
        ));
        assert!(
            plain
                .iter()
                .all(|e| e.command != Some(WidgetMenuCommand::UndoStackOp))
        );
    }

    #[test]
    fn unstacked_widgets_offer_nearby_widgets_to_stack_with() {
        let candidates = [("天氣".to_string(), false), ("行事曆 2".to_string(), true)];
        let entries = build_widget_menu_entries(&spec(
            "時鐘",
            &[WidgetSize::Small2x2],
            WidgetSize::Small2x2,
            &candidates,
        ));
        let labels: Vec<&str> = entries
            .iter()
            .filter(|e| matches!(e.command, Some(WidgetMenuCommand::StackWith(_))))
            .map(|e| e.label.as_str())
            .collect();
        assert_eq!(labels, ["與「天氣」疊成堆疊", "加入「行事曆 2」所在的堆疊"]);
    }
}
