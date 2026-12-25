//! 桌面卡片是不是被其他程式的視窗整張擋住。
//!
//! 判斷（[`covered_cards`]）是純函式，與讀取視窗狀態（[`read_desk`]）分開。原則：**不確定就當作看得到**。
//! 只有確定不透明的一般視窗才算擋得住；半透明、特殊形狀、隱形（其他虛擬桌面）或讀不到狀態的都不算。
//! 全部是唯讀查詢，不對其他視窗送訊息，也不讀取視窗標題。

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_SYSTEMBACKDROP_TYPE, DWMWINDOWATTRIBUTE,
    DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{GetWindowRgnBox, RGN_ERROR, SIMPLEREGION};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, EnumWindows,
    GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetShellWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed, OBJID_WINDOW, WINDOW_LONG_PTR_INDEX, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::BOOL;

use crate::grid::RectI32;

/// 沒有最大化的視窗四周不算擋得住的寬度（DIP）：圓角（8）加上邊框。
const EDGE_DIP: i32 = 10;
/// `DWMSBT_TRANSIENTWINDOW`：壓克力背景看得到後面的視窗（雲母只看得到桌布，擋得住卡片）。
const BACKDROP_ACRYLIC: u32 = 3;

/// 一張桌面卡片。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Card {
    /// 視窗代碼
    pub hwnd: isize,
    /// 卡片本體
    pub rect: RectI32,
    /// 四周投影的寬度
    pub outset: i32,
}

/// 一個螢幕。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// 完整範圍
    pub bounds: RectI32,
    /// 工作列以外的範圍
    pub work: RectI32,
}

/// 視窗的形狀。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// 沒有設定，就是整個視窗
    Whole,
    /// 裁成一個矩形（螢幕座標）
    Rect(RectI32),
    /// 其他形狀，或讀不到
    Odd,
}

/// 判斷一個視窗擋不擋得住所需的事實。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct WindowFacts {
    /// 視窗代碼
    pub hwnd: isize,
    /// 看得到的外框（不含系統陰影）；讀不到時為 `None`
    pub bounds: Option<RectI32>,
    /// 形狀
    pub shape: Shape,
    /// `WS_VISIBLE`
    pub visible: bool,
    /// 已最小化
    pub minimized: bool,
    /// 已最大化
    pub maximized: bool,
    /// 隱形：在其他虛擬桌面、暫停的市集 App，或讀不到
    pub cloaked: bool,
    /// `DeskKit` 自己的視窗
    pub own: bool,
    /// 視窗樣式
    pub style: u32,
    /// 延伸樣式
    pub ex_style: u32,
    /// `DWMWA_SYSTEMBACKDROP_TYPE`
    pub backdrop: u32,
    /// 視窗的 DPI
    pub dpi: u32,
}

/// 桌面上的視窗。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Desk {
    /// 由上到下
    pub windows: Vec<WindowFacts>,
    /// 使用者正在看桌面、工作列或切換視窗：視窗的位置與透明度隨時會變，全部當作看得到
    pub at_shell: bool,
}

fn intersect(a: RectI32, b: RectI32) -> Option<RectI32> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (width, height) = (a.right().min(b.right()) - x, a.bottom().min(b.bottom()) - y);
    (width > 0 && height > 0).then(|| RectI32::new(x, y, width, height))
}

const fn grow(r: RectI32, by: i32) -> RectI32 {
    RectI32::new(r.x - by, r.y - by, r.width + 2 * by, r.height + 2 * by)
}

/// `area` 扣掉 `cut` 之後剩下的矩形，加到 `rest`。
fn subtract(area: RectI32, cut: RectI32, rest: &mut Vec<RectI32>) {
    let Some(hole) = intersect(area, cut) else {
        rest.push(area);
        return;
    };
    let middle = (hole.y, hole.height);
    for (x, y, width, height) in [
        (area.x, area.y, area.width, hole.y - area.y),
        (
            area.x,
            hole.bottom(),
            area.width,
            area.bottom() - hole.bottom(),
        ),
        (area.x, middle.0, hole.x - area.x, middle.1),
        (
            hole.right(),
            middle.0,
            area.right() - hole.right(),
            middle.1,
        ),
    ] {
        if width > 0 && height > 0 {
            rest.push(RectI32::new(x, y, width, height));
        }
    }
}

/// 這個視窗確定不透明的範圍；不確定時為 `None`。
#[must_use]
pub fn opaque_area(window: &WindowFacts, screens: &[Screen]) -> Option<RectI32> {
    let see_through =
        WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOOLWINDOW.0;
    if !window.visible
        || window.minimized
        || window.cloaked
        || window.own
        || window.ex_style & see_through != 0
        || window.style & WS_CAPTION.0 != WS_CAPTION.0
        || window.backdrop == BACKDROP_ACRYLIC
    {
        return None;
    }
    let bounds = window.bounds?;
    let area = if window.maximized {
        // 最大化的視窗在螢幕外還有幾個像素的邊框，不算擋住隔壁的螢幕
        let (cx, cy) = (bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
        let screen = screens
            .iter()
            .find(|s| intersect(s.bounds, RectI32::new(cx, cy, 1, 1)).is_some())?;
        intersect(bounds, screen.bounds)?
    } else {
        let dpi = i32::try_from(window.dpi.max(96)).unwrap_or(96);
        let edge = (EDGE_DIP * dpi + 95) / 96;
        let inner = grow(bounds, -edge);
        (inner.width > 0 && inner.height > 0).then_some(inner)?
    };
    match window.shape {
        Shape::Whole => Some(area),
        Shape::Rect(shape) => intersect(area, shape),
        Shape::Odd => None,
    }
}

/// 每張卡片是不是整張（連同投影）被上面的視窗擋住；結果與 `cards` 順序相同。
#[must_use]
pub fn covered_cards(desk: &Desk, screens: &[Screen], cards: &[Card]) -> Vec<bool> {
    cards
        .iter()
        .map(|card| !desk.at_shell && is_covered(&desk.windows, screens, card))
        .collect()
}

fn is_covered(windows: &[WindowFacts], screens: &[Screen], card: &Card) -> bool {
    // 找不到卡片的視窗：不知道誰在它上面
    let Some(place) = windows.iter().position(|w| w.hwnd == card.hwnd) else {
        return false;
    };
    let mut left: Vec<RectI32> = screens
        .iter()
        .filter_map(|s| intersect(card.rect, s.bounds))
        .collect();
    if left.is_empty() {
        return false;
    }
    // 投影只看工作列以外的部分：最大化的視窗不會蓋到工作列後面
    let shadow = grow(card.rect, card.outset.max(0));
    left.extend(screens.iter().filter_map(|s| intersect(shadow, s.work)));
    for above in &windows[..place] {
        let Some(area) = opaque_area(above, screens) else {
            continue;
        };
        let mut rest = Vec::with_capacity(left.len());
        for piece in left {
            subtract(piece, area, &mut rest);
        }
        left = rest;
        if left.is_empty() {
            return true;
        }
    }
    false
}

/// 擋得住任何一張卡片（部分也算）的視窗：之後只要重新讀取它們，就知道結論是否還成立。
#[must_use]
pub fn occluders(desk: &Desk, screens: &[Screen], cards: &[Card]) -> Vec<WindowFacts> {
    desk.windows
        .iter()
        .filter(|w| {
            opaque_area(w, screens).is_some_and(|area| {
                cards
                    .iter()
                    .any(|c| area.intersects(grow(c.rect, c.outset.max(0))))
            })
        })
        .copied()
        .collect()
}

/// 這些視窗的狀態與當時完全相同，使用者也沒有在看工作列或切換視窗。
#[must_use]
pub fn unchanged(windows: &[WindowFacts]) -> bool {
    !at_shell()
        && windows
            .iter()
            .all(|w| read_window(HWND(w.hwnd as *mut core::ffi::c_void)) == *w)
}

/// 目前的前景視窗代碼；沒有時為 0。
#[must_use]
pub fn foreground_id() -> isize {
    // SAFETY: 唯讀查詢。
    unsafe { GetForegroundWindow() }.0 as isize
}

/// 讀取所有看得到的視窗（由上到下）；失敗時為 `None`。
#[must_use]
pub fn read_desk() -> Option<Desk> {
    let mut handles: Vec<isize> = Vec::with_capacity(256);
    // SAFETY: `collect_window` 只在這個呼叫期間使用 `handles` 的指標，且在同一個執行緒上同步執行。
    unsafe { EnumWindows(Some(collect_window), LPARAM((&raw mut handles) as isize)) }.ok()?;
    let windows = handles
        .into_iter()
        .map(|h| HWND(h as *mut core::ffi::c_void))
        // SAFETY: 唯讀查詢，對已關閉的視窗回傳假。
        .filter(|h| unsafe { IsWindowVisible(*h).as_bool() && !IsIconic(*h).as_bool() })
        .map(read_window)
        .collect();
    Some(Desk {
        windows,
        at_shell: at_shell(),
    })
}

unsafe extern "system" fn collect_window(hwnd: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `list` 是 `read_desk` 傳入、在列舉期間有效且沒有其他參考的 `Vec<isize>`。
    unsafe { (*(list.0 as *mut Vec<isize>)).push(hwnd.0 as isize) };
    true.into()
}

fn attribute<T: Default>(hwnd: HWND, which: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    let size = u32::try_from(std::mem::size_of::<T>()).ok()?;
    // SAFETY: `value` 是大小為 `size` 的可寫入區域變數；`T` 只用於這幾個屬性規定的 `u32` 與 `RECT`。
    unsafe { DwmGetWindowAttribute(hwnd, which, (&raw mut value).cast(), size) }
        .is_ok()
        .then_some(value)
}

const fn rect_of(r: RECT) -> RectI32 {
    RectI32::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

fn process_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: 唯讀查詢，輸出參數為區域變數；無效視窗時維持 0。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    pid
}

/// 視窗樣式只用低 32 位元。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn style_of(hwnd: HWND, which: WINDOW_LONG_PTR_INDEX) -> u32 {
    // SAFETY: 唯讀查詢，對已關閉的視窗回傳 0。
    unsafe { GetWindowLongPtrW(hwnd, which) as u32 }
}

fn read_shape(hwnd: HWND) -> Shape {
    let (mut region, mut frame) = (RECT::default(), RECT::default());
    // SAFETY: 唯讀查詢，輸出參數為區域變數。
    unsafe {
        match GetWindowRgnBox(hwnd, &raw mut region) {
            // 沒有設定形狀時回傳 `ERROR`
            RGN_ERROR => Shape::Whole,
            SIMPLEREGION if GetWindowRect(hwnd, &raw mut frame).is_ok() => {
                let r = rect_of(region);
                Shape::Rect(RectI32::new(
                    r.x + frame.left,
                    r.y + frame.top,
                    r.width,
                    r.height,
                ))
            }
            _ => Shape::Odd,
        }
    }
}

fn read_window(hwnd: HWND) -> WindowFacts {
    // SAFETY: 全部是唯讀查詢，對已關閉的視窗回傳 0 或假。
    let (visible, minimized, maximized, style, ex_style, dpi) = unsafe {
        (
            IsWindowVisible(hwnd).as_bool(),
            IsIconic(hwnd).as_bool(),
            IsZoomed(hwnd).as_bool(),
            style_of(hwnd, GWL_STYLE),
            style_of(hwnd, GWL_EXSTYLE),
            GetDpiForWindow(hwnd),
        )
    };
    WindowFacts {
        hwnd: hwnd.0 as isize,
        bounds: attribute::<RECT>(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS).map(rect_of),
        shape: read_shape(hwnd),
        visible,
        minimized,
        maximized,
        cloaked: attribute::<u32>(hwnd, DWMWA_CLOAKED) != Some(0),
        own: process_of(hwnd) == std::process::id(),
        style,
        ex_style,
        // 較舊的 Windows 沒有這個屬性，也就沒有這種背景
        backdrop: attribute::<u32>(hwnd, DWMWA_SYSTEMBACKDROP_TYPE).unwrap_or(0),
        dpi,
    }
}

/// 使用者正在看桌面、工作列、開始功能表或切換視窗（含游標停在工作列與它的縮圖上，可能正在預覽桌面）。
fn at_shell() -> bool {
    // SAFETY: 全部是唯讀查詢，輸出參數為區域變數。
    unsafe {
        let shell = process_of(GetShellWindow());
        if shell == 0 {
            // 檔案總管正在重新啟動
            return true;
        }
        let front = GetForegroundWindow();
        if front.0.is_null() {
            return true;
        }
        if process_of(front) == shell {
            // 檔案總管的資料夾視窗與其他程式的視窗一樣
            let mut class = [0_u16; 64];
            let len = usize::try_from(GetClassNameW(front, &mut class)).unwrap_or(0);
            if String::from_utf16_lossy(&class[..len]) != "CabinetWClass" {
                return true;
            }
        }
        let mut at = POINT::default();
        if GetCursorPos(&raw mut at).is_err() {
            // 安全桌面上讀不到：等回來再判斷
            return true;
        }
        let under = GetAncestor(WindowFromPoint(at), GA_ROOT);
        !under.0.is_null()
            && process_of(under) == shell
            && style_of(under, GWL_EXSTYLE) & WS_EX_TOPMOST.0 != 0
    }
}

static CHANGES: AtomicU64 = AtomicU64::new(0);
static LEAVING: AtomicU64 = AtomicU64::new(0);
static MOVING: AtomicBool = AtomicBool::new(false);

/// 其他視窗移動、縮小或隱形的通知累計。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Signals {
    /// 任何一種通知的次數
    pub changes: u64,
    /// 開始縮小或移動的次數：動畫期間後面就看得到了
    pub leaving: u64,
    /// 使用者正在移動或調整視窗
    pub moving: bool,
}

/// 目前的累計。
#[must_use]
pub fn signals() -> Signals {
    Signals {
        changes: CHANGES.load(Ordering::Relaxed),
        leaving: LEAVING.load(Ordering::Relaxed),
        moving: MOVING.load(Ordering::Relaxed),
    }
}

/// 移動結束的通知可能沒有收到（視窗在移動中關閉）：前景視窗換了就一定結束了。
pub fn forget_moving() {
    MOVING.store(false, Ordering::Relaxed);
}

unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || child != 0 {
        return;
    }
    match event {
        EVENT_SYSTEM_MOVESIZESTART => {
            MOVING.store(true, Ordering::Relaxed);
            LEAVING.fetch_add(1, Ordering::Relaxed);
        }
        EVENT_SYSTEM_MOVESIZEEND => MOVING.store(false, Ordering::Relaxed),
        EVENT_SYSTEM_MINIMIZESTART => {
            LEAVING.fetch_add(1, Ordering::Relaxed);
        }
        _ => {}
    }
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// 監看其他程式的視窗移動、縮小與隱形（行程外通知，不注入）；收到時主迴圈會醒來。
#[derive(Debug)]
pub struct CoverHooks([HWINEVENTHOOK; 3]);

impl CoverHooks {
    /// 登記；任何一種失敗時整個不用，回傳 `None`。
    #[must_use]
    pub fn install() -> Option<Self> {
        let watch = |first, last| {
            // SAFETY: 行程外掛勾，回呼為靜態函式；代碼由 `Drop` 解除。
            unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(on_window_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            }
        };
        let hooks = Self([
            watch(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
            watch(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            watch(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ]);
        hooks.0.iter().all(|h| !h.is_invalid()).then_some(hooks)
    }
}

impl Drop for CoverHooks {
    fn drop(&mut self) {
        for hook in self.0.iter().filter(|h| !h.is_invalid()) {
            // SAFETY: 解除本結構登記的掛勾一次。
            unsafe {
                let _ = UnhookWinEvent(*hook);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: isize = 1;
    const FULL: RectI32 = RectI32::new(0, 0, 1920, 1080);
    const WORK: RectI32 = RectI32::new(0, 0, 1920, 1032);

    fn screens() -> Vec<Screen> {
        vec![
            Screen {
                bounds: FULL,
                work: WORK,
            },
            // 右邊是 150% 的螢幕
            Screen {
                bounds: RectI32::new(1920, 0, 2880, 1620),
                work: RectI32::new(1920, 0, 2880, 1548),
            },
        ]
    }

    /// 一般程式的視窗。
    fn window(bounds: RectI32) -> WindowFacts {
        WindowFacts {
            hwnd: 100,
            bounds: Some(bounds),
            shape: Shape::Whole,
            visible: true,
            minimized: false,
            maximized: false,
            cloaked: false,
            own: false,
            style: WS_CAPTION.0,
            ex_style: 0,
            backdrop: 0,
            dpi: 96,
        }
    }

    fn maximized(bounds: RectI32) -> WindowFacts {
        WindowFacts {
            maximized: true,
            ..window(bounds)
        }
    }

    fn card_window() -> WindowFacts {
        WindowFacts {
            hwnd: CARD,
            own: true,
            ex_style: WS_EX_TOOLWINDOW.0,
            style: 0,
            ..window(RectI32::new(0, 0, 1, 1))
        }
    }

    /// `above` 由上到下疊在一張卡片上面時，卡片是不是被擋住。
    fn hidden_by(card: RectI32, above: &[WindowFacts]) -> bool {
        let mut windows = above.to_vec();
        windows.push(card_window());
        let desk = Desk {
            windows,
            at_shell: false,
        };
        let card = Card {
            hwnd: CARD,
            rect: card,
            outset: 16,
        };
        covered_cards(&desk, &screens(), &[card]) == [true]
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn a_card_is_hidden_only_when_opaque_windows_surely_cover_all_of_it() {
        let card = RectI32::new(100, 100, 300, 300);
        let max = maximized(WORK);
        let with = |edit: &dyn Fn(&mut WindowFacts)| {
            let mut w = max;
            edit(&mut w);
            w
        };
        let half = |x| window(RectI32::new(x, 0, 960, 1032));
        let cases: Vec<(&str, RectI32, Vec<WindowFacts>, bool)> = vec![
            ("沒有視窗", card, vec![], false),
            ("最大化的視窗", card, vec![max], true),
            (
                "一般視窗整個蓋住",
                card,
                vec![window(RectI32::new(50, 50, 500, 500))],
                true,
            ),
            (
                "只露出一點投影",
                card,
                vec![window(RectI32::new(80, 80, 500, 500))],
                false,
            ),
            (
                "卡片在視窗的圓角下",
                card,
                vec![window(RectI32::new(84, 84, 500, 500))],
                false,
            ),
            (
                "蓋住一半",
                card,
                vec![window(RectI32::new(0, 0, 250, 1000))],
                false,
            ),
            (
                "兩個重疊的視窗合起來蓋住",
                card,
                vec![
                    window(RectI32::new(0, 0, 270, 1000)),
                    window(RectI32::new(240, 0, 700, 1000)),
                ],
                true,
            ),
            (
                "兩個並排的視窗中間有縫",
                RectI32::new(800, 100, 300, 300),
                vec![half(0), half(960)],
                false,
            ),
            ("並排時在其中一個裡面", card, vec![half(0), half(960)], true),
            (
                "半透明或合成的視窗",
                card,
                vec![with(&|w| w.ex_style = WS_EX_LAYERED.0)],
                false,
            ),
            (
                "點得穿的視窗",
                card,
                vec![with(&|w| w.ex_style = WS_EX_TRANSPARENT.0)],
                false,
            ),
            (
                "自己合成畫面的視窗（可能透明）",
                card,
                vec![with(&|w| w.ex_style = WS_EX_NOREDIRECTIONBITMAP.0)],
                false,
            ),
            (
                "浮動工具與輸入法",
                card,
                vec![with(&|w| w.ex_style = WS_EX_TOOLWINDOW.0)],
                false,
            ),
            (
                "沒有標題列的疊加層",
                card,
                vec![with(&|w| w.style = 0)],
                false,
            ),
            (
                "壓克力背景",
                card,
                vec![with(&|w| w.backdrop = BACKDROP_ACRYLIC)],
                false,
            ),
            ("雲母背景", card, vec![with(&|w| w.backdrop = 2)], true),
            (
                "在其他虛擬桌面",
                card,
                vec![with(&|w| w.cloaked = true)],
                false,
            ),
            ("最小化", card, vec![with(&|w| w.minimized = true)], false),
            ("隱藏", card, vec![with(&|w| w.visible = false)], false),
            (
                "DeskKit 自己的視窗",
                card,
                vec![with(&|w| w.own = true)],
                false,
            ),
            ("讀不到位置", card, vec![with(&|w| w.bounds = None)], false),
            (
                "特殊形狀",
                card,
                vec![with(&|w| w.shape = Shape::Odd)],
                false,
            ),
            (
                "形狀是矩形而且夠大",
                card,
                vec![with(&|w| {
                    w.shape = Shape::Rect(RectI32::new(0, 0, 900, 900));
                })],
                true,
            ),
            (
                "形狀是矩形但不夠大",
                card,
                vec![with(&|w| {
                    w.shape = Shape::Rect(RectI32::new(0, 0, 300, 900));
                })],
                false,
            ),
            (
                "透明的疊加層在最大化視窗上面",
                card,
                vec![with(&|w| w.ex_style = WS_EX_LAYERED.0), max],
                true,
            ),
            (
                "靠近工作列：投影伸到工作列後面不算露出",
                RectI32::new(100, 720, 300, 304),
                vec![max],
                true,
            ),
            (
                "卡片本身伸到工作列後面",
                RectI32::new(100, 780, 300, 280),
                vec![max],
                false,
            ),
            (
                "在另一個螢幕上",
                RectI32::new(2200, 100, 450, 450),
                vec![max],
                false,
            ),
            (
                "另一個螢幕（150%）最大化",
                RectI32::new(2200, 100, 450, 450),
                vec![maximized(RectI32::new(1920, 0, 2880, 1548))],
                true,
            ),
            (
                "跨兩個螢幕，只有一邊擋住",
                RectI32::new(1800, 100, 300, 300),
                vec![max],
                false,
            ),
            (
                "跨兩個螢幕，兩邊都擋住",
                RectI32::new(1800, 100, 300, 300),
                vec![max, maximized(RectI32::new(1920, 0, 2880, 1548))],
                true,
            ),
            (
                "最大化視窗的邊框不算擋住隔壁",
                RectI32::new(1921, 100, 5, 5),
                vec![maximized(RectI32::new(-8, -8, 1960, 1048))],
                false,
            ),
            (
                "卡片在所有螢幕外",
                RectI32::new(-900, 0, 300, 300),
                vec![max],
                false,
            ),
            (
                "卡片沒有大小",
                RectI32::new(100, 100, 0, 0),
                vec![max],
                false,
            ),
        ];
        for (name, card, above, want) in cases {
            assert_eq!(hidden_by(card, &above), want, "{name}");
        }
    }

    #[test]
    fn a_higher_scale_keeps_a_wider_edge() {
        let screens = screens();
        let mut w = window(RectI32::new(0, 0, 400, 400));
        assert_eq!(
            opaque_area(&w, &screens),
            Some(RectI32::new(10, 10, 380, 380))
        );
        w.dpi = 144;
        assert_eq!(
            opaque_area(&w, &screens),
            Some(RectI32::new(15, 15, 370, 370))
        );
        w.bounds = Some(RectI32::new(0, 0, 20, 20));
        assert_eq!(opaque_area(&w, &screens), None);
    }

    #[test]
    fn windows_below_the_card_the_shell_and_unknown_cards_never_hide_it() {
        let card = Card {
            hwnd: CARD,
            rect: RectI32::new(100, 100, 300, 300),
            outset: 16,
        };
        let above = Desk {
            windows: vec![maximized(WORK), card_window()],
            at_shell: false,
        };
        assert_eq!(covered_cards(&above, &screens(), &[card]), [true]);
        assert_eq!(occluders(&above, &screens(), &[card]), [maximized(WORK)]);
        let below = Desk {
            windows: vec![card_window(), maximized(WORK)],
            at_shell: false,
        };
        assert_eq!(
            covered_cards(&below, &screens(), &[card]),
            [false],
            "Peek 時"
        );
        let shell = Desk {
            at_shell: true,
            ..above.clone()
        };
        assert_eq!(covered_cards(&shell, &screens(), &[card]), [false]);
        let unknown = Card { hwnd: 7, ..card };
        assert_eq!(covered_cards(&above, &screens(), &[unknown]), [false]);
        assert_eq!(covered_cards(&above, &[], &[card]), [false], "沒有螢幕");
    }

    #[test]
    fn reading_this_desktop_works() {
        // 唯讀；結果依執行測試的桌面而定，只確認讀得到且前後一致
        if let Some(desk) = read_desk() {
            assert!(desk.windows.iter().all(|w| w.hwnd != 0));
        }
        assert!(!unchanged(&[window(FULL)]), "不存在的視窗");
        let _ = (foreground_id(), signals());
    }
}
