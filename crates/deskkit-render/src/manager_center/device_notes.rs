//! 裝置電量設定頁中「認得、但沒有讀到電量」的裝置與原因，以及「列出偵測到的裝置」。
//!
//! 內容來自宿主最近一輪的結果（[`POWER_UNREAD`]、[`POWER_UNKNOWN`]），這裡不詢問任何裝置。
//! 「開始讀取」就是打開「嘗試讀取未實測的裝置」這個共用設定。

#![allow(unsafe_code)]

use deskkit_common::host_options::{POWER_UNKNOWN, POWER_UNREAD, UNREAD_WAITING};

use super::{
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, ManagerHostEvent, ManagerUiState, PageCtx,
    ROW_H_CAPTION, WindowRuntime, shared_fields,
};
use crate::RenderError;

/// 「嘗試讀取未實測的裝置」的設定鍵；頁面上有這項設定才顯示這一區。
pub const TRY_UNVERIFIED_KEY: &str = "host:try_unverified_batteries";

const START_LABEL: &str = "開始讀取";
const START_TITLE: &str = "讀取還沒有人實測過的裝置";
const START_NOTE: &str = "適用於所有裝置。只送出讀取電量的指令，隨時可以關閉";
const READING: &str = "正在讀取…";
const LIST_TITLE: &str = "列出偵測到的裝置";
const COPY_LABEL: &str = "複製";

/// 這一區的按鈕。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum DeviceHit {
    /// 開始讀取
    Start,
    /// 複製清單
    Copy,
}

impl DeviceHit {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Copy => "copy",
        }
    }
}

/// 名稱與原因。
type Row = (String, String);

/// 這一頁要顯示的內容；不是裝置電量的設定頁，或宿主還沒有結果時為 `None`。
struct Notes {
    /// 等著使用者開啟讀取的裝置
    waiting: Vec<Row>,
    /// 其他沒有讀數的裝置
    others: Vec<Row>,
    /// 不認得或對不上的裝置有幾部
    unknown: usize,
}

fn notes(ui: &ManagerUiState, w_idx: usize) -> Option<Notes> {
    let on = ui
        .widgets
        .get(w_idx)?
        .config_values
        .get(TRY_UNVERIFIED_KEY)?
        == "true";
    let unread = ui.host_options.list(POWER_UNREAD)?;
    let (mut waiting, mut others) = (Vec::new(), Vec::new());
    for option in &unread.options {
        let why = option.extra.detail.clone();
        match (option.value == UNREAD_WAITING, on) {
            (true, false) => waiting.push((option.label.clone(), why)),
            // 剛打開：宿主下一輪的結果還沒到
            (true, true) => others.push((option.label.clone(), READING.to_string())),
            (false, _) => others.push((option.label.clone(), why)),
        }
    }
    let unknown = ui.host_options.list(POWER_UNKNOWN);
    Some(Notes {
        waiting,
        others,
        unknown: unknown.map_or(0, |list| list.options.len()),
    })
}

fn list_note(unknown: usize) -> String {
    if unknown == 0 {
        "沒有同廠牌、但還不認得的裝置".to_string()
    } else {
        format!("{unknown} 個裝置還不認得。只複製型號與通道資訊，不會送出")
    }
}

/// 頁面最上方：等著使用者開啟讀取的裝置與「開始讀取」。沒有時不佔位置。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_waiting(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let rows = notes(ui, w_idx).map(|n| n.waiting).unwrap_or_default();
    if rows.is_empty() {
        return Ok(y);
    }
    let button = (START_TITLE, START_NOTE, START_LABEL, DeviceHit::Start);
    // SAFETY: 由呼叫端保證。
    unsafe { paint_card(page, ui, w_idx, &rows, button, y) }
}

/// 設定下方：其他沒有讀數的裝置與原因，最後一列為「列出偵測到的裝置」。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_unread(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    mut y: f32,
) -> Result<f32, RenderError> {
    let Some(notes) = notes(ui, w_idx) else {
        return Ok(y);
    };
    let note = list_note(notes.unknown);
    // 沒有東西可以複製時不放按鈕
    let label = if notes.unknown == 0 { "" } else { COPY_LABEL };
    // SAFETY: 由呼叫端保證。
    unsafe {
        if !notes.others.is_empty() {
            y = page.group_header("沒有讀到電量的裝置", y)?;
        }
        let button = (LIST_TITLE, note.as_str(), label, DeviceHit::Copy);
        paint_card(page, ui, w_idx, &notes.others, button, y)
    }
}

/// 一張卡片：每部裝置一列，最後一列為說明與按鈕（標籤為空字串時沒有按鈕）。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
unsafe fn paint_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    rows: &[Row],
    (title, note, label, hit): (&str, &str, &str, DeviceHit),
    mut y: f32,
) -> Result<f32, RenderError> {
    let color = page.colors.text_secondary;
    let right = page.x1 - CARD_PAD;
    // SAFETY: 由呼叫端保證。
    unsafe {
        #[allow(clippy::cast_precision_loss)]
        page.card(y, ROW_H_CAPTION * (rows.len() + 1) as f32)?;
        for (name, why) in rows {
            page.row_label(y, ROW_H_CAPTION, right, name, why, color)?;
            y += ROW_H_CAPTION;
            page.divider(y)?;
        }
        let mut label_right = right;
        if !label.is_empty() {
            let kind = match hit {
                DeviceHit::Start => ButtonKind::Primary,
                DeviceHit::Copy => ButtonKind::Normal,
            };
            let id = HitId::Device(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(right, y, ROW_H_CAPTION, label, kind, hovered)?;
            label_right = rect.left - 12.0;
            ui.hits.push(HitZone { id, rect });
        }
        page.row_label(y, ROW_H_CAPTION, label_right, title, note, color)?;
    }
    Ok(y + ROW_H_CAPTION + GROUP_GAP)
}

/// 按鈕的無障礙名稱與說明：連同是哪些裝置一起唸出來。
pub(super) fn describe(ui: &ManagerUiState, w_idx: usize, hit: DeviceHit) -> (String, String) {
    let notes = notes(ui, w_idx);
    match hit {
        DeviceHit::Start => {
            let rows = notes.map(|n| n.waiting).unwrap_or_default();
            let names: Vec<String> = rows.into_iter().map(|(name, _)| name).collect();
            let help = format!("{}。{START_NOTE}", names.join("、"));
            (START_LABEL.to_string(), help)
        }
        DeviceHit::Copy => (
            format!("{LIST_TITLE}：{COPY_LABEL}"),
            list_note(notes.map_or(0, |n| n.unknown)),
        ),
    }
}

impl WindowRuntime<'_, '_> {
    /// 按下這一區的按鈕；回傳設定是否改變。
    pub(super) fn handle_device_click(&mut self, w_idx: usize, hit: DeviceHit) -> bool {
        match hit {
            DeviceHit::Start => {
                let values = self.ui.widgets.get_mut(w_idx).map(|w| &mut w.config_values);
                let Some(switch) = values.and_then(|v| v.get_mut(TRY_UNVERIFIED_KEY)) else {
                    return false;
                };
                *switch = "true".to_string();
                shared_fields::spread(&mut self.ui.widgets, w_idx, TRY_UNVERIFIED_KEY);
                self.ui.status_banner = Some("已開始讀取，幾秒後更新".to_string());
                self.ui.animating = true;
                true
            }
            DeviceHit::Copy => {
                let mut copied = None;
                let _ = (self.on_event)(ManagerHostEvent::CopyDeviceList(&mut copied));
                let text = match copied {
                    Some(count) => format!("已複製 {count} 個裝置的資訊"),
                    None => "現在無法複製，請再試一次".to_string(),
                };
                self.ui.status_banner = Some(text);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use deskkit_common::host_options::{power_unknown, power_unread};
    use windows::Win32::Foundation::HWND;

    use super::super::tests::{form_ui, with_runtime};
    use super::*;

    fn lists(waiting: bool, unknown: usize) -> Vec<deskkit_common::host_options::HostOptionList> {
        let items = [
            ("HECATE G5 Wireless", "認得，但還沒有人實測過", waiting),
            ("雷柏 VT9 Pro", "沒有回應（關機或睡眠）", false),
        ];
        let items = items.into_iter().map(|(n, w, on)| (n.to_string(), w, on));
        vec![power_unread(items), power_unknown(unknown)]
    }

    fn device_hits(ui: &ManagerUiState) -> Vec<DeviceHit> {
        let hit = |zone: &HitZone| match zone.id {
            HitId::Device(_, hit) => Some(hit),
            _ => None,
        };
        ui.hits.iter().filter_map(hit).collect()
    }

    /// 「開始讀取」就是打開共用的開關；打開之後按鈕消失，裝置先寫「正在讀取…」。
    #[test]
    fn one_button_turns_the_shared_switch_on() {
        let copies = RefCell::new(0);
        let on_event = &mut |event: ManagerHostEvent<'_>| {
            if let ManagerHostEvent::CopyDeviceList(copied) = event {
                *copies.borrow_mut() += 1;
                *copied = Some(3);
            }
            false
        };
        let mut ui = form_ui(&[(TRY_UNVERIFIED_KEY, "false")]);
        ui.set_host_options(lists(true, 3));
        with_runtime(ui, on_event, |rt| {
            assert_eq!(device_hits(&rt.ui), [DeviceHit::Start, DeviceHit::Copy]);
            let (_, help) = describe(&rt.ui, 0, DeviceHit::Start);
            assert!(help.starts_with("HECATE G5 Wireless。"), "{help}");

            assert!(rt.handle_device_click(0, DeviceHit::Start));
            assert_eq!(
                rt.ui.to_result().shared_settings[TRY_UNVERIFIED_KEY],
                "true"
            );
            let now = notes(&rt.ui, 0).expect("內容");
            assert_eq!(now.waiting.len(), 0);
            assert_eq!(now.others[0].1, READING);

            rt.handle_click(HWND::default(), HitId::Device(0, DeviceHit::Copy));
            assert_eq!(*copies.borrow(), 1);
            let banner = rt.ui.status_banner.clone().unwrap_or_default();
            assert!(banner.contains("3 個"), "{banner}");
        });
    }

    /// 沒有這項設定的小工具不顯示；沒有東西可以複製時沒有按鈕。
    #[test]
    fn other_widgets_and_empty_lists_have_no_buttons() {
        let on_event = &mut |_: ManagerHostEvent<'_>| false;
        let mut other = form_ui(&[]);
        other.set_host_options(lists(true, 3));
        with_runtime(other, on_event, |rt| assert_eq!(device_hits(&rt.ui), []));
        let mut empty = form_ui(&[(TRY_UNVERIFIED_KEY, "false")]);
        empty.set_host_options(lists(false, 0));
        with_runtime(empty, on_event, |rt| assert_eq!(device_hits(&rt.ui), []));
    }
}
