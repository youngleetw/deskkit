//! 三種模式共用的卡片骨架：每個尺寸的按鍵、圓環、時間與狀態行都有固定的矩形。
//!
//! 換階段、換狀態、改長度只換內容，按鍵一個像素都不移動，連續按不必重新找位置。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode, WidgetSize,
};

use crate::canvas::{Canvas, Rect};
use crate::sections::strut;
use crate::shared::{Style, clock_text, column, label, row, value};

/// 畫得出來的最大字級 (DIP)。
const HERO_DIP: f32 = 96.0;

/// 一個尺寸的按鍵矩形（內容座標）；沒有的鍵為 `None`。
#[derive(Debug, Clone, Copy)]
pub struct Keys {
    /// 減
    pub less: Option<Rect>,
    /// 加
    pub more: Option<Rect>,
    /// 左鍵（重設）
    pub left: Option<Rect>,
    /// 主鍵（開始／暫停）
    pub main: Rect,
    /// 右鍵（記下時間、跳到下一個階段）
    pub right: Option<Rect>,
}

/// 每個尺寸的按鍵位置。
#[must_use]
pub const fn keys(size: WidgetSize) -> Keys {
    const fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, w, h)
    }
    match size {
        WidgetSize::Narrow1x2 => Keys {
            less: None,
            more: None,
            left: None,
            main: at(0.0, 110.0, 52.0, 30.0),
            right: None,
        },
        WidgetSize::Short2x1 => Keys {
            less: None,
            more: None,
            left: None,
            main: at(110.0, 11.0, 30.0, 30.0),
            right: None,
        },
        WidgetSize::Small2x2 => Keys {
            less: Some(at(68.0, 0.0, 28.0, 28.0)),
            more: Some(at(100.0, 0.0, 28.0, 28.0)),
            left: Some(at(0.0, 98.0, 30.0, 30.0)),
            main: at(34.0, 98.0, 60.0, 30.0),
            right: Some(at(98.0, 98.0, 30.0, 30.0)),
        },
        WidgetSize::Medium4x2 => Keys {
            less: Some(at(240.0, 48.0, 28.0, 28.0)),
            more: Some(at(276.0, 48.0, 28.0, 28.0)),
            left: Some(at(148.0, 96.0, 32.0, 32.0)),
            main: at(186.0, 96.0, 80.0, 32.0),
            right: Some(at(272.0, 96.0, 32.0, 32.0)),
        },
        WidgetSize::Tall2x4 => Keys {
            less: Some(at(68.0, 0.0, 28.0, 28.0)),
            more: Some(at(100.0, 0.0, 28.0, 28.0)),
            left: Some(at(0.0, 274.0, 30.0, 30.0)),
            main: at(34.0, 274.0, 60.0, 30.0),
            right: Some(at(98.0, 274.0, 30.0, 30.0)),
        },
        WidgetSize::Large4x4 => Keys {
            less: Some(at(240.0, 72.0, 28.0, 28.0)),
            more: Some(at(276.0, 72.0, 28.0, 28.0)),
            left: Some(at(40.0, 272.0, 44.0, 32.0)),
            main: at(92.0, 272.0, 120.0, 32.0),
            right: Some(at(220.0, 272.0, 44.0, 32.0)),
        },
        WidgetSize::XLarge6x4 => Keys {
            less: Some(at(76.0, 204.0, 28.0, 28.0)),
            more: Some(at(112.0, 204.0, 28.0, 28.0)),
            left: Some(at(0.0, 272.0, 32.0, 32.0)),
            main: at(38.0, 272.0, 64.0, 32.0),
            right: Some(at(108.0, 272.0, 32.0, 32.0)),
        },
    }
}

/// 一顆可以停用的鍵。
#[derive(Debug, Clone, Copy)]
pub struct Key {
    /// 動作識別碼
    pub action: &'static str,
    /// 圖示名稱
    pub icon: &'static str,
    /// 是否可以按
    pub enabled: bool,
}

/// 骨架上要顯示的內容。
#[derive(Debug)]
pub struct Face {
    /// 顯示風格
    pub style: Style,
    /// 標題
    pub title: &'static str,
    /// 2×2 標題列的補充（第幾輪、第幾段）
    pub tag: String,
    /// 主角：時間（秒）
    pub secs: u32,
    /// 時間後面的十分之一秒（停下來的碼錶）
    pub tenth: Option<u8>,
    /// 圓環與進度條的比例；`None` 表示沒有總長（碼錶），一律只畫數字
    pub ratio: Option<f32>,
    /// 圓環與進度條的顏色
    pub color: SemanticColor,
    /// 1×2、2×1 圓環中央的圖示
    pub icon: &'static str,
    /// 1×2、2×1 的說明
    pub caption: &'static str,
    /// 狀態行
    pub status: String,
    /// 第二行（4×4、6×4）
    pub second: String,
    /// 「−」左邊的長度
    pub length: String,
    /// 是否正在計時
    pub running: bool,
    /// 重設鍵是否可用
    pub can_reset: bool,
    /// 「−」「＋」
    pub steppers: Option<(Key, Key)>,
    /// 右鍵；沒有時主鍵延伸到右緣
    pub right: Option<Key>,
}

/// 內容區的大小與內距。
const fn content_area(size: WidgetSize) -> (f32, f32, f32) {
    let padding = if size.is_slim() {
        CARD_PADDING_SLIM_DIP
    } else {
        CARD_PADDING_DIP
    };
    let (width, height) = size.dip_dimensions();
    (width - padding * 2.0, height - padding * 2.0, padding)
}

/// 超過一小時的時間在 1×2、2×1 寫不下秒數。
#[must_use]
pub const fn hides_seconds(size: WidgetSize, secs: u32) -> bool {
    size.is_slim() && secs >= 3600
}

impl Face {
    /// 依骨架排版，`detail` 畫各模式自己的明細區。
    #[must_use]
    pub fn render(&self, size: WidgetSize, detail: impl FnOnce(&mut Canvas)) -> UiNode {
        let mut c = Canvas::default();
        match size {
            WidgetSize::Narrow1x2 => self.narrow(&mut c),
            WidgetSize::Short2x1 => self.short(&mut c),
            WidgetSize::Small2x2 => self.small(&mut c),
            WidgetSize::Medium4x2 => self.medium(&mut c),
            WidgetSize::Tall2x4 => self.tall(&mut c),
            WidgetSize::Large4x4 => self.large(&mut c),
            WidgetSize::XLarge6x4 => self.wide(&mut c),
        }
        detail(&mut c);
        self.place_keys(&mut c, &keys(size));
        let (width, height, padding) = content_area(size);
        c.into_root(width, height, padding)
    }

    /// 4×4、6×4 沒有明細可列時：時間放大，用滿按鍵以上的空間；按鍵的位置與 [`Self::render`] 相同。
    #[must_use]
    pub fn render_hero(&self, size: WidgetSize) -> UiNode {
        let mut c = Canvas::default();
        let (width, height, padding) = content_area(size);
        let wide = size == WidgetSize::XLarge6x4;
        let (font, long_font) = match self.secs {
            // `99:59:59.9` 在 4×4 只放得下 72
            36_000.. if !wide => (72.0, 72.0),
            _ if wide => (HERO_DIP, HERO_DIP),
            _ => (HERO_DIP, 76.0),
        };
        c.put(Rect::new(0.0, 0.0, width, 21.0), heading_title(self.title));
        // 6×4 的按鍵在左下角：時間也靠左對齊
        c.put(
            Rect::new(0.0, 64.0, width, 132.0),
            self.big_time(font, long_font, !wide),
        );
        let status = if wide {
            note(self.status.clone())
        } else {
            centered_note(self.status.clone())
        };
        c.put(Rect::new(0.0, 204.0, width, 17.0), status);
        self.place_keys(&mut c, &keys(size));
        c.into_root(width, height, padding)
    }

    fn place_keys(&self, c: &mut Canvas, keys: &Keys) {
        if let Some(rect) = keys.left {
            let reset = Key {
                action: "reset",
                icon: "refresh",
                enabled: self.can_reset,
            };
            c.put(rect, plain_key(reset, rect.h));
        }
        let mut main = keys.main;
        match (keys.right, self.right) {
            (Some(rect), Some(key)) => c.put(rect, plain_key(key, rect.h)),
            (Some(rect), None) => main.w = rect.x + rect.w - main.x,
            (None, _) => {}
        }
        let icon = if self.running {
            "pause:primary"
        } else {
            "play:primary"
        };
        c.put(main, icon_button("start_pause", icon.to_string(), main.h));
        if let (Some(less), Some(more), Some((minus, plus))) = (keys.less, keys.more, self.steppers)
        {
            c.put(less, solid_key(minus, less.h));
            c.put(more, solid_key(plus, more.h));
        }
    }

    /// 進度比例與風格決定主角：圓環，或大數字加進度條。
    fn ring_ratio(&self) -> Option<f32> {
        self.ratio.filter(|_| self.style == Style::Ring)
    }

    fn ring(&self, font: f32, long_font: f32, stroke: f32, ratio: f32) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio,
            value_text: clock_text(self.secs),
            color: self.color,
        }
        .with_value_font_size(if self.secs >= 3600 { long_font } else { font })
        .with_stroke_width(stroke)
    }

    /// 1×2、2×1 的小圓環：環內以圖示區分內容，時間寫在環外。
    fn mini_ring(&self, ratio: f32) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio,
            value_text: self.icon.to_string(),
            color: self.color,
        }
        .with_stroke_width(5.0)
    }

    fn bar(&self, c: &mut Canvas, x: f32, y: f32, width: f32) {
        if let Some(ratio) = self.ratio {
            let bar = UiNode::ProgressBar {
                label: String::new(),
                ratio,
                value_text: String::new(),
                color: self.color,
            };
            c.put(Rect::new(x, y, width, 16.0), bar);
        }
    }

    /// 大數字；停下來的碼錶在後面加上較小的十分之一秒。
    fn big_time(&self, font: f32, long_font: f32, center: bool) -> UiNode {
        let size = if self.secs >= 3600 { long_font } else { font };
        let main = value(clock_text(self.secs), size, 500, SemanticColor::Primary);
        let mut cells = vec![main];
        if let Some(tenth) = self.tenth {
            let small = (size * 0.6).round();
            // 兩段文字對齊同一條基線：基線在行中線下方約 0.41 倍字級
            cells.push(
                column(
                    0.0,
                    vec![
                        strut((size - small) * 0.83),
                        value(format!(".{tenth}"), small, 500, SemanticColor::Secondary),
                    ],
                )
                .with_width((small * 0.85).ceil()),
            );
        }
        if center {
            cells.insert(0, UiNode::Spacer);
        }
        cells.push(UiNode::Spacer);
        row(0.0, cells)
    }

    /// 1×2、2×1 的時間與說明：超過一小時只寫時與分。
    fn slim_time(&self) -> (String, &'static str) {
        if self.secs >= 3600 {
            let text = format!("{}:{:02}", self.secs / 3600, self.secs / 60 % 60);
            (text, "時:分")
        } else {
            (clock_text(self.secs), self.caption)
        }
    }

    fn narrow(&self, c: &mut Canvas) {
        let (time, caption) = self.slim_time();
        let caption = centered(caption, 12.0, 500, SemanticColor::Secondary);
        if let Some(ratio) = self.ring_ratio() {
            c.put(Rect::new(0.0, 0.0, 52.0, 52.0), self.mini_ring(ratio));
            c.put(
                Rect::new(0.0, 60.0, 52.0, 25.0),
                centered(time, 18.0, 600, SemanticColor::Primary),
            );
            c.put(Rect::new(0.0, 86.0, 52.0, 17.0), caption);
            return;
        }
        c.put(Rect::new(0.0, 0.0, 52.0, 17.0), caption);
        let digits = |text: String| centered(text, 26.0, 500, SemanticColor::Primary);
        if self.secs >= 3600 {
            c.put(Rect::new(0.0, 38.0, 52.0, 36.0), digits(time));
        } else {
            let (minutes, seconds) = (self.secs / 60, self.secs % 60);
            c.put(
                Rect::new(0.0, 21.0, 52.0, 35.0),
                digits(format!("{minutes:02}")),
            );
            c.put(
                Rect::new(0.0, 56.0, 52.0, 35.0),
                digits(format!("{seconds:02}")),
            );
        }
        self.bar(c, 0.0, 92.0, 52.0);
    }

    fn short(&self, c: &mut Canvas) {
        let (time, caption) = self.slim_time();
        if let Some(ratio) = self.ring_ratio() {
            c.put(Rect::new(0.0, 3.0, 46.0, 46.0), self.mini_ring(ratio));
            c.put(
                Rect::new(54.0, 4.0, 52.0, 26.0),
                value(time, 19.0, 500, SemanticColor::Primary),
            );
            c.put(Rect::new(54.0, 30.0, 52.0, 17.0), note(caption));
            return;
        }
        // 時間旁只剩三個字寬
        c.put(
            Rect::new(0.0, 1.0, 102.0, 33.0),
            row(
                4.0,
                vec![
                    value(time, 24.0, 500, SemanticColor::Primary),
                    UiNode::Spacer,
                    note(caption),
                ],
            ),
        );
        if self.ratio.is_some() {
            self.bar(c, 0.0, 36.0, 102.0);
        } else {
            c.put(Rect::new(0.0, 34.0, 102.0, 18.0), hint(self.status.clone()));
        }
    }

    fn small(&self, c: &mut Canvas) {
        let steppers = self.steppers.is_some();
        let width = if steppers { 62.0 } else { 128.0 };
        let mut header = vec![title(self.title)];
        if !steppers {
            header.push(UiNode::Spacer);
        }
        if !self.tag.is_empty() {
            header.push(value(
                self.tag.clone(),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            ));
        }
        c.put(Rect::new(0.0, 0.0, width, 28.0), row(4.0, header));
        if let Some(ratio) = self.ring_ratio() {
            c.put(
                Rect::new(34.0, 33.0, 60.0, 60.0),
                self.ring(15.0, 12.0, 6.0, ratio),
            );
        } else if self.ratio.is_some() {
            c.put(
                Rect::new(0.0, 29.0, 128.0, 46.0),
                self.big_time(34.0, 26.0, false),
            );
            self.bar(c, 0.0, 76.0, 128.0);
        } else {
            c.put(
                Rect::new(0.0, 36.0, 128.0, 48.0),
                self.big_time(34.0, 26.0, true),
            );
        }
    }

    fn medium(&self, c: &mut Canvas) {
        if let Some(ratio) = self.ring_ratio() {
            c.put(
                Rect::new(0.0, 0.0, 128.0, 128.0),
                self.ring(30.0, 24.0, 9.0, ratio),
            );
        } else if self.ratio.is_some() {
            c.put(
                Rect::new(0.0, 20.0, 136.0, 60.0),
                self.big_time(44.0, 32.0, false),
            );
            self.bar(c, 0.0, 84.0, 132.0);
        } else {
            c.put(
                Rect::new(0.0, 34.0, 140.0, 60.0),
                self.big_time(44.0, 32.0, false),
            );
        }
        c.put(
            Rect::new(148.0, 0.0, 156.0, 21.0),
            heading_title(self.title),
        );
        c.put(
            Rect::new(148.0, 22.0, 156.0, 17.0),
            note(self.status.clone()),
        );
        self.length_label(c, Rect::new(148.0, 48.0, 88.0, 28.0));
    }

    fn tall(&self, c: &mut Canvas) {
        c.put(Rect::new(0.0, 0.0, 66.0, 28.0), title(self.title));
        if let Some(ratio) = self.ring_ratio() {
            c.put(
                Rect::new(12.0, 34.0, 104.0, 104.0),
                self.ring(26.0, 20.0, 8.0, ratio),
            );
        } else if self.ratio.is_some() {
            c.put(
                Rect::new(0.0, 32.0, 128.0, 66.0),
                self.big_time(48.0, 34.0, false),
            );
            self.bar(c, 0.0, 100.0, 128.0);
        } else {
            c.put(
                Rect::new(0.0, 46.0, 128.0, 58.0),
                self.big_time(40.0, 30.0, true),
            );
        }
        c.put(
            Rect::new(0.0, 144.0, 128.0, 17.0),
            centered_note(self.status.clone()),
        );
        c.put(Rect::new(0.0, 166.0, 128.0, 1.0), UiNode::divider());
    }

    fn large(&self, c: &mut Canvas) {
        c.put(Rect::new(0.0, 112.0, 304.0, 1.0), UiNode::divider());
        if self.ratio.is_none() {
            // 碼錶沒有圓環：時間橫跨整張卡片
            c.put(Rect::new(0.0, 0.0, 304.0, 21.0), heading_title(self.title));
            c.put(
                Rect::new(0.0, 21.0, 304.0, 70.0),
                self.big_time(52.0, 44.0, true),
            );
            c.put(
                Rect::new(0.0, 91.0, 304.0, 17.0),
                centered_note(self.status.clone()),
            );
            return;
        }
        if let Some(ratio) = self.ring_ratio() {
            c.put(
                Rect::new(0.0, 0.0, 104.0, 104.0),
                self.ring(26.0, 20.0, 8.0, ratio),
            );
        } else {
            c.put(
                Rect::new(0.0, 20.0, 116.0, 54.0),
                self.big_time(40.0, 30.0, false),
            );
            self.bar(c, 0.0, 80.0, 104.0);
        }
        c.put(
            Rect::new(120.0, 0.0, 184.0, 21.0),
            heading_title(self.title),
        );
        c.put(
            Rect::new(120.0, 22.0, 184.0, 17.0),
            note(self.status.clone()),
        );
        c.put(
            Rect::new(120.0, 40.0, 184.0, 17.0),
            label(
                self.second.clone(),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            ),
        );
        self.length_label(c, Rect::new(120.0, 72.0, 112.0, 28.0));
    }

    fn wide(&self, c: &mut Canvas) {
        c.put(Rect::new(0.0, 0.0, 140.0, 18.0), title(self.title));
        c.put(Rect::new(156.0, 0.0, 1.0, 304.0), UiNode::v_divider());
        if let Some(ratio) = self.ring_ratio() {
            c.put(
                Rect::new(10.0, 28.0, 120.0, 120.0),
                self.ring(30.0, 24.0, 10.0, ratio),
            );
        } else {
            if self.ratio.is_none() {
                // 碼錶沒有「−」「＋」：時間與狀態放大，置中在標題與按鍵之間
                let long = if self.secs >= 36_000 { 32.0 } else { 36.0 };
                c.put(
                    Rect::new(0.0, 98.0, 140.0, 66.0),
                    self.big_time(48.0, long, true),
                );
                c.put(
                    Rect::new(0.0, 166.0, 140.0, 17.0),
                    centered_note(self.status.clone()),
                );
                return;
            }
            c.put(
                Rect::new(0.0, 48.0, 140.0, 56.0),
                self.big_time(40.0, 30.0, true),
            );
            self.bar(c, 0.0, 112.0, 140.0);
        }
        c.put(
            Rect::new(0.0, 158.0, 140.0, 17.0),
            centered_note(self.status.clone()),
        );
        c.put(
            Rect::new(0.0, 176.0, 140.0, 17.0),
            centered(
                self.second.clone(),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            ),
        );
        self.length_label(c, Rect::new(0.0, 204.0, 74.0, 28.0));
    }

    fn length_label(&self, c: &mut Canvas, rect: Rect) {
        if self.steppers.is_some() {
            c.put(
                rect,
                label(self.length.clone(), 13.0, 500, SemanticColor::Primary),
            );
        }
    }
}

/// 卡片標題（13 / 600 次要色）。
fn title(text: &str) -> UiNode {
    label(text, 13.0, 600, SemanticColor::Secondary)
}

/// 較大的標題（右欄）。
fn heading_title(text: &str) -> UiNode {
    label(text, 15.0, 600, SemanticColor::Primary)
}

/// 次要說明（12）。
#[must_use]
pub fn note(text: impl Into<String>) -> UiNode {
    label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
}

/// 最淡的補充（11.5）。
#[must_use]
pub fn hint(text: impl Into<String>) -> UiNode {
    label(text, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Tertiary)
}

/// 置中的一行文字。
#[must_use]
pub fn centered(text: impl AsRef<str>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    label(format!("[center]{}", text.as_ref()), size, weight, color)
}

fn centered_note(text: impl AsRef<str>) -> UiNode {
    centered(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
}

fn icon_button(action: &str, icon: String, height: f32) -> UiNode {
    UiNode::Button {
        action_id: action.to_string(),
        label: String::new(),
        icon: Some(icon),
    }
    .with_size_hint(height)
}

/// 沒有底色的圖示鍵；停用時只變淡，位置與外形不變。
#[must_use]
pub fn plain_key(key: Key, height: f32) -> UiNode {
    let suffix = if key.enabled {
        "plain"
    } else {
        "plain:disabled"
    };
    icon_button(key.action, format!("{}:{suffix}", key.icon), height)
}

/// 有底色的圖示鍵（「−」「＋」）。
fn solid_key(key: Key, height: f32) -> UiNode {
    let suffix = if key.enabled { "" } else { ":disabled" };
    icon_button(key.action, format!("{}{suffix}", key.icon), height)
}
