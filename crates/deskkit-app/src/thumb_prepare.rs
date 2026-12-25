//! 小工具庫預覽的背景準備：讀取、驗證並連結套件程式碼，解碼透明卡片後面的桌布，
//! 以及畫出相簿的示意圖片。
//!
//! 這些事各要數十到兩百毫秒，在 UI 執行緒做會讓捲動停住。執行緒只在有工作時忙碌，
//! [`Preparer`] 釋放（管理中心關閉）後自行結束；做到一半的結果由
//! [`PreviewLoader`](deskkit_runtime::PreviewLoader) 丟棄。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use deskkit_common::package::InstalledWidgetPackage;
use deskkit_render::photo::PhotoImage;
use deskkit_render::wallpaper::{SharpPixels, SharpSource};
use deskkit_render::{OffscreenRenderer, RenderPacket, SharedGpuDevice, WallpaperBlurCache};
use deskkit_runtime::{PreviewLoader, WasmComponentHost};

/// `(套件 ID, manifest SHA-256)`。
type CodeKey = (String, String);

enum Job {
    Code(CodeKey, PathBuf, Box<PreviewLoader>),
    Photos,
    Wallpaper(SharpSource),
}

enum Done {
    Code(CodeKey),
    Photos(Arc<Vec<Arc<PhotoImage>>>),
    Wallpaper(SharpSource, SharpPixels),
}

fn run(job: Job) -> Done {
    match job {
        Job::Code(key, path, loader) => {
            if let Err(err) = loader.prepare(&key.0, &key.1, &path) {
                // 真正的原因由 UI 執行緒載入時回報給使用者
                tracing::debug!(id = %key.0, error = %err, "背景準備預覽程式碼失敗");
            }
            Done::Code(key)
        }
        Job::Photos => Done::Photos(deskkit_render::photo::sample_photos()),
        Job::Wallpaper(source) => Done::Wallpaper(source.clone(), source.decode()),
    }
}

pub struct Preparer {
    ask: Option<Sender<Job>>,
    done: Receiver<Done>,
    /// 已送出、還沒做完的套件
    loading: HashSet<CodeKey>,
    /// 做完的套件（不論成敗）：之後沒有備好的程式碼時直接在 UI 執行緒載入
    tried: HashSet<CodeKey>,
    drawing: bool,
    /// 正在解碼的桌布
    decoding: HashSet<SharpSource>,
    /// 解碼好、還沒交給離屏繪製的桌布
    decoded: Vec<SharpPixels>,
    /// 留著示意圖片，下一張相簿預覽才不必重畫
    photos: Option<Arc<Vec<Arc<PhotoImage>>>>,
}

impl Preparer {
    pub fn spawn() -> Self {
        let (ask, jobs) = mpsc::channel::<Job>();
        let (reply, done) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("deskkit-preview-load".to_string())
            .spawn(move || {
                for job in jobs {
                    if reply.send(run(job)).is_err() {
                        break;
                    }
                }
            });
        if let Err(err) = &started {
            tracing::warn!(error = %err, "無法啟動預覽的背景準備執行緒");
        }
        Self {
            ask: started.is_ok().then_some(ask),
            done,
            loading: HashSet::new(),
            tried: HashSet::new(),
            drawing: false,
            decoding: HashSet::new(),
            decoded: Vec::new(),
            photos: None,
        }
    }

    fn collect(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Code(key) => {
                    self.loading.remove(&key);
                    self.tried.insert(key);
                }
                Done::Photos(photos) => {
                    self.drawing = false;
                    self.photos = Some(photos);
                }
                Done::Wallpaper(source, pixels) => {
                    self.decoding.remove(&source);
                    self.decoded.push(pixels);
                }
            }
        }
    }

    fn send(&mut self, job: Job) -> bool {
        let sent = self.ask.as_ref().is_some_and(|ask| ask.send(job).is_ok());
        if !sent {
            self.ask = None;
        }
        sent
    }

    /// 現在能不能載入這個套件的沙盒；還沒備好時請背景準備並回傳 `false`。
    /// 背景試過而失敗的也回傳 `true`：由呼叫端載入並取得原因。
    pub fn code_ready(&mut self, host: &WasmComponentHost, pkg: &InstalledWidgetPackage) -> bool {
        self.collect();
        let key = (pkg.id().to_string(), pkg.manifest_sha256.clone());
        if self.tried.contains(&key) || host.preview_is_prepared(&key.0, &key.1) {
            return true;
        }
        if self.loading.contains(&key) {
            return false;
        }
        self.loading.insert(key.clone());
        let loader = Box::new(host.preview_loader());
        !self.send(Job::Code(key, pkg.cwasm_path.clone(), loader))
    }

    /// 相簿的示意圖片是否已備好；還沒有時請背景畫。
    pub fn photos_ready(&mut self) -> bool {
        self.collect();
        if self.photos.is_some() {
            return true;
        }
        if !self.drawing {
            self.drawing = self.send(Job::Photos);
        }
        !self.drawing
    }

    /// `packet` 要用的清楚桌布是否已在 `offscreen`；還沒有時請背景解碼。
    pub fn wallpaper_ready(
        &mut self,
        offscreen: &mut OffscreenRenderer,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> bool {
        self.collect();
        for pixels in self.decoded.drain(..) {
            offscreen.put_wallpaper(gpu, &pixels);
        }
        let Some(source) = offscreen.missing_wallpaper(packet, wallpaper) else {
            return true;
        };
        if self.decoding.contains(&source) {
            return false;
        }
        if !self.send(Job::Wallpaper(source.clone())) {
            return true;
        }
        self.decoding.insert(source);
        false
    }

    /// 已經沒有相簿預覽：放掉示意圖片。
    pub fn release_photos(&mut self) {
        self.photos = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn sample_photos_are_drawn_in_the_background_and_kept_until_released() {
        let mut prepare = Preparer::spawn();
        assert!(!prepare.photos_ready(), "第一次只送出要求");
        let until = Instant::now() + Duration::from_secs(30);
        while !prepare.photos_ready() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(prepare.photos.is_some());
        prepare.release_photos();
        assert!(prepare.photos.is_none());
    }

    #[test]
    fn without_a_thread_the_caller_does_the_work_itself() {
        let mut prepare = Preparer::spawn();
        prepare.ask = None;
        assert!(prepare.photos_ready());
    }
}
