//! For the tests of "Replace stamped uploads with clean copies": a stand-in site on 127.0.0.1
//! that holds images and clips as the real site does, with the route that replaces an item's file
//! (`POST /api/v1/media/{id}/replace`, platform card P7, `src/media.ts` of the platform), and its
//! storage for parts sent straight there ([`Kit`]).
//!
//! What it follows of the real site, where the client can tell:
//! - a replace is an upload of its own: its id is another `med_` id, its parts, preview and
//!   commit go through the item routes with that id, and its commit answers with the ITEM's id,
//!   link and path; the replace's row is gone after it;
//! - a commit sent again after a lost answer answers 200 with the item while that replace is the
//!   last one swapped into it (the item's `last_replace`), else 404, as any request about it;
//! - the item keeps its id, link, title and who may view it; its file, type, size and stamp flag
//!   become the replace's (no `stamped` sent: false);
//! - a replace of an item that is not there (or not this workspace's) is 404 before the body is
//!   read; title, access or viewers in the body are 400; a replace needs room for both files
//!   (413 `storage_full` with the three numbers); a deleted item closes its open replaces;
//! - `DELETE /api/v1/media/{replace id}` gives a replace up and leaves the item alone;
//! - the owner's read of an item and a replace commit's 200 carry `last_replace`, the id of the
//!   replace last swapped into the item (null when none); a site not yet updated leaves it out
//!   (`no_last_replace`).
//!
//! Refusals the site gives from state the stand-in does not hold (409 `replace_unavailable`,
//! `too_many_replaces`, `too_large_to_restrict`, 413 `media_too_large`, 429, 401) are answered by
//! a test's `over` hook with the site's own bodies ([`refusal`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::direct_testkit::{Kit, Put};
use super::standin::{Answer, Seen, Standin, json_answer, standin};

pub(crate) const WS: &str = "ws_0123456789abcdef01234567";
pub(crate) const GONE: &str = r#"{"error":"not_found","detail":"no such item"}"#;

/// The site's own answer for a refusal by its code, as `src/media.ts` writes it.
pub(crate) fn refusal(code: &str) -> Answer {
    match code {
        "replace_unavailable" => json_answer(409, r#"{"error":"replace_unavailable","detail":"this server cannot replace an item's file until its database is upgraded; try again later"}"#),
        "too_many_replaces" => json_answer(409, r#"{"error":"too_many_replaces","detail":"this item has 3 replaces open; finish or delete one of them first"}"#),
        "too_large_to_restrict" => json_answer(409, r#"{"error":"too_large_to_restrict","detail":"a restricted item may have at most 8000000 bytes on this site; send a smaller file, or make the item public before replacing its file"}"#),
        "media_too_large" => json_answer(413, r#"{"error":"media_too_large","detail":"the file is too large","max_bytes":10,"max_side":8192}"#),
        "unauthorized" => json_answer(401, r#"{"error":"unauthorized"}"#),
        "subscription_ended" => json_answer(402, r#"{"error":"subscription_ended","detail":"the workspace's subscription has ended or its trial is over: it can view, download and delete, but not upload, publish or share"}"#),
        // An older site without the route: its own 404 with another detail, a bare 404, a 405.
        "no_route" => json_answer(404, r#"{"error":"not_found","detail":"no such route"}"#),
        "bare_404" => json_answer(404, ""),
        "method" => json_answer(405, ""),
        other => panic!("no such refusal in the kit: {other}"),
    }
}

/// One online item as the site holds it.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    pub(crate) kind: &'static str,
    pub(crate) content_type: String,
    pub(crate) bytes: usize,
    pub(crate) stamped: bool,
    pub(crate) link: String,
    pub(crate) path: String,
    pub(crate) file: Vec<u8>,
    pub(crate) preview: Option<Vec<u8>>,
    pub(crate) title: String,
    /// The replace last swapped into it.
    pub(crate) last_replace: Option<String>,
}

/// An open replace.
#[derive(Debug, Clone)]
struct Open {
    item: String,
    content_type: String,
    bytes: usize,
    parts: usize,
    stamped: bool,
    held: BTreeMap<usize, Vec<u8>>,
    preview: Option<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Book {
    pub(crate) stamp_uploads: bool,
    /// The workspace id `GET /api/v1/me` says; None leaves it out.
    pub(crate) workspace_id: Option<String>,
    /// `GET /api/v1/me` answers 401.
    pub(crate) refuse_token: bool,
    /// The version `GET /api/v1/me` says (the replace route came with 0.1.106); None leaves it out.
    pub(crate) version: Option<String>,
    pub(crate) items: HashMap<String, Held>,
    open: HashMap<String, Open>,
    next: usize,
    /// What is used of the allowance, and the allowance; None for no limit.
    pub(crate) allowance: Option<(u64, u64)>,
    /// So many replace commits take effect and then lose their answer (the connection drops).
    pub(crate) lose_commit_answers: usize,
    /// The site is not yet updated: its answers leave `last_replace` out.
    pub(crate) no_last_replace: bool,
}

pub(crate) struct Site {
    pub(crate) site: Standin,
    pub(crate) kit: Arc<Kit>,
    pub(crate) book: Arc<Mutex<Book>>,
}

/// A site whose parts are `part_bytes` long, that takes media parts straight to storage when
/// `direct`, and whose storage answers as `put` says. `over` may answer a request first, given
/// how many earlier requests had the same line.
pub(crate) fn site(part_bytes: usize, direct: bool, put: impl Fn(usize, usize) -> Put + Send + Sync + 'static, over: impl Fn(&Seen, usize, &Mutex<Book>) -> Option<Answer> + Send + Sync + 'static) -> Site {
    let kit = Arc::new(Kit::new(put));
    let book = Arc::new(Mutex::new(Book { workspace_id: Some(WS.to_string()), version: Some("0.1.106".into()), ..Default::default() }));
    let (kit2, book2) = (kit.clone(), book.clone());
    let site = standin(move |req, same| {
        if let Some(answer) = over(req, same, &book2) {
            return answer;
        }
        answer(req, part_bytes, direct, &kit2, &book2)
    });
    Site { site, kit, book }
}

/// A site with no failures: parts of 64 bytes, through the site.
pub(crate) fn plain_site() -> Site {
    site(64, false, |_, _| Put::Store, |_, _, _| None)
}

fn answer(req: &Seen, part_bytes: usize, direct: bool, kit: &Kit, book: &Mutex<Book>) -> Answer {
    let line = req.line.as_str();
    let mut b = book.lock().unwrap();
    if line == "GET /api/v1/me" {
        if b.refuse_token {
            return json_answer(401, r#"{"error":"unauthorized"}"#);
        }
        let mut me = json!({ "workspace": "W", "stamp_uploads": b.stamp_uploads });
        if let Some(v) = &b.version {
            me["version"] = json!(v);
        }
        if let Some(ws) = &b.workspace_id {
            me["workspace_id"] = json!(ws);
        }
        return json_answer(200, &me.to_string());
    }
    if line == "GET /api/v1/uploads/direct" {
        return json_answer(200, &json!({ "media": direct, "steps": false }).to_string());
    }
    let (method, path) = line.split_once(' ').unwrap_or_default();
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method, segs.as_slice()) {
        ("GET", ["api", "v1", "media", id]) => match b.items.get(*id) {
            Some(h) => {
                let mut out = json!({ "id": id, "kind": h.kind, "title": h.title, "content_type": h.content_type, "bytes": h.bytes, "stamped": h.stamped, "state": "online", "link": h.link, "path": h.path, "has_preview": h.preview.is_some() });
                // The owner's answer names the replace last swapped into the item, or null.
                if !b.no_last_replace {
                    out["last_replace"] = json!(h.last_replace);
                }
                json_answer(200, &out.to_string())
            }
            None => json_answer(404, GONE),
        },
        ("POST", ["api", "v1", "media", id, "replace"]) => {
            let id = id.to_string();
            let Some(item) = b.items.get(&id).cloned() else { return json_answer(404, GONE) };
            let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            if ["title", "access", "viewers"].iter().any(|f| body.get(f).is_some()) {
                return json_answer(400, r#"{"error":"bad_request","detail":"a replace keeps the item's title and who may view it; leave out title, access and viewers"}"#);
            }
            if body.get("kind").is_some_and(|k| k != item.kind) {
                return json_answer(400, r#"{"error":"bad_request","detail":"kind must be the kind of the item it replaces"}"#);
            }
            let bytes = body["bytes"].as_u64().unwrap_or(0) as usize;
            let content_type = body["content_type"].as_str().unwrap_or_default().to_string();
            let fits_kind = match item.kind {
                "image" => content_type == "image/png",
                _ => content_type == "video/mp4" || content_type == "image/gif",
            };
            if bytes == 0 || !fits_kind || body["width"].as_u64().is_none() || body["height"].as_u64().is_none() || (item.kind == "clip" && body["duration_ms"].as_u64().is_none()) {
                return json_answer(400, r#"{"error":"bad_request","detail":"the file's fields are not right"}"#);
            }
            if let Some((used, allowance)) = b.allowance
                && used + bytes as u64 > allowance
            {
                return json_answer(413, &json!({ "error": "storage_full", "detail": "no room", "used_bytes": used, "allowance_bytes": allowance, "needed_bytes": bytes }).to_string());
            }
            b.next += 1;
            let rid = format!("med_{:024x}", 0xabc000 + b.next);
            let parts = bytes.div_ceil(part_bytes);
            let stamped = body.get("stamped").and_then(Value::as_bool).unwrap_or(false);
            b.open.insert(rid.clone(), Open { item: id.clone(), content_type, bytes, parts, stamped, held: BTreeMap::new(), preview: None });
            let mut out = json!({ "id": rid, "parts": parts, "part_bytes": part_bytes, "replaces": id });
            if body.get("stamped").is_some() {
                out["stamped"] = json!(false);
            }
            json_answer(201, &out.to_string())
        }
        ("PUT", ["api", "v1", "media", rid, "parts", n]) => {
            if b.items.contains_key(*rid) {
                return json_answer(409, r#"{"error":"already_online","detail":"the item is online"}"#);
            }
            let Some(open) = b.open.get_mut(*rid) else { return json_answer(404, GONE) };
            let n: usize = n.parse().unwrap_or(usize::MAX);
            if n >= open.parts {
                return json_answer(404, r#"{"error":"not_found","detail":"no such part"}"#);
            }
            let length = if n + 1 < open.parts { part_bytes } else { open.bytes - part_bytes * (open.parts - 1) };
            if req.body.len() != length {
                return json_answer(400, r#"{"error":"bad_part","detail":"wrong length"}"#);
            }
            open.held.insert(n, req.body.clone());
            json_answer(204, "")
        }
        ("POST", ["api", "v1", "media", rid, "parts", n, what]) => {
            let Some(open) = b.open.get(*rid).cloned() else { return json_answer(404, GONE) };
            let n: usize = n.parse().unwrap_or(usize::MAX);
            if n >= open.parts {
                return json_answer(404, r#"{"error":"not_found","detail":"no such part"}"#);
            }
            let length = if n + 1 < open.parts { part_bytes } else { open.bytes - part_bytes * (open.parts - 1) };
            drop(b);
            if *what == "address" {
                kit.issue(n, &req.body, length, &open.content_type, "bad_part")
            } else {
                match kit.landed(n, &req.body) {
                    Ok(bytes) => {
                        if let Some(o) = book.lock().unwrap().open.get_mut(*rid) {
                            o.held.insert(n, bytes);
                        }
                        json_answer(204, "")
                    }
                    Err(answer) => answer,
                }
            }
        }
        ("PUT", ["api", "v1", "media", rid, "preview"]) => match b.open.get_mut(*rid) {
            Some(open) => {
                open.preview = Some(req.body.clone());
                json_answer(204, "")
            }
            None => json_answer(404, GONE),
        },
        ("POST", ["api", "v1", "media", rid, "commit"]) => {
            let Some(open) = b.open.get(*rid).cloned() else {
                // Sent again: the item's answer while this replace is the last swapped into it, else no item.
                return match b.items.iter().find(|(_, h)| h.last_replace.as_deref() == Some(*rid)) {
                    Some((id, h)) => json_answer(200, &json!({ "id": id, "link_id": "x", "kind": h.kind, "path": h.path, "link": h.link, "last_replace": rid }).to_string()),
                    None => json_answer(404, GONE),
                };
            };
            if (0..open.parts).any(|n| !open.held.contains_key(&n)) {
                return json_answer(409, r#"{"error":"incomplete","detail":"a part has not been sent"}"#);
            }
            let Some(item) = b.items.get_mut(&open.item) else {
                b.open.remove(*rid);
                return json_answer(404, GONE);
            };
            item.file = open.held.values().flatten().copied().collect();
            item.bytes = open.bytes;
            item.content_type = open.content_type.clone();
            item.stamped = open.stamped;
            item.preview = open.preview.clone();
            item.last_replace = Some(rid.to_string());
            let mut out = json!({ "id": open.item, "link_id": "x", "kind": item.kind, "path": item.path, "link": item.link });
            if !b.no_last_replace {
                out["last_replace"] = json!(rid);
            }
            b.open.remove(*rid);
            if b.lose_commit_answers > 0 {
                b.lose_commit_answers -= 1;
                return Answer::Drop;
            }
            json_answer(200, &out.to_string())
        }
        ("DELETE", ["api", "v1", "media", id]) => {
            if b.open.remove(*id).is_some() {
                return json_answer(204, "");
            }
            if b.items.remove(*id).is_some() {
                let id = id.to_string();
                b.open.retain(|_, o| o.item != id);
                return json_answer(204, "");
            }
            json_answer(404, GONE)
        }
        _ => json_answer(404, r#"{"error":"not_found","detail":"no such route"}"#),
    }
}

impl Site {
    pub(crate) fn base(&self) -> String {
        self.site.base()
    }
    pub(crate) fn lines(&self) -> Vec<String> {
        self.site.lines()
    }
    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.site.seen()
    }
    /// An online stamped item.
    pub(crate) fn hold(&self, id: &str, kind: &'static str, content_type: &str, file: &[u8]) {
        let link = format!("https://img.example.com/i/{}", &id[4..24]);
        let path = format!("/i/{}", &id[4..24]);
        let held = Held { kind, content_type: content_type.to_string(), bytes: file.len(), stamped: true, link, path, file: file.to_vec(), preview: Some(b"stamped preview".to_vec()), title: "Kept title".into(), last_replace: None };
        self.book.lock().unwrap().items.insert(id.to_string(), held);
    }
    pub(crate) fn item(&self, id: &str) -> Option<Held> {
        self.book.lock().unwrap().items.get(id).cloned()
    }
    pub(crate) fn set_stamp_uploads(&self, on: bool) {
        self.book.lock().unwrap().stamp_uploads = on;
    }
    pub(crate) fn open_replaces(&self) -> usize {
        self.book.lock().unwrap().open.len()
    }
    /// The bodies of every request to the site whose line starts with `prefix`.
    pub(crate) fn bodies(&self, prefix: &str) -> Vec<Vec<u8>> {
        self.seen().into_iter().filter(|s| s.line.starts_with(prefix)).map(|s| s.body).collect()
    }
}
