//! 管理中心「系統」頁的「更新速度」：一列分段控制與一句說明。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use deskkit_common::update_rate::UpdateRate;

use super::{GROUP_GAP, HitId, HitZone, ManagerUiState, PageCtx};
use crate::RenderError;

const TITLE: &str = "更新速度";
/// 列上的說明。
pub(super) const CAPTION: &str = "系統數字每 2 秒、每秒或每 0.5 秒更新一次";

/// 分段滑塊的位置。
pub(super) const fn position(rate: UpdateRate) -> f32 {
    match rate {
        UpdateRate::Saver => 0.0,
        UpdateRate::Standard => 1.0,
        UpdateRate::Fast => 2.0,
    }
}

/// 點了第 `idx` 段；選擇改變時回傳 `true`。
pub(super) fn choose(ui: &mut ManagerUiState, idx: usize) -> bool {
    let rate = UpdateRate::from_index(idx);
    if rate == ui.update_rate {
        return false;
    }
    ui.update_rate = rate;
    ui.animating = true;
    true
}

/// 第 `idx` 段給螢幕閱讀器的（名稱、群組名稱、是否選取）。
pub(super) fn describe(ui: &ManagerUiState, idx: usize) -> (&'static str, &'static str, bool) {
    let name = UpdateRate::LABELS.get(idx).copied().unwrap_or(TITLE);
    (name, TITLE, ui.update_rate.index() == idx)
}

/// 畫這一列；回傳下一個群組的 Y 座標。
pub(super) unsafe fn paint_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let labels = &UpdateRate::LABELS;
    let height = page.choice_row_height_captioned(TITLE, CAPTION, labels);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    let zones = unsafe {
        page.card(y, height)?;
        page.choice_row_captioned(y, TITLE, CAPTION, labels, ui.rate_seg_x.current)?
    };
    for (i, rect) in zones.into_iter().enumerate() {
        ui.hits.push(HitZone {
            id: HitId::UpdateRateSeg(i),
            rect,
        });
    }
    Ok(y + height + GROUP_GAP)
}

#[cfg(test)]
mod tests {
    use super::super::tests::form_ui;
    use super::*;

    #[test]
    fn choosing_a_speed_reaches_the_host_and_the_same_one_does_not() {
        let mut ui = form_ui(&[]);
        assert_eq!(ui.update_rate, UpdateRate::Standard);
        assert!(!choose(&mut ui, 1));
        assert!(choose(&mut ui, 2));
        assert_eq!(ui.to_result().update_rate, UpdateRate::Fast);
        assert!(describe(&ui, 2).2 && !describe(&ui, 1).2);
        for (i, rate) in UpdateRate::ALL.into_iter().enumerate() {
            assert!((position(rate) - f32::from(u8::try_from(i).unwrap())).abs() < f32::EPSILON);
        }
    }
}
