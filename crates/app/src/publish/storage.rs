//! Sending one part of a file straight to storage, on a connection of its own.
//!
//! A site with uploads straight to storage switched on (`GET /api/v1/uploads/direct`, see
//! [`direct_uploads`]) hands out, per part, a signed address that lets exactly one PUT of exactly
//! those bytes land at one key for two minutes. The flow, which the upload code drives:
//!
//! 1. Ask the site for an address: `POST .../parts/:n/address` (or `.../steps/:n/address`) with
//!    `{bytes, sha256}`, the SHA-256 as 64 hex characters ([`PartChecksum::hex`]), through the
//!    site's own client with its sign-in. Read the answer with [`PartAddress::from_answer`],
//!    passing that client: which addresses are taken follows from the client's own address.
//! 2. Send the bytes with [`StorageClient::put_part`]: one PUT, the headers exactly as the site's
//!    answer gave them, nothing else.
//! 3. Act on the [`PutOutcome`]; on `Stored` or `MaybeLanded` report it to the site:
//!    `POST .../landed` with `{address_id}`, through the site's client. For both, a `not_landed`
//!    or `bad_checksum` answer to the report means: send the part through the site.
//!
//! A rule for the code that drives this: the site's raw answer to the address request (the reply
//! body and the JSON value parsed from it) holds the address in plain text. Drop it straight after
//! [`PartAddress::from_answer`], and never format, log, show or save it, nor put it in an error.
//! No upload state that is saved to disk may hold the address (or the [`PartAddress`]); a resumed
//! upload asks for a new address.
//!
//! What this module guarantees, by its types rather than by care at each call:
//!
//! - The storage connection is its own agent ([`StorageClient`]). It has no sign-in to send: it is
//!   never given the token, it adds no header of its own (no user agent, no accept), the library
//!   has no cookie store in this build, and it uses no proxy. The headers taken from the site's
//!   answer are only the four the protocol signs (`content-length`, `content-type`,
//!   `if-none-match`, `x-amz-checksum-sha256`). It never follows a redirect, and speaks HTTPS
//!   only; plain HTTP is taken only from a site that is itself plain HTTP on this computer (a
//!   test site), and then only to 127.0.0.1 or [::1].
//! - The signed address ([`StorageAddress`]) cannot be printed: its `Debug` and `Display` give
//!   [`ADDRESS_PLACEHOLDER`], it has no `Serialize`, `Clone`, `AsRef<str>`, `Deref` or
//!   `Into<String>`, and its text is read only by the PUT here. So it can never be handed to the
//!   site's client, whose requests take a `&str` path.
//! - No error says where it was going: [`StorageError`] is a kind and at most a status code (it is
//!   `Copy` and at most 4 bytes, checked when the tests compile), never the library's message,
//!   which can hold the address. Nothing here unwraps, expects or panics with a message of its
//!   own, and no string holding the address is sliced before it is known to be ASCII, so a panic
//!   could not carry it into the crash log either.
//! - The HTTP and TLS libraries can put a request's address in their own debug and trace lines.
//!   The guarantee depends on `crash_log` never writing a line below an error from them
//!   (`network_library_refuses` in `crash_log`, applied whatever the max level); keep it that way.
//!
//! [`Direct`] drives one upload's parts through all of this; the image and clip flow
//! ([`super::share`]) and the tour flow (its step pictures; the logo stays on the site) use it.

use std::fmt;
use std::io::ErrorKind;

use serde_json::Value;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Client, Method, Timeouts, is_id, request_timeout, split_host_port};

/// What an address prints as, wherever it is printed.
pub const ADDRESS_PLACEHOLDER: &str = "[storage address]";
/// The longest address taken. A signed address is a few hundred characters.
pub const MAX_ADDRESS_CHARS: usize = 4096;
/// The site's path that says whether it takes uploads straight to storage.
pub const DIRECT_UPLOADS_PATH: &str = "/api/v1/uploads/direct";
/// The only headers taken from the site's answer: exactly the ones the protocol signs.
pub const SIGNED_HEADERS: [&str; 4] = [LENGTH_HEADER, "content-type", "if-none-match", CHECKSUM_HEADER];
const MAX_HEADER_VALUE: usize = 1024;
/// The header that holds the byte count.
const LENGTH_HEADER: &str = "content-length";
/// The header that holds the part's SHA-256 in base64; the storage checks it.
const CHECKSUM_HEADER: &str = "x-amz-checksum-sha256";

// ---- The address ----

/// Which storage addresses a site may hand out: what its own address says about it. Private to
/// this module, so no caller can claim a loopback site for an https one: it is always derived
/// from the site's client ([`SiteScheme::of_client`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiteScheme {
    /// Every real site: storage addresses must be `https://`.
    Https,
    /// A site at `http://` on this computer (127.0.0.1, [::1] or localhost), which only tests and
    /// local development use: `http://` storage addresses to 127.0.0.1 or [::1] are taken too.
    LoopbackHttp,
}

impl SiteScheme {
    /// The rule for a site at `base` (as the site's client holds it). Anything that is not
    /// plainly a loopback `http://` address is `Https`: a user name, a port that is not 1 to 5
    /// digits in 1..=65535, or anything but ASCII.
    fn of_base(base: &str) -> SiteScheme {
        let Some(rest) = base.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).and_then(|_| base.get(7..)) else {
            return SiteScheme::Https;
        };
        if !rest.is_ascii() {
            return SiteScheme::Https;
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default().to_ascii_lowercase();
        if authority.contains('@') {
            return SiteScheme::Https;
        }
        match split_host_port(&authority) {
            Some(("127.0.0.1" | "[::1]" | "localhost", port)) if port.is_none_or(valid_port) => SiteScheme::LoopbackHttp,
            _ => SiteScheme::Https,
        }
    }

    /// The rule for the site this client talks to.
    fn of_client(client: &Client) -> SiteScheme {
        SiteScheme::of_base(&client.base)
    }
}

/// A signed storage address. It prints only as [`ADDRESS_PLACEHOLDER`] and gives its text to
/// nothing but the PUT in this module. Not `Clone`, not `Serialize`, no `AsRef<str>`.
pub struct StorageAddress(String);

/// A port as an address may give it: 1 to 5 digits, 1..=65535.
fn valid_port(p: &str) -> bool {
    !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) && (1..=65535).contains(&p.parse::<u32>().unwrap_or(0))
}

impl StorageAddress {
    /// Takes `raw` when it is an `https://` address with a host and no user name or `#`, printable
    /// ASCII without spaces, at most [`MAX_ADDRESS_CHARS`] long. The error never holds `raw`.
    /// `http://` is taken only when the site is [`SiteScheme::LoopbackHttp`], and then only to the
    /// IP literals 127.0.0.1 and [::1] (never a name such as localhost).
    fn parse_for(raw: &str, site: SiteScheme) -> Result<StorageAddress, StorageError> {
        if raw.is_empty() || raw.len() > MAX_ADDRESS_CHARS || !raw.bytes().all(|b| b.is_ascii_graphic()) || raw.contains(['#', '\\']) {
            return Err(StorageError::BadAddress);
        }
        // All ASCII from here on, so no split below can land inside a character.
        let (scheme, rest) = raw.split_once("://").ok_or(StorageError::BadAddress)?;
        let scheme = scheme.to_ascii_lowercase();
        let plain = match scheme.as_str() {
            "https" => false,
            "http" if site == SiteScheme::LoopbackHttp => true,
            _ => return Err(StorageError::BadAddress),
        };
        let authority = rest.split(['/', '?']).next().unwrap_or_default().to_ascii_lowercase();
        if authority.is_empty() || authority.contains('@') {
            return Err(StorageError::BadAddress);
        }
        let (host, port) = split_host_port(&authority).ok_or(StorageError::BadAddress)?;
        if port.is_some_and(|p| !valid_port(p)) {
            return Err(StorageError::BadAddress);
        }
        if plain && !matches!(host, "127.0.0.1" | "[::1]") {
            return Err(StorageError::BadAddress);
        }
        // And the library must read it the same way.
        if ureq::http::Uri::try_from(raw).is_err() {
            return Err(StorageError::BadAddress);
        }
        Ok(StorageAddress(raw.to_string()))
    }

    /// Plain HTTP, which [`parse_for`](Self::parse_for) takes only to a loopback IP for a loopback site.
    fn is_loopback_http(&self) -> bool {
        self.0.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    }

    /// The address's text, for the PUT in [`StorageClient::put_part`] and nothing else.
    fn expose_for_put(&self) -> &str {
        &self.0
    }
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

/// The headers the site's answer says the PUT must carry: only the four the protocol signs
/// ([`SIGNED_HEADERS`]), names in lower case. The byte count and the checksum must be there and
/// must match the body before anything is sent. `Debug` prints the names only.
#[derive(Clone, PartialEq, Eq)]
pub struct PutHeaders(Vec<(String, String)>);

impl PutHeaders {
    /// Reads the answer's `headers` object. Refused (`BadHeaders`): not an object, a name that is
    /// not one of [`SIGNED_HEADERS`] (in any case) or comes twice, a value that is not printable
    /// ASCII on one line, a byte count that is not digits, or any of the four missing.
    pub fn from_answer(headers: &Value) -> Result<PutHeaders, StorageError> {
        let map = headers.as_object().ok_or(StorageError::BadHeaders)?;
        let mut out: Vec<(String, String)> = Vec::with_capacity(map.len());
        for (name, value) in map {
            let name = name.to_ascii_lowercase();
            if !SIGNED_HEADERS.contains(&name.as_str()) || out.iter().any(|(n, _)| *n == name) {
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
        if !length_ok || SIGNED_HEADERS.iter().any(|name| headers.get(name).is_none()) {
            return Err(StorageError::BadHeaders);
        }
        Ok(headers)
    }

    /// The value of the header `name` (lower case), if the answer gave it.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Whether these headers are the ones for a body of `length` bytes whose SHA-256 is `sum`.
    fn match_body(&self, length: usize, sum: &PartChecksum) -> bool {
        self.get(LENGTH_HEADER) == Some(length.to_string().as_str()) && self.get(CHECKSUM_HEADER) == Some(sum.base64().as_str())
    }
}

impl fmt::Debug for PutHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter().map(|(n, _)| n)).finish()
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
}

impl PartAddress {
    /// Reads the answer `site` (the client that asked) got. An answer that is not exactly this
    /// shape is refused: `BadAnswer` for the id or the time (`expires_at`, required but not kept:
    /// this computer's clock may differ from the site's, so the storage's 403 is what counts), `BadAddress` for the address (an
    /// `http://` one only from a loopback `http://` site, see [`StorageAddress::parse_for`]),
    /// `BadHeaders` for the headers. The error never holds any of it. Drop the answer straight
    /// after this (see the module doc).
    pub(super) fn from_answer(answer: &Value, site: &Client) -> Result<PartAddress, StorageError> {
        Self::from_answer_for(answer, SiteScheme::of_client(site))
    }

    fn from_answer_for(answer: &Value, site: SiteScheme) -> Result<PartAddress, StorageError> {
        let address_id = answer.get("address_id").and_then(Value::as_str).filter(|id| is_id(id, "put_")).ok_or(StorageError::BadAnswer)?;
        let url = answer.get("url").and_then(Value::as_str).ok_or(StorageError::BadAnswer)?;
        answer.get("expires_at").and_then(Value::as_i64).filter(|ms| *ms > 0).ok_or(StorageError::BadAnswer)?;
        let address = StorageAddress::parse_for(url, site)?;
        let headers = PutHeaders::from_answer(answer.get("headers").unwrap_or(&Value::Null))?;
        Ok(PartAddress { address_id: address_id.to_string(), address, headers })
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

    /// From exactly 64 ASCII hex digits in either case, as the tour flow holds a step's hash.
    pub fn from_hex(hex: &str) -> Option<PartChecksum> {
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(PartChecksum(out))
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
pub(super) fn base64(bytes: &[u8]) -> String {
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
/// message, never the address or its query. `Copy` and at most 4 bytes, so no variant can hold text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageError {
    /// The address is not one this connection may use.
    BadAddress,
    /// The site's answer is not the shape the protocol gives.
    BadAnswer,
    /// The site's headers are unusable, or do not match the bytes to send.
    BadHeaders,
    /// No answer in time.
    Timeout,
    /// No connection, or it broke.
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
            StorageError::Connection => f.write_str("the connection to the storage failed"),
            StorageError::Tls => f.write_str("the secure connection to the storage failed (certificate or TLS problem)"),
            StorageError::Redirect => f.write_str("the storage answered with a redirect, which is not followed"),
            StorageError::Status(s) => write!(f, "the storage answered HTTP {s}"),
            StorageError::Other => f.write_str("the request to the storage failed"),
        }
    }
}

impl std::error::Error for StorageError {}

/// What one PUT came to, and what the upload does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOutcome {
    /// The part is in storage: report it to the site (`.../landed`). Also for 412, an object
    /// already at the key: only this address could have written it, and only these bytes (the
    /// key, length and checksum are signed), so the answer to an earlier try was lost. The site's
    /// check on the report decides either way.
    Stored,
    /// The request may have been under way when it failed (a timeout after the connect timeout,
    /// the connection broken, the network gone, 408 or 5xx), so the part may be in storage. Report
    /// `landed` first: on success the part is done; on `not_landed` or `bad_checksum` send it
    /// through the site.
    MaybeLanded(StorageError),
    /// Nothing can have been stored: the name was not found, the connection was refused, the
    /// connect timeout passed, the secure connection failed, or 429. Send the part through the site,
    /// and stop trying storage for this upload.
    Unreachable(StorageError),
    /// Anything else: the storage refused the address (401, 403: expired or not accepted; a new
    /// one cannot be had, as the site holds a part's address for its whole life), a redirect,
    /// another status, headers that do not match the part, an address this connection will not
    /// use. Send the part through the site, and stop trying storage for this upload.
    Failed(StorageError),
}

impl PutOutcome {
    fn of_status(status: u16) -> PutOutcome {
        match status {
            200..=299 | 412 => PutOutcome::Stored,
            300..=399 => PutOutcome::Failed(StorageError::Redirect),
            429 => PutOutcome::Unreachable(StorageError::Status(status)),
            408 | 500..=599 => PutOutcome::MaybeLanded(StorageError::Status(status)),
            _ => PutOutcome::Failed(StorageError::Status(status)),
        }
    }

    /// The library's error by its kind only: its text is never read, since it can hold the
    /// address. Failures while finding or connecting to the storage are `Unreachable`; failures
    /// once the request may have begun are `MaybeLanded`.
    fn of_error(e: &ureq::Error) -> PutOutcome {
        use ureq::Error as E;
        use ureq::Timeout as T;
        match e {
            E::Timeout(T::Resolve | T::Connect) => PutOutcome::Unreachable(StorageError::Timeout),
            E::Timeout(_) => PutOutcome::MaybeLanded(StorageError::Timeout),
            E::HostNotFound | E::ConnectionFailed => PutOutcome::Unreachable(StorageError::Connection),
            E::Io(io) if before_sending(io.kind()) => PutOutcome::Unreachable(StorageError::Connection),
            E::Io(_) => PutOutcome::MaybeLanded(StorageError::Connection),
            E::Tls(_) | E::Rustls(_) => PutOutcome::Unreachable(StorageError::Tls),
            E::TooManyRedirects | E::RedirectFailed => PutOutcome::Failed(StorageError::Redirect),
            E::RequireHttpsOnly(_) | E::BadUri(_) => PutOutcome::Failed(StorageError::BadAddress),
            E::StatusCode(s) => PutOutcome::of_status(*s),
            _ => PutOutcome::Failed(StorageError::Other),
        }
    }
}

/// I/O failures that can only happen while connecting, before a byte of the request was sent.
/// The network becoming unreachable or down can also happen mid-request, so it is not here.
fn before_sending(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::ConnectionRefused | ErrorKind::AddrNotAvailable | ErrorKind::AddrInUse)
}

// ---- The connection ----

/// The connection to storage: separate from the site's client, with no sign-in, no proxy, no
/// header of its own and no redirects. One per upload is plenty; it can send many parts.
pub struct StorageClient {
    /// For `https://` addresses: refuses anything else.
    https: ureq::Agent,
    /// For `http://` to a loopback IP, from a loopback site only (tests).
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

    /// One PUT of `body`, whose SHA-256 is `sum` (worked out once by the caller, which asked for
    /// the address with it), to the part's address, with exactly the headers the site gave. Never
    /// retried here. Headers that do not match (the length, the SHA-256) send nothing and answer
    /// `Failed(BadHeaders)`.
    pub fn put_part(&self, part: &PartAddress, body: &[u8], sum: &PartChecksum) -> PutOutcome {
        // Test and debug builds only: the caller's hash is this body's. Its message would hold two
        // hashes, never the address.
        debug_assert_eq!(PartChecksum::of(body), *sum);
        if !part.headers.match_body(body.len(), sum) {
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
/// plain HTTP, and [`StorageAddress::parse_for`] gives it only loopback IP addresses of a loopback site.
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

// ---- One upload's parts straight to storage ----

/// The one wait a whole upload may spend on the site's `retry-after`, and only in a flow that
/// waits at all (see [`Host::pause`]).
const MAX_WAIT_SECONDS: u32 = 60;

/// Whose parts an upload sends: what the site's answers mean differs a little between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    /// The parts of an image or clip. The site's `part_held` says to send the part through the
    /// site to replace it.
    Media,
    /// A tour's step pictures. `part_held` means the step needs nothing more.
    Steps,
}

/// How a part given to [`Direct::send`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sent {
    /// The site holds the part: nothing more to send for it.
    Held,
    /// Send the part through the site, the classic way, as if there were no storage. With
    /// `maybe_held` the site may hold it already (a report that got no answer, an answer that was
    /// not a clear refusal, or one still being checked), so a classic send answered "already sent"
    /// means it is done.
    ThroughSite { maybe_held: bool },
}

/// The user cancelled during a direct send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cancelled;

/// What the upload flow lends a direct send: its progress, its cancel and its waits.
pub(super) trait Host {
    /// Reports progress as it stands, without moving it on; false when the user cancelled.
    fn go_on(&mut self) -> bool;
    /// Waits `d`, cancel checked meanwhile: `Some(false)` when cancelled. `None` for a flow that
    /// never waits for the site; the part then goes through the site at once.
    fn pause(&mut self, d: std::time::Duration) -> Option<bool>;
}

/// The report's answers that clearly refuse the part: it is not in the site, and it goes through
/// the site with no doubt about it. Any other answer that does not take the part may have come
/// after the site took it.
const REFUSED_REPORTS: [&str; 10] = ["not_landed", "superseded", "no_address", "bad_part", "bad_image", "bad_media", "labelled", "bad_checksum", "not_found", "already_online"];

/// One upload's sending straight to storage. Made only when the site says it takes it
/// ([`Direct::start`]). The first part that does not make it there turns it off for the rest of
/// the upload, whatever the reason; only a part the site already holds, or one whose report it
/// confirms, keeps it on. So a storage that is slow, down or refusing costs one part, not one
/// per part.
///
/// Every part ends one of two ways: the site holds it, or the flow sends it through the site
/// as it always did. That classic send replaces whatever the site holds for that part (for a
/// step whose report may have been taken, "already sent" is then done), so no fall back can
/// leave a part twice, out of order or missing; the parts are sent one after the other, each
/// finished before the next. Nothing here says anything to the user: a failure here only ever
/// means the classic send, whose messages are the ones the flow always had.
pub(super) struct Direct<'a> {
    client: &'a Client,
    storage: StorageClient,
    owner: Owner,
    on: bool,
    /// The upload's one wait is spent.
    waited: bool,
}

/// What an address request came to.
enum Asked {
    Address(PartAddress),
    Held,
    Again,
    /// Through the site; storage stays on only for a part the site holds already.
    ThroughSite,
}

impl<'a> Direct<'a> {
    /// Asks the site once (`GET /api/v1/uploads/direct`, at most [`CAPABILITY_TIMEOUT`]) and
    /// starts when its answer says yes for `owner`'s kind (`media`, `steps`). None: everything as
    /// before.
    pub(super) fn start(client: &'a Client, owner: Owner) -> Option<Direct<'a>> {
        let site = direct_uploads_on(client);
        let wanted = match owner {
            Owner::Media => site.media,
            Owner::Steps => site.steps,
        };
        wanted.then(|| Direct { client, storage: StorageClient::with_timeouts(client.timeouts), owner, on: true, waited: false })
    }

    /// Sends the part whose classic path is `part_path` (such as `/api/v1/media/:id/parts/:n`)
    /// and whose SHA-256 is `sum` straight to storage: an address from `{part_path}/address`, one
    /// PUT, a report to `{part_path}/landed`.
    ///
    /// - Address request: 200 → the PUT (an answer that cannot be read: off); `part_held` → held
    ///   for a step, through the site for a media part (the site's own words), storage stays on;
    ///   `busy` (429), `try_later` (503) → the upload's one wait if at most a minute and the flow
    ///   waits, then ask again; else, and for no answer, `direct_unavailable`, `address_limit` and
    ///   every other answer → through the site, off.
    /// - PUT: `Stored`, `MaybeLanded` → the report; `Unreachable`, `Failed` → through the site,
    ///   off.
    /// - Report: 2xx → held; `part_held` → held for a step; a clear refusal ([`REFUSED_REPORTS`]),
    ///   `direct_unavailable` → through the site, off; `checking` (409), `try_later` (503),
    ///   `too_many_items` (429) → the one wait as above and report again; else, and for no
    ///   answer, any 5xx or anything not known → through the site (maybe held), off.
    pub(super) fn send(&mut self, part_path: &str, data: &[u8], sum: &PartChecksum, host: &mut dyn Host) -> Result<Sent, Cancelled> {
        if !self.on {
            return Ok(Sent::ThroughSite { maybe_held: false });
        }
        let body = serde_json::json!({ "bytes": data.len(), "sha256": sum.hex() }).to_string().into_bytes();
        let (address_path, landed_path) = (format!("{part_path}/address"), format!("{part_path}/landed"));
        let part = loop {
            if !host.go_on() {
                return Err(Cancelled);
            }
            match self.address(&address_path, &body, host)? {
                Asked::Address(part) => break part,
                Asked::Held => return Ok(Sent::Held),
                Asked::Again => {}
                Asked::ThroughSite => return Ok(Sent::ThroughSite { maybe_held: false }),
            }
        };
        if !host.go_on() {
            return Err(Cancelled);
        }
        match self.storage.put_part(&part, data, sum) {
            PutOutcome::Stored | PutOutcome::MaybeLanded(_) => self.report(&landed_path, &part.address_id, host),
            PutOutcome::Unreachable(_) | PutOutcome::Failed(_) => Ok(self.give_up(false)),
        }
    }

    /// Storage off for the rest of the upload; this part through the site.
    fn give_up(&mut self, maybe_held: bool) -> Sent {
        self.on = false;
        Sent::ThroughSite { maybe_held }
    }

    /// `POST {part}/address`. The answer holds the address in plain text: it is read here into a
    /// [`PartAddress`] and dropped with the reply, never shown or kept.
    fn address(&mut self, path: &str, body: &[u8], host: &mut dyn Host) -> Result<Asked, Cancelled> {
        let Ok(reply) = self.client.send(Method::Post, path, Some(("application/json", body))) else {
            self.on = false;
            return Ok(Asked::ThroughSite);
        };
        if reply.status == 200 {
            return Ok(match reply.json().and_then(|v| PartAddress::from_answer(&v, self.client).ok()) {
                Some(part) => Asked::Address(part),
                None => {
                    self.on = false;
                    Asked::ThroughSite
                }
            });
        }
        let code = reply.error_code();
        match (reply.status, code.as_deref()) {
            (_, Some("part_held")) => Ok(match self.owner {
                Owner::Steps => Asked::Held,
                Owner::Media => Asked::ThroughSite,
            }),
            (429, Some("busy")) | (503, Some("try_later")) if self.wait(reply.retry_after, host)? => Ok(Asked::Again),
            _ => {
                self.on = false;
                Ok(Asked::ThroughSite)
            }
        }
    }

    /// `POST {part}/landed`, after a PUT that stored the part or may have.
    fn report(&mut self, path: &str, address_id: &str, host: &mut dyn Host) -> Result<Sent, Cancelled> {
        let body = serde_json::json!({ "address_id": address_id }).to_string().into_bytes();
        loop {
            if !host.go_on() {
                return Err(Cancelled);
            }
            let Ok(reply) = self.client.send(Method::Post, path, Some(("application/json", &body))) else {
                return Ok(self.give_up(true));
            };
            if (200..=299).contains(&reply.status) {
                return Ok(Sent::Held);
            }
            let code = reply.error_code();
            match (reply.status, code.as_deref()) {
                (_, Some("part_held")) if self.owner == Owner::Steps => return Ok(Sent::Held),
                (_, Some(refused)) if REFUSED_REPORTS.contains(&refused) || refused == "direct_unavailable" => return Ok(self.give_up(false)),
                (409, Some("checking")) | (503, Some("try_later")) | (429, Some("too_many_items")) if self.wait(reply.retry_after, host)? => {}
                // No clear refusal (a 5xx, an answer not known): the site may have taken it.
                _ => return Ok(self.give_up(true)),
            }
        }
    }

    /// Spends the upload's one wait as the site asked, if it is at most a minute and the flow
    /// waits: true when waited.
    fn wait(&mut self, retry_after: Option<u32>, host: &mut dyn Host) -> Result<bool, Cancelled> {
        let Some(seconds) = retry_after.filter(|s| *s <= MAX_WAIT_SECONDS && !self.waited) else {
            return Ok(false);
        };
        self.waited = true;
        match host.pause(std::time::Duration::from_secs(u64::from(seconds))) {
            None => Ok(false),
            Some(true) => Ok(true),
            Some(false) => Err(Cancelled),
        }
    }
}

// ---- Asking the site ----

/// Whether the site takes uploads straight to storage: for parts of images and clips (`media`)
/// and for tours' step pictures (`steps`). Only a plain `true` is yes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectUploads {
    pub media: bool,
    pub steps: bool,
}

/// The longest the question about uploads straight to storage may take, all of it: an optional
/// question must not hold an upload up by the site's whole request timeout.
pub const CAPABILITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Asks the site `GET /api/v1/uploads/direct` with the upload's client and its sign-in, within
/// [`CAPABILITY_TIMEOUT`]. Anything but a 200 with a JSON object (an older site's 404, a refused
/// token, a redirect, no answer in time) is "no" for both, never an error: the upload then goes
/// through the site as always. One request, never retried, and it leaves the "token refused"
/// record alone (a refusal shows up on the upload's own requests).
pub(super) fn direct_uploads_on(client: &Client) -> DirectUploads {
    let Ok(reply) = client.send_within(Method::Get, DIRECT_UPLOADS_PATH, None, CAPABILITY_TIMEOUT.min(client.timeouts.request)) else {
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
