# 交錯 A/B 的「改動前」執行檔：`bd4ef10`（v0.5.0）只加上量測，沒有任何行為改動（`FP-10`）。
#
#   git archive bd4ef10 | tar -x -C <before-src>
#   python docs/perf/instrument-bd4ef10.py <before-src> <本分支的工作目錄>
#   cargo build --release -j 2 -p deskkit-app --manifest-path <before-src>/Cargo.toml
#
# 加上的只有：`--perf-report` / `--perf-scenario`、`wait_for_ui_event` 的逾時／訊息計數、
# `wait_for_dwm_vsync` 的次數、桌面圖示查詢的次數與耗時、落盤次數、畫格時間，以及暖機結束時的一次喚醒
# （與改動後相同）。改動前沒有的事件來源與延後寫入佇列以回傳 0 的存根代替。
import io, re, sys
B = sys.argv[1]   # before-src
W = sys.argv[2]   # worktree
def rd(p): return io.open(p, encoding='utf-8').read()
def wr(p, s): io.open(p, 'w', encoding='utf-8', newline='\n').write(s)
def rep(s, a, b, cnt=1):
    assert s.count(a) == cnt, (a[:80], s.count(a))
    return s.replace(a, b)

# --- deskkit-common: 落盤次數計數器（與改動後相同）
wr(B + '/crates/deskkit-common/src/atomic_file.rs', rd(W + '/crates/deskkit-common/src/atomic_file.rs'))

# --- deskkit-desktop runtime_loop：計數器與行程取樣
p = B + '/crates/deskkit-desktop/src/runtime_loop.rs'
s = rd(p).replace('\r\n', '\n')
s = rep(s, "use windows::Win32::Foundation::FILETIME;", "use std::ffi::c_void;\nuse std::sync::atomic::{AtomicU64, Ordering};\n\nuse windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};\nuse windows::Win32::Foundation::{FILETIME, WAIT_TIMEOUT};")
s = rep(s, "    GetProcessTimes,\n};", "    GetProcessTimes, GetCurrentProcessId,\n};\nuse windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, SYSTEM_PROCESS_INFORMATION};")
s = rep(s, """pub fn wait_for_ui_event(timeout_ms: u32) {
    // SAFETY: 傳入空事件陣列與 `QS_ALLINPUT` 等候任何視窗訊息、`PostMessageW` 或逾時。
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT);
    }
}""", """pub fn wait_for_ui_event(timeout_ms: u32) {
    // SAFETY: 傳入空事件陣列與 `QS_ALLINPUT` 等候任何視窗訊息、`PostMessageW` 或逾時。
    let result = unsafe { MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT) };
    if result == WAIT_TIMEOUT {
        UI_WAIT_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
    } else {
        UI_WAIT_MESSAGES.fetch_add(1, Ordering::Relaxed);
    }
}

static UI_WAIT_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
static UI_WAIT_MESSAGES: AtomicU64 = AtomicU64::new(0);
static UI_VSYNC_WAITS: AtomicU64 = AtomicU64::new(0);

#[must_use]
pub fn ui_vsync_count() -> u64 {
    UI_VSYNC_WAITS.load(Ordering::Relaxed)
}

#[must_use]
pub fn ui_wait_counts() -> (u64, u64) {
    (
        UI_WAIT_TIMEOUTS.load(Ordering::Relaxed),
        UI_WAIT_MESSAGES.load(Ordering::Relaxed),
    )
}

#[must_use]
pub fn foreground_event_count() -> u64 {
    0
}
""")
s = rep(s, """pub fn wait_for_dwm_vsync() {
""", """pub fn wait_for_dwm_vsync() {
    UI_VSYNC_WAITS.fetch_add(1, Ordering::Relaxed);
""")
cur = rd(W + '/crates/deskkit-desktop/src/runtime_loop.rs')
i = cur.index("/// 效能報告用的完整行程取樣")
j = cur.index("const fn filetime_to_u64")
s = s.rstrip('\n') + '\n\n' + cur[i:j]
if 'const fn filetime_to_u64' not in s:
    k = cur.index("const fn filetime_to_u64")
    s += cur[k:cur.index('}', k) + 1] + '\n'
wr(p, s)

# --- desktop_icons：查詢次數計數器
p = B + '/crates/deskkit-desktop/src/desktop_icons.rs'
s = rd(p).replace('\r\n', '\n')
s += """
static ICON_QUERIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ICON_QUERY_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 行程啟動以來的桌面圖示查詢（次數, 累計微秒）。
#[must_use]
pub fn icon_query_stats() -> (u64, u64) {
    (
        ICON_QUERIES.load(std::sync::atomic::Ordering::Relaxed),
        ICON_QUERY_US.load(std::sync::atomic::Ordering::Relaxed),
    )
}

pub(crate) fn note_icon_query(started: std::time::Instant) {
    ICON_QUERIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ICON_QUERY_US.fetch_add(
        u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        std::sync::atomic::Ordering::Relaxed,
    );
}
"""
wr(p, s)

# --- desktop_icon_events 存根（改動前沒有事件來源）
wr(B + '/crates/deskkit-desktop/src/desktop_icon_events.rs', """//! 改動前沒有事件來源：效能報告的計數一律為 0。
#[must_use]
pub fn icon_event_counts() -> [u64; 4] {
    [0; 4]
}
#[must_use]
pub fn skipped_icon_checks() -> u64 {
    0
}
#[must_use]
pub fn raw_win_event_count() -> u64 {
    0
}
""")
p = B + '/crates/deskkit-desktop/src/lib.rs'
s = rd(p).replace('\r\n', '\n')
s = rep(s, "pub mod desktop_icons;", "pub mod desktop_icon_events;\npub mod desktop_icons;")
s = rep(s, "enumerate_desktop_icon_rects, icon_cell_rect,", "enumerate_desktop_icon_rects, icon_cell_rect, icon_query_stats,")
s = rep(s, "    ProcessMetricsSnapshot, pump_pending_messages, wait_for_dwm_vsync, wait_for_ui_event,", "    PerfProcessSample, ProcessMetricsSnapshot, foreground_event_count, pump_pending_messages,\n    ui_vsync_count, ui_wait_counts, wait_for_dwm_vsync, wait_for_ui_event,")
wr(p, s)

# --- deskkit-app
p = B + '/crates/deskkit-app/Cargo.toml'
s = rd(p).replace('\r\n', '\n')
s = rep(s, "deskkit-connect.workspace = true\n", "deskkit-connect.workspace = true\nserde.workspace = true\nserde_json.workspace = true\n")
wr(p, s)
wr(B + '/crates/deskkit-app/src/perf_report.rs', rd(W + '/crates/deskkit-app/src/perf_report.rs'))
cw = rd(W + '/crates/deskkit-app/src/wake_plan.rs')
i = cw.index("/// 主迴圈醒來的原因")  if "/// 主迴圈醒來的原因" in cw else cw.index("#[derive", cw.index("use "))
j = cw.index("    pub const fn index(self) -> usize {")
j = cw.index("}\n}\n", j) + 4
wr(B + '/crates/deskkit-app/src/wake_plan.rs', "//! 改動前：只保留效能報告需要的喚醒原因列舉。\n#![allow(dead_code)]\n\n" + cw[i:j])
wr(B + '/crates/deskkit-app/src/persist.rs', "//! 改動前沒有延後寫入佇列。\n#[must_use]\npub fn write_count() -> u64 {\n    0\n}\n")

p = B + '/crates/deskkit-app/src/main.rs'
s = rd(p).replace('\r\n', '\n')
s = rep(s, "mod logging;\n", "mod logging;\nmod perf_report;\nmod persist;\nmod wake_plan;\n")
# CLI
cur = rd(W + '/crates/deskkit-app/src/main.rs')
s = rep(s, "    duration_secs: Option<u64>,\n", "    duration_secs: Option<u64>,\n    perf: Option<perf_report::PerfOptions>,\n")
s = rep(s, "            duration_secs: None,\n", "            duration_secs: None,\n            perf: None,\n")
m = re.search(r"\n(\s*)\"--seconds\" =>", s)
assert m, "--seconds arm"
ind = m.group(1)
arm = (f"\n{ind}flag @ (\"--perf-report\" | \"--perf-scenario\") => {{\n"
       f"{ind}    if opts.parse_perf_flag(flag, args.get(i + 1)) {{\n"
       f"{ind}        i += 1;\n{ind}    }}\n{ind}}}")
s = s[:m.start()] + arm + s[m.start():]
i0 = cur.index("    /// 效能報告：`--seconds` 是量測長度")
i1 = cur.index("fn is_truthy_env")
methods = cur[i0:i1].rstrip().rstrip('}').rstrip()
k = s.index("fn is_truthy_env")
# 在 impl CliOptions 的結尾（is_truthy_env 前的最後一個 '}'）之前插入方法
end = s.rindex('}', 0, k)
s = s[:end] + methods + '\n' + s[end:]
s = rep(s, "            i += 1;\n        }\n        opts\n    }", "            i += 1;\n        }\n        opts.finish_perf_flags();\n        opts\n    }")
wr(p, s)
print("patched (main loop hooks next)")

# --- 主迴圈的量測掛點（不改變任何行為；只多了暖機結束時的一次喚醒，與改動後相同）
s = rd(p)
s = rep(s, """    let deadline = opts
        .duration_secs
        .map(|s| Instant::now() + Duration::from_secs(s));
    let mut last_suspended = false;
    let mut last_tz_check = Instant::now();""", """    let mut perf = opts
        .perf
        .clone()
        .map(|p| perf_report::PerfRecorder::new(p, Instant::now()));
    let mut perf_hide_pending = false;
    let deadline = perf
        .as_ref()
        .map(perf_report::PerfRecorder::end)
        .or_else(|| {
            opts.duration_secs
                .map(|s| Instant::now() + Duration::from_secs(s))
        });
    let mut last_suspended = false;
    let mut last_tz_check = Instant::now();""")
s = rep(s, """    loop {
        if let Some(end) = deadline {
            if Instant::now() >= end {
                break;
            }
        }

        let any_animating = widgets""", """    loop {
        if let Some(end) = deadline {
            if Instant::now() >= end {
                break;
            }
        }
        match perf.as_mut().and_then(|p| p.on_loop(Instant::now())) {
            Some(perf_report::ScenarioAction::OpenManager) => open_manager_on_start = true,
            Some(perf_report::ScenarioAction::HideAll) => perf_hide_pending = true,
            None => {}
        }

        let any_animating = widgets""")
s = rep(s, """            wait_for_ui_event(wait_ms);
        }
""", """            let wait_ms = perf
                .as_ref()
                .and_then(perf_report::PerfRecorder::pending_start)
                .map_or(wait_ms, |at| {
                    wait_ms.min(
                        u32::try_from(at.saturating_duration_since(Instant::now()).as_millis())
                            .unwrap_or(u32::MAX),
                    )
                });
            wait_for_ui_event(wait_ms);
        }
""")
s = rep(s, """                std::mem::take(&mut open_manager_on_start),
            );
            for cmd in commands {""", """                std::mem::take(&mut open_manager_on_start),
            );
            let mut commands = commands;
            if std::mem::take(&mut perf_hide_pending) {
                commands.push(TrayCommand::ToggleHideAll);
            }
            for cmd in commands {""")
s = rep(s, """                                        &mut dummy_w,
                                        &mut dummy_d,
                                    );
                                    // 管理中心開著時桌面上的堆疊照常運作""", """                                        &mut dummy_w,
                                        &mut dummy_d,
                                    );
                                    perf_report::note_manager_tick();
                                    if let Some(p) = perf.as_mut() {
                                        let _ = p.on_loop(Instant::now());
                                        p.record_frames(&dummy_w, &dummy_d);
                                    }
                                    // 管理中心開著時桌面上的堆疊照常運作""")
s = rep(s, """                                    *pending =
                                        tray.as_ref().is_some_and(SystemTrayHost::has_pending_exit);""", """                                    *pending =
                                        tray.as_ref().is_some_and(SystemTrayHost::has_pending_exit)
                                            || perf
                                                .as_ref()
                                                .is_some_and(|p| p.finished(Instant::now()));""")
i = s.index("        let (_, device_lost) = step_desktop_widgets_frame(")
j = s.index("        );\n", i) + len("        );\n")
s = s[:j] + """        if let Some(p) = perf.as_mut() {
            p.record_frames(&dummy_w, &dummy_d);
        }
""" + s[j:]
# 迴圈結束後寫出報告：在 save_state_for_exit 呼叫之前
i = s.index("    save_state_for_exit(\n", s.index("let (_, device_lost) = step_desktop_widgets_frame("))
s = s[:i] + """    if let Some(p) = perf.take() {
        let path = p.path().to_path_buf();
        let report = p.finish(&perf_report::ReportEnv {
            os_build,
            monitors: monitors.len(),
            widgets: widgets.len(),
            cold_start_ms,
        });
        match perf_report::write_report(&path, &report) {
            Ok(()) => tracing::info!(path = %path.display(), "已寫出效能報告"),
            Err(err) => tracing::warn!(error = %err, path = %path.display(), "無法寫出效能報告"),
        }
    }
""" + s[i:]
wr(p, s)
print("main loop hooks patched")

# --- 桌面圖示查詢計數
p = B + '/crates/deskkit-desktop/src/desktop_icons.rs'
s = io.open(p, encoding='utf-8').read()
a = "pub fn query_desktop_icon_layout(shell: Option<DesktopShellHandles>) -> Option<DesktopIconLayout> {\n    let _com_guard"
assert s.count(a) == 1
s = s.replace(a, """pub fn query_desktop_icon_layout(shell: Option<DesktopShellHandles>) -> Option<DesktopIconLayout> {
    let started = std::time::Instant::now();
    let layout = query_desktop_icon_layout_uncounted(shell);
    note_icon_query(started);
    layout
}

fn query_desktop_icon_layout_uncounted(
    shell: Option<DesktopShellHandles>,
) -> Option<DesktopIconLayout> {
    let _com_guard""")
io.open(p, 'w', encoding='utf-8', newline='\n').write(s)
print("ok")
