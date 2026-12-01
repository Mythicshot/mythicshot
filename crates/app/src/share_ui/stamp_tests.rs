//! Stamping a shared image (Plan 7d): the uploaded copy carries the stamp, the clean picture is
//! kept as the original, and without stamping every request is as it was.

use super::*;
use crate::originals::{Kind as OriginalKind, Originals, Stamping};
use crate::publish::tests::{Req, Stub, TOKEN, reply, stub};

const MED: &str = "med_0123456789abcdef01234567";

/// The real site's media routes as far as a share goes, with `stamped` as platform 0.1.102 has
/// it: stored true only on a trial (`trial`), said back only when sent.
fn site(trial: bool) -> Stub {
    stub(move |req: &Req, _| {
        let l = req.line.as_str();
        if l == "POST /api/v1/media" {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let mut answer = serde_json::json!({ "id": MED, "parts": 1, "part_bytes": 2_000_000 });
            if let Some(said) = body.get("stamped").and_then(serde_json::Value::as_bool) {
                answer["stamped"] = serde_json::json!(said && trial);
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

/// A screenshot-like picture: a light ground with a dark bar.
fn shot(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |_, y| if y < h / 10 { image::Rgba([40, 30, 60, 255]) } else { image::Rgba([247, 245, 251, 255]) })
}

fn folder() -> (tempfile::TempDir, Originals) {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let o = Originals::at(tmp.path().join("originals"));
    (tmp, o)
}

fn stamping() -> Stamping {
    Stamping { workspace_id: Some("ws_trial".into()) }
}

fn create_body(s: &Stub) -> serde_json::Value {
    serde_json::from_slice(&s.requests()[0].body).unwrap()
}

fn part_body(s: &Stub) -> Vec<u8> {
    s.requests().into_iter().find(|r| r.line.contains("/parts/0")).unwrap().body
}

#[test]
fn a_trial_uploads_the_stamped_picture_and_keeps_the_clean_one() {
    let s = site(true);
    let (_t, o) = folder();
    let img = shot(1280, 720);
    let clean = share::png_bytes(&img).unwrap();
    let shared = share_image(&s.base, TOKEN, &img, clean.clone(), share::png_bytes, "Raid frames".into(), &Access::Public, Some(&stamping()), Some(&o), &|_, _| true).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(true), Some(true)));
    assert_eq!(create_body(&s)["stamped"], serde_json::json!(true));
    // The file sent is the picture with the stamp, encoded the way Save encodes.
    let sent = part_body(&s);
    assert_ne!(sent, clean);
    assert_eq!(sent, share::png_bytes(&mythicshot_editor::stamp::stamped(&img).unwrap()).unwrap());
    assert_eq!(create_body(&s)["bytes"], serde_json::json!(sent.len()), "the size declared is the stamped file's");
    // The preview carries it too.
    let preview = s.requests().into_iter().find(|r| r.line.ends_with("/preview")).unwrap().body;
    assert_eq!(Some(preview), share::preview_of(&mythicshot_editor::stamp::stamped(&img).unwrap()));
    // The clean picture is the original, listed with what it belongs to.
    let entries = o.entries();
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!((e.kind, e.item_id.as_str(), e.workspace_id.as_deref(), e.stored_stamped), (OriginalKind::Image, MED, Some("ws_trial"), true));
    assert_eq!(e.server, s.base);
    assert_eq!(e.link.as_deref(), Some("https://img.example.com/i/abcdefghijklmnopqrst"));
    assert_eq!((e.width, e.height, e.content_type.as_deref()), (Some(1280), Some(720), Some("image/png")));
    assert_eq!(std::fs::read(o.dir().join(&e.files[0])).unwrap(), clean, "byte for byte what Save writes");
    // Nothing of the token in the list.
    let list = std::fs::read_to_string(o.dir().join(crate::originals::LIST_FILE)).unwrap();
    assert!(!list.contains(TOKEN));
    // The picture itself, as the editor holds it, was never touched.
    assert_eq!(img, shot(1280, 720));
}

#[test]
fn without_stamping_every_request_is_as_before() {
    let img = shot(1280, 720);
    let clean = share::png_bytes(&img).unwrap();
    let (_t, o) = folder();
    let before = site(true);
    let item = Item { media: MediaType::Png, data: clean.clone(), width: 1280, height: 720, duration_ms: None, title: "Raid frames".into(), preview: share::preview_of(&img) };
    share::share(&before.base, TOKEN, &item, &Access::Public, |_, _| true).unwrap();
    let now = site(true);
    let shared = share_image(&now.base, TOKEN, &img, clean, share::png_bytes, "Raid frames".into(), &Access::Public, None, Some(&o), &|_, _| true).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (None, None));
    assert_eq!(before.lines(), now.lines(), "request for request");
    for (a, b) in before.requests().iter().zip(now.requests().iter()) {
        assert_eq!((a.body.as_slice(), a.content_type.as_deref()), (b.body.as_slice(), b.content_type.as_deref()), "{}", a.line);
    }
    assert!(o.entries().is_empty() && !o.dir().exists(), "nothing is kept");
}

#[test]
fn a_picture_too_small_for_the_stamp_goes_up_clean_and_unmarked() {
    let s = site(true);
    let (_t, o) = folder();
    let img = shot(40, 30);
    let clean = share::png_bytes(&img).unwrap();
    let shared = share_image(&s.base, TOKEN, &img, clean.clone(), share::png_bytes, String::new(), &Access::Public, Some(&stamping()), Some(&o), &|_, _| true).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (None, None));
    assert!(create_body(&s).get("stamped").is_none(), "the page stamps it instead");
    assert_eq!(part_body(&s), clean);
    assert!(o.entries().is_empty());
}

#[test]
fn a_paid_workspace_keeps_what_the_site_stored() {
    let s = site(false);
    let (_t, o) = folder();
    let img = shot(800, 600);
    let shared = share_image(&s.base, TOKEN, &img, share::png_bytes(&img).unwrap(), share::png_bytes, String::new(), &Access::Public, Some(&stamping()), Some(&o), &|_, _| true).unwrap();
    assert_eq!(shared.stamped, Some(false));
    assert!(!o.entries()[0].stored_stamped);
}

#[test]
fn a_clean_copy_that_cannot_be_kept_never_fails_the_upload_and_is_said_once() {
    let s = site(true);
    let img = shot(800, 600);
    let shared = share_image(&s.base, TOKEN, &img, share::png_bytes(&img).unwrap(), share::png_bytes, String::new(), &Access::Public, Some(&stamping()), None, &|_, _| true).unwrap();
    assert_eq!((shared.stamped, shared.kept_clean), (Some(true), Some(false)));
    // The window says it under the link.
    let mut d = image_form();
    let (job, tx) = held_job(Kind::Image, Ok(shared));
    d.start(job);
    tx.send(()).unwrap();
    settle(&mut d, &mut |_| true);
    assert!(d.view().lines.contains(&Line::Note(crate::publish_ui::CLEAN_NOT_KEPT.into())));
    // A kept one says nothing.
    let mut d = image_form();
    let (job, tx) = held_job(Kind::Image, Ok(Shared { id: MED.into(), link: Some("https://img.example.com/i/a".into()), access: None, stamped: Some(true), kept_clean: Some(true) }));
    d.start(job);
    tx.send(()).unwrap();
    settle(&mut d, &mut |_| true);
    assert!(!d.view().texts().iter().any(|t| t == crate::publish_ui::CLEAN_NOT_KEPT));
}

#[test]
fn a_failed_share_keeps_no_original() {
    let s = stub(|req: &Req, _| if req.line == "POST /api/v1/media" { reply(201, &format!(r#"{{"id":"{MED}","parts":1,"part_bytes":2000000}}"#)) } else if req.line.ends_with("/commit") { reply(500, "") } else { reply(204, "") });
    let (_t, o) = folder();
    let img = shot(800, 600);
    let r = share_image(&s.base, TOKEN, &img, share::png_bytes(&img).unwrap(), share::png_bytes, String::new(), &Access::Public, Some(&stamping()), Some(&o), &|_, _| true);
    assert!(r.is_err());
    assert!(o.entries().is_empty());
    assert!(std::fs::read_dir(o.dir()).map(|r| r.count()).unwrap_or(0) == 0, "the clean file written before the upload is gone");
}

#[test]
fn the_window_says_a_trial_stamps_only_when_the_site_says_so_and_hands_it_to_the_job() {
    let d = image_form();
    assert!(!d.view().texts().iter().any(|t| t == crate::publish_ui::TRIAL_STAMP));
    d.set_stamping(Some(stamping()));
    assert!(d.view().lines.contains(&Line::Muted(crate::publish_ui::TRIAL_STAMP.into())));
    assert_eq!(crate::publish_ui::TRIAL_STAMP, "On a trial, what you upload carries the Mythicshot stamp. Your copy on this computer stays clean.");
    // Publish hands the answer to the job.
    let got = Arc::new(Mutex::new(None));
    let seen = got.clone();
    let starter: Starter = Box::new(move |_, _, _, stamp| {
        *seen.lock().unwrap() = Some(stamp);
        ShareJob::spawn(Kind::Image, |_| Err(ShareError::Cancelled))
    });
    let mut d = ShareDialog::new(Kind::Image, SERVER.into(), "x", String::new(), false, None, Some(starter));
    d.set_stamping(Some(stamping()));
    d.begin();
    assert_eq!(*got.lock().unwrap(), Some(Some(stamping())));
    // Not said: no stamp.
    let got = Arc::new(Mutex::new(None));
    let seen = got.clone();
    let starter: Starter = Box::new(move |_, _, _, stamp| {
        *seen.lock().unwrap() = Some(stamp);
        ShareJob::spawn(Kind::Image, |_| Err(ShareError::Cancelled))
    });
    let mut d = ShareDialog::new(Kind::Image, SERVER.into(), "x", String::new(), false, None, Some(starter));
    d.begin();
    assert_eq!(*got.lock().unwrap(), Some(None));
}

#[test]
fn what_is_saved_copied_or_exported_on_the_computer_never_carries_the_stamp() {
    // Save, Copy and Export write the editor's picture through the same encoder as before; the
    // stamp is drawn only on a copy inside the upload's job, so those bytes are what they were.
    let img = shot(1280, 720);
    let before = share::png_bytes(&img).unwrap();
    let s = site(true);
    let (_t, o) = folder();
    share_image(&s.base, TOKEN, &img, before.clone(), share::png_bytes, String::new(), &Access::Public, Some(&stamping()), Some(&o), &|_, _| true).unwrap();
    assert_eq!(share::png_bytes(&img).unwrap(), before);
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    img.save(tmp.path().join("saved.png")).unwrap();
    assert_eq!(image::open(tmp.path().join("saved.png")).unwrap().to_rgba8(), shot(1280, 720));
}
