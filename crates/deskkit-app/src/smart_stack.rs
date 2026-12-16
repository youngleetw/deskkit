//! Smart Stack（`FP-31`）：同尺寸的小工具疊在桌面同一個位置。
//!
//! - 桌面上只載入最上面的一個（其餘成員不建立視窗也不載入沙盒，堆疊的常駐成本等於一個小工具）。
//! - 以滾輪切換；把小工具拖到另一個同尺寸的小工具上就疊成一組；右鍵「移出堆疊」。
//! - 成員是實例鍵（`套件 ID` 或 `套件 ID#n`，`FP-30`）；同一個實例只會在一個堆疊中。
//!
//! 這裡只有純資料運算（可單元測試）；視窗的替換與位置由宿主處理。

#![forbid(unsafe_code)]

use deskkit_common::WidgetSize;
use deskkit_desktop::{SmartStackGroup, WidgetPlacement};

/// 一個堆疊最多幾個成員（與 macOS 相同的量級；太多時滾輪找不到想要的那一個）。
pub const MAX_STACK_MEMBERS: usize = 10;

/// 實例所在堆疊的索引。
#[must_use]
pub fn stack_index_of(stacks: &[SmartStackGroup], key: &str) -> Option<usize> {
    stacks
        .iter()
        .position(|s| s.widget_ids.iter().any(|k| k == key))
}

/// 堆疊目前在桌面上顯示的成員：`active_index` 指向的成員可用時就是它，否則往後找第一個可用的
/// （例如安全模式暫停了最上面的那一個）。
#[must_use]
pub fn visible_member<'a>(
    stack: &'a SmartStackGroup,
    available: &impl Fn(&str) -> bool,
) -> Option<&'a str> {
    let n = stack.widget_ids.len();
    (0..n)
        .map(|offset| &stack.widget_ids[(stack.active_index + offset) % n])
        .find(|k| available(k))
        .map(String::as_str)
}

/// 堆疊中不在桌面上顯示的成員（宿主不為它們建立視窗）。
#[must_use]
pub fn hidden_members(
    stacks: &[SmartStackGroup],
    available: &impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut hidden = Vec::new();
    for stack in stacks {
        let visible = visible_member(stack, available);
        hidden.extend(
            stack
                .widget_ids
                .iter()
                .filter(|k| Some(k.as_str()) != visible)
                .cloned(),
        );
    }
    hidden
}

/// 顯示中的成員在堆疊裡的位置與可用成員數（頁碼圓點用）；不在堆疊或只剩一個可用成員時 `None`。
#[must_use]
pub fn indicator_for(
    stacks: &[SmartStackGroup],
    key: &str,
    available: &impl Fn(&str) -> bool,
) -> Option<(usize, usize)> {
    let stack = &stacks[stack_index_of(stacks, key)?];
    let members: Vec<&String> = stack.widget_ids.iter().filter(|k| available(k)).collect();
    let pos = members.iter().position(|k| *k == key)?;
    (members.len() > 1).then_some((pos, members.len()))
}

/// 整理堆疊：移除不在啟用清單中的成員、重複出現的成員、尺寸與多數成員不同的成員（例如在管理中心
/// 改了其中一個的尺寸；同票時以顯示中的成員為準）；少於兩個成員的堆疊解散。
/// 回傳是否有改變，以及因尺寸不同而被移出的成員（它們回到桌面上另找位置）。
pub fn sanitize(
    stacks: &mut Vec<SmartStackGroup>,
    enabled: &[String],
    size_of: &impl Fn(&str) -> Option<WidgetSize>,
) -> (bool, Vec<String>) {
    let before = stacks.clone();
    let mut seen: Vec<String> = Vec::new();
    let mut popped: Vec<String> = Vec::new();
    for stack in stacks.iter_mut() {
        let active_key = stack.widget_ids.get(stack.active_index).cloned();
        // 同一堆疊內與跨堆疊的重複成員都只保留第一次出現的
        stack.widget_ids.retain(|k| {
            let keep = enabled.contains(k) && !seen.contains(k);
            if keep {
                seen.push(k.clone());
            }
            keep
        });
        let anchor = active_key
            .filter(|k| stack.widget_ids.contains(k))
            .or_else(|| stack.widget_ids.first().cloned());
        if let Some(anchor_size) = majority_size(&stack.widget_ids, anchor.as_deref(), size_of) {
            let (keep, out): (Vec<String>, Vec<String>) = stack
                .widget_ids
                .drain(..)
                // 尺寸未知（套件暫時找不到）的成員留著，套件回來後照常在堆疊中
                .partition(|k| size_of(k).is_none_or(|s| s == anchor_size));
            stack.widget_ids = keep;
            popped.extend(out);
        }
        if stack.widget_ids.len() > MAX_STACK_MEMBERS {
            // 超過上限的成員回到桌面上單獨顯示（不直接丟掉）
            popped.extend(stack.widget_ids.split_off(MAX_STACK_MEMBERS));
        }
        stack.active_index = anchor
            .and_then(|a| stack.widget_ids.iter().position(|k| *k == a))
            .unwrap_or(0);
        if stack.active_index >= stack.widget_ids.len() {
            stack.active_index = 0;
        }
    }
    stacks.retain(|s| s.widget_ids.len() >= 2);
    (*stacks != before, popped)
}

/// 成員中最多人使用的尺寸；同票時偏向 `prefer` 的尺寸。
fn majority_size(
    members: &[String],
    prefer: Option<&str>,
    size_of: &impl Fn(&str) -> Option<WidgetSize>,
) -> Option<WidgetSize> {
    let sizes: Vec<WidgetSize> = members.iter().filter_map(|k| size_of(k)).collect();
    let preferred = prefer.and_then(size_of);
    let count = |s: WidgetSize| sizes.iter().filter(|x| **x == s).count();
    sizes
        .iter()
        .copied()
        .max_by_key(|s| (count(*s), Some(*s) == preferred))
}

/// 讓同一堆疊的成員都記在桌面上顯示中那一個的位置：換成其他成員、或顯示中的成員被移除時，
/// 接替的成員出現在同一個地方。`mounted` 判斷實例目前是否在桌面上。
pub fn sync_member_placements(
    placements: &mut Vec<WidgetPlacement>,
    stacks: &[SmartStackGroup],
    mounted: &impl Fn(&str) -> bool,
) {
    for stack in stacks {
        let Some(anchor) = stack
            .widget_ids
            .iter()
            .find(|k| mounted(k))
            .and_then(|k| placements.iter().find(|p| p.stem == *k))
            .cloned()
        else {
            continue;
        };
        placements.retain(|p| p.stem == anchor.stem || !stack.widget_ids.contains(&p.stem));
        for key in stack.widget_ids.iter().filter(|k| **k != anchor.stem) {
            placements.push(WidgetPlacement {
                stem: key.clone(),
                ..anchor.clone()
            });
        }
    }
}

/// 從桌面上顯示中的 `key` 往 `delta` 方向（正 = 下一個）依序可換到的成員，最近的在前。
/// `wrap` 為 `false` 時到兩端就停（滾輪與點圓點：到底時回彈，不繞回）；為 `true` 時繞一圈
/// （自動輪替）。`key` 不在堆疊中或沒有其他可用成員時回傳空清單。以 `key` 定位而非 `active_index`，
/// 兩者不同步時也不會換到自己。
#[must_use]
pub fn next_members(
    stacks: &[SmartStackGroup],
    key: &str,
    delta: i32,
    available: &impl Fn(&str) -> bool,
    wrap: bool,
) -> Vec<String> {
    let Some(i) = stack_index_of(stacks, key) else {
        return Vec::new();
    };
    let members: Vec<&String> = stacks[i]
        .widget_ids
        .iter()
        .filter(|k| *k == key || available(k))
        .collect();
    let Some(pos) = members.iter().position(|k| *k == key) else {
        return Vec::new();
    };
    let n = members.len();
    let forward = delta >= 0;
    (1..n)
        .filter_map(|step| {
            let target = if forward {
                pos + step
            } else {
                pos.checked_sub(step).unwrap_or(pos + n - step)
            };
            if !wrap && (target >= n || (!forward && step > pos)) {
                return None;
            }
            Some(members[target % n].clone())
        })
        .collect()
}

/// 可用成員中第 `index` 個（頁碼圓點的順序）。
#[must_use]
pub fn available_member_at(
    stacks: &[SmartStackGroup],
    key: &str,
    index: usize,
    available: &impl Fn(&str) -> bool,
) -> Option<String> {
    let stack = &stacks[stack_index_of(stacks, key)?];
    stack
        .widget_ids
        .iter()
        .filter(|k| *k == key || available(k))
        .nth(index)
        .cloned()
}

/// `to` 相對於 `from` 在堆疊中的方向（正 = 往後）；轉場依此決定滑動方向。
#[must_use]
pub fn direction_between(stacks: &[SmartStackGroup], from: &str, to: &str) -> i32 {
    stack_index_of(stacks, from)
        .and_then(|i| {
            let ids = &stacks[i].widget_ids;
            let a = ids.iter().position(|k| k == from)?;
            let b = ids.iter().position(|k| k == to)?;
            Some(if b >= a { 1 } else { -1 })
        })
        .unwrap_or(1)
}

/// 把 `dragged` 疊到 `target` 上（`dragged` 成為最上面的一個）。`target` 已在堆疊中時加入那個堆疊，
/// 否則兩者組成新堆疊。`dragged` 本身已在堆疊中、兩者相同或堆疊已滿時不做事並回傳 `false`。
pub fn stack_onto(stacks: &mut Vec<SmartStackGroup>, dragged: &str, target: &str) -> bool {
    if dragged == target || stack_index_of(stacks, dragged).is_some() {
        return false;
    }
    if let Some(i) = stack_index_of(stacks, target) {
        let stack = &mut stacks[i];
        if stack.widget_ids.len() >= MAX_STACK_MEMBERS {
            return false;
        }
        let at = stack
            .widget_ids
            .iter()
            .position(|k| k == target)
            .unwrap_or(stack.active_index);
        stack.widget_ids.insert(at, dragged.to_string());
        stack.active_index = at;
        return true;
    }
    let id = next_stack_id(stacks);
    stacks.push(SmartStackGroup {
        stack_id: id,
        widget_ids: vec![dragged.to_string(), target.to_string()],
        active_index: 0,
        auto_rotate: false,
    });
    true
}

/// 把成員移出堆疊。回傳依序接替它顯示在原位置的候選成員（可用的優先；
/// 堆疊只剩一個時解散，剩下的那一個照常顯示）；不在堆疊中時回傳空清單。
pub fn remove_member(
    stacks: &mut Vec<SmartStackGroup>,
    key: &str,
    available: &impl Fn(&str) -> bool,
) -> Vec<String> {
    let Some(i) = stack_index_of(stacks, key) else {
        return Vec::new();
    };
    let stack = &mut stacks[i];
    let Some(pos) = stack.widget_ids.iter().position(|k| k == key) else {
        return Vec::new();
    };
    stack.widget_ids.remove(pos);
    let n = stack.widget_ids.len();
    if n == 0 {
        stacks.remove(i);
        return Vec::new();
    }
    // 從被移出的位置往後找（與滾輪「下一個」相同的順序），可用的成員排前面
    let start = pos % n;
    let mut order: Vec<String> = (0..n)
        .map(|offset| stack.widget_ids[(start + offset) % n].clone())
        .collect();
    order.sort_by_key(|k| !available(k));
    if let Some(first) = order.first() {
        stack.active_index = stack
            .widget_ids
            .iter()
            .position(|k| k == first)
            .unwrap_or(0);
    }
    if n < 2 {
        stacks.remove(i);
    }
    order
}

/// 把堆疊顯示中的成員設為 `key`（接替成員載入失敗、改用下一個候選時）。
pub fn set_active(stacks: &mut [SmartStackGroup], key: &str) {
    if let Some(i) = stack_index_of(stacks, key) {
        let stack = &mut stacks[i];
        if let Some(pos) = stack.widget_ids.iter().position(|k| k == key) {
            stack.active_index = pos;
        }
    }
}

/// 開關堆疊的自動輪替；回傳新狀態（不在堆疊中時 `None`）。
pub fn toggle_auto_rotate(stacks: &mut [SmartStackGroup], key: &str) -> Option<bool> {
    let stack = &mut stacks[stack_index_of(stacks, key)?];
    stack.auto_rotate = !stack.auto_rotate;
    Some(stack.auto_rotate)
}

/// 新堆疊的識別碼（`stack-<n>`，不與既有的重複）。
fn next_stack_id(stacks: &[SmartStackGroup]) -> String {
    let n = stacks
        .iter()
        .filter_map(|s| s.stack_id.strip_prefix("stack-")?.parse::<u32>().ok())
        .max()
        .map_or(1, |m| m + 1);
    format!("stack-{n}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(keys: &[&str], active: usize) -> SmartStackGroup {
        SmartStackGroup {
            stack_id: "stack-1".to_string(),
            widget_ids: keys.iter().map(|k| (*k).to_string()).collect(),
            active_index: active,
            auto_rotate: false,
        }
    }

    fn all(_: &str) -> bool {
        true
    }

    #[test]
    fn only_the_visible_member_is_loaded() {
        let stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 1)];
        assert_eq!(visible_member(&stacks[0], &all), Some("a.b.d"));
        assert_eq!(hidden_members(&stacks, &all), vec!["a.b.c", "a.b.e"]);
        // 最上面的一個暫停時，往後找可用的成員
        let paused = |k: &str| k != "a.b.d";
        assert_eq!(visible_member(&stacks[0], &paused), Some("a.b.e"));
        assert_eq!(indicator_for(&stacks, "a.b.e", &paused), Some((1, 2)));
        assert_eq!(indicator_for(&stacks, "x.y.z", &all), None);
    }

    #[test]
    fn stepping_stops_at_the_ends_unless_rotating() {
        let stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 0)];
        assert_eq!(
            next_members(&stacks, "a.b.c", 1, &all, false),
            vec!["a.b.d", "a.b.e"]
        );
        // 第一個往上：滾輪不繞回（回彈）；自動輪替繞一圈
        assert_eq!(
            next_members(&stacks, "a.b.c", -1, &all, false),
            Vec::<String>::new()
        );
        assert_eq!(
            next_members(&stacks, "a.b.c", -1, &all, true),
            vec!["a.b.e", "a.b.d"]
        );
        assert_eq!(
            next_members(&stacks, "a.b.e", 1, &all, true),
            vec!["a.b.c", "a.b.d"]
        );
        // 暫停的成員略過；不在堆疊中沒有候選
        let no_d = |k: &str| k != "a.b.d";
        assert_eq!(
            next_members(&stacks, "a.b.c", 1, &no_d, false),
            vec!["a.b.e"]
        );
        assert_eq!(
            next_members(&stacks, "x.y.z", 1, &all, true),
            Vec::<String>::new()
        );
        assert_eq!(
            available_member_at(&stacks, "a.b.c", 1, &no_d).as_deref(),
            Some("a.b.e")
        );
        assert_eq!(direction_between(&stacks, "a.b.e", "a.b.c"), -1);
    }

    #[test]
    fn dropping_onto_a_widget_creates_or_joins_a_stack_on_top() {
        let mut stacks = Vec::new();
        assert!(stack_onto(&mut stacks, "a.b.c", "a.b.d"));
        assert_eq!(stacks[0].widget_ids, vec!["a.b.c", "a.b.d"]);
        assert_eq!(stacks[0].active_index, 0);
        // 疊到既有堆疊顯示中的成員上：插在它前面並成為顯示中的成員
        stacks[0].active_index = 1;
        assert!(stack_onto(&mut stacks, "a.b.e", "a.b.d"));
        assert_eq!(stacks[0].widget_ids, vec!["a.b.c", "a.b.e", "a.b.d"]);
        assert_eq!(stacks[0].active_index, 1);
        // 已在堆疊中的不能再疊；自己疊自己不算
        assert!(!stack_onto(&mut stacks, "a.b.c", "x.y.z"));
        assert!(!stack_onto(&mut stacks, "x.y.z", "x.y.z"));
        assert!(stack_onto(&mut stacks, "x.y.z", "x.y.w"));
        assert_eq!(stacks[1].stack_id, "stack-2");
    }

    #[test]
    fn removing_members_hands_the_spot_over_and_dissolves_pairs() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 1)];
        assert_eq!(
            remove_member(&mut stacks, "a.b.d", &all),
            vec!["a.b.e", "a.b.c"]
        );
        assert_eq!(stacks[0].widget_ids, vec!["a.b.c", "a.b.e"]);
        assert_eq!(stacks[0].active_index, 1);
        assert_eq!(remove_member(&mut stacks, "a.b.e", &all), vec!["a.b.c"]);
        assert_eq!(stacks, Vec::new());
        assert_eq!(
            remove_member(&mut stacks, "a.b.c", &all),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_successor_skips_paused_members() {
        // 最上面的 a.b.c 被安全模式暫停、畫面上顯示的是 a.b.d：移出 a.b.d 後由 a.b.e 接替
        let mut stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 0)];
        let paused = |k: &str| k != "a.b.c";
        assert_eq!(
            remove_member(&mut stacks, "a.b.d", &paused),
            vec!["a.b.e", "a.b.c"]
        );
        assert_eq!(visible_member(&stacks[0], &paused), Some("a.b.e"));
    }

    #[test]
    fn duplicates_inside_one_stack_are_dropped() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.c", "a.b.d"], 0)];
        let enabled: Vec<String> = ["a.b.c", "a.b.d"]
            .iter()
            .map(|k| (*k).to_string())
            .collect();
        let (changed, _) = sanitize(&mut stacks, &enabled, &|_: &str| Some(WidgetSize::Small2x2));
        assert!(changed);
        assert_eq!(stacks[0].widget_ids, vec!["a.b.c", "a.b.d"]);
    }

    #[test]
    fn sanitizing_drops_disabled_duplicate_and_mismatched_members() {
        let mut stacks = vec![
            stack(&["a.b.c", "a.b.d", "a.b.e", "a.b.f"], 1),
            stack(&["a.b.c", "x.y.z"], 0),
        ];
        let enabled: Vec<String> = ["a.b.c", "a.b.d", "a.b.f", "x.y.z"]
            .iter()
            .map(|k| (*k).to_string())
            .collect();
        let size_of = |k: &str| {
            Some(if k == "a.b.f" {
                WidgetSize::Large4x4
            } else {
                WidgetSize::Small2x2
            })
        };
        let (changed, popped) = sanitize(&mut stacks, &enabled, &size_of);
        assert!(changed);
        assert_eq!(popped, vec!["a.b.f".to_string()]);
        // 第二組的 a.b.c 已在第一組：只剩 x.y.z 一個而解散
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].widget_ids, vec!["a.b.c", "a.b.d"]);
        assert_eq!(stacks[0].active_index, 1);
        let (changed, _) = sanitize(&mut stacks, &enabled, &size_of);
        assert!(!changed);
    }

    #[test]
    fn resizing_the_visible_member_moves_only_it_out() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 0)];
        let enabled: Vec<String> = ["a.b.c", "a.b.d", "a.b.e"]
            .iter()
            .map(|k| (*k).to_string())
            .collect();
        let size_of = |k: &str| {
            Some(if k == "a.b.c" {
                WidgetSize::Medium4x2
            } else {
                WidgetSize::Small2x2
            })
        };
        let (_, popped) = sanitize(&mut stacks, &enabled, &size_of);
        assert_eq!(popped, vec!["a.b.c".to_string()]);
        assert_eq!(stacks[0].widget_ids, vec!["a.b.d", "a.b.e"]);
    }

    #[test]
    fn members_share_the_visible_members_placement() {
        let stacks = vec![stack(&["a.b.c", "a.b.d"], 1)];
        let at = |stem: &str, col: i32| WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: String::new(),
            grid_col: col,
            grid_row: 0,
        };
        let mut placements = vec![at("a.b.c", 1), at("a.b.d", 5), at("x.y.z", 9)];
        sync_member_placements(&mut placements, &stacks, &|k: &str| k == "a.b.d");
        let col_of = |k: &str| placements.iter().find(|p| p.stem == k).map(|p| p.grid_col);
        assert_eq!(col_of("a.b.c"), Some(5));
        assert_eq!(col_of("a.b.d"), Some(5));
        assert_eq!(col_of("x.y.z"), Some(9));
        assert_eq!(placements.len(), 3);
    }

    #[test]
    fn auto_rotate_toggles_per_stack() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.d"], 0)];
        assert_eq!(toggle_auto_rotate(&mut stacks, "a.b.d"), Some(true));
        assert_eq!(toggle_auto_rotate(&mut stacks, "a.b.c"), Some(false));
        assert_eq!(toggle_auto_rotate(&mut stacks, "x.y.z"), None);
    }
}
