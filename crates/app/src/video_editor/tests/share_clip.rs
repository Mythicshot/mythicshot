//! "Publish to" for a recording: the clip is prepared through the real export into a temporary
//! folder, then shared with the stand-in site. Tests that need ffmpeg skip, saying so, when it
//! is not on this computer.

use super::*;
use crate::share_ui::{Button, ShareAction, ShareDialog, ShareJob, Stage};
use serde_json::Value;
use std::time::Duration;

const MED: &str = "med_0123456789abcdef01234567";

/// The stand-in site for items, with every request noted. `create` answers the create.
fn media_site(create: impl Fn() -> Option<String> + Send + 'static) -> Stub {
    stub(move |req, _| {
        let l = req.line.as_str();
        if l == "POST /api/v1/media" {
            if let Some(body) = create() {
                return reply(413, &body);
            }
            let bytes = serde_json::from_slice::<Value>(&req.body).ok().and_then(|v| v["bytes"].as_u64()).unwrap_or(1);
            reply(201, &format!(r#"{{"id":"{MED}","parts":{},"part_bytes":2000000}}"#, bytes.div_ceil(2_000_000)))
        } else if l.ends_with("/commit") {
            reply(200, &format!(r#"{{"id":"{MED}","link_id":"abcdefghijklmnopqrst","kind":"clip","path":"/r/abcdefghijklmnopqrst","link":"/r/abcdefghijklmnopqrst"}}"#))
        } else {
            reply(204, "")
        }
    })
}

fn spec(root: &Path, media: share::MediaType) -> ClipSpec {
    let state = state(root);
    ClipSpec { rec: state.rec, items: state.items, events: state.events, edit: state.edit, media, quality: 80, fps: 10, stamp: None, originals: None }
}

/// Run the clip job as the window does, in a dialog that follows it, until it ends.
fn shared(clip: ClipSpec, temp: &Path, server: &str, cancel_at_once: bool) -> (ShareDialog, Option<ShareAction>) {
    let (temp, server2) = (temp.to_path_buf(), server.to_string());
    let job = ShareJob::spawn(share::Kind::Clip, move |r| share_clip_job(&clip, &temp, &server2, "Sending a note to the raid".into(), &crate::publish::access::Access::Public, || Ok(TOKEN.to_string()), r));
    let mut d = ShareDialog::new(share::Kind::Clip, server.to_string(), "x", String::new(), false, None, None);
    d.start(job);
    let mut never = |_: &str| false;
    if cancel_at_once {
        d.press(Button::Cancel, &mut never);
    }
    for _ in 0..3000 {
        if let Some(action) = d.poll(&mut never) {
            return (d, Some(action));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the clip job did not end");
}

fn empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().next().is_none()
}

fn created(s: &Stub) -> Value {
    serde_json::from_slice(&s.requests().into_iter().find(|r| r.line == "POST /api/v1/media").expect("a create").body).unwrap()
}

#[test]
fn a_clip_is_an_mp4_with_ffmpeg_and_a_gif_without_and_runs_from_its_first_frame_to_its_end() {
    assert_eq!(clip_media(true), share::MediaType::Mp4);
    assert_eq!(clip_media(false), share::MediaType::Gif);
    let frames = [mythicshot_recording::export::OutFrame { src: 1, t_ms: 500 }, mythicshot_recording::export::OutFrame { src: 2, t_ms: 1000 }];
    assert_eq!(clip_duration_ms(&frames, 2500), 2000);
    assert_eq!(clip_duration_ms(&[], 0), 1);
}

#[test]
fn a_gif_clip_is_prepared_with_the_export_menus_choices_shared_and_its_folder_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = media_site(|| None);
    let clip = spec(tmp.path(), share::MediaType::Gif);
    let (w, h) = video::output_size(&clip.rec, &clip.edit);
    let (frames, end) = video::plan(&clip.rec, &clip.edit);
    let duration = clip_duration_ms(&frames, end);
    let (d, action) = shared(clip, temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())));
    assert_eq!(d.stage(), &Stage::Online { link: Some(format!("{}/r/abcdefghijklmnopqrst", s.base)), copied: false });
    let body = created(&s);
    assert_eq!((body["kind"].as_str(), body["content_type"].as_str()), (Some("clip"), Some("image/gif")));
    assert_eq!((body["width"].as_u64(), body["height"].as_u64(), body["duration_ms"].as_u64()), (Some(u64::from(w)), Some(u64::from(h)), Some(duration)));
    assert_eq!(body["title"], "Sending a note to the raid");
    let reqs = s.requests();
    let part = reqs.iter().find(|r| r.line.ends_with("/parts/0")).unwrap();
    assert!(part.body.starts_with(b"GIF89a"), "the file is the exported GIF");
    assert_eq!(body["bytes"].as_u64(), Some(part.body.len() as u64));
    let gif = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&part.body)).unwrap();
    assert_eq!(image::ImageDecoder::dimensions(&gif), (w, h));
    // The preview is the first frame, small enough for the site.
    let preview = reqs.iter().find(|r| r.line.ends_with("/preview")).expect("a preview");
    assert!(preview.body.len() <= share::PREVIEW_MAX_BYTES);
    let pic = image::load_from_memory(&preview.body).unwrap();
    assert!(pic.width() <= 512 && pic.height() <= 512 && (pic.width(), pic.height()) == (w.min(512), h.min(512)));
    assert!(empty(temp.path()), "the temporary folder is gone");
}

#[test]
fn a_clip_the_site_has_no_room_for_leaves_no_temporary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = media_site(|| Some(r#"{"error":"storage_full","detail":"x","used_bytes":100,"allowance_bytes":100,"needed_bytes":5000}"#.into()));
    let (d, action) = shared(spec(tmp.path(), share::MediaType::Gif), temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip was not uploaded".into())));
    assert!(matches!(d.stage(), Stage::Refused(r) if r.note == Some(share::FULL_NOTE)));
    assert!(empty(temp.path()));
}

#[test]
fn a_clip_cancelled_while_it_is_prepared_sends_nothing_and_leaves_no_temporary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = media_site(|| None);
    let (_d, action) = shared(spec(tmp.path(), share::MediaType::Gif), temp.path(), &s.base, true);
    assert_eq!(action, Some(ShareAction::Closed(Some(crate::share_ui::CANCELLED.into()))));
    assert!(s.lines().is_empty(), "{:?}", s.lines());
    assert!(empty(temp.path()));
}

/// The handler types of the tracks of an MP4: "vide", "soun", and so on.
fn track_kinds(mp4: &[u8]) -> Vec<String> {
    mp4.windows(4).enumerate().filter(|(_, w)| *w == b"hdlr").filter_map(|(i, _)| mp4.get(i + 12..i + 16)).map(|k| String::from_utf8_lossy(k).into_owned()).collect()
}

#[test]
fn an_mp4_clip_is_sent_without_any_sound_track() {
    if mythicshot_recording::ffmpeg::find_now().is_none() {
        eprintln!("skipped: ffmpeg is not on this computer, so no MP4 can be made");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = media_site(|| None);
    let (_d, action) = shared(spec(tmp.path(), share::MediaType::Mp4), temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())));
    assert_eq!(created(&s)["content_type"], "video/mp4");
    let part = s.requests().into_iter().find(|r| r.line.ends_with("/parts/0")).unwrap();
    assert_eq!(&part.body[4..8], b"ftyp", "an MP4 file");
    let kinds = track_kinds(&part.body);
    assert!(kinds.iter().any(|k| k == "vide"), "{kinds:?}");
    assert!(!kinds.iter().any(|k| k == "soun"), "no audio track: {kinds:?}");
    assert!(empty(temp.path()));
}

/// The stand-in site for items as the real one answers on a trial: `GET /api/v1/me` says
/// `stamp_uploads` as `trial_now` does, and the create stores `stamped` and says it back.
fn trial_site_as(trial_now: bool) -> Stub {
    stub(move |req, _| {
        let l = req.line.as_str();
        if l == "GET /api/v1/me" {
            reply(200, &serde_json::json!({ "workspace": "W", "workspace_id": "ws_trial", "stamp_uploads": trial_now }).to_string())
        } else if l == "POST /api/v1/media" {
            let v = serde_json::from_slice::<Value>(&req.body).unwrap_or_default();
            let bytes = v["bytes"].as_u64().unwrap_or(1);
            let mut answer = serde_json::json!({ "id": MED, "parts": bytes.div_ceil(2_000_000), "part_bytes": 2_000_000 });
            if let Some(said) = v.get("stamped").and_then(Value::as_bool) {
                answer["stamped"] = serde_json::json!(said);
            }
            reply(201, &answer.to_string())
        } else if l.ends_with("/commit") {
            reply(200, &format!(r#"{{"id":"{MED}","link_id":"abcdefghijklmnopqrst","kind":"clip","path":"/r/abcdefghijklmnopqrst","link":"/r/abcdefghijklmnopqrst"}}"#))
        } else {
            reply(204, "")
        }
    })
}

fn trial_site() -> Stub {
    trial_site_as(true)
}

/// Every frame of a GIF file.
fn gif_frames(bytes: &[u8]) -> Vec<image::RgbaImage> {
    use image::AnimationDecoder;
    let gif = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).unwrap();
    gif.into_frames().map(|f| f.unwrap().into_buffer()).collect()
}

/// Every frame of an MP4 file, through the ffmpeg found on this computer.
fn mp4_frames(bytes: &[u8], w: u32, h: u32) -> Vec<image::RgbaImage> {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let path = tmp.path().join("clip.mp4");
    std::fs::write(&path, bytes).unwrap();
    let ffmpeg = mythicshot_recording::ffmpeg::find_now().unwrap();
    let out = std::process::Command::new(ffmpeg.exe()).args(["-loglevel", "error", "-i"]).arg(&path).args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    // The encoder pads to even sides.
    let (pw, ph) = (w.div_ceil(2) * 2, h.div_ceil(2) * 2);
    out.stdout.chunks_exact((pw * ph * 4) as usize).map(|f| image::imageops::crop_imm(&image::RgbaImage::from_raw(pw, ph, f.to_vec()).unwrap(), 0, 0, w, h).to_image()).collect()
}

/// The mean difference per channel between two pictures inside and outside a box.
fn differences(a: &image::RgbaImage, b: &image::RgbaImage, l: mythicshot_editor::stamp::StampLayout) -> (f64, f64) {
    let (mut inside, mut n_in, mut outside, mut n_out) = (0u64, 0u64, 0u64, 0u64);
    for (x, y, p) in a.enumerate_pixels() {
        let q = b.get_pixel(x, y);
        let d: u64 = (0..3).map(|c| (p.0[c] as i32 - q.0[c] as i32).unsigned_abs() as u64).sum();
        // A margin around the chip, where a lossy encoder spreads it.
        let near = x + 8 >= l.x && x < l.x + l.width + 8 && y + 8 >= l.y && y < l.y + l.height + 8;
        let inner = x >= l.x && x < l.x + l.width && y >= l.y && y < l.y + l.height;
        if inner {
            inside += d;
            n_in += 3;
        } else if !near {
            outside += d;
            n_out += 3;
        }
    }
    (inside as f64 / n_in.max(1) as f64, outside as f64 / n_out.max(1) as f64)
}

struct StampedRun {
    sent: Vec<u8>,
    kept: Vec<u8>,
    preview: Vec<u8>,
    /// The clean preview kept beside the clean clip, as its second file.
    kept_preview: Option<Vec<u8>>,
    w: u32,
    h: u32,
    body: Value,
    lines: Vec<String>,
}

fn stamped_clip(media: share::MediaType) -> StampedRun {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let originals = crate::originals::Originals::at(tmp.path().join("originals"));
    let s = trial_site();
    let mut clip = spec(tmp.path(), media);
    clip.stamp = Some(crate::originals::Stamping { workspace_id: Some("ws_trial".into()) });
    clip.originals = Some(originals.clone());
    let (w, h) = video::output_size(&clip.rec, &clip.edit);
    let (d, action) = shared(clip, temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())), "{:?}", d.stage());
    let reqs = s.requests();
    let sent = reqs.iter().find(|r| r.line.ends_with("/parts/0")).unwrap().body.clone();
    let preview = reqs.iter().find(|r| r.line.ends_with("/preview")).expect("a preview").body.clone();
    let entry = originals.entries().into_iter().next().expect("the clip's original is listed");
    assert_eq!((entry.kind, entry.item_id.as_str(), entry.stored_stamped, entry.width, entry.height), (crate::originals::Kind::Clip, MED, true, Some(w), Some(h)));
    assert_eq!(entry.content_type.as_deref(), Some(media.content_type()));
    let kept = std::fs::read(originals.dir().join(&entry.files[0])).unwrap();
    let kept_preview = entry.files.get(1).map(|f| std::fs::read(originals.dir().join(f)).unwrap());
    assert!(empty(temp.path()), "the temporary folder is gone");
    StampedRun { sent, kept, preview, kept_preview, w, h, body: created(&s), lines: s.lines() }
}

/// First, middle and last frames of the stamped and the clean clip: the stamp in its corner of
/// every one, and nothing else changed.
fn every_frame_carries_the_stamp(sent: &[image::RgbaImage], kept: &[image::RgbaImage], w: u32, h: u32, outside_max: f64) {
    assert_eq!(sent.len(), kept.len());
    assert!(sent.len() >= 3, "{} frames", sent.len());
    let l = mythicshot_editor::stamp::stamp_layout(w, h).unwrap();
    for i in [0, sent.len() / 2, sent.len() - 1] {
        let (inside, outside) = differences(&sent[i], &kept[i], l);
        assert!(inside > 20.0, "frame {i}: the stamp is in its corner ({inside:.1})");
        assert!(outside <= outside_max, "frame {i}: nothing else differs ({outside:.2})");
    }
}

#[test]
fn a_stamped_clip_keeps_its_clean_preview_beside_the_clean_clip_for_a_later_replace() {
    let r = stamped_clip(share::MediaType::Gif);
    let kept_preview = r.kept_preview.expect("the clean preview is kept as the entry's second file");
    let kept = image::load_from_memory(&kept_preview).unwrap().to_rgba8();
    let stamped = image::load_from_memory(&r.preview).unwrap().to_rgba8();
    // The clean first frame (the GIF's own is that frame in its palette), and the stamp only on the uploaded one.
    let clean_first = &gif_frames(&r.kept)[0];
    assert_eq!((kept.width(), kept.height()), (clean_first.width(), clean_first.height()));
    let l = mythicshot_editor::stamp::stamp_layout(r.w, r.h).unwrap();
    let (inside, outside) = differences(&kept, clean_first, l);
    assert!(inside < 12.0 && outside < 12.0, "the kept preview is the clean first frame ({inside:.1}, {outside:.1})");
    let (inside, outside) = differences(&stamped, &kept, l);
    assert!(inside > 20.0 && outside < 1.0, "the uploaded preview carries the stamp and the kept one does not ({inside:.1}, {outside:.1})");
}

#[test]
fn every_frame_of_a_stamped_gif_and_its_preview_carry_the_stamp_and_the_clean_gif_is_the_plain_export() {
    let r = stamped_clip(share::MediaType::Gif);
    assert_eq!(r.body["stamped"], serde_json::json!(true));
    assert_eq!(r.lines.first().map(String::as_str), Some("GET /api/v1/me"), "asked once more before the create");
    assert_eq!(r.body["bytes"].as_u64(), Some(r.sent.len() as u64), "the size declared is the stamped file's");
    every_frame_carries_the_stamp(&gif_frames(&r.sent), &gif_frames(&r.kept), r.w, r.h, 2.0);
    // The clean original is byte for byte what Export writes for the same clip.
    let tmp = tempfile::tempdir().unwrap();
    let clip = spec(tmp.path(), share::MediaType::Gif);
    let (frames, end_ms) = video::plan(&clip.rec, &clip.edit);
    let job = mythicshot_recording::export::Job { frames, end_ms, width: r.w, height: r.h, format: Format::Gif, quality: clip.quality, loop_forever: true, video_fps: clip.fps };
    let out = tmp.path().join("export.gif");
    let (rec, items, events, edit) = (&clip.rec, &clip.items, &clip.events, &clip.edit);
    mythicshot_recording::export::export(clip.rec.clone(), &job, &out, |src, img| video::decorate(rec, src, img, items, events, edit, true), |_| true).unwrap();
    assert_eq!(std::fs::read(&out).unwrap(), r.kept, "the kept clip is the plain export");
    // The preview is the stamped first frame.
    let first = image::load_from_memory(&r.preview).unwrap().to_rgba8();
    let clean_first = &gif_frames(&r.kept)[0];
    let clean_preview = image::load_from_memory(&share::preview_of(clean_first).unwrap()).unwrap().to_rgba8();
    assert_eq!(first.dimensions(), clean_preview.dimensions());
    assert_ne!(first, clean_preview, "the preview carries the stamp");
}

#[test]
fn every_frame_of_a_stamped_mp4_and_its_preview_carry_the_stamp() {
    if mythicshot_recording::ffmpeg::find_now().is_none() {
        eprintln!("skipped: ffmpeg is not on this computer, so no MP4 can be made");
        return;
    }
    let r = stamped_clip(share::MediaType::Mp4);
    assert_eq!(r.body["stamped"], serde_json::json!(true));
    // Lossy: a small allowance outside the chip.
    every_frame_carries_the_stamp(&mp4_frames(&r.sent, r.w, r.h), &mp4_frames(&r.kept, r.w, r.h), r.w, r.h, 3.0);
    assert!(!r.preview.is_empty());
}

#[test]
fn a_workspace_that_upgraded_before_the_create_gets_the_clean_clip_unmarked() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let originals = crate::originals::Originals::at(tmp.path().join("originals"));
    let s = trial_site_as(false);
    let mut clip = spec(tmp.path(), share::MediaType::Gif);
    clip.stamp = Some(crate::originals::Stamping { workspace_id: None });
    clip.originals = Some(originals.clone());
    // What Export writes for this clip, to compare with what went up.
    let (w, h) = video::output_size(&clip.rec, &clip.edit);
    let (frames, end_ms) = video::plan(&clip.rec, &clip.edit);
    let job = mythicshot_recording::export::Job { frames, end_ms, width: w, height: h, format: Format::Gif, quality: clip.quality, loop_forever: true, video_fps: clip.fps };
    let out = tmp.path().join("export.gif");
    let (rec, items, events, edit) = (clip.rec.clone(), clip.items.clone(), clip.events.clone(), clip.edit.clone());
    mythicshot_recording::export::export(rec.clone(), &job, &out, |src, img| video::decorate(&rec, src, img, &items, &events, &edit, true), |_| true).unwrap();
    let (_d, action) = shared(clip, temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())));
    assert!(created(&s).get("stamped").is_none());
    let sent = s.requests().into_iter().find(|r| r.line.ends_with("/parts/0")).unwrap().body;
    assert_eq!(sent, std::fs::read(&out).unwrap(), "the clean clip went");
    assert!(originals.entries().is_empty());
}

/// A site whose account answer fails, items as on a trial otherwise.
fn failing_me_site() -> Stub {
    let trial = trial_site();
    let base = trial.base.clone();
    drop(base);
    stub(move |req, seen| {
        if req.line == "GET /api/v1/me" {
            return reply(500, r#"{"error":"internal"}"#);
        }
        let _ = seen;
        let l = req.line.as_str();
        if l == "POST /api/v1/media" {
            let v = serde_json::from_slice::<Value>(&req.body).unwrap_or_default();
            let bytes = v["bytes"].as_u64().unwrap_or(1);
            reply(201, &serde_json::json!({ "id": MED, "parts": bytes.div_ceil(2_000_000), "part_bytes": 2_000_000 }).to_string())
        } else if l.ends_with("/commit") {
            reply(200, &format!(r#"{{"id":"{MED}","path":"/r/abcdefghijklmnopqrst"}}"#))
        } else {
            reply(204, "")
        }
    })
}

#[test]
fn an_account_answer_that_fails_sends_the_clean_clip_unmarked() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = failing_me_site();
    let mut clip = spec(tmp.path(), share::MediaType::Gif);
    clip.stamp = Some(crate::originals::Stamping { workspace_id: None });
    clip.originals = Some(crate::originals::Originals::at(tmp.path().join("originals")));
    let (_d, action) = shared(clip, temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())));
    assert!(created(&s).get("stamped").is_none());
    assert!(!tmp.path().join("originals").join(crate::originals::LIST_FILE).exists(), "nothing kept");
}

#[test]
fn a_preview_the_stamp_cannot_be_drawn_on_sends_nothing_and_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    crate::video_editor::BREAK_PREVIEW_UNDER.lock().unwrap().push(temp.path().to_path_buf());
    let s = trial_site();
    let mut clip = spec(tmp.path(), share::MediaType::Gif);
    clip.stamp = Some(crate::originals::Stamping { workspace_id: None });
    clip.originals = Some(crate::originals::Originals::at(tmp.path().join("originals")));
    let (_d, action) = shared(clip, temp.path(), &s.base, false);
    crate::video_editor::BREAK_PREVIEW_UNDER.lock().unwrap().retain(|p| p != temp.path());
    assert_eq!(action, Some(ShareAction::Status("The clip was not uploaded".into())));
    assert!(!s.lines().iter().any(|l| l.starts_with("POST /api/v1/media") || l.starts_with("PUT ")), "{:?}", s.lines());
    assert!(crate::originals::Originals::at(tmp.path().join("originals")).entries().is_empty());
    assert!(std::fs::read_dir(tmp.path().join("originals")).map(|r| r.count()).unwrap_or(0) == 0, "no original");
    assert!(empty(temp.path()));
}

#[test]
fn an_unstamped_clip_sends_no_mark_asks_nothing_and_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let s = trial_site();
    let mut clip = spec(tmp.path(), share::MediaType::Gif);
    clip.originals = Some(crate::originals::Originals::at(tmp.path().join("originals")));
    let (_d, action) = shared(clip, temp.path(), &s.base, false);
    assert_eq!(action, Some(ShareAction::Status("The clip is online".into())));
    assert!(created(&s).get("stamped").is_none());
    assert!(!s.lines().iter().any(|l| l == "GET /api/v1/me"), "no account question without the window's yes");
    assert!(!tmp.path().join("originals").exists());
}

#[test]
fn publish_to_in_the_export_menu_opens_the_recording_window() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ed = editor_of(&state(tmp.path()));
    ed.open_share_clip();
    let v = ed.share.as_ref().expect("the window is open").view();
    assert_eq!((v.caption, v.heading.as_str()), ("Publish recording", "Share this recording with a link"));
}
