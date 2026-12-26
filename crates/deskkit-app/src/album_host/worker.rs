//! 背景執行緒 `deskkit-album`：掃描資料夾、解碼照片。
//!
//! 每項工作自己一條執行緒，做完就結束：磁碟沒有回應時（睡著的外接硬碟、斷線的網路磁碟）卡住的
//! 讀取無法取消，但只會影響那張卡片。[`Crew`] 記著進行中的工作，限制同時的數量，並讓太久沒有
//! 結果的工作逾時。

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use deskkit_render::photo::PhotoImage;
use deskkit_render::photo_decode::{PhotoDecoder, PhotoError, civil_date};
use deskkit_render::photo_exif::PhotoDate;

use super::order::Sequence;
use super::root::local_folder;
use super::scan::{Listing, ScanError, Source, folder_time, scan};

/// 要解碼的一格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    pub cell: usize,
    /// 像素大小
    pub size: (u32, u32),
}

/// 從哪裡開始找可以顯示的照片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// 從 `pos` 開始，每格依序用下一個位置；讀不出來的跳過。`step` 為 1 往後、-1 往前
    Walk { pos: i64, step: i64 },
    /// 每一格固定的位置（換尺寸時重新解碼）
    At(Vec<i64>),
}

/// 一項工作。
#[derive(Debug)]
pub enum Job {
    Scan {
        key: String,
        ticket: u64,
        source: Source,
    },
    Decode {
        key: String,
        ticket: u64,
        listing: Arc<Listing>,
        sequence: Sequence,
        /// 先確認資料夾沒有變：改變時改回傳新的清單
        check: Option<Source>,
        pick: Pick,
        wants: Vec<Want>,
        /// 已知讀不出來的照片
        bad: Vec<bool>,
        offset_minutes: i32,
    },
}

/// 解碼好的一格。
#[derive(Debug, Clone)]
pub struct Shot {
    pub cell: usize,
    pub pos: i64,
    pub index: usize,
    pub image: Arc<PhotoImage>,
    pub date: Option<PhotoDate>,
}

/// 工作結果。
#[derive(Debug)]
pub enum Done {
    Listed(Result<Listing, ScanError>),
    Decoded {
        shots: Vec<Shot>,
        bad: Vec<bool>,
        /// 有照片只在雲端而沒有讀取
        cloud: bool,
    },
}

/// 送回主迴圈的結果。
#[derive(Debug)]
pub enum Reply {
    Work {
        /// [`Crew`] 的工作編號
        id: u64,
        key: String,
        ticket: u64,
        done: Done,
    },
    /// 資料夾選擇視窗關閉（`None` 為取消）
    Picked {
        key: String,
        folder: Option<PathBuf>,
    },
}

impl Job {
    fn key(&self) -> &str {
        match self {
            Self::Scan { key, .. } | Self::Decode { key, .. } => key,
        }
    }
}

/// 同時最多幾項工作；超過 [`SLOW`] 的不算，它多半只是在等磁碟。
const MAX_BUSY: usize = 2;
/// 超過這麼久的工作不再擋住其他相簿。
const SLOW: Duration = Duration::from_secs(5);
/// 超過這麼久沒有結果就當作讀不到（掃描自己最多 20 秒）。
pub const GIVE_UP: Duration = Duration::from_secs(45);
/// 連同卡住的，最多幾條執行緒。
const MAX_THREADS: usize = 8;

/// 進行中的一項工作。
struct Run {
    id: u64,
    key: String,
    folder: PathBuf,
    since: Instant,
    /// 還有人等它的結果
    awaited: bool,
    thread: Option<JoinHandle<()>>,
}

/// 進行中的工作。
#[derive(Default)]
pub struct Crew {
    runs: Vec<Run>,
    last_id: u64,
}

impl Crew {
    /// 這張卡片能不能開始新的工作。同一個資料夾的上一項還沒結束（可能卡住了）就不再開一條。
    pub fn has_room(&self, key: &str, folder: &Path, now: Instant) -> bool {
        let busy = self.runs.iter().filter(|r| now < r.since + SLOW).count();
        !self.runs.iter().any(|r| r.key == key && r.folder == folder)
            && busy < MAX_BUSY
            && self.runs.len() < MAX_THREADS
    }

    /// 這個資料夾還有逾時的讀取卡著：再試也只會再卡一次。
    pub fn is_stuck(&self, key: &str, folder: &Path) -> bool {
        let mut runs = self.runs.iter();
        runs.any(|r| !r.awaited && r.key == key && r.folder == folder)
    }

    /// 記下一項工作；回傳它的編號。
    pub(super) fn note(&mut self, key: &str, folder: &Path, now: Instant) -> u64 {
        self.last_id += 1;
        self.runs.push(Run {
            id: self.last_id,
            key: key.to_string(),
            folder: folder.to_path_buf(),
            since: now,
            awaited: true,
            thread: None,
        });
        self.last_id
    }

    /// 在自己的執行緒上做一項工作；`wake` 在結果送出後呼叫。無法建立執行緒時回傳 `false`。
    pub fn start(
        &mut self,
        job: Job,
        folder: &Path,
        now: Instant,
        replies: Sender<Reply>,
        wake: impl Fn() + Send + 'static,
    ) -> bool {
        let id = self.note(job.key(), folder, now);
        let spawned = std::thread::Builder::new()
            .name("deskkit-album".to_string())
            .spawn(move || {
                let reply = perform(id, job, PhotoDecoder::new().as_ref());
                if replies.send(reply).is_ok() {
                    wake();
                }
            });
        match spawned {
            Ok(thread) => {
                if let Some(run) = self.runs.last_mut() {
                    run.thread = Some(thread);
                }
                true
            }
            // 不會有結果：立刻算逾時
            Err(err) => {
                tracing::warn!(%err, "無法建立相簿的背景執行緒");
                self.runs.retain(|r| r.id != id);
                false
            }
        }
    }

    /// 收到結果；回傳是否還有人等它（已經逾時的為 `false`），不認得時為 `None`。
    pub fn finished(&mut self, id: u64) -> Option<bool> {
        let at = self.runs.iter().position(|r| r.id == id)?;
        Some(self.runs.remove(at).awaited)
    }

    /// 逾時之後已經結束的工作。結果都送出了，收完還在的就是沒有結果（見 [`Self::sweep`]）。
    pub fn ended(&self) -> Vec<u64> {
        let ended = |r: &&Run| r.thread.as_ref().is_some_and(JoinHandle::is_finished);
        let runs = self.runs.iter().filter(|r| !r.awaited);
        runs.filter(ended).map(|r| r.id).collect()
    }

    /// 清掉沒有送出結果就結束的工作；`ended` 要在收結果之前取得。
    pub fn sweep(&mut self, ended: &[u64]) {
        self.runs.retain(|r| !ended.contains(&r.id));
    }

    /// 剛逾時的工作：`(卡片, 資料夾)`；每項只回報一次。
    pub fn overdue(&mut self, now: Instant) -> Vec<(String, PathBuf)> {
        let mut late = Vec::new();
        for run in &mut self.runs {
            if run.awaited && now >= run.since + GIVE_UP {
                run.awaited = false;
                late.push((run.key.clone(), run.folder.clone()));
            }
        }
        late
    }

    /// 卡片不在了：結果送回來也不要。
    pub fn forget(&mut self, key: &str) {
        for run in self.runs.iter_mut().filter(|r| r.key == key) {
            run.awaited = false;
        }
    }

    /// 下一次需要看一眼的時間：有人在等空位（`waiting`）時是最早不再擋路的，否則是最早逾時的。
    pub fn next_due(&self, waiting: bool, now: Instant) -> Option<Instant> {
        let slow = self.runs.iter().map(|r| r.since + SLOW);
        let slow = slow.filter(|at| waiting && *at > now);
        let late = self.runs.iter().filter(|r| r.awaited);
        slow.chain(late.map(|r| r.since + GIVE_UP)).min()
    }
}

/// 做完一項工作；`id` 原樣放進結果。
pub fn perform(id: u64, job: Job, decoder: Option<&PhotoDecoder>) -> Reply {
    match job {
        Job::Scan {
            key,
            ticket,
            source,
        } => Reply::Work {
            id,
            key,
            ticket,
            done: Done::Listed(scan(&source)),
        },
        Job::Decode {
            key,
            ticket,
            listing,
            sequence,
            check,
            pick,
            wants,
            bad,
            offset_minutes,
        } => {
            let changed = check
                .filter(|source| folder_time(&source.folder) != Ok(listing.folder_modified))
                .map(|source| scan(&source));
            let done = if let Some(listed) = changed {
                Done::Listed(listed)
            } else {
                let mut finder = Finder {
                    decoder,
                    listing: &listing,
                    sequence,
                    bad,
                    cloud: false,
                    offset_minutes,
                };
                let shots = finder.find(&pick, &wants);
                Done::Decoded {
                    shots,
                    bad: finder.bad,
                    cloud: finder.cloud,
                }
            };
            Reply::Work {
                id,
                key,
                ticket,
                done,
            }
        }
    }
}

struct Finder<'a> {
    decoder: Option<&'a PhotoDecoder>,
    listing: &'a Listing,
    sequence: Sequence,
    bad: Vec<bool>,
    cloud: bool,
    offset_minutes: i32,
}

impl Finder<'_> {
    fn find(&mut self, pick: &Pick, wants: &[Want]) -> Vec<Shot> {
        match pick {
            Pick::At(positions) => wants
                .iter()
                .filter_map(|want| self.shot(*want, *positions.get(want.cell)?))
                .collect(),
            Pick::Walk { pos, step } => {
                let mut pos = *pos;
                let mut order: Vec<Want> = wants.to_vec();
                if *step < 0 {
                    // 往回找時先決定最後一格
                    order.reverse();
                }
                let mut shots = Vec::with_capacity(order.len());
                for want in order {
                    // 每格最多把整份清單看一遍；都讀不出來就停
                    let found = (0..self.listing.files.len()).find_map(|_| {
                        let shot = self.shot(want, pos);
                        pos += step;
                        shot
                    });
                    match found {
                        Some(shot) => shots.push(shot),
                        None => break,
                    }
                }
                shots
            }
        }
    }

    fn shot(&mut self, want: Want, pos: i64) -> Option<Shot> {
        let index = self.sequence.at(pos)?;
        if self.bad.get(index).copied().unwrap_or(false) {
            return None;
        }
        let file = self.listing.files.get(index)?;
        // 讀完清單之後，途中任何一層被換成捷徑的都不跟著走：可能指到網路上的電腦
        if local_folder(&file.path).as_ref() != Ok(&file.path) {
            return None;
        }
        match self.decoder?.decode(&file.path, want.size) {
            Ok(photo) => Some(Shot {
                cell: want.cell,
                pos,
                index,
                image: Arc::new(photo.image.release_after_upload()),
                date: photo.date.or_else(|| {
                    let local = file.modified + i64::from(self.offset_minutes) * 60;
                    civil_date(local.div_euclid(86_400))
                }),
            }),
            // 檔案打不開可能只是暫時的（防毒掃描、還在複製），下次再試
            Err(PhotoError::Open | PhotoError::Link) => None,
            // 下載回來之後就能顯示
            Err(PhotoError::NotLocal) => {
                self.cloud = true;
                None
            }
            Err(PhotoError::Format | PhotoError::TooLarge) => {
                if let Some(slot) = self.bad.get_mut(index) {
                    *slot = true;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stuck_folder_only_holds_up_its_own_card() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (away, here) = (Path::new("Z:\\away"), Path::new("D:\\here"));
        let mut crew = Crew::default();
        let stuck = crew.note("a", away, at(0));
        crew.note("b", away, at(0));
        assert!(!crew.has_room("c", here, at(100)), "同時最多兩項");
        assert_eq!(crew.next_due(true, at(100)), Some(at(5_000)));
        assert!(crew.has_room("c", here, at(5_000)), "等太久的不擋路");
        assert!(!crew.has_room("a", away, at(5_000)));
        assert!(crew.has_room("a", here, at(5_000)), "換資料夾馬上能讀");

        assert_eq!(crew.next_due(false, at(5_000)), Some(at(45_000)));
        assert_eq!(crew.overdue(at(44_999)), []);
        let late = crew.overdue(at(45_000));
        assert_eq!(late, [("a".into(), away.into()), ("b".into(), away.into())]);
        assert!(crew.is_stuck("a", away) && !crew.is_stuck("a", here));
        assert_eq!(crew.overdue(at(45_001)), [], "只回報一次");
        assert_eq!(crew.next_due(false, at(45_001)), None, "之後不再醒來");
        assert_eq!(crew.finished(stuck), Some(false));
        assert!(crew.has_room("a", away, at(45_002)), "結束後才能再試");
    }

    #[test]
    fn stuck_threads_never_pile_up() {
        let now = Instant::now();
        let mut crew = Crew::default();
        for i in 0..MAX_THREADS {
            crew.note(&format!("card{i}"), Path::new("Z:\\away"), now);
        }
        assert!(!crew.has_room("next", Path::new("D:\\"), now + SLOW));
        crew.forget("card0");
        assert_eq!(crew.finished(1), Some(false));
        assert_eq!(crew.finished(2), Some(true));
        assert_eq!(crew.finished(2), None);
        assert!(crew.has_room("next", Path::new("D:\\"), now + SLOW));
    }
}
