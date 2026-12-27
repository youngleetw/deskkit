//! 寫進 `statusLine.command` 的指令。
//!
//! Windows 上的 Claude Code 有 Git Bash 時用 `bash -c` 執行狀態列，沒有時用 `PowerShell`（官方文件）。
//!
//! - **原本沒有狀態列**：只執行小程式，它不輸出任何文字，Claude Code 的畫面不多出一行。
//! - **Git Bash，原本有狀態列**：小程式只當管線裡的一段，把標準輸入原封不動往後傳；原本的指令一字不改，
//!   仍由 Claude Code 自己的 bash 執行，所以引號、輸出與結束代碼都和原來一樣。小程式不在時由 `cat` 接手。
//! - **`PowerShell`，原本有狀態列**：`PowerShell` 5.1 的管線會改掉位元組，所以改由小程式啟動同一個
//!   `PowerShell` 執行原本的指令並直接交給它標準輸入；小程式或狀態檔不在時，直接執行原本的指令。

use std::path::Path;

/// Claude Code 用哪一種 shell 執行狀態列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shell {
    /// Git Bash
    Bash,
    /// `PowerShell`（沒有安裝 Git Bash 時）
    PowerShell,
}

/// 小程式的參數：把標準輸入原封不動寫到標準輸出。
pub const PASS: &str = "--pass";
/// 小程式的參數：執行狀態檔裡原本的指令；後面接 `PowerShell` 的位置。
pub const THEN: &str = "--then";

const BASH_MIDDLE: &str = " --pass 2>/dev/null || cat; } | {\n";
const BASH_END: &str = "\n}";
const POWERSHELL_MIDDLE: &str = " --then $PSHOME; exit $LASTEXITCODE } else {\n";
const POWERSHELL_END: &str = "\n}";

/// 以正斜線表示的路徑（Git Bash 會吃掉沒有引號的反斜線；`PowerShell` 兩種都接受）。
fn slashed(path: &Path) -> Option<String> {
    Some(path.to_str()?.replace('\\', "/"))
}

fn quoted(text: &str, shell: Shell) -> String {
    let inner = match shell {
        Shell::Bash => text.replace('\'', r"'\''"),
        Shell::PowerShell => text.replace('\'', "''"),
    };
    format!("'{inner}'")
}

/// 兩種 shell 都不需要引號的路徑。
fn plain(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/:._-".contains(c))
}

/// 組出指令；`original` 是使用者原本的指令。路徑不是有效的 Unicode，或原本的指令以反斜線結尾
/// （會把後面的換行吃掉）時為 `None`。
#[must_use]
pub fn build(shell: Shell, helper: &Path, state: &Path, original: Option<&str>) -> Option<String> {
    let helper = slashed(helper)?;
    let Some(original) = original else {
        return Some(match shell {
            _ if plain(&helper) => helper,
            Shell::Bash => quoted(&helper, shell),
            Shell::PowerShell => format!("& {}", quoted(&helper, shell)),
        });
    };
    if original.trim_end().ends_with(['\\', '`']) || original.contains('\0') {
        return None;
    }
    let helper = quoted(&helper, shell);
    Some(match shell {
        Shell::Bash => format!("{{ {helper}{BASH_MIDDLE}{original}{BASH_END}"),
        Shell::PowerShell => {
            let state = quoted(&slashed(state)?, shell);
            format!(
                "if ((Test-Path -LiteralPath {helper}) -and (Test-Path -LiteralPath {state})) \
                 {{ & {helper}{POWERSHELL_MIDDLE}{original}{POWERSHELL_END}"
            )
        }
    })
}

/// 這個指令是不是我們寫的；是的話回傳裡面原本的指令（`Some(None)` 表示原本沒有）。
#[must_use]
pub fn unwrap(command: &str) -> Option<Option<String>> {
    if !command.contains(crate::HELPER_EXE) {
        return None;
    }
    let inner = |start: &str, middle: &str, end: &str| {
        let (head, rest) = command.split_once(middle)?;
        (head.starts_with(start) && head.trim_end_matches('\'').ends_with(crate::HELPER_EXE))
            .then(|| rest.strip_suffix(end))
            .flatten()
            .map(|original| Some(original.to_string()))
    };
    inner("{ '", BASH_MIDDLE, BASH_END)
        .or_else(|| inner("if ((Test-Path ", POWERSHELL_MIDDLE, POWERSHELL_END))
        .or_else(|| {
            let path = command.strip_prefix("& ").unwrap_or(command);
            let path = path
                .strip_prefix('\'')
                .map_or(Some(path), |p| p.strip_suffix('\''))?;
            (path.ends_with(crate::HELPER_EXE)
                && path.get(1..3) == Some(":/")
                && !path.contains(['\n', '|', ';', '"']))
            .then_some(None)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = r"C:\Users\王 小明\AppData\Local\DeskKit\claude-status-line\state.json";

    #[test]
    fn what_we_write_can_be_taken_apart_again() {
        for helper in [
            r"C:\Users\me\DeskKit\deskkit-claude-status.exe",
            r"C:\Users\O'Neil 王\DeskKit\deskkit-claude-status.exe",
        ] {
            for shell in [Shell::Bash, Shell::PowerShell] {
                for original in [
                    None,
                    Some("~/.claude/statusline.sh"),
                    Some("jq -r '\"[\\(.model.display_name)] 測試\"' # 註解"),
                    Some("a\nb"),
                ] {
                    let command = build(shell, Path::new(helper), Path::new(STATE), original)
                        .unwrap_or_default();
                    assert_eq!(
                        unwrap(&command),
                        Some(original.map(str::to_string)),
                        "{command}"
                    );
                }
            }
        }
    }

    #[test]
    fn commands_of_others_are_not_ours() {
        for command in [
            "~/.claude/statusline.sh",
            "tee log | C:/x/deskkit-claude-status.exe",
            "my-line --then 'C:/x/deskkit-claude-status.exe'",
            "",
        ] {
            assert_eq!(unwrap(command), None, "{command}");
        }
    }

    #[test]
    fn a_trailing_backslash_is_refused() {
        let helper = Path::new(r"C:\x\deskkit-claude-status.exe");
        assert_eq!(
            build(Shell::Bash, helper, Path::new(STATE), Some("echo a \\")),
            None
        );
    }
}
