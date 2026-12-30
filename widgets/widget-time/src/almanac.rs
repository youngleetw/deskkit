//! 大尺寸卡片共用的曆書資料與積木：節日、節氣、週數、這一週與帶農曆的月曆。

use deskkit_sdk::time::{
    civil_from_days, days_from_civil, days_in_month, parse_date, weekday_from_days,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode,
};

use crate::astro::term_on;
use crate::holidays::{self, Holiday};
use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{caption, flexible_text, hstack, text, vstack, weekday_text};

/// 清單裡的一個日子。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moment {
    pub(crate) name: String,
    pub(crate) day: i64,
}

/// `from` 當天（含）之後最近的節日與補假，依日期排列。
pub(crate) fn holidays_from(from: i64, count: usize) -> Vec<Moment> {
    holidays::between(from, from + 400)
        .into_iter()
        .filter(|holiday| holiday.listed)
        .take(count)
        .map(|holiday| Moment {
            name: holiday.name,
            day: holiday.day,
        })
        .collect()
}

/// `from` 當天（含）之後最近的節氣。
pub(crate) fn terms_from(from: i64, count: usize) -> Vec<Moment> {
    let mut found = Vec::with_capacity(count);
    let mut day = from;
    // 沒有可算的日期時也會停下
    let end = from + 380;
    while found.len() < count && day < end {
        if let Some(name) = term_on(day) {
            found.push(Moment {
                name: name.to_string(),
                day,
            });
            // 兩個節氣至少相隔 14 天
            day += 14;
        } else {
            day += 1;
        }
    }
    found
}

/// 目前所在的節氣（最近一個已交的節氣）。
pub(crate) fn current_term(today: i64) -> Option<&'static str> {
    (0..17).find_map(|back| term_on(today - back))
}

/// 使用者的日子清單：`媽媽生日 2027-03-15、結婚紀念日 2027-06-01`。
///
/// 過去的日期改算下一個同月同日；看不懂的項目略過。
pub(crate) fn parse_moments(raw: &str) -> Vec<(String, i64)> {
    raw.split(['、', ',', '，', ';', '；'])
        .filter_map(|item| {
            let (name, date) = item.trim().rsplit_once(char::is_whitespace)?;
            let name = name.trim();
            let day = parse_date(date)?;
            (!name.is_empty()).then(|| (name.to_string(), day))
        })
        .collect()
}

/// ISO 8601 週數（週一起算，含當年第一個週四的那一週為第 1 週）。
pub(crate) fn iso_week(epoch_day: i64) -> i64 {
    let thursday = epoch_day - i64::from(weekday_from_days(epoch_day)) + 3;
    let (year, ..) = civil_from_days(thursday);
    (thursday - days_from_civil(year, 1, 1)) / 7 + 1
}

/// `今天`、`明天`、`8 天後`、`3 天前`。
pub(crate) fn days_word(days: i64) -> String {
    match days {
        0 => "今天".to_string(),
        1 => "明天".to_string(),
        d if d > 0 => format!("{d} 天後"),
        d => format!("{} 天前", -d),
    }
}

/// `2/6 週六`；超過約十一個月、只寫月日會誤會時加上年份。
pub(crate) fn date_with_weekday(epoch_day: i64, today: i64) -> String {
    let (year, month, day) = civil_from_days(epoch_day);
    let weekday = weekday_text(epoch_day);
    if (epoch_day - today).abs() < 330 {
        format!("{month}/{day} {weekday}")
    } else {
        format!("{year}/{month}/{day} {weekday}")
    }
}

/// `from`（含）到 `to`（不含）之間的週一到週五天數（不扣國定假日）。
pub(crate) fn weekdays_between(from: i64, to: i64) -> i64 {
    let days = (to - from).max(0);
    let start = i64::from(weekday_from_days(from));
    let rest = (0..days % 7)
        .filter(|offset| (start + offset) % 7 < 5)
        .count();
    days / 7 * 5 + i64::try_from(rest).unwrap_or(0)
}

/// 干支年與生肖：`丙午馬年`。
pub(crate) fn ganzhi_year(epoch_day: i64) -> Option<String> {
    format_lunar_date(lunar_from_epoch_day(epoch_day)?)
        .split(' ')
        .next()
        .map(str::to_string)
}

/// 月相（由農曆日推算）。
pub(crate) fn moon_phase(epoch_day: i64) -> Option<&'static str> {
    Some(match lunar_from_epoch_day(epoch_day)?.day {
        1 | 30 => "新月",
        2..=6 => "眉月",
        7..=8 => "上弦月",
        9..=13 => "盈凸月",
        14..=16 => "滿月",
        17..=21 => "虧凸月",
        22..=23 => "下弦月",
        _ => "殘月",
    })
}

/// 月曆格下方的小字：節日、節氣、初一的月份，其餘為農曆日。`true` 表示值得強調。
fn cell_note(epoch_day: i64, holidays: &[Holiday]) -> Option<(String, bool)> {
    if let Some(holiday) = holidays.iter().find(|holiday| holiday.day == epoch_day) {
        return Some((holiday.short.to_string(), true));
    }
    if let Some(term) = term_on(epoch_day) {
        return Some((term.to_string(), true));
    }
    let lunar = lunar_from_epoch_day(epoch_day)?;
    let full = format_lunar_short(lunar);
    let at = full.find('月')? + '月'.len_utf8();
    let (month, day) = full.split_at(at);
    // 「閏六月」放得下；初一寫月份，其餘寫日
    Some(if lunar.day == 1 {
        (month.to_string(), true)
    } else {
        (day.to_string(), false)
    })
}

/// 週起始日設定下的星期標題。
pub(crate) const fn week_letters(start_monday: bool) -> [&'static str; 7] {
    if start_monday {
        ["一", "二", "三", "四", "五", "六", "日"]
    } else {
        ["日", "一", "二", "三", "四", "五", "六"]
    }
}

/// 這一天在每週的第幾欄。
pub(crate) fn week_column(epoch_day: i64, start_monday: bool) -> usize {
    let monday_based = usize::try_from(weekday_from_days(epoch_day)).unwrap_or(0);
    if start_monday {
        monday_based
    } else {
        (monday_based + 1) % 7
    }
}

/// 月曆或週列的一格要怎麼畫。
#[derive(Clone, Copy)]
pub(crate) struct DayStyle<'a> {
    pub(crate) today: i64,
    /// 日期下方加上農曆、節日與節氣
    pub(crate) notes: bool,
    /// 月曆至少排幾週（並排的兩個月列高一致）
    pub(crate) min_weeks: usize,
    /// 這一天是否有行程
    pub(crate) marked: &'a dyn Fn(i64) -> bool,
}

fn letter(content: &str) -> UiNode {
    text(
        format!("[center] {content}"),
        FONT_SECONDARY_MIN_DIP,
        600,
        SemanticColor::Secondary,
    )
}

/// 一格：日期與（可選的）農曆小字。
fn day_cell(epoch_day: i64, style: DayStyle<'_>, holidays: &[Holiday]) -> UiNode {
    let (_, _, day) = civil_from_days(epoch_day);
    let is_today = epoch_day == style.today;
    let number = if is_today {
        text(
            format!("[today] {day}"),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Danger,
        )
    } else {
        let color = if weekday_from_days(epoch_day) >= 5 {
            SemanticColor::Secondary
        } else {
            SemanticColor::Primary
        };
        // 沒有小字時，有行程的圓點在數字下面
        let dotted = !style.notes && (style.marked)(epoch_day);
        let tag = if dotted { "[dot]" } else { "[center]" };
        text(format!("{tag} {day}"), FONT_BODY_MIN_DIP, 600, color)
    };
    if !style.notes {
        return number;
    }
    let (note, strong) = cell_note(epoch_day, holidays).unwrap_or_default();
    // 圓點在小字下面：放在數字與小字之間會貼住筆畫
    let dotted = !is_today && !note.is_empty() && (style.marked)(epoch_day);
    let tag = if dotted { "[dot]" } else { "[center]" };
    vstack(
        0.0,
        vec![
            number,
            text(
                format!("{tag}{note}"),
                FONT_CAPTION_MIN_DIP,
                500,
                if strong {
                    SemanticColor::Secondary
                } else {
                    SemanticColor::Tertiary
                },
            ),
        ],
    )
}

/// 月曆要標的節日；沒有小字時不必推算。
fn noted_holidays(from: i64, to: i64, style: DayStyle<'_>) -> Vec<Holiday> {
    if style.notes {
        holidays::between(from, to)
    } else {
        Vec::new()
    }
}

fn grid(children: Vec<UiNode>) -> UiNode {
    UiNode::Grid {
        columns: 7,
        gap: 0.0,
        padding: 0.0,
        children,
    }
}

/// 這個月跨幾週（4–6）。
pub(crate) fn weeks_in_month(year: i64, month: u32, start_monday: bool) -> usize {
    let days = usize::try_from(days_in_month(year, month)).unwrap_or(31);
    (week_column(days_from_civil(year, month, 1), start_monday) + days).div_ceil(7)
}

/// 整個月：星期標題與當月日期，前後月份留白。
pub(crate) fn month(year: i64, month: u32, start_monday: bool, style: DayStyle<'_>) -> UiNode {
    let first = days_from_civil(year, month, 1);
    let count = i64::from(days_in_month(year, month));
    let holidays = noted_holidays(first, first + count, style);
    let mut cells: Vec<UiNode> = week_letters(start_monday).into_iter().map(letter).collect();
    let blank = || {
        // 有小字的月曆：空格也佔兩行，並排的兩個月列高才相同
        if style.notes {
            vstack(0.0, vec![letter(" "), caption(" ")])
        } else {
            letter(" ")
        }
    };
    cells.extend((0..week_column(first, start_monday)).map(|_| blank()));
    cells.extend((first..first + count).map(|day| day_cell(day, style, &holidays)));
    let total = 7
        * (style
            .min_weeks
            .max(weeks_in_month(year, month, start_monday))
            + 1);
    while cells.len() < total {
        cells.push(blank());
    }
    grid(cells)
}

/// 連續七天：由 `first` 開始，星期在上、日期在下。
pub(crate) fn week(first: i64, style: DayStyle<'_>) -> UiNode {
    let holidays = noted_holidays(first, first + 7, style);
    let letters = (first..first + 7)
        .map(|day| letter(weekday_text(day).trim_start_matches('週')))
        .collect();
    let days = (first..first + 7)
        .map(|day| day_cell(day, style, &holidays))
        .collect();
    // 兩列分開：今天的紅圓比一行字高，才不會碰到上方的星期
    vstack(3.0, vec![grid(letters), grid(days)])
}

/// 標籤與數值一行。
pub(crate) fn fact(label: &str, value: impl Into<String>) -> UiNode {
    hstack(
        6.0,
        vec![
            text(label, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
            UiNode::Spacer,
            text(value, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Primary),
        ],
    )
}

/// 區塊標題。
pub(crate) fn section(content: &str) -> UiNode {
    text(
        content,
        FONT_SECONDARY_MIN_DIP,
        600,
        SemanticColor::Secondary,
    )
}

/// 大數字在下、說明在上的小格。
pub(crate) fn tile(label: &str, value: impl Into<String>, size: f32) -> UiNode {
    vstack(
        0.0,
        vec![
            caption(label),
            text(value, size, 500, SemanticColor::Primary),
        ],
    )
}

/// 一個日子一行：名稱、日期、還有幾天。
pub(crate) fn moment_line(moment: &Moment, today: i64) -> UiNode {
    hstack(
        CARD_GAP_COMPACT_DIP,
        vec![
            flexible_text(
                &*moment.name,
                FONT_BODY_MIN_DIP,
                600,
                SemanticColor::Primary,
            ),
            UiNode::Spacer,
            caption(date_with_weekday(moment.day, today)),
            text(
                days_word(moment.day - today),
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Primary,
            ),
        ],
    )
}

/// 2×4 窄欄的一行：名稱與還有幾天。
pub(crate) fn moment_tiny(moment: &Moment, today: i64) -> UiNode {
    hstack(
        6.0,
        vec![
            flexible_text(
                &*moment.name,
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Primary,
            ),
            UiNode::Spacer,
            caption(days_word(moment.day - today)),
        ],
    )
}

/// 一個日子兩行：名稱與日期在左，天數在右。
pub(crate) fn moment_row(moment: &Moment, today: i64) -> UiNode {
    let days = moment.day - today;
    let mut row = vec![
        vstack(
            0.0,
            vec![
                flexible_text(
                    &*moment.name,
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                ),
                caption(date_with_weekday(moment.day, today)),
            ],
        )
        .with_flex_share(1.0),
    ];
    if days == 0 {
        row.push(text("今天", 17.0, 600, SemanticColor::Accent));
    } else {
        row.push(text(
            days.abs().to_string(),
            20.0,
            500,
            SemanticColor::Primary,
        ));
        row.push(caption(if days > 0 { "天" } else { "天前" }));
    }
    hstack(4.0, row)
}

/// 分成幾格的橫條：過去的格填滿、目前這格填一部分，下方是各格的標籤。
///
/// `position` 為已過的格數（可含小數）；`width` 為整條的寬度。
pub(crate) fn segments(labels: &[String], position: f32, width: f32) -> UiNode {
    const GAP: f32 = 4.0;
    let count = f32::from(u8::try_from(labels.len().max(1)).unwrap_or(u8::MAX));
    let cell = (width - GAP * (count - 1.0)) / count;
    let cells = labels
        .iter()
        .zip(0_u8..)
        .map(|(label, index)| {
            let filled = (position - f32::from(index)).clamp(0.0, 1.0);
            let current = filled > 0.0 && filled < 1.0;
            vstack(
                0.0,
                vec![
                    UiNode::ProgressBar {
                        label: String::new(),
                        ratio: filled,
                        value_text: String::new(),
                        color: SemanticColor::Accent,
                    },
                    text(
                        format!("[center]{label}"),
                        FONT_CAPTION_MIN_DIP,
                        if current { 600 } else { 500 },
                        if current {
                            SemanticColor::Primary
                        } else {
                            SemanticColor::Tertiary
                        },
                    ),
                ],
            )
            .with_width(cell)
        })
        .collect();
    hstack(GAP, cells)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holidays_come_in_order_across_the_new_year() {
        let today = days_from_civil(2026, 12, 24);
        let names: Vec<(String, (i64, u32, u32))> = holidays_from(today, 6)
            .into_iter()
            .map(|m| (m.name, civil_from_days(m.day)))
            .collect();
        let expected = [
            ("行憲紀念日", (2026, 12, 25)),
            ("元旦", (2027, 1, 1)),
            ("除夕", (2027, 2, 5)),
            ("春節", (2027, 2, 6)),
            ("元宵節", (2027, 2, 20)),
            ("和平紀念日", (2027, 2, 28)),
        ];
        assert_eq!(names, expected.map(|(name, date)| (name.to_string(), date)));
        assert_eq!(weekdays_between(today, days_from_civil(2027, 1, 1)), 6);
    }

    #[test]
    fn iso_weeks_belong_to_the_year_of_their_thursday() {
        let week = |y, m, d| iso_week(days_from_civil(y, m, d));
        assert_eq!(week(2026, 12, 24), 52);
        assert_eq!(week(2026, 12, 31), 53);
        assert_eq!(week(2027, 1, 3), 53);
        assert_eq!(week(2027, 1, 4), 1);
        assert_eq!(week(2026, 1, 1), 1);
    }

    #[test]
    fn user_dates_accept_common_separators_and_skip_nonsense() {
        let parsed = parse_moments("媽媽 生日 2027-03-15、結婚紀念日 2027-06-01；壞掉, 2027-01-01");
        assert_eq!(
            parsed,
            [
                ("媽媽 生日".to_string(), days_from_civil(2027, 3, 15)),
                ("結婚紀念日".to_string(), days_from_civil(2027, 6, 1)),
            ]
        );
        assert_eq!(parse_moments("").len(), 0);
    }

    #[test]
    fn terms_and_phases_describe_today() {
        let today = days_from_civil(2026, 12, 24);
        assert_eq!(current_term(today), Some("冬至"));
        assert_eq!(terms_from(today, 1)[0].name, "小寒");
        assert_eq!(moon_phase(today), Some("滿月"));
        assert_eq!(ganzhi_year(today).as_deref(), Some("丙午馬年"));
    }
}
