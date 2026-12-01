//! The replace of an image's or a clip's file with its clean original (Plan 7d, card P8), against
//! the stand-in site of [`crate::publish::replace_testkit`]: the request sequence, that what goes
//! out is the clean file with its own size and hashes and never a `stamped` field, that the item
//! keeps its id and link, and every refusal the site can give.

use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::time::Duration;

use super::*;
use crate::publish::direct_testkit::Put;
use crate::publish::replace_testkit::{Book, GONE, Site, plain_site, refusal, site};
use crate::publish::standin::{Answer, Seen, json_answer, retry_answer};
use crate::publish::tests::TOKEN;

const ITEM: &str = "med_aaaaaaaaaaaaaaaaaaaaaaaa";
/// The first replace's id the stand-in gives.
const RID: &str = "med_000000000000000000abc001";

fn png(len: usize) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend((0..len.saturating_sub(8)).map(|i| (i * 13 % 251) as u8));
    data
}

fn image(len: usize) -> Item {
    Item { media: MediaType::Png, data: png(len), width: 640, height: 480, duration_ms: None, title: String::new(), preview: Some(b"\x89PNG\r\n\x1a\nclean preview".to_vec()) }
}

fn clip(len: usize) -> Item {
    Item { media: MediaType::Mp4, data: (0..len).map(|i| (i * 7 % 251) as u8).collect(), width: 320, height: 200, duration_ms: Some(4_000), title: String::new(), preview: Some(b"\x89PNG\r\n\x1a\nclip preview".to_vec()) }
}

struct Ran {
    result: Result<Replaced, ReplaceError>,
    slept: Duration,
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_secs(5), request: Duration::from_secs(3) }
}

fn run(s: &Site, item: &Item, mut go: impl FnMut(u64, u64) -> bool) -> Ran {
    let slept = Cell::new(Duration::ZERO);
    let client = Client::new(&s.base(), TOKEN, short()).unwrap();
    let result = replace_with(&client, ITEM, item, &mut |a, b| go(a, b), &|d| slept.set(slept.get() + d));
    Ran { result, slept: slept.get() }
}

fn yes(_: u64, _: u64) -> bool {
    true
}

fn l(s: &str) -> String {
    s.to_string()
}

fn parts(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("PUT /api/v1/media/{RID}/parts/{i}")).collect()
}

fn none(_: &Seen, _: usize, _: &Mutex<Book>) -> Option<Answer> {
    None
}

/// Every request the site saw for the replace carries no `stamped`, no title and no access.
fn assert_unmarked(s: &Site) {
    for req in s.seen() {
        if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
            for field in ["stamped", "title", "access", "viewers"] {
                assert!(v.get(field).is_none(), "{} carried {field}: {v}", req.line);
            }
        }
    }
}

// ---- The request sequence ----

#[test]
fn an_image_is_replaced_through_the_site_and_keeps_its_id_and_link() {
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped bytes");
    let before = s.item(ITEM).unwrap();
    let item = image(150);
    let r = run(&s, &item, yes);
    let done = r.result.expect("replaced");
    let mut want = vec![format!("POST /api/v1/media/{ITEM}/replace"), l("GET /api/v1/uploads/direct")];
    want.extend(parts(3));
    want.push(format!("PUT /api/v1/media/{RID}/preview"));
    want.push(format!("POST /api/v1/media/{RID}/commit"));
    want.push(format!("GET /api/v1/media/{ITEM}"));
    assert_eq!(s.lines(), want);
    // The create: the file's fields and nothing else.
    let create: Value = serde_json::from_slice(&s.bodies("POST /api/v1/media/")[0]).unwrap();
    assert_eq!(create, json!({ "content_type": "image/png", "bytes": 150, "width": 640, "height": 480 }));
    // Online now: the clean bytes, unmarked, the same id, link, path and title.
    let after = s.item(ITEM).unwrap();
    assert_eq!(after.file, item.data);
    assert!(!after.stamped);
    assert_eq!((after.link.as_str(), after.path.as_str(), after.title.as_str()), (before.link.as_str(), before.path.as_str(), "Kept title"));
    assert_eq!(after.preview.as_deref(), item.preview.as_deref());
    assert_eq!(done.link.as_deref(), Some(before.link.as_str()), "the link the site gave back is the item's own");
    assert_unmarked(&s);
    assert_eq!(s.open_replaces(), 0);
}

#[test]
fn a_clip_is_replaced_with_its_duration_and_a_clean_preview() {
    let s = plain_site();
    s.hold(ITEM, "clip", "video/mp4", b"stamped clip");
    let item = clip(100);
    run(&s, &item, yes).result.expect("replaced");
    let create: Value = serde_json::from_slice(&s.bodies("POST /api/v1/media/")[0]).unwrap();
    assert_eq!(create, json!({ "content_type": "video/mp4", "bytes": 100, "width": 320, "height": 200, "duration_ms": 4000 }));
    let after = s.item(ITEM).unwrap();
    assert_eq!(after.file, item.data);
    assert_eq!(after.preview.as_deref(), item.preview.as_deref(), "the clean preview took the stamped one's place");
    assert_unmarked(&s);
}

#[test]
fn straight_to_storage_every_part_declares_the_size_and_hash_of_the_bytes_sent() {
    let s = site(64, true, |_, _| Put::Store, none);
    s.hold(ITEM, "image", "image/png", b"stamped");
    let item = image(150);
    run(&s, &item, yes).result.expect("replaced");
    let lines = s.lines();
    assert!(lines.contains(&format!("POST /api/v1/media/{RID}/parts/0/address")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with(&format!("PUT /api/v1/media/{RID}/parts/"))), "nothing through the site: {lines:?}");
    for (n, chunk) in item.data.chunks(64).enumerate() {
        let body: Value = serde_json::from_slice(&s.bodies(&format!("POST /api/v1/media/{RID}/parts/{n}/address"))[0]).unwrap();
        assert_eq!(body, json!({ "bytes": chunk.len(), "sha256": storage::PartChecksum::of(chunk).hex() }));
    }
    assert_eq!(s.kit.puts(), vec![0, 1, 2]);
    for req in s.kit.storage_requests() {
        assert!(req.header("authorization").is_none());
        assert_eq!(req.header("content-type"), Some("image/png"));
    }
    assert_eq!(s.item(ITEM).unwrap().file, item.data);
    assert_unmarked(&s);
}

#[test]
fn storage_failing_falls_back_to_the_site_for_the_rest() {
    let s = site(64, true, |n, _| if n == 1 { Put::Refuse(503) } else { Put::Store }, none);
    s.hold(ITEM, "clip", "video/mp4", b"stamped");
    let item = clip(150);
    run(&s, &item, yes).result.expect("replaced");
    let lines = s.lines();
    assert!(lines.contains(&format!("PUT /api/v1/media/{RID}/parts/1")) && lines.contains(&format!("PUT /api/v1/media/{RID}/parts/2")), "{lines:?}");
    assert_eq!(s.item(ITEM).unwrap().file, item.data);
    for req in s.seen().iter().filter(|r| r.line.starts_with(&format!("PUT /api/v1/media/{RID}/parts/"))) {
        let n: usize = req.line.rsplit('/').next().unwrap().parse().unwrap();
        assert_eq!(req.body, item.data.chunks(64).nth(n).unwrap(), "part {n} is the clean bytes");
    }
}

// ---- Refusals ----

#[test]
fn an_item_deleted_on_the_site_is_gone_and_nothing_is_sent_or_deleted() {
    let s = plain_site();
    let r = run(&s, &image(100), yes);
    assert_eq!(r.result.unwrap_err(), ReplaceError::Gone);
    assert_eq!(s.lines(), vec![format!("POST /api/v1/media/{ITEM}/replace")]);
}

#[test]
fn an_id_that_is_not_an_items_never_reaches_the_network() {
    let s = plain_site();
    let client = Client::new(&s.base(), TOKEN, short()).unwrap();
    let r = replace_with(&client, "med_../x", &image(100), &mut yes, &|_| {});
    assert_eq!(r.unwrap_err(), ReplaceError::Gone);
    assert!(s.lines().is_empty());
}

#[test]
fn no_room_for_both_files_says_so_with_the_sites_numbers() {
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped");
    s.book.lock().unwrap().allowance = Some((990, 1000));
    let r = run(&s, &image(100), yes);
    assert_eq!(r.result.unwrap_err(), ReplaceError::Full { needed: 100, left: 10, allowance: 1000 });
    assert_eq!(s.lines().len(), 1);
}

#[test]
fn a_short_wait_is_waited_once_for_the_whole_item() {
    let s = site(64, false, |_, _| Put::Store, |req, same, _| (req.line.ends_with("/replace") && same == 0).then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 20)));
    s.hold(ITEM, "image", "image/png", b"stamped");
    let r = run(&s, &image(100), yes);
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert_eq!(r.slept, Duration::from_secs(20));
    // A second 429 later in the same item is not waited for again.
    let s = site(64, false, |_, _| Put::Store, |req, same, _| {
        let busy = (req.line.ends_with("/replace") && same == 0) || (req.line.ends_with("/parts/1") && same == 0);
        busy.then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 5))
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    let r = run(&s, &image(100), yes);
    assert_eq!(r.result.unwrap_err(), ReplaceError::Wait(Some(5)));
    assert_eq!(r.slept, Duration::from_secs(5));
    assert!(s.lines().contains(&format!("DELETE /api/v1/media/{RID}")), "the replace is given up: {:?}", s.lines());
    assert!(!s.lines().contains(&format!("DELETE /api/v1/media/{ITEM}")));
}

#[test]
fn a_long_wait_is_not_waited_and_says_how_long() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 1800)));
    s.hold(ITEM, "image", "image/png", b"stamped");
    let r = run(&s, &image(100), yes);
    assert_eq!(r.result.unwrap_err(), ReplaceError::Wait(Some(1800)));
    assert_eq!(r.slept, Duration::ZERO);
}

#[test]
fn a_refused_token_is_said_as_such() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| json_answer(401, r#"{"error":"unauthorized"}"#)));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(100), yes).result.unwrap_err(), ReplaceError::SignedOut);
}

#[test]
fn the_item_deleted_while_its_parts_go_up_is_gone_and_the_replace_given_up() {
    let s = site(64, false, |_, _| Put::Store, |req, _, book| {
        if req.line.ends_with("/parts/1") {
            book.lock().unwrap().items.clear();
        }
        None
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    let r = run(&s, &image(150), yes);
    assert_eq!(r.result.unwrap_err(), ReplaceError::Gone);
    assert!(!s.lines().contains(&format!("DELETE /api/v1/media/{ITEM}")), "the item is never deleted by the app");
}

// ---- Cancel ----

#[test]
fn a_cancel_mid_way_gives_the_replace_up_and_leaves_the_item_stamped() {
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped bytes");
    let calls = RefCell::new(0);
    let r = run(&s, &image(150), |_, _| {
        *calls.borrow_mut() += 1;
        *calls.borrow() < 3
    });
    assert_eq!(r.result.unwrap_err(), ReplaceError::Cancelled);
    let lines = s.lines();
    assert_eq!(lines.last(), Some(&format!("DELETE /api/v1/media/{RID}")), "{lines:?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("DELETE")).count(), 1);
    let item = s.item(ITEM).unwrap();
    assert!(item.stamped && item.file == b"stamped bytes", "the item is as it was");
    assert_eq!(s.open_replaces(), 0);
}

// ---- The proof: the item's own read after every commit ----

#[test]
fn every_commit_is_followed_by_the_items_own_read_which_alone_confirms() {
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped");
    run(&s, &image(150), yes).result.expect("confirmed");
    let lines = s.lines();
    assert_eq!(lines[lines.len() - 2..], [format!("POST /api/v1/media/{RID}/commit"), format!("GET /api/v1/media/{ITEM}")]);
}

#[test]
fn a_lost_commit_that_swapped_is_confirmed_by_last_replace() {
    // The first commit swaps the files but its answer never arrives; the one sent again answers
    // the item, and the item's read names this replace as the last one swapped in.
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped");
    s.book.lock().unwrap().lose_commit_answers = 1;
    let item = image(150);
    let done = run(&s, &item, yes).result.expect("replaced");
    assert_eq!(done.link.as_deref(), Some(s.item(ITEM).unwrap().link.as_str()));
    let lines = s.lines();
    let commit = format!("POST /api/v1/media/{RID}/commit");
    assert_eq!(lines.iter().filter(|l| **l == commit).count(), 2, "{lines:?}");
    assert_eq!(lines.last(), Some(&format!("GET /api/v1/media/{ITEM}")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("DELETE")), "{lines:?}");
    assert_eq!(s.item(ITEM).unwrap().file, item.data);
}

#[test]
fn a_lost_commit_that_did_not_swap_cannot_be_told() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| (req.line == format!("POST /api/v1/media/{RID}/commit")).then_some(Answer::Drop));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
    assert!(s.item(ITEM).unwrap().stamped);
}

#[test]
fn a_lost_commit_overtaken_by_another_replace_cannot_be_told() {
    // Swapped in, answer lost, then another client's replace swapped in before it was sent again.
    let s = site(64, false, |_, _| Put::Store, |req, same, book| {
        if req.line == format!("POST /api/v1/media/{RID}/commit") && same == 1 {
            book.lock().unwrap().items.get_mut(ITEM).unwrap().last_replace = Some("med_ffffffffffffffffffffffff".into());
        }
        None
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    s.book.lock().unwrap().lose_commit_answers = 1;
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
}

#[test]
fn a_commit_answered_200_then_overtaken_by_another_replace_cannot_be_told() {
    let s = site(64, false, |_, _| Put::Store, |req, _, book| {
        if req.line == format!("GET /api/v1/media/{ITEM}") {
            let mut b = book.lock().unwrap();
            let item = b.items.get_mut(ITEM).unwrap();
            // Another client's replace, with a clean file of the same size, between the commit and the read.
            if item.last_replace.as_deref() == Some(RID) {
                item.last_replace = Some("med_ffffffffffffffffffffffff".into());
            }
        }
        None
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
}

#[test]
fn an_item_whose_site_stored_no_mark_with_the_same_size_and_a_lost_commit_that_never_swapped_cannot_be_told() {
    // The upgrade race: the item reads unmarked, its file is of the very size and type sent, and the
    // commit never took effect. Only `last_replace` could prove it, and it does not.
    let item = image(150);
    let s = site(64, false, |_, _| Put::Store, |req, _, _| (req.line == format!("POST /api/v1/media/{RID}/commit")).then_some(Answer::Drop));
    s.hold(ITEM, "image", "image/png", &item.data);
    s.book.lock().unwrap().items.get_mut(ITEM).unwrap().stamped = false;
    assert_eq!(run(&s, &item, yes).result.unwrap_err(), ReplaceError::Unconfirmed);
}

#[test]
fn a_site_without_last_replace_cannot_confirm() {
    let s = plain_site();
    s.hold(ITEM, "image", "image/png", b"stamped");
    s.book.lock().unwrap().no_last_replace = true;
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
}

#[test]
fn a_lost_commit_answer_with_the_item_gone_is_gone() {
    let s = site(64, false, |_, _| Put::Store, |req, same, book| {
        if req.line == format!("POST /api/v1/media/{RID}/commit") && same == 0 {
            book.lock().unwrap().items.clear();
            return Some(Answer::Drop);
        }
        None
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Gone);
}

#[test]
fn a_404_of_a_part_or_the_commit_is_gone_only_when_the_items_own_read_says_so() {
    for what in ["/parts/1", "/commit"] {
        let s = site(64, false, |_, _| Put::Store, move |req, _, _| req.line.ends_with(what).then(|| json_answer(404, GONE)));
        s.hold(ITEM, "image", "image/png", b"stamped");
        assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed, "{what}: the item is still there");
        assert!(s.lines().contains(&format!("GET /api/v1/media/{ITEM}")), "{what}");
        let s = site(64, false, |_, _| Put::Store, move |req, _, book| {
            if req.line.ends_with(what) {
                book.lock().unwrap().items.clear();
                return Some(json_answer(404, GONE));
            }
            None
        });
        s.hold(ITEM, "image", "image/png", b"stamped");
        assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Gone, "{what}: the item's own read says gone");
    }
}

#[test]
fn a_commit_answer_about_another_item_is_no_proof() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| {
        (req.line == format!("POST /api/v1/media/{RID}/commit")).then(|| json_answer(200, &json!({ "id": "med_bbbbbbbbbbbbbbbbbbbbbbbb", "path": "/i/x", "link": "https://img.example.com/i/x" }).to_string()))
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert!(run(&s, &image(150), yes).result.is_err());
}

// ---- The site's refusals ----

#[test]
fn each_refusal_of_the_create_is_told_apart() {
    for (code, want) in [
        ("replace_unavailable", ReplaceError::Unavailable),
        ("too_many_replaces", ReplaceError::TooManyOpen),
        ("too_large_to_restrict", ReplaceError::TooLargeToRestrict),
        ("media_too_large", ReplaceError::TooLarge),
        ("unauthorized", ReplaceError::SignedOut),
    ] {
        let s = site(64, false, |_, _| Put::Store, move |req, _, _| req.line.ends_with("/replace").then(|| refusal(code)));
        s.hold(ITEM, "image", "image/png", b"stamped");
        assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), want, "{code}");
        assert_eq!(s.lines().len(), 1, "{code}: nothing else sent");
    }
}

#[test]
fn too_large_to_restrict_at_the_commit_gives_the_replace_up() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then(|| refusal("too_large_to_restrict")));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::TooLargeToRestrict);
    assert_eq!(s.lines().last(), Some(&format!("DELETE /api/v1/media/{RID}")));
}

#[test]
fn a_refused_token_in_the_middle_of_the_parts_stops_and_gives_the_replace_up() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/parts/1").then(|| refusal("unauthorized")));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::SignedOut);
    assert_eq!(s.lines().last(), Some(&format!("DELETE /api/v1/media/{RID}")));
    assert!(s.item(ITEM).unwrap().stamped);
}
// ---- The item as it is now ----

#[test]
fn the_item_now_says_gone_stamped_or_clean() {
    let s = plain_site();
    assert_eq!(item_now(&s.base(), TOKEN, ITEM).unwrap(), ItemNow::Gone);
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(item_now(&s.base(), TOKEN, ITEM).unwrap(), ItemNow::Online { stamped: true });
    s.book.lock().unwrap().items.get_mut(ITEM).unwrap().stamped = false;
    assert_eq!(item_now(&s.base(), TOKEN, ITEM).unwrap(), ItemNow::Online { stamped: false });
    // An id that is no item's, an unexpected state and any 404 but the site's own "no such item"
    // cannot be told: never "gone".
    assert!(item_now(&s.base(), TOKEN, "med_../x").is_err());
    for code in ["no_route", "bare_404", "method"] {
        let other = site(64, false, |_, _| Put::Store, move |_, _, _| Some(refusal(code)));
        assert!(item_now(&other.base(), TOKEN, ITEM).is_err(), "{code}");
    }
    let uploading = site(64, false, |_, _| Put::Store, |_, _, _| Some(json_answer(200, &format!(r#"{{"id":"{ITEM}","state":"uploading","stamped":true}}"#))));
    assert!(item_now(&uploading.base(), TOKEN, ITEM).is_err());
    let refused = site(64, false, |_, _| Put::Store, |_, _, _| Some(json_answer(401, r#"{"error":"unauthorized"}"#)));
    assert_eq!(item_now(&refused.base(), TOKEN, ITEM).unwrap_err(), crate::publish::REJECTED_TOKEN);
}

#[test]
fn a_create_not_answered_by_the_route_says_the_site_cannot_replace() {
    for code in ["no_route", "bare_404", "method"] {
        let s = site(64, false, |_, _| Put::Store, move |req, _, _| req.line.ends_with("/replace").then(|| refusal(code)));
        s.hold(ITEM, "image", "image/png", b"stamped");
        assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unavailable, "{code}");
    }
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| json_answer(201, "not json")));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unavailable, "a body that is not the route's");
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/replace").then(|| refusal("subscription_ended")));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Ended);
}

#[test]
fn a_commit_404_whose_read_is_not_the_sites_own_answer_cannot_be_told() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| {
        if req.line.ends_with("/commit") {
            return Some(json_answer(404, GONE));
        }
        req.line.starts_with("GET /api/v1/media/").then(|| refusal("no_route"))
    });
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
}

#[test]
fn a_read_without_stamped_or_with_another_state_is_not_a_confirmed_replace() {
    for body in [r#"{"id":"ITEM","state":"online","bytes":150,"content_type":"image/png"}"#, r#"{"id":"ITEM","state":"closing","stamped":false,"bytes":150,"content_type":"image/png"}"#, r#"{"id":"ITEM","stamped":false,"bytes":150,"content_type":"image/png"}"#] {
        let body = body.replace("ITEM", ITEM);
        let s = site(64, false, |_, _| Put::Store, move |req, _, _| {
            if req.line.ends_with("/commit") {
                return Some(json_answer(404, GONE));
            }
            req.line.starts_with("GET /api/v1/media/").then(|| json_answer(200, &body))
        });
        s.hold(ITEM, "image", "image/png", b"stamped");
        assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Unconfirmed);
    }
}

#[test]
fn a_long_wait_on_the_commit_is_a_wait_not_an_unconfirmed_replace() {
    let s = site(64, false, |_, _| Put::Store, |req, _, _| req.line.ends_with("/commit").then(|| retry_answer(429, r#"{"error":"too_many_items"}"#, 900)));
    s.hold(ITEM, "image", "image/png", b"stamped");
    assert_eq!(run(&s, &image(150), yes).result.unwrap_err(), ReplaceError::Wait(Some(900)));
    assert!(!s.lines().contains(&format!("GET /api/v1/media/{ITEM}")));
}
