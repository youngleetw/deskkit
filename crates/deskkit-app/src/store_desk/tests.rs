use std::fs;
use std::time::Instant;

use deskkit_common::trust::sha256_hex;
use deskkit_common::widget_look::WidgetLook;

use super::*;
use crate::store_host::tests::{Bench, ID, NOW, WASM, manifest};

/// 停用清單是整個行程共用的：會改到它的測試一次只能有一個。
static BLOCKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn blocking() -> std::sync::MutexGuard<'static, ()> {
    BLOCKING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn desk(bench: &Bench) -> StoreDesk {
    let source: Arc<dyn StoreSource> = Arc::clone(&bench.store) as Arc<dyn StoreSource>;
    StoreDesk::new(&bench.data, Some(bench.config.clone()), source)
}

/// 像管理中心一樣反覆詢問，直到內容符合。
fn until(
    desk: &mut StoreDesk,
    registry: &PackageRegistry,
    done: impl Fn(&ManagerCommunity) -> bool,
) -> ManagerCommunity {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut known = 0;
    loop {
        if let Some(view) = desk.query(known, true, registry, NOW) {
            known = view.revision;
            if done(&view) {
                return view;
            }
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 使用者安裝目錄裡有這份套件。
fn installed(bench: &Bench, manifest: &str) -> PackageRegistry {
    let root = bench.data.join("user-packages");
    let dir = root.join(ID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("manifest.toml"), manifest).unwrap();
    fs::write(dir.join("widget.wasm"), WASM).unwrap();
    fs::write(dir.join("widget.cwasm"), "cwasm").unwrap();
    PackageRegistry::discover(&[(root, PackageSource::UserInstalled)])
}

fn hash_of(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|bytes| sha256_hex(&bytes))
}

fn only(view: &ManagerCommunity) -> Arc<CommunityWidget> {
    assert_eq!(view.widgets.len(), 1);
    view.widgets[0].community.clone().unwrap()
}

pub fn request(widget_id: &str) -> ManagerThumbnailRequest {
    ManagerThumbnailRequest {
        widget_id: widget_id.to_string(),
        size: WidgetSize::Small2x2,
        theme: ThemeMode::Dark,
        high_contrast: None,
        tone: deskkit_common::WidgetToneConfig::default(),
        font_family: None,
        pixels_per_dip: 1.0,
        outset_dip: 16.0,
        config_values: BTreeMap::new(),
        shown: WidgetLook::default(),
        allow_sample: true,
        known_revision: None,
        unchanged: false,
        result: None,
        may_defer: false,
        deferred: false,
        pending: false,
        preparing: false,
        on_gpu: false,
    }
}

#[test]
fn the_shipped_app_has_no_community_section() {
    let bench = Bench::new("desk-none");
    let source: Arc<dyn StoreSource> = Arc::clone(&bench.store) as Arc<dyn StoreSource>;
    let shipped = deskkit_common::store_index::shipped_store();
    assert!(shipped.is_none(), "no address and no key are built in");
    let mut desk = StoreDesk::new(&bench.data, shipped, source);
    let registry = PackageRegistry::default();
    desk.command(CommunityCommand::Connect, NOW);
    desk.tick(NOW);
    assert!(desk.query(0, true, &registry, NOW).is_none());
    assert!(!desk.view(&registry, NOW).enabled);
    assert!(!desk.sync_blocked(&registry, &hash_of));
    assert!(desk.due_in(NOW).is_none());
    assert_eq!(bench.asked(), 0);
    assert!(!bench.data.exists());
}

#[test]
fn the_page_asks_first_then_lists_and_installs_after_consent() {
    let bench = Bench::new("desk-flow");
    bench.publish_package(5, &manifest(""), &[]);
    let mut desk = desk(&bench);
    let none = PackageRegistry::default();
    // 打開頁面只有說明卡片，沒有任何連線
    let invite = desk.query(0, true, &none, NOW).unwrap();
    assert!(invite.enabled && invite.widgets.is_empty());
    assert_eq!(invite.card.unwrap().button, "連線並瀏覽");
    assert!(desk.query(invite.revision, true, &none, NOW).is_none());
    assert_eq!(bench.asked(), 0);

    desk.command(CommunityCommand::Connect, NOW);
    let busy = desk.view(&none, NOW);
    assert!(
        busy.card.unwrap().busy,
        "the button is off while connecting"
    );
    let list = until(&mut desk, &none, |view| !view.widgets.is_empty());
    assert!(list.card.is_none() && list.notice.is_none());
    let row = only(&list);
    assert_eq!(row.state, CommunityState::Install);
    let consent = row.consent.as_ref().expect("a fresh install always asks");
    assert_eq!(
        (
            consent.widget_id.as_str(),
            consent.replaces_version.is_some()
        ),
        (ID, false)
    );
    // 清單上的項目有自己的 ID，不會和已安裝的混在一起
    let entry = &list.widgets[0].entry;
    assert_eq!(entry.manifest.widget.id, format!("store:{ID}"));
    assert_eq!(entry.manifest.widget.sizes, [WidgetSize::Small2x2]);

    desk.command(CommunityCommand::Install(ID.to_string()), NOW);
    assert_eq!(desk.due_in(NOW), Some(PROGRESS_EVERY));
    until(&mut desk, &none, |view| {
        only(view).state == CommunityState::Processing
    });
    let ready = desk.take_ready().unwrap();
    assert_eq!(ready.id, ID);
    assert!(desk.take_ready().is_none());
    assert!(desk.finish_install(Err("壞了".to_string())));
    let failed = until(&mut desk, &none, |view| {
        only(view).state.trouble().is_some()
    });
    assert_eq!(only(&failed).state.trouble(), Some(("壞了", true)));
    assert!(!desk.finish_install(Ok(())), "nothing else is running");
}

#[test]
fn an_update_asks_only_when_it_wants_more() {
    let bench = Bench::new("desk-update");
    bench.publish_package(5, &manifest(""), &[]);
    let mut desk = desk(&bench);
    desk.command(CommunityCommand::Connect, NOW);
    let older = |extra: &str| manifest(extra).replace("\"1.2.0\"", "\"1.1.0\"");
    let none = PackageRegistry::default();
    until(&mut desk, &none, |view| !view.widgets.is_empty());

    let same = only(&desk.view(&installed(&bench, &older("")), NOW));
    let update = CommunityState::Update {
        from: "1.1.0".to_string(),
        to: "1.2.0".to_string(),
    };
    assert_eq!((&same.state, same.consent.is_none()), (&update, true));
    // 權限變少也不必再問
    let less = only(&desk.view(&installed(&bench, &older("clipboard_write = true")), NOW));
    assert_eq!((&less.state, less.consent.is_none()), (&update, true));
    let current = only(&desk.view(&installed(&bench, &manifest("")), NOW));
    assert_eq!(current.state, CommunityState::Installed);
}

/// 開始安裝之後 `DeskKit` 就結束了，沒有等到結果。
fn closed_while_installing(bench: &Bench) {
    let mut desk = desk(bench);
    let none = PackageRegistry::default();
    desk.command(CommunityCommand::Connect, NOW);
    until(&mut desk, &none, |view| !view.widgets.is_empty());
    desk.command(CommunityCommand::Install(ID.to_string()), NOW);
    until(&mut desk, &none, |view| {
        only(view).state == CommunityState::Processing
    });
    assert!(desk.take_ready().is_some());
}

/// 重新啟動：`now` 時裝著 `registry`；回傳是否認得它是從社群安裝的。
fn known_after_restart(bench: &Bench, registry: &PackageRegistry, now: u64) -> bool {
    let mut desk = desk(bench);
    let _ = desk.sync_blocked(registry, &hash_of);
    desk.tick(now);
    let known = desk.view(registry, now).installed.contains(ID);
    // 每天的檢查（才會知道版本被停用）跟著這個紀錄走
    assert_eq!(desk.host.auto_check_wanted(), known);
    known
}

#[test]
fn an_install_that_finished_after_the_app_closed_is_still_a_store_widget() {
    let bench = Bench::new("desk-closed");
    let text = manifest("");
    bench.publish_package(5, &text, &[]);
    closed_while_installing(&bench);
    let none = PackageRegistry::default();
    // 太快重新啟動：安裝還沒結束，先留著；同一次執行期間看到它裝好就補記
    assert!(!known_after_restart(&bench, &none, NOW + 60));
    {
        let mut desk = desk(&bench);
        let _ = desk.sync_blocked(&none, &hash_of);
        desk.tick(NOW + 60);
        let done = installed(&bench, &text);
        let _ = desk.sync_blocked(&done, &hash_of);
        assert!(desk.view(&done, NOW + 60).installed.contains(ID));
    }
    // 之後就是一般的紀錄，不受時間影響
    let done = installed(&bench, &text);
    assert!(known_after_restart(&bench, &done, NOW + 1_000_000));
}

#[test]
fn an_unfinished_install_claims_nothing_that_is_different_or_came_later() {
    let text = manifest("");
    // 裝著的內容不同（清單或程式），不是那一份
    let bench = Bench::new("desk-closed-other");
    bench.publish_package(5, &text, &[]);
    closed_while_installing(&bench);
    let other = installed(&bench, &text.replace("\"1.2.0\"", "\"1.1.0\""));
    assert!(!known_after_restart(&bench, &other, NOW + 60));
    let same = installed(&bench, &text);
    let wasm = bench
        .data
        .join("user-packages")
        .join(ID)
        .join("widget.wasm");
    fs::write(wasm, "changed").unwrap();
    assert!(!known_after_restart(&bench, &same, NOW + 60));

    // 一直沒有裝好的：過了時限的那次啟動丟掉，之後自己裝的同一份不算
    let bench = Bench::new("desk-closed-old");
    bench.publish_package(5, &text, &[]);
    closed_while_installing(&bench);
    let none = PackageRegistry::default();
    assert!(!known_after_restart(&bench, &none, NOW + 2 * 60 * 60));
    assert!(!known_after_restart(
        &bench,
        &installed(&bench, &text),
        NOW + 2 * 60 * 60
    ));

    // 看到失敗的不留紀錄
    let bench = Bench::new("desk-closed-failed");
    bench.publish_package(5, &text, &[]);
    {
        let mut desk = desk(&bench);
        desk.command(CommunityCommand::Connect, NOW);
        until(&mut desk, &none, |view| !view.widgets.is_empty());
        desk.command(CommunityCommand::Install(ID.to_string()), NOW);
        until(&mut desk, &none, |view| {
            only(view).state == CommunityState::Processing
        });
        assert!(desk.take_ready().is_some());
        assert!(desk.finish_install(Err("壞了".to_string())));
    }
    assert!(!known_after_restart(
        &bench,
        &installed(&bench, &text),
        NOW + 60
    ));
}

#[test]
fn a_disabled_version_is_not_loaded_and_can_only_be_removed() {
    let _blocking = blocking();
    let bench = Bench::new("desk-disabled");
    bench.publish_package(5, &manifest(""), &[&sha256_hex(WASM)]);
    let registry = installed(&bench, &manifest(""));
    {
        let mut desk = desk(&bench);
        assert!(!desk.sync_blocked(&registry, &hash_of), "nothing seen yet");
        desk.command(CommunityCommand::Connect, NOW);
        until(&mut desk, &registry, |view| view.card.is_none());
        assert!(desk.sync_blocked(&registry, &hash_of));
        assert!(!desk.sync_blocked(&registry, &hash_of), "once per change");
        let row = only(&desk.view(&registry, NOW));
        assert_eq!(row.state.tag(), Some("已停用"));
        assert_eq!(
            row.state.trouble(),
            Some(("倉庫已停用這個版本：不安全。", false))
        );
    }
    assert!(loading_blocked(ID));
    // 重新啟動後不必連線就知道
    let asked = bench.asked();
    let mut desk = desk(&bench);
    assert!(desk.sync_blocked(&registry, &hash_of));
    assert_eq!(bench.asked(), asked);
    // 解除安裝之後就沒有這一筆
    assert!(desk.sync_blocked(&PackageRegistry::default(), &hash_of));
    assert!(blocked_reason(ID).is_none());
}

#[test]
fn only_community_pictures_are_answered_here() {
    let bench = Bench::new("desk-pictures");
    let mut desk = desk(&bench);
    let mut official = request("com.deskkit.time");
    assert!(!desk.render(&mut official) && official.result.is_none());
    // 沒有同意連線：沒有圖片，也不連線
    let mut asked = request(&format!("store:{ID}"));
    assert!(desk.render(&mut asked));
    assert!(matches!(asked.result, Some(Err(_))));
    assert_eq!(bench.asked(), 0);
}

#[test]
fn pictures_get_the_same_margin_as_local_ones() {
    let (width, height) = WidgetSize::Small2x2.dip_dimensions();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (w, h) = ((width * 1.5) as u32, (height * 1.5) as u32);
    let image = PreviewImage {
        width: w,
        height: h,
        bgra: vec![255; (w * h * 4) as usize],
    };
    let framed = framed(&image, WidgetSize::Small2x2, 16.0);
    assert_eq!((framed.width_px, framed.height_px), (w + 48, h + 48));
    assert_eq!(
        framed.bgra_pixels.len(),
        (framed.width_px * framed.height_px * 4) as usize
    );
    let at = |x: u32, y: u32| framed.bgra_pixels[((y * framed.width_px + x) * 4) as usize];
    assert_eq!((at(23, 24), at(24, 23), at(24, 24)), (0, 0, 255));
    assert_eq!((at(23 + w, 23 + h), at(24 + w, 23 + h)), (255, 0));
    assert!((framed.outset_dip - 16.0).abs() < 0.01);
}

#[test]
fn sizes_and_limits_read_like_sentences() {
    assert_eq!(size_text(1), "1 KB");
    assert_eq!(size_text(1_572_864), "1.5 MB");
    let none = deskkit_common::ManifestPermissionsSection::default();
    let text = limits_text(&[], &none);
    assert!(text.starts_with("不需要任何權限"));
    assert!(text.contains("不能連網、不能讀取你的檔案、不能開啟網站、不能開啟其他程式。"));
    assert_eq!(revoked_text("  "), "倉庫已停用這個版本（沒有說明原因）。");
}

#[test]
fn every_state_has_a_picture() {
    let views = preview::views();
    let count = |name: &str| {
        let found = views.iter().find(|(n, _)| *n == name);
        found.map_or(0, |(_, view)| view.widgets.len())
    };
    assert_eq!(
        (count("list"), count("states"), count("disabled")),
        (5, 5, 6)
    );
    assert!(preview::consent(false).is_some() && preview::consent(true).is_some());
}
