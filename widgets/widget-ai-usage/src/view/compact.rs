//! 窄長的三種尺寸：1×2 與 2×1 只看最緊的一項額度，2×4 是由上而下的服務清單。
//!
//! 1×2、2×1 與 2×4 的五個以上服務只列每個服務最緊的一項，不寫收起的項數；
//! 其餘情況收起額度時在名稱右側寫 `+N 項`。

use super::large::RESET_ROW;
#[allow(clippy::wildcard_imports)]
use super::*;

/// 1×2 與 2×1 的外距 (DIP)。
const SLIM_PADDING: f32 = 10.0;
/// 1×2 的內容寬度 (DIP)。
const NARROW: f32 = 52.0;
/// 2×1 的內容寬度 (DIP)。
const SHORT: f32 = 140.0;
/// 2×4 的內容寬度 (DIP)。
const TALL: f32 = 160.0 - 2.0 * PADDING;
/// 2×4 扣掉頁尾後服務區塊可用的高度 (DIP)。
const TALL_BUDGET: f32 = 336.0 - 2.0 * PADDING - ROW - 2.0 * STACK_GAP;
/// 2×4 的兩欄額度最多放幾個服務；更多時每個服務精簡為一項。
const TALL_PAIRED_MAX: usize = 4;

/// 2×4 一個服務區塊的排法。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Style {
    /// 一列一項，附重置倒數
    Detailed(Scale),
    /// 兩項並排：時段、百分比、進度條
    Paired(Scale),
    /// 只有最緊的一項，與兩項並排的服務同高
    Tightest(Scale),
    /// 名稱與時段一行，進度條與百分比一行
    Listed,
}

/// 整張卡只看的那一項。
pub(super) enum Critical<'a> {
    Quota(Section<'a>, &'a Quota),
    Balance(Section<'a>, Balance),
}

fn slim_card(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: SLIM_PADDING,
        children,
    }
}

fn centered(node: UiNode) -> UiNode {
    hstack(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}

/// 1×2 的一行置中文字。
fn center_note(content: &str) -> UiNode {
    let content = format!("[center]{content}");
    text(
        content,
        FONT_SECONDARY_MIN_DIP,
        500,
        SemanticColor::Secondary,
        false,
    )
}

fn center_value(content: &str, size: f32) -> UiNode {
    let content = format!("[center]{content}");
    text(content, size, 700, SemanticColor::Primary, false)
}

/// 沒有對應服務時的圖示。
fn plain_icon(size: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:spark:tertiary:plain@{size}"),
        corner_radius: 0.0,
    }
}

/// 不超過 `max` 而且一行放得下的字級。
fn fit_size(content: &str, max: f32, width: f32) -> f32 {
    max.min((width / (text_ems(content) * 1.04)).floor())
        .max(FONT_SECONDARY_MIN_DIP)
}

/// 群組與時段（`Gemini · 每週`），後面加上短的重置倒數；放不下時依序省略「重置」與倒數。
fn window_line(quota: &Quota, named: bool, now_ms: u64, width: f32, size: f32) -> String {
    let window = if named {
        quota_label(quota)
    } else {
        quota.window.label()
    };
    let Some(reset) = short_reset_phrase(quota.reset_s, now_ms) else {
        return window;
    };
    let join = |reset: &str| format!("{window}\u{200a}·\u{200a}{reset}");
    let short = reset.trim_end_matches("重置");
    [join(&reset), join(short)]
        .into_iter()
        .find(|line| !line.ends_with('即') && text_ems(line) * size <= width)
        .unwrap_or(window)
}

/// 1×2 的狀態文字分成兩行。
const fn state_lines(shown: Shown<'_>) -> (&'static str, &'static str) {
    match shown {
        Shown::Data { .. } => ("", ""),
        Shown::Syncing => ("更新中…", ""),
        Shown::NoData | Shown::Absent => ("無資料", ""),
        Shown::SignedOut => ("請登入", "帳號"),
        Shown::Failed => ("無法取得", "用量"),
        Shown::Refused => ("服務拒絕", "連線"),
    }
}

/// 1×2 與 2×1 沒有數值可顯示時的卡面；沒有按鈕，動作都在右鍵選單。
fn slim_state(
    icon: impl Fn(f32) -> UiNode,
    lines: (&str, &str),
    message: (&str, &str),
    size: WidgetSize,
) -> UiNode {
    if size == WidgetSize::Narrow1x2 {
        let line = |content: &str| {
            let content = format!("[center]{content}");
            text(
                content,
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Primary,
                false,
            )
        };
        let mut words = vec![line(lines.0)];
        if !lines.1.is_empty() {
            words.push(line(lines.1));
        }
        return slim_card(vec![
            UiNode::Spacer,
            centered(icon(30.0)),
            UiNode::Spacer,
            vstack(0.0, words),
            UiNode::Spacer,
            empty_track(),
        ]);
    }
    let words = vec![
        text(message.0, 14.0, 600, SemanticColor::Primary, true),
        note(message.1, FONT_CAPTION_MIN_DIP),
    ];
    slim_card(vec![
        UiNode::Spacer,
        hstack(
            8.0,
            vec![icon(26.0), vstack(1.0, words).with_flex_share(1.0)],
        ),
        UiNode::Spacer,
    ])
}

/// 沒有啟用任何服務時的 1×2 與 2×1。
pub fn slim_empty(size: WidgetSize) -> UiNode {
    slim_state(
        plain_icon,
        ("未選擇", "服務"),
        ("未選擇服務", "請在設定中啟用"),
        size,
    )
}

impl<'a> View<'a> {
    /// 1×2 與 2×1：所有服務中剩餘最少的一項；`visible` 是已連結的服務。
    pub fn slim(&self, visible: &[usize], size: WidgetSize) -> UiNode {
        let Some(critical) = self.critical(visible) else {
            let state = self.effective(if visible.is_empty() {
                self.usage.overall()
            } else {
                self.common_state(visible)
            });
            let icon = |size| match visible {
                [only] => muted_icon(PROVIDERS[*only], size),
                _ => plain_icon(size),
            };
            let message = match state {
                Shown::SignedOut => (state_message(state).0, "在設定中新增帳號"),
                _ => state_message(state),
            };
            return slim_state(icon, state_lines(state), message, size);
        };
        if size == WidgetSize::Narrow1x2 {
            self.narrow(&critical)
        } else {
            self.short(&critical)
        }
    }

    /// 剩餘最少的一項；一樣緊時取排在前面的。沒有任何額度時才看餘額。
    pub(super) fn critical(&self, visible: &[usize]) -> Option<Critical<'a>> {
        let sections = self.sections(visible);
        let quota = sections
            .iter()
            .flat_map(|s| s.usage.quotas.iter().map(move |q| (s, q)))
            .rev()
            .max_by_key(|(_, q)| q.used_pct);
        if let Some((section, quota)) = quota {
            return Some(Critical::Quota(*section, quota));
        }
        sections
            .iter()
            .find_map(|s| Some(Critical::Balance(*s, s.usage.balance?)))
    }

    /// 更新按鈕的說明，或這是上一次的結果。
    fn remark(&self, section: &Section<'_>) -> Option<&'static str> {
        self.refresh
            .note()
            .or_else(|| section.stale.then(|| stale_note(section.refused)))
    }

    fn narrow(&self, critical: &Critical<'_>) -> UiNode {
        let (Critical::Quota(section, _) | Critical::Balance(section, _)) = critical;
        // 52 DIP 只放得下四個字
        let remark = self.remark(section).map(|line| match line {
            REFUSED_NOTE => STALE_NOTE,
            "請稍後再試" => "稍後再試",
            other => other,
        });
        let mut children = vec![
            UiNode::Spacer,
            centered(service_icon(section.provider, 30.0)),
            UiNode::Spacer,
        ];
        match critical {
            Critical::Quota(section, quota) => {
                let (pct, color) = self.mode.metric(quota.used_pct, section.provider.color);
                let window = quota.window.label();
                let value = format!("{pct}%");
                let word = match self.mode {
                    MetricMode::Remaining => "剩餘",
                    MetricMode::Used => "已用",
                };
                children.extend([
                    vstack(
                        0.0,
                        vec![
                            center_note(remark.unwrap_or(&window)),
                            center_value(&value, fit_size(&value, 21.0, NARROW)),
                            center_note(word),
                        ],
                    ),
                    UiNode::Spacer,
                    Self::bar(pct, color),
                ]);
            }
            Critical::Balance(section, balance) => {
                let (amount, unit) = balance.brief();
                children.extend([
                    vstack(
                        0.0,
                        vec![
                            center_note(remark.unwrap_or(balance_label(section.usage, true))),
                            center_value(&amount, fit_size(&amount, 18.0, NARROW)),
                            center_note(unit),
                        ],
                    ),
                    UiNode::Spacer,
                ]);
            }
        }
        slim_card(children)
    }

    fn short(&self, critical: &Critical<'_>) -> UiNode {
        const ICON: f32 = 20.0;
        const GAP: f32 = 6.0;
        let (Critical::Quota(section, _) | Critical::Balance(section, _)) = critical;
        let provider = section.provider;
        let name = |label: String| {
            let label = text(label, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary, true);
            hstack(
                GAP,
                vec![service_icon(provider, ICON), label, UiNode::Spacer],
            )
        };
        let remark = self.remark(section);
        let rows = match critical {
            Critical::Quota(_, quota) => {
                let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
                let value = format!("{} {pct}%", self.mode.word());
                // 有群組時寫群組：圖示已經看得出是哪個服務
                let label = if quota.group.is_empty() {
                    provider.short
                } else {
                    quota.group.as_str()
                };
                let room = SHORT - ICON - 4.0 * GAP - text_ems(label) * FONT_BODY_MIN_DIP * 1.05;
                let value_size = fit_size(&value, 16.0, room).max(FONT_BODY_MIN_DIP);
                let below = remark.map_or_else(
                    || window_line(quota, false, self.now_ms, SHORT, FONT_CAPTION_MIN_DIP),
                    str::to_string,
                );
                vec![
                    hstack(
                        GAP,
                        vec![
                            name(label.to_string()).with_flex_share(1.0),
                            text(value, value_size, 700, SemanticColor::Primary, false),
                        ],
                    ),
                    UiNode::Spacer,
                    Self::bar(pct, color),
                    note(below, FONT_CAPTION_MIN_DIP),
                ]
            }
            Critical::Balance(_, balance) => {
                let amount = balance.text();
                let size = fit_size(&amount, 19.0, SHORT);
                let label = remark.unwrap_or(balance_label(section.usage, true));
                vec![
                    hstack(
                        GAP,
                        vec![
                            name(provider.short.to_string()).with_flex_share(1.0),
                            text(
                                label,
                                FONT_CAPTION_MIN_DIP,
                                500,
                                SemanticColor::Secondary,
                                false,
                            ),
                        ],
                    ),
                    UiNode::Spacer,
                    text(amount, size, 700, SemanticColor::Primary, true),
                ]
            }
        };
        slim_card(rows)
    }

    /// 2×4：服務由上而下，底部是更新時間；只有一個服務時用大數字。
    pub fn tall(&self, page: &Page, rest: &[usize]) -> UiNode {
        let sections = self.sections(&page.data);
        let mut children = match (sections.as_slice(), rest) {
            ([only], []) => self.tall_solo(only),
            _ => separated(self.tall_blocks(&sections, rest)),
        };
        children.push(UiNode::Spacer);
        children.push(self.tall_footer(&sections, page.others));
        card(STACK_GAP, children)
    }

    /// 2×4 的頁尾只放得下一種文字：按鈕的說明、其他頁、上次結果，平時是更新時間。
    fn tall_footer(&self, sections: &[Section<'_>], others: usize) -> UiNode {
        let refused = sections.iter().any(|s| s.refused);
        let stale = sections.iter().filter(|s| s.stale).count();
        let note_of = |line: &str| note(line, FONT_SECONDARY_MIN_DIP);
        let mut children = if let Some(line) = self.refresh.note() {
            vec![note_of(line)]
        } else if others > 0 {
            vec![
                note_of(&others_text(others)),
                icon_button("next_page", "chevron_right:plain"),
            ]
        } else if refused {
            vec![note_of(REFUSED_NOTE)]
        } else if stale == sections.len() {
            vec![note_of(STALE_NOTE)]
        } else if stale > 0 {
            vec![note_of("部分為上次結果")]
        } else {
            let line = self.updated_text().unwrap_or_default();
            vec![note_of(&line)]
        };
        children.extend([UiNode::Spacer, self.refresh.button()]);
        hstack(1.0, children)
    }

    /// 整張卡用同一種排法：由詳細到精簡，取第一種放得下的。
    fn tall_blocks(&self, sections: &[Section<'_>], rest: &[usize]) -> Vec<UiNode> {
        let quiet = !rest.is_empty();
        let count = sections.len() + usize::from(quiet);
        let gaps = f32::from(u8::try_from(count.saturating_sub(1)).unwrap_or(u8::MAX));
        let fixed = gaps * SEPARATOR + if quiet { QUIET_HEIGHT } else { 0.0 };
        let height = |styles: &[Style]| {
            let blocks = sections.iter().zip(styles);
            fixed
                + blocks
                    .map(|(s, style)| Self::tall_height(s, *style))
                    .sum::<f32>()
        };
        let whole = [
            Style::Detailed(Scale::MEDIUM),
            Style::Detailed(Scale::ROOMY),
            Style::Paired(Scale::NORMAL),
            Style::Paired(Scale::SNUG),
        ]
        .into_iter()
        .map(|style| vec![style; sections.len()])
        .find(|styles| height(styles) <= TALL_BUDGET);
        // 都放不下時，從額度最多的服務開始只留最緊的一項
        let trimmed = || {
            let mut styles = vec![Style::Paired(Scale::NORMAL); sections.len()];
            while height(&styles) > TALL_BUDGET {
                let most = (0..sections.len())
                    .filter(|&i| styles[i] == Style::Paired(Scale::NORMAL))
                    .max_by_key(|&i| (sections[i].usage.items(), std::cmp::Reverse(i)))
                    .filter(|&i| sections[i].usage.items() > 2)?;
                styles[most] = Style::Tightest(Scale::NORMAL);
            }
            Some(styles)
        };
        let styles = if count <= TALL_PAIRED_MAX {
            whole.or_else(trimmed)
        } else {
            None
        }
        .unwrap_or_else(|| vec![Style::Listed; sections.len()]);
        // 沒有寫倒數的排法：剩下的高度列出接下來的重置時間
        let resets = self.resets(sections);
        let spare = TALL_BUDGET - height(&styles) - SEPARATOR - line(FONT_CAPTION_MIN_DIP);
        let paired = styles.iter().all(|s| matches!(s, Style::Paired(_)));
        let rows = (2..=4_u8)
            .filter(|n| paired && f32::from(*n) * RESET_ROW <= spare)
            .max()
            .map_or(0, usize::from)
            .min(resets.len());
        // 只有一部分是上次的結果時，才需要標出是哪幾個
        let mark = !sections.iter().all(|s| s.stale);
        let mut blocks: Vec<UiNode> = sections
            .iter()
            .zip(styles)
            .map(|(section, style)| self.tall_block(section, style, mark))
            .collect();
        if quiet {
            blocks.push(self.tall_quiet(rest));
        }
        if rows >= 2 {
            blocks.push(self.reset_list(&resets, rows, false));
        }
        blocks
    }

    fn tall_height(section: &Section<'_>, style: Style) -> f32 {
        let quotas = &section.usage.quotas;
        let groups = tall_groups(quotas);
        let count = |n: usize| f32::from(u8::try_from(n).unwrap_or(u8::MAX));
        let headings = |scale: Scale| {
            let named = groups.iter().filter(|(name, _)| !name.is_empty()).count();
            let breaks = count(groups.len().saturating_sub(1)) * (scale.group_gap - scale.gap);
            count(named) * (scale.gap + line(scale.label)) + breaks
        };
        let balance = |scale: Scale| {
            if section.usage.balance.is_some() {
                scale.balance()
            } else {
                0.0
            }
        };
        match style {
            Style::Detailed(scale) => {
                let row = scale.gap + scale.row() + line(scale.note);
                scale.head() + headings(scale) + count(quotas.len()) * row + balance(scale)
            }
            Style::Paired(scale) => {
                let rows = groups.iter().map(|(_, part)| part.len().div_ceil(2)).sum();
                let row = scale.gap + scale.row() + line(scale.label);
                scale.head() + headings(scale) + count(rows) * row + balance(scale)
            }
            Style::Tightest(scale) => scale.head() + scale.gap + scale.row() + line(scale.label),
            Style::Listed => QUIET_HEIGHT,
        }
    }

    /// 名稱列：圖示與短名稱，右側是「上次」或收起的項數。
    fn tall_head(section: &Section<'_>, scale: Scale, tail: Option<String>) -> UiNode {
        let provider = section.provider;
        let mut children = vec![
            service_icon(provider, scale.icon),
            text(
                provider.short,
                scale.title,
                700,
                SemanticColor::Primary,
                true,
            ),
            UiNode::Spacer,
        ];
        children.extend(tail.map(|line| {
            text(
                line,
                FONT_CAPTION_MIN_DIP,
                500,
                SemanticColor::Secondary,
                false,
            )
        }));
        hstack(5.0, children)
    }

    fn tall_block(&self, section: &Section<'_>, style: Style, mark: bool) -> UiNode {
        let quotas = &section.usage.quotas;
        let kept = (mark && section.stale).then(|| "上次".to_string());
        match style {
            Style::Detailed(scale) | Style::Paired(scale) => {
                let groups = tall_groups(quotas).into_iter().map(|(group, part)| {
                    let mut rows = Vec::new();
                    if !group.is_empty() {
                        rows.push(group_heading(group, scale));
                    }
                    if matches!(style, Style::Detailed(_)) {
                        rows.extend(part.iter().map(|q| self.tall_row(section, q, scale)));
                    } else {
                        let pairs = part.chunks(2);
                        rows.extend(pairs.map(|pair| self.tall_pair(section, pair, scale)));
                    }
                    vstack(scale.gap, rows)
                });
                let mut children = vec![Self::tall_head(section, scale, kept)];
                if !quotas.is_empty() {
                    children.push(vstack(scale.group_gap, groups.collect()));
                }
                children.extend(Self::balance(section, scale, true));
                vstack(scale.gap, children)
            }
            Style::Tightest(scale) => {
                let items = section.usage.items();
                let more = (items > 1).then(|| format!("+{} 項", items - 1));
                let mut children = vec![Self::tall_head(section, scale, kept.or(more))];
                match tightest(quotas) {
                    Some(quota) => children.push(self.tall_cell(section, quota, true, scale)),
                    None => children.extend(Self::balance(section, scale, true)),
                }
                vstack(scale.gap, children)
            }
            Style::Listed => self.tall_line(section, kept),
        }
    }

    /// 一列一項：與大卡片相同的格子。
    fn tall_row(&self, section: &Section<'_>, quota: &Quota, scale: Scale) -> UiNode {
        let below = reset_phrase(quota.reset_s, self.now_ms);
        self.cell(section.provider, quota, quota.window.label(), below, scale)
    }

    /// 同一組的一或兩項：兩項各佔一半，一項佔全寬；時段、百分比與進度條都在同樣的高度。
    fn tall_pair(&self, section: &Section<'_>, pair: &[Quota], scale: Scale) -> UiNode {
        if let [only] = pair {
            return self.tall_cell(section, only, false, scale);
        }
        let cells = pair.iter().map(|quota| {
            let label = quota.window.label();
            self.tall_figure(section, quota, label, scale)
                .with_flex_share(1.0)
        });
        hstack(10.0, cells.collect())
    }

    /// 佔全寬的一項：上方寫時段與重置倒數。
    fn tall_cell(&self, section: &Section<'_>, quota: &Quota, named: bool, scale: Scale) -> UiNode {
        let line = window_line(quota, named, self.now_ms, TALL, scale.label);
        self.tall_figure(section, quota, line, scale)
    }

    /// 名稱、百分比與進度條，靠左對齊；名稱和其他尺寸一樣在進度條上方。
    fn tall_figure(
        &self,
        section: &Section<'_>,
        quota: &Quota,
        name: String,
        scale: Scale,
    ) -> UiNode {
        let (pct, color) = self.mode.metric(quota.used_pct, section.provider.color);
        vstack(
            0.0,
            vec![
                note(name, scale.label),
                self.value(pct, scale.value),
                Self::bar(pct, color),
            ],
        )
    }

    /// 五個以上的服務：名稱與時段一行，進度條與百分比一行，百分比欄同寬。
    fn tall_line(&self, section: &Section<'_>, stale: Option<String>) -> UiNode {
        const SCALE: Scale = Scale::NORMAL;
        let quota = tightest(&section.usage.quotas);
        let label = quota.map_or_else(
            || balance_label(section.usage, false).to_string(),
            |q| q.window.label(),
        );
        let room = TALL - SCALE.icon - 14.0 - text_ems(section.provider.short) * SCALE.title * 1.05;
        let label = (text_ems(&label) * FONT_CAPTION_MIN_DIP <= room).then_some(label);
        let head = Self::tall_head(section, SCALE, stale.or(label));
        let second = if let Some(quota) = quota {
            let (pct, color) = self.mode.metric(quota.used_pct, section.provider.color);
            let width = match self.mode {
                MetricMode::Remaining => 50.0,
                MetricMode::Used => 62.0,
            };
            let value = hstack(0.0, vec![UiNode::Spacer, self.value(pct, SCALE.value)]);
            hstack(
                0.0,
                vec![
                    Self::bar(pct, color).with_flex_share(1.0),
                    value.with_width(width),
                ],
            )
        } else {
            let amount = section.usage.balance.map(Balance::text).unwrap_or_default();
            let amount = text(amount, SCALE.value, 700, SemanticColor::Primary, false);
            hstack(0.0, vec![UiNode::Spacer, amount])
        };
        vstack(0.0, vec![head, second])
    }

    /// 已登入但沒有資料的服務：圖示一行，狀態一行。
    fn tall_quiet(&self, rest: &[usize]) -> UiNode {
        // 兩位數的「+n」需要多一點寬度
        let max_icons = if rest.len() > 14 { 4 } else { 5 };
        let icon = |idx: &usize| service_icon(PROVIDERS[*idx], Scale::NORMAL.icon);
        let mut icons: Vec<UiNode> = rest.iter().take(max_icons).map(icon).collect();
        if let [only] = rest {
            icons.push(text(
                PROVIDERS[*only].short,
                FONT_BODY_MIN_DIP,
                600,
                SemanticColor::Secondary,
                true,
            ));
        }
        icons.push(UiNode::Spacer);
        if rest.len() > max_icons {
            icons.push(note(
                format!("+{}", rest.len() - max_icons),
                FONT_CAPTION_MIN_DIP,
            ));
        }
        let state = state_message(self.effective(self.common_state(rest))).0;
        vstack(
            2.0,
            vec![hstack(5.0, icons), note(state, FONT_CAPTION_MIN_DIP)],
        )
    }

    /// 2×4 一個服務、兩項以內的額度：每項寫出細節；`head` 是名稱與方案。
    fn tall_details(&self, section: &Section<'_>, head: UiNode) -> Vec<UiNode> {
        let usage = section.usage;
        let quotas = &usage.quotas;
        let mut children = vec![head];
        // 兩項額度各三列事實；只有一項時全部列出，有紀錄時再加走勢圖
        let facts = if quotas.len() == 1 { 5 } else { 3 };
        let chart = match quotas.as_slice() {
            [only] => {
                let name = format!("{}{}", only.window.label(), self.mode.word_long());
                self.trend(section.provider, only, &name, false)
            }
            _ => None,
        };
        for quota in quotas {
            let detail = self.detail(section, quota, facts);
            if quotas.len() == 1 && chart.is_none() {
                // 只有一項而且沒有走勢圖：內容靠上，空白留在頁尾之前
                children.push(vstack(10.0, vec![UiNode::divider(), detail]));
                children.push(UiNode::Spacer);
            } else {
                children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer, detail]);
            }
        }
        if let Some(chart) = chart {
            children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer, chart]);
        }
        if let Some(balance) = usage.balance {
            children.push(UiNode::Spacer);
            if quotas.is_empty() {
                let amount = balance.text();
                let size = fit_size(&amount, 26.0, TALL);
                children.push(vstack(
                    0.0,
                    vec![
                        note(BALANCE_LABEL, FONT_SECONDARY_MIN_DIP),
                        text(amount, size, 700, SemanticColor::Primary, true),
                    ],
                ));
                if let Some(parts) = Self::balance_parts(usage, FONT_SECONDARY_MIN_DIP) {
                    children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer, parts]);
                }
            } else {
                children.extend(Self::balance(section, Scale::MEDIUM, true));
            }
        }
        children
    }

    /// 只有一個服務：名稱與方案在上；兩項以內是大數字，更多時一列一項。
    fn tall_solo(&self, section: &Section<'_>) -> Vec<UiNode> {
        const HEAD: Scale = Scale::new(22.0, 15.0, 13.0, 20.0, 12.0, 0.0);
        let usage = section.usage;
        let (quotas, plan) = (&usage.quotas, usage.plan.as_str());
        let short = plan.strip_prefix(section.provider.short);
        let plan = short
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(plan);
        // 方案放得下時寫在名稱右側，不另佔一行
        let name = text_ems(section.provider.short) * HEAD.title * 1.05 + HEAD.icon + 14.0;
        let beside = name + text_ems(plan) * FONT_CAPTION_MIN_DIP * 1.05 <= TALL;
        let titles = |tail: Option<String>| {
            if beside && tail.is_none() {
                let plan = (!plan.is_empty()).then(|| plan.to_string());
                return Self::tall_head(section, HEAD, plan);
            }
            let mut titles = vec![Self::tall_head(section, HEAD, tail)];
            if !plan.is_empty() {
                titles.push(note(plan, FONT_SECONDARY_MIN_DIP));
            }
            vstack(3.0, titles)
        };
        if quotas.len() <= 2 && quotas.iter().all(|q| q.group.is_empty()) {
            return self.tall_details(section, titles(None));
        }
        let top = HEAD.head() + 3.0 + line(FONT_SECONDARY_MIN_DIP) + 8.0;
        let budget = TALL_BUDGET - top;
        // 放不下時先縮小字級，再省略重置倒數，最後才收起剩餘最多的額度
        let measure = |quotas: &[Quota], scale: Scale, notes: bool| {
            let trimmed = ProviderUsage {
                quotas: quotas.to_vec(),
                balance: usage.balance,
                ..ProviderUsage::default()
            };
            let section = Section {
                usage: &trimmed,
                ..*section
            };
            let notes = if notes {
                0.0
            } else {
                f32::from(u8::try_from(quotas.len()).unwrap_or(u8::MAX)) * line(scale.note)
            };
            Self::tall_height(&section, Style::Detailed(scale)) - scale.head() - notes
        };
        let mut shown = quotas.clone();
        let fitting = [
            (Scale::MEDIUM, true),
            (Scale::ROOMY, true),
            (Scale::NORMAL, true),
            (Scale::MEDIUM, false),
            (Scale::ROOMY, false),
        ]
        .into_iter()
        .find(|&(scale, notes)| measure(&shown, scale, notes) <= budget);
        let (scale, notes) = fitting.unwrap_or((Scale::ROOMY, false));
        while shown.len() > 1 && measure(&shown, scale, notes) > budget {
            let spare = (0..shown.len()).min_by_key(|&i| shown[i].used_pct);
            shown.remove(spare.unwrap_or(0));
        }
        let hidden = quotas.len() - shown.len();
        let mut children = vec![titles((hidden > 0).then(|| format!("+{hidden} 項")))];
        for (group, part) in tall_groups(&shown) {
            children.push(UiNode::Spacer);
            let mut rows = Vec::new();
            if !group.is_empty() {
                rows.push(group_heading(group, scale));
            }
            rows.extend(part.iter().map(|quota| {
                let below = reset_phrase(quota.reset_s, self.now_ms).filter(|_| notes);
                let label = quota.window.label();
                self.cell(section.provider, quota, label, below, scale)
            }));
            children.push(vstack(scale.gap, rows));
        }
        if let Some(balance) = Self::balance(section, scale, true) {
            children.extend([UiNode::Spacer, balance]);
        }
        children
    }

    /// 2×4 已連結的服務都還沒有資料：標題寫明狀態，下方是灰色的服務清單。
    pub fn tall_skeleton(&self, linked: &[usize]) -> UiNode {
        const MAX: usize = 5;
        let state = self.effective(self.common_state(linked));
        let (headline, detail) = state_message(state);
        let heading = vec![
            text(headline, 15.0, 600, SemanticColor::Primary, true),
            UiNode::Spacer,
            self.refresh.button(),
        ];
        let shown = &linked[..linked.len().min(MAX)];
        let detail = if linked.len() > MAX {
            others_text(linked.len() - MAX)
        } else {
            detail.to_string()
        };
        let mut children = vec![vstack(
            1.0,
            vec![hstack(6.0, heading), note(detail, FONT_CAPTION_MIN_DIP)],
        )];
        for &idx in shown {
            let label = vec![
                muted_icon(PROVIDERS[idx], Scale::NORMAL.icon),
                text(
                    PROVIDERS[idx].short,
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Secondary,
                    true,
                ),
                UiNode::Spacer,
            ];
            children.push(UiNode::Spacer);
            children.push(vstack(
                CARD_GAP_TIGHT_DIP,
                vec![hstack(5.0, label), empty_track()],
            ));
        }
        children.push(UiNode::Spacer);
        card(0.0, children)
    }
}

/// 安靜列與精簡清單一列的高度：名稱一行、數值一行。
const QUIET_HEIGHT: f32 = 37.0;

/// 相鄰而且同一群組的額度分成一段。
fn tall_groups(quotas: &[Quota]) -> Vec<(&str, &[Quota])> {
    quotas
        .chunk_by(|a, b| a.group == b.group)
        .filter_map(|part| Some((part.first()?.group.as_str(), part)))
        .collect()
}

/// 群組名稱：之後的每項額度都屬於它，直到下一個群組。
fn group_heading(group: &str, scale: Scale) -> UiNode {
    text(group, scale.label, 600, SemanticColor::Secondary, true)
}

/// 剩餘最少的一項；一樣時取官方排在前面的。
fn tightest(quotas: &[Quota]) -> Option<&Quota> {
    quotas.iter().rev().max_by_key(|q| q.used_pct)
}
