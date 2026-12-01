//! The storage connection against stand-ins on 127.0.0.1: what one PUT carries (exactly the
//! headers the site's answer gave, the body, and never a credential), each answer's outcome, a
//! redirect that is never followed, and that no error, outcome or log line can ever print the
//! signed address. Also the site's answer about uploads straight to storage.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::publish::tests::TOKEN;

/// In the path and in the query of every address the leak test uses: never to be printed.
const PATH_MARKER: &str = "PATHMARKER7f3qz";
const QUERY_MARKER: &str = "QUERYMARKER9k2wx";
/// Both markers, for library errors built with text of their own.
const MARKED: &str = "https://storage.example/b/PATHMARKER7f3qz/p?X-Amz-Signature=QUERYMARKER9k2wx";

const BODY: &[u8] = b"\x89PNG\r\n\x1a\nthe bytes of one part";
/// The stand-ins are plain-http loopback sites, the only kind for which an http address is taken.
const LOCAL: SiteScheme = SiteScheme::LoopbackHttp;

// ---- Compile-time checks ----

// StorageError is a kind and at most a status code: Copy, and no bigger than 4 bytes, so it has
// no room for a String, a boxed error or anything else that could hold the address. Adding such a
// field to a variant breaks the build here.
const _: () = {
    const fn is_copy<T: Copy>() {}
    is_copy::<StorageError>();
    is_copy::<PutOutcome>();
    assert!(std::mem::size_of::<StorageError>() <= 4);
};

// ---- The stand-ins ----

/// One request as the stand-in saw it: the request line, every header as sent (names in lower
/// case, in order) and the body.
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

/// What the stand-in answers.
#[derive(Clone)]
enum Storage {
    /// A status, headers and a body.
    Status(u16, Vec<(&'static str, String)>, String),
    /// Reads the request, then says nothing until the stand-in is stopped.
    Hang,
    /// Reads the request, then closes the connection without a word.
    Drop,
}

fn status(code: u16) -> Storage {
    Storage::Status(code, vec![], String::new())
}

/// A stand-in on 127.0.0.1 that records each request in full. Dropping it stops its thread and
/// closes its socket, so nothing outlives the test.
struct StorageStub {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StorageStub {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    /// An address on this stand-in, with both markers in it.
    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/bucket/m/{PATH_MARKER}/part-001.claim?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature={QUERY_MARKER}", self.port)
    }
}

impl Drop for StorageStub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept; the thread sees the stop and ends, closing the listener.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn storage(answer: Storage) -> StorageStub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let (seen2, stop2) = (seen.clone(), stop.clone());
    let thread = std::thread::spawn(move || {
        for conn in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut conn) = conn else { continue };
            let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
            let Some(req) = read_full(&conn) else { continue };
            seen2.lock().unwrap().push(req);
            match &answer {
                Storage::Status(code, headers, body) => {
                    let mut out = format!("HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    out.push_str(body);
                    let _ = conn.write_all(out.as_bytes());
                    let _ = conn.flush();
                }
                Storage::Hang => {
                    let until = Instant::now() + Duration::from_secs(10);
                    while !stop2.load(Ordering::SeqCst) && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Storage::Drop => drop(conn),
            }
        }
    });
    StorageStub { port, seen, stop, thread: Some(thread) }
}

fn read_full(conn: &TcpStream) -> Option<Seen> {
    let mut r = BufReader::new(conn.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let line = line.trim_end().to_string();
    if line.is_empty() {
        return None;
    }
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

/// A port on 127.0.0.1 where nobody listens, held for as long as this lives: it is the local end
/// of a live connection, so no listener (of this test run or anyone else's) can take it meanwhile,
/// and a connection to it is refused.
struct ClosedPort {
    port: u16,
    _hold: (TcpListener, TcpStream, TcpStream),
}

fn closed_port() -> ClosedPort {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    ClosedPort { port: client.local_addr().unwrap().port(), _hold: (listener, client, server) }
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
    PartAddress::from_answer(&answer_for(&s.address(), BODY), LOCAL).expect("a good answer")
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_secs(5), request: Duration::from_millis(600) }
}

// ---- What one PUT carries ----

#[test]
fn the_put_carries_exactly_the_given_headers_and_body_and_no_credential() {
    let s = storage(status(200));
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
    let names: Vec<&str> = req.headers.iter().map(|(k, _)| k.as_str()).collect();
    for name in &names {
        assert!(["host", "content-length", "content-type", "if-none-match", "x-amz-checksum-sha256"].contains(name), "a header the site's answer did not give: {name}");
    }
    for name in ["authorization", "cookie", "proxy-authorization", "user-agent", "accept"] {
        assert!(!names.contains(&name), "{name} was sent: {names:?}");
    }
    assert!(!format!("{:?}", req.headers).contains(TOKEN));
}

#[test]
fn a_part_whose_body_does_not_match_its_headers_is_never_sent() {
    let s = storage(status(200));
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
fn only_the_four_signed_headers_are_taken() {
    let url = "https://storage.example/b/k?X-Amz-Signature=abc";
    for name in ["authorization", "Authorization", "cookie", "proxy-authorization", "host", "transfer-encoding", "connection", "cache-control", "content-encoding", "content-disposition", "x-amz-meta-a", "x-amz-acl", "expect", "bad name", ""] {
        let mut a = answer_for(url, BODY);
        a["headers"][name] = json!("x");
        assert_eq!(PartAddress::from_answer(&a, SiteScheme::Https).unwrap_err(), StorageError::BadHeaders, "{name:?}");
    }
    // Names in another case are the same names.
    let mut a = answer_for(url, BODY);
    let ct = a["headers"].as_object_mut().unwrap().remove("content-type").unwrap();
    a["headers"]["Content-Type"] = ct;
    assert_eq!(PartAddress::from_answer(&a, SiteScheme::Https).unwrap().headers.get("content-type"), Some("image/png"));
    // A value with a line break could add a header of its own.
    let mut a = answer_for(url, BODY);
    a["headers"]["content-type"] = json!("image/png\r\nauthorization: x");
    assert_eq!(PartAddress::from_answer(&a, SiteScheme::Https).unwrap_err(), StorageError::BadHeaders);
    // The headers the checks need must be there.
    for name in ["content-length", "x-amz-checksum-sha256"] {
        let mut a = answer_for(url, BODY);
        a["headers"].as_object_mut().unwrap().remove(name);
        assert_eq!(PartAddress::from_answer(&a, SiteScheme::Https).unwrap_err(), StorageError::BadHeaders, "{name}");
    }
    // A header that is not text.
    let mut a = answer_for(url, BODY);
    a["headers"]["if-none-match"] = json!(1);
    assert_eq!(PartAddress::from_answer(&a, SiteScheme::Https).unwrap_err(), StorageError::BadHeaders);
}

#[test]
fn the_headers_print_their_names_only() {
    let part = PartAddress::from_answer(&answer_for("https://storage.example/b/k", BODY), SiteScheme::Https).unwrap();
    let text = format!("{:?} {:#?}", part.headers, part.headers);
    assert!(text.contains("content-type") && text.contains("x-amz-checksum-sha256"), "{text}");
    for value in ["image/png", PartChecksum::of(BODY).base64().as_str(), &BODY.len().to_string()] {
        assert!(!text.contains(value), "{value} printed: {text}");
    }
}

#[test]
fn the_sites_answer_is_read_strictly() {
    let url = "https://storage.example/b/k?X-Amz-Signature=abc";
    let good = PartAddress::from_answer(&answer_for(url, BODY), SiteScheme::Https).unwrap();
    assert_eq!(good.address_id, "put_0123456789abcdef01234567");
    assert_eq!(good.expires_at_ms, 1_790_000_000_000);
    assert_eq!(good.headers.get("content-type"), Some("image/png"));

    for (key, value) in [("address_id", json!("put_xyz")), ("address_id", json!(5)), ("expires_at", json!("soon")), ("headers", json!([])), ("url", json!(7))] {
        let mut a = answer_for(url, BODY);
        a[key] = value;
        assert!(PartAddress::from_answer(&a, SiteScheme::Https).is_err(), "{key}");
    }
}

// ---- Which addresses are taken ----

#[test]
fn an_https_site_takes_only_https_addresses() {
    for good in ["https://storage.example/b/k?X-Amz-Signature=a", "https://storage.example:8443/b/k", "HTTPS://storage.example/b"] {
        assert!(StorageAddress::parse(good, SiteScheme::Https).is_ok(), "{good}");
    }
    for bad in [
        "http://127.0.0.1:9/b/k",
        "http://[::1]:9/b",
        "http://localhost:9/b",
        "http://storage.example/b/k",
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
        assert_eq!(StorageAddress::parse(bad, SiteScheme::Https).unwrap_err(), StorageError::BadAddress, "{bad:?}");
    }
    let long = format!("https://storage.example/{}", "a".repeat(MAX_ADDRESS_CHARS));
    assert_eq!(StorageAddress::parse(&long, SiteScheme::Https).unwrap_err(), StorageError::BadAddress);
}

#[test]
fn an_http_address_from_an_https_site_sends_nothing() {
    let s = storage(status(200));
    assert_eq!(PartAddress::from_answer(&answer_for(&s.address(), BODY), SiteScheme::Https).unwrap_err(), StorageError::BadAddress);
    assert!(s.seen().is_empty());
}

#[test]
fn a_loopback_http_site_also_takes_http_to_the_loopback_ip_literals_only() {
    for good in ["http://127.0.0.1:9/b/k?x=1", "http://[::1]:9/b", "https://storage.example/b"] {
        assert!(StorageAddress::parse(good, LOCAL).is_ok(), "{good}");
    }
    for bad in ["http://localhost:9/b", "http://LOCALHOST/b", "http://127.0.0.2/b", "http://10.0.0.1/b", "http://storage.example/b", "http://127.0.0.1.example/b"] {
        assert_eq!(StorageAddress::parse(bad, LOCAL).unwrap_err(), StorageError::BadAddress, "{bad}");
    }
}

#[test]
fn the_sites_own_address_says_which_rule_applies() {
    for (base, want) in [
        ("http://127.0.0.1:8787", SiteScheme::LoopbackHttp),
        ("http://localhost:8787/demo", SiteScheme::LoopbackHttp),
        ("http://[::1]:8787", SiteScheme::LoopbackHttp),
        ("https://127.0.0.1:8787", SiteScheme::Https),
        ("https://x.dev", SiteScheme::Https),
        ("http://x.dev", SiteScheme::Https),
        ("http://127.0.0.1.x.dev", SiteScheme::Https),
        ("not an address", SiteScheme::Https),
        ("", SiteScheme::Https),
    ] {
        assert_eq!(SiteScheme::of_base(base), want, "{base}");
    }
}

#[test]
fn the_rule_comes_from_the_sites_client() {
    let local = Client::new("http://127.0.0.1:8787", TOKEN, Timeouts::default()).unwrap();
    assert_eq!(SiteScheme::of_client(&local), SiteScheme::LoopbackHttp);
    let real = Client::new("https://x.dev", TOKEN, Timeouts::default()).unwrap();
    assert_eq!(SiteScheme::of_client(&real), SiteScheme::Https);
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
        (429, PutOutcome::Unreachable(StorageError::Status(429))),
        (408, PutOutcome::MaybeLanded(StorageError::Status(408))),
        (500, PutOutcome::MaybeLanded(StorageError::Status(500))),
        (502, PutOutcome::MaybeLanded(StorageError::Status(502))),
        (503, PutOutcome::MaybeLanded(StorageError::Status(503))),
    ];
    for (code, want) in cases {
        let s = storage(status(code));
        assert_eq!(StorageClient::new().put_part(&part_on(&s), BODY), want, "HTTP {code}");
        assert_eq!(s.seen().len(), 1, "HTTP {code}: one request, no retry");
    }
}

#[test]
fn a_redirect_is_not_followed() {
    let elsewhere = storage(status(200));
    for code in [301, 302, 303, 307, 308] {
        let to = format!("http://127.0.0.1:{}/elsewhere", elsewhere.port);
        let s = storage(Storage::Status(code, vec![("Location", to)], String::new()));
        assert_eq!(StorageClient::new().put_part(&part_on(&s), BODY), PutOutcome::Failed(StorageError::Redirect), "HTTP {code}");
        assert_eq!(s.seen().len(), 1);
    }
    assert!(elsewhere.seen().is_empty(), "the redirect was followed");
}

#[test]
fn a_storage_that_does_not_answer_may_have_the_part() {
    let s = storage(Storage::Hang);
    let started = Instant::now();
    assert_eq!(StorageClient::with_timeouts(short()).put_part(&part_on(&s), BODY), PutOutcome::MaybeLanded(StorageError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
}

#[test]
fn a_connection_closed_after_the_request_may_have_the_part() {
    let s = storage(Storage::Drop);
    let outcome = StorageClient::new().put_part(&part_on(&s), BODY);
    assert!(matches!(outcome, PutOutcome::MaybeLanded(_)), "{outcome:?}");
    assert_eq!(s.seen().len(), 1);
}

#[test]
fn nobody_listening_is_unreachable() {
    let closed = closed_port();
    let part = PartAddress::from_answer(&answer_for(&format!("http://127.0.0.1:{}/b/{PATH_MARKER}?s={QUERY_MARKER}", closed.port), BODY), LOCAL).unwrap();
    assert_eq!(StorageClient::new().put_part(&part, BODY), PutOutcome::Unreachable(StorageError::Connection));
}

#[test]
fn library_errors_map_by_when_they_happened() {
    use std::io::{Error as IoError, ErrorKind};
    use ureq::Error as E;
    use ureq::Timeout as T;
    let un = |e: StorageError| PutOutcome::Unreachable(e);
    let maybe = |e: StorageError| PutOutcome::MaybeLanded(e);
    let cases: Vec<(E, PutOutcome)> = vec![
        (E::Timeout(T::Resolve), un(StorageError::Timeout)),
        (E::Timeout(T::Connect), un(StorageError::Timeout)),
        (E::Timeout(T::Global), maybe(StorageError::Timeout)),
        (E::Timeout(T::SendRequest), maybe(StorageError::Timeout)),
        (E::Timeout(T::SendBody), maybe(StorageError::Timeout)),
        (E::Timeout(T::RecvResponse), maybe(StorageError::Timeout)),
        (E::HostNotFound, un(StorageError::Connection)),
        (E::ConnectionFailed, un(StorageError::Connection)),
        (E::Io(IoError::from(ErrorKind::ConnectionRefused)), un(StorageError::Connection)),
        (E::Io(IoError::from(ErrorKind::ConnectionReset)), maybe(StorageError::Connection)),
        (E::Io(IoError::from(ErrorKind::UnexpectedEof)), maybe(StorageError::Connection)),
        (E::Tls("x"), un(StorageError::Tls)),
        (E::TooManyRedirects, PutOutcome::Failed(StorageError::Redirect)),
        (E::BadUri("x".into()), PutOutcome::Failed(StorageError::BadAddress)),
        (E::RequireHttpsOnly("x".into()), PutOutcome::Failed(StorageError::BadAddress)),
        (E::BodyStalled, PutOutcome::Failed(StorageError::Other)),
    ];
    for (e, want) in cases {
        let text = format!("{e:?}");
        assert_eq!(PutOutcome::of_error(&e), want, "{text}");
    }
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
        PutOutcome::AskAgain(e) | PutOutcome::MaybeLanded(e) | PutOutcome::Unreachable(e) | PutOutcome::Failed(e) => e,
    };
    assert_clean(case, &format!("{error}"));
    assert_clean(case, &format!("{error:?}"));
    assert_clean(case, &format!("{error:#?}"));
    assert_clean(case, &error.to_string());
    let boxed: Box<dyn std::error::Error> = Box::new(*error);
    assert_clean(case, &format!("{boxed} {boxed:?}"));
    assert_clean(case, &crate::crash_log::log_line("2026-11-30 12:00:00", log::Level::Error, "mythicshot::publish::storage", &format!("{error}")));
    assert_clean(case, &crate::crash_log::log_line("2026-11-30 12:00:00", log::Level::Error, "mythicshot::publish::storage", &format!("{outcome:?}")));
    let panic = crate::crash_log::panic_text(None, false, "2026-11-30 12:00:00", &format!("panicked: {error}"), "storage.rs:1:1", &format!("{error:?}"), String::new);
    assert_clean(case, &panic.unwrap_or_default());
}

/// The library's errors that carry text of their own, the address in it: the mapping keeps none
/// of it. This is the test that fails if the mapping ever passes the library's text on.
#[test]
fn library_errors_holding_the_address_map_to_clean_errors() {
    use std::io::{Error as IoError, ErrorKind};
    use ureq::Error as E;
    // Sanity: each one really does print the markers as the library formats it.
    let errors: Vec<E> = vec![
        E::BadUri(MARKED.into()),
        E::RequireHttpsOnly(MARKED.into()),
        E::ConnectProxyFailed(MARKED.into()),
        E::Tls(MARKED),
        E::Io(IoError::new(ErrorKind::ConnectionRefused, MARKED)),
        E::Io(IoError::new(ErrorKind::ConnectionReset, MARKED)),
        E::Io(IoError::other(MARKED)),
        E::Other(Box::new(IoError::other(MARKED))),
    ];
    for e in &errors {
        let raw = format!("{e} {e:?}");
        assert!(raw.contains(PATH_MARKER) && raw.contains(QUERY_MARKER), "the library did not print it: {raw}");
        assert_never_printed("library error", &PutOutcome::of_error(e));
    }
}

#[test]
fn no_failure_ever_prints_the_address() {
    let mut cases: Vec<(String, PutOutcome)> = Vec::new();

    let hang = storage(Storage::Hang);
    cases.push(("timeout".into(), StorageClient::with_timeouts(short()).put_part(&part_on(&hang), BODY)));
    drop(hang);

    let closed = closed_port();
    let refused = PartAddress::from_answer(&answer_for(&format!("http://127.0.0.1:{}/b/{PATH_MARKER}/p?X-Amz-Signature={QUERY_MARKER}", closed.port), BODY), LOCAL).unwrap();
    cases.push(("refused connection".into(), StorageClient::new().put_part(&refused, BODY)));

    let dropped = storage(Storage::Drop);
    cases.push(("closed after the request".into(), StorageClient::new().put_part(&part_on(&dropped), BODY)));

    for code in [400, 401, 403, 404, 412, 429, 500, 502, 503] {
        let s = storage(status(code));
        cases.push((format!("HTTP {code}"), StorageClient::new().put_part(&part_on(&s), BODY)));
    }
    for code in [301, 302, 307, 308] {
        let s = storage(Storage::Status(code, vec![("Location", format!("http://127.0.0.1:1/{PATH_MARKER}?{QUERY_MARKER}"))], String::new()));
        cases.push((format!("redirect {code}"), StorageClient::new().put_part(&part_on(&s), BODY)));
    }
    let s = storage(status(200));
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
        let e = StorageAddress::parse(&bad, LOCAL).unwrap_err();
        assert_never_printed("bad address", &PutOutcome::Failed(e));
        let e = PartAddress::from_answer(&answer_for(&bad, BODY), LOCAL).unwrap_err();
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
    let address = StorageAddress::parse(&raw, SiteScheme::Https).unwrap();
    for text in [format!("{address}"), format!("{address:?}"), format!("{address:#?}"), address.to_string()] {
        assert_eq!(text, ADDRESS_PLACEHOLDER);
    }
    let part = PartAddress::from_answer(&answer_for(&raw, BODY), SiteScheme::Https).unwrap();
    assert_clean("PartAddress", &format!("{part:?} {part:#?}"));
    assert!(format!("{part:?}").contains(ADDRESS_PLACEHOLDER));
}

/// A tripwire, not a proof: it greps the module's own code (not its tests) for unwrap, expect,
/// panic and logging macros, so that adding one gets a second look. It does not see through
/// macros, other spellings or the standard library's own panics; the guarantee rests on the
/// address being ASCII-checked before any slicing and never formatted (see the module doc).
#[test]
fn tripwire_the_module_has_no_unwrap_panic_or_logging_of_its_own() {
    let source = include_str!("../storage.rs");
    let code = source.split("#[cfg(test)]").next().unwrap();
    for banned in [".unwrap()", ".expect(", "panic!", "unreachable!", "todo!", "unimplemented!", "assert!", "assert_eq!", "dbg!", "println!", "eprintln!", "log::", "tracing::"] {
        assert!(!code.contains(banned), "storage.rs uses {banned}");
    }
}

// ---- Compile-level guarantees for the address ----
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

fn site(code: u16, body: &str) -> StorageStub {
    storage(Storage::Status(code, vec![("Content-Type", "application/json".into())], body.to_string()))
}

#[test]
fn the_site_is_asked_once_with_its_sign_in() {
    let s = site(200, r#"{"media":true,"steps":true}"#);
    assert_eq!(direct_uploads(&s.base(), TOKEN), DirectUploads { media: true, steps: true });
    let seen = s.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].line.starts_with("GET /api/v1/uploads/direct "), "{}", seen[0].line);
    assert_eq!(seen[0].header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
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
    for (code, body, want) in cases {
        let s = site(code, body);
        assert_eq!(direct_uploads(&s.base(), TOKEN), want, "HTTP {code} {body}");
        assert_eq!(s.seen().len(), 1, "HTTP {code}: one request");
    }
    // A redirect is not followed and is no.
    let elsewhere = site(200, r#"{"media":true,"steps":true}"#);
    let s = storage(Storage::Status(302, vec![("Location", format!("{}/api/v1/uploads/direct", elsewhere.base()))], String::new()));
    assert_eq!(direct_uploads(&s.base(), TOKEN), no);
    assert!(elsewhere.seen().is_empty());
    // No answer at all, nobody listening, a bad server address or a bad token: no, without a fuss.
    let s = storage(Storage::Drop);
    assert_eq!(direct_uploads(&s.base(), TOKEN), no);
    let closed = closed_port();
    assert_eq!(direct_uploads(&format!("http://127.0.0.1:{}", closed.port), TOKEN), no);
    assert_eq!(direct_uploads("http://storage.example", TOKEN), no);
    assert_eq!(direct_uploads(&s.base(), "not a token"), no);
}
