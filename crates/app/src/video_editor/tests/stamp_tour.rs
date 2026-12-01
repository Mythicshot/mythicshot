//! A stamped tour against a stand-in that holds pictures as the real site does: a replace reuses
//! the stored pictures whose SHA-256 it names, and only when its `stamped` equals the chapter's
//! stored mark (platform 0.1.102, src/uploads.ts).

use super::*;
use crate::originals::{Kind as OriginalKind, Originals, Stamping};
use serde_json::{Value, json};
use std::sync::Mutex;

const UPLOAD: &str = "up_0123456789abcdef01234567";

/// What the stand-in holds of the one chapter: the hash of each step as stored, and its mark.
#[derive(Default)]
struct Held {
    steps: Vec<String>,
    stamped: bool,
    /// The create in progress: its hashes (a replace's) and its mark.
    pending_stamped: bool,
    pending: Vec<Option<String>>,
}

fn sha(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The stand-in: `trial` says whether the workspace's pages show the stamp (the mark is stored then).
fn holding_site(trial: bool) -> (Stub, Arc<Mutex<Held>>) {
    let held = Arc::new(Mutex::new(Held::default()));
    let h = held.clone();
    let s = stub(move |req, seen| {
        let l = req.line.as_str();
        let mut held = h.lock().unwrap();
        if l == "POST /api/v1/uploads" {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let steps = body["manifest"]["steps"].as_array().map_or(0, Vec::len);
            let stamped = body.get("stamped").and_then(Value::as_bool).unwrap_or(false) && trial;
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

fn trial() -> Option<Stamping> {
    Some(Stamping { workspace_id: Some("ws_trial".into()) })
}

fn step_puts(s: &Stub) -> usize {
    s.lines().iter().filter(|l| l.starts_with(&format!("PUT /api/v1/uploads/{UPLOAD}/steps/"))).count()
}

fn creates(s: &Stub) -> Vec<Value> {
    s.requests().iter().filter(|r| r.line == "POST /api/v1/uploads").map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
}

fn update(s: &Stub, state: &PublishState, store: &Store) -> PublishDone {
    update_job(state, TITLE, &EditTarget { tour_id: TOUR.into(), chapter_id: CH.into(), tour_title: TOUR_TITLE.into() }, &s.base, || Ok(TOKEN.to_string()), &Keeping::In(store.clone()), &Arc::new(Run::default()), &|_| {}).unwrap()
}

#[test]
fn a_stamped_tour_is_kept_with_the_setting_off_and_its_unchanged_steps_are_held_on_update() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, held) = holding_site(true);
    let mut first = state(tmp.path());
    first.stamp = trial();
    // "Keep recordings" off: the stamped upload keeps its project all the same.
    let done = publish_to(&s, &first, false, &Keeping::Off).unwrap();
    assert!(matches!(done.kept, Kept::Saved { .. }), "{:?}", done.kept);
    assert_eq!(creates(&s)[0]["stamped"], json!(true));
    assert!(held.lock().unwrap().stamped, "the site stored the mark");
    let sent_first = step_puts(&s);
    assert!(sent_first > 0);
    // The project is the clean original, listed with the tour and kept only for this upload.
    let key = key_at(&s);
    let store = Store::at(Store::default_root().unwrap());
    let dir = store.dir_for(&key).unwrap();
    assert!(dir.join("project.json").exists());
    let entry = Originals::here().unwrap().entries().into_iter().find(|e| e.server == key.server && e.item_id == TOUR).expect("the tour is listed");
    assert_eq!((entry.kind, entry.chapter_id.as_deref(), entry.stored_stamped, entry.project_only_for_this), (OriginalKind::Tour, Some(CH), true, true));
    assert_eq!(entry.project.as_deref(), Some(dir.as_path()));
    // An update of the same recording, stamped again: every step is the same file, so all are held.
    update(&s, &first, &store);
    assert_eq!(step_puts(&s), sent_first, "no step is sent again");
    let c = creates(&s);
    assert_eq!(c[1]["stamped"], json!(true));
    assert_eq!(c[1]["target"]["kind"], "replace");
    // The same recording uploaded clean over it: the mark differs, so the site reuses nothing.
    std::fs::create_dir_all(tmp.path().join("again")).unwrap();
    let clean = PublishState { stamp: None, ..state(tmp.path().join("again").as_path()) };
    update(&s, &clean, &store);
    assert!(creates(&s)[2].get("stamped").is_none());
    assert_eq!(step_puts(&s), 2 * sent_first, "every step went again, clean");
    assert!(!held.lock().unwrap().stamped);
}

#[test]
fn a_paid_workspace_stores_no_mark_and_an_unstamped_publish_sends_none() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, held) = holding_site(false);
    let mut st = state(tmp.path());
    st.stamp = trial();
    let store = store_in(tmp.path());
    publish_to(&s, &st, false, &Keeping::In(store.clone())).unwrap();
    assert!(!held.lock().unwrap().stamped);
    let key = key_at(&s);
    let entry = Originals::here().unwrap().entries().into_iter().find(|e| e.server == key.server && e.item_id == TOUR).expect("listed");
    assert!(!entry.stored_stamped && !entry.project_only_for_this, "kept as a saved recording anyway");
    // Without stamping: no field, and nothing listed for that site.
    let (plain, _) = holding_site(true);
    std::fs::create_dir_all(tmp.path().join("p")).unwrap();
    publish_to(&plain, &state(tmp.path().join("p").as_path()), false, &Keeping::In(store_in(&tmp.path().join("p")))).unwrap();
    assert!(creates(&plain)[0].get("stamped").is_none());
    let k = key_at(&plain);
    assert!(Originals::here().unwrap().entries().iter().all(|e| e.server != k.server));
}
