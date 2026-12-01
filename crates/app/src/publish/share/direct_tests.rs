//! Images and clips sent straight to storage, against a stand-in site and a stand-in storage on
//! 127.0.0.1: every way the storage or the site can answer, and that the item that ends up on the
//! site is always exactly the file, in order, with nothing sent twice that need not be.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::publish::direct_testkit::{Kit, Put, assert_clean};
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

/// The stand-in site with its storage. `caps` is the answer to `GET /api/v1/uploads/direct`
/// (None: a site older than it, 404). `over` may answer a request first, given how many earlier
/// requests had the same line.
struct World {
    site: Standin,
    kit: Arc<Kit>,
    parts: Arc<Mutex<BTreeMap<usize, Vec<u8>>>>,
}

impl World {
    fn new(part_bytes: u64, caps: Option<&'static str>, put: impl Fn(usize, usize) -> Put + Send + Sync + 'static, over: impl Fn(&Seen, usize) -> Option<Answer> + Send + Sync + 'static) -> World {
        let kit = Arc::new(Kit::new(put));
        let parts: Arc<Mutex<BTreeMap<usize, Vec<u8>>>> = Arc::default();
        let count = Arc::new(Mutex::new(0u64));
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
                let bytes = body.get("bytes").and_then(Value::as_u64).unwrap_or(1);
                *count.lock().unwrap() = bytes.div_ceil(part_bytes);
                json_answer(201, &format!(r#"{{"id":"{MED}","parts":{},"part_bytes":{part_bytes}}}"#, bytes.div_ceil(part_bytes)))
            } else if l == CAPS {
                match caps {
                    Some(body) => json_answer(200, body),
                    None => json_answer(404, r#"{"error":"not_found"}"#),
                }
            } else if let Some(rest) = l.strip_prefix(&format!("POST {parts_prefix}")) {
                let n = n_of(rest);
                if rest.ends_with("/address") {
                    kit2.issue(n, &req.body)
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
                parts2.lock().unwrap().insert(n_of(rest), req.body.clone());
                json_answer(204, "")
            } else if l == PREVIEW || l == DELETE {
                json_answer(204, "")
            } else if l == COMMIT {
                let all = (0..*count.lock().unwrap() as usize).all(|n| parts2.lock().unwrap().contains_key(&n));
                if all {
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

fn run(w: &World, item: &Item, go: impl FnMut(usize, u64, u64) -> bool) -> Run {
    run_with(w, item, short(), go)
}

fn run_with(w: &World, item: &Item, timeouts: Timeouts, mut go: impl FnMut(usize, u64, u64) -> bool) -> Run {
    let slept = Cell::new(Duration::ZERO);
    let reports = RefCell::new(Vec::new());
    let client = Client::new(&w.site.base(), TOKEN, timeouts).unwrap();
    let result = share_with(
        &client,
        item,
        &Access::Public,
        &mut |sent, total| {
            reports.borrow_mut().push((sent, total));
            let calls = reports.borrow().len();
            go(calls, sent, total)
        },
        &|d| slept.set(slept.get() + d),
    );
    Run { result, reports: reports.into_inner(), slept: slept.get() }
}

fn always(_: usize, _: usize) -> Put {
    Put::Store(200)
}

fn none(_: &Seen, _: usize) -> Option<Answer> {
    None
}

fn ok(r: &Run) {
    assert!(r.result.is_ok(), "{:?}", r.result);
}

// ---- An older site, or one with direct uploads off ----

#[test]
fn an_older_site_sees_todays_requests_and_one_question_more() {
    for caps in [None, Some(r#"{"media":false,"steps":false}"#), Some(r#"{"media":false,"steps":true}"#), Some("not json")] {
        let w = World::new(4, caps, always, none);
        let item = clip(10);
        let r = run(&w, &item, |_, _, _| true);
        ok(&r);
        // Today's sequence (create, the parts in order, commit) with the one question after the create.
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &part(0), &part(1), &part(2), COMMIT]), "{caps:?}");
        assert_eq!(w.assembled(), item.data);
        assert!(w.kit.storage_requests().is_empty(), "nothing went to storage");
        let sent: Vec<u64> = r.reports.iter().map(|(sent, _)| *sent).collect();
        assert_eq!(sent, vec![0, 0, 4, 8, 10], "progress as today");
    }
}

// ---- All straight to storage ----

#[test]
fn every_part_goes_straight_to_storage_and_is_reported_in_order() {
    let w = World::new(4, Some(ON), always, none);
    let item = image(10);
    let r = run(&w, &item, |_, _, _| true);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), &address(2), &landed(2), PREVIEW, COMMIT]));
    assert_eq!(w.kit.puts(), vec![0, 1, 2], "one PUT each, in order");
    assert_eq!(w.assembled(), item.data);
    for req in w.kit.storage_requests() {
        assert!(req.header("authorization").is_none() && req.header("cookie").is_none(), "{req:?}");
    }
    // The address request names the part's length and SHA-256.
    let first = w.site.seen().into_iter().find(|r| r.line == address(0)).unwrap();
    let body: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(body, json!({ "bytes": 4, "sha256": crate::publish::storage::PartChecksum::of(&item.data[..4]).hex() }));
    // Progress still climbs part by part to all of it.
    let sent: Vec<u64> = r.reports.iter().map(|(sent, _)| *sent).collect();
    assert!(sent.windows(2).all(|w| w[0] <= w[1]), "{sent:?}");
    for edge in [0, 4, 8, 10] {
        assert!(sent.contains(&edge), "{sent:?}");
    }
    assert_eq!(r.reports.last(), Some(&(10, 10)));
}

// ---- Storage down or failing ----

#[test]
fn storage_down_from_the_first_part_sends_the_rest_through_the_site() {
    let closed = closed_port();
    let port = closed.port;
    // The site hands out addresses on a port where nobody listens.
    let w = World::new(4, Some(ON), always, move |req, _| {
        let n = req.line.strip_prefix(&format!("POST /api/v1/media/{MED}/parts/")).and_then(|r| r.strip_suffix("/address"))?;
        let k = 100;
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let answer = json!({ "address_id": format!("put_{k:024x}"), "url": format!("http://127.0.0.1:{port}/b/{n}"), "headers": { "content-length": body["bytes"].as_u64().unwrap().to_string(), "x-amz-checksum-sha256": "x" }, "expires_at": 1 });
        // A checksum that is not the part's would never be sent; give the right one.
        let sum = crate::publish::storage::base64(&hex(body["sha256"].as_str().unwrap()));
        let mut answer = answer;
        answer["headers"]["x-amz-checksum-sha256"] = json!(sum);
        Some(json_answer(200, &answer.to_string()))
    });
    let item = clip(10);
    // Time enough for a refused connection to be said as one (Windows takes about two seconds).
    let r = run_with(&w, &item, Timeouts { connect: Duration::from_secs(10), request: Duration::from_secs(10) }, |_, _, _| true);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

#[test]
fn storage_failing_midway_sends_that_part_through_the_site_after_the_report_says_it_did_not_land() {
    let w = World::new(4, Some(ON), |n, _| if n == 1 { Put::Refuse(503) } else { Put::Store(200) }, none);
    let item = clip(10);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), &part(1), &address(2), &landed(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_429_from_storage_midway_sends_the_rest_through_the_site() {
    // Part 1's storage answers 429: nothing stored, storage given up for this upload.
    let w = World::new(4, Some(ON), |n, _| if n == 1 { Put::Refuse(429) } else { Put::Store(200) }, none);
    let item = clip(10);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- Expired addresses ----

#[test]
fn an_expired_address_is_asked_for_again_once() {
    let w = World::new(4, Some(ON), |n, attempt| if n == 0 && attempt == 0 { Put::Refuse(403) } else { Put::Store(200) }, none);
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &address(0), &landed(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.kit.puts(), vec![0, 0, 1]);
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn an_address_refused_twice_sends_the_part_through_the_site() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::Refuse(403) } else { Put::Store(200) }, none);
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &address(0), &part(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- Timeouts ----

#[test]
fn a_timeout_where_the_part_did_land_is_reported_and_not_sent_again() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::HangStored } else { Put::Store(200) }, none);
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_timeout_where_the_part_did_not_land_sends_it_through_the_site() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::Hang } else { Put::Store(200) }, none);
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn a_412_for_other_bytes_at_the_key_sends_the_part_through_the_site() {
    let w = World::new(4, Some(ON), |n, _| if n == 0 { Put::Taken412 } else { Put::Store(200) }, none);
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    // The report answers bad_checksum: that part through the site, and storage is not tried again.
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

// ---- The site's answers ----

#[test]
fn a_part_the_site_holds_already_is_not_sent() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == address(0)).then(|| json_answer(409, r#"{"error":"part_held","detail":"part 0 is stored already"}"#)));
    let item = clip(6);
    w.parts.lock().unwrap().insert(0, item.data[..4].to_vec());
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &address(1), &landed(1), COMMIT]));
    assert_eq!(w.kit.puts(), vec![1]);
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn direct_unavailable_midway_sends_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == address(1)).then(|| json_answer(409, r#"{"error":"direct_unavailable","detail":"send it through the server"}"#)));
    let item = clip(10);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &address(1), &part(1), &part(2), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn direct_unavailable_at_the_report_sends_the_rest_through_the_site() {
    let w = World::new(4, Some(ON), always, |req, _| (req.line == landed(0)).then(|| json_answer(409, r#"{"error":"direct_unavailable","detail":"could not confirm"}"#)));
    let item = clip(6);
    ok(&run(&w, &item, |_, _, _| true));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), &part(1), COMMIT]));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn busy_and_try_later_are_waited_out_once_within_a_minute() {
    for (code, error) in [(429, "busy"), (503, "try_later")] {
        let w = World::new(4, Some(ON), always, move |req, same| (req.line == address(0) && same == 0).then(|| retry_answer(code, &format!(r#"{{"error":"{error}"}}"#), 30)));
        let item = clip(4);
        let r = run(&w, &item, |_, _, _| true);
        ok(&r);
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &address(0), &landed(0), COMMIT]), "{error}");
        assert_eq!(r.slept, Duration::from_secs(30));
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn a_longer_wait_or_a_second_busy_sends_the_part_through_the_site() {
    for (seconds, times) in [(61, 1), (5, 2)] {
        let w = World::new(4, Some(ON), always, move |req, same| (req.line == address(0) && same < times).then(|| retry_answer(429, r#"{"error":"busy"}"#, seconds)));
        let item = clip(4);
        ok(&run(&w, &item, |_, _, _| true));
        let mut want = vec![CREATE.to_string(), CAPS.to_string()];
        want.extend(std::iter::repeat_n(address(0), times));
        want.extend([part(0), COMMIT.to_string()]);
        assert_eq!(w.lines(), want, "{seconds} s, {times} times");
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn every_other_refusal_of_an_address_sends_the_part_through_the_site() {
    for (code, error) in [(429, "address_limit"), (429, "too_many_items"), (400, "bad_part"), (409, "already_online"), (404, "not_found"), (500, "")] {
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| json_answer(code, &format!(r#"{{"error":"{error}"}}"#))));
        let item = clip(6);
        ok(&run(&w, &item, |_, _, _| true));
        // Only that part: the next one is asked for again.
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &address(1), &landed(1), COMMIT]), "{code} {error}");
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn a_report_that_is_checking_is_asked_again_after_the_wait() {
    let w = World::new(4, Some(ON), always, |req, same| (req.line == landed(0) && same == 0).then(|| retry_answer(409, r#"{"error":"checking"}"#, 2)));
    let item = clip(4);
    let r = run(&w, &item, |_, _, _| true);
    ok(&r);
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &landed(0), COMMIT]));
    assert_eq!(r.slept, Duration::from_secs(2));
    assert_eq!(w.assembled(), item.data);
}

#[test]
fn every_other_refusal_of_a_report_sends_the_part_through_the_site() {
    for (code, error) in [(409, "superseded"), (404, "no_address"), (400, "labelled"), (400, "bad_media"), (404, "not_found")] {
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == landed(0)).then(|| json_answer(code, &format!(r#"{{"error":"{error}"}}"#))));
        let item = clip(4);
        ok(&run(&w, &item, |_, _, _| true));
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &landed(0), &part(0), COMMIT]), "{code} {error}");
        assert_eq!(w.assembled(), item.data);
    }
}

#[test]
fn an_address_answer_that_cannot_be_read_sends_the_rest_through_the_site() {
    let bad = [
        json!({ "address_id": "put_000000000000000000000000", "url": format!("ftp://x/{}?{}", crate::publish::direct_testkit::PATH_MARKER, crate::publish::direct_testkit::QUERY_MARKER), "headers": {}, "expires_at": 1 }).to_string(),
        json!({ "url": format!("https://x/{}", crate::publish::direct_testkit::PATH_MARKER) }).to_string(),
        "not json".to_string(),
    ];
    for body in bad {
        let b = body.clone();
        let w = World::new(4, Some(ON), always, move |req, _| (req.line == address(0)).then(|| json_answer(200, &b)));
        let item = clip(6);
        let r = run(&w, &item, |_, _, _| true);
        ok(&r);
        assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), &part(0), &part(1), COMMIT]), "{body}");
        assert_eq!(w.assembled(), item.data);
    }
}

// ---- Cancel ----

#[test]
fn cancel_in_the_middle_of_a_direct_part_cancels_on_the_site() {
    // Cancel on the first progress call after part 0's storage PUT, before its report.
    let w = World::new(4, Some(ON), always, none);
    let item = clip(10);
    let puts = Arc::new(Mutex::new(0usize));
    let kit = w.kit.clone();
    let p = puts.clone();
    let r = run(&w, &item, move |_, _, _| {
        *p.lock().unwrap() = kit.puts().len();
        kit.puts().is_empty()
    });
    assert_eq!(r.result, Err(ShareError::Cancelled));
    assert_eq!(w.lines(), s(&[CREATE, CAPS, &address(0), DELETE]));
    assert_eq!(*puts.lock().unwrap(), 1);
}

// ---- The address is never seen ----

#[test]
fn no_message_or_result_on_these_paths_holds_an_address() {
    let mut texts: Vec<String> = Vec::new();
    let item = clip(6);
    let mut push = |r: &Run| {
        texts.push(format!("{:?}", r.result));
        if let Err(e) = &r.result {
            if let ShareError::Failed(t) = e {
                texts.push(t.clone());
            }
            if let Some(refusal) = e.refusal(Kind::Clip) {
                texts.push(format!("{refusal:?}"));
            }
        }
    };
    // Each way a direct part can go, and each ending in a failure the user sees.
    let worlds: Vec<World> = vec![
        World::new(4, Some(ON), always, none),
        World::new(4, Some(ON), |_, _| Put::Refuse(403), none),
        World::new(4, Some(ON), |_, _| Put::Refuse(500), none),
        World::new(4, Some(ON), |_, _| Put::Taken412, none),
        World::new(4, Some(ON), |_, _| Put::Hang, none),
        // The site hands out an address, and then fails the part sent through it: the user's error.
        World::new(4, Some(ON), |_, _| Put::Refuse(403), |req, _| req.line.starts_with(&format!("PUT /api/v1/media/{MED}/parts/")).then(|| json_answer(500, r#"{"error":"boom"}"#))),
        World::new(4, Some(ON), always, |req, _| (req.line == landed(0)).then(|| json_answer(401, r#"{"error":"unauthorized"}"#))),
        World::new(4, Some(ON), always, |req, _| {
            (req.line == address(0)).then(|| json_answer(200, &json!({ "address_id": "put_000000000000000000000000", "url": format!("http://storage.example/{}?X-Amz-Signature={}", crate::publish::direct_testkit::PATH_MARKER, crate::publish::direct_testkit::QUERY_MARKER), "headers": {}, "expires_at": 1 }).to_string()))
        }),
        World::new(4, Some(ON), always, |req, _| (req.line == COMMIT).then(|| json_answer(500, r#"{"error":"boom"}"#))),
    ];
    for w in &worlds {
        push(&run(w, &item, |_, _, _| true));
    }
    assert!(texts.iter().any(|t| t.contains("Could not")), "some runs ended in an error the user sees: {texts:?}");
    for t in &texts {
        assert_clean("a share's result", t);
    }
}
