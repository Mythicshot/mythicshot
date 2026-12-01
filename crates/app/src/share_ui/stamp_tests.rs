//! Stamping a shared image (Plan 7d): the job asks the site once more right before the create;
//! the uploaded copy carries the stamp only on its yes, the clean picture is kept as the original,
//! and without stamping every request is as it was.

use super::*;
use crate::originals::{Kind as OriginalKind, Originals, Stamping};
use crate::publish::tests::{Req, Stub, TOKEN, reply, stub};

const MED: &str = "med_0123456789abcdef01234567";
const ME: &str = "GET /api/v1/me";

/// The real site's routes as far as a share goes: `GET /api/v1/me` answers `stamp_uploads` as
/// `trial_now` says, and the create stores `stamped` as platform 0.1.102 does: true only while
/// the workspace is on its trial (`stores`), said back only when sent.
fn site_as(trial_now: bool, stores: bool) -> Stub {
    stub(move |req: &Req, _| {
        let l = req.line.as_str();
        if l == ME {
            reply(200, &serde_json::json!({ "workspace": "Cowfee Raid Tools", "workspace_id": "ws_trial", "stamp_uploads": trial_now }).to_string())
        } else if l == "POST /api/v1/media" {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let mut answer = serde_json::json!({ "id": MED, "parts": 1, "part_bytes": 2_000_000 });
            if let Some(said) = body.get("stamped").and_then(serde_json::Value::as_bool) {
                answer["stamped"] = serde_json::json!(said && stores);
            }
            reply(201, &answer.to_string())
        } else if l.ends_with("/commit") {
            reply(200, &serde_json::json!({ "id": MED, "link_id": "abcdefghijklmnopqrst", "kind": "image", "path": "/i/abcdefghijklmnopqrst", "link": "https://img.example.com/i/abcdefghijklmnopqrst" }).to_string())
        } else if l == "GET /api/v1/uploads/direct" {
            reply(404, r#"{"error":"not_found"}"#)
        } else {
            reply(204, "")
        }
    })
}

fn site(trial: bool) -> Stub {
    site_as(trial, trial)
}

/// A screenshot-like picture: a light ground with a dark bar.
fn shot(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |_, y| if y < h / 10 { image::Rgba([40, 30, 60, 255]) } else { image::Rgba([247, 245, 251, 255]) })
}

fn folder() -> (tempfile::TempDir, Originals) {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let o = Originals::at(tmp.path().join("originals"));
    (tmp, o)
}

fn window() -> Stamping {
    Stamping { workspace_id: Some("ws_trial".into()) }
}

fn create_body(s: &Stub) -> serde_json::Value {
    serde_json::from_slice(&s.requests().into_iter().find(|r| r.line == "POST /api/v1/media").unwrap().body).unwrap()
}

fn part_body(s: &Stub) -> Vec<u8> {
    s.requests().into_iter().find(|r| r.line.contains("/parts/0")).unwrap().body
}

/// Shares `img` as the window's job does, with `window` the window's own answer.
fn share(s: &Stub, img: &image::RgbaImage, window: Option<&Stamping>, o: Option<&Originals>) -> Result<Shared, ShareError> {
    let png = share::png_bytes(img).unwrap();
    share_image(&s.base, TOKEN, img, png, None, share::png_bytes, "Raid frames".into(), &Access::Public, window, o, &|_, _| true)
}

/// What "Save" writes for `img`, as the editor's Save writes it.
fn saved_bytes(img: &image::RgbaImage) -> Vec<u8> {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let path = tmp.path().join("saved.png");
    mythicshot_destinations::save(img, &path, mythicshot_destinations::ImageFormat::Png, 90).unwrap();
    std::fs::read(path).unwrap()
}

#[test]
fn a_trial_uploads_the_stamped_picture_and_keeps_the_clean_one() {
    let s = site(true);
    let (_t, o) = folder();
    let img = shot(1280, 720);
    let shared = share(&s, &img, Some(&window()), Some(&o)).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(true), Some(true)));
    // Asked once more with the job's own token, right before the create.
    let lines = s.lines();
    assert_eq!(lines[0], ME);
    assert_eq!(lines[1], "POST /api/v1/media");
    assert_eq!(s.requests()[0].auth.as_deref(), Some(&format!("Bearer {TOKEN}") as &str));
    assert_eq!(create_body(&s)["stamped"], serde_json::json!(true));
    // The file sent is the picture with the stamp, encoded the way the clean one is.
    let sent = part_body(&s);
    let marked = mythicshot_editor::stamp::stamped(&img).unwrap();
    assert_eq!(sent, share::png_bytes(&marked).unwrap());
    assert_eq!(create_body(&s)["bytes"], serde_json::json!(sent.len()), "the size declared is the stamped file's");
    let preview = s.requests().into_iter().find(|r| r.line.ends_with("/preview")).unwrap().body;
    assert_eq!(Some(preview), share::preview_of(&marked));
    // The clean picture is the original, byte for byte what Save writes, listed with its upload.
    let e = &o.entries()[0];
    assert_eq!((e.kind, e.item_id.as_str(), e.workspace_id.as_deref(), e.stored_stamped), (OriginalKind::Image, MED, Some("ws_trial"), true));
    assert_eq!(e.server, s.base);
    assert_eq!(e.link.as_deref(), Some("https://img.example.com/i/abcdefghijklmnopqrst"));
    assert_eq!(std::fs::read(o.dir().join(&e.files[0])).unwrap(), saved_bytes(&img));
    assert!(!std::fs::read_to_string(o.dir().join(crate::originals::LIST_FILE)).unwrap().contains(TOKEN));
}

#[test]
fn a_workspace_that_upgraded_since_the_window_opened_is_not_stamped() {
    let s = site_as(false, false);
    let (_t, o) = folder();
    let img = shot(1280, 720);
    let shared = share(&s, &img, Some(&window()), Some(&o)).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (None, None));
    assert!(create_body(&s).get("stamped").is_none());
    assert_eq!(part_body(&s), share::png_bytes(&img).unwrap(), "the clean picture goes");
    assert!(o.entries().is_empty());
}

#[test]
fn an_account_answer_that_fails_in_the_job_means_no_stamp() {
    // A site whose account answer fails and whose media routes work.
    let failing = stub(|req: &Req, _| {
        let l = req.line.as_str();
        if l == ME {
            reply(500, r#"{"error":"internal"}"#)
        } else if l == "POST /api/v1/media" {
            reply(201, &format!(r#"{{"id":"{MED}","parts":1,"part_bytes":2000000}}"#))
        } else if l.ends_with("/commit") {
            reply(200, &format!(r#"{{"id":"{MED}","path":"/i/abcdefghijklmnopqrst"}}"#))
        } else if l == "GET /api/v1/uploads/direct" {
            reply(404, "")
        } else {
            reply(204, "")
        }
    });
    let (_t, o) = folder();
    let img = shot(800, 600);
    let shared = share(&failing, &img, Some(&window()), Some(&o)).unwrap();
    assert_eq!(shared.stamped, None);
    assert!(create_body(&failing).get("stamped").is_none(), "the page stamps it instead");
    assert_eq!(part_body(&failing), share::png_bytes(&img).unwrap());
}

#[test]
fn the_upgrade_race_is_said_once_and_the_clean_copy_is_still_kept() {
    // The site said yes right before the create, then stored no mark: the workspace subscribed in between.
    let s = site_as(true, false);
    let (_t, o) = folder();
    let shared = share(&s, &shot(800, 600), Some(&window()), Some(&o)).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(false), Some(true)));
    assert!(!o.entries()[0].stored_stamped);
    let mut d = image_form();
    let (job, tx) = held_job(Kind::Image, Ok(shared));
    d.start(job);
    tx.send(()).unwrap();
    settle(&mut d, &mut |_| true);
    let lines = d.view().lines;
    assert_eq!(lines.iter().filter(|l| **l == Line::Note(crate::publish_ui::STAMPED_UNMARKED.into())).count(), 1);
    assert!(!lines.contains(&Line::Note(crate::publish_ui::CLEAN_NOT_KEPT.into())));
}

#[test]
fn the_upgrade_race_with_no_clean_copy_kept_says_only_that() {
    let s = site_as(true, false);
    let shared = share(&s, &shot(800, 600), Some(&window()), None).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(false), Some(false)));
    let mut d = image_form();
    let (job, tx) = held_job(Kind::Image, Ok(shared));
    d.start(job);
    tx.send(()).unwrap();
    settle(&mut d, &mut |_| true);
    let lines = d.view().lines;
    assert!(lines.contains(&Line::Note(crate::publish_ui::CLEAN_NOT_KEPT.into())));
    assert!(!lines.contains(&Line::Note(crate::publish_ui::STAMPED_UNMARKED.into())), "it says a clean copy was kept only when it was");
}

#[test]
fn without_the_windows_yes_every_request_is_as_before() {
    let img = shot(1280, 720);
    let (_t, o) = folder();
    let before = site(true);
    let item = Item { media: MediaType::Png, data: share::png_bytes(&img).unwrap(), width: 1280, height: 720, duration_ms: None, title: "Raid frames".into(), preview: share::preview_of(&img) };
    share::share(&before.base, TOKEN, &item, &Access::Public, |_, _| true).unwrap();
    let now = site(true);
    let shared = share(&now, &img, None, Some(&o)).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (None, None));
    assert_eq!(before.lines(), now.lines(), "request for request: no account question either");
    for (a, b) in before.requests().iter().zip(now.requests().iter()) {
        assert_eq!((a.body.as_slice(), a.content_type.as_deref()), (b.body.as_slice(), b.content_type.as_deref()), "{}", a.line);
    }
    assert!(!o.dir().exists(), "nothing is kept");
}

#[test]
fn a_picture_too_small_for_the_stamp_goes_up_clean_unmarked_and_asks_nothing() {
    let s = site(true);
    let (_t, o) = folder();
    let img = shot(40, 30);
    let shared = share(&s, &img, Some(&window()), Some(&o)).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (None, None));
    assert!(!s.lines().iter().any(|l| l == ME));
    assert!(create_body(&s).get("stamped").is_none());
    assert_eq!(part_body(&s), share::png_bytes(&img).unwrap());
}

#[test]
fn a_clean_copy_that_cannot_be_kept_never_fails_the_upload_and_is_said_once() {
    let s = site(true);
    let shared = share(&s, &shot(800, 600), Some(&window()), None).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(true), Some(false)));
    let mut d = image_form();
    let (job, tx) = held_job(Kind::Image, Ok(shared));
    d.start(job);
    tx.send(()).unwrap();
    settle(&mut d, &mut |_| true);
    let lines = d.view().lines;
    assert_eq!(lines.iter().filter(|l| **l == Line::Note(crate::publish_ui::CLEAN_NOT_KEPT.into())).count(), 1);
}

#[test]
fn a_failed_share_keeps_no_original() {
    let s = stub(|req: &Req, _| {
        let l = req.line.as_str();
        if l == ME {
            reply(200, r#"{"workspace":"W","stamp_uploads":true}"#)
        } else if l == "POST /api/v1/media" {
            reply(201, &format!(r#"{{"id":"{MED}","parts":1,"part_bytes":2000000}}"#))
        } else if l.ends_with("/commit") {
            reply(500, "")
        } else {
            reply(204, "")
        }
    });
    let (_t, o) = folder();
    assert!(share(&s, &shot(800, 600), Some(&window()), Some(&o)).is_err());
    assert!(o.entries().is_empty());
    assert_eq!(std::fs::read_dir(o.dir()).map(|r| r.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with("originals.")).count()).unwrap_or(0), 0, "the clean file written before the upload is gone");
}

#[test]
fn the_window_shows_the_notice_only_when_the_site_says_so_and_hands_the_answer_to_the_job() {
    let d = image_form();
    assert!(!d.view().texts().iter().any(|t| t == crate::publish_ui::TRIAL_STAMP));
    d.set_stamping(Some(window()));
    assert!(d.view().lines.contains(&Line::Muted(crate::publish_ui::TRIAL_STAMP.into())));
    assert_eq!(crate::publish_ui::TRIAL_STAMP, "On a trial, what you upload carries the Mythicshot stamp. Your copy on this computer stays clean.");
    let got = Arc::new(Mutex::new(None));
    let seen = got.clone();
    let starter: Starter = Box::new(move |_, _, _, stamp| {
        *seen.lock().unwrap() = Some(stamp);
        ShareJob::spawn(Kind::Image, |_| Err(ShareError::Cancelled))
    });
    let mut d = ShareDialog::new(Kind::Image, SERVER.into(), "x", String::new(), false, None, Some(starter));
    d.set_stamping(Some(window()));
    d.begin();
    assert_eq!(*got.lock().unwrap(), Some(Some(window())));
}

#[test]
fn the_window_points_to_the_replace_once_the_site_says_its_uploads_are_no_longer_stamped() {
    let mut d = image_form();
    assert!(!d.view().lines.contains(&Line::Muted(crate::originals::replace::NUDGE.into())));
    d.set_nudge(true);
    assert!(d.view().lines.contains(&Line::Muted(crate::originals::replace::NUDGE.into())));
    assert!(!d.view().lines.contains(&Line::Muted(crate::publish_ui::TRIAL_STAMP.into())), "never both");
    d.follow_profile(&crate::profiles::Pin { profile: Some("another".into()), server: "https://other.example.com".into() });
    assert!(!d.view().lines.contains(&Line::Muted(crate::originals::replace::NUDGE.into())), "the other workspace has not answered");
}

#[test]
fn switching_the_profile_clears_the_notice() {
    let mut d = image_form();
    d.set_stamping(Some(window()));
    assert!(d.view().lines.contains(&Line::Muted(crate::publish_ui::TRIAL_STAMP.into())));
    d.follow_profile(&crate::profiles::Pin { profile: Some("another".into()), server: "https://other.example.com".into() });
    assert!(!d.view().lines.contains(&Line::Muted(crate::publish_ui::TRIAL_STAMP.into())), "the other workspace has not answered");
}

#[test]
fn while_a_trial_stamps_the_size_shown_and_held_to_the_limit_is_the_stamped_pictures() {
    let measure = |text: &'static str| -> Measure {
        let mut once = Some(Ok(text.to_string()));
        Box::new(move || once.take())
    };
    let mut d = image_form().measuring(measure("1920 × 1080 · PNG · 1.0 MB")).measuring_stamped(measure("1920 × 1080 · PNG · 1.1 MB"));
    d.poll(&mut |_| true);
    assert!(d.view().lines.contains(&Line::Muted("1920 × 1080 · PNG · 1.0 MB".into())), "no stamping: the clean size");
    d.set_stamping(Some(window()));
    assert!(d.view().lines.contains(&Line::Muted("1920 × 1080 · PNG · 1.1 MB".into())), "stamping: the stamped size");
    // A stamped picture over the limit is refused before anything is sent.
    let too_large = ShareError::TooLarge(share::TooLarge::Bytes { bytes: 11_000_000, max: 10_485_760, exact: true });
    let over: Measure = {
        let mut once = Some(Err(too_large.clone()));
        Box::new(move || once.take())
    };
    let mut d = image_form().measuring(measure("x")).measuring_stamped(over);
    d.set_stamping(Some(window()));
    d.poll(&mut |_| true);
    d.begin();
    assert_eq!(d.stage(), &Stage::Refused(too_large.refusal(Kind::Image).unwrap()));
    // Publish waits for the stamped size while stamping applies.
    let mut d = image_form().measuring(measure("x")).measuring_stamped(Box::new(|| None));
    d.set_stamping(Some(window()));
    d.poll(&mut |_| true);
    assert_eq!(d.view().disabled, Some(Button::Publish));
}

/// Save, the clipboard (the test build's stand-in records what it was given) and the document
/// itself are exactly as they were after a stamped upload of the same picture; the kept original
/// is what Save writes.
#[test]
fn save_copy_and_the_document_are_untouched_by_a_stamped_upload() {
    let settings = crate::settings::Settings::default();
    let mut ed = crate::editor_ui::Editor::new(shot(800, 600), "t".into(), std::collections::BTreeMap::new(), settings.dest_context("t"), crate::settings::EditorPrefs::default());
    ed.add_item(mythicshot_editor::Shape::Rect(mythicshot_editor::Bounds::new(mythicshot_editor::pt(10.0, 10.0), mythicshot_editor::pt(200.0, 120.0))));
    let flat_before = ed.doc.flatten();
    let (undo_before, items_before) = (ed.doc.can_undo(), ed.doc.items().len());
    let saved_before = saved_bytes(&ed.doc.flatten());
    let _ = mythicshot_destinations::stubs::take();
    mythicshot_destinations::send(mythicshot_destinations::DestId::Clipboard, &ed.doc.flatten(), &settings.dest_context("t")).unwrap();
    let copied_before = mythicshot_destinations::stubs::take();
    // The upload, as the window's job does it, on the document's flattened picture.
    let s = site(true);
    let (_t, o) = folder();
    let shared = share(&s, &ed.doc.flatten(), Some(&window()), Some(&o)).unwrap();
    assert_eq!(shared.stamped, Some(true));
    assert_ne!(part_body(&s), saved_before, "what went up carries the stamp");
    // Nothing on this computer changed.
    assert_eq!(ed.doc.flatten(), flat_before);
    assert_eq!((ed.doc.can_undo(), ed.doc.items().len()), (undo_before, items_before));
    assert_eq!(saved_bytes(&ed.doc.flatten()), saved_before);
    mythicshot_destinations::send(mythicshot_destinations::DestId::Clipboard, &ed.doc.flatten(), &settings.dest_context("t")).unwrap();
    assert_eq!(mythicshot_destinations::stubs::take(), copied_before);
    assert_eq!(std::fs::read(o.dir().join(&o.entries()[0].files[0])).unwrap(), saved_before, "the kept original is Save's file");
}
