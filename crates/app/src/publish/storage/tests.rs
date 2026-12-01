//! The storage connection against stand-ins on 127.0.0.1: what one PUT carries (exactly the
//! headers the site's answer gave, the body, and never a credential), each answer's outcome, a
//! redirect that is never followed, and that no error, outcome or log line can ever print the
//! signed address. Also the site's answer about uploads straight to storage.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::publish::tests::{Answer, TOKEN, reply, stub};

/// In the path and in the query of every address the leak test uses: never to be printed.
const PATH_MARKER: &str = "PATHMARKER7f3qz";
const QUERY_MARKER: &str = "QUERYMARKER9k2wx";

const BODY: &[u8] = b"\x89PNG\r\n\x1a\nthe bytes of one part";

/// One request as the storage stand-in saw it: the request line, every header as sent (names in
/// lower case, in order) and the body.
#[derive(Debug, Clone)]
struct Seen {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// What the storage stand-in answers.
#[derive(Clone)]
enum Storage {
    Status(u16, Vec<(&'static str, String)>),
    /// Reads the request, then says nothing for this long.
    Hang(Duration),
}

struct StorageStub {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl StorageStub {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    /// An address on this stand-in, with both markers in it.
    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/bucket/m/{PATH_MARKER}/part-001.claim?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature={QUERY_MARKER}", self.port)
    }
}

/// A storage stand-in that records each request in full and answers with `answer`.
fn storage(answer: Storage) -> StorageStub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let Some(req) = read_full(&conn) else { continue };
            seen2.lock().unwrap().push(req);
            match &answer {
                Storage::Status(status, headers) => {
                    let mut out = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n");
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = conn.write_all(out.as_bytes());
                    let _ = conn.flush();
                }
                Storage::Hang(d) => std::thread::sleep(*d),
            }
        }
    });
    StorageStub { port, seen }
}

fn read_full(conn: &TcpStream) -> Option<Seen> {
    let mut r = BufReader::new(conn.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let line = line.trim_end().to_string();
    let mut headers = Vec::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (k, v) = h.split_once(':')?;
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
        if k == "content-length" {
            len = v.parse().ok()?;
        }
        headers.push((k, v));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some(Seen { line, headers, body })
}

/// The site's answer for one part, as `POST .../address` gives it, with `url` as the address.
fn answer_for(url: &str, body: &[u8]) -> Value {
    let sum = PartChecksum::of(body);
    json!({
        "address_id": "put_0123456789abcdef01234567",
        "url": url,
        "headers": {
            "content-length": body.len().to_string(),
            "content-type": "image/png",
            "if-none-match": "*",
            "x-amz-checksum-sha256": sum.base64(),
        },
        "expires_at": 1_790_000_000_000_i64,
    })
}

fn part_on(s: &StorageStub) -> PartAddress {
    PartAddress::from_answer(&answer_for(&s.address(), BODY)).expect("a good answer")
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_secs(5), request: Duration::from_millis(600) }
}

// ---- What one PUT carries ----

#[test]
fn the_put_carries_exactly_the_given_headers_and_body_and_no_credential() {
    let s = storage(Storage::Status(200, vec![]));
    let part = part_on(&s);
    assert_eq!(StorageClient::new().put_part(&part, BODY), PutOutcome::Stored);
    let seen = s.seen();
    assert_eq!(seen.len(), 1, "one request, no retry");
    let req = &seen[0];
    assert!(req.line.starts_with(&format!("PUT /bucket/m/{PATH_MARKER}/part-001.claim?")), "{}", req.line);
    assert!(req.line.contains(&format!("X-Amz-Signature={QUERY_MARKER}")), "the query is sent as given");
    assert_eq!(req.body, BODY);
    assert_eq!(req.header("content-length"), Some(BODY.len().to_string().as_str()));
    assert_eq!(req.header("content-type"), Some("image/png"));
    assert_eq!(req.header("if-none-match"), Some("*"));
    assert_eq!(req.header("x-amz-checksum-sha256"), Some(PartChecksum::of(BODY).base64().as_str()));
    assert_eq!(req.header("host"), Some(format!("127.0.0.1:{}", s.port).as_str()));
    for (name, _) in &req.headers {
        assert!(
            ["host", "content-length", "content-type", "if-none-match", "x-amz-checksum-sha256"].contains(&name.as_str()),
            "a header the site's answer did not give: {name}"
        );
    }
    let names: Vec<&str> = req.headers.iter().map(|(k, _)| k.as_str()).collect();
    for name in ["authorization", "cookie", "proxy-authorization", "user-agent", "accept"] {
        assert!(!names.contains(&name), "{name} was sent: {names:?}");
    }
    assert!(!format!("{:?}", req.headers).contains(TOKEN));
}

#[test]
fn a_part_whose_body_does_not_match_its_headers_is_never_sent() {
    let s = storage(Storage::Status(200, vec![]));
    let part = part_on(&s);
    // Other bytes of the same length: the checksum does not match.
    let mut other = BODY.to_vec();
    other[9] ^= 1;
    assert_eq!(StorageClient::new().put_part(&part, &other), PutOutcome::Failed(StorageError::BadHeaders));
    // Another length.
    assert_eq!(StorageClient::new().put_part(&part, &BODY[1..]), PutOutcome::Failed(StorageError::BadHeaders));
    assert!(s.seen().is_empty(), "nothing reached the storage");
}

#[test]
fn headers_that_carry_a_credential_or_steer_the_connection_are_refused() {
    let url = "https://storage.example/b/k?X-Amz-Signature=abc";
    for name in ["authorization", "Authorization", "cookie", "proxy-authorization", "host", "transfer-encoding", "connection", "set-cookie", "bad name", ""] {
        let mut a = answer_for(url, BODY);
        a["headers"][name] = json!("x");
        assert_eq!(PartAddress::from_answer(&a).unwrap_err(), StorageError::BadHeaders, "{name:?}");
    }
    // A value with a line break could add a header of its own.
    let mut a = answer_for(url, BODY);
    a["headers"]["content-type"] = json!("image/png\r\nauthorization: x");
    assert_eq!(PartAddress::from_answer(&a).unwrap_err(), StorageError::BadHeaders);
    // The headers the checks need must be there.
    for name in ["content-length", "x-amz-checksum-sha256"] {
        let mut a = answer_for(url, BODY);
        a["headers"].as_object_mut().unwrap().remove(name);
        assert_eq!(PartAddress::from_answer(&a).unwrap_err(), StorageError::BadHeaders, "{name}");
    }
    // A header that is not text.
    let mut a = answer_for(url, BODY);
    a["headers"]["if-none-match"] = json!(1);
    assert_eq!(PartAddress::from_answer(&a).unwrap_err(), StorageError::BadHeaders);
}

#[test]
fn the_sites_answer_is_read_strictly() {
    let url = "https://storage.example/b/k?X-Amz-Signature=abc";
    let good = PartAddress::from_answer(&answer_for(url, BODY)).unwrap();
    assert_eq!(good.address_id, "put_0123456789abcdef01234567");
    assert_eq!(good.expires_at_ms, 1_790_000_000_000);
    assert_eq!(good.headers.get("content-type"), Some("image/png"));

    for (key, value) in [("address_id", json!("put_xyz")), ("address_id", json!(5)), ("expires_at", json!("soon")), ("headers", json!([])), ("url", json!(7))] {
        let mut a = answer_for(url, BODY);
        a[key] = value;
        assert!(PartAddress::from_answer(&a).is_err(), "{key}");
    }
}

#[test]
fn only_https_or_loopback_http_addresses_are_taken() {
    for good in ["https://storage.example/b/k?X-Amz-Signature=a", "https://storage.example:8443/b/k", "http://127.0.0.1:9/b/k?x=1", "http://localhost:9/b", "http://[::1]:9/b"] {
        assert!(StorageAddress::parse(good).is_ok(), "{good}");
    }
    for bad in [
        "http://storage.example/b/k",
        "http://10.0.0.1/b/k",
        "ftp://storage.example/b",
        "https://user:pw@storage.example/b",
        "https://storage.example/b#frag",
        "https://storage.example/b k",
        "https:///b",
        "storage.example/b",
        "",
        "https://storage.example/b\r\nx: y",
        "https://storage.example\\b",
        "https://stor\u{e4}ge.example/b",
    ] {
        assert_eq!(StorageAddress::parse(bad).unwrap_err(), StorageError::BadAddress, "{bad:?}");
    }
    let long = format!("https://storage.example/{}", "a".repeat(MAX_ADDRESS_CHARS));
    assert_eq!(StorageAddress::parse(&long).unwrap_err(), StorageError::BadAddress);
}

// ---- What each answer means ----

#[test]
fn each_answer_maps_to_its_outcome() {
    let cases: [(u16, PutOutcome); 14] = [
        (200, PutOutcome::Stored),
        (201, PutOutcome::Stored),
        (204, PutOutcome::Stored),
        // An object is already at the key: only this address could have written it, and only these bytes.
        (412, PutOutcome::Stored),
        (401, PutOutcome::AskAgain(StorageError::Status(401))),
        (403, PutOutcome::AskAgain(StorageError::Status(403))),
        (400, PutOutcome::Failed(StorageError::Status(400))),
        (404, PutOutcome::Failed(StorageError::Status(404))),
        (411, PutOutcome::Failed(StorageError::Status(411))),
        (408, PutOutcome::Unreachable(StorageError::Status(408))),
        (429, PutOutcome::Unreachable(StorageError::Status(429))),
        (500, PutOutcome::Unreachable(StorageError::Status(500))),
        (502, PutOutcome::Unreachable(StorageError::Status(502))),
        (503, PutOutcome::Unreachable(StorageError::Status(503))),
    ];
    for (status, want) in cases {
        let s = storage(Storage::Status(status, vec![]));
        assert_eq!(StorageClient::new().put_part(&part_on(&s), BODY), want, "HTTP {status}");
        assert_eq!(s.seen().len(), 1, "HTTP {status}: one request, no retry");
    }
}

#[test]
fn a_redirect_is_not_followed() {
    let elsewhere = storage(Storage::Status(200, vec![]));
    for status in [301, 302, 303, 307, 308] {
        let to = format!("http://127.0.0.1:{}/elsewhere", elsewhere.port);
        let s = storage(Storage::Status(status, vec![("Location", to)]));
        assert_eq!(StorageClient::new().put_part(&part_on(&s), BODY), PutOutcome::Failed(StorageError::Redirect), "HTTP {status}");
        assert_eq!(s.seen().len(), 1);
    }
    assert!(elsewhere.seen().is_empty(), "the redirect was followed");
}

#[test]
fn a_storage_that_does_not_answer_is_unreachable_at_the_timeout() {
    let s = storage(Storage::Hang(Duration::from_secs(5)));
    let started = Instant::now();
    assert_eq!(StorageClient::with_timeouts(short()).put_part(&part_on(&s), BODY), PutOutcome::Unreachable(StorageError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn nobody_listening_is_unreachable() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let part = PartAddress::from_answer(&answer_for(&format!("http://127.0.0.1:{port}/b/{PATH_MARKER}?s={QUERY_MARKER}"), BODY)).unwrap();
    assert_eq!(StorageClient::new().put_part(&part, BODY), PutOutcome::Unreachable(StorageError::Connection));
}

#[test]
fn the_connection_is_built_to_its_rules() {
    let c = StorageClient::new();
    let https = c.https.config();
    assert!(https.https_only());
    assert_eq!(https.max_redirects(), 0);
    assert!(!https.max_redirects_will_error());
    assert!(https.proxy().is_none(), "no proxy, so no proxy credential either");
    assert!(matches!(https.tls_config().root_certs(), ureq::tls::RootCerts::PlatformVerifier));
    assert!(matches!(https.user_agent(), ureq::config::AutoHeaderValue::None));
    assert!(matches!(https.accept(), ureq::config::AutoHeaderValue::None));
    assert_eq!(https.timeouts().connect, Some(super::super::CONNECT_TIMEOUT));
    let local = c.loopback.config();
    assert!(!local.https_only());
    assert_eq!(local.max_redirects(), 0);
    assert!(local.proxy().is_none());
}

#[test]
fn the_checksum_has_both_forms_the_protocol_uses() {
    // The SHA-256 of "abc", a published test vector.
    let sum = PartChecksum::of(b"abc");
    assert_eq!(sum.hex(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sum.base64(), "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=");
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
}

// ---- The address is never printed ----

/// Fails when a marker of the address is anywhere in `text`.
fn assert_clean(what: &str, text: &str) {
    assert!(!text.contains(PATH_MARKER) && !text.contains(QUERY_MARKER), "{what} printed the address: {text}");
    assert!(!text.contains("X-Amz-Signature"), "{what} printed the query: {text}");
}

/// Every way an error or outcome can be written: shown, debugged, and as the crash log writes it.
fn assert_never_printed(case: &str, outcome: &PutOutcome) {
    assert_clean(case, &format!("{outcome:?}"));
    let error = match outcome {
        PutOutcome::Stored => return,
        PutOutcome::AskAgain(e) | PutOutcome::Unreachable(e) | PutOutcome::Failed(e) => e,
    };
    assert_clean(case, &format!("{error}"));
    assert_clean(case, &format!("{error:?}"));
    assert_clean(case, &format!("{error:#?}"));
    assert_clean(case, &error.to_string());
    let boxed: Box<dyn std::error::Error> = Box::new(error.clone());
    assert_clean(case, &format!("{boxed} {boxed:?}"));
    assert_clean(case, &crate::crash_log::log_line("2026-11-30 12:00:00", log::Level::Error, "mythicshot::publish::storage", &format!("{error}")));
    assert_clean(case, &crate::crash_log::log_line("2026-11-30 12:00:00", log::Level::Error, "mythicshot::publish::storage", &format!("{outcome:?}")));
    let panic = crate::crash_log::panic_text(None, false, "2026-11-30 12:00:00", &format!("panicked: {error}"), "storage.rs:1:1", &format!("{error:?}"), String::new);
    assert_clean(case, &panic.unwrap_or_default());
}

#[test]
fn no_failure_ever_prints_the_address() {
    let mut cases: Vec<(String, PutOutcome)> = Vec::new();

    let hang = storage(Storage::Hang(Duration::from_secs(5)));
    cases.push(("timeout".into(), StorageClient::with_timeouts(short()).put_part(&part_on(&hang), BODY)));

    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let refused = PartAddress::from_answer(&answer_for(&format!("http://127.0.0.1:{port}/b/{PATH_MARKER}/p?X-Amz-Signature={QUERY_MARKER}"), BODY)).unwrap();
    cases.push(("refused connection".into(), StorageClient::new().put_part(&refused, BODY)));

    for status in [400, 401, 403, 404, 412, 429, 500, 502, 503] {
        let s = storage(Storage::Status(status, vec![]));
        cases.push((format!("HTTP {status}"), StorageClient::new().put_part(&part_on(&s), BODY)));
    }
    for status in [301, 302, 307, 308] {
        let s = storage(Storage::Status(status, vec![("Location", format!("http://127.0.0.1:1/{PATH_MARKER}?{QUERY_MARKER}"))]));
        cases.push((format!("redirect {status}"), StorageClient::new().put_part(&part_on(&s), BODY)));
    }
    let s = storage(Storage::Status(200, vec![]));
    cases.push(("body that does not match".into(), StorageClient::new().put_part(&part_on(&s), b"other")));

    // The cases that must have failed did, so each error variant is covered.
    let kinds: Vec<String> = cases.iter().map(|(_, o)| format!("{o:?}")).collect();
    for kind in ["Timeout", "Connection", "Status(403)", "Status(503)", "Redirect", "BadHeaders"] {
        assert!(kinds.iter().any(|k| k.contains(kind)), "no case gave {kind}: {kinds:?}");
    }
    for (case, outcome) in &cases {
        assert_never_printed(case, outcome);
    }

    // Addresses refused before anything is sent.
    for bad in [format!("http://storage.example/{PATH_MARKER}?X-Amz-Signature={QUERY_MARKER}"), format!("https://u:p@storage.example/{PATH_MARKER}?X-Amz-Signature={QUERY_MARKER}"), format!("ftp://x/{PATH_MARKER}?{QUERY_MARKER}")] {
        let e = StorageAddress::parse(&bad).unwrap_err();
        assert_never_printed("bad address", &PutOutcome::Failed(e.clone()));
        let e = PartAddress::from_answer(&answer_for(&bad, BODY)).unwrap_err();
        assert_never_printed("bad address in an answer", &PutOutcome::Failed(e));
    }

    // Every variant, built directly, whatever caused it.
    for e in [StorageError::BadAddress, StorageError::BadAnswer, StorageError::BadHeaders, StorageError::Timeout, StorageError::Connection, StorageError::Tls, StorageError::Redirect, StorageError::Status(403), StorageError::Other] {
        assert_never_printed("variant", &PutOutcome::Failed(e));
    }
}

#[test]
fn the_address_and_what_holds_it_print_only_a_placeholder() {
    let raw = format!("https://storage.example/b/{PATH_MARKER}/p?X-Amz-Signature={QUERY_MARKER}");
    let address = StorageAddress::parse(&raw).unwrap();
    for text in [format!("{address}"), format!("{address:?}"), format!("{address:#?}"), address.to_string()] {
        assert_eq!(text, ADDRESS_PLACEHOLDER);
    }
    let part = PartAddress::from_answer(&answer_for(&raw, BODY)).unwrap();
    assert_clean("PartAddress", &format!("{part:?} {part:#?}"));
    assert!(format!("{part:?}").contains(ADDRESS_PLACEHOLDER));
}

/// The module's own code (not its tests) has no unwrap, expect or panic: a panic message there
/// could only come from the standard library, and none of its messages is given the address.
#[test]
fn the_module_cannot_panic_with_a_message_of_its_own() {
    let source = include_str!("../storage.rs");
    let code = source.split("#[cfg(test)]").next().unwrap();
    for banned in [".unwrap()", ".expect(", "panic!", "unreachable!", "todo!", "unimplemented!", "assert!", "assert_eq!", "dbg!", "println!", "eprintln!", "log::", "tracing::"] {
        assert!(!code.contains(banned), "storage.rs uses {banned}");
    }
}

// ---- Compile-level guarantees ----
//
// StorageAddress implements none of these, checked when this file compiles: if one were added,
// `_` below would have two candidates and the build would fail ("type annotations needed").
// - Serialize: an address can never be written into JSON, a settings file or a log record.
// - AsRef<str>, Borrow<str>, Deref, Into<String>: it can never be handed where a &str or String
//   goes, such as the site client's path (`Client::send` takes `&str`), so a storage address
//   cannot reach the site's agent with its sign-in, nor anything else.
// Clone is left out too, so the address is never copied around by accident.
// Its Display and Debug exist and print ADDRESS_PLACEHOLDER (tested above). The raw text is
// reachable only through `expose_for_put`, private to the module.
mod not_implemented {
    use super::StorageAddress;

    macro_rules! assert_not_impl {
        ($name:ident, $($bound:tt)+) => {
            #[allow(dead_code)]
            mod $name {
                use super::StorageAddress;
                trait AmbiguousIfImpl<A> {
                    fn some_item() {}
                }
                impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
                struct Invalid;
                impl<T: ?Sized + $($bound)+> AmbiguousIfImpl<Invalid> for T {}
                const _: fn() = || {
                    let _ = <StorageAddress as AmbiguousIfImpl<_>>::some_item;
                };
            }
        };
    }

    assert_not_impl!(serialize, serde::Serialize);
    assert_not_impl!(as_ref_str, AsRef<str>);
    assert_not_impl!(borrow_str, std::borrow::Borrow<str>);
    assert_not_impl!(deref, std::ops::Deref);
    assert_not_impl!(into_string, Into<String>);
    assert_not_impl!(clone, Clone);

    #[test]
    fn the_checks_above_compile() {
        let _ = std::mem::size_of::<StorageAddress>();
    }
}

// ---- Whether the site takes uploads straight to storage ----

#[test]
fn the_site_is_asked_once_with_its_sign_in() {
    let s = stub(|_, _| reply(200, r#"{"media":true,"steps":true}"#));
    assert_eq!(direct_uploads(&s.base, TOKEN), DirectUploads { media: true, steps: true });
    let reqs = s.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].line, "GET /api/v1/uploads/direct");
    assert_eq!(reqs[0].auth.as_deref(), Some(format!("Bearer {TOKEN}").as_str()));
}

#[test]
fn anything_but_a_plain_yes_is_no() {
    let no = DirectUploads { media: false, steps: false };
    let cases: [(u16, &str, DirectUploads); 12] = [
        (200, r#"{"media":true,"steps":false}"#, DirectUploads { media: true, steps: false }),
        (200, r#"{"media":false,"steps":true}"#, DirectUploads { media: false, steps: true }),
        (200, r#"{"media":true}"#, DirectUploads { media: true, steps: false }),
        (200, r#"{"media":false,"steps":false}"#, no),
        (200, r#"{"media":"true","steps":1}"#, no),
        (200, r#"[true]"#, no),
        (200, "not json", no),
        (200, "", no),
        (404, r#"{"error":"not_found"}"#, no),
        (401, r#"{"error":"unauthorized"}"#, no),
        (429, r#"{"media":true,"steps":true}"#, no),
        (500, r#"{"media":true,"steps":true}"#, no),
    ];
    for (status, body, want) in cases {
        let body = body.to_string();
        let s = stub(move |_, _| reply(status, &body));
        assert_eq!(direct_uploads(&s.base, TOKEN), want, "HTTP {status} {:?}", s.requests());
    }
    // A redirect is not followed and is no.
    let s = stub(|_, _| Answer::Reply(302, String::new(), vec![("Location", "http://127.0.0.1:1/".into())]));
    assert_eq!(direct_uploads(&s.base, TOKEN), no);
    // No answer at all, a bad server address or a bad token: no, without a fuss.
    let s = stub(|_, _| Answer::Drop);
    assert_eq!(direct_uploads(&s.base, TOKEN), no);
    assert_eq!(direct_uploads("http://storage.example", TOKEN), no);
    assert_eq!(direct_uploads(&s.base, "not a token"), no);
}
