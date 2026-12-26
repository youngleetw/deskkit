use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use deskkit_common::{FlatNodeKind, UiNode};
use deskkit_render::photo::PhotoTransition;
use deskkit_render::photo_decode::PhotoDecoder;

use super::player::{Cursor, MotionPrefs, Now, Player, Settings};
use super::worker::{Done, Job, Reply, perform};
use super::{Card, Host};

/// 測試用的暫存資料夾；結束時刪除。
struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("deskkit-album-host-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("folder");
        Self(root)
    }

    /// 一張純色的 24 位元 BMP。
    fn photo(&self, name: &str, shade: u8) {
        let (width, height) = (64_u32, 48_u32);
        let pixels = usize::try_from(width * height * 3).expect("size");
        let mut bytes = b"BM".to_vec();
        bytes.extend((54 + width * height * 3).to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(54_u32.to_le_bytes());
        bytes.extend(40_u32.to_le_bytes());
        bytes.extend(width.to_le_bytes());
        bytes.extend(height.to_le_bytes());
        bytes.extend([1, 0, 24, 0]);
        bytes.extend([0; 24]);
        bytes.extend(std::iter::repeat_n(shade, pixels));
        self.write(name, &bytes);
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join(name), bytes).expect("file");
    }

    fn photos(tag: &str, count: u8) -> Self {
        let folder = Self::new(tag);
        for i in 0..count {
            folder.photo(&format!("p{i}.bmp"), 10 + i * 10);
        }
        folder
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
        fs::read_dir(&self.0)
            .expect("list")
            .map(|e| e.expect("entry").path())
            .map(|p| {
                let time = fs::metadata(&p).expect("meta").modified().expect("time");
                (p.clone(), (fs::read(&p).expect("read"), time))
            })
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 一張卡片與它的假時鐘；背景工作立刻做完。
struct Stage {
    player: Player,
    decoder: PhotoDecoder,
    now: Now,
    prefs: MotionPrefs,
}

const START_MS: u64 = 1_796_900_000_000;

impl Stage {
    fn new(folder: &Path, config: &[(&str, &str)], cursor: Option<Cursor>) -> Self {
        let now = Now {
            at: Instant::now(),
            unix_ms: START_MS,
            offset_minutes: 480,
        };
        let mut stage = Self {
            player: Player::new(settings(folder, config), cursor, now),
            decoder: PhotoDecoder::new().expect("wic"),
            now,
            prefs: MotionPrefs::default(),
        };
        stage
            .player
            .set_cells(&[(90, 60), (40, 30), (40, 30)], (100, 100));
        stage
    }

    /// 做完目前能做的所有工作；回傳做了幾項。
    fn run(&mut self) -> usize {
        let mut done = 0;
        while let Some(job) = self.player.next_job("card", self.now) {
            let Reply::Work {
                ticket,
                done: result,
                ..
            } = perform(0, job, Some(&self.decoder))
            else {
                unreachable!("只有掃描與解碼");
            };
            self.player.finish(ticket, result, self.prefs, self.now);
            // 只有一張照片時格子會改成整張卡片
            self.player
                .set_cells(&[(90, 60), (40, 30), (40, 30)], (100, 100));
            done += 1;
            assert!(done < 20, "停不下來");
        }
        done
    }

    fn pass(&mut self, ms: u64) {
        self.now.at += Duration::from_millis(ms);
        self.now.unix_ms += ms;
        self.player.settle(self.now.at);
    }

    /// 狀態字串的各個欄位（去掉版本）。
    fn state(&self) -> Vec<String> {
        let line = self.player.state_line(self.now.at);
        line.split(';').skip(1).map(str::to_string).collect()
    }

    /// 每一格左上角的灰階值：認得是哪一張照片。
    fn shown(&self) -> Vec<i32> {
        let photos = self.player.photos(self.now.at).expect("photos");
        photos
            .cells
            .iter()
            .map(|c| {
                let average = c.current.as_ref().expect("photo").average()[0];
                #[allow(clippy::cast_possible_truncation)]
                let shade = (average * 255.0).round() as i32;
                shade
            })
            .collect()
    }

    fn transition(&self, cell: usize) -> Option<(PhotoTransition, bool)> {
        let photos = self.player.photos(self.now.at)?;
        let motion = photos.cells.get(cell)?.motion.as_ref()?;
        Some((motion.kind, motion.forward))
    }
}

fn settings(folder: &Path, config: &[(&str, &str)]) -> Settings {
    let mut values: BTreeMap<String, String> = [
        ("folder", folder.to_str().expect("utf8")),
        ("order", "name"),
        ("interval", "10s"),
    ]
    .into_iter()
    .chain(config.iter().copied())
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    values.retain(|_, v| !v.is_empty());
    Settings::read(&values)
}

#[test]
fn a_collage_changes_one_cell_at_a_time_and_sleeps_in_between() {
    let folder = Folder::photos("collage", 5);
    let before = folder.snapshot();
    let mut stage = Stage::new(&folder.0, &[], None);
    assert_eq!(stage.state()[0], "scanning");
    assert_eq!(stage.run(), 2, "掃描一次、解碼一次");
    assert_eq!(stage.state()[..4], ["ok", "1", "5", "0"]);
    let first = stage.shown();
    assert!(first[0] < first[1] && first[1] < first[2]);

    // 換片之間沒有任何工作，下一次醒來正好是換片的時間
    stage.pass(9_990);
    assert_eq!(stage.run(), 0);
    let due = stage.player.next_due(stage.now).expect("due");
    assert_eq!(due, stage.now.at + Duration::from_millis(10));

    stage.pass(10);
    assert_eq!(stage.run(), 1);
    let second = stage.shown();
    assert_ne!(second[0], first[0]);
    assert_eq!(second[1..], first[1..]);
    assert_eq!(stage.transition(0), Some((PhotoTransition::Fade, true)));
    assert_eq!(stage.transition(1), None);
    stage.pass(599);
    assert!(stage.transition(0).is_some());
    stage.pass(2);
    assert_eq!(stage.transition(0), None, "0.6 秒後停下");

    stage.pass(9_500);
    stage.run();
    let third = stage.shown();
    assert_eq!(third[0], second[0]);
    assert_ne!(third[1], second[1], "輪到第二格");
    assert_eq!(folder.snapshot(), before, "照片檔案沒有任何改變");
}

#[test]
fn manual_steps_move_the_whole_group_and_come_back() {
    let folder = Folder::photos("manual", 7);
    let mut stage = Stage::new(&folder.0, &[("transition", "zoom")], None);
    stage.run();
    let first = stage.shown();
    stage.pass(9_000);
    stage.player.skip(true);
    stage.run();
    let second = stage.shown();
    assert!(second.iter().all(|s| !first.contains(s)), "三張都換了");
    assert_eq!(stage.transition(2), Some((PhotoTransition::Slide, true)));
    stage.pass(5_000);
    assert_eq!(stage.run(), 0, "手動換片後重新計時");
    stage.player.skip(false);
    stage.run();
    assert_eq!(stage.shown(), first);
    assert_eq!(stage.transition(0), Some((PhotoTransition::Slide, false)));
}

#[test]
fn pausing_stops_the_clock_and_a_restart_continues() {
    let folder = Folder::photos("pause", 7);
    let config = [("order", "random")];
    let mut stage = Stage::new(&folder.0, &config, None);
    stage.run();
    assert!(stage.player.take_save(stage.now), "新的隨機順序要存");
    stage.pass(10_000);
    stage.run();
    stage.pass(10_000);
    stage.run();
    stage.player.toggle(stage.now);
    assert_eq!(stage.state()[3], "1");
    assert_eq!(stage.player.next_due(stage.now), None);
    stage.pass(3_600_000);
    assert_eq!(stage.run(), 0);

    let wire = stage.player.cursor().to_wire();
    let cursor = Cursor::parse(&wire).expect("cursor");
    assert_eq!(cursor, stage.player.cursor());
    stage.player.skip(true);
    stage.run();
    let expected = stage.shown();

    // 重新啟動：仍然暫停，下一組與沒有重新啟動時相同
    let mut again = Stage::new(&folder.0, &config, Some(cursor));
    again.run();
    assert_eq!(again.state()[3], "1");
    again.player.skip(true);
    again.run();
    assert_eq!(again.shown(), expected);
}

#[test]
fn late_or_calm_switches_do_not_animate() {
    let folder = Folder::photos("late", 5);
    let mut stage = Stage::new(&folder.0, &[("transition", "slide")], None);
    stage.run();
    stage.pass(60_000);
    stage.run();
    assert_eq!(stage.transition(0), None, "鎖定很久之後直接換");
    stage.prefs.reduced = true;
    stage.pass(10_000);
    stage.run();
    assert_eq!(stage.transition(1), Some((PhotoTransition::Fade, true)));
    stage.pass(201);
    assert_eq!(stage.transition(1), None);
    stage.prefs.plain = true;
    stage.pass(10_000);
    stage.run();
    assert_eq!(stage.transition(2), None);
}

#[test]
fn a_rebuilt_gpu_shows_the_same_photos_again() {
    let folder = Folder::photos("gpu", 5);
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    stage.pass(10_000);
    stage.run();
    assert!(stage.transition(0).is_some());
    let (before, status) = (stage.shown(), stage.state());
    let old = stage.player.photos(stage.now.at).expect("photos");
    let due = stage.player.next_due(stage.now);

    stage.player.gpu_lost();
    assert_eq!(stage.transition(0), None, "換掉的照片也不在了");
    assert_eq!(stage.run(), 1, "只重新解碼一次");
    assert_eq!((stage.shown(), stage.state()), (before, status));
    assert_eq!(stage.player.next_due(stage.now), due, "換片時間不變");
    let new = stage.player.photos(stage.now.at).expect("photos");
    for (old, new) in old.cells.iter().zip(&new.cells) {
        assert_ne!(old.current, new.current, "是新的像素");
    }
    assert_eq!(stage.run(), 0);

    // 資料夾剛好不在：說明原因，回來之後接著播
    let away = folder.0.with_extension("away");
    fs::rename(&folder.0, &away).expect("unplug");
    stage.player.gpu_lost();
    stage.run();
    assert_eq!(stage.state()[0], "missing");
    assert!(
        stage.player.photos(stage.now.at).is_none(),
        "不留下空白的照片"
    );
    fs::rename(&away, &folder.0).expect("plug");
    stage.pass(30_000);
    stage.run();
    assert_eq!(stage.state()[0], "ok");
    assert_eq!(stage.shown().len(), 3);
}

#[test]
fn a_missing_folder_keeps_the_photos_until_it_returns() {
    let folder = Folder::photos("missing", 4);
    let away = folder.0.with_extension("away");
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    let first = stage.shown();
    fs::rename(&folder.0, &away).expect("unplug");
    stage.pass(10_000);
    stage.run();
    assert_eq!(stage.state()[..3], ["missing", "1", "4"]);
    assert_eq!(stage.shown(), first);
    // 重新啟動後沒有照片可留，也不會一直重試
    let mut again = Stage::new(&folder.0, &[], None);
    again.run();
    assert_eq!(again.state()[0], "missing");
    assert_eq!(again.player.next_due(again.now), None);
    assert!(again.player.photos(again.now.at).is_none());

    fs::rename(&away, &folder.0).expect("plug");
    again.player.rescan();
    again.run();
    assert_eq!(again.state()[0], "ok");
    stage.pass(10_000);
    stage.run();
    assert_eq!(stage.state()[0], "ok", "到換片時間自己接回");
}

#[test]
fn broken_files_are_skipped_and_counted() {
    let folder = Folder::photos("broken", 2);
    folder.write("a0.jpg", b"");
    folder.write("a1.png", b"this is not a picture");
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    assert_eq!(stage.state()[2], "2");
    assert_eq!(stage.player.scan_note().as_deref(), Some("2;0;0"));
    // 照片比格子少：重複使用
    let shown = stage.shown();
    assert_eq!(shown[0], shown[2]);

    let only = Folder::new("only-broken");
    only.write("a.jpg", b"x");
    let mut stage = Stage::new(&only.0, &[], None);
    stage.run();
    assert_eq!(stage.state()[0], "unreadable");
    assert_eq!(stage.player.next_due(stage.now), None);

    // 掃描之後全部打不開：說明無法顯示，不會一直停在讀取中
    let gone = Folder::photos("gone", 2);
    let mut stage = Stage::new(&gone.0, &[], None);
    let scan = stage.player.next_job("card", stage.now).expect("scan");
    let Reply::Work { ticket, done, .. } = perform(0, scan, None) else {
        unreachable!("只有掃描與解碼");
    };
    stage.player.finish(ticket, done, stage.prefs, stage.now);
    for i in 0..2 {
        fs::remove_file(gone.0.join(format!("p{i}.bmp"))).expect("remove");
    }
    stage.run();
    assert_eq!(stage.state()[0], "unreadable");

    let empty = Folder::new("empty");
    empty.write("note.txt", b"x");
    let mut stage = Stage::new(&empty.0, &[], None);
    stage.run();
    assert_eq!(stage.state()[0], "empty");
}

/// OneDrive「僅限線上」的檔案有這個屬性。
fn cloud(folder: &Folder, name: &str, on: bool) {
    let status = std::process::Command::new("attrib")
        .arg(if on { "+O" } else { "-O" })
        .arg(folder.0.join(name))
        .status();
    assert!(status.expect("attrib").success());
}

#[test]
fn photos_only_in_the_cloud_are_explained_and_can_come_back() {
    let folder = Folder::photos("cloud", 2);
    cloud(&folder, "p0.bmp", true);
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    assert_eq!(stage.state()[..3], ["ok", "1", "1"]);
    assert_eq!(stage.player.scan_note().as_deref(), Some("0;0;1"));

    // 清單讀好之後才變成只在雲端
    let mut stage = Stage::new(&folder.0, &[], None);
    let scan = stage.player.next_job("card", stage.now).expect("scan");
    let Reply::Work { ticket, done, .. } = perform(0, scan, None) else {
        unreachable!("只有掃描與解碼");
    };
    stage.player.finish(ticket, done, stage.prefs, stage.now);
    cloud(&folder, "p1.bmp", true);
    stage.run();
    assert_eq!(stage.state()[0], "cloud");

    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    assert_eq!(stage.state()[0], "cloud");
    assert_eq!(stage.player.next_due(stage.now), None);
    cloud(&folder, "p0.bmp", false);
    stage.player.rescan();
    stage.run();
    assert_eq!(stage.state()[0], "ok");
}

#[test]
fn a_folder_that_never_answers_times_out() {
    let folder = Folder::photos("hang", 4);
    let mut stage = Stage::new(&folder.0, &[], None);
    assert!(stage.player.next_job("card", stage.now).is_some());
    stage.pass(45_000);
    stage.player.time_out(stage.now);
    assert_eq!(stage.state()[0], "missing");

    // 重試的間隔加倍，醒來六次之後不再特別醒來
    for wait in [30, 60, 120, 240, 480, 900] {
        let due = stage.now.at + Duration::from_secs(wait);
        assert_eq!(stage.player.next_due(stage.now), Some(due));
        stage.pass(wait * 1_000 - 1);
        assert!(stage.player.next_job("card", stage.now).is_none());
        stage.pass(1);
        assert!(stage.player.next_job("card", stage.now).is_some());
        assert_eq!(stage.state()[0], "missing", "重試時畫面不閃動");
        stage.player.time_out(stage.now);
    }
    assert_eq!(stage.player.next_due(stage.now), None);
    stage.pass(900_000);
    stage.run();
    assert_eq!(stage.state()[0], "ok", "桌面醒著時照樣再試");

    // 換片時卡住：照片留在畫面上
    stage.player.rescan();
    stage.run();
    let shown = stage.state()[1..3].to_vec();
    stage.pass(10_000);
    let job = stage.player.next_job("card", stage.now);
    assert!(matches!(job, Some(Job::Decode { .. })), "換片");
    stage.player.time_out(stage.now);
    assert_eq!(stage.state()[0], "missing");
    assert_eq!(stage.state()[1..3], shown);
    // 不會每次換片都再卡一次
    stage.pass(10_000);
    assert!(stage.player.next_job("card", stage.now).is_none());
    // 晚到的照片照樣換上去
    let Reply::Work { ticket, done, .. } = perform(0, job.expect("job"), Some(&stage.decoder))
    else {
        unreachable!("只有掃描與解碼");
    };
    stage
        .player
        .finish_late(ticket, done, stage.prefs, stage.now);
    assert_eq!(stage.state()[0], "ok");
}

/// 只有一張卡片的宿主；讀取由測試決定何時結束。
fn host_with(stage: Stage) -> Host {
    let mut host = Host::default();
    let card = Card {
        player: stage.player,
        cells: Vec::new(),
        moving: false,
        hidden_since: None,
        fresh: false,
    };
    host.cards.insert("card".to_string(), card);
    host
}

/// 能開始的話開始一項讀取，但還不做。
fn begin(host: &mut Host, now: Now) -> Option<(u64, Job)> {
    let player = &mut host.cards.get_mut("card")?.player;
    let folder = player.folder().to_path_buf();
    if !host.crew.has_room("card", &folder, now.at) {
        return None;
    }
    let job = player.next_job("card", now)?;
    Some((host.crew.note("card", &folder, now.at), job))
}

fn end(host: &mut Host, (id, job): (u64, Job), now: Now) {
    host.reply_to.send(perform(id, job, None)).expect("reply");
    host.collect(&mut [], Path::new(""), now);
}

fn phase(host: &Host, now: Now) -> String {
    let line = host.cards["card"].player.state_line(now.at);
    line.split(';').nth(1).unwrap_or_default().to_string()
}

#[test]
fn a_disk_that_needs_50_seconds_to_start_is_shown_when_it_is_ready() {
    let folder = Folder::photos("spin-up", 4);
    let mut stage = Stage::new(&folder.0, &[], None);
    let start = stage.now;
    stage.pass(45_000);
    let late = stage.now;
    stage.pass(5_000);
    let ready = stage.now;
    let mut host = host_with(stage);
    let scan = begin(&mut host, start).expect("scan");
    host.collect(&mut [], Path::new(""), late);
    assert_eq!(phase(&host, late), "missing");
    assert!(begin(&mut host, late).is_none(), "還卡著就不再開一條");
    end(&mut host, scan, ready);
    assert_eq!(phase(&host, ready), "scanning");
    assert!(matches!(
        begin(&mut host, ready),
        Some((_, Job::Decode { .. }))
    ));
}

#[test]
fn a_refresh_during_the_wait_happens_when_the_wait_ends() {
    // 在逾時之前或之後按下
    for clicked in [20_000, 47_000] {
        let folder = Folder::new("click");
        let mut stage = Stage::new(&folder.0, &[], None);
        let start = stage.now;
        let after = |ms: u64| Now {
            at: start.at + Duration::from_millis(ms),
            unix_ms: start.unix_ms + ms,
            ..start
        };
        stage.pass(0);
        let mut host = host_with(stage);
        let first = begin(&mut host, start).expect("scan");
        for ms in [20_000, 45_000, 47_000] {
            host.collect(&mut [], Path::new(""), after(ms));
            if ms == clicked {
                host.rescan("card", after(ms));
            }
            assert!(begin(&mut host, after(ms)).is_none(), "{clicked} {ms}");
        }
        assert_eq!(phase(&host, after(47_000)), "missing", "{clicked}");
        // 卡住的讀取結束：不管結果，立刻重新讀取
        let (id, _) = first;
        host.crew.finished(id);
        let again = begin(&mut host, after(50_000)).expect("again");
        folder.photo("new.bmp", 90);
        end(&mut host, again, after(50_100));
        assert_eq!(phase(&host, after(50_100)), "scanning", "{clicked}");
    }
}

#[test]
fn a_subfolder_swapped_for_a_link_is_not_followed() {
    let folder = Folder::photos("swap", 1);
    let sub = folder.0.join("sub");
    fs::create_dir(&sub).expect("sub");
    folder.photo("sub/p1.bmp", 80);
    let mut stage = Stage::new(&folder.0, &[("subfolders", "true")], None);
    let scan = stage.player.next_job("card", stage.now).expect("scan");
    let Reply::Work { ticket, done, .. } = perform(0, scan, None) else {
        unreachable!("只有掃描與解碼");
    };
    stage.player.finish(ticket, done, stage.prefs, stage.now);
    assert_eq!(stage.state()[2], "2");
    // 清單讀好之後，子資料夾被換成捷徑
    let moved = Folder::new("swap-target");
    fs::rename(sub.join("p1.bmp"), moved.0.join("p1.bmp")).expect("move");
    fs::remove_dir(&sub).expect("remove");
    let made = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([&sub, &moved.0])
        .output()
        .expect("mklink");
    assert!(made.status.success());
    let job = stage.player.next_job("card", stage.now).expect("decode");
    let result = perform(0, job, Some(&stage.decoder));
    let _ = fs::remove_dir(&sub);
    let Reply::Work {
        done: Done::Decoded { shots, .. },
        ..
    } = result
    else {
        unreachable!("解碼");
    };
    // 三格都只能用沒有被換掉的那一張
    let used: Vec<usize> = shots.iter().map(|shot| shot.index).collect();
    assert!(used.windows(2).all(|pair| pair[0] == pair[1]), "{used:?}");
    assert_ne!(used, [] as [usize; 0]);
}

#[test]
fn new_photos_are_noticed_at_the_next_switch() {
    let folder = Folder::photos("added", 2);
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    std::thread::sleep(Duration::from_millis(30));
    folder.photo("p9.bmp", 200);
    stage.pass(10_000);
    stage.run();
    assert_eq!(stage.state()[2], "3");
}

#[test]
fn a_single_photo_fills_the_card_and_never_wakes() {
    let folder = Folder::photos("one", 1);
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    assert_eq!(stage.shown().len(), 1);
    assert_eq!(stage.player.next_due(stage.now), None);
}

#[test]
fn changing_the_folder_drops_the_old_photos() {
    let (old, new) = (Folder::photos("old", 3), Folder::photos("new", 3));
    let mut stage = Stage::new(&old.0, &[], None);
    stage.run();
    stage.player.set_settings(settings(&new.0, &[]), stage.now);
    assert!(stage.player.photos(stage.now.at).is_none());
    stage.run();
    assert_eq!(stage.state()[0], "ok");
    // 還沒選資料夾
    stage
        .player
        .set_settings(settings(Path::new(""), &[]), stage.now);
    assert_eq!(stage.run(), 0);
    assert_eq!(stage.state()[0], "none");
}

#[test]
fn daily_switches_happen_at_local_midnight() {
    let folder = Folder::photos("daily", 3);
    let mut stage = Stage::new(&folder.0, &[("interval", "1d")], None);
    stage.run();
    let due = stage.player.next_due(stage.now).expect("due") - stage.now.at;
    let local = (START_MS + u64::try_from(due.as_millis()).expect("ms")) + 480 * 60_000;
    assert_eq!(local % 86_400_000, 0);
    assert!(due <= Duration::from_secs(86_400));
}

/// 小工具收得到的狀態沒有路徑或檔名。
#[test]
fn the_state_never_names_the_folder_or_a_file() {
    let folder = Folder::photos("private-name", 3);
    let mut stage = Stage::new(&folder.0, &[], None);
    stage.run();
    let line = stage.player.state_line(stage.now.at);
    let allowed = |c: char| c.is_ascii_digit() || matches!(c, ';' | '-');
    assert_eq!(
        line.replace("v1;ok;", "")
            .chars()
            .filter(|c| !allowed(*c))
            .count(),
        0,
        "{line}"
    );
}

#[test]
fn previews_use_sample_pictures_only_when_photos_are_drawn() {
    let nodes = |asset: &str| {
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Image {
                asset_id: asset.to_string(),
                corner_radius: 0.0,
            }],
        }
        .to_flat_nodes()
    };
    let shown = nodes("photo:0:fill");
    assert!(matches!(shown[1].kind, FlatNodeKind::Image { .. }));
    assert!(super::sample_photos(&shown).is_some());
    assert!(super::sample_photos(&nodes("photo:0:fill:probe")).is_none());
    assert!(super::sample_photos(&nodes("icon:photo")).is_none());
}

/// 量測（真實的解碼與離屏繪製）：`DESKKIT_ALBUM_BENCH` 指向有 `photos`、`many`、`hard` 的資料夾。
#[test]
#[ignore = "量測用：需要另外產生的照片"]
#[allow(clippy::too_many_lines)]
fn measure() {
    use deskkit_desktop::PerfProcessSample;
    use deskkit_render::{OffscreenRenderer, SharedGpuDevice};

    use super::scan::{Source, scan};

    #[allow(clippy::cast_precision_loss)]
    let mib = |bytes: u64| bytes as f64 / 1_048_576.0;
    let Some(root) = std::env::var_os("DESKKIT_ALBUM_BENCH").map(PathBuf::from) else {
        return;
    };
    let cells = [(672, 672), (348, 334), (348, 334)];
    for order in ["name", "random", "date"] {
        let started = Instant::now();
        let mut stage = Stage::new(&root.join("many"), &[("order", order)], None);
        stage.player.set_cells(&cells, (1024, 672));
        let listing = stage.player.next_job("card", stage.now).expect("scan");
        let Reply::Work { ticket, done, .. } = perform(0, listing, None) else {
            unreachable!();
        };
        stage.player.finish(ticket, done, stage.prefs, stage.now);
        let scanned = started.elapsed();
        stage.run();
        println!(
            "5,000 張 {order}: 掃描 {scanned:?}，第一組照片 {:?}，{}",
            started.elapsed(),
            stage.player.state_line(stage.now.at)
        );
    }

    let decoder = PhotoDecoder::new().expect("wic");
    let mut hard: Vec<PathBuf> = fs::read_dir(root.join("hard"))
        .expect("hard")
        .map(|e| e.expect("entry").path())
        .collect();
    hard.sort_by_key(|p| fs::metadata(p).map_or(0, |m| m.len()));
    for path in hard {
        let before = PerfProcessSample::capture();
        let started = Instant::now();
        let result = decoder.decode(&path, (672, 672));
        let took = started.elapsed();
        let after = PerfProcessSample::capture();
        println!(
            "{:?}: {:?} {took:?}，行程高峰 {:.1} → {:.1} MiB，之後 {:.1} MiB",
            path.file_name().unwrap_or_default(),
            result.map(|p| p.image.size()),
            mib(before.peak_private_bytes),
            mib(after.peak_private_bytes),
            mib(after.private_bytes)
        );
    }
    let listed = scan(&Source {
        folder: root.join("hard"),
        ..Source::default()
    })
    .expect("scan");
    println!(
        "hard: 列出 {}，太大略過 {}",
        listed.files.len(),
        listed.skipped
    );

    // 1,000 次換片，每次都畫轉場的三幀與靜止的一幀
    let gpu = SharedGpuDevice::new().expect("gpu");
    let mut offscreen = OffscreenRenderer::new(&gpu);
    let nodes = UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children: ["0:0,0,336,336", "1:338,0,174,167", "2:338,169,174,167"]
            .iter()
            .map(|a| UiNode::Image {
                asset_id: format!("photo:{a}"),
                corner_radius: 0.0,
            })
            .collect(),
    }
    .to_flat_nodes();
    let mut stage = Stage::new(&root.join("photos"), &[("transition", "zoom")], None);
    let mut draw = |stage: &Stage| {
        let packet = deskkit_render::RenderPacket {
            width_dip: 512.0,
            height_dip: 336.0,
            dpi_scale: 2.0,
            theme: deskkit_common::ThemeMode::Dark,
            screen_origin_px: (0, 0),
            nodes: nodes.clone().into(),
            opacity: 1.0,
            sonoma_fade: 0.0,
            stack: deskkit_render::StackVisual::default(),
            scale: 1.0,
            outset_dip: 16.0,
            lift: 0.0,
            button_states: Vec::new(),
            high_contrast: None,
            tone: deskkit_common::WidgetToneConfig::default(),
            font_family: None,
            tile_images: None,
            photos: stage.player.photos(stage.now.at),
            cover: None,
            card_hover: 0.0,
        };
        offscreen
            .render_to_frame(&gpu, &packet, None)
            .expect("draw");
    };
    // 對照組：只離屏繪製（沒有照片）、只解碼（不繪製）
    let control = |name: &str, step: &mut dyn FnMut()| {
        for round in 0..=4 {
            for _ in 0..500 {
                step();
            }
            let used = mib(PerfProcessSample::capture().private_bytes);
            println!("對照 {name} {}: {used:.1} MiB", (round + 1) * 500);
        }
    };
    control("只繪製", &mut || draw(&stage));
    let mut index = 0;
    control("只解碼", &mut || {
        let path = root.join(format!("photos/IMG_{}.jpg", index % 12));
        index += 1;
        drop(
            stage
                .decoder
                .decode(&path, cells[index % 3])
                .expect("decode"),
        );
    });
    draw(&stage);
    let empty = PerfProcessSample::capture();
    stage.player.set_cells(&cells, (1024, 672));
    let mut marks = Vec::new();
    for switch in 0..=1000 {
        while let Some(job) = stage.player.next_job("card", stage.now) {
            let Reply::Work { ticket, done, .. } = perform(0, job, Some(&stage.decoder)) else {
                unreachable!();
            };
            stage.player.finish(ticket, done, stage.prefs, stage.now);
        }
        for ms in [0, 300, 300, 301] {
            stage.pass(ms);
            draw(&stage);
        }
        if [0, 20, 100, 250, 500, 750, 1000].contains(&switch) {
            let held = u64::try_from(stage.player.image_bytes()).expect("bytes");
            marks.push((switch, PerfProcessSample::capture(), held));
        }
        stage.pass(9_099);
    }
    println!("沒有照片時 {:.1} MiB", mib(empty.private_bytes));
    for (switch, sample, held) in marks {
        println!(
            "換片 {switch}: 私有 {:.1} MiB，照片 {:.2} MiB，GDI {}，USER {}，handle {}",
            mib(sample.private_bytes),
            mib(held),
            sample.gdi_objects,
            sample.user_objects,
            sample.handle_count
        );
    }
}
