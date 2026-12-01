//! Sending one part of a file straight to storage, on a connection of its own.
//!
//! A site with uploads straight to storage switched on (`GET /api/v1/uploads/direct`, see
//! [`direct_uploads`]) hands out, per part, a signed address that lets exactly one PUT of exactly
//! those bytes land at one key for two minutes. The flow, which the upload code drives:
//!
//! 1. Ask the site for an address: `POST .../parts/:n/address` (or `.../steps/:n/address`) with
//!    `{bytes, sha256}`, the SHA-256 as 64 hex characters ([`PartChecksum::hex`]), through the
//!    site's own client with its sign-in. Read the answer with [`PartAddress::from_answer`].
//! 2. Send the bytes with [`StorageClient::put_part`]: one PUT, the headers exactly as the site's
//!    answer gave them, nothing else.
//! 3. Report it to the site: `POST .../landed` with `{address_id}`, through the site's client.
//!
//! What this module guarantees, by its types rather than by care at each call:
//!
//! - The storage connection is its own agent ([`StorageClient`]). It has no sign-in to send: it is
//!   never given the token, it adds no header of its own (no user agent, no accept), the library
//!   has no cookie store in this build, it uses no proxy, and the headers taken from the site's
//!   answer may not include `authorization`, `cookie` or any header that steers the connection.
//!   It never follows a redirect, and speaks HTTPS only (plain HTTP to a loopback address only,
//!   for tests).
//! - The signed address ([`StorageAddress`]) cannot be printed: its `Debug` and `Display` give
//!   [`ADDRESS_PLACEHOLDER`], it has no `Serialize`, `Clone`, `AsRef<str>`, `Deref` or
//!   `Into<String>`, and its text is read only by the PUT here. So it can never be handed to the
//!   site's client, whose requests take a `&str` path.
//! - No error says where it was going: [`StorageError`] is a kind and at most a status code,
//!   never the library's message (which can hold the address). Nothing here unwraps, expects or
//!   panics with a message of its own, and no string holding the address is sliced, so a panic
//!   could not carry it into the crash log either.
//!
//! Nothing calls this yet; the upload flows take it up next.

// The upload flows that use this are the next cards; until then nothing outside the tests does.
#![cfg_attr(not(test), allow(dead_code))]

use std::fmt;

use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Client, Method, Timeouts, is_id, request_timeout, split_host_port};

/// What an address prints as, wherever it is printed.
pub const ADDRESS_PLACEHOLDER: &str = "[storage address]";
/// The longest address taken. A signed address is a few hundred characters.
pub const MAX_ADDRESS_CHARS: usize = 4096;
/// The site's path that says whether it takes uploads straight to storage.
pub const DIRECT_UPLOADS_PATH: &str = "/api/v1/uploads/direct";
/// Most headers taken from one answer; the protocol gives four.
const MAX_HEADERS: usize = 16;
const MAX_HEADER_NAME: usize = 64;
const MAX_HEADER_VALUE: usize = 1024;
/// Headers the site's answer may never set: a credential, or what steers the connection itself.
const FORBIDDEN_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie", "set-cookie", "host", "transfer-encoding", "connection", "keep-alive", "proxy-connection", "te", "trailer", "upgrade", "expect"];
/// The header that holds the byte count; the protocol signs it.
const LENGTH_HEADER: &str = "content-length";
/// The header that holds the part's SHA-256 in base64; the protocol signs it and the storage checks it.
const CHECKSUM_HEADER: &str = "x-amz-checksum-sha256";

// ---- The address ----

/// Skeleton.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteScheme {
    Https,
    LoopbackHttp,
}

impl SiteScheme {
    pub fn of_base(_base: &str) -> SiteScheme {
        SiteScheme::Https
    }
}

/// A signed storage address. It prints only as [`ADDRESS_PLACEHOLDER`] and gives its text to
/// nothing but the PUT in this module. Not `Clone`, not `Serialize`, no `AsRef<str>`.
pub struct StorageAddress(String);

impl StorageAddress {
    /// Takes `raw` when it is an `https://` address with a host and no user name or `#` (or
    /// `http://` to 127.0.0.1, `[::1]` or localhost), printable ASCII without spaces, at most
    /// [`MAX_ADDRESS_CHARS`] long. The error never holds `raw`.
    pub fn parse(raw: &str, _site: SiteScheme) -> Result<StorageAddress, StorageError> {
        if raw.is_empty() || raw.len() > MAX_ADDRESS_CHARS || !raw.bytes().all(|b| b.is_ascii_graphic()) || raw.contains(['#', '\\']) {
            return Err(StorageError::BadAddress);
        }
        // All ASCII from here on, so no split below can land inside a character.
        let (scheme, rest) = raw.split_once("://").ok_or(StorageError::BadAddress)?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(StorageError::BadAddress);
        }
        let authority = rest.split(['/', '?']).next().unwrap_or_default().to_ascii_lowercase();
        if authority.is_empty() || authority.contains('@') {
            return Err(StorageError::BadAddress);
        }
        let (host, port) = split_host_port(&authority).ok_or(StorageError::BadAddress)?;
        if let Some(p) = port
            && (p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) || !(1..=65535).contains(&p.parse::<u32>().unwrap_or(0)))
        {
            return Err(StorageError::BadAddress);
        }
        if scheme == "http" && !is_loopback(host) {
            return Err(StorageError::BadAddress);
        }
        // And the library must read it the same way.
        if ureq::http::Uri::try_from(raw).is_err() {
            return Err(StorageError::BadAddress);
        }
        Ok(StorageAddress(raw.to_string()))
    }

    /// Plain HTTP, which [`parse`](Self::parse) takes only to a loopback address.
    fn is_loopback_http(&self) -> bool {
        self.0.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    }

    /// The address's text, for the PUT in [`StorageClient::put_part`] and nothing else.
    fn expose_for_put(&self) -> &str {
        &self.0
    }
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "[::1]" | "localhost")
}

impl fmt::Debug for StorageAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(ADDRESS_PLACEHOLDER)
    }
}

impl fmt::Display for StorageAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(ADDRESS_PLACEHOLDER)
    }
}

// ---- The site's answer ----

/// The headers the site's answer says the PUT must carry, names in lower case. Only what the
/// protocol leaves to the site comes from here; what it fixes is checked: the byte count and the
/// checksum must be there and must match the body before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutHeaders(Vec<(String, String)>);

impl PutHeaders {
    /// Reads the answer's `headers` object. Refused (`BadHeaders`): not an object, more than
    /// [`MAX_HEADERS`], a name that is not letters, digits and hyphens or comes twice, a forbidden
    /// name ([`FORBIDDEN_HEADERS`]), a value that is not printable ASCII on one line, or no
    /// byte count or checksum.
    pub fn from_answer(headers: &Value) -> Result<PutHeaders, StorageError> {
        let map = headers.as_object().ok_or(StorageError::BadHeaders)?;
        if map.is_empty() || map.len() > MAX_HEADERS {
            return Err(StorageError::BadHeaders);
        }
        let mut out: Vec<(String, String)> = Vec::with_capacity(map.len());
        for (name, value) in map {
            let name = name.to_ascii_lowercase();
            if name.is_empty() || name.len() > MAX_HEADER_NAME || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || FORBIDDEN_HEADERS.contains(&name.as_str()) || out.iter().any(|(n, _)| *n == name) {
                return Err(StorageError::BadHeaders);
            }
            let value = value.as_str().ok_or(StorageError::BadHeaders)?;
            if value.is_empty() || value.len() > MAX_HEADER_VALUE || !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) || value.trim() != value {
                return Err(StorageError::BadHeaders);
            }
            out.push((name, value.to_string()));
        }
        let headers = PutHeaders(out);
        let length_ok = headers.get(LENGTH_HEADER).is_some_and(|v| v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit()));
        if !length_ok || headers.get(CHECKSUM_HEADER).is_none() {
            return Err(StorageError::BadHeaders);
        }
        Ok(headers)
    }

    /// The value of the header `name` (lower case), if the answer gave it.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Whether these headers are the ones for exactly `body`: its byte count and its SHA-256.
    fn match_body(&self, body: &[u8]) -> bool {
        self.get(LENGTH_HEADER) == Some(body.len().to_string().as_str()) && self.get(CHECKSUM_HEADER) == Some(PartChecksum::of(body).base64().as_str())
    }
}

/// One address for one part, as the site's `.../address` request answers it:
/// `{address_id, url, headers, expires_at}`. Its `Debug` shows the address as the placeholder.
#[derive(Debug)]
pub struct PartAddress {
    /// `put_` and 24 hex characters: what the report (`.../landed`) names.
    pub address_id: String,
    pub address: StorageAddress,
    pub headers: PutHeaders,
    /// When the address stops working, in milliseconds since 1970 by the site's clock (two
    /// minutes after it was signed). Not checked here: this computer's clock may differ.
    pub expires_at_ms: i64,
}

impl PartAddress {
    /// Reads the site's answer. An answer that is not exactly this shape is refused: `BadAnswer`
    /// for the id or the time, `BadAddress` for the address, `BadHeaders` for the headers. The
    /// error never holds any of it.
    pub fn from_answer(answer: &Value, site: SiteScheme) -> Result<PartAddress, StorageError> {
        let address_id = answer.get("address_id").and_then(Value::as_str).filter(|id| is_id(id, "put_")).ok_or(StorageError::BadAnswer)?;
        let url = answer.get("url").and_then(Value::as_str).ok_or(StorageError::BadAnswer)?;
        let expires_at_ms = answer.get("expires_at").and_then(Value::as_i64).filter(|ms| *ms > 0).ok_or(StorageError::BadAnswer)?;
        let address = StorageAddress::parse(url, site)?;
        let headers = PutHeaders::from_answer(answer.get("headers").unwrap_or(&Value::Null))?;
        Ok(PartAddress { address_id: address_id.to_string(), address, headers, expires_at_ms })
    }
}

// ---- The checksum ----

/// The SHA-256 of one part, in the two forms the protocol uses: hex in the request for an
/// address, base64 in the `x-amz-checksum-sha256` header the storage checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartChecksum([u8; 32]);

impl PartChecksum {
    pub fn of(bytes: &[u8]) -> PartChecksum {
        use sha2::Digest;
        PartChecksum(sha2::Sha256::digest(bytes).into())
    }

    /// 64 lower-case hex characters: the `sha256` of the request for an address.
    pub fn hex(&self) -> String {
        super::hex(self.0)
    }

    /// Standard base64 with padding (44 characters): the value of `x-amz-checksum-sha256`.
    pub fn base64(&self) -> String {
        base64(&self.0)
    }
}

/// Standard base64 (RFC 4648, with padding).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk.first().copied().unwrap_or(0), chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

// ---- Errors and outcomes ----

/// Why something with storage failed: a kind, and at most a status code. Never the library's
/// message, never the address or its query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    /// The address is not one this connection may use.
    BadAddress,
    /// The site's answer is not the shape the protocol gives.
    BadAnswer,
    /// The site's headers are unusable, or do not match the bytes to send.
    BadHeaders,
    /// No answer in time (the bytes may or may not have landed).
    Timeout,
    /// No connection: the name was not found, nobody listened, or the connection broke.
    Connection,
    /// The secure connection failed (certificate or TLS).
    Tls,
    /// The storage answered with a redirect, which is never followed.
    Redirect,
    /// The storage answered with this status.
    Status(u16),
    /// Anything else the library reported.
    Other,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::BadAddress => f.write_str("the storage address is not one that can be used"),
            StorageError::BadAnswer => f.write_str("the site's answer about storage was not understood"),
            StorageError::BadHeaders => f.write_str("the headers for storage are unusable or do not match the part"),
            StorageError::Timeout => f.write_str("the storage did not answer in time"),
            StorageError::Connection => f.write_str("could not connect to the storage"),
            StorageError::Tls => f.write_str("the secure connection to the storage failed (certificate or TLS problem)"),
            StorageError::Redirect => f.write_str("the storage answered with a redirect, which is not followed"),
            StorageError::Status(s) => write!(f, "the storage answered HTTP {s}"),
            StorageError::Other => f.write_str("the request to the storage failed"),
        }
    }
}

impl std::error::Error for StorageError {}

/// What one PUT came to, as the upload should act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOutcome {
    /// The part is in storage: report it to the site (`.../landed`). Also for 412, an object
    /// already at the key: only this address could have written it, and only these bytes (the
    /// key, length and checksum are signed), so the answer to an earlier try was lost. The site's
    /// check on the report decides either way.
    Stored,
    /// The storage refused the address (401, 403: expired or not accepted). Ask the site for a new
    /// address, or send the part through the site.
    AskAgain(StorageError),
    /// The storage could not be reached or is not working (timeout, no connection, TLS, 408, 429,
    /// 5xx). Send the part through the site, and stop trying storage for this upload. After a
    /// timeout the bytes may have landed: a report to the site settles it (`not_landed` if not).
    Unreachable(StorageError),
    /// Skeleton.
    MaybeLanded(StorageError),
    /// Anything else: a redirect, another status, headers that do not match the part, an address
    /// this connection will not use. Send the part through the site.
    Failed(StorageError),
}

impl PutOutcome {
    fn of_status(status: u16) -> PutOutcome {
        match status {
            200..=299 | 412 => PutOutcome::Stored,
            300..=399 => PutOutcome::Failed(StorageError::Redirect),
            401 | 403 => PutOutcome::AskAgain(StorageError::Status(status)),
            408 | 429 | 500..=599 => PutOutcome::Unreachable(StorageError::Status(status)),
            _ => PutOutcome::Failed(StorageError::Status(status)),
        }
    }

    /// The library's error by its kind only: its text is never read, since it can hold the address.
    fn of_error(e: &ureq::Error) -> PutOutcome {
        use ureq::Error as E;
        match e {
            E::Timeout(_) => PutOutcome::Unreachable(StorageError::Timeout),
            E::HostNotFound | E::ConnectionFailed | E::Io(_) => PutOutcome::Unreachable(StorageError::Connection),
            E::Tls(_) | E::Rustls(_) => PutOutcome::Unreachable(StorageError::Tls),
            E::TooManyRedirects | E::RedirectFailed => PutOutcome::Failed(StorageError::Redirect),
            E::RequireHttpsOnly(_) | E::BadUri(_) => PutOutcome::Failed(StorageError::BadAddress),
            E::StatusCode(s) => PutOutcome::of_status(*s),
            _ => PutOutcome::Failed(StorageError::Other),
        }
    }
}

// ---- The connection ----

/// The connection to storage: separate from the site's client, with no sign-in, no proxy, no
/// header of its own and no redirects. One per upload is plenty; it can send many parts.
pub struct StorageClient {
    /// For `https://` addresses: refuses anything else.
    https: ureq::Agent,
    /// For `http://` to a loopback address (tests).
    loopback: ureq::Agent,
    timeouts: Timeouts,
}

impl fmt::Debug for StorageClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StorageClient")
    }
}

impl Default for StorageClient {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageClient {
    /// The connection with the same timeouts as the site's client: 10 seconds to connect, 30 for
    /// a request, plus a second per 20 KB of body.
    pub fn new() -> StorageClient {
        Self::with_timeouts(Timeouts::default())
    }

    pub(super) fn with_timeouts(timeouts: Timeouts) -> StorageClient {
        StorageClient { https: agent(true, timeouts), loopback: agent(false, timeouts), timeouts }
    }

    /// One PUT of `body` to the part's address, with exactly the headers the site gave. Never
    /// retried here. Headers that do not match `body` (its length, its SHA-256) send nothing and
    /// answer `Failed(BadHeaders)`.
    pub fn put_part(&self, part: &PartAddress, body: &[u8]) -> PutOutcome {
        if !part.headers.match_body(body) {
            return PutOutcome::Failed(StorageError::BadHeaders);
        }
        let agent = if part.address.is_loopback_http() { &self.loopback } else { &self.https };
        let limit = Some(request_timeout(self.timeouts.request, body.len()));
        let mut request = agent.put(part.address.expose_for_put()).config().timeout_global(limit).build();
        for (name, value) in &part.headers.0 {
            // The library writes the byte count from the body itself; it was checked to be this one.
            if name != LENGTH_HEADER {
                request = request.header(name.as_str(), value.as_str());
            }
        }
        match request.send(body) {
            // The answer's body is not needed; dropping it closes the connection.
            Ok(resp) => PutOutcome::of_status(resp.status().as_u16()),
            Err(e) => PutOutcome::of_error(&e),
        }
    }
}

/// An agent for storage. `https_only` for every real address; the loopback agent alone allows
/// plain HTTP, and [`StorageAddress::parse`] gives it only loopback addresses.
fn agent(https_only: bool, timeouts: Timeouts) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(timeouts.connect))
        .timeout_global(Some(timeouts.request))
        // A redirect is answered as it is and is a failure: the bytes never go to a second address.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .https_only(https_only)
        // No proxy, so no proxy credential either. Behind a proxy that is required, the PUT fails
        // as Unreachable and the part goes through the site, which uses the proxy.
        .proxy(None)
        // Nothing but what the site's answer names (and the host and byte count).
        .user_agent(ureq::config::AutoHeaderValue::None)
        .accept(ureq::config::AutoHeaderValue::None)
        .accept_encoding(ureq::config::AutoHeaderValue::None)
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .build()
        .new_agent()
}

// ---- Asking the site ----

/// Whether the site takes uploads straight to storage: for parts of images and clips (`media`)
/// and for tours' step pictures (`steps`). Only a plain `true` is yes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectUploads {
    pub media: bool,
    pub steps: bool,
}

/// Asks the site `GET /api/v1/uploads/direct` with its sign-in. Anything but a 200 with a JSON
/// object (an older site's 404, a refused token, a redirect, no answer, a bad address or token)
/// is "no" for both, never an error: the upload then goes through the site as always.
pub fn direct_uploads(server: &str, token: &str) -> DirectUploads {
    match Client::new(server, token, Timeouts::default()) {
        Ok(client) => direct_uploads_on(&client),
        Err(_) => DirectUploads::default(),
    }
}

/// [`direct_uploads`] on a client the upload already has. One request, never retried, and it
/// leaves the "token refused" record alone (a refusal shows up on the upload's own requests).
pub(super) fn direct_uploads_on(client: &Client) -> DirectUploads {
    let Ok(reply) = client.send(Method::Get, DIRECT_UPLOADS_PATH, None) else {
        return DirectUploads::default();
    };
    if reply.status != 200 {
        return DirectUploads::default();
    }
    let Some(v) = reply.json().filter(Value::is_object) else {
        return DirectUploads::default();
    };
    let yes = |key: &str| v.get(key).and_then(Value::as_bool) == Some(true);
    DirectUploads { media: yes("media"), steps: yes("steps") }
}

#[cfg(test)]
mod tests;
