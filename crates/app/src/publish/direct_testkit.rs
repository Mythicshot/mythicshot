//! For the upload tests: a stand-in storage and the site's side of uploads straight to storage
//! (handing out addresses, looking at what landed), shared by the image, clip and tour tests.
//! Every address handed out carries [`PATH_MARKER`] in its path and [`QUERY_MARKER`] in its query,
//! so a test can show that nothing anyone sees ever holds one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::standin::{Answer, Standin, json_answer, standin};

pub(crate) const PATH_MARKER: &str = "PATHMARKER5h1vd";
pub(crate) const QUERY_MARKER: &str = "QUERYMARKER8c4ne";

/// What the stand-in storage does with one PUT.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Put {
    /// Keeps the bytes and answers this status.
    Store(u16),
    /// Keeps nothing and answers this status.
    Refuse(u16),
    /// Keeps the bytes, then says nothing (the client times out).
    HangStored,
    /// Keeps nothing and says nothing.
    Hang,
    /// An object with other bytes is already at the key: 412, nothing kept.
    Taken412,
}

#[derive(Debug, Clone)]
struct Issued {
    id: String,
    n: usize,
    key: String,
    sha256: String,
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

fn sha256_hex(data: &[u8]) -> String {
    super::storage::PartChecksum::of(data).hex()
}

fn hex_to_base64(hex: &str) -> String {
    let bytes: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    super::storage::base64(&bytes)
}

impl Kit {
    /// A storage whose answer to the `attempt`-th address of part `n` (from 0) is `behave(n, attempt)`.
    pub(crate) fn new(behave: impl Fn(usize, usize) -> Put + Send + Sync + 'static) -> Kit {
        let book = Arc::new(Mutex::new(Book::default()));
        let book2 = book.clone();
        let storage = standin(move |req, _| {
            let key = req.path().to_string();
            let mut b = book2.lock().unwrap();
            let Some(issued) = b.issued.iter().find(|i| i.key == key).cloned() else { return json_answer(404, "") };
            let attempt = b.issued.iter().filter(|i| i.n == issued.n).position(|i| i.key == key).unwrap();
            match behave(issued.n, attempt) {
                Put::Store(code) => {
                    b.objects.insert(key, req.body.clone());
                    json_answer(code, "")
                }
                Put::Refuse(code) => json_answer(code, ""),
                Put::HangStored => {
                    b.objects.insert(key, req.body.clone());
                    Answer::Hang
                }
                Put::Hang => Answer::Hang,
                Put::Taken412 => {
                    b.objects.insert(key, b"other bytes".to_vec());
                    json_answer(412, "")
                }
            }
        });
        Kit { storage, book }
    }

    /// The site's 200 for `POST .../address` of part `n`, `body` being the request's.
    pub(crate) fn issue(&self, n: usize, body: &[u8]) -> Answer {
        let v: Value = serde_json::from_slice(body).unwrap();
        let sha256 = v["sha256"].as_str().unwrap().to_string();
        let bytes = v["bytes"].as_u64().unwrap();
        let mut b = self.book.lock().unwrap();
        let k = b.issued.len();
        let id = format!("put_{k:024x}");
        let key = format!("/b/{PATH_MARKER}/{n}/{k}");
        b.issued.push(Issued { id: id.clone(), n, key: key.clone(), sha256: sha256.clone() });
        let url = format!("{}{key}?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature={QUERY_MARKER}{k}", self.storage.base());
        let answer = json!({
            "address_id": id,
            "url": url,
            "headers": {
                "content-length": bytes.to_string(),
                "content-type": "application/octet-stream",
                "if-none-match": "*",
                "x-amz-checksum-sha256": hex_to_base64(&sha256),
            },
            "expires_at": 1_790_000_000_000_i64,
        });
        json_answer(200, &answer.to_string())
    }

    /// The site's look for `POST .../landed` of part `n`: the bytes to take, or its refusal.
    pub(crate) fn landed(&self, n: usize, body: &[u8]) -> Result<Vec<u8>, Answer> {
        let v: Value = serde_json::from_slice(body).unwrap_or_default();
        let id = v["address_id"].as_str().unwrap_or_default();
        let mut b = self.book.lock().unwrap();
        let Some(issued) = b.issued.iter().find(|i| i.id == id && i.n == n).cloned() else {
            return Err(json_answer(404, r#"{"error":"no_address","detail":"no such address for this part"}"#));
        };
        let Some(object) = b.objects.get(&issued.key).cloned() else {
            return Err(json_answer(409, r#"{"error":"not_landed","detail":"nothing arrived for this address"}"#));
        };
        if sha256_hex(&object) != issued.sha256 {
            b.objects.remove(&issued.key);
            return Err(json_answer(400, r#"{"error":"bad_checksum","detail":"the part's content is not the SHA-256 declared for it"}"#));
        }
        Ok(object)
    }

    /// How many addresses were handed out.
    pub(crate) fn issued(&self) -> usize {
        self.book.lock().unwrap().issued.len()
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

/// Fails when a marker of an address is anywhere in `text`.
pub(crate) fn assert_clean(what: &str, text: &str) {
    assert!(!text.contains(PATH_MARKER) && !text.contains(QUERY_MARKER), "{what} holds an address: {text}");
    assert!(!text.contains("X-Amz-Signature"), "{what} holds an address's query: {text}");
}
