//! 情境的背景寫入執行緒（`R-27`）：情境檔、切換時的設定合併寫入與「復原」時的設定還原，
//! 都不在 UI 執行緒上做磁碟與 DPAPI 的工作。
//!
//! - 情境檔：新的內容取代還沒寫的舊內容（只寫最新的一份）。
//! - 設定：依序處理；每一批寫完後把合併後的值（給桌面上的卡片直接套用）與改寫前的原始檔
//!   （「復原」用）交回 UI 執行緒。
//! - `Flush` 等前面的都寫完才回覆（結束與登出時同步等待，上限 [`FLUSH_TIMEOUT`]）。

#![forbid(unsafe_code)]

#[allow(clippy::wildcard_imports)] // 與 `scenes` 共用主程式的型別與輔助函式
use super::*;

/// 一個實例要合併寫入的非機密設定。
pub(super) struct ConfigJob {
    /// 實例的儲存名稱（[`deskkit_common::InstanceKey::storage_name`]；設定檔名由它組成）
    pub storage: String,
    /// 套件的 Manifest（只保留宣告的鍵、補上預設值）
    pub manifest: WidgetManifest,
    /// 情境或版面檔中的設定
    pub incoming: BTreeMap<String, String>,
}

/// 一批設定寫完後交回 UI 執行緒的結果。
#[derive(Debug, Default)]
pub(super) struct ConfigOutcome {
    /// 實際改寫的實例（儲存名稱）與合併後的完整設定（含本機機密）
    pub merged: Vec<(String, BTreeMap<String, String>)>,
    /// 改寫前的原始檔（要求保留時才收集）
    pub snapshots: ConfigSnapshots,
    /// 被還原的設定檔（「復原」匯入時）
    pub restored: Vec<PathBuf>,
}

enum WriterMsg {
    Scenes(PathBuf, Vec<u8>),
    Configs {
        dir: PathBuf,
        jobs: Vec<ConfigJob>,
        snapshot: bool,
        done: mpsc::Sender<ConfigOutcome>,
    },
    Restore {
        files: ConfigSnapshots,
        done: mpsc::Sender<ConfigOutcome>,
    },
    Flush(mpsc::Sender<()>),
}

/// 背景寫入執行緒的控制端（第一次使用時才建立執行緒）。
#[derive(Default)]
pub(super) struct SceneWriter {
    tx: Option<mpsc::Sender<WriterMsg>>,
    handle: Option<JoinHandle<()>>,
}

impl SceneWriter {
    fn ensure(&mut self) -> Option<&mpsc::Sender<WriterMsg>> {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel::<WriterMsg>();
            let handle = std::thread::Builder::new()
                .name("deskkit-scenes".into())
                .spawn(move || writer_loop(&rx))
                .ok()?;
            self.tx = Some(tx);
            self.handle = Some(handle);
        }
        self.tx.as_ref()
    }

    /// 送出一則訊息；執行緒無法使用時交回呼叫端（改在目前的執行緒處理，資料比停頓重要）。
    fn send(&mut self, msg: WriterMsg) -> Option<WriterMsg> {
        match self.ensure() {
            Some(tx) => tx.send(msg).err().map(|e| e.0),
            None => Some(msg),
        }
    }

    /// 寫入情境檔。
    pub(super) fn write_scenes(&mut self, path: &Path, bytes: Vec<u8>) {
        if let Some(msg) = self.send(WriterMsg::Scenes(path.to_path_buf(), bytes)) {
            handle_inline(msg);
        }
    }

    /// 合併寫入一批設定；結果從回傳的通道取得（UI 執行緒以 `try_recv` 輪詢，不等待）。
    pub(super) fn write_configs(
        &mut self,
        dir: &Path,
        jobs: Vec<ConfigJob>,
        snapshot: bool,
    ) -> mpsc::Receiver<ConfigOutcome> {
        let (done, rx) = mpsc::channel();
        let msg = WriterMsg::Configs {
            dir: dir.to_path_buf(),
            jobs,
            snapshot,
            done,
        };
        if let Some(msg) = self.send(msg) {
            handle_inline(msg);
        }
        rx
    }

    /// 把設定檔還原成先前保留的原始內容（不存在的刪除）。
    pub(super) fn restore_configs(
        &mut self,
        files: ConfigSnapshots,
    ) -> mpsc::Receiver<ConfigOutcome> {
        let (done, rx) = mpsc::channel();
        if let Some(msg) = self.send(WriterMsg::Restore { files, done }) {
            handle_inline(msg);
        }
        rx
    }

    /// 等前面的寫入都完成（結束與登出時；最多 [`FLUSH_TIMEOUT`]）。
    pub(super) fn flush(&mut self) {
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        if tx.send(WriterMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(FLUSH_TIMEOUT);
        }
    }
}

fn writer_loop(rx: &mpsc::Receiver<WriterMsg>) {
    while let Ok(first) = rx.recv() {
        // 一次取完排隊中的訊息：情境檔只寫最新的一份，設定依序處理
        let mut latest_scenes: Option<(PathBuf, Vec<u8>)> = None;
        let mut acks: Vec<mpsc::Sender<()>> = Vec::new();
        let mut next = Some(first);
        while let Some(msg) = next {
            match msg {
                WriterMsg::Scenes(path, bytes) => latest_scenes = Some((path, bytes)),
                WriterMsg::Flush(ack) => acks.push(ack),
                other => handle_inline(other),
            }
            next = rx.try_recv().ok();
        }
        if let Some((path, bytes)) = latest_scenes {
            save_status::check_layout(scene_store::write_scenes_bytes(&path, &bytes));
        }
        for ack in acks {
            let _ = ack.send(());
        }
    }
}

/// 處理一則訊息（寫入執行緒，或執行緒無法使用時的目前執行緒）。
fn handle_inline(msg: WriterMsg) {
    match msg {
        WriterMsg::Scenes(path, bytes) => {
            save_status::check_layout(scene_store::write_scenes_bytes(&path, &bytes));
        }
        WriterMsg::Configs {
            dir,
            jobs,
            snapshot,
            done,
        } => {
            let _ = done.send(write_configs(&dir, jobs, snapshot));
        }
        WriterMsg::Restore { files, done } => {
            restore_config_files(&files);
            let _ = done.send(ConfigOutcome {
                restored: files.into_iter().map(|(path, _)| path).collect(),
                ..ConfigOutcome::default()
            });
        }
        WriterMsg::Flush(ack) => {
            let _ = ack.send(());
        }
    }
}

/// 合併寫入設定（經既有的 DPAPI 儲存入口；這台電腦上的機密保留）。
fn write_configs(dir: &Path, jobs: Vec<ConfigJob>, snapshot: bool) -> ConfigOutcome {
    let mut out = ConfigOutcome::default();
    for job in jobs {
        let declared: BTreeSet<String> =
            job.manifest.config.iter().map(|f| f.key.clone()).collect();
        // 舊情境存的是當時的設定：先換成現在的項目，再濾掉資訊清單沒有宣告的
        let mut incoming = job.incoming;
        deskkit_common::host_options::upgrade(&job.manifest, &mut incoming);
        let (incoming, _) = layout_bundle::exportable_config(&incoming, Some(&declared));
        let path = config_file_path(dir, &job.storage);
        // 讀取、合併、保留原始檔與寫入在同一次持鎖內（`FP-14`）：延後中的便條內容先落盤並一起合併，
        // 之後排入的新內容也不會在這次寫入前落盤而被蓋掉
        let written = crate::persist::write_through(
            &path,
            || {
                let cipher = WindowsDpapiCipher;
                let existing =
                    load_instance_config_state(dir, &job.manifest, &job.storage, Some(&cipher))
                        .values;
                let merged = merge_scene_config(&existing, &incoming);
                if merged == existing {
                    return None;
                }
                let raw = snapshot.then(|| fs::read(&path).ok());
                let saved = save_widget_config_dpapi(dir, &job.storage, &merged);
                Some((merged, raw, saved))
            },
            |written| matches!(written, Some((_, _, Ok(())))),
        );
        let Some((merged, raw, saved)) = written else {
            continue;
        };
        if let Some(raw) = raw {
            if !out.snapshots.iter().any(|(p, _)| *p == path) {
                out.snapshots.push((path, raw));
            }
        }
        save_status::check_config(&job.storage, saved);
        out.merged.push((job.storage, merged));
    }
    out
}

/// 把設定檔還原成匯入前的原始內容（不存在的刪除）。
pub(super) fn restore_config_files(files: &[(PathBuf, Option<Vec<u8>>)]) {
    for (path, raw) in files {
        // 延後中的舊內容先寫出、還原、忘記雜湊都在同一次持鎖內（`FP-14`），之後不會蓋掉還原的內容
        let restored = crate::persist::write_through(
            path,
            || match raw {
                Some(bytes) => {
                    deskkit_common::atomic_file::write_atomic(path, bytes, false).map(|_| ())
                }
                None => match fs::remove_file(path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
            },
            Result::is_ok,
        );
        if let Err(err) = restored {
            save_status::record_config_failure(&path.display().to_string(), &err);
        }
    }
}
