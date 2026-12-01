//! "Replace stamped uploads with clean copies" with a real saved recording: one run over an image,
//! a clip and a tour chapter against the stand-in site of [`crate::publish::replace_testkit`]. The
//! tour goes through the existing "Update tour" from the listed project for the listed chapter,
//! with clean pictures and no `stamped`, and its recording is never deleted.

use super::*;
use crate::originals::replace::{self, Place as RunPlace, Running, Summary};
use crate::originals::{Draft, Kind as OriginalKind, Originals};
use crate::publish::replace_testkit::{Site, UPLOAD, WS, plain_site, site};
use crate::publish::standin::Answer as SAnswer;
use serde_json::Value;

const IMG: &str = "med_aaaaaaaaaaaaaaaaaaaaaaaa";
const CLIP: &str = "med_cccccccccccccccccccccccc";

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
    fn store(&self) -> Store {
        Store::at(self.tmp.path().join("projects"))
    }
    fn server(&self) -> String {
        crate::publish::check_server(&self.s.base()).unwrap()
    }
    fn key(&self) -> ProjectKey {
        ProjectKey { server: self.server(), tour_id: TOUR.into(), chapter_id: CH.into() }
    }
    /// A stamped chapter on the site, its recording saved here and listed as its clean original.
    fn keep_tour(&self) -> PathBuf {
        let root = self.tmp.path().join("rec");
        std::fs::create_dir_all(&root).unwrap();
        let st = state(&root);
        let snap = Snapshot { profile: "", rec: &st.rec, title: TITLE, tour_title: TOUR_TITLE, steps: 2, edit: &st.edit, events: &st.events, items: &st.items };
        let saved = self.store().save(&self.key(), &snap).unwrap();
        let draft = Draft { server: self.server(), workspace_id: Some(WS.into()), kind: OriginalKind::Tour, item_id: TOUR.into(), chapter_id: Some(CH.into()), link: None, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None };
        self.originals().add_tour(draft, saved.info.dir.clone(), 1).unwrap();
        self.s.hold_chapter(TOUR, CH);
        saved.info.dir
    }
    fn keep_media(&self, kind: OriginalKind, item: &str, bytes: &[u8]) {
        let (ext, content_type, site_kind) = match kind {
            OriginalKind::Image => ("png", "image/png", "image"),
            _ => ("mp4", "video/mp4", "clip"),
        };
        let o = self.originals();
        let draft = Draft { server: self.server(), workspace_id: Some(WS.into()), kind, item_id: item.into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some(content_type.into()), width: Some(64), height: Some(48), duration_ms: (kind == OriginalKind::Clip).then_some(2000) };
        o.commit(o.put_bytes(ext, bytes).unwrap(), draft).unwrap();
        self.s.hold(item, site_kind, content_type, b"stamped");
    }
    fn run(&self, running: &Running) -> Summary {
        let o = self.originals();
        let base = self.s.base();
        let place = RunPlace { originals: &o, server: &base, token: TOKEN, temp: self.tmp.path(), codec: None };
        let plan = replace::plan(&place).unwrap();
        replace::run(&place, &plan, running)
    }
}

fn png() -> Vec<u8> {
    crate::publish::share::png_bytes(&image::RgbaImage::from_pixel(64, 48, image::Rgba([1, 2, 3, 255]))).unwrap()
}

/// The steps of the same recording uploaded clean to a plain site, as "Publish tour" sends them.
fn clean_steps() -> Vec<Vec<u8>> {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let plain = stub(platform);
    publish_to(&plain, &state(tmp.path()), false, &Keeping::Off).unwrap();
    plain.requests().into_iter().filter(|r| r.line.starts_with("PUT /api/v1/uploads/")).map(|r| r.body).collect()
}

#[test]
fn one_run_replaces_an_image_a_clip_and_a_tour_and_keeps_the_recording() {
    let w = World::new(plain_site());
    w.keep_media(OriginalKind::Image, IMG, &png());
    w.keep_media(OriginalKind::Clip, CLIP, &(0..300u32).map(|i| (i % 251) as u8).collect::<Vec<_>>());
    let project = w.keep_tour();
    let summary = w.run(&Running::default());
    assert_eq!(summary, Summary { replaced: 3, not: vec![], stopped: None, unpublished: 0 });
    // The tour: the existing update of the listed chapter, clean and unmarked.
    let create: Value = serde_json::from_slice(&w.s.bodies("POST /api/v1/uploads")[0]).unwrap();
    assert_eq!(create["target"], serde_json::json!({ "kind": "replace", "tour_id": TOUR, "chapter_id": CH }));
    assert!(create.get("stamped").is_none(), "{create}");
    let sent = w.s.bodies(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/"));
    assert_eq!(sent, clean_steps(), "the clean pictures went");
    assert!(!w.s.chapter(TOUR, CH).unwrap().stamped);
    assert!(!w.s.item(IMG).unwrap().stamped && !w.s.item(CLIP).unwrap().stamped);
    // The list is empty, the clean files are gone, the recording stays and still opens.
    assert!(w.originals().entries().is_empty());
    let left: Vec<_> = std::fs::read_dir(w.originals().dir()).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("o-")).collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(project.join("project.json").is_file());
    assert!(w.store().load(&w.key()).is_ok(), "the recording is whole");
    // In order, one at a time: the image, the clip, then the tour.
    let lines = w.s.lines();
    let at = |what: &str| lines.iter().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what} in {lines:?}"));
    assert!(at(&format!("{IMG}/replace")) < at(&format!("{CLIP}/replace")) && at(&format!("{CLIP}/replace")) < at("POST /api/v1/uploads"));
}

#[test]
fn a_tour_whose_chapter_is_clean_already_or_gone_is_not_replaced() {
    let w = World::new(plain_site());
    w.keep_tour();
    w.s.book.lock().unwrap().chapters.get_mut(&(TOUR.to_string(), CH.to_string())).unwrap().stamped = false;
    let o = w.originals();
    let base = w.s.base();
    let place = RunPlace { originals: &o, server: &base, token: TOKEN, temp: w.tmp.path(), codec: None };
    let plan = replace::plan(&place).unwrap();
    assert!(plan.replace.is_empty());
    assert_eq!(plan.not.iter().map(|(_, why)| *why).collect::<Vec<_>>(), vec![replace::ALREADY_CLEAN]);
    w.s.book.lock().unwrap().chapters.clear();
    let plan = replace::plan(&place).unwrap();
    assert_eq!(plan.not.iter().map(|(_, why)| *why).collect::<Vec<_>>(), vec![replace::GONE_ON_SITE]);
    assert!(!w.s.lines().iter().any(|l| l.starts_with("POST")));
}

#[test]
fn a_tour_whose_recording_is_gone_cannot_be_replaced() {
    let w = World::new(plain_site());
    let project = w.keep_tour();
    w.store().remove_project(&project).unwrap();
    let o = w.originals();
    let base = w.s.base();
    let plan = replace::plan(&RunPlace { originals: &o, server: &base, token: TOKEN, temp: w.tmp.path(), codec: None }).unwrap();
    assert_eq!(plan.not.iter().map(|(_, why)| *why).collect::<Vec<_>>(), vec![replace::MISSING]);
}

#[test]
fn a_cancel_during_the_tour_aborts_its_upload_and_keeps_entry_and_recording() {
    let running = std::sync::Arc::new(Running::default());
    let r = running.clone();
    let w = World::new(site(64, false, |_, _| crate::publish::direct_testkit::Put::Store, move |req, _, _| {
        if req.line.starts_with(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/1")) {
            r.cancel();
        }
        None::<SAnswer>
    }));
    let project = w.keep_tour();
    let summary = w.run(&running);
    assert_eq!((summary.replaced, summary.stopped.as_deref()), (0, Some(replace::STOPPED)));
    assert!(w.s.lines().contains(&format!("DELETE /api/v1/uploads/{UPLOAD}")), "{:?}", w.s.lines());
    assert!(w.s.chapter(TOUR, CH).unwrap().stamped);
    assert_eq!(w.originals().entries().len(), 1);
    assert!(project.join("project.json").is_file());
}

#[test]
fn a_tour_upload_that_fails_keeps_its_entry_and_recording() {
    let w = World::new(site(64, false, |_, _| crate::publish::direct_testkit::Put::Store, |req, _, _| {
        req.line.ends_with("/commit").then(|| crate::publish::standin::json_answer(500, r#"{"error":"internal","detail":"broken"}"#))
    }));
    let project = w.keep_tour();
    let summary = w.run(&Running::default());
    assert_eq!(summary.replaced, 0);
    assert_eq!(summary.not.len(), 1, "{summary:?}");
    assert_eq!(w.originals().entries().len(), 1);
    assert!(project.join("project.json").is_file());
}
