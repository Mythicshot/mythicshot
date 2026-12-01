//! For the upload tests: a stand-in storage and the site's side of uploads straight to storage
//! (handing out addresses, looking at what landed), shared by the image, clip and tour tests.
//! It follows the real site (`src/media-direct.ts`, `src/steps-direct.ts`, `src/direct-record.ts`
//! of the platform) where the client can tell: the declared length and SHA-256 are checked, a
//! second address for a part whose address is still live is `busy` for 181 seconds, three
//! addresses per part and eight open ones are the limits (`address_limit`), an address lives two
//! minutes, and the content type signed is the item's or the step's. The storage holds a PUT to
//! the length, the checksum and the content type the address was signed for, and never writes
//! over an object (`if-none-match: *`, 412).
//!
//! Every address handed out carries [`PATH_MARKER`] in its path and [`QUERY_MARKER`] in its query,
//! so a test can show that nothing anyone sees ever holds one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::standin::{Answer, Standin, json_answer, retry_answer, standin};
use super::storage::PartChecksum;

pub(crate) const PATH_MARKER: &str = "PATHMARKER5h1vd";
pub(crate) const QUERY_MARKER: &str = "QUERYMARKER8c4ne";
/// The real site's limits and lifetimes.
const PUTS_PER_PART: usize = 3;
const OPEN_PUTS: usize = 8;
const LIFETIME_MS: u64 = 120_000;
/// An address's life plus the signing margin, and one: the wait a `busy` names.
const BUSY_SECONDS: u32 = 181;

/// What the stand-in storage does with one PUT that matches what its address was signed for
/// (one that does not is refused as the real storage would: 400 for the checksum, 403 for the
/// content type, 412 when an object is already at the key).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Put {
    /// Keeps the bytes and answers 200.
    Store,
    /// Keeps nothing and answers this status.
    Refuse(u16),
    /// Keeps the bytes, then says nothing (the client times out).
    HangStored,
    /// Keeps nothing and says nothing.
    Hang,
}

#[derive(Debug, Clone)]
struct Issued {
    id: String,
    n: usize,
    key: String,
    sha256: String,
    content_type: String,
    landed: bool,
    /// Resolved without landing (a refused report): no longer live, never taken.
    resolved: bool,
}

impl Issued {
    fn open(&self) -> bool {
        !self.landed && !self.resolved
    }
}

#[derive(Default)]
struct Book {
    issued: Vec<Issued>,
    objects: HashMap<String, Vec<u8>>,
}

pub(crate) struct Kit {
    pub(crate) storage: Standin,
    book: Arc<Mutex<Book>>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Kit {
    /// A storage whose answer to the `attempt`-th address of part `n` (from 0) is `behave(n, attempt)`.
    pub(crate) fn new(behave: impl Fn(usize, usize) -> Put + Send + Sync + 'static) -> Kit {
        let book = Arc::new(Mutex::new(Book::default()));
        let book2 = book.clone();
        let storage = standin(move |req, _| {
            let key = req.path().to_string();
            let mut b = book2.lock().unwrap();
            let Some(issued) = b.issued.iter().find(|i| i.key == key).cloned() else { return json_answer(403, "") };
            let attempt = b.issued.iter().filter(|i| i.n == issued.n).position(|i| i.key == key).unwrap();
            let behaviour = behave(issued.n, attempt);
            if matches!(behaviour, Put::Store | Put::HangStored) {
                // The signed headers, as the storage holds the write to them.
                if req.header("content-type") != Some(issued.content_type.as_str()) || req.header("content-length") != Some(req.body.len().to_string().as_str()) {
                    return json_answer(403, "");
                }
                let sum = PartChecksum::of(&req.body);
                if sum.hex() != issued.sha256 || req.header("x-amz-checksum-sha256") != Some(sum.base64().as_str()) {
                    return json_answer(400, "");
                }
                if req.header("if-none-match") == Some("*") && b.objects.contains_key(&key) {
                    return json_answer(412, "");
                }
            }
            match behaviour {
                Put::Store => {
                    b.objects.insert(key, req.body.clone());
                    json_answer(200, "")
                }
                Put::Refuse(code) => json_answer(code, ""),
                Put::HangStored => {
                    b.objects.insert(key, req.body.clone());
                    Answer::Hang
                }
                Put::Hang => Answer::Hang,
            }
        });
        Kit { storage, book }
    }

    /// The site's answer to `POST .../address` of part `n`, `body` being the request's: the
    /// declared length must be `length` (else 400 `bad_length`), the SHA-256 64 hex characters;
    /// then `busy` for a live address of the part, then the limits; then an address for a write
    /// of `content_type`.
    pub(crate) fn issue(&self, n: usize, body: &[u8], length: usize, content_type: &str, bad_length: &str) -> Answer {
        let v: Value = serde_json::from_slice(body).unwrap_or_default();
        if v["bytes"].as_u64() != Some(length as u64) {
            return json_answer(400, &format!(r#"{{"error":"{bad_length}","detail":"the length differs"}}"#));
        }
        let Some(sha256) = v["sha256"].as_str().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_ascii_lowercase) else {
            return json_answer(400, r#"{"error":"bad_request","detail":"sha256 must be 64 hex characters"}"#);
        };
        let mut b = self.book.lock().unwrap();
        if b.issued.iter().any(|i| i.n == n && i.open()) {
            return retry_answer(429, r#"{"error":"busy","detail":"this part has an address that still works"}"#, BUSY_SECONDS);
        }
        if b.issued.iter().filter(|i| i.n == n).count() >= PUTS_PER_PART || b.issued.iter().filter(|i| i.open()).count() >= OPEN_PUTS {
            return retry_answer(429, r#"{"error":"address_limit","detail":"too many addresses"}"#, 3600);
        }
        let k = b.issued.len();
        let id = format!("put_{k:024x}");
        let key = format!("/b/{PATH_MARKER}/{n}/{k}");
        let sum = PartChecksum::from_hex(&sha256).unwrap();
        b.issued.push(Issued { id: id.clone(), n, key: key.clone(), sha256, content_type: content_type.to_string(), landed: false, resolved: false });
        let url = format!("{}{key}?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature={QUERY_MARKER}{k}", self.storage.base());
        let answer = json!({
            "address_id": id,
            "url": url,
            "headers": {
                "content-length": length.to_string(),
                "content-type": content_type,
                "if-none-match": "*",
                "x-amz-checksum-sha256": sum.base64(),
            },
            "expires_at": now_ms() + LIFETIME_MS,
        });
        json_answer(200, &answer.to_string())
    }

    /// The site's look for `POST .../landed` of part `n`: the bytes to take, or its refusal.
    pub(crate) fn landed(&self, n: usize, body: &[u8]) -> Result<Vec<u8>, Answer> {
        let v: Value = serde_json::from_slice(body).unwrap_or_default();
        let id = v["address_id"].as_str().unwrap_or_default();
        let mut b = self.book.lock().unwrap();
        let Some(at) = b.issued.iter().position(|i| i.id == id && i.n == n) else {
            return Err(json_answer(404, r#"{"error":"no_address","detail":"no such address for this part"}"#));
        };
        let issued = b.issued[at].clone();
        if issued.resolved {
            return Err(json_answer(409, r#"{"error":"superseded","detail":"this send did not take its place"}"#));
        }
        let Some(object) = b.objects.get(&issued.key).cloned() else {
            b.issued[at].resolved = true;
            return Err(json_answer(409, r#"{"error":"not_landed","detail":"nothing arrived for this address"}"#));
        };
        if PartChecksum::of(&object).hex() != issued.sha256 {
            b.issued[at].resolved = true;
            b.objects.remove(&issued.key);
            return Err(json_answer(400, r#"{"error":"bad_checksum","detail":"the part's content is not the SHA-256 declared for it"}"#));
        }
        b.issued[at].landed = true;
        Ok(object)
    }

    /// The storage's PUTs, as the part numbers they were for.
    pub(crate) fn puts(&self) -> Vec<usize> {
        let b = self.book.lock().unwrap();
        self.storage.seen().iter().filter_map(|s| b.issued.iter().find(|i| i.key == s.path()).map(|i| i.n)).collect()
    }

    /// The storage's requests, for a check that none carried a credential.
    pub(crate) fn storage_requests(&self) -> Vec<super::standin::Seen> {
        self.storage.seen()
    }
}

/// An address answer pointing at `port` on 127.0.0.1 where nobody listens, for the request `body`.
pub(crate) fn address_to(port: u16, body: &[u8], content_type: &str) -> Answer {
    let v: Value = serde_json::from_slice(body).unwrap();
    let sum = PartChecksum::from_hex(v["sha256"].as_str().unwrap()).unwrap();
    let answer = json!({
        "address_id": "put_000000000000000000000064",
        "url": format!("http://127.0.0.1:{port}/b/{PATH_MARKER}?X-Amz-Signature={QUERY_MARKER}"),
        "headers": { "content-length": v["bytes"].as_u64().unwrap().to_string(), "content-type": content_type, "if-none-match": "*", "x-amz-checksum-sha256": sum.base64() },
        "expires_at": now_ms() + LIFETIME_MS,
    });
    json_answer(200, &answer.to_string())
}

/// Fails when a marker of an address is anywhere in `text`.
pub(crate) fn assert_clean(what: &str, text: &str) {
    assert!(!text.contains(PATH_MARKER) && !text.contains(QUERY_MARKER), "{what} holds an address: {text}");
    assert!(!text.contains("X-Amz-Signature"), "{what} holds an address's query: {text}");
}
