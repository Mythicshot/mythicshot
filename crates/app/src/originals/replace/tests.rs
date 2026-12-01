//! "Replace stamped uploads with clean copies" against the stand-in site of
//! [`crate::publish::replace_testkit`]: what the preview says before anything is sent, the run one
//! upload at a time, and the list and the folder after success, failure and cancel. A tour's run
//! with a real saved recording is in `video_editor/tests/replace_tour.rs`.

use std::sync::Arc;

use serde_json::Value;

use super::*;
use crate::originals::{Draft, Kind, Originals};
use crate::publish::direct_testkit::Put;
use crate::publish::replace_testkit::{Site, WS, plain_site, site};
use crate::publish::standin::{Answer, json_answer, retry_answer};
use crate::publish::tests::TOKEN;

const IMG: &str = "med_aaaaaaaaaaaaaaaaaaaaaaaa";
const CLIP: &str = "med_cccccccccccccccccccccccc";
const RID1: &str = "med_000000000000000000abc001";

struct World {
    tmp: tempfile::TempDir,
    s: Site,
}

impl World {
    fn new(s: Site) -> World {
        World { tmp: tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap(), s }
    }
    fn originals(&self) -> Originals {
        Originals::at(self.tmp.path().join("originals"))
    }
    fn server(&self) -> String {
        crate::publish::check_server(&self.s.base()).unwrap()
    }
    fn place(&self) -> (Originals, String) {
        (self.originals(), self.s.base())
    }
    /// A kept clean original of `kind` for `item`, as a stamped share leaves one; `on_site` holds
    /// the stamped item on the site too.
    fn keep(&self, kind: Kind, item: &str, bytes: &[u8], on_site: bool) -> Entry {
        self.keep_in(kind, item, bytes, on_site, Some(WS), &self.server())
    }
    fn keep_in(&self, kind: Kind, item: &str, bytes: &[u8], on_site: bool, ws: Option<&str>, server: &str) -> Entry {
        let (ext, content_type, site_kind) = match kind {
            Kind::Image => ("png", "image/png", "image"),
            _ => ("mp4", "video/mp4", "clip"),
        };
        let o = self.originals();
        let pending = o.put_bytes(ext, bytes).unwrap();
        let link = format!("https://img.example.com/i/{}", &item[4..24]);
        let draft = Draft {
            server: server.to_string(),
            workspace_id: ws.map(str::to_string),
            kind,
            item_id: item.into(),
            chapter_id: None,
            link: Some(link),
            stored_stamped: true,
            content_type: Some(content_type.into()),
            width: Some(64),
            height: Some(48),
            duration_ms: (kind == Kind::Clip).then_some(3000),
        };
        if on_site {
            self.s.hold(item, site_kind, content_type, b"stamped on the site");
        }
        o.commit(pending, draft).unwrap()
    }
    fn tour(&self, tour: &str, project: PathBuf) -> Entry {
        let draft = Draft { server: self.server(), workspace_id: Some(WS.into()), kind: Kind::Tour, item_id: tour.into(), chapter_id: Some("ch_0123456789abcdef01234567".into()), link: None, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None };
        self.originals().add_tour(draft, project, 10).unwrap()
    }
    fn plan(&self) -> Result<Plan, String> {
        let (o, base) = self.place();
        plan(&Place { originals: &o, server: &base, token: TOKEN, temp: self.tmp.path(), codec: None })
    }
    fn run(&self, plan: &Plan, running: &Running) -> Summary {
        let (o, base) = self.place();
        run(&Place { originals: &o, server: &base, token: TOKEN, temp: self.tmp.path(), codec: None }, plan, running)
    }
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.originals().dir()).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("o-")).collect();
        names.sort();
        names
    }
    fn ids(&self) -> Vec<String> {
        self.originals().entries().into_iter().map(|e| e.item_id).collect()
    }
}

fn png(n: usize) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(64, 48, |x, y| image::Rgba([(x * 3 + n as u32) as u8, (y * 5) as u8, 90, 255]));
    crate::publish::share::png_bytes(&img).unwrap()
}

fn mp4(n: usize) -> Vec<u8> {
    (0..200 + n).map(|i| (i * 11 % 251) as u8).collect()
}

fn ids(list: &[Entry]) -> Vec<&str> {
    list.iter().map(|e| e.item_id.as_str()).collect()
}

fn reasons(plan: &Plan) -> Vec<(&str, &str)> {
    plan.not.iter().map(|(e, why)| (e.item_id.as_str(), *why)).collect()
}

// ---- When it is offered ----

#[test]
fn it_is_offered_only_once_the_site_says_unstamped_and_the_list_holds_this_workspaces_uploads() {
    let w = World::new(plain_site());
    let ws = |stamp: bool, id: Option<&str>| crate::publish::Workspace { name: "W".into(), version: None, id: id.map(str::to_string), account: None, stamp_uploads: stamp };
    let o = w.originals();
    assert!(!offered(&o, &w.s.base(), &ws(false, Some(WS))), "nothing kept");
    w.keep(Kind::Image, IMG, &png(1), true);
    assert!(offered(&o, &w.s.base(), &ws(false, Some(WS))));
    assert!(!offered(&o, &w.s.base(), &ws(true, Some(WS))), "still on a trial");
    assert!(!offered(&o, &w.s.base(), &ws(false, Some("ws_ffffffffffffffffffffffff"))), "another workspace");
    assert!(!offered(&o, &w.s.base(), &ws(false, None)), "a workspace that cannot be told");
    assert!(!offered(&o, "https://other.example.com", &ws(false, Some(WS))), "another site");
    // Asked of the site with the profile's token: one request.
    assert!(!offer_now(&o, &w.s.base(), TOKEN).unwrap());
    w.s.set_stamp_uploads(false);
    assert!(offer_now(&o, &w.s.base(), TOKEN).unwrap());
    assert_eq!(w.s.lines(), vec!["GET /api/v1/me".to_string(), "GET /api/v1/me".to_string()]);
}

// ---- The preview ----

#[test]
fn the_preview_checks_every_entry_and_says_why_some_cannot_be_replaced() {
    let w = World::new(plain_site());
    let server = w.server();
    let ok_image = w.keep(Kind::Image, IMG, &png(1), true);
    let ok_clip = w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let missing = w.keep(Kind::Image, "med_dddddddddddddddddddddddd", &png(2), true);
    std::fs::remove_file(w.originals().dir().join(&missing.files[0])).unwrap();
    w.keep(Kind::Image, "med_eeeeeeeeeeeeeeeeeeeeeeee", &png(3), false);
    let clean = w.keep(Kind::Clip, "med_ffffffffffffffffffffffff", &mp4(2), true);
    w.s.book.lock().unwrap().items.get_mut(&clean.item_id).unwrap().stamped = false;
    w.keep_in(Kind::Image, "med_111111111111111111111111", &png(4), true, Some("ws_ffffffffffffffffffffffff"), &server);
    w.keep_in(Kind::Image, "med_222222222222222222222222", &png(5), true, Some(WS), "https://other.example.com");
    w.keep_in(Kind::Image, "med_333333333333333333333333", &png(6), true, None, &server);
    w.tour("tour_aaaaaaaaaaaaaaaaaaaaaaaa", w.tmp.path().join("no-such-project"));
    let plan = w.plan().unwrap();
    assert_eq!(ids(&plan.replace), vec![ok_image.item_id.as_str(), ok_clip.item_id.as_str()]);
    assert_eq!(plan.counts(), Counts { images: 1, clips: 1, tours: 0 });
    assert_eq!(
        reasons(&plan),
        vec![
            ("med_dddddddddddddddddddddddd", MISSING),
            ("med_eeeeeeeeeeeeeeeeeeeeeeee", GONE_ON_SITE),
            ("med_ffffffffffffffffffffffff", ALREADY_CLEAN),
            ("med_111111111111111111111111", ELSEWHERE),
            ("med_222222222222222222222222", ELSEWHERE),
            ("med_333333333333333333333333", ELSEWHERE),
            ("tour_aaaaaaaaaaaaaaaaaaaaaaaa", MISSING),
        ]
    );
    assert_eq!(MISSING, "The clean original is not on this computer.");
    // Nothing but questions: the account, then each entry of this workspace whose original is here.
    let lines = w.s.lines();
    assert_eq!(lines[0], "GET /api/v1/me");
    assert!(lines.iter().all(|l| l.starts_with("GET ")), "{lines:?}");
    for not_asked in ["med_dddddddddddddddddddddddd", "med_111111111111111111111111", "med_222222222222222222222222", "med_333333333333333333333333"] {
        assert!(!lines.iter().any(|l| l.contains(not_asked)), "{not_asked} was asked about: {lines:?}");
    }
    // Nothing changed on the disk.
    assert_eq!(w.originals().entries().len(), 9);
}

#[test]
fn a_workspace_still_on_its_trial_stops_before_anything_is_checked() {
    let w = World::new(plain_site());
    w.s.set_stamp_uploads(true);
    w.keep(Kind::Image, IMG, &png(1), true);
    assert_eq!(w.plan().unwrap_err(), STILL_STAMPED);
    assert_eq!(w.s.lines(), vec!["GET /api/v1/me".to_string()]);
}

#[test]
fn signed_out_or_an_unknown_workspace_stops_before_anything_is_checked() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    w.s.book.lock().unwrap().refuse_token = true;
    assert_eq!(w.plan().unwrap_err(), crate::publish::REJECTED_TOKEN);
    w.s.book.lock().unwrap().refuse_token = false;
    w.s.book.lock().unwrap().workspace_id = None;
    assert_eq!(w.plan().unwrap_err(), WHICH_WORKSPACE);
    assert!(w.s.lines().iter().all(|l| l == "GET /api/v1/me"));
}

// ---- The run ----

#[test]
fn a_run_replaces_each_upload_with_its_clean_bytes_and_then_deletes_the_kept_file() {
    let w = World::new(plain_site());
    let image = png(1);
    let clip = mp4(1);
    let a = w.keep(Kind::Image, IMG, &image, true);
    let b = w.keep(Kind::Clip, CLIP, &clip, true);
    // Something of the user's own in the folder, and an entry that is not replaced.
    std::fs::write(w.originals().dir().join("mine.txt"), b"mine").unwrap();
    let kept = w.keep(Kind::Image, "med_eeeeeeeeeeeeeeeeeeeeeeee", &png(3), false);
    let links = (w.s.item(IMG).unwrap().link, w.s.item(CLIP).unwrap().link);
    let plan = w.plan().unwrap();
    let running = Running::default();
    let summary = w.run(&plan, &running);
    assert_eq!(summary, Summary { replaced: 2, not: vec![], stopped: None, unpublished: 0 });
    // Online: the clean bytes, unmarked, the same links.
    let (img_now, clip_now) = (w.s.item(IMG).unwrap(), w.s.item(CLIP).unwrap());
    assert_eq!((img_now.file, img_now.stamped), (image.clone(), false));
    assert_eq!((clip_now.file, clip_now.stamped), (clip.clone(), false));
    assert_eq!((img_now.link, clip_now.link), links);
    assert!(img_now.preview.is_some_and(|p| p.starts_with(b"\x89PNG") || p.starts_with(&[0xFF, 0xD8])), "a clean preview made from the clean picture");
    // The creates declared exactly the files sent, and nothing carried a stamp.
    let creates: Vec<Value> = w.s.bodies("POST /api/v1/media/").iter().filter_map(|b| serde_json::from_slice(b).ok()).collect();
    assert_eq!(creates.iter().map(|c| c["bytes"].as_u64().unwrap()).collect::<Vec<_>>(), vec![image.len() as u64, clip.len() as u64]);
    assert!(creates.iter().all(|c| c.get("stamped").is_none()));
    // The list and the folder: the two replaced are gone with their files; the rest is untouched.
    assert_eq!(w.ids(), vec![kept.item_id.clone()]);
    assert_eq!(w.files(), kept.files.clone());
    assert!(!w.originals().dir().join(&a.files[0]).exists() && !w.originals().dir().join(&b.files[0]).exists());
    assert_eq!(std::fs::read(w.originals().dir().join("mine.txt")).unwrap(), b"mine");
    assert_eq!(running.now(), None, "nothing in flight once it ended");
}

#[test]
fn the_run_asks_once_more_with_its_own_token_and_stops_when_the_workspace_is_stamped_again() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    w.s.set_stamp_uploads(true);
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.replaced, 0);
    assert_eq!(summary.stopped.as_deref(), Some(STILL_STAMPED));
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")), "nothing sent: {:?}", w.s.lines());
    assert_eq!(w.ids(), vec![IMG.to_string()]);
}

#[test]
fn an_upload_that_fails_keeps_its_entry_and_file_and_the_run_goes_on() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let plan = w.plan().unwrap();
    // Deleted on the site after the preview.
    w.s.book.lock().unwrap().items.remove(IMG);
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.replaced, 1);
    assert_eq!(summary.not, vec![(label(&a), GONE_ON_SITE.to_string())]);
    assert_eq!(summary.stopped, None);
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), a.files);
    assert!(!w.s.item(CLIP).unwrap().stamped);
}

#[test]
fn an_upload_made_clean_meanwhile_is_not_replaced_twice() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().stamped = false;
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.not, vec![(label(&a), ALREADY_CLEAN.to_string())]);
    assert!(!w.s.lines().iter().any(|l| l.ends_with("/replace")));
}

#[test]
fn no_room_stops_the_run_there_with_a_plain_line() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let plan = w.plan().unwrap();
    w.s.book.lock().unwrap().allowance = Some((1000, 1000));
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.replaced, 0);
    assert_eq!(summary.stopped.as_deref(), Some(NO_ROOM));
    assert_eq!(w.s.lines().iter().filter(|l| l.ends_with("/replace")).count(), 1, "the run stopped at the first");
    assert_eq!(w.ids(), vec![IMG.to_string(), CLIP.to_string()]);
}

#[test]
fn a_long_wait_stops_the_run_and_says_when_to_go_on_and_a_short_one_is_waited() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 1500))));
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.stopped, Some(wait_line(Some(1500))));
    assert_eq!(wait_line(Some(1500)), "The site asks Mythicshot to wait. Try again in about 25 minutes.");
    assert_eq!(wait_line(None), BUSY);
    assert_eq!(w.ids().len(), 2);
    // A wait of a second, once: waited, and the run goes on.
    let w = World::new(site(64, false, |_, _| Put::Store, |req, same, _| (req.line.ends_with("/replace") && same == 0).then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 1))));
    w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.stopped), (1, None));
}

#[test]
fn a_cancel_gives_up_the_upload_in_flight_and_stops_before_the_next() {
    let running = Arc::new(Running::default());
    let r = running.clone();
    let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| {
        if req.line.ends_with("/parts/1") {
            r.cancel();
        }
        None
    }));
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let b = w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &running);
    assert_eq!(summary.replaced, 0);
    assert_eq!(summary.stopped.as_deref(), Some(STOPPED));
    let lines = w.s.lines();
    assert!(lines.contains(&format!("DELETE /api/v1/media/{RID1}")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains(CLIP)), "the next was never started: {lines:?}");
    assert!(!lines.contains(&format!("DELETE /api/v1/media/{IMG}")));
    assert!(w.s.item(IMG).unwrap().stamped);
    assert_eq!(w.ids(), vec![IMG.to_string(), CLIP.to_string()]);
    let mut files = [a.files.clone(), b.files.clone()].concat();
    files.sort();
    assert_eq!(w.files(), files);
}

#[test]
fn a_lost_commit_answer_confirmed_on_the_site_counts_as_replaced() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, same, book| {
        if req.line == format!("POST /api/v1/media/{RID1}/commit") && same == 0 {
            let mut b = book.lock().unwrap();
            let size = b.items[IMG].file.len();
            let item = b.items.get_mut(IMG).unwrap();
            item.stamped = false;
            let _ = size;
            return Some(Answer::Drop);
        }
        None
    }));
    let image = png(1);
    w.keep(Kind::Image, IMG, &image, true);
    // The stand-in's swap is only half done by the hook: give the item the clean size it would have.
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().bytes = image.len();
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.replaced, 1, "{summary:?}");
    assert!(w.ids().is_empty() && w.files().is_empty());
}

#[test]
fn a_refused_token_mid_run_stops_it() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| json_answer(401, r#"{"error":"unauthorized"}"#))));
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.stopped.as_deref(), Some(crate::publish::REJECTED_TOKEN));
    assert_eq!(w.ids().len(), 2);
}

#[test]
fn an_entry_taken_off_the_list_meanwhile_is_left_alone() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    w.originals().delete_all().unwrap();
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.replaced, 0);
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
    assert!(w.s.item(IMG).unwrap().stamped);
}

#[test]
fn a_clip_sends_its_kept_clean_preview() {
    let w = World::new(plain_site());
    let o = w.originals();
    let clip = mp4(1);
    let preview = b"\x89PNG\r\n\x1a\nkept clean preview".to_vec();
    w.s.hold(CLIP, "clip", "video/mp4", b"stamped");
    let draft = Draft { server: w.server(), workspace_id: Some(WS.into()), kind: Kind::Clip, item_id: CLIP.into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some("video/mp4".into()), width: Some(64), height: Some(48), duration_ms: Some(3000) };
    let e = o.commit_with(o.put_bytes("mp4", &clip).unwrap(), Some(o.put_bytes("png", &preview).unwrap()), draft).unwrap();
    assert_eq!(e.files.len(), 2);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.replaced, 1);
    assert_eq!(w.s.item(CLIP).unwrap().preview, Some(preview));
    assert!(w.files().is_empty(), "the clip and its preview are both deleted");
}

#[test]
fn a_gif_without_a_kept_preview_sends_its_first_frame() {
    let w = World::new(plain_site());
    let o = w.originals();
    let frame = image::RgbaImage::from_pixel(32, 24, image::Rgba([10, 200, 30, 255]));
    let mut gif = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut gif).encode_frame(image::Frame::new(frame)).unwrap();
    w.s.hold(CLIP, "clip", "image/gif", b"stamped");
    let draft = Draft { server: w.server(), workspace_id: Some(WS.into()), kind: Kind::Clip, item_id: CLIP.into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some("image/gif".into()), width: Some(32), height: Some(24), duration_ms: Some(100) };
    o.commit(o.put_bytes("gif", &gif).unwrap(), draft).unwrap();
    assert_eq!(w.run(&w.plan().unwrap(), &Running::default()).replaced, 1);
    let sent = w.s.item(CLIP).unwrap().preview.expect("a preview");
    let back = image::load_from_memory(&sent).unwrap().to_rgba8();
    assert_eq!(back.get_pixel(5, 5).0, [10, 200, 30, 255]);
}

// ---- What a success may delete ----

#[test]
fn finishing_a_tour_takes_its_entry_and_never_its_recording() {
    let w = World::new(plain_site());
    let project = w.tmp.path().join("projects").join("site").join("tour").join("ch");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.json"), b"{}").unwrap();
    let e = w.tour("tour_aaaaaaaaaaaaaaaaaaaaaaaa", project.clone());
    w.originals().finish_replaced(&e.id).unwrap();
    assert!(w.originals().entries().is_empty());
    assert!(project.join("project.json").is_file());
}

#[test]
fn finishing_an_image_deletes_only_its_own_named_file() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), false);
    let b = w.keep(Kind::Image, CLIP, &png(2), false);
    w.originals().finish_replaced(&a.id).unwrap();
    assert_eq!(w.files(), b.files);
    assert_eq!(w.ids(), vec![CLIP.to_string()]);
    // An entry that names a file outside the folder deletes nothing but its entry.
    let outside = w.tmp.path().join("outside.png");
    std::fs::write(&outside, b"x").unwrap();
    let list = w.originals().dir().join(crate::originals::LIST_FILE);
    let text = std::fs::read_to_string(&list).unwrap().replace(&b.files[0], "../outside.png");
    std::fs::write(&list, text).unwrap();
    w.originals().finish_replaced(&b.id).unwrap();
    assert!(outside.is_file());
    assert!(w.ids().is_empty());
}

// ---- The nudge ----

#[test]
fn the_nudge_is_given_once_per_workspace() {
    let w = World::new(plain_site());
    let unstamped = crate::publish::Workspace { name: "W".into(), version: None, id: Some(WS.into()), account: None, stamp_uploads: false };
    let stamped = crate::publish::Workspace { stamp_uploads: true, ..unstamped.clone() };
    let o = w.originals();
    assert!(!o.nudge_once(&w.s.base(), &unstamped), "nothing kept: no nudge");
    w.keep(Kind::Image, IMG, &png(1), true);
    assert!(!o.nudge_once(&w.s.base(), &stamped), "still on a trial");
    assert!(o.nudge_once(&w.s.base(), &unstamped));
    assert!(!o.nudge_once(&w.s.base(), &unstamped), "once");
    // Another workspace on the same site has its own once.
    let other = crate::publish::Workspace { id: Some("ws_ffffffffffffffffffffffff".into()), ..unstamped.clone() };
    w.keep_in(Kind::Image, CLIP, &png(2), true, Some("ws_ffffffffffffffffffffffff"), &w.server());
    assert!(o.nudge_once(&w.s.base(), &other));
    // The list still reads, and is still the list.
    assert_eq!(w.ids().len(), 2);
}

#[test]
fn the_labels_say_what_and_when() {
    let mut e = Entry { id: "o-1".into(), server: "https://x".into(), workspace_id: None, kind: Kind::Image, item_id: IMG.into(), chapter_id: None, link: None, files: vec![], project: None, bytes: 1, created_at_ms: 1_795_000_000_000, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None };
    assert!(label(&e).starts_with("Image of "), "{}", label(&e));
    e.kind = Kind::Clip;
    assert!(label(&e).starts_with("Clip of "));
    e.kind = Kind::Tour;
    assert!(label(&e).starts_with("Tour chapter of "));
    assert!(!label(&e).contains(':'), "a label is a name, never a time of day: {}", label(&e));
}
