//! A stamped tour against a stand-in that holds pictures as the real site does: a replace reuses
//! the stored pictures whose SHA-256 it names, and only when its `stamped` equals the chapter's
//! stored mark (platform 0.1.102, src/uploads.ts). The account answer says `stamp_uploads` as the
//! test sets it (or fails), and the create stores the mark only while the workspace is on its trial.
//! Every test keeps its clean originals and saved recordings in a folder of its own.

use super::*;
use crate::originals::{Kind as OriginalKind, Originals, Stamping};
use serde_json::{Value, json};
use std::sync::Mutex;

const UPLOAD: &str = "up_0123456789abcdef01234567";
const ME: &str = "GET /api/v1/me";

/// What the stand-in holds of the one chapter, and how it answers.
struct Held {
    steps: Vec<String>,
    stamped: bool,
    pending_stamped: bool,
    pending: Vec<Option<String>>,
    /// `GET /api/v1/me`'s `stamp_uploads`; None answers 500.
    trial_now: Option<bool>,
    /// The create stores the mark (the workspace is on its trial at that moment).
    stores: bool,
}

fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn holding_site_as(trial_now: Option<bool>, stores: bool) -> (Stub, Arc<Mutex<Held>>) {
    let held = Arc::new(Mutex::new(Held { steps: Vec::new(), stamped: false, pending_stamped: false, pending: Vec::new(), trial_now, stores }));
    let h = held.clone();
    let s = stub(move |req, seen| {
        let l = req.line.as_str();
        let mut held = h.lock().unwrap();
        if l == ME {
            return match held.trial_now {
                Some(t) => reply(200, &json!({ "workspace": "W", "workspace_id": "ws_trial", "stamp_uploads": t }).to_string()),
                None => reply(500, r#"{"error":"internal"}"#),
            };
        }
        if l == "POST /api/v1/uploads" {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let steps = body["manifest"]["steps"].as_array().map_or(0, Vec::len);
            let stamped = body.get("stamped").and_then(Value::as_bool).unwrap_or(false) && held.stores;
            let replace = body["target"]["kind"] == "replace";
            let mut have = Vec::new();
            held.pending = vec![None; steps];
            if replace && stamped == held.stamped {
                for (i, hash) in body["sha256"].as_array().into_iter().flatten().enumerate() {
                    if held.steps.iter().any(|s| Some(s.as_str()) == hash.as_str()) {
                        have.push(i + 1);
                        held.pending[i] = hash.as_str().map(str::to_string);
                    }
                }
            }
            held.pending_stamped = stamped;
            let mut answer = json!({ "upload_id": UPLOAD, "steps": steps, "have": have, "settings": false });
            if body.get("stamped").is_some() {
                answer["stamped"] = json!(stamped);
            }
            return reply(201, &answer.to_string());
        }
        if let Some(rest) = l.strip_prefix(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/")) {
            let n: usize = rest.parse().unwrap();
            held.pending[n - 1] = Some(sha(&req.body));
            return reply(204, "");
        }
        if l.ends_with("/commit") {
            held.steps = held.pending.iter().map(|s| s.clone().unwrap_or_default()).collect();
            held.stamped = held.pending_stamped;
            let replaced = held.steps.len();
            return reply(201, &format!(r#"{{"tour_id":"{TOUR}","chapter_id":"{CH}","steps":{replaced},"publish":"draft"}}"#));
        }
        drop(held);
        platform(req, seen)
    });
    (s, held)
}

fn holding_site(trial_now: bool, stores: bool) -> (Stub, Arc<Mutex<Held>>) {
    holding_site_as(Some(trial_now), stores)
}

/// A test's own folders: the clean originals and, beside them, the saved recordings.
struct Place {
    tmp: tempfile::TempDir,
}

impl Place {
    fn new() -> Place {
        Place { tmp: tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap() }
    }
    fn originals(&self) -> Originals {
        Originals::at(self.tmp.path().join("originals"))
    }
    fn projects(&self) -> PathBuf {
        self.tmp.path().join("projects")
    }
    fn store(&self) -> Store {
        Store::at(self.projects())
    }
    /// A recording, stamped as the window would have it.
    fn state(&self, name: &str, stamp: bool) -> PublishState {
        let root = self.tmp.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let mut st = state(&root);
        st.stamp = stamp.then(|| Stamping { workspace_id: Some("ws_trial".into()) });
        st.originals = Some(self.originals());
        st
    }
    /// "Delete clean copies", as Preferences does it.
    fn delete_clean_copies(&self) -> Result<usize, String> {
        self.originals().delete_all()
    }
    fn project_dir(&self, s: &Stub) -> PathBuf {
        self.store().dir_for(&key_at(s)).unwrap()
    }
}

fn keep(place: &Place) -> Keeping {
    Keeping::In(place.store())
}

fn try_publish(s: &Stub, state: &PublishState, keeping: &Keeping) -> (Result<PublishDone, String>, publish_ui::StampNote, Vec<f32>) {
    let run = Arc::new(Run::default());
    let seen = std::cell::RefCell::new(Vec::new());
    let done = publish_job(state, TITLE, TOUR_TITLE, &s.base, || Ok(TOKEN.to_string()), &Target::New, false, keeping, &run, &|f| seen.borrow_mut().push(f));
    (done, run.stamp_note(), seen.into_inner())
}

fn publish(s: &Stub, state: &PublishState, keeping: &Keeping) -> (PublishDone, publish_ui::StampNote, Vec<f32>) {
    let (done, note, progress) = try_publish(s, state, keeping);
    (done.unwrap(), note, progress)
}

fn update(s: &Stub, state: &PublishState, keeping: &Keeping) -> (PublishDone, publish_ui::StampNote) {
    let run = Arc::new(Run::default());
    let done = update_job(state, TITLE, &EditTarget { tour_id: TOUR.into(), chapter_id: CH.into(), tour_title: TOUR_TITLE.into() }, &s.base, || Ok(TOKEN.to_string()), keeping, &run, &|_| {}).unwrap();
    (done, run.stamp_note())
}

fn step_puts(s: &Stub) -> usize {
    s.lines().iter().filter(|l| l.starts_with(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/"))).count()
}

fn creates(s: &Stub) -> Vec<Value> {
    s.requests().iter().filter(|r| r.line == "POST /api/v1/uploads").map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
}

fn step_bodies(s: &Stub) -> Vec<Vec<u8>> {
    s.requests().into_iter().filter(|r| r.line.starts_with(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/"))).map(|r| r.body).collect()
}

fn result(done: PublishDone, note: publish_ui::StampNote) -> ResultDialog {
    ResultDialog::new(TOUR_TITLE.into(), Before::new_tour(), done).with_stamp(note)
}

#[test]
fn a_stamped_tour_with_keep_off_keeps_its_recording_as_a_saved_recording_and_says_where() {
    let place = Place::new();
    let (s, held) = holding_site(true, true);
    let first = place.state("rec", true);
    let (done, note, progress) = publish(&s, &first, &Keeping::Off);
    assert!(matches!(done.kept, Kept::Saved { .. }), "{:?}", done.kept);
    assert_eq!(s.lines().first().map(String::as_str), Some(ME), "asked once more before the create");
    assert_eq!(creates(&s)[0]["stamped"], json!(true));
    assert!(held.lock().unwrap().stamped);
    assert!(progress.windows(2).all(|w| w[1] >= w[0]), "progress never goes back");
    assert!(note.kept_for_stamp);
    assert_eq!(result(done, note).stamp_lines(), vec![publish_ui::KEPT_FOR_STAMP]);
    assert_eq!(publish_ui::KEPT_FOR_STAMP, "The recording is kept on this computer so the tour can be replaced with a clean copy later. You can remove it under Preferences › Output.");
    // A saved recording like any: shown and counted there, not among the clean copies.
    let dir = place.project_dir(&s);
    assert!(place.store().list().iter().any(|p| p.dir == dir));
    let entry = place.originals().entries().into_iter().next().expect("listed");
    assert_eq!((entry.kind, entry.chapter_id.as_deref(), entry.stored_stamped), (OriginalKind::Tour, Some(CH), true));
    assert_eq!(entry.project.as_deref(), Some(dir.as_path()));
    assert_eq!(place.originals().usage().count, 0, "the clean copies count only images and clips");
    // The same recording again: every step the same file, so all held, and none is sent.
    let sent_first = step_puts(&s);
    update(&s, &first, &Keeping::Off);
    assert_eq!(step_puts(&s), sent_first);
}

#[test]
fn delete_clean_copies_never_removes_a_tour_recording() {
    for keep_on in [false, true] {
        let place = Place::new();
        let (s, _) = holding_site(true, true);
        let keeping = if keep_on { keep(&place) } else { Keeping::Off };
        publish(&s, &place.state("rec", true), &keeping);
        let dir = place.project_dir(&s);
        let n = place.delete_clean_copies();
        assert!(n.is_ok(), "{n:?}");
        assert!(dir.join("project.json").exists(), "keep {keep_on}: the recording stays");
        assert!(place.originals().entries().is_empty(), "keep {keep_on}: the clean copy entry goes");
    }
}

#[test]
fn a_recording_saved_on_purpose_survives_a_stamped_update_and_delete_clean_copies() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", false), &keep(&place));
    let dir = place.project_dir(&s);
    update(&s, &place.state("rec", true), &Keeping::Off);
    assert!(place.delete_clean_copies().is_ok());
    assert!(dir.join("project.json").exists());
    assert!(place.store().list().iter().any(|p| p.dir == dir));
}

#[test]
fn an_unstamped_upload_over_a_listed_chapter_takes_its_entry_off_and_keeps_the_recording() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &keep(&place));
    assert_eq!(place.originals().entries().len(), 1);
    update(&s, &place.state("rec", false), &keep(&place));
    assert!(place.originals().entries().is_empty(), "the listed original would be older than what is online");
    assert!(place.project_dir(&s).join("project.json").exists());
}

#[test]
fn a_project_removed_with_its_tour_leaves_the_list() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    place.store().remove_tour(&s.base, TOUR).unwrap();
    place.originals().usage();
    assert!(place.originals().entries().is_empty(), "the entry is taken off when its project is surely gone");
}

#[test]
fn without_the_windows_yes_no_account_question_is_asked() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", false), &Keeping::Off);
    assert!(!s.lines().iter().any(|l| l == ME));
    assert!(creates(&s)[0].get("stamped").is_none());
}

#[test]
fn an_account_answer_that_fails_or_says_no_sends_the_clean_tour_unmarked() {
    for (trial_now, why) in [(None, "a failure"), (Some(false), "an upgrade")] {
        let place = Place::new();
        let (s, held) = holding_site_as(trial_now, false);
        let (done, note, progress) = publish(&s, &place.state("rec", true), &Keeping::Off);
        assert!(creates(&s)[0].get("stamped").is_none(), "{why}");
        assert!(!held.lock().unwrap().stamped);
        assert!(matches!(done.kept, Kept::Off), "{why}: an unstamped upload with the setting off keeps nothing");
        assert_eq!(note, publish_ui::StampNote::default());
        assert!(progress.windows(2).all(|w| w[1] >= w[0]), "{why}: onward: {progress:?}");
        let (plain, _) = holding_site(false, false);
        publish(&plain, &place.state("rec2", false), &Keeping::Off);
        assert_eq!(step_bodies(&s), step_bodies(&plain), "{why}: the clean steps went");
        assert!(place.originals().entries().is_empty());
        assert!(place.store().list().is_empty(), "{why}: with the setting off, no recording is kept");
    }
}

#[test]
fn the_creates_hashes_are_of_the_files_sent_stamped_or_clean() {
    // Stamped: a clean chapter first, then the stamped update; the marks differ, so every step goes.
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", false), &keep(&place));
    let before = step_puts(&s);
    update(&s, &place.state("rec", true), &keep(&place));
    let sent: Vec<String> = step_bodies(&s)[before..].iter().map(|b| sha(b)).collect();
    let declared: Vec<String> = creates(&s)[1]["sha256"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
    assert_eq!(creates(&s)[1]["stamped"], json!(true));
    assert_eq!(declared, sent);
    // Clean after a no: a stamped chapter first, then an update whose account answer says no.
    let place = Place::new();
    let (s, held) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &keep(&place));
    held.lock().unwrap().trial_now = Some(false);
    let before = step_puts(&s);
    update(&s, &place.state("rec", true), &keep(&place));
    let sent: Vec<String> = step_bodies(&s)[before..].iter().map(|b| sha(b)).collect();
    let declared: Vec<String> = creates(&s)[1]["sha256"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
    assert!(creates(&s)[1].get("stamped").is_none());
    assert_eq!(declared, sent);
}

#[test]
fn the_upgrade_race_is_said_only_when_the_clean_copy_was_kept() {
    let place = Place::new();
    let (s, _) = holding_site(true, false);
    let (done, note, _) = publish(&s, &place.state("rec", true), &keep(&place));
    assert!(!place.originals().entries()[0].stored_stamped, "still listed");
    assert_eq!(result(done, note).stamp_lines(), vec![publish_ui::STAMPED_UNMARKED]);
    // Not kept: only the line that says so.
    let place = Place::new();
    let (s, _) = holding_site(true, false);
    let (done, note, _) = publish(&s, &place.state("rec", true), &Keeping::NoFolder);
    assert_eq!(result(done, note).stamp_lines(), vec![publish_ui::CLEAN_NOT_KEPT]);
}

#[test]
fn a_clean_copy_that_cannot_be_kept_is_said_once_instead_of_the_settings_message() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    let (done, note, _) = publish(&s, &place.state("rec", true), &Keeping::NoFolder);
    assert!(matches!(done.kept, Kept::Failed(_)));
    assert_eq!(result(done, note).stamp_lines(), vec![publish_ui::CLEAN_NOT_KEPT]);
}

#[test]
fn a_stamp_that_cannot_be_drawn_for_another_reason_fails_the_publish_with_nothing_sent() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    let run = Arc::new(Run::default());
    crate::tour::STAMP_BREAKS.with(|b| b.set(true));
    let done = publish_job(&place.state("rec", true), TITLE, TOUR_TITLE, &s.base, || Ok(TOKEN.to_string()), &Target::New, false, &keep(&place), &run, &|_| {});
    crate::tour::STAMP_BREAKS.with(|b| b.set(false));
    assert!(done.is_err(), "{done:?}");
    assert!(creates(&s).is_empty(), "nothing was created");
    assert!(place.originals().entries().is_empty());
    assert!(place.store().list().is_empty(), "no recording was saved");
    let dirs = run.dirs_named();
    assert!(!dirs.is_empty() && dirs.iter().all(|d| !d.exists()), "the temporary folder is gone: {dirs:?}");
}

#[test]
fn a_recording_saved_for_stamping_whose_entry_cannot_be_listed_still_says_where_it_is() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    let st = place.state("rec", true);
    // The list cannot be written: where the originals folder should be there is a file.
    std::fs::write(place.tmp.path().join("originals"), b"not a folder").unwrap();
    let (done, note, _) = publish(&s, &st, &Keeping::Off);
    assert!(matches!(done.kept, Kept::Saved { .. }), "the recording was saved");
    assert!(place.project_dir(&s).join("project.json").exists());
    assert_eq!(result(done, note).stamp_lines(), vec![publish_ui::KEPT_FOR_STAMP]);
}

#[test]
fn steps_too_small_for_the_stamp_with_keep_off_go_clean_and_keep_nothing() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    let mut st = place.state("rec", true);
    st.edit.crop = Some(Bounds::new(pt(35.0, 25.0), pt(65.0, 55.0)));
    let (done, note, _) = publish(&s, &st, &Keeping::Off);
    assert!(creates(&s)[0].get("stamped").is_none());
    assert!(!s.lines().iter().any(|l| l == ME), "nothing stamped, nothing asked");
    assert!(matches!(done.kept, Kept::Off));
    assert_eq!(note, publish_ui::StampNote::default());
    assert!(place.store().list().is_empty());
    assert!(place.originals().entries().is_empty());
}

#[test]
fn the_saved_project_is_the_same_with_stamping_on_and_off() {
    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                out.extend(walk(&e.path()));
            } else {
                out.push(e.path());
            }
        }
        out
    }
    let files = |dir: &Path| {
        let mut out: Vec<(String, String)> = Vec::new();
        for e in walk(dir) {
            let rel = e.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
            let bytes = std::fs::read(&e).unwrap();
            let hash = if rel == "project.json" {
                let mut v: Value = serde_json::from_slice(&bytes).unwrap();
                v.as_object_mut().unwrap().remove("saved_at");
                sha(v.to_string().as_bytes())
            } else {
                sha(&bytes)
            };
            out.push((rel, hash));
        }
        out.sort();
        out
    };
    let (s, _) = holding_site(true, true);
    let (on, off) = (Place::new(), Place::new());
    publish(&s, &on.state("rec", true), &keep(&on));
    publish(&s, &off.state("rec", false), &keep(&off));
    assert_eq!(files(&on.project_dir(&s)), files(&off.project_dir(&s)));
}

#[test]
fn a_paid_workspace_stores_no_mark() {
    let place = Place::new();
    let (s, held) = holding_site(true, false);
    publish(&s, &place.state("rec", true), &keep(&place));
    assert!(!held.lock().unwrap().stamped);
    assert!(!place.originals().entries()[0].stored_stamped);
}
