//! "Replace stamped uploads with clean copies" against the stand-in site of
//! [`crate::publish::replace_testkit`]: what the preview says before anything is sent, the run one
//! upload at a time, and the list and the folder after success, failure and cancel. Tours are only
//! listed: nothing in this flow uploads to or publishes a tour.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::*;
use crate::originals::{Draft, Kind, Originals};
use crate::publish::direct_testkit::Put;
use crate::publish::replace_testkit::{Site, WS, plain_site, refusal, site};
use crate::publish::standin::{Answer, retry_answer};
use crate::publish::tests::TOKEN;

const IMG: &str = "med_aaaaaaaaaaaaaaaaaaaaaaaa";
const CLIP: &str = "med_cccccccccccccccccccccccc";
const RID1: &str = "med_000000000000000000abc001";
const OTHER_WS: &str = "ws_ffffffffffffffffffffffff";

/// Who is signed in, as the run asks before each upload: a site and a token, or why not.
type SignedInNow = Arc<Mutex<Result<(String, String), String>>>;

struct World {
    tmp: tempfile::TempDir,
    s: Site,
    signed_in: SignedInNow,
}

impl World {
    fn new(s: Site) -> World {
        let signed_in = Arc::new(Mutex::new(Ok((s.base(), TOKEN.to_string()))));
        World { tmp: tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap(), s, signed_in }
    }
    fn originals(&self) -> Originals {
        Originals::at(self.tmp.path().join("originals"))
    }
    fn server(&self) -> String {
        crate::publish::check_server(&self.s.base()).unwrap()
    }
    /// A kept clean original of `kind` for `item`, as a stamped share leaves one; `on_site` holds
    /// the stamped item on the site too.
    fn keep(&self, kind: Kind, item: &str, bytes: &[u8], on_site: bool) -> Entry {
        self.keep_in(kind, item, bytes, on_site, Some(WS), &self.server())
    }
    fn keep_in(&self, kind: Kind, item: &str, bytes: &[u8], on_site: bool, ws: Option<&str>, server: &str) -> Entry {
        self.keep_as(kind, item, bytes, on_site, ws, server, true)
    }
    /// A kept original whose create's answer said the site stored no mark (`stored_stamped`
    /// false): the upgrade race, where the file carries the stamp all the same.
    #[allow(clippy::too_many_arguments)]
    fn keep_as(&self, kind: Kind, item: &str, bytes: &[u8], on_site: bool, ws: Option<&str>, server: &str, stored_stamped: bool) -> Entry {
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
            stored_stamped,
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
    fn with_place<T>(&self, ffmpeg: Option<&std::path::Path>, f: impl FnOnce(&Place<'_>) -> T) -> T {
        let o = self.originals();
        let signed_in = self.signed_in.clone();
        let now = move || signed_in.lock().unwrap().clone();
        f(&Place { originals: &o, signed_in: &now, ffmpeg })
    }
    fn plan(&self) -> Result<Plan, String> {
        self.with_place(None, plan)
    }
    fn run(&self, plan: &Plan, running: &Running) -> Summary {
        self.with_place(None, |p| run(p, plan, running))
    }
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.originals().dir()).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("o-")).collect();
        names.sort();
        names
    }
    fn ids(&self) -> Vec<String> {
        self.originals().entries().into_iter().map(|e| e.item_id).collect()
    }
    /// The list file and every file of the folder, byte for byte.
    fn snapshot(&self) -> Vec<(String, Vec<u8>)> {
        let mut all: Vec<(String, Vec<u8>)> = std::fs::read_dir(self.originals().dir()).unwrap().flatten().filter(|f| f.path().is_file()).map(|f| (f.file_name().to_string_lossy().into_owned(), std::fs::read(f.path()).unwrap())).collect();
        all.sort();
        all
    }
    fn seen_of(&self, item: &str) -> Option<SeenWhy> {
        self.originals().entries().into_iter().find(|e| e.item_id == item).and_then(|e| e.seen).map(|s| s.why)
    }
    fn me_asked(&self) -> usize {
        self.s.lines().iter().filter(|l| *l == "GET /api/v1/me").count()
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

/// Every sentence a summary shows is one of this card's: never the site's English, a status code
/// or a sentence of the share window.
fn assert_own_words(summary: &Summary) {
    let all: Vec<&str> = summary.not.iter().map(|(_, why)| why.as_str()).chain(summary.stopped.as_deref()).collect();
    for text in all {
        for bad in ["HTTP", "(4", "publish again", "Publish again", "detail", "replace_unavailable", "Could not"] {
            assert!(!text.contains(bad), "{text:?} holds {bad:?}");
        }
    }
}

// ---- When it is offered ----

#[test]
fn it_is_offered_only_when_an_image_or_clip_of_this_workspace_can_be_tried() {
    let w = World::new(plain_site());
    let ws = |stamp: bool, id: Option<&str>| crate::publish::Workspace { name: "W".into(), version: Some("0.1.106".into()), id: id.map(str::to_string), account: None, stamp_uploads: stamp };
    let older = |id: Option<&str>, v: Option<&str>| crate::publish::Workspace { name: "W".into(), version: v.map(str::to_string), id: id.map(str::to_string), account: None, stamp_uploads: false };
    let o = w.originals();
    assert!(!offered(&o, &w.s.base(), &ws(false, Some(WS))), "nothing kept");
    // A tour alone is never offered: tours are not replaced here.
    w.tour("tour_aaaaaaaaaaaaaaaaaaaaaaaa", w.tmp.path().join("p"));
    assert!(!offered(&o, &w.s.base(), &ws(false, Some(WS))));
    // An image whose clean file is gone cannot be tried either.
    let gone = w.keep(Kind::Image, "med_dddddddddddddddddddddddd", &png(2), true);
    std::fs::remove_file(o.dir().join(&gone.files[0])).unwrap();
    assert!(!offered(&o, &w.s.base(), &ws(false, Some(WS))));
    w.keep(Kind::Image, IMG, &png(1), true);
    assert!(offered(&o, &w.s.base(), &ws(false, Some(WS))));
    assert!(!offered(&o, &w.s.base(), &older(Some(WS), Some("0.1.105"))) && !offered(&o, &w.s.base(), &older(Some(WS), None)), "a site without the replace route");
    assert!(!offered(&o, &w.s.base(), &ws(true, Some(WS))), "still on a trial");
    assert!(!offered(&o, &w.s.base(), &ws(false, Some(OTHER_WS))), "another workspace");
    assert!(!offered(&o, &w.s.base(), &ws(false, None)), "a workspace that cannot be told");
    assert!(!offered(&o, "https://other.example.com", &ws(false, Some(WS))), "another site");
    // Asked of the site with the profile's token: one request.
    w.s.set_stamp_uploads(true);
    assert!(!offer_now(&o, &w.s.base(), TOKEN).unwrap());
    w.s.set_stamp_uploads(false);
    assert!(offer_now(&o, &w.s.base(), TOKEN).unwrap());
    assert_eq!(w.me_asked(), 2);
    assert_eq!(w.s.lines().len(), 2);
}

// ---- The preview ----

#[test]
fn the_preview_checks_every_image_and_clip_lists_tours_apart_and_changes_nothing() {
    let w = World::new(plain_site());
    let server = w.server();
    let ok_image = w.keep(Kind::Image, IMG, &png(1), true);
    let ok_clip = w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let missing = w.keep(Kind::Image, "med_dddddddddddddddddddddddd", &png(2), true);
    std::fs::remove_file(w.originals().dir().join(&missing.files[0])).unwrap();
    w.keep(Kind::Image, "med_eeeeeeeeeeeeeeeeeeeeeeee", &png(3), false);
    let clean = w.keep(Kind::Clip, "med_ffffffffffffffffffffffff", &mp4(2), true);
    w.s.book.lock().unwrap().items.get_mut(&clean.item_id).unwrap().stamped = false;
    // The upgrade race: the file carries the stamp, the site stored no mark, and its item reads
    // unmarked. That is no proof of a clean file online: it is replaced.
    let raced = w.keep_as(Kind::Image, "med_444444444444444444444444", &png(7), true, Some(WS), &server, false);
    w.s.book.lock().unwrap().items.get_mut(&raced.item_id).unwrap().stamped = false;
    w.keep_in(Kind::Image, "med_111111111111111111111111", &png(4), true, Some(OTHER_WS), &server);
    w.keep_in(Kind::Image, "med_222222222222222222222222", &png(5), true, Some(WS), "https://other.example.com");
    w.keep_in(Kind::Image, "med_333333333333333333333333", &png(6), true, None, &server);
    let project = w.tmp.path().join("projects").join("s").join("t").join("c");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("project.json"), b"{}").unwrap();
    let tour = w.tour("tour_aaaaaaaaaaaaaaaaaaaaaaaa", project.clone());
    let before = w.snapshot();
    let plan = w.plan().unwrap();
    assert_eq!(ids(&plan.replace), vec![ok_image.item_id.as_str(), ok_clip.item_id.as_str(), raced.item_id.as_str()]);
    assert_eq!(ids(&plan.tours), vec![tour.item_id.as_str()]);
    assert_eq!(plan.counts(), Counts { images: 2, clips: 1 });
    assert_eq!((plan.server.as_str(), plan.workspace_id.as_str()), (server.as_str(), WS));
    assert_eq!(
        reasons(&plan),
        vec![
            ("med_dddddddddddddddddddddddd", MISSING),
            ("med_eeeeeeeeeeeeeeeeeeeeeeee", GONE_ON_SITE),
            ("med_ffffffffffffffffffffffff", ALREADY_CLEAN),
            ("med_111111111111111111111111", ELSEWHERE),
            ("med_222222222222222222222222", ELSEWHERE),
            ("med_333333333333333333333333", ELSEWHERE),
        ]
    );
    // Nothing but questions: the account, then each image and clip of this workspace whose original is here.
    let lines = w.s.lines();
    assert_eq!(lines[0], "GET /api/v1/me");
    assert!(lines.iter().all(|l| l.starts_with("GET /api/v1/me") || l.starts_with("GET /api/v1/media/")), "{lines:?}");
    for not_asked in ["med_dddddddddddddddddddddddd", "med_111111111111111111111111", "med_222222222222222222222222", "med_333333333333333333333333", "tour_"] {
        assert!(!lines.iter().any(|l| l.contains(not_asked)), "{not_asked} was asked about: {lines:?}");
    }
    // The preview changes nothing on the disk: the list and every file byte for byte.
    assert_eq!(w.snapshot(), before);
    assert!(project.join("project.json").is_file());
}

#[test]
fn an_answer_that_cannot_be_had_keeps_the_entry_and_its_file() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.starts_with("GET /api/v1/media/").then_some(Answer::Drop)));
    let e = w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    assert_eq!(reasons(&plan), vec![(IMG, NOT_CHECKED)]);
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), e.files);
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
    *w.signed_in.lock().unwrap() = Err("Sign in to Acme again on the Workspace page.".into());
    assert_eq!(w.plan().unwrap_err(), "Sign in to Acme again on the Workspace page.");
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
    // Something of the user's own in the folder, and a tour, which is only listed.
    std::fs::write(w.originals().dir().join("mine.txt"), b"mine").unwrap();
    w.tour("tour_aaaaaaaaaaaaaaaaaaaaaaaa", w.tmp.path().join("p"));
    let links = (w.s.item(IMG).unwrap().link, w.s.item(CLIP).unwrap().link);
    let plan = w.plan().unwrap();
    let asked_before = w.me_asked();
    let running = Running::default();
    let summary = w.run(&plan, &running);
    assert_eq!(summary, Summary { replaced: 2, not: vec![], tours: 1, stopped: None });
    // The account was asked again before each upload, with the run's own token.
    assert_eq!(w.me_asked() - asked_before, 2);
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
    // Nothing touched a tour.
    assert!(!w.s.lines().iter().any(|l| l.contains("tour") || l.starts_with("POST /api/v1/uploads")), "{:?}", w.s.lines());
    // The list and the folder: the two replaced are gone with their files; the tour stays listed.
    assert_eq!(w.ids(), vec!["tour_aaaaaaaaaaaaaaaaaaaaaaaa".to_string()]);
    assert!(w.files().is_empty());
    assert!(!w.originals().dir().join(&a.files[0]).exists() && !w.originals().dir().join(&b.files[0]).exists());
    assert_eq!(std::fs::read(w.originals().dir().join("mine.txt")).unwrap(), b"mine");
    assert_eq!(running.now(), None, "nothing in flight once it ended");
}

#[test]
fn the_stamp_turning_on_mid_run_stops_it_before_the_next_upload() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, book| {
        if req.line.ends_with("/commit") {
            book.lock().unwrap().stamp_uploads = true;
        }
        None
    }));
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (1, Some(STAMPED_AGAIN)));
    assert!(!w.s.lines().iter().any(|l| l.contains(&format!("{CLIP}/replace"))));
    assert_eq!(w.ids(), vec![CLIP.to_string()]);
}

#[test]
fn a_run_whose_workspace_differs_from_the_previews_stops_with_its_own_sentence() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    w.s.book.lock().unwrap().workspace_id = Some(OTHER_WS.into());
    let summary = w.run(&plan, &Running::default());
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(OTHER_WORKSPACE)));
    assert_ne!(OTHER_WORKSPACE, WHICH_WORKSPACE);
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
}

#[test]
fn a_profile_switch_between_the_preview_and_yes_sends_nothing() {
    let w = World::new(plain_site());
    w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    let other = plain_site();
    other.hold(IMG, "image", "image/png", b"theirs");
    *w.signed_in.lock().unwrap() = Ok((other.base(), TOKEN.to_string()));
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.stopped.as_deref(), Some(OTHER_WORKSPACE));
    assert!(other.lines().is_empty(), "nothing went to the other profile's site: {:?}", other.lines());
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
}

#[test]
fn a_sign_in_gone_before_an_upload_stops_the_run() {
    let signed_in: Arc<Mutex<Option<SignedInNow>>> = Arc::default();
    let hold = signed_in.clone();
    let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| {
        if req.line.ends_with("/commit")
            && let Some(s) = hold.lock().unwrap().as_ref()
        {
            *s.lock().unwrap() = Err("Sign in to Acme again on the Workspace page.".into());
        }
        None
    }));
    *signed_in.lock().unwrap() = Some(w.signed_in.clone());
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (1, Some("Sign in to Acme again on the Workspace page.")));
}

#[test]
fn an_upload_gone_from_the_site_keeps_its_entry_and_file_marked_and_the_run_goes_on() {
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
    assert_eq!(w.ids(), vec![IMG.to_string()], "it stays on the list");
    assert_eq!(w.files(), a.files, "and its clean copy stays on this computer");
    assert_eq!(w.seen_of(IMG), Some(SeenWhy::Gone));
    assert_eq!(w.originals().usage().count, 1, "still counted, and still removed by Delete clean copies");
    // Not offered for it any more.
    let ws = crate::publish::Workspace { name: "W".into(), version: Some("0.1.106".into()), id: Some(WS.into()), account: None, stamp_uploads: false };
    assert!(!offered(&w.originals(), &w.s.base(), &ws));
    assert!(!w.s.item(CLIP).unwrap().stamped);
}

#[test]
fn an_upload_made_clean_meanwhile_is_not_replaced_twice_and_stays_marked_with_its_file() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().stamped = false;
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.not, vec![(label(&a), ALREADY_CLEAN.to_string())]);
    assert!(!w.s.lines().iter().any(|l| l.ends_with("/replace")));
    assert_eq!(w.files(), a.files);
    assert_eq!(w.seen_of(IMG), Some(SeenWhy::Clean));
    // Stamped again on the site later: the next preview offers it, and the run takes the mark off
    // and replaces it.
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().stamped = true;
    let plan = w.plan().unwrap();
    assert_eq!(ids(&plan.replace), vec![IMG]);
    assert_eq!(w.run(&plan, &Running::default()).replaced, 1);
    assert!(w.ids().is_empty() && w.files().is_empty());
}

#[test]
fn an_upload_whose_site_stored_no_mark_is_replaced_even_when_its_item_reads_unmarked() {
    let w = World::new(plain_site());
    let image = png(1);
    w.keep_as(Kind::Image, IMG, &image, true, Some(WS), &w.server(), false);
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().stamped = false;
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.not.len()), (1, 0), "{summary:?}");
    assert_eq!(w.s.item(IMG).unwrap().file, image);
    assert!(w.ids().is_empty() && w.files().is_empty());
}

#[test]
fn a_missing_original_is_marked_and_only_a_definite_not_found_is_missing() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let b = w.keep(Kind::Image, CLIP, &png(2), true);
    let plan = w.plan().unwrap();
    // Gone for certain: missing. A folder in the file's place: not a definite not-found.
    std::fs::remove_file(w.originals().dir().join(&a.files[0])).unwrap();
    std::fs::remove_file(w.originals().dir().join(&b.files[0])).unwrap();
    std::fs::create_dir(w.originals().dir().join(&b.files[0])).unwrap();
    let summary = w.run(&plan, &Running::default());
    assert_eq!(summary.not, vec![(label(&a), MISSING.to_string()), (label(&b), NOT_CHECKED.to_string())]);
    assert_eq!(w.ids(), vec![IMG.to_string(), CLIP.to_string()], "both stay on the list");
    assert_eq!(w.seen_of(IMG), Some(SeenWhy::Missing));
    assert_eq!(w.seen_of(CLIP), None);
    assert!(w.originals().dir().join(&b.files[0]).is_dir(), "nothing in the folder is touched");
}

#[test]
fn details_that_are_missing_from_an_entry_cannot_be_checked_and_are_not_missing() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let list = w.originals().dir().join(crate::originals::LIST_FILE);
    let text = std::fs::read_to_string(&list).unwrap().replace("\"width\": 64", "\"width\": null");
    std::fs::write(&list, text).unwrap();
    let plan = w.plan().unwrap();
    assert_eq!(reasons(&plan), vec![(IMG, NOT_CHECKED)]);
    assert_eq!(w.files(), a.files);
}

#[test]
fn an_upload_that_cannot_be_told_keeps_its_entry_and_file() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then_some(Answer::Drop)));
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.not, vec![(label(&a), NOT_CHECKED.to_string())]);
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), a.files);
    assert_own_words(&summary);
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
fn each_refusal_of_the_site_is_said_in_this_cards_words() {
    // A site without the feature stops the run; the others end that upload only.
    for (code, why, stops) in [("replace_unavailable", UNAVAILABLE, true), ("too_many_replaces", TRY_LATER, false), ("too_large_to_restrict", RESTRICTED, false), ("media_too_large", TOO_LARGE, false)] {
        let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| (req.line == format!("POST /api/v1/media/{IMG}/replace")).then(|| refusal(code))));
        let a = w.keep(Kind::Image, IMG, &png(1), true);
        w.keep(Kind::Clip, CLIP, &mp4(1), true);
        let summary = w.run(&w.plan().unwrap(), &Running::default());
        assert_own_words(&summary);
        if stops {
            assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(why)), "{code}");
        } else {
            assert_eq!(summary.not, vec![(label(&a), why.to_string())], "{code}");
            assert_eq!((summary.replaced, summary.stopped.as_deref()), (1, None), "{code}: the run went on");
        }
        assert!(w.ids().contains(&IMG.to_string()), "{code}: the entry stays");
    }
    // Too large to restrict at the commit: the same.
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then(|| refusal("too_large_to_restrict"))));
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.not, vec![(label(&a), RESTRICTED.to_string())]);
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
    let first_post = lines.iter().position(|l| l.starts_with("POST")).unwrap();
    assert!(!lines[first_post..].iter().any(|l| l.contains(CLIP)), "the next was never started: {lines:?}");
    assert!(!lines.contains(&format!("DELETE /api/v1/media/{IMG}")));
    assert!(w.s.item(IMG).unwrap().stamped);
    assert_eq!(w.ids(), vec![IMG.to_string(), CLIP.to_string()]);
    let mut files = [a.files.clone(), b.files.clone()].concat();
    files.sort();
    assert_eq!(w.files(), files);
}

#[test]
fn a_cancel_that_comes_once_the_last_upload_is_in_says_no_stop() {
    let running = Arc::new(Running::default());
    let r = running.clone();
    let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| {
        if req.line.ends_with("/commit") {
            r.cancel();
        }
        None
    }));
    w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &running);
    assert_eq!((summary.replaced, summary.stopped), (1, None), "nothing was left, so nothing says it stopped");
}

#[test]
fn a_commit_sent_again_after_a_lost_answer_counts_as_replaced() {
    let w = World::new(plain_site());
    let image = png(1);
    w.keep(Kind::Image, IMG, &image, true);
    w.s.book.lock().unwrap().lose_commit_answers = 1;
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.replaced, 1, "{summary:?}");
    assert!(w.ids().is_empty() && w.files().is_empty());
    assert_eq!(w.s.lines().iter().filter(|l| **l == format!("POST /api/v1/media/{RID1}/commit")).count(), 2);
    assert_eq!(w.s.item(IMG).unwrap().file, image);
}

#[test]
fn a_refused_token_in_the_middle_of_the_parts_stops_the_run() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/parts/1").then(|| refusal("unauthorized"))));
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.stopped.as_deref(), Some(crate::publish::REJECTED_TOKEN));
    assert!(w.s.lines().contains(&format!("DELETE /api/v1/media/{RID1}")));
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
fn two_runs_at_once_never_replace_the_same_upload_twice() {
    let (gate, release) = (Arc::new(Mutex::new(false)), Arc::new(std::sync::Condvar::new()));
    let (g, rel) = (gate.clone(), release.clone());
    let w = Arc::new(World::new(site(64, false, |_, _| Put::Store, move |req, _, _| {
        if req.line.ends_with("/parts/0") {
            let mut open = g.lock().unwrap();
            while !*open {
                open = rel.wait(open).unwrap();
            }
        }
        None
    })));
    w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    let (w1, p1) = (w.clone(), plan.clone());
    let first = std::thread::spawn(move || w1.run(&p1, &Running::default()));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !w.s.lines().iter().any(|l| l.ends_with("/parts/0")) {
        assert!(std::time::Instant::now() < until && !first.is_finished(), "the first run never reached its first part");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let second = w.run(&plan, &Running::default());
    assert_eq!((second.replaced, second.stopped.as_deref()), (0, Some(ALREADY_RUNNING)));
    *gate.lock().unwrap() = true;
    release.notify_all();
    assert_eq!(first.join().unwrap().replaced, 1);
    assert_eq!(w.s.lines().iter().filter(|l| l.ends_with("/replace")).count(), 1);
}

#[test]
fn a_busy_list_after_a_replace_keeps_the_entry_and_the_file() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    let held = std::fs::OpenOptions::new().read(true).write(true).open(w.originals().dir().join("originals.lock")).unwrap();
    held.lock().unwrap();
    let summary = w.run(&plan, &Running::default());
    held.unlock().unwrap();
    assert_eq!(summary.replaced, 1, "it is replaced online all the same");
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), a.files, "a file is deleted only together with its entry, after the confirmed replace");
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

/// An old MP4 entry has no kept preview: its first frame is taken with ffmpeg when the app has it,
/// and it goes without one when not. This runs the path this computer has.
#[test]
fn an_old_mp4_without_a_kept_preview_sends_its_first_frame_when_ffmpeg_is_here() {
    let w = World::new(plain_site());
    let o = w.originals();
    let ffmpeg = mythicshot_recording::ffmpeg::find_now().map(|f| f.exe().to_path_buf());
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    // A real MP4 when ffmpeg is here (a red picture), else bytes that are no video at all.
    let mp4_bytes = match &ffmpeg {
        Some(exe) => {
            let out = tmp.path().join("red.mp4");
            let made = std::process::Command::new(exe).args(["-loglevel", "error", "-f", "lavfi", "-i", "color=c=red:s=64x48:d=1", "-pix_fmt", "yuv420p", "-y"]).arg(&out).output().unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
            std::fs::read(&out).unwrap()
        }
        None => mp4(3),
    };
    w.s.hold(CLIP, "clip", "video/mp4", b"stamped");
    let draft = Draft { server: w.server(), workspace_id: Some(WS.into()), kind: Kind::Clip, item_id: CLIP.into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some("video/mp4".into()), width: Some(64), height: Some(48), duration_ms: Some(1000) };
    o.commit(o.put_bytes("mp4", &mp4_bytes).unwrap(), draft).unwrap();
    let summary = w.with_place(ffmpeg.as_deref(), |p| {
        let plan = plan(p).unwrap();
        run(p, &plan, &Running::default())
    });
    assert_eq!(summary.replaced, 1);
    let sent = w.s.item(CLIP).unwrap().preview;
    match ffmpeg {
        Some(_) => {
            let back = image::load_from_memory(&sent.expect("the first frame went as the preview")).unwrap().to_rgba8();
            let p = back.get_pixel(back.width() / 2, back.height() / 2).0;
            assert!(p[0] > 200 && p[1] < 60 && p[2] < 60, "red: {p:?}");
        }
        None => assert_eq!(sent, None, "without ffmpeg it goes without a preview"),
    }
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

#[test]
fn finishing_while_the_list_is_busy_fails_and_changes_nothing() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), false);
    let held = std::fs::OpenOptions::new().read(true).write(true).open(w.originals().dir().join("originals.lock")).unwrap();
    held.lock().unwrap();
    assert!(w.originals().finish_replaced(&a.id).is_err());
    held.unlock().unwrap();
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), a.files);
}

#[test]
fn marking_an_entry_changes_no_file() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), false);
    let b = w.keep(Kind::Image, CLIP, &png(2), false);
    w.originals().mark_seen(&a.id, Some(SeenWhy::Gone)).unwrap();
    assert_eq!(w.seen_of(IMG), Some(SeenWhy::Gone));
    let mut files = [a.files.clone(), b.files.clone()].concat();
    files.sort();
    assert_eq!(w.files(), files);
    w.originals().mark_seen(&a.id, None).unwrap();
    assert_eq!(w.seen_of(IMG), None);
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
    let other = crate::publish::Workspace { id: Some(OTHER_WS.into()), ..unstamped.clone() };
    w.keep_in(Kind::Image, CLIP, &png(2), true, Some(OTHER_WS), &w.server());
    assert!(o.nudge_once(&w.s.base(), &other));
    assert_eq!(w.ids().len(), 2);
}

#[test]
fn the_labels_say_what_and_when_and_the_tour_line_counts() {
    let mut e = Entry { id: "o-1".into(), server: "https://x".into(), workspace_id: None, kind: Kind::Image, item_id: IMG.into(), chapter_id: None, link: None, files: vec![], project: None, bytes: 1, created_at_ms: 1_795_000_000_000, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None, seen: None };
    assert!(label(&e).starts_with("Image of "), "{}", label(&e));
    e.kind = Kind::Clip;
    assert!(label(&e).starts_with("Clip of "));
    assert!(!label(&e).contains(':'), "a label is a name, never a time of day: {}", label(&e));
    assert_eq!(tours_line(1), "1 tour stays stamped here. Tours are updated one at a time: on the Tours page, choose Edit on the tour, then Update tour.");
    assert_eq!(tours_line(3), "3 tours stay stamped here. Tours are updated one at a time: on the Tours page, choose Edit on the tour, then Update tour.");
}

// ---- What counts as gone, and which sites can replace ----

#[test]
fn only_the_sites_own_no_such_item_is_gone() {
    for code in ["no_route", "bare_404", "method"] {
        let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| req.line.starts_with("GET /api/v1/media/").then(|| refusal(code))));
        let a = w.keep(Kind::Image, IMG, &png(1), true);
        let plan = w.plan().unwrap();
        assert_eq!(reasons(&plan), vec![(IMG, NOT_CHECKED)], "{code}");
        assert_eq!(w.files(), a.files);
    }
}

#[test]
fn a_create_answered_by_anything_but_the_route_stops_the_run_and_deletes_nothing() {
    for code in ["no_route", "bare_404", "method"] {
        let w = World::new(site(64, false, |_, _| Put::Store, move |req, _, _| req.line.ends_with("/replace").then(|| refusal(code))));
        let a = w.keep(Kind::Image, IMG, &png(1), true);
        w.keep(Kind::Clip, CLIP, &mp4(1), true);
        let summary = w.run(&w.plan().unwrap(), &Running::default());
        assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(UNAVAILABLE)), "{code}");
        assert_eq!(w.seen_of(IMG), None, "{code}: not marked gone");
        assert!(w.files().contains(&a.files[0]), "{code}");
    }
}

#[test]
fn an_id_that_is_no_items_id_or_a_state_that_is_not_online_cannot_be_checked() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| {
        (req.line == format!("GET /api/v1/media/{CLIP}")).then(|| crate::publish::standin::json_answer(200, &format!(r#"{{"id":"{CLIP}","state":"uploading","stamped":true}}"#)))
    }));
    let a = w.keep(Kind::Image, "med_aaaaaaaaaaaaaaaaaaaaaa..", &png(1), false);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let plan = w.plan().unwrap();
    assert_eq!(reasons(&plan), vec![("med_aaaaaaaaaaaaaaaaaaaaaa..", NOT_CHECKED), (CLIP, NOT_CHECKED)]);
    assert!(w.files().contains(&a.files[0]));
}

#[test]
fn an_older_site_without_the_route_is_not_offered_and_nothing_is_changed() {
    let w = World::new(plain_site());
    w.s.book.lock().unwrap().version = Some("0.1.105".into());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    assert!(!offer_now(&w.originals(), &w.s.base(), TOKEN).unwrap());
    let before = w.snapshot();
    assert_eq!(w.plan().unwrap_err(), CANNOT_REPLACE_HERE);
    assert_eq!(w.snapshot(), before);
    // A plan made while the site was new enough, run against it once it says it is older.
    w.s.book.lock().unwrap().version = Some("0.1.106".into());
    let plan = w.plan().unwrap();
    for older in [Some("0.1.105"), Some("0.1.99x"), None] {
        w.s.book.lock().unwrap().version = older.map(str::to_string);
        let summary = w.run(&plan, &Running::default());
        assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(UNAVAILABLE)), "{older:?}");
    }
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
    assert_eq!(w.files(), a.files);
    // Versions compare by number.
    assert!(replaces_files(Some("0.1.106")) && replaces_files(Some("0.2.0")) && replaces_files(Some("0.1.1000")));
    assert!(!replaces_files(Some("0.1.105")) && !replaces_files(Some("0.1.99")) && !replaces_files(None) && !replaces_files(Some("abc")));
}

#[test]
fn an_ended_subscription_stops_the_run_with_a_plain_line() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| refusal("subscription_ended"))));
    w.keep(Kind::Image, IMG, &png(1), true);
    w.keep(Kind::Clip, CLIP, &mp4(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(ENDED)));
    assert_own_words(&summary);
}

#[test]
fn a_long_wait_on_the_commit_stops_the_run_with_the_wait_line() {
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 900))));
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!(summary.stopped, Some(wait_line(Some(900))));
    assert_eq!(w.files(), a.files);
}

// ---- The proof of a replace, the list as the run reads it ----

#[test]
fn without_the_sites_proof_nothing_counts_as_replaced_and_nothing_is_deleted() {
    // A site not yet updated: its read leaves `last_replace` out.
    let w = World::new(plain_site());
    w.s.book.lock().unwrap().no_last_replace = true;
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.not.clone()), (0, vec![(label(&a), NOT_CHECKED.to_string())]));
    assert_eq!(w.ids(), vec![IMG.to_string()]);
    assert_eq!(w.files(), a.files);
    // The upgrade race with a file of the same size online and a commit that never took effect.
    let image = png(2);
    let w = World::new(site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then_some(Answer::Drop)));
    let b = w.keep_as(Kind::Image, IMG, &image, false, Some(WS), &w.server(), false);
    w.s.hold(IMG, "image", "image/png", &image);
    w.s.book.lock().unwrap().items.get_mut(IMG).unwrap().stamped = false;
    let summary = w.run(&w.plan().unwrap(), &Running::default());
    assert_eq!((summary.replaced, summary.not.clone()), (0, vec![(label(&b), NOT_CHECKED.to_string())]));
    assert_eq!(w.files(), b.files);
}

#[test]
fn a_list_that_cannot_be_read_mid_run_stops_it_and_never_says_missing() {
    let w = World::new(plain_site());
    let a = w.keep(Kind::Image, IMG, &png(1), true);
    let plan = w.plan().unwrap();
    let list = w.originals().dir().join(crate::originals::LIST_FILE);
    let kept = std::fs::read(&list).unwrap();
    std::fs::write(&list, b"{ damaged").unwrap();
    let summary = w.run(&plan, &Running::default());
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(LIST_UNREADABLE)));
    assert!(summary.not.is_empty());
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
    std::fs::write(&list, kept).unwrap();
    assert_eq!(w.files(), a.files);
}

#[test]
fn a_clip_whose_kept_preview_was_removed_stays_listed_and_offered() {
    let w = World::new(plain_site());
    let o = w.originals();
    w.s.hold(CLIP, "clip", "video/mp4", b"stamped");
    let draft = Draft { server: w.server(), workspace_id: Some(WS.into()), kind: Kind::Clip, item_id: CLIP.into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some("video/mp4".into()), width: Some(64), height: Some(48), duration_ms: Some(3000) };
    let e = o.commit_with(o.put_bytes("mp4", &mp4(1)).unwrap(), Some(o.put_bytes("png", b"\x89PNG\r\n\x1a\npreview").unwrap()), draft).unwrap();
    std::fs::remove_file(o.dir().join(&e.files[1])).unwrap();
    assert_eq!(o.usage().count, 1, "the clip itself is here: it is counted");
    assert_eq!(w.ids(), vec![CLIP.to_string()], "a missing preview never drops the entry");
    let ws = crate::publish::Workspace { name: "W".into(), version: Some("0.1.106".into()), id: Some(WS.into()), account: None, stamp_uploads: false };
    assert!(offered(&o, &w.s.base(), &ws));
    // Its clip gone too: then it is surely gone.
    std::fs::remove_file(o.dir().join(&e.files[0])).unwrap();
    o.usage();
    assert!(w.ids().is_empty());
}
