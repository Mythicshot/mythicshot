//! A stamped tour against a stand-in that holds pictures as the real site does: a replace reuses
//! the stored pictures whose SHA-256 it names, and only when its `stamped` equals the chapter's
//! stored mark (platform 0.1.102, src/uploads.ts). The account answer says `stamp_uploads` as the
//! test sets it, and the create stores the mark only while the workspace is on its trial.
//! Every test keeps its clean originals and saved recordings in a folder of its own.

use super::*;
use crate::originals::{Kind as OriginalKind, Originals, Stamping};
use serde_json::{Value, json};
use std::sync::Mutex;

const UPLOAD: &str = "up_0123456789abcdef01234567";

/// What the stand-in holds of the one chapter, and how it answers.
struct Held {
    steps: Vec<String>,
    stamped: bool,
    pending_stamped: bool,
    pending: Vec<Option<String>>,
    /// `GET /api/v1/me`'s `stamp_uploads`.
    trial_now: bool,
    /// The create stores the mark (the workspace is on its trial at that moment).
    stores: bool,
}

fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn holding_site(trial_now: bool, stores: bool) -> (Stub, Arc<Mutex<Held>>) {
    let held = Arc::new(Mutex::new(Held { steps: Vec::new(), stamped: false, pending_stamped: false, pending: Vec::new(), trial_now, stores }));
    let h = held.clone();
    let s = stub(move |req, seen| {
        let l = req.line.as_str();
        let mut held = h.lock().unwrap();
        if l == "GET /api/v1/me" {
            return reply(200, &json!({ "workspace": "W", "workspace_id": "ws_trial", "stamp_uploads": held.trial_now }).to_string());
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
    /// "Delete clean copies", as Preferences does it, through the store's own removal.
    fn delete_clean_copies(&self) -> Result<usize, String> {
        let store = self.store();
        self.originals().delete_all(Some(&self.projects()), &|dir| store.remove_project(dir).is_ok())
    }
    fn project_dir(&self, s: &Stub) -> PathBuf {
        self.store().dir_for(&key_at(s)).unwrap()
    }
}

fn keep(place: &Place) -> Keeping {
    Keeping::In(place.store())
}

fn publish(s: &Stub, state: &PublishState, keeping: &Keeping) -> (PublishDone, publish_ui::StampNote, Vec<f32>) {
    let run = Arc::new(Run::default());
    let seen = std::cell::RefCell::new(Vec::new());
    let done = publish_job(state, TITLE, TOUR_TITLE, &s.base, || Ok(TOKEN.to_string()), &Target::New, false, keeping, &run, &|f| seen.borrow_mut().push(f)).unwrap();
    (done, run.stamp_note(), seen.into_inner())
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

#[test]
fn a_stamped_tour_with_keep_off_is_kept_only_for_this_said_so_and_its_unchanged_steps_are_held() {
    let place = Place::new();
    let (s, held) = holding_site(true, true);
    let first = place.state("rec", true);
    let (done, note, progress) = publish(&s, &first, &Keeping::Off);
    assert!(matches!(done.kept, Kept::Saved { .. }), "{:?}", done.kept);
    assert_eq!(s.lines().first().map(String::as_str), Some("GET /api/v1/me"), "asked once more before the create");
    assert_eq!(creates(&s)[0]["stamped"], json!(true));
    assert!(held.lock().unwrap().stamped);
    assert!(progress.windows(2).all(|w| w[1] >= w[0]), "progress never goes back");
    // Kept only for this, and the result says so once.
    assert_eq!(note, publish_ui::StampNote { kept_for_stamp: true, clean_not_kept: false, unmarked: false });
    let dir = place.project_dir(&s);
    let entry = place.originals().entries().into_iter().next().expect("listed");
    assert_eq!((entry.kind, entry.chapter_id.as_deref(), entry.stored_stamped, entry.project_only_for_this), (OriginalKind::Tour, Some(CH), true, true));
    assert_eq!(entry.project.as_deref(), Some(dir.as_path()));
    let usage = place.originals().usage();
    assert_eq!((usage.count, usage.recordings), (1, 1));
    // The same recording again: every step the same file, so all held, and none is sent.
    let sent_first = step_puts(&s);
    update(&s, &first, &Keeping::Off);
    assert_eq!(step_puts(&s), sent_first);
    // That update found the project there: it is not kept only for this any more, and stays.
    assert_eq!(place.delete_clean_copies(), Ok(0));
    assert!(dir.exists());
}

#[test]
fn delete_clean_copies_removes_a_recording_kept_only_for_its_stamped_upload() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    let dir = place.project_dir(&s);
    assert_eq!(place.delete_clean_copies(), Ok(1));
    assert!(!dir.exists());
    assert!(place.originals().entries().is_empty());
}

#[test]
fn a_recording_saved_on_purpose_survives_a_stamped_update_and_delete_clean_copies() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    // 1. Saved with "keep recordings" on.
    publish(&s, &place.state("rec", false), &keep(&place));
    let dir = place.project_dir(&s);
    assert!(dir.join("project.json").exists());
    // 2. The setting turned off, then 3. a stamped update on a trial.
    let (_, note) = update(&s, &place.state("rec", true), &Keeping::Off);
    assert!(!note.kept_for_stamp, "the recording was there before: not kept only for this");
    let entry = place.originals().entries().into_iter().next().expect("listed as the clean original");
    assert!(!entry.project_only_for_this);
    // 4. Delete clean copies: the recording is still there.
    assert_eq!(place.delete_clean_copies(), Ok(0));
    assert!(dir.join("project.json").exists());
    assert!(place.store().list().iter().any(|p| p.dir == dir));
}

#[test]
fn keeping_a_flagged_recording_by_the_users_own_doing_takes_the_mark_off() {
    // An upload of it with the setting on, unstamped.
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    assert!(place.originals().entries()[0].project_only_for_this);
    update(&s, &place.state("rec", false), &keep(&place));
    assert!(!place.originals().entries()[0].project_only_for_this);
    assert_eq!(place.delete_clean_copies(), Ok(0));
    assert!(place.project_dir(&s).exists());
    // "Keep recordings" turned on while it is listed.
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    place.originals().unflag_all().unwrap();
    assert_eq!(place.delete_clean_copies(), Ok(0));
    assert!(place.project_dir(&s).exists());
    // A stamped update with the setting on keeps it the user's too.
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    update(&s, &place.state("rec", true), &keep(&place));
    assert!(!place.originals().entries()[0].project_only_for_this);
}

#[test]
fn a_project_removed_with_its_tour_leaves_the_list() {
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    publish(&s, &place.state("rec", true), &Keeping::Off);
    assert_eq!(place.originals().usage().count, 1);
    // The tour deleted on the Tours page: its saved recordings go with it.
    place.store().remove_tour(&s.base, TOUR).unwrap();
    assert_eq!(place.originals().usage(), crate::originals::Usage::default());
    assert!(place.originals().entries().is_empty(), "the entry is taken off when its project is gone");
}

#[test]
fn a_workspace_that_upgraded_before_the_create_sends_the_clean_tour_unmarked() {
    let place = Place::new();
    let (s, held) = holding_site(false, false);
    let (done, note, progress) = publish(&s, &place.state("rec", true), &Keeping::Off);
    assert!(creates(&s)[0].get("stamped").is_none());
    assert!(!held.lock().unwrap().stamped);
    assert!(matches!(done.kept, Kept::Off), "an unstamped upload with the setting off keeps nothing");
    assert_eq!(note, publish_ui::StampNote::default());
    assert!(progress.windows(2).all(|w| w[1] >= w[0]), "the clean bundle written again reports onward: {progress:?}");
    // The steps that went are the clean ones: the same files an unstamped publish sends.
    let (plain, _) = holding_site(false, false);
    publish(&plain, &place.state("rec2", false), &Keeping::Off);
    assert_eq!(step_bodies(&s), step_bodies(&plain));
}

#[test]
fn the_upgrade_race_is_said_once_and_the_clean_copy_is_still_listed() {
    let place = Place::new();
    let (s, _) = holding_site(true, false);
    let (done, note, _) = publish(&s, &place.state("rec", true), &keep(&place));
    assert!(note.unmarked && !note.clean_not_kept);
    let entry = place.originals().entries().into_iter().next().expect("still listed");
    assert!(!entry.stored_stamped);
    let screen = ResultDialog::new(TOUR_TITLE.into(), Before::new_tour(), done).with_stamp(note);
    assert_eq!(screen.stamp_lines(), vec![publish_ui::STAMPED_UNMARKED]);
}

#[test]
fn a_clean_copy_that_cannot_be_kept_is_said_once_instead_of_the_settings_message() {
    // No folder for saved recordings: the stamped tour's project cannot be kept.
    let place = Place::new();
    let (s, _) = holding_site(true, true);
    let (done, note, _) = publish(&s, &place.state("rec", true), &Keeping::NoFolder);
    assert!(matches!(done.kept, Kept::Failed(_)));
    assert!(note.clean_not_kept);
    let screen = ResultDialog::new(TOUR_TITLE.into(), Before::new_tour(), done).with_stamp(note);
    assert_eq!(screen.stamp_lines(), vec![publish_ui::CLEAN_NOT_KEPT]);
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
                // When it was saved differs, and nothing else.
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
