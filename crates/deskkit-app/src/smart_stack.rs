//! Smart Stack（`FP-31`）：同尺寸的小工具疊在桌面同一個位置。
//!
//! - 桌面上只載入最上面的一個（其餘成員不建立視窗也不載入沙盒，堆疊的常駐成本等於一個小工具）。
//! - 以滾輪切換；把小工具拖到另一個同尺寸的小工具上就疊成一組；右鍵「移出堆疊」。
//! - 成員是實例鍵（`套件 ID` 或 `套件 ID#n`，`FP-30`）；同一個實例只會在一個堆疊中。
//!
//! 這裡只有純資料運算（可單元測試）；視窗的替換與位置由宿主處理。

#![forbid(unsafe_code)]

use deskkit_common::WidgetSize;
use deskkit_desktop::{RectI32, SmartStackGroup, WidgetPlacement};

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

/// 會改變堆疊組成、可以一步復原的操作（`FP-78`）。桌面上的疊放、移出、解散與從桌面移除都經過
/// [`reduce`]，操作前先以 [`snapshot_before`] 記下資料，復原就是 [`restore`] 之後重新掛載。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackOp {
    /// 把 `dragged` 疊到 `target` 上
    Onto {
        /// 被拖過去的實例
        dragged: String,
        /// 被疊住的實例
        target: String,
    },
    /// 把 `key` 移出堆疊（其餘成員留在原位）
    Unstack(String),
    /// 解散 `key` 所在的整個堆疊
    Dissolve(String),
    /// 把堆疊成員 `key` 從桌面移除（停用）
    Remove(String),
}

/// 操作的種類（決定提示文字）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackOpKind {
    /// 兩個小工具疊成新的堆疊
    Stacked,
    /// 加入既有的堆疊
    Joined,
    /// 移出堆疊
    Unstacked,
    /// 解散堆疊
    Dissolved,
    /// 從桌面移除（堆疊成員或單獨的卡片）
    Removed,
    /// 系統匣「重新排列小工具」
    Rearranged,
}

/// 一張卡片的位置：顯示中的實例鍵、螢幕與矩形（實體像素）。
pub type CardSpot = (String, String, RectI32);

/// 「重新排列小工具」之前的桌面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeskBefore {
    /// 當時的螢幕組合
    pub monitor_fp: String,
    /// 桌面上的每張卡片
    pub cards: Vec<CardSpot>,
    /// 版面檔中這個螢幕組合的位置（含暫時不在桌面上的小工具）
    pub placements: Vec<WidgetPlacement>,
}

/// `key` 現在該回到哪一張卡片的位置：同一個實例，或同一個堆疊（期間可能換了顯示的成員）。
pub fn spot_of<'a>(
    cards: &'a [CardSpot],
    stacks: &[SmartStackGroup],
    key: &str,
) -> Option<&'a CardSpot> {
    cards.iter().find(|(id, ..)| id == key).or_else(|| {
        let members = &stacks[stack_index_of(stacks, key)?].widget_ids;
        cards.iter().find(|(id, ..)| members.contains(id))
    })
}

/// 「重新排列小工具」之前記下全部卡片的位置。
pub fn snapshot_rearrange(desk: DeskBefore, stacks: &[SmartStackGroup]) -> StackSnapshot {
    let members = desk
        .cards
        .iter()
        .flat_map(|(id, ..)| {
            stack_index_of(stacks, id)
                .map_or_else(|| vec![id.clone()], |i| stacks[i].widget_ids.clone())
        })
        .collect();
    StackSnapshot {
        kind: StackOpKind::Rearranged,
        members,
        groups: Vec::new(),
        placements: Vec::new(),
        enabled_entry: None,
        desk: Some(desk),
        op_id: 0,
    }
}

/// 操作前的資料快照（一步復原用）：只記受影響的部分，其他堆疊在期間的變化（例如自動輪替）不會被蓋掉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackSnapshot {
    /// 操作種類
    pub kind: StackOpKind,
    /// 受影響的實例：被操作的實例與它們所在堆疊的全部成員
    pub members: Vec<String>,
    /// 受影響的堆疊在操作前的內容與在清單中的位置（含顯示中的是哪一個）
    pub groups: Vec<(usize, SmartStackGroup)>,
    /// 受影響實例在操作前的位置
    pub placements: Vec<WidgetPlacement>,
    /// 從桌面移除時：它在啟用清單中的位置與實例鍵
    pub enabled_entry: Option<(usize, String)>,
    /// 重新排列之前的桌面；有它時復原只把卡片移回去，不經過 [`restore`]
    pub desk: Option<DeskBefore>,
    /// 復原識別（`stack_ops::StackOps::notify` 填入操作完成後的版面世代）：提示與管理中心的「復原」
    /// 都帶著它，宿主只復原識別相同、而且之後沒有其他變更的那一個操作
    pub op_id: u64,
}

/// [`reduce`] 的結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackOutcome {
    /// 堆疊資料是否改變
    pub changed: bool,
    /// 依序接替顯示在原位置的候選成員（移出、移除時）
    pub successors: Vec<String>,
}

/// 操作直接涉及的實例。
fn op_keys(op: &StackOp) -> Vec<&str> {
    match op {
        StackOp::Onto { dragged, target } => vec![dragged.as_str(), target.as_str()],
        StackOp::Unstack(k) | StackOp::Dissolve(k) | StackOp::Remove(k) => vec![k.as_str()],
    }
}

/// 操作前記下受影響的堆疊、位置與啟用清單位置。`placement_of` 回傳實例在操作前的位置
/// （疊放時被拖過去的那一個要給拖移前的位置）。
pub fn snapshot_before(
    op: &StackOp,
    stacks: &[SmartStackGroup],
    enabled: &[String],
    placement_of: &impl Fn(&str) -> Option<WidgetPlacement>,
) -> StackSnapshot {
    let keys = op_keys(op);
    let mut groups: Vec<(usize, SmartStackGroup)> = Vec::new();
    let mut members: Vec<String> = Vec::new();
    for key in &keys {
        if let Some(i) = stack_index_of(stacks, key) {
            if !groups.iter().any(|(gi, _)| *gi == i) {
                groups.push((i, stacks[i].clone()));
            }
        }
        if !members.iter().any(|m| m == key) {
            members.push((*key).to_string());
        }
    }
    groups.sort_by_key(|(i, _)| *i);
    for (_, g) in &groups {
        for k in &g.widget_ids {
            if !members.contains(k) {
                members.push(k.clone());
            }
        }
    }
    let placements = members.iter().filter_map(|k| placement_of(k)).collect();
    let kind = match op {
        StackOp::Onto { target, .. } if stack_index_of(stacks, target).is_some() => {
            StackOpKind::Joined
        }
        StackOp::Onto { .. } => StackOpKind::Stacked,
        StackOp::Unstack(_) => StackOpKind::Unstacked,
        StackOp::Dissolve(_) => StackOpKind::Dissolved,
        StackOp::Remove(_) => StackOpKind::Removed,
    };
    let enabled_entry = match op {
        StackOp::Remove(k) => enabled.iter().position(|e| e == k).map(|i| (i, k.clone())),
        _ => None,
    };
    StackSnapshot {
        op_id: 0,
        kind,
        members,
        groups,
        placements,
        enabled_entry,
        desk: None,
    }
}

/// 套用一個堆疊操作（純資料）。桌面上的視窗與沙盒由宿主依結果處理。
pub fn reduce(
    stacks: &mut Vec<SmartStackGroup>,
    op: &StackOp,
    available: &impl Fn(&str) -> bool,
) -> StackOutcome {
    match op {
        StackOp::Onto { dragged, target } => StackOutcome {
            changed: stack_onto(stacks, dragged, target),
            successors: Vec::new(),
        },
        StackOp::Unstack(key) | StackOp::Remove(key) => {
            let before = stack_index_of(stacks, key).is_some();
            StackOutcome {
                changed: before,
                successors: remove_member(stacks, key, available),
            }
        }
        StackOp::Dissolve(key) => match stack_index_of(stacks, key) {
            Some(i) => {
                let group = stacks.remove(i);
                StackOutcome {
                    changed: true,
                    successors: group.widget_ids,
                }
            }
            None => StackOutcome::default(),
        },
    }
}

/// 一步復原：受影響的堆疊回到快照的內容（成員、順序、顯示中的成員、自動輪替），受影響實例回到原本的
/// 位置，從桌面移除的實例回到啟用清單的原位置。期間受影響實例若加入了別的堆疊，會先從那裡移出。
/// 回傳是否有改變。之後由宿主依新的資料重新掛載桌面上的卡片。
pub fn restore(
    snapshot: &StackSnapshot,
    stacks: &mut Vec<SmartStackGroup>,
    enabled: &mut Vec<String>,
    placements: &mut Vec<WidgetPlacement>,
) -> bool {
    let before = (stacks.clone(), enabled.clone(), placements.clone());
    // 以成員（而不是堆疊 ID）判斷：解散後 ID 可能被新的堆疊重用
    for stack in stacks.iter_mut() {
        let active = stack.widget_ids.get(stack.active_index).cloned();
        stack.widget_ids.retain(|k| !snapshot.members.contains(k));
        stack.active_index = active
            .and_then(|a| stack.widget_ids.iter().position(|k| *k == a))
            .unwrap_or(0);
    }
    stacks.retain(|s| s.widget_ids.len() >= 2);
    // 期間建立、剛好重用了快照中堆疊 ID 的其他堆疊改用新的 ID
    for i in 0..stacks.len() {
        if snapshot
            .groups
            .iter()
            .any(|(_, g)| g.stack_id == stacks[i].stack_id)
        {
            let mut taken: Vec<SmartStackGroup> = stacks.clone();
            taken.extend(snapshot.groups.iter().map(|(_, g)| g.clone()));
            stacks[i].stack_id = next_stack_id(&taken);
        }
    }
    for (index, group) in &snapshot.groups {
        let at = (*index).min(stacks.len());
        stacks.insert(at, group.clone());
    }
    if let Some((index, key)) = &snapshot.enabled_entry {
        if !enabled.contains(key) {
            let at = (*index).min(enabled.len());
            enabled.insert(at, key.clone());
        }
    }
    for p in &snapshot.placements {
        match placements.iter_mut().find(|x| x.stem == p.stem) {
            Some(existing) => *existing = p.clone(),
            None => placements.push(p.clone()),
        }
    }
    (stacks.clone(), enabled.clone(), placements.clone()) != before
}

/// 成員與 `members` 完全相同（同樣的順序）的堆疊（管理中心的變更以面板看到的成員比對）。
pub fn find_by_members(stacks: &[SmartStackGroup], members: &[String]) -> Option<usize> {
    stacks.iter().position(|s| s.widget_ids == members)
}

/// 管理中心「上移／下移」：把堆疊中第 `from` 個成員移到第 `to` 個；顯示中的成員不變。
pub fn move_member(stacks: &mut [SmartStackGroup], stack_id: &str, from: usize, to: usize) -> bool {
    let Some(stack) = stacks.iter_mut().find(|s| s.stack_id == stack_id) else {
        return false;
    };
    let n = stack.widget_ids.len();
    if from >= n || to >= n || from == to {
        return false;
    }
    let active = stack.widget_ids.get(stack.active_index).cloned();
    let key = stack.widget_ids.remove(from);
    stack.widget_ids.insert(to, key);
    stack.active_index = active
        .and_then(|a| stack.widget_ids.iter().position(|k| *k == a))
        .unwrap_or(0);
    true
}

/// 管理中心的自動輪替開關（以堆疊 ID 指定）；回傳是否有改變。
pub fn set_auto_rotate(stacks: &mut [SmartStackGroup], stack_id: &str, on: bool) -> bool {
    match stacks.iter_mut().find(|s| s.stack_id == stack_id) {
        Some(stack) if stack.auto_rotate != on => {
            stack.auto_rotate = on;
            true
        }
        _ => false,
    }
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

    fn place(stem: &str, col: i32) -> WidgetPlacement {
        WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: "\\\\.\\DISPLAY1".to_string(),
            grid_col: col,
            grid_row: 0,
        }
    }

    /// 以 `placements` 為操作前的位置做快照、套用操作、再復原，回傳復原後的 (堆疊, 啟用清單, 位置)。
    fn round_trip(
        op: &StackOp,
        stacks: &[SmartStackGroup],
        enabled: &[String],
        before: &[WidgetPlacement],
        after: &[WidgetPlacement],
    ) -> (Vec<SmartStackGroup>, Vec<String>, Vec<WidgetPlacement>) {
        let placement_of = |k: &str| before.iter().find(|p| p.stem == k).cloned();
        let snap = snapshot_before(op, stacks, enabled, &placement_of);
        let mut stacks = stacks.to_vec();
        let mut enabled = enabled.to_vec();
        let outcome = reduce(&mut stacks, op, &all);
        assert!(outcome.changed, "{op:?}");
        if let StackOp::Remove(k) = op {
            enabled.retain(|e| e != k);
        }
        let mut placements = after.to_vec();
        assert!(restore(&snap, &mut stacks, &mut enabled, &mut placements));
        (stacks, enabled, placements)
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| (*k).to_string()).collect()
    }

    #[test]
    fn undoing_a_stack_restores_positions_and_drops_the_new_group() {
        let stacks = vec![stack(&["x.y.z", "x.y.w"], 1)];
        let enabled = keys(&["a.b.c", "a.b.d", "x.y.z", "x.y.w"]);
        // a.b.c 從第 1 欄拖到第 5 欄的 a.b.d 上
        let before = vec![place("a.b.c", 1), place("a.b.d", 5)];
        let after = vec![place("a.b.c", 5), place("a.b.d", 5)];
        let op = StackOp::Onto {
            dragged: "a.b.c".into(),
            target: "a.b.d".into(),
        };
        let snap = snapshot_before(&op, &stacks, &enabled, &|k: &str| {
            before.iter().find(|p| p.stem == k).cloned()
        });
        assert_eq!(snap.kind, StackOpKind::Stacked);
        let (restored, en, placements) = round_trip(&op, &stacks, &enabled, &before, &after);
        assert_eq!(
            restored, stacks,
            "新堆疊移除、不相干的堆疊（含顯示中的成員）不變"
        );
        assert_eq!(en, enabled);
        assert_eq!(placements, before);
    }

    #[test]
    fn undoing_a_join_restores_the_previous_top_member() {
        let stacks = vec![stack(&["a.b.d", "a.b.e"], 1)];
        let enabled = keys(&["a.b.c", "a.b.d", "a.b.e"]);
        let before = vec![place("a.b.c", 1), place("a.b.d", 5), place("a.b.e", 5)];
        let op = StackOp::Onto {
            dragged: "a.b.c".into(),
            target: "a.b.e".into(),
        };
        let snap = snapshot_before(&op, &stacks, &enabled, &|_: &str| None);
        assert_eq!(snap.kind, StackOpKind::Joined);
        let (restored, _, mut placements) = round_trip(&op, &stacks, &enabled, &before, &[]);
        assert_eq!(restored, stacks);
        assert_eq!(restored[0].active_index, 1, "原本顯示中的成員回到最上面");
        placements.sort_by(|a, b| a.stem.cmp(&b.stem));
        assert_eq!(placements, before);
    }

    #[test]
    fn undoing_an_unstack_puts_the_member_back_on_top() {
        let mut s = stack(&["a.b.c", "a.b.d", "a.b.e"], 1);
        s.auto_rotate = true;
        let mut other = stack(&["x.y.z", "x.y.w"], 0);
        other.stack_id = "stack-2".to_string();
        let stacks = vec![other, s];
        let enabled = keys(&["a.b.c", "a.b.d", "a.b.e", "x.y.z", "x.y.w"]);
        let before = vec![place("a.b.c", 5), place("a.b.d", 5), place("a.b.e", 5)];
        // 移出後 a.b.d 滑到第 9 欄
        let after = vec![place("a.b.c", 5), place("a.b.d", 9), place("a.b.e", 5)];
        let (restored, en, placements) = round_trip(
            &StackOp::Unstack("a.b.d".into()),
            &stacks,
            &enabled,
            &before,
            &after,
        );
        assert_eq!(restored, stacks);
        assert_eq!(en, enabled);
        assert_eq!(placements, before);
    }

    #[test]
    fn undo_renames_a_new_stack_that_reused_the_dissolved_id() {
        let stacks = vec![stack(&["a.b.c", "a.b.d"], 1)];
        let mut enabled = keys(&["a.b.c", "a.b.d", "x.y.z", "x.y.w"]);
        let snap = snapshot_before(
            &StackOp::Dissolve("a.b.c".into()),
            &stacks,
            &enabled,
            &|_: &str| None,
        );
        let mut now = stacks.clone();
        assert!(reduce(&mut now, &StackOp::Dissolve("a.b.c".into()), &all).changed);
        // 解散後又疊了另一組，新的堆疊重用了同一個 ID
        assert!(stack_onto(&mut now, "x.y.z", "x.y.w"));
        assert_eq!(now[0].stack_id, stacks[0].stack_id, "ID 被重用");
        let mut placements = Vec::new();
        assert!(restore(&snap, &mut now, &mut enabled, &mut placements));
        assert_eq!(now.len(), 2, "新的堆疊不會被當成舊的刪掉");
        let restored = now
            .iter()
            .find(|s| s.widget_ids == keys(&["a.b.c", "a.b.d"]));
        assert_eq!(restored.map(|s| s.active_index), Some(1));
        let other = now
            .iter()
            .find(|s| s.widget_ids.contains(&"x.y.z".to_string()));
        assert!(
            other.is_some_and(|o| o.stack_id != stacks[0].stack_id),
            "改用新的 ID"
        );
        assert_eq!(
            find_by_members(&now, &keys(&["a.b.c", "a.b.d"])),
            now.iter()
                .position(|s| s.widget_ids == keys(&["a.b.c", "a.b.d"]))
        );
        assert_eq!(
            find_by_members(&now, &keys(&["a.b.d", "a.b.c"])),
            None,
            "順序不同就不是同一個"
        );
    }

    #[test]
    fn undoing_a_dissolve_rebuilds_the_whole_stack() {
        let stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 2)];
        let enabled = keys(&["a.b.c", "a.b.d", "a.b.e"]);
        let before = vec![place("a.b.c", 5), place("a.b.d", 5), place("a.b.e", 5)];
        let after = vec![place("a.b.c", 1), place("a.b.d", 9), place("a.b.e", 5)];
        let (restored, _, placements) = round_trip(
            &StackOp::Dissolve("a.b.d".into()),
            &stacks,
            &enabled,
            &before,
            &after,
        );
        assert_eq!(restored, stacks);
        assert_eq!(placements, before);
    }

    #[test]
    fn undoing_a_removal_re_enables_at_the_same_position() {
        let stacks = vec![stack(&["a.b.c", "a.b.d"], 0)];
        let enabled = keys(&["x.y.z", "a.b.c", "a.b.d"]);
        let before = vec![place("a.b.c", 5), place("a.b.d", 5)];
        let op = StackOp::Remove("a.b.c".into());
        let snap = snapshot_before(&op, &stacks, &enabled, &|_: &str| None);
        assert_eq!(snap.enabled_entry, Some((1, "a.b.c".to_string())));
        let (restored, en, _) = round_trip(&op, &stacks, &enabled, &before, &[]);
        assert_eq!(restored, stacks);
        assert_eq!(en, enabled);
    }

    #[test]
    fn undo_pulls_a_member_back_out_of_a_stack_it_joined_meanwhile() {
        let stacks = vec![stack(&["a.b.c", "a.b.d"], 0)];
        let enabled = keys(&["a.b.c", "a.b.d", "x.y.z", "x.y.w"]);
        let op = StackOp::Unstack("a.b.c".into());
        let snap = snapshot_before(&op, &stacks, &enabled, &|_: &str| None);
        let mut now = stacks.clone();
        let _ = reduce(&mut now, &op, &all);
        // 移出後又疊到另一組上
        assert!(stack_onto(&mut now, "a.b.c", "x.y.z"));
        now[0].widget_ids.push("x.y.w".into());
        let mut en = enabled.clone();
        let mut placements = Vec::new();
        assert!(restore(&snap, &mut now, &mut en, &mut placements));
        assert_eq!(stack_index_of(&now, "a.b.c"), stack_index_of(&now, "a.b.d"));
        let other = &now[stack_index_of(&now, "x.y.z").unwrap_or(0)];
        assert_eq!(other.widget_ids, vec!["x.y.z", "x.y.w"]);
    }

    #[test]
    fn manager_reorder_keeps_the_visible_member() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.d", "a.b.e"], 1)];
        assert!(move_member(&mut stacks, "stack-1", 2, 0));
        assert_eq!(stacks[0].widget_ids, vec!["a.b.e", "a.b.c", "a.b.d"]);
        assert_eq!(stacks[0].active_index, 2);
        assert!(!move_member(&mut stacks, "stack-1", 0, 3));
        assert!(!move_member(&mut stacks, "stack-9", 0, 1));
        assert!(set_auto_rotate(&mut stacks, "stack-1", true));
        assert!(!set_auto_rotate(&mut stacks, "stack-1", true));
    }

    #[test]
    fn auto_rotate_toggles_per_stack() {
        let mut stacks = vec![stack(&["a.b.c", "a.b.d"], 0)];
        assert_eq!(toggle_auto_rotate(&mut stacks, "a.b.d"), Some(true));
        assert_eq!(toggle_auto_rotate(&mut stacks, "a.b.c"), Some(false));
        assert_eq!(toggle_auto_rotate(&mut stacks, "x.y.z"), None);
    }
}
