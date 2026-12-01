//! A tour's step pictures sent straight to storage, for a new tour and for "Update tour" (a
//! replace with `have`), against a stand-in site and a stand-in storage on 127.0.0.1. The logo
//! always goes through the site; one upload may mix both ways; the chapter that ends up on the
//! site always holds exactly the bundle's pictures. Storage is given up for the rest of an upload
//! at the first step that does not make it there, and a tour never waits for the site.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::direct_testkit::{Kit, PATH_MARKER, Put, QUERY_MARKER, address_to, assert_clean};
use super::standin::{Answer, Seen, Standin, closed_port, json_answer, retry_answer, standin};
use super::tests::TOKEN;
use super::{Client, Published, Target, Timeouts};

const UP: &str = "up_0123456789abcdef01234567";
const TOUR: &str = "tour_aaaaaaaaaaaaaaaaaaaaaaaa";
const CH: &str = "ch_0123456789abcdef01234567";
const CREATE: &str = "POST /api/v1/uploads";
const CAPS: &str = "GET /api/v1/uploads/direct";
const LOGO: &str = "PUT /api/v1/uploads/up_0123456789abcdef01234567/logo";
const COMMIT: &str = "POST /api/v1/uploads/up_0123456789abcdef01234567/commit";
const ABORT: &str = "DELETE /api/v1/uploads/up_0123456789abcdef01234567";
const ON: &str = r#"{"media":true,"steps":true}"#;

fn step(n: usize) -> String {
    format!("PUT /api/v1/uploads/{UP}/steps/{n}")
}
fn address(n: usize) -> String {
    format!("POST /api/v1/uploads/{UP}/steps/{n}/address")
}
fn landed(n: usize) -> String {
    format!("POST /api/v1/uploads/{UP}/steps/{n}/landed")
}
fn s(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| l.to_string()).collect()
}

/// Step `n`'s picture: a PNG's first bytes and bytes of its own, so the order shows.
fn picture(n: usize) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend(format!("step {n} of the tour").bytes());
    data
}

const LOGO_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nthe logo";

/// A bundle folder with `steps` pictures of their own, and a logo when `logo` is set.
fn bundle(steps: usize, logo: bool) -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let mut list = Vec::new();
    for n in 1..=steps {
        let name = format!("step-{n:03}.png");
        std::fs::write(dir.path().join(&name), picture(n)).unwrap();
        list.push(json!({ "image": name, "width": 10, "height": 10, "bytes": picture(n).len() }));
    }
    let cover = if logo {
        std::fs::write(dir.path().join("logo.png"), LOGO_BYTES).unwrap();
        json!({ "title": "Hi", "body": "", "button": "Start", "logo": "logo.png" })
    } else {
        json!({ "title": "Hi", "body": "", "button": "Start", "logo": null })
    };
    let manifest = json!({ "version": 3, "title": "Demo", "steps": list, "cover": cover });
    std::fs::write(dir.path().join("tour.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    dir
}

/// What the stand-in site holds: the stored steps, and steps whose classic send is under way
/// (a claim: their address request is `busy`, as the real site answers).
#[derive(Default)]
struct Held {
    steps: BTreeMap<usize, Vec<u8>>,
    claims: BTreeSet<usize>,
    /// How many times each step was written, either way.
    writes: BTreeMap<usize, usize>,
}

impl Held {
    fn store(&mut self, n: usize, bytes: Vec<u8>) {
        self.steps.insert(n, bytes);
        *self.writes.entry(n).or_default() += 1;
    }
}

type Over = dyn Fn(&Seen, usize, &Kit, &Mutex<Held>) -> Option<Answer> + Send + Sync;

/// The stand-in site and its storage. `have` is what a replace's create answers it holds already
/// (None: a new tour), `caps` the answer to the capability (None: 404).
struct World {
    site: Standin,
    kit: Arc<Kit>,
    held: Arc<Mutex<Held>>,
    logo: Arc<Mutex<Option<Vec<u8>>>>,
}

impl World {
    fn new(count: usize, have: Option<Vec<usize>>, caps: Option<&'static str>, put: impl Fn(usize, usize) -> Put + Send + Sync + 'static, over: impl Fn(&Seen, usize, &Kit, &Mutex<Held>) -> Option<Answer> + Send + Sync + 'static) -> World {
        let over: Box<Over> = Box::new(over);
        let kit = Arc::new(Kit::new(put));
        let held: Arc<Mutex<Held>> = Arc::default();
        let logo: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
        // A replace's steps the site holds already are those of the bundle.
        for n in have.iter().flatten() {
            held.lock().unwrap().steps.insert(*n, picture(*n));
        }
        let (kit2, held2, logo2) = (kit.clone(), held.clone(), logo.clone());
        let replace = have.is_some();
        let site = standin(move |req, same| {
            if let Some(answer) = over(req, same, &kit2, &held2) {
                return answer;
            }
            let l = req.line.as_str();
            let n_of = |rest: &str| rest.split('/').next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX);
            let steps_prefix = format!("/api/v1/uploads/{UP}/steps/");
            if l == CREATE {
                let mut answer = json!({ "upload_id": UP, "steps": count });
                if let Some(have) = &have {
                    answer["have"] = json!(have);
                    answer["settings"] = json!(false);
                }
                json_answer(201, &answer.to_string())
            } else if l == CAPS {
                match caps {
                    Some(body) => json_answer(200, body),
                    None => json_answer(404, r#"{"error":"not_found"}"#),
                }
            } else if let Some(rest) = l.strip_prefix(&format!("POST {steps_prefix}")) {
                let n = n_of(rest);
                if !(1..=count).contains(&n) {
                    return json_answer(404, r#"{"error":"not_found","detail":"no such step"}"#);
                }
                let mut h = held2.lock().unwrap();
                if h.steps.contains_key(&n) {
                    return json_answer(409, &format!(r#"{{"error":"part_held","detail":"step {n} is stored already"}}"#));
                }
                if h.claims.contains(&n) {
                    return retry_answer(429, r#"{"error":"busy","detail":"this step is being sent through the server"}"#, 30);
                }
                if rest.ends_with("/address") {
                    kit2.issue(n, &req.body, picture(n).len(), "image/png", "bad_image")
                } else {
                    match kit2.landed(n, &req.body) {
                        Ok(bytes) => {
                            h.store(n, bytes);
                            json_answer(204, "")
                        }
                        Err(answer) => answer,
                    }
                }
            } else if let Some(rest) = l.strip_prefix(&format!("PUT {steps_prefix}")) {
                let n = n_of(rest);
                let mut h = held2.lock().unwrap();
                if h.steps.contains_key(&n) {
                    return json_answer(409, &format!(r#"{{"error":"already_sent","detail":"step {n} was already sent"}}"#));
                }
                h.claims.remove(&n);
                h.store(n, req.body.clone());
                json_answer(204, "")
            } else if l == LOGO {
                *logo2.lock().unwrap() = Some(req.body.clone());
                json_answer(204, "")
            } else if l == COMMIT {
                if (1..=count).all(|n| held2.lock().unwrap().steps.contains_key(&n)) {
                    let mut answer = json!({ "tour_id": TOUR, "chapter_id": CH, "steps": count });
                    if replace {
                        answer["publish"] = json!("ready");
                    }
                    json_answer(201, &answer.to_string())
                } else {
                    json_answer(409, r#"{"error":"incomplete","detail":"steps are missing"}"#)
                }
            } else if l == ABORT {
                json_answer(204, "")
            } else {
                json_answer(404, r#"{"error":"not_found","detail":"no such upload"}"#)
            }
        });
        World { site, kit, held, logo }
    }

    fn lines(&self) -> Vec<String> {
        self.site.lines()
    }

    /// Whether the site holds exactly the bundle's pictures, step by step.
    fn holds_the_bundle(&self, count: usize) -> bool {
        let h = self.held.lock().unwrap();
        h.steps.len() == count && (1..=count).all(|n| h.steps.get(&n) == Some(&picture(n)))
    }
}

fn none(_: &Seen, _: usize, _: &Kit, _: &Mutex<Held>) -> Option<Answer> {
    None
}

fn always(_: usize, _: usize) -> Put {
    Put::Store
}

fn new_tour() -> Target {
    Target::New
}

fn update() -> Target {
    Target::Replace { tour_id: TOUR.into(), chapter_id: CH.into() }
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(2) }
}

struct Run {
    result: Result<Published, String>,
    progress: Vec<f32>,
}

fn run_with(w: &World, steps: usize, logo: bool, target: &Target, timeouts: Timeouts, mut go: impl FnMut(f32) -> bool) -> Run {
    let dir = bundle(steps, logo);
    let client = Client::new(&w.site.base(), TOKEN, timeouts).unwrap();
    let mut progress = Vec::new();
    let result = client.upload_bundle(dir.path(), target, |p| {
        progress.push(p);
        go(p)
    });
    Run { result, progress }
}

fn run(w: &World, steps: usize, logo: bool, target: &Target) -> Run {
    run_with(w, steps, logo, target, short(), |_| true)
}

fn ok(r: &Run) {
    assert!(r.result.is_ok(), "{:?}", r.result);
}

/// Today's progress for three steps, a logo and the commit: before each request after the create.
fn today() -> Vec<f32> {
    [0.0].into_iter().chain((1..=5).map(|i| i as f32 / 6.0)).chain([1.0]).collect()
}

// ---- An older site, or one with direct uploads off ----

#[test]
fn an_older_site_sees_todays_requests_and_one_question_more() {
    for caps in [None, Some(r#"{"media":true,"steps":false}"#), Some("[]")] {
        let w = World::new(3, None, caps, always, none);
        let r = run(&w, 3, true, &new_tour());
        ok(&r);
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &step(1), &step(2), &step(3), LOGO, COMMIT]), "{caps:?}");
        assert!(w.holds_the_bundle(3));
        assert!(w.kit.storage_requests().is_empty());
        assert_eq!(r.progress, today(), "progress as today");
    }
}

#[test]
fn an_update_on_an_older_site_sees_todays_requests_and_one_question_more() {
    let w = World::new(3, Some(vec![2]), None, always, none);
    ok(&run(&w, 3, true, &update()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &step(1), &step(3), COMMIT]));
    assert!(w.holds_the_bundle(3));
}

#[test]
fn an_update_with_every_step_held_asks_nothing_more() {
    let w = World::new(2, Some(vec![1, 2]), Some(ON), always, none);
    ok(&run(&w, 2, false, &update()));
    assert_eq!(w.lines(), s(&[CREATE, COMMIT]));
}

#[test]
fn a_site_slow_to_say_whether_it_takes_uploads_straight_to_storage_costs_five_seconds_at_most() {
    let w = World::new(2, None, Some(ON), always, |req, _, _, _| (req.line == CAPS).then_some(Answer::Hang));
    let started = Instant::now();
    ok(&run_with(&w, 2, false, &new_tour(), Timeouts { connect: Duration::from_secs(10), request: Duration::from_secs(30) }, |_| true));
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &step(1), &step(2), COMMIT]));
}

// ---- All straight to storage ----

#[test]
fn a_new_tours_steps_go_straight_to_storage_and_the_logo_through_the_site() {
    let w = World::new(3, None, Some(ON), always, none);
    let r = run(&w, 3, true, &new_tour());
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &address(2), &landed(2), &address(3), &landed(3), LOGO, COMMIT]));
    assert_eq!(w.kit.puts(), vec![1, 2, 3]);
    assert!(w.holds_the_bundle(3));
    assert_eq!(w.logo.lock().unwrap().as_deref(), Some(LOGO_BYTES));
    for req in w.kit.storage_requests() {
        assert!(req.header("authorization").is_none() && req.header("cookie").is_none(), "{req:?}");
    }
    let body: Value = serde_json::from_slice(&w.site.seen().into_iter().find(|r| r.line == address(2)).unwrap().body).unwrap();
    assert_eq!(body, json!({ "bytes": picture(2).len(), "sha256": super::storage::PartChecksum::of(&picture(2)).hex() }));
    // Each step's share is reported before it, and nothing past it until it is done.
    let mut shown = r.progress.clone();
    shown.dedup();
    assert_eq!(shown, today(), "{:?}", r.progress);
}

#[test]
fn an_update_sends_only_what_the_site_lacks_and_may_mix_both_ways() {
    // Step 3's storage refuses it: it goes through the site, step 1 went to storage.
    let w = World::new(3, Some(vec![2]), Some(ON), |n, _| if n == 3 { Put::Refuse(403) } else { Put::Store }, none);
    let r = run(&w, 3, true, &update());
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &address(3), &step(3), COMMIT]));
    assert!(w.holds_the_bundle(3));
    assert_eq!(r.result.unwrap().publish, Some(super::PublishAdvice::Ready));
}

// ---- Storage down or failing: given up at the first step ----

#[test]
fn storage_down_from_the_first_step_sends_the_rest_through_the_site() {
    let closed = closed_port();
    let port = closed.port;
    let w = World::new(3, None, Some(ON), always, move |req, _, _, _| req.line.ends_with("/address").then(|| address_to(port, &req.body, "image/png")));
    // Time enough for a refused connection to be said as one (Windows takes about two seconds).
    ok(&run_with(&w, 3, false, &new_tour(), Timeouts { connect: Duration::from_secs(10), request: Duration::from_secs(10) }, |_| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &step(1), &step(2), &step(3), COMMIT]));
    assert!(w.holds_the_bundle(3));
}

#[test]
fn a_storage_answering_500_to_every_put_sends_only_the_first_step_twice() {
    let w = World::new(3, None, Some(ON), |_, _| Put::Refuse(500), none);
    ok(&run(&w, 3, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), &step(3), COMMIT]));
    assert_eq!(w.kit.puts(), vec![1]);
    assert!(w.holds_the_bundle(3));
}

#[test]
fn a_storage_that_stalls_on_every_step_costs_one_timeout() {
    let w = World::new(3, None, Some(ON), |_, _| Put::Hang, none);
    ok(&run_with(&w, 3, false, &new_tour(), Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(1) }, |_| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), &step(3), COMMIT]));
    assert!(w.holds_the_bundle(3));
}

#[test]
fn an_address_the_storage_refuses_is_not_asked_for_again() {
    let w = World::new(2, None, Some(ON), |_, _| Put::Refuse(403), none);
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
}

#[test]
fn a_timeout_where_the_step_did_land_or_did_not() {
    let w = World::new(2, None, Some(ON), |n, _| if n == 1 { Put::HangStored } else { Put::Store }, none);
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &address(2), &landed(2), COMMIT]));
    assert!(w.holds_the_bundle(2));

    let w = World::new(2, None, Some(ON), |n, _| if n == 1 { Put::Hang } else { Put::Store }, none);
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
}

// ---- The site's answers ----

#[test]
fn a_step_the_site_holds_already_is_not_sent() {
    let w = World::new(3, None, Some(ON), always, |req, _, _, held| {
        if req.line == address(2) {
            held.lock().unwrap().store(2, picture(2));
        }
        None
    });
    ok(&run(&w, 3, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &address(2), &address(3), &landed(3), COMMIT]));
    assert_eq!(w.kit.puts(), vec![1, 3]);
    assert!(w.holds_the_bundle(3));
}

#[test]
fn direct_unavailable_midway_sends_the_rest_through_the_site() {
    let w = World::new(3, None, Some(ON), always, |req, _, _, _| (req.line == address(2)).then(|| json_answer(409, r#"{"error":"direct_unavailable"}"#)));
    ok(&run(&w, 3, true, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &address(2), &step(2), &step(3), LOGO, COMMIT]));
    assert!(w.holds_the_bundle(3));
}

#[test]
fn a_tour_never_waits_for_the_site_and_gives_storage_up() {
    for (code, error) in [(429, "busy"), (503, "try_later"), (429, "address_limit")] {
        let w = World::new(2, None, Some(ON), always, move |req, _, _, _| (req.line == address(1)).then(|| retry_answer(code, &format!(r#"{{"error":"{error}"}}"#), 5)));
        ok(&run(&w, 2, false, &new_tour()));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &step(1), &step(2), COMMIT]), "{error}");
        assert!(w.holds_the_bundle(2));
    }
    // A classic send of step 1 under way: the site answers busy for it.
    let w = World::new(2, None, Some(ON), always, |req, _, _, held| {
        if req.line == CAPS {
            held.lock().unwrap().claims.insert(1);
        }
        None
    });
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
    // A report that is being checked: the step goes through the site.
    let w = World::new(2, None, Some(ON), always, |req, _, _, _| (req.line == landed(1)).then(|| retry_answer(409, r#"{"error":"checking"}"#, 2)));
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
}

#[test]
fn an_address_answer_that_cannot_be_read_sends_the_rest_through_the_site() {
    let bad = [
        json!({ "address_id": "put_000000000000000000000000", "url": format!("ftp://x/{PATH_MARKER}?{QUERY_MARKER}"), "headers": {}, "expires_at": 1 }).to_string(),
        json!({ "url": format!("https://x/{PATH_MARKER}"), "headers": {}, "expires_at": 1 }).to_string(),
        "not json".to_string(),
    ];
    for body in bad {
        let b = body.clone();
        let w = World::new(3, None, Some(ON), always, move |req, _, _, _| (req.line == address(1)).then(|| json_answer(200, &b)));
        ok(&run(&w, 3, false, &new_tour()));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &step(1), &step(2), &step(3), COMMIT]), "{body}");
        assert!(w.kit.storage_requests().is_empty());
        assert!(w.holds_the_bundle(3));
    }
}

#[test]
fn every_report_that_does_not_confirm_the_step_sends_it_and_the_rest_through_the_site() {
    let refusals = [(409, "superseded"), (404, "no_address"), (400, "labelled"), (400, "bad_image"), (404, "not_found"), (400, "bad_checksum"), (409, "direct_unavailable")];
    let unknown = [(502, ""), (500, "boom"), (409, "something_new")];
    for (code, error) in refusals.into_iter().chain(unknown) {
        let w = World::new(2, None, Some(ON), always, move |req, _, _, _| (req.line == landed(1)).then(|| json_answer(code, &format!(r#"{{"error":"{error}"}}"#))));
        ok(&run(&w, 2, false, &new_tour()));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), COMMIT]), "{code} {error}");
        assert!(w.holds_the_bundle(2));
    }
}

#[test]
fn a_report_the_site_took_but_answered_502_finishes_with_the_step_written_once() {
    let w = World::new(2, None, Some(ON), always, |req, _, kit, held| {
        if req.line == landed(1) {
            if let Ok(bytes) = kit.landed(1, &req.body) {
                held.lock().unwrap().store(1, bytes);
            }
            return Some(json_answer(502, ""));
        }
        None
    });
    let r = run(&w, 2, false, &new_tour());
    ok(&r);
    // Through the site, whose "already sent" means it is done; storage given up for step 2.
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
    assert_eq!(w.held.lock().unwrap().writes.get(&1), Some(&1), "step 1 written once");
}

#[test]
fn a_report_without_an_answer_after_the_site_took_the_step_is_not_doubled() {
    let w = World::new(2, None, Some(ON), always, |req, _, kit, held| {
        if req.line == landed(1) {
            if let Ok(bytes) = kit.landed(1, &req.body) {
                held.lock().unwrap().store(1, bytes);
            }
            return Some(Answer::Drop);
        }
        None
    });
    ok(&run(&w, 2, false, &new_tour()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), &landed(1), &step(1), &step(2), COMMIT]));
    assert!(w.holds_the_bundle(2));
    assert_eq!(w.held.lock().unwrap().writes.get(&1), Some(&1));
}

#[test]
fn an_already_sent_after_a_report_that_refused_the_step_is_still_an_error() {
    // The report says not_landed, so the classic send is strict about "already sent".
    let w = World::new(1, None, Some(ON), |_, _| Put::Hang, |req, _, _, _| (req.line == step(1)).then(|| json_answer(409, r#"{"error":"already_sent","detail":"step 1 was already sent"}"#)));
    let r = run(&w, 1, false, &new_tour());
    assert!(r.result.as_ref().is_err_and(|e| e.contains("Could not send step 1")), "{:?}", r.result);
}

// ---- Cancel ----

#[test]
fn cancel_in_the_middle_of_a_direct_step_aborts_on_the_site() {
    let w = World::new(3, None, Some(ON), always, none);
    let kit = w.kit.clone();
    let r = run_with(&w, 3, false, &new_tour(), short(), move |_| kit.puts().is_empty());
    assert_eq!(r.result, Err(super::CANCELLED.to_string()));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(1), ABORT]));
    assert_eq!(w.kit.puts(), vec![1]);
}

// ---- The address is never seen ----

#[test]
fn no_message_or_result_on_these_paths_holds_an_address() {
    let marked = format!("http://storage.example/{PATH_MARKER}?X-Amz-Signature={QUERY_MARKER}");
    let worlds = vec![
        World::new(2, None, Some(ON), always, none),
        World::new(2, None, Some(ON), |_, _| Put::Refuse(403), none),
        World::new(2, None, Some(ON), |_, _| Put::Refuse(500), none),
        World::new(2, None, Some(ON), |_, _| Put::Hang, none),
        World::new(2, None, Some(ON), |_, _| Put::Refuse(403), |req, _, _, _| req.line.starts_with(&format!("PUT /api/v1/uploads/{UP}/steps/")).then(|| json_answer(500, r#"{"error":"boom"}"#))),
        World::new(2, None, Some(ON), always, |req, _, _, _| (req.line == landed(1)).then(|| json_answer(401, r#"{"error":"unauthorized"}"#))),
        World::new(2, None, Some(ON), always, move |req, _, _, _| {
            (req.line == address(1)).then(|| json_answer(200, &json!({ "address_id": "put_000000000000000000000000", "url": marked.clone(), "headers": {}, "expires_at": 1 }).to_string()))
        }),
        World::new(2, None, Some(ON), always, |req, _, _, _| (req.line == COMMIT).then(|| json_answer(500, r#"{"error":"boom"}"#))),
    ];
    let mut texts = Vec::new();
    for w in &worlds {
        let r = run(w, 2, false, &new_tour());
        texts.push(format!("{:?}", r.result));
        if let Err(e) = r.result {
            texts.push(e);
        }
    }
    assert!(texts.iter().any(|t| t.contains("Could not")), "{texts:?}");
    for t in &texts {
        assert_clean("a tour upload's result", t);
    }
}

/// A stamped tour (its pictures carry the stamp) goes straight to storage like any: the create
/// says so, and every step stored is exactly the file sent, its declared SHA-256 that file's.
#[test]
fn a_stamped_tours_steps_go_straight_to_storage_as_sent_and_say_so_at_the_create() {
    let w = World::new(3, None, Some(ON), always, none);
    let dir = bundle(3, true);
    let client = Client::new(&w.site.base(), TOKEN, short()).unwrap().stamping(true);
    client.upload_bundle(dir.path(), &new_tour(), |_| true).unwrap();
    let create: Value = serde_json::from_slice(&w.site.seen()[0].body).unwrap();
    assert_eq!(create["stamped"], json!(true));
    assert_eq!(w.kit.puts(), vec![1, 2, 3]);
    assert!(w.holds_the_bundle(3));
}
