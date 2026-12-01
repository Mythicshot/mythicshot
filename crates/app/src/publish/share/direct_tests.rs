//! Images and clips sent straight to storage, against a stand-in site and a stand-in storage on
//! 127.0.0.1: every way the storage or the site can answer, and that the item that ends up on the
//! site is always exactly the file, in order. Storage is given up for the rest of a share at the
//! first part that does not make it there.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::*;
use crate::publish::direct_testkit::{Kit, PATH_MARKER, Put, QUERY_MARKER, address_to, assert_clean};
use crate::publish::standin::{Answer, Seen, Standin, closed_port, json_answer, retry_answer, standin};
use crate::publish::tests::TOKEN;

const MED: &str = "med_0123456789abcdef01234567";
const CREATE: &str = "POST /api/v1/media";
const CAPS: &str = "GET /api/v1/uploads/direct";
const PREVIEW: &str = "PUT /api/v1/media/med_0123456789abcdef01234567/preview";
const COMMIT: &str = "POST /api/v1/media/med_0123456789abcdef01234567/commit";
const DELETE: &str = "DELETE /api/v1/media/med_0123456789abcdef01234567";
const ON: &str = r#"{"media":true,"steps":true}"#;

fn part(n: usize) -> String {
    format!("PUT /api/v1/media/{MED}/parts/{n}")
}
fn address(n: usize) -> String {
    format!("POST /api/v1/media/{MED}/parts/{n}/address")
}
fn landed(n: usize) -> String {
    format!("POST /api/v1/media/{MED}/parts/{n}/landed")
}
fn s(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| l.to_string()).collect()
}

fn clip(len: usize) -> Item {
    Item { media: MediaType::Mp4, data: (0..len).map(|i| (i * 7 % 251) as u8).collect(), width: 960, height: 540, duration_ms: Some(12_000), title: String::new(), preview: None }
}

fn image(len: usize) -> Item {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend((0..len.saturating_sub(8)).map(|i| (i % 251) as u8));
    Item { media: MediaType::Png, data, width: 1920, height: 1080, duration_ms: None, title: "Loot".into(), preview: Some(b"\x89PNG\r\n\x1a\npreview".to_vec()) }
}

/// The item as the site's create recorded it.
#[derive(Default)]
struct Created {
    parts: usize,
    bytes: usize,
    content_type: String,
}

/// The stand-in site with its storage. `caps` is the answer to `GET /api/v1/uploads/direct`
/// (None: a site older than it, 404). `over` may answer a request first, given how many earlier
/// requests had the same line.
struct World {
    site: Standin,
    kit: Arc<Kit>,
    parts: Arc<Mutex<BTreeMap<usize, Vec<u8>>>>,
}

impl World {
    fn new(part_bytes: usize, caps: Option<&'static str>, put: impl Fn(usize, usize) -> Put + Send + Sync + 'static, over: impl Fn(&Seen, usize) -> Option<Answer> + Send + Sync + 'static) -> World {
        let kit = Arc::new(Kit::new(put));
        let parts: Arc<Mutex<BTreeMap<usize, Vec<u8>>>> = Arc::default();
        let created = Arc::new(Mutex::new(Created::default()));
        let (kit2, parts2) = (kit.clone(), parts.clone());
        let site = standin(move |req, same| {
            if let Some(answer) = over(req, same) {
                return answer;
            }
            let l = req.line.as_str();
            let n_of = |rest: &str| rest.split('/').next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX);
            let parts_prefix = format!("/api/v1/media/{MED}/parts/");
            if l == CREATE {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
                let bytes = body["bytes"].as_u64().unwrap_or(1) as usize;
                *created.lock().unwrap() = Created { parts: bytes.div_ceil(part_bytes), bytes, content_type: body["content_type"].as_str().unwrap_or_default().to_string() };
                json_answer(201, &format!(r#"{{"id":"{MED}","parts":{},"part_bytes":{part_bytes}}}"#, bytes.div_ceil(part_bytes)))
            } else if l == CAPS {
                match caps {
                    Some(body) => json_answer(200, body),
                    None => json_answer(404, r#"{"error":"not_found"}"#),
                }
            } else if let Some(rest) = l.strip_prefix(&format!("POST {parts_prefix}")) {
                let n = n_of(rest);
                let c = created.lock().unwrap();
                if n >= c.parts {
                    return json_answer(404, r#"{"error":"not_found","detail":"no such part"}"#);
                }
                if rest.ends_with("/address") {
                    if parts2.lock().unwrap().contains_key(&n) {
                        return json_answer(409, &format!(r#"{{"error":"part_held","detail":"part {n} is stored already; send it through the server to replace it"}}"#));
                    }
                    let length = if n + 1 < c.parts { part_bytes } else { c.bytes - part_bytes * (c.parts - 1) };
                    kit2.issue(n, &req.body, length, &c.content_type, "bad_part")
                } else {
                    match kit2.landed(n, &req.body) {
                        Ok(bytes) => {
                            parts2.lock().unwrap().insert(n, bytes);
                            json_answer(204, "")
                        }
                        Err(answer) => answer,
                    }
                }
            } else if let Some(rest) = l.strip_prefix(&format!("PUT {parts_prefix}")) {
                // A part sent through the site replaces whatever the item holds for it.
                parts2.lock().unwrap().insert(n_of(rest), req.body.clone());
                json_answer(204, "")
            } else if l == PREVIEW || l == DELETE {
                json_answer(204, "")
            } else if l == COMMIT {
                let count = created.lock().unwrap().parts;
                if (0..count).all(|n| parts2.lock().unwrap().contains_key(&n)) {
                    json_answer(200, &json!({ "id": MED, "link": "https://img.example.com/i/abcdefghijklmnopqrst", "path": "/i/abcdefghijklmnopqrst" }).to_string())
                } else {
                    json_answer(409, r#"{"error":"incomplete","detail":"parts are missing"}"#)
                }
            } else {
                json_answer(404, r#"{"error":"not_found","detail":"no such item"}"#)
            }
        });
        World { site, kit, parts }
    }

    /// What the site holds, part after part.
    fn assembled(&self) -> Vec<u8> {
        self.parts.lock().unwrap().values().flatten().copied().collect()
    }

    fn lines(&self) -> Vec<String> {
        self.site.lines()
    }
}

struct Run {
    result: Result<Shared, ShareError>,
    reports: Vec<(u64, u64)>,
    slept: Duration,
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(2) }
}

fn run(w: &World, item: &Item, go: impl FnMut(u64, u64) -> bool) -> Run {
    run_with(w, item, short(), go)
}

fn run_with(w: &World, item: &Item, timeouts: Timeouts, mut go: impl FnMut(u64, u64) -> bool) -> Run {
    let slept = Cell::new(Duration::ZERO);
    let reports = RefCell::new(Vec::new());
    let client = Client::new(&w.site.base(), TOKEN, timeouts).unwrap();
    let result = share_with(
        &client,
        item,
        &Access::Public,
        &mut |sent, total| {
            reports.borrow_mut().push((sent, total));
            go(sent, total)
        },
        &|d| slept.set(slept.get() + d),
    );
    Run { result, reports: reports.into_inner(), slept: slept.get() }
}

fn always(_: usize, _: usize) -> Put {
    Put::Store
}

fn none(_: &Seen, _: usize) -> Option<Answer> {
    None
}

fn ok(r: &Run) {
    assert!(r.result.is_ok(), "{:?}", r.result);
}

fn yes(_: u64, _: u64) -> bool {
    true
}

// ---- An older site, or one with direct uploads off ----

#[test]
fn an_older_site_sees_todays_requests_and_one_question_more() {
    for caps in [None, Some(r#"{"media":false,"steps":false}"#), Some(r#"{"media":false,"steps":true}"#), Some("not json")] {
        let w = World::new(4, caps, always, none);
        let item = clip(10);
        let r = run(&w, &item, yes);
        ok(&r);
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &part(0), &part(1), &part(2), COMMIT]), "{caps:?}");
        assert_eq!(w.assembled(), item.data);
        assert!(w.kit.storage_requests().is_empty(), "nothing went to storage");
        let sent: Vec<u64> = r.reports.iter().map(|(sent, _)| *sent).collect();
        assert_eq!(sent, vec![0, 0, 4, 8, 10], "progress as today");
    }
}

#[test]
fn a_site_slow_to_say_whether_it_takes_uploads_straight_to_storage_costs_five_seconds_at_most() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == CAPS).then_some(Answer::Hang));
    let item = clip(6);
    let started = Instant::now();
    // The site's own requests may take 30 seconds; the question may not.
    let r = run_with(&w, &item, Timeouts { connect: Duration::from_secs(10), request: Duration::from_secs(30) }, yes);
    ok(&r);
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &part(0), &part(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- All straight to storage ----

#[test]
fn every_part_goes_straight_to_storage_and_is_reported_in_order() {
    let w = World::new(4, Some(ON), always, none);
    let item = image(10);
    let r = run(&w, &item, yes);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), &address(2), &landed(2), PREVIEW, COMMIT]));
    assert_eq!(w.kit.puts(), vec![0, 1, 2], "one PUT each, in order");
    assert_eq!(w.assembled(), item.data);
    for req in w.kit.storage_requests() {
        assert!(req.header("authorization").is_none() && req.header("cookie").is_none(), "{req:?}");
        assert_eq!(req.header("content-type"), Some("image/png"), "the item's type, as the site signed it");
    }
    let first = w.site.seen().into_iter().find(|r| r.line == address(0)).unwrap();
    let body: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(body, json!({ "bytes": 4, "sha256": crate::publish::storage::PartChecksum::of(&item.data[..4]).hex() }));
    let sent: Vec<u64> = r.reports.iter().map(|(sent, _)| *sent).collect();
    assert!(sent.windows(2).all(|w| w[0] <= w[1]), "{sent:?}");
    for edge in [0, 4, 8, 10] {
        assert!(sent.contains(&edge), "{sent:?}");
    }
    assert_eq!(r.reports.last(), Some(&(10, 10)));
}

// ---- Storage down or failing: given up at the first part ----

#[test]
fn storage_down_from_the_first_part_sends_the_rest_through_the_site() {
    let closed = closed_port();
    let port = closed.port;
    let w = World::new(4, Some(ON), always, move |req, _| (req.line.ends_with("/address")).then(|| address_to(port, &req.body, "video/mp4")));
    let item = clip(10);
    // Time enough for a refused connection to be said as one (Windows takes about two seconds).
    let r = run_with(&w, &item, Timeouts { connect: Duration::from_secs(10), request: Duration::from_secs(10) }, yes);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_storage_answering_500_to_every_put_sends_only_the_first_part_twice() {
    let w = World::new(4, Some(ON), |_, _| Put::Refuse(500), none);
    let item = clip(10);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), &part(2), COMMIT]));
    assert_eq!(w.kit.puts(), vec![0]);
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_storage_that_stalls_on_every_part_costs_one_timeout() {
    let w = World::new(4, Some(ON), |_, _| Put::Hang, none);
    let item = clip(10);
    ok(&run_with(&w, &item, Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(1) }, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), &part(2), COMMIT]));
    assert_eq!(w.kit.puts(), vec![0]);
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_refused_address_sends_that_part_and_the_rest_through_the_site() {
    for code in [403, 401, 400, 404, 429] {
        let w = World::new(4, Some(ON), move |_, _| Put::Refuse(code), none);
        let item = clip(10);
        ok(&run(&w, &item, yes));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), &part(2), COMMIT]), "HTTP {code}");
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn storage_failing_midway_sends_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), |n, _| if n == 1 { Put::Refuse(503) } else { Put::Store }, none);
    let item = clip(10);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- Timeouts ----

#[test]
fn a_timeout_where_the_part_did_land_is_reported_and_storage_stays_on() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::HangStored } else { Put::Store }, none);
    let item = clip(6);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_timeout_where_the_part_did_not_land_sends_it_and_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::Hang } else { Put::Store }, none);
    let item = clip(6);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- The site's answers ----

#[test]
fn a_part_the_site_holds_already_is_sent_through_the_site_to_replace_it_and_storage_stays_on() {
    let w = World::new(4, Some(ON), always, none);
    let item = clip(6);
    // Something else under part 0: the site says to send it through the server to replace it.
    w.parts.lock().unwrap().insert(0, b"old!".to_vec());
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.kit.puts(), vec![1]);
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn direct_unavailable_midway_sends_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == address(1)).then(|| json_answer(409, r#"{"error":"direct_unavailable","detail":"send it through the server"}"#)));
    let item = clip(10);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn every_refusal_of_an_address_sends_that_part_and_the_rest_through_the_site() {
    for (code, error) in [(429, "address_limit"), (429, "too_many_items"), (400, "bad_part"), (409, "already_online"), (404, "not_found"), (500, ""), (401, "unauthorized")] {
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| json_answer(code, &format!(r#"{{"error":"{error}"}}"#))));
        let item = clip(6);
        ok(&run(&w, &item, yes));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), COMMIT]), "{code} {error}");
        assert_eq!(w.assembled(), item.data);
    }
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
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| json_answer(200, &b)));
        let item = clip(10);
        ok(&run(&w, &item, yes));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), &part(2), COMMIT]), "{body}");
        assert!(w.kit.storage_requests().is_empty());
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn an_address_answer_without_all_four_signed_headers_cannot_be_used() {
    for missing in ["content-length", "content-type", "if-none-match", "x-amz-checksum-sha256"] {
        let w = World::new(4, Some(ON), always, none);
        let kit = w.kit.clone();
        let w = World { site: standin_over(&w, kit, missing), ..w };
        let item = clip(6);
        ok(&run(&w, &item, yes));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), COMMIT]), "without {missing}");
        assert!(w.kit.storage_requests().is_empty());
    }
}

/// A site that hands out addresses without one header, else as `w`'s.
fn standin_over(w: &World, kit: Arc<Kit>, missing: &'static str) -> Standin {
    let parts = w.parts.clone();
    let site_base = w.site.base();
    standin(move |req, _| {
        let l = req.line.as_str();
        if l == CREATE {
            json_answer(201, &format!(r#"{{"id":"{MED}","parts":2,"part_bytes":4}}"#))
        } else if l == CAPS {
            json_answer(200, ON)
        } else if l.ends_with("/address") {
            let Answer::Status(_, _, body) = kit.issue(0, &req.body, 4, "video/mp4", "bad_part") else { unreachable!() };
            let mut v: Value = serde_json::from_str(&body).unwrap();
            v["headers"].as_object_mut().unwrap().remove(missing);
            json_answer(200, &v.to_string())
        } else if let Some(rest) = l.strip_prefix(&format!("PUT /api/v1/media/{MED}/parts/")) {
            parts.lock().unwrap().insert(rest.parse().unwrap(), req.body.clone());
            json_answer(204, "")
        } else if l == COMMIT {
            json_answer(200, &json!({ "id": MED, "path": "/i/abcdefghijklmnopqrst", "base": site_base }).to_string())
        } else {
            json_answer(204, "")
        }
    })
}

// ---- Waiting: once per share ----

#[test]
fn one_wait_of_at_most_a_minute_for_the_whole_share_then_storage_is_given_up() {
    // Part 0: busy for 30 seconds, waited out. Part 1: busy again; the wait is used, so through
    // the site, and storage is off for part 2 too.
    let w = World::new(4, Some(ON), always, |req, same| {
        let first = (req.line == address(0) && same == 0) || req.line == address(1);
        first.then(|| retry_answer(429, r#"{"error":"busy"}"#, 30))
    });
    let item = clip(10);
    let r = run(&w, &item, yes);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &address(0), &landed(0), &address(1), &part(1), &part(2), COMMIT]));
    assert_eq!(r.slept, Duration::from_secs(30));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_wait_longer_than_a_minute_is_not_waited() {
    for (code, error, seconds) in [(429, "busy", 181), (503, "try_later", 61)] {
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| retry_answer(code, &format!(r#"{{"error":"{error}"}}"#), seconds)));
        let item = clip(6);
        let r = run(&w, &item, yes);
        ok(&r);
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), COMMIT]), "{error}");
        assert_eq!(r.slept, Duration::ZERO);
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn a_report_that_is_checking_is_asked_again_after_the_one_wait() {
    let w = World::new(4, Some(ON), always, |req, same| (req.line == landed(0) && same == 0).then(|| retry_answer(409, r#"{"error":"checking"}"#, 2)));
    let item = clip(6);
    let r = run(&w, &item, yes);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &landed(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(r.slept, Duration::from_secs(2));
    assert_eq!(w.assembled(), item.data);
}

// ---- Reports ----

#[test]
fn every_report_that_does_not_confirm_the_part_sends_it_and_the_rest_through_the_site() {
    let refusals = [(409, "superseded"), (404, "no_address"), (400, "labelled"), (400, "bad_media"), (400, "bad_part"), (404, "not_found"), (409, "already_online"), (400, "bad_checksum"), (409, "direct_unavailable")];
    let unknown = [(502, ""), (500, "boom"), (409, "something_new"), (418, "")];
    for (code, error) in refusals.into_iter().chain(unknown) {
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == landed(0)).then(|| json_answer(code, &format!(r#"{{"error":"{error}"}}"#))));
        let item = clip(6);
        ok(&run(&w, &item, yes));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), COMMIT]), "{code} {error}");
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn a_report_without_an_answer_sends_the_part_and_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == landed(0)).then_some(Answer::Drop));
    let item = clip(6);
    ok(&run(&w, &item, yes));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- Cancel ----

#[test]
fn cancel_in_the_middle_of_a_direct_part_cancels_on_the_site() {
    // Cancel on the first progress call after part 0's storage PUT, before its report.
    let w = World::new(4, Some(ON), always, none);
    let item = clip(10);
    let kit = w.kit.clone();
    let r = run(&w, &item, move |_, _| kit.puts().is_empty());
    assert_eq!(r.result, Err(ShareError::Cancelled));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), DELETE]));
    assert_eq!(w.kit.puts(), vec![0]);
}

// ---- The address is never seen ----

#[test]
fn no_message_or_result_on_these_paths_holds_an_address() {
    let marked = format!("http://storage.example/{PATH_MARKER}?X-Amz-Signature={QUERY_MARKER}");
    let worlds: Vec<World> = vec![
        World::new(4, Some(ON), always, none),
        World::new(4, Some(ON), |_, _| Put::Refuse(403), none),
        World::new(4, Some(ON), |_, _| Put::Refuse(500), none),
        World::new(4, Some(ON), |_, _| Put::Hang, none),
        // The site hands out an address, then fails the part sent through it: the user's error.
        World::new(4, Some(ON), |_, _| Put::Refuse(403), |req, _| req.line.starts_with(&format!("PUT /api/v1/media/{MED}/parts/")).then(|| json_answer(500, r#"{"error":"boom"}"#))),
        World::new(4, Some(ON), always, |req, _| (req.line == landed(0)).then(|| json_answer(401, r#"{"error":"unauthorized"}"#))),
        World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| json_answer(200, &json!({ "address_id": "put_000000000000000000000000", "url": marked.clone(), "headers": {}, "expires_at": 1 }).to_string()))),
        World::new(4, Some(ON), always, |req, _| (req.line == COMMIT).then(|| json_answer(500, r#"{"error":"boom"}"#))),
    ];
    let item = clip(6);
    let mut texts: Vec<String> = Vec::new();
    for w in &worlds {
        let r = run(w, &item, yes);
        texts.push(format!("{:?}", r.result));
        if let Err(e) = &r.result {
            if let ShareError::Failed(t) = e {
                texts.push(t.clone());
            }
            if let Some(refusal) = e.refusal(Kind::Clip) {
                texts.push(format!("{refusal:?}"));
            }
        }
    }
    assert!(texts.iter().any(|t| t.contains("Could not")), "some runs ended in an error the user sees: {texts:?}");
    for t in &texts {
        assert_clean("a share's result", t);
    }
}

/// A stamped item (its file carries the stamp) goes straight to storage like any: the create
/// says so, and the item assembled is exactly the file sent.
#[test]
fn a_stamped_item_goes_straight_to_storage_as_sent_and_says_so_at_the_create() {
    let w = World::new(4, Some(ON), always, |_, _| None);
    let item = image(10);
    let client = Client::new(&w.site.base(), TOKEN, short()).unwrap();
    let shared = share_stamped_with(&client, &item, &Access::Public, true, &mut |_, _| true, &|_| {}).unwrap();
    let create: Value = serde_json::from_slice(&w.site.seen()[0].body).unwrap();
    assert_eq!(create["stamped"], json!(true));
    assert_eq!(w.assembled(), item.data);
    assert!(!w.kit.puts().is_empty(), "the parts went to storage");
    assert_eq!(shared.stamped, Some(false), "a site that says nothing stored no mark");
}
