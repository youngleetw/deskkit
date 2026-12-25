//! 卡片內拖曳（manifest `drag = true` 的動作）：哪些範圍可以拖，以及拖曳時交給小工具的負載。
//!
//! 一般動作（音量）拖到哪裡就設定到哪裡，放開時再送一次位置。`drag_end = true` 的動作（播放位置）
//! 要等放開才生效：放開時送 `end:`，拖曳中斷時送 `cancel`，小工具才分得出來。

#![forbid(unsafe_code)]

use deskkit_common::WidgetManifest;
use deskkit_render::{DrawPrimitive, PrimitiveKind};

/// 一塊可拖曳的範圍：動作與按下有效的矩形（客戶區 DIP）。
#[derive(Debug, Clone, PartialEq)]
pub struct DragZone {
    pub action_id: String,
    x: f32,
    width: f32,
    hit: (f32, f32, f32, f32),
    y: f32,
    height: f32,
}

/// 按得到的最小高度 (DIP)；較矮的滑桿往上下各多接受一些。
const MIN_HIT_DIP: f32 = 24.0;

/// 拖曳的一個階段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragStep {
    /// 按住移動（按下時也有一次）
    Move(f32, f32),
    /// 放開
    End(f32, f32),
    /// 失去滑鼠（例如切換視窗）：沒有最後的位置
    Cancel,
}

impl DragZone {
    fn new(action_id: &str, prim: Option<&DrawPrimitive>, prims: &[DrawPrimitive]) -> Self {
        // 目前沒有畫出來的動作保留一個空位：拖到一半版面改變時，其他動作的索引不會移位
        let Some(prim) = prim else {
            return Self {
                action_id: action_id.to_string(),
                x: 0.0,
                width: 0.0,
                hit: (0.0, 0.0, -1.0, -1.0),
                y: 0.0,
                height: 0.0,
            };
        };
        let (top, bottom) = hit_span(prim, prims);
        Self {
            action_id: action_id.to_string(),
            x: prim.x,
            width: prim.width,
            hit: (prim.x, top, prim.width, bottom - top),
            y: prim.y,
            height: prim.height,
        }
    }

    /// 按下有效的矩形（x, y, 寬, 高）；沒有畫出來時寬高為負，按不到。
    pub const fn hit(&self) -> (f32, f32, f32, f32) {
        self.hit
    }

    /// 位置比例負載；沒有畫出來時為 `None`。
    pub fn position(&self, prefix: &str, x: f32, y: f32) -> Option<String> {
        if self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }
        let rx = ((x - self.x) / self.width).clamp(0.0, 1.0);
        let ry = ((y - self.y) / self.height).clamp(0.0, 1.0);
        Some(format!("{prefix}:{rx:.4}:{ry:.4}"))
    }

    /// 這個階段要送的負載；`None` 為不送。`ends` 為動作是否宣告 `drag_end`。
    pub fn payload(&self, step: DragStep, ends: bool) -> Option<String> {
        match step {
            DragStep::Move(x, y) => self.position("pos", x, y),
            DragStep::End(x, y) if ends => self
                .position("end", x, y)
                // 拖到一半控制項消失（換了一首沒有長度的內容）
                .or_else(|| Some("cancel".to_string())),
            DragStep::End(x, y) => self.position("pos", x, y),
            DragStep::Cancel => ends.then(|| "cancel".to_string()),
        }
    }
}

/// 垂直方向按下有效的範圍：不足 [`MIN_HIT_DIP`] 時往上下延伸，但不佔用同一欄的其他按鈕。
fn hit_span(prim: &DrawPrimitive, prims: &[DrawPrimitive]) -> (f32, f32) {
    let (top, bottom) = (prim.y, prim.y + prim.height);
    let extra = ((MIN_HIT_DIP - prim.height) * 0.5).max(0.0);
    let (mut from, mut to) = (top - extra, bottom + extra);
    for other in prims {
        let button = matches!(
            other.kind,
            PrimitiveKind::Button { .. } | PrimitiveKind::Slider { .. }
        );
        let beside = other.x >= prim.x + prim.width || other.x + other.width <= prim.x;
        if !button || beside {
            continue;
        }
        let (above, below) = (other.y + other.height, other.y);
        if above <= top {
            from = from.max(above);
        } else if below >= bottom {
            to = to.min(below);
        }
    }
    (from.min(top), to.max(bottom))
}

/// 依 manifest 宣告順序，每個 `drag` 動作一塊範圍。
pub fn zones(manifest: &WidgetManifest, prims: &[DrawPrimitive]) -> Vec<DragZone> {
    manifest
        .actions
        .iter()
        .filter(|a| a.drag)
        .map(|decl| {
            let prim = prims.iter().rev().find(|p| {
                matches!(
                    &p.kind,
                    PrimitiveKind::Button { action_id, .. }
                    | PrimitiveKind::Slider { action_id, .. } if *action_id == decl.id
                )
            });
            DragZone::new(&decl.id, prim, prims)
        })
        .collect()
}

/// 動作是否宣告 `drag_end`（放開才生效）。
pub fn ends(manifest: &WidgetManifest, action_id: &str) -> bool {
    manifest
        .actions
        .iter()
        .any(|a| a.drag && a.drag_end && a.id == action_id)
}

/// 動作是否為卡片內拖曳動作。
pub fn is_drag_action(manifest: &WidgetManifest, action_id: &str) -> bool {
    manifest.actions.iter().any(|a| a.drag && a.id == action_id)
}

#[cfg(test)]
mod tests {
    use deskkit_common::SemanticColor;

    use super::*;

    const MEDIA: &str = include_str!("../../../widgets/widget-media/manifest.toml");

    fn slider(id: &str, y: f32, height: f32) -> DrawPrimitive {
        prim(
            PrimitiveKind::Slider {
                action_id: id.to_string(),
                ratio: 0.5,
                color: SemanticColor::Accent,
            },
            (20.0, y, 100.0, height),
        )
    }

    fn button(id: &str, x: f32, y: f32) -> DrawPrimitive {
        prim(
            PrimitiveKind::Button {
                action_id: id.to_string(),
                label: String::new(),
                icon: None,
                size_hint: None,
            },
            (x, y, 40.0, 30.0),
        )
    }

    fn prim(kind: PrimitiveKind, (x, y, width, height): (f32, f32, f32, f32)) -> DrawPrimitive {
        DrawPrimitive {
            kind,
            x,
            y,
            width,
            height,
        }
    }

    fn at<'a>(zones: &'a [DragZone], id: &str) -> &'a DragZone {
        zones.iter().find(|z| z.action_id == id).expect("zone")
    }

    /// 拖到一半進度條消失：放開時不可以變成在調整音量。
    #[test]
    fn a_vanished_control_never_hands_its_drag_to_another() {
        let manifest = WidgetManifest::from_toml_str(MEDIA).expect("manifest");
        let volume = slider("volume_set", 100.0, 28.0);
        let before = zones(
            &manifest,
            &[slider("media_seek", 50.0, 16.0), volume.clone()],
        );
        let after = zones(&manifest, &[volume]);
        let index = |zones: &[DragZone], id: &str| zones.iter().position(|z| z.action_id == id);
        for id in ["media_seek", "volume_set"] {
            assert_eq!(index(&before, id), index(&after, id));
        }
        let gone = at(&after, "media_seek");
        let (x, y, w, h) = gone.hit();
        assert!(0.0 > x + w && 0.0 > y + h, "按不到");
        assert_eq!(gone.payload(DragStep::Move(5.0, 5.0), true), None);
        assert_eq!(
            gone.payload(DragStep::End(5.0, 5.0), true).as_deref(),
            Some("cancel")
        );
    }

    #[test]
    fn only_drag_end_actions_can_tell_the_release_apart() {
        let manifest = WidgetManifest::from_toml_str(MEDIA).expect("manifest");
        assert!(ends(&manifest, "media_seek") && !ends(&manifest, "volume_set"));
        assert!(is_drag_action(&manifest, "volume_set"));
        let prims = [
            slider("media_seek", 50.0, 16.0),
            slider("volume_set", 100.0, 28.0),
        ];
        let zones = zones(&manifest, &prims);
        let (seek, volume) = (at(&zones, "media_seek"), at(&zones, "volume_set"));
        let sent = |zone: &DragZone, step, ends| zone.payload(step, ends).unwrap_or_default();
        assert_eq!(
            sent(seek, DragStep::Move(70.0, 58.0), true),
            "pos:0.5000:0.5000"
        );
        assert_eq!(
            sent(seek, DragStep::End(170.0, 58.0), true),
            "end:1.0000:0.5000"
        );
        assert_eq!(sent(seek, DragStep::Cancel, true), "cancel");
        // 既有的動作照舊
        assert_eq!(
            sent(volume, DragStep::End(45.0, 114.0), false),
            "pos:0.2500:0.5000"
        );
        assert_eq!(volume.payload(DragStep::Cancel, false), None);
    }

    #[test]
    fn a_slim_bar_is_easy_to_hit_without_taking_over_buttons() {
        let manifest = WidgetManifest::from_toml_str(MEDIA).expect("manifest");
        let bar = slider("media_seek", 50.0, 16.0);
        let hit = |others: &[DrawPrimitive]| {
            let mut prims = vec![bar.clone()];
            prims.extend_from_slice(others);
            at(&zones(&manifest, &prims), "media_seek").hit()
        };
        assert_eq!(hit(&[]), (20.0, 46.0, 100.0, 24.0));
        // 下方 1 DIP 就是按鈕：只往上延伸
        assert_eq!(
            hit(&[button("next", 60.0, 67.0)]),
            (20.0, 46.0, 100.0, 21.0)
        );
        // 不在同一欄的按鈕不影響
        assert_eq!(
            hit(&[button("next", 130.0, 67.0)]),
            (20.0, 46.0, 100.0, 24.0)
        );
        assert_eq!(
            at(
                &zones(&manifest, &[slider("volume_set", 100.0, 28.0)]),
                "volume_set"
            )
            .hit(),
            (20.0, 100.0, 100.0, 28.0)
        );
    }
}
