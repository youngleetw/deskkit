//! 背景執行緒 `deskkit-album`：掃描資料夾、解碼照片。所有相簿共用一條，沒有工作時睡著。

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use deskkit_render::photo::PhotoImage;
use deskkit_render::photo_decode::{PhotoDecoder, PhotoError, civil_date};
use deskkit_render::photo_exif::PhotoDate;

use super::order::Sequence;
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
    Decoded { shots: Vec<Shot>, bad: Vec<bool> },
}

/// 送回主迴圈的結果。
#[derive(Debug)]
pub enum Reply {
    Work {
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

/// 啟動背景執行緒；`wake` 在每個結果送出後呼叫。通道關閉時執行緒結束。
pub fn spawn(replies: Sender<Reply>, wake: impl Fn() + Send + 'static) -> Option<Sender<Job>> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("deskkit-album".to_string())
        .spawn(move || run(&rx, &replies, &wake))
        .map_err(|err| tracing::warn!(%err, "無法建立相簿的背景執行緒"))
        .ok()?;
    Some(tx)
}

fn run(jobs: &Receiver<Job>, replies: &Sender<Reply>, wake: &impl Fn()) {
    let decoder = PhotoDecoder::new();
    if decoder.is_none() {
        tracing::warn!("無法啟動 Windows 影像元件，相簿不能顯示照片");
    }
    while let Ok(job) = jobs.recv() {
        if replies.send(perform(job, decoder.as_ref())).is_err() {
            return;
        }
        wake();
    }
}

/// 做完一項工作。
pub fn perform(job: Job, decoder: Option<&PhotoDecoder>) -> Reply {
    match job {
        Job::Scan {
            key,
            ticket,
            source,
        } => Reply::Work {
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
                    offset_minutes,
                };
                let shots = finder.find(&pick, &wants);
                Done::Decoded {
                    shots,
                    bad: finder.bad,
                }
            };
            Reply::Work { key, ticket, done }
        }
    }
}

struct Finder<'a> {
    decoder: Option<&'a PhotoDecoder>,
    listing: &'a Listing,
    sequence: Sequence,
    bad: Vec<bool>,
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
        match self.decoder?.decode(&file.path, want.size) {
            Ok(photo) => Some(Shot {
                cell: want.cell,
                pos,
                index,
                image: Arc::new(photo.image),
                date: photo.date.or_else(|| {
                    let local = file.modified + i64::from(self.offset_minutes) * 60;
                    civil_date(local.div_euclid(86_400))
                }),
            }),
            Err(err) => {
                // 檔案打不開可能只是暫時的（防毒掃描、還在複製），下次再試
                if err != PhotoError::Open {
                    if let Some(slot) = self.bad.get_mut(index) {
                        *slot = true;
                    }
                }
                None
            }
        }
    }
}
