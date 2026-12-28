//! 可以讀取用量的官方命令列程式：每個程式一列資料（名稱、安裝位置、參數、解析方式）。
//!
//! 尋找時只看檔案在不在，不執行，也不碰程式自己的設定與登入資料。安裝位置的出處：
//! - Codex：官方儲存庫 `openai/codex` 的 `install.ps1`（獨立安裝）與 `codex-cli/bin/codex.js`（npm 套件內的
//!   原生執行檔）；桌面應用程式附帶的位置來自該儲存庫的問題回報，不是正式文件。
//! - Claude Code：官方安裝說明（`%USERPROFILE%\.local\bin`、`WinGet`）與 npm 套件的 `bin` 欄位。
//! - Antigravity CLI：官方安裝程式的預設路徑。
//! - arkcli（火山方舟）：npm 套件 `@volcengine/ark-cli` 1.0.106 的 `scripts/run.js`；用量指令與欄位見官方儲存庫
//!   `volcengine/ark-cli` 的 `arkcli-usage-plan.md`。
//! - Muse Code：官方文件只說明 `muse usage` 不會執行模型，沒有寫 Windows 的安裝路徑，所以只看 `PATH` 與
//!   使用者選的位置；`--json` 的欄位來自 `CodexBar` 的文件，格式不符時不顯示任何數字。
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use super::reports::{self, Report};
use crate::drives::on_fixed_drive;
use crate::{local_program, user_path};

/// 程式是怎麼裝的；診斷資料只寫種類，不寫路徑。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Install {
    /// 使用者自己選的位置
    Chosen,
    /// 官方安裝程式
    Installer,
    /// `WinGet`
    WinGet,
    /// npm 套件內的原生執行檔
    Npm,
    /// 桌面應用程式附帶的
    DesktopApp,
    /// `PATH` 中的其他位置
    Path,
}

impl Install {
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::Chosen => "自選位置",
            Self::Installer => "官方安裝程式",
            Self::WinGet => "WinGet",
            Self::Npm => "npm",
            Self::DesktopApp => "桌面應用程式附帶",
            Self::Path => "PATH",
        }
    }
}

/// 一個可能的安裝位置：環境變數指定的資料夾，加上固定的相對路徑。
struct Place {
    install: Install,
    base: &'static str,
    folder: &'static str,
    /// 檔案在子資料夾裡（名稱是版本或雜湊值），取最新的一個
    versions: bool,
}

const fn place(install: Install, base: &'static str, folder: &'static str) -> Place {
    Place {
        install,
        base,
        folder,
        versions: false,
    }
}

/// 怎麼取得用量。
pub(super) enum Reading {
    /// 執行兩個指令：檢查登入（已登入時結束代碼為 0；空的表示由輸出判斷），再輸出用量
    Commands {
        status: &'static [&'static str],
        usage: &'static [&'static str],
        parse: fn(&str) -> Report,
        /// 輸出沒有額度時，改讀它自己的用量畫面（目前只有 Claude Code，見 [`super::claude_screen`]）
        screen: bool,
    },
    /// 以標準輸入輸出交談（見 [`super::codex_talk`]）
    Talk { args: &'static [&'static str] },
}

/// 一個可以讀取用量的官方程式。
pub(crate) struct Program {
    /// 服務識別碼
    pub(super) service: &'static str,
    /// 顯示名稱
    pub(crate) name: &'static str,
    exe: &'static str,
    places: &'static [Place],
    /// npm 套件內的原生執行檔（相對於 `node_modules`）
    npm: &'static [&'static str],
    /// 最低版本；不必檢查時為 `None`
    pub(super) min_version: Option<[u32; 3]>,
    pub(super) reading: Reading,
    /// 官方的登入指令（在使用者看得到的終端機執行）
    pub(super) login: &'static [&'static str],
}

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

static PROGRAMS: [Program; 5] = [
    Program {
        service: "codex",
        name: "Codex",
        exe: "codex.exe",
        places: &[
            place(
                Install::Installer,
                "LOCALAPPDATA",
                r"Programs\OpenAI\Codex\bin",
            ),
            place(Install::WinGet, "LOCALAPPDATA", r"Microsoft\WinGet\Links"),
            place(
                Install::Installer,
                "USERPROFILE",
                r".codex\packages\standalone\current\bin",
            ),
            Place {
                versions: true,
                ..place(Install::DesktopApp, "LOCALAPPDATA", r"OpenAI\Codex\bin")
            },
        ],
        npm: &[
            r"@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex\node_modules\@openai\codex-win32-arm64\vendor\aarch64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex-win32-arm64\vendor\aarch64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex\vendor\aarch64-pc-windows-msvc\bin\codex.exe",
            r"@openai\codex\vendor\x86_64-pc-windows-msvc\codex\codex.exe",
            r"@openai\codex\vendor\aarch64-pc-windows-msvc\codex\codex.exe",
        ],
        // 之前的版本沒有 `account/read` 與 `account/rateLimits/read`；更早的沒有 `app-server`，會把它當成問題
        min_version: Some([0, 48, 0]),
        reading: Reading::Talk {
            args: &["-s", "read-only", "-a", "never", "app-server"],
        },
        login: &["login"],
    },
    Program {
        service: "claude",
        name: "Claude Code",
        exe: "claude.exe",
        places: &[
            place(Install::Installer, "USERPROFILE", r".local\bin"),
            place(Install::WinGet, "LOCALAPPDATA", r"Microsoft\WinGet\Links"),
        ],
        npm: &[
            r"@anthropic-ai\claude-code\bin\claude.exe",
            r"@anthropic-ai\claude-code\node_modules\@anthropic-ai\claude-code-win32-x64\claude.exe",
            r"@anthropic-ai\claude-code\node_modules\@anthropic-ai\claude-code-win32-arm64\claude.exe",
            r"@anthropic-ai\claude-code-win32-x64\claude.exe",
            r"@anthropic-ai\claude-code-win32-arm64\claude.exe",
        ],
        // `auth status` 從 2.1.41 開始；更早的版本會把它當成要送給模型的問題。
        // `/usage` 從 2.1.118 開始包含原本的 `/cost` 與 `/stats`（官方更新紀錄）
        min_version: Some([2, 1, 118]),
        reading: Reading::Commands {
            status: &["auth", "status"],
            usage: &[
                "-p",
                "/usage",
                "--output-format",
                "stream-json",
                "--verbose",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--settings",
                r#"{"disableAllHooks":true}"#,
            ],
            parse: reports::claude_code,
            screen: true,
        },
        login: &["auth", "login"],
    },
    Program {
        service: "gemini",
        name: "agy",
        exe: "agy.exe",
        places: &[place(Install::Installer, "LOCALAPPDATA", r"agy\bin")],
        npm: &[],
        // 之前的版本把沒有資料的剩餘量寫成 0，也不認得 `login --status`（可能改為開始登入）
        min_version: Some([1, 5, 28]),
        reading: Reading::Commands {
            status: &["login", "--status"],
            usage: &["usage", "--json"],
            parse: reports::agy,
            screen: false,
        },
        login: &["login"],
    },
    // 以下依官方文件製作，還沒有用真實帳號測試過
    Program {
        service: "doubao",
        name: "arkcli",
        exe: "arkcli.exe",
        places: &[],
        npm: &[
            r"@volcengine\ark-cli\node_modules\@volcengine\ark-cli-win32-x64\bin\arkcli-windows-amd64.exe",
            r"@volcengine\ark-cli\node_modules\@volcengine\ark-cli-win32-arm64\bin\arkcli-windows-arm64.exe",
            r"@volcengine\ark-cli\bin\arkcli-windows-amd64.exe",
            r"@volcengine\ark-cli\bin\arkcli-windows-arm64.exe",
        ],
        // 對話要明確寫 `+chat`：不認得的指令只會出錯，不會送給模型
        min_version: None,
        reading: Reading::Commands {
            status: &[],
            usage: &["usage", "plan", "--format", "json"],
            parse: reports::arkcli,
            screen: false,
        },
        login: &["auth", "login"],
    },
    Program {
        service: "muse",
        name: "Muse Code",
        exe: "muse.exe",
        places: &[],
        npm: &[],
        // 更早的版本不認得 `usage`，可能把它當成要送給模型的問題
        min_version: Some([1, 4, 13]),
        reading: Reading::Commands {
            status: &[],
            usage: &["usage", "--json"],
            parse: reports::muse,
            screen: false,
        },
        login: &["login"],
    },
];

/// 有官方程式可用的服務，依介面順序。
pub(crate) fn all() -> &'static [Program] {
    &PROGRAMS
}

/// 這個服務可以用的官方程式。
pub(crate) fn program(service: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|p| p.service == service)
}

/// 尋找程式時要看的地方。
pub(super) struct Surroundings<'a> {
    pub(super) var: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// `PATH` 的資料夾
    pub(super) path: Vec<PathBuf>,
    /// 可以去看的位置；其他位置（離線的網路磁碟機）連檔案在不在都不問
    pub(super) reachable: fn(&Path) -> bool,
}

impl Surroundings<'_> {
    /// 這台電腦現在的情況。
    pub(super) fn real() -> Surroundings<'static> {
        Surroundings {
            var: &|name| std::env::var_os(name).map(PathBuf::from),
            path: user_path::folders(),
            reachable: on_fixed_drive,
        }
    }
}

impl Program {
    /// 依序尋找：使用者選的位置、已知的安裝位置、npm 套件、`PATH`。
    pub(super) fn find(
        &self,
        chosen: Option<&Path>,
        around: &Surroundings<'_>,
    ) -> Option<(PathBuf, Install)> {
        let known = self.places.iter().flat_map(|p| {
            let folder = (around.var)(p.base).map(|base| base.join(p.folder));
            let files = match folder {
                None => Vec::new(),
                Some(folder) if !(around.reachable)(&folder) => Vec::new(),
                Some(folder) if p.versions => newest_first(&folder, self.exe),
                Some(folder) => vec![folder.join(self.exe)],
            };
            files.into_iter().map(|file| (file, p.install))
        });
        let modules = self.module_folders(around);
        let npm = modules
            .iter()
            .flat_map(|root| self.npm.iter().map(|file| (root.join(file), Install::Npm)));
        let on_path = around
            .path
            .iter()
            .map(|dir| (dir.join(self.exe), Install::Path));
        chosen
            .map(|file| (file.to_path_buf(), Install::Chosen))
            .into_iter()
            .chain(known)
            .chain(npm)
            .chain(on_path)
            .filter(|(file, _)| (around.reachable)(file))
            .find(|(file, _)| local_program::runnable(file))
    }

    /// 可能有這個程式的全域 `node_modules`：npm 與 pnpm 的預設位置，以及 `PATH` 中放著它的指令檔的資料夾。
    fn module_folders(&self, around: &Surroundings<'_>) -> Vec<PathBuf> {
        if self.npm.is_empty() {
            return Vec::new();
        }
        let under = |base: &str, rest: &str| (around.var)(base).map(|dir| dir.join(rest));
        let shim = Path::new(self.exe).with_extension("cmd");
        let local = around.path.iter().filter(|dir| (around.reachable)(dir));
        let beside = local.filter(|dir| dir.join(&shim).is_file());
        [
            under("APPDATA", r"npm\node_modules"),
            under("LOCALAPPDATA", r"pnpm\global\5\node_modules"),
        ]
        .into_iter()
        .flatten()
        .chain(beside.map(|dir| dir.join("node_modules")))
        .collect()
    }

    /// 使用者選的檔案是不是這個程式：執行檔本身，或 npm 的指令檔（改用套件內的原生執行檔）。
    pub(super) fn accept(&self, picked: &Path) -> Option<PathBuf> {
        let name = picked.file_name()?.to_str()?;
        if name.eq_ignore_ascii_case(self.exe) {
            return local_program::runnable(picked).then(|| picked.to_path_buf());
        }
        let shim = Path::new(self.exe).with_extension("cmd");
        if !name.eq_ignore_ascii_case(shim.to_str()?) {
            return None;
        }
        let root = picked.parent()?.join("node_modules");
        let files = self.npm.iter().map(|file| root.join(file));
        files.into_iter().find(|file| local_program::runnable(file))
    }
}

/// 子資料夾裡的執行檔，最近更新的在前。
fn newest_first(folder: &Path, exe: &str) -> Vec<PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .take(64)
        .map(|entry| entry.path().join(exe))
        .filter_map(|file| Some((std::fs::metadata(&file).ok()?.modified().ok()?, file)))
        .collect();
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    found.into_iter().map(|(_, file)| file).collect()
}

#[cfg(test)]
#[path = "programs_tests.rs"]
mod tests;
