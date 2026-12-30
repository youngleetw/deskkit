//! 從 Claude Code 自己的「/usage」畫面讀取方案額度。
//!
//! 有些登入方式的 `claude -p "/usage"` 只回報花費，額度只出現在互動畫面上；這時在看不見的主控台打開它，
//! 輸入 `/usage`、讀取畫面、按 Esc 離開。規則：
//! - 只在認得輸入列時輸入，而且只輸入 `/usage`；按 Enter 之前確認輸入列剛好是這幾個字，所以不會變成送給
//!   模型的問題。
//! - 任何其他畫面（登入、第一次設定、條款、權限…）都不回答，直接離開。唯一的例外是「是否信任這個資料夾」：
//!   只有畫面寫的剛好是 `DeskKit` 自己的空白資料夾時才選「是」。官方沒有不詢問的參數；Claude Code 會在
//!   `~/.claude.json` 的 `projects` 記下這個資料夾（`hasTrustDialogAccepted` 與使用統計）。
//! - 畫面文字不記錄；診斷資料只有進行到哪一步，以及有沒有看到百分比。
//!
//! 關閉整頁畫面、加大主控台、信任問題要先移動選項、Enter 可能要再按一次：這些情況參考 `CodexBar` 的
//! 文件（MIT，見 `docs/THIRD_PARTY_ASSETS.md`），程式碼為自行撰寫。
#![forbid(unsafe_code)]

use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

use super::super::UsageSnapshot;
use super::diagnostics::{self, Stage, TrustStop};
use super::local::Trouble;
use super::reports::{self, Report};
use super::reset_time::Clock;
use crate::local_program::{RunFault, Terminal};

/// 啟動參數：關閉 hooks、狀態列與遠端控制，不載入 MCP 伺服器，也不提供任何工具；都只影響這一次執行。
pub(super) const ARGUMENTS: &[&str] = &[
    "--strict-mcp-config",
    "--settings",
    r#"{"disableAllHooks":true,"remoteControlAtStartup":false}"#,
    "--tools=",
];

/// 官方文件列出的環境變數，只給這一次執行。
pub(super) const ENVIRONMENT: &[(&str, &str)] = &[
    // 不檢查也不安裝更新
    ("DISABLE_AUTOUPDATER", "1"),
    // 整頁模式只重畫改變的地方，標題會不見
    ("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", "1"),
    // 不留下對話紀錄與輸入紀錄
    ("CLAUDE_CODE_SKIP_PROMPT_HISTORY", "1"),
    // 不為了視窗標題詢問模型
    ("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1"),
    // 不載入外掛、技能、自訂按鍵與 CLAUDE.md
    ("CLAUDE_CODE_SAFE_MODE", "1"),
    // 固定使用一般的版面
    ("CLAUDE_AX_SCREEN_READER", "0"),
];

const COMMAND: &str = "/usage";
const ENTER: &str = "\r";
const ESCAPE: &str = "\u{1b}";
const UP: &str = "\u{1b}[A";
const DOWN: &str = "\u{1b}[B";

/// 各階段等多久。
#[derive(Debug, Clone, Copy)]
pub(super) struct Pace {
    /// 畫面維持不變多久才動作
    settle: Duration,
    /// 不認得的畫面給多少時間自己變成認得的
    unknown: Duration,
    /// 按鍵後多久沒有反應就再試一次
    again: Duration,
    /// 兩項額度都有而且不變多久才採用
    both: Duration,
    /// 只有一項額度，或完全沒有額度時，等多久才下結論
    fewer: Duration,
}

pub(super) const PACE: Pace = Pace {
    settle: Duration::from_millis(500),
    unknown: Duration::from_secs(12),
    again: Duration::from_secs(3),
    both: Duration::from_secs(1),
    fewer: Duration::from_secs(8),
};

/// 輸入 `/usage` 之前的畫面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// 還沒畫任何東西
    Blank,
    /// 空的輸入列
    Ready,
    /// 是否信任資料夾
    Trust,
    Login,
    /// 其他等使用者回答的畫面
    Question,
    Unknown,
}

/// 這個服務的畫面操作。
struct Visit<'a> {
    service: &'static str,
    terminal: &'a mut dyn Terminal,
    /// 我們自己的空白資料夾；不能確定是我們的時為原因，那就不回答信任問題
    folder: Result<&'a str, TrustStop>,
    pace: Pace,
    clock: &'a Clock,
}

type Step<T> = Result<Result<T, Trouble>, RunFault>;

/// `Result<Result<…>>` 的 `?`：外層是執行失敗，內層是有原因的結束。
macro_rules! done {
    ($step:expr) => {
        match $step? {
            Ok(value) => value,
            Err(trouble) => return Ok(Err(trouble)),
        }
    };
}

/// 操作已經啟動的 Claude Code，取得用量。
pub(super) fn read(
    service: &'static str,
    terminal: &mut dyn Terminal,
    folder: Result<&str, TrustStop>,
    pace: Pace,
    clock: &Clock,
) -> Step<UsageSnapshot> {
    let mut visit = Visit {
        service,
        terminal,
        folder,
        pace,
        clock,
    };
    diagnostics::stage(service, Stage::Starting);
    done!(visit.reach_prompt());
    let billed = by_api(&visit.terminal.lines());
    done!(visit.open_usage());
    let result = visit.read_limits(billed)?;
    visit.close_usage()?;
    Ok(result)
}

impl Visit<'_> {
    fn stage(&self, stage: Stage) {
        diagnostics::stage(self.service, stage);
    }

    /// 等下一個畫面；程式自己結束了就是沒有順利完成。
    fn next(&mut self) -> Step<Vec<String>> {
        if self.terminal.wait()? {
            Ok(Ok(self.terminal.lines()))
        } else {
            Ok(Err(Trouble::Failed))
        }
    }

    /// 等到空的輸入列；途中只回答信任我們自己的資料夾，其他問題一律離開。
    fn reach_prompt(&mut self) -> Step<()> {
        let mut seen = View::Blank;
        let mut since = Instant::now();
        let mut answered = false;
        loop {
            let lines = done!(self.next());
            let view = recognise(&lines);
            if view != seen {
                (seen, since) = (view, Instant::now());
            }
            let patience = match view {
                // 由整體的時間上限決定
                View::Blank => continue,
                View::Ready | View::Trust => self.pace.settle,
                // 可能還在畫：多等一下再下結論
                View::Login | View::Question => 4 * self.pace.settle,
                View::Unknown => self.pace.unknown,
            };
            if since.elapsed() < patience {
                continue;
            }
            match view {
                View::Ready => {
                    self.stage(Stage::Prompt);
                    return Ok(Ok(()));
                }
                View::Trust if !answered => {
                    self.stage(Stage::Trust);
                    done!(self.trust_our_folder());
                    answered = true;
                    since = Instant::now();
                }
                // 按過之後還在換畫面
                View::Trust if since.elapsed() < self.pace.again => {}
                View::Login => {
                    self.stage(Stage::Login);
                    return Ok(Err(Trouble::SignedOut));
                }
                View::Trust | View::Question => {
                    self.stage(Stage::Question);
                    return Ok(Err(Trouble::NeedsAnswer));
                }
                View::Blank | View::Unknown => {
                    self.stage(Stage::Unknown);
                    return Ok(Err(Trouble::Unfamiliar));
                }
            }
        }
    }

    /// 畫面寫的剛好是我們的資料夾時選「是」；選項確實移到「是」才按 Enter。
    fn trust_our_folder(&mut self) -> Step<()> {
        let started = Instant::now();
        // 最近一次按方向鍵的時間，以及當時選取的列
        let mut moved: Option<(Instant, usize)> = None;
        loop {
            let lines = self.terminal.lines();
            let choice = self.folder.and_then(|folder| trust_choice(&lines, folder));
            // 看不懂時可能只是畫到一半；移動選項要多一點時間
            let patience = self.pace.again * if moved.is_some() { 3 } else { 1 };
            let late = started.elapsed() > patience;
            let stop = match choice {
                Ok((yes, chosen)) if yes == chosen => {
                    self.terminal.send(ENTER);
                    return Ok(Ok(()));
                }
                Ok(_) if late && moved.is_some() => TrustStop::NotMoving,
                Ok((yes, chosen)) => {
                    // 已經移動了一列就接著按；沒有反應時隔一下再試
                    let ready = moved
                        .is_none_or(|(at, from)| from != chosen || at.elapsed() > self.pace.again);
                    if ready {
                        self.terminal.send(if yes > chosen { DOWN } else { UP });
                        moved = Some((Instant::now(), chosen));
                    }
                    done!(self.next());
                    continue;
                }
                Err(stop) => stop,
            };
            if late {
                diagnostics::trust_stopped(self.service, stop);
                return Ok(Err(if stop == TrustStop::Repository {
                    Trouble::Repository
                } else {
                    Trouble::NeedsAnswer
                }));
            }
            done!(self.next());
        }
    }

    /// 輸入 `/usage` 並打開用量畫面。
    fn open_usage(&mut self) -> Step<()> {
        self.terminal.send(COMMAND);
        let mut sent = Instant::now();
        let mut retyped = false;
        // 從哪一刻起看得到 `/usage`，而選單沒有標示停在哪裡
        let mut bare: Option<Instant> = None;
        // 輸入列剛好是 `/usage`，而且選單（有的話）也停在它上面
        loop {
            let lines = done!(self.next());
            let typed = prompt(&lines);
            let menu = suggestion(&lines);
            if typed.as_deref() == Some(COMMAND) {
                match menu {
                    Some(COMMAND) if marked(&lines) => break,
                    // 沒有選單或沒有標示選項的版本：可能只畫到一半，等一下確定不會再變。
                    // 由看到字的時候算起，電腦很忙時字本來就晚到，選單可能緊接在後
                    Some(COMMAND) | None => {
                        if bare.get_or_insert_with(Instant::now).elapsed() > self.pace.again {
                            break;
                        }
                        continue;
                    }
                    Some(_) => {}
                }
            }
            bare = None;
            if sent.elapsed() > 2 * self.pace.again {
                // 剛啟動時的按鍵可能沒有收到；只有輸入列還是空的才重新輸入
                if retyped || typed.as_deref() != Some("") {
                    self.stage(Stage::Unknown);
                    return Ok(Err(Trouble::Unfamiliar));
                }
                retyped = true;
                self.terminal.send(COMMAND);
                sent = Instant::now();
            }
        }
        self.stage(Stage::Typed);
        self.terminal.send(ENTER);
        let mut pressed = Instant::now();
        let mut tries = 1;
        loop {
            let lines = done!(self.next());
            if panel(&lines).is_some() {
                self.stage(Stage::Panel);
                return Ok(Ok(()));
            }
            if pressed.elapsed() > self.pace.again {
                let waiting = prompt(&lines).as_deref() == Some(COMMAND);
                if tries < 3 && waiting && matches!(suggestion(&lines), Some(COMMAND) | None) {
                    self.terminal.send(ENTER);
                    pressed = Instant::now();
                    tries += 1;
                } else if pressed.elapsed() > self.pace.unknown {
                    self.stage(Stage::Unknown);
                    return Ok(Err(Trouble::Unfamiliar));
                }
            }
        }
    }

    /// 等百分比出現並穩定下來。
    fn read_limits(&mut self, billed: bool) -> Step<UsageSnapshot> {
        let mut last = Report::Unreadable;
        let mut since = Instant::now();
        loop {
            let lines = done!(self.next());
            // 用量畫面不見了：可能正在重畫，時間到了才放棄
            let text = panel(&lines).unwrap_or_default();
            let report = if text.is_empty() {
                Report::Unreadable
            } else {
                reports::claude_screen(&text, self.clock)
            };
            if let Report::Usage(_) = &report {
                diagnostics::saw_percentages(self.service);
                self.stage(Stage::Limits);
            }
            let loading = loading(&text);
            let usage = matches!(report, Report::Usage(_));
            // 還在載入又沒有任何數字：由整體的時間上限決定
            if report != last || (loading && !usage) {
                (last, since) = (report, Instant::now());
                continue;
            }
            let both = matches!(&last, Report::Usage(u) if u.quotas.len() >= 2);
            // 以 API 計費時本來就沒有額度，不必多等
            let patience = if (both || billed) && !loading {
                self.pace.both
            } else {
                self.pace.fewer
            };
            if since.elapsed() < patience {
                continue;
            }
            return Ok(match last {
                Report::Usage(usage) => Ok(usage),
                Report::SignedOut => Err(Trouble::SignedOut),
                Report::Busy => Err(Trouble::Busy),
                Report::Hidden => Err(Trouble::Hidden),
                Report::Nothing if billed => Err(Trouble::NoPlan),
                Report::Nothing => Err(Trouble::NoLimits),
                Report::Unreadable => Err(Trouble::Unfamiliar),
            });
        }
    }

    /// 關閉用量畫面；結束程式由呼叫端負責。
    fn close_usage(&mut self) -> Result<(), RunFault> {
        self.terminal.send(ESCAPE);
        let sent = Instant::now();
        while sent.elapsed() < self.pace.again
            && self.terminal.wait()?
            && panel(&self.terminal.lines()).is_some()
        {}
        Ok(())
    }
}

/// 去掉開頭的框線與空白。
fn plain(line: &str) -> &str {
    line.trim_matches(|c: char| c.is_whitespace() || c == '\u{2502}')
}

/// 目前選取的項目（`❯ Yes…`、`❯ 1. Yes…`）的文字。
///
/// Claude Code 認不出終端機時（從圖形介面的程式啟動，沒有 `WT_SESSION` 或 `TERM`）改用 `>`。
fn selected(line: &str) -> Option<&str> {
    let text = plain(line).strip_prefix(['\u{276f}', '>'])?;
    // 標記後面一定有空白：`>>` 之類的不是
    (text.is_empty() || text.starts_with(char::is_whitespace)).then(|| text.trim())
}

/// 一整列的橫線。
fn rule(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() >= 20 && line.chars().all(|c| matches!(c, '\u{2500}' | '\u{2501}'))
}

/// 輸入列目前的內容（上下各有一條橫線）；沒有輸入列時為 `None`，灰色的提示字當成空的。
fn prompt(lines: &[String]) -> Option<String> {
    let at = lines
        .windows(3)
        .rposition(|three| rule(&three[0]) && rule(&three[2]) && selected(&three[1]).is_some())?;
    let text = selected(&lines[at + 1])?;
    let hint = text.starts_with("Try \"");
    Some(if hint {
        String::new()
    } else {
        text.to_string()
    })
}

/// 輸入列下方的指令選單停在哪一個指令：有 `❯` 時看它，沒有時看第一個。
fn suggestion(lines: &[String]) -> Option<&str> {
    let below = lines.iter().rposition(|line| rule(line))?;
    let menu = &lines[below + 1..];
    menu.iter()
        .filter_map(|line| selected(line))
        .chain(menu.iter().map(|line| plain(line)))
        .find(|line| line.starts_with('/'))
        .and_then(|line| line.split_whitespace().next())
}

/// 指令選單有 `❯` 標示目前的選項。
fn marked(lines: &[String]) -> bool {
    let below = lines.iter().rposition(|line| rule(line));
    below.is_some_and(|at| {
        lines[at + 1..]
            .iter()
            .filter_map(|line| selected(line))
            .any(|line| line.starts_with('/'))
    })
}

/// 用量畫面的文字（從分頁標題開始）；不是用量畫面時為 `None`。
fn panel(lines: &[String]) -> Option<String> {
    let tabs = lines.iter().rposition(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        ["Status", "Config", "Usage"]
            .iter()
            .all(|tab| words.contains(tab))
    })?;
    Some(lines[tabs..].join("\n"))
}

/// 還在載入（標示在「哪些用法占了多少」之前才算）。
fn loading(text: &str) -> bool {
    let text = text.to_lowercase();
    let limits = text.split("what's contributing").next().unwrap_or_default();
    ["loading", "refreshing", "fetching"]
        .iter()
        .any(|word| limits.contains(word))
}

/// 歡迎畫面寫著以 API 計費：沒有方案額度。
fn by_api(lines: &[String]) -> bool {
    lines.iter().any(|line| line.contains("API Usage Billing"))
}

fn recognise(lines: &[String]) -> View {
    let text = lines.join("\n").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if text.trim().is_empty() {
        View::Blank
    } else if has(&[
        "trust this folder",
        "trust this repository",
        "trust the files in this folder",
        "quick safety check:",
        "ready to code here?",
    ]) {
        View::Trust
    } else if has(&[
        "select login method",
        "paste code here",
        "browser didn't open",
        "please run /login",
        "sign in to continue",
    ]) {
        View::Login
    } else if prompt(lines).is_some_and(|text| text.is_empty()) {
        View::Ready
    } else if has(&[
        "let's get started",
        "choose the text style",
        "press enter to",
        "enter to continue",
        "enter to confirm",
        "enter to select",
        "esc to cancel",
        "esc to exit",
        "terms of service",
        "consumer terms",
        "do you want to",
        "(y/n)",
    ]) {
        View::Question
    } else {
        View::Unknown
    }
}

/// 信任問題裡「是」與目前選取的列；問的不是我們的資料夾，或看不懂選項時為停下的原因。
fn trust_choice(lines: &[String], folder: &str) -> Result<(usize, usize), TrustStop> {
    let option = |line: &str| {
        let line = selected(line).unwrap_or_else(|| plain(line));
        // 有些版本的選項前面有編號
        line.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ' '))
            .to_lowercase()
    };
    let yes: Vec<usize> = (0..lines.len())
        .filter(|at| {
            matches!(
                option(&lines[*at]).as_str(),
                "yes, i trust this folder" | "yes, proceed"
            )
        })
        .collect();
    // 選項是「是」上下連續的幾列；其他地方的標記（例如輸入列）不算
    let options = yes.first().map_or(0..0, |at| paragraph(lines, *at));
    let end = if yes.is_empty() {
        lines.len()
    } else {
        options.start
    };
    asks_about(&lines[..end], folder)?;
    let marks: Vec<usize> = options
        .filter(|at| selected(&lines[*at]).is_some())
        .collect();
    match (yes.as_slice(), marks.as_slice()) {
        ([yes], [mark]) => Ok((*yes, *mark)),
        _ => Err(TrustStop::Options {
            marks: marks.len(),
            yes: yes.len(),
        }),
    }
}

/// `at` 所在的段落：上下到空白列為止。
fn paragraph(lines: &[String], at: usize) -> Range<usize> {
    let blank = |line: &String| plain(line).is_empty();
    let start = lines[..at].iter().rposition(blank).map_or(0, |b| b + 1);
    let end = lines[at..]
        .iter()
        .position(blank)
        .map_or(lines.len(), |b| at + b);
    start..end
}

/// 開頭是磁碟機、網路位置或使用者資料夾的路徑。
fn starts_like_path(line: &str) -> bool {
    let mut c = line.chars();
    (c.next().is_some_and(|c| c.is_ascii_alphabetic())
        && c.next() == Some(':')
        && c.next().is_some_and(|c| matches!(c, '\\' | '/')))
        || line.starts_with("\\\\")
        // 開頭是 `~` 又有空白的是句子（例如「~/.claude/settings.json 有 hooks」）
        || (line.starts_with('~') && !line.contains(char::is_whitespace))
}

/// 選項上面有一段剛好是 `folder`（太長時可能折成幾列），而且沒有另一個自成一段的路徑。
/// 其他文字裡提到的路徑（例如設定檔的位置）不影響。
fn asks_about(lines: &[String], folder: &str) -> Result<(), TrustStop> {
    let clean = |text: &str| {
        let text = text.replace('/', "\\").to_ascii_lowercase();
        text.trim_end_matches('\\').to_string()
    };
    let folder = clean(folder);
    let mut ours = false;
    let mut stop = None;
    let mut at = 0;
    while at < lines.len() {
        let text = plain(&lines[at]);
        if !starts_like_path(text) {
            at += 1;
            continue;
        }
        // 折行的路徑：接上後面的列剛好是我們的資料夾
        let mut joined = String::new();
        let wrapped = lines[at..].iter().take(3).position(|line| {
            joined.push_str(plain(line));
            clean(&joined) == folder
        });
        if let Some(more) = wrapped {
            ours = true;
            at += more + 1;
            continue;
        }
        // 上層資料夾是 Git 儲存庫時，要信任的是整個儲存庫
        let path = clean(text);
        let above = folder
            .strip_prefix(&path)
            .is_some_and(|rest| rest.starts_with('\\'));
        let alone = paragraph(lines, at).all(|row| starts_like_path(plain(&lines[row])));
        if above {
            stop = Some(TrustStop::Repository);
        } else if alone {
            stop = stop.or(Some(TrustStop::OtherFolder));
        }
        at += 1;
    }
    match stop {
        Some(stop) => Err(stop),
        None if ours => Ok(()),
        None => Err(TrustStop::OtherFolder),
    }
}

/// 我們自己的空白資料夾的完整路徑：建立它，並確認不是連結、裡面沒有東西。
pub(super) fn own_folder(folder: &Path) -> Result<String, TrustStop> {
    let real = std::fs::create_dir_all(folder)
        .and_then(|()| std::fs::canonicalize(folder))
        .map_err(|_| TrustStop::NotOurs)?;
    let real = real.to_str().ok_or(TrustStop::NotOurs)?;
    let real = real.strip_prefix(r"\\?\").unwrap_or(real);
    // 中間任何一段是連結時，實際的位置會不一樣
    if !folder
        .to_str()
        .is_some_and(|folder| folder.eq_ignore_ascii_case(real))
    {
        return Err(TrustStop::NotOurs);
    }
    let mut inside = std::fs::read_dir(folder).map_err(|_| TrustStop::NotOurs)?;
    if inside.next().is_some() {
        return Err(TrustStop::NotEmpty);
    }
    Ok(real.to_string())
}

#[cfg(test)]
#[path = "claude_screen_tests.rs"]
mod tests;
