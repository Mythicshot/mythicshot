//! Sending one part of a file straight to storage (skeleton: the tests come first).

use std::fmt;

use serde_json::Value;

use super::Timeouts;

pub const ADDRESS_PLACEHOLDER: &str = "[storage address]";
pub const MAX_ADDRESS_CHARS: usize = 4096;

pub struct StorageAddress(String);

impl StorageAddress {
    pub fn parse(raw: &str) -> Result<StorageAddress, StorageError> {
        Ok(StorageAddress(raw.to_string()))
    }
}

impl fmt::Debug for StorageAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for StorageAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug)]
pub struct PutHeaders(Vec<(String, String)>);

impl PutHeaders {
    pub fn get(&self, _name: &str) -> Option<&str> {
        None
    }
}

#[derive(Debug)]
pub struct PartAddress {
    pub address_id: String,
    pub address: StorageAddress,
    pub headers: PutHeaders,
    pub expires_at_ms: i64,
}

impl PartAddress {
    pub fn from_answer(_answer: &Value) -> Result<PartAddress, StorageError> {
        Err(StorageError::Other)
    }
}

pub struct PartChecksum([u8; 32]);

impl PartChecksum {
    pub fn of(_bytes: &[u8]) -> PartChecksum {
        PartChecksum([0; 32])
    }
    pub fn hex(&self) -> String {
        String::new()
    }
    pub fn base64(&self) -> String {
        base64(&self.0)
    }
}

fn base64(_bytes: &[u8]) -> String {
    String::new()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    BadAddress,
    BadAnswer,
    BadHeaders,
    Timeout,
    Connection,
    Tls,
    Redirect,
    Status(u16),
    Other,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for StorageError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutOutcome {
    Stored,
    AskAgain(StorageError),
    Unreachable(StorageError),
    Failed(StorageError),
}

pub struct StorageClient {
    https: ureq::Agent,
    loopback: ureq::Agent,
}

impl StorageClient {
    #[allow(clippy::new_without_default)]
    pub fn new() -> StorageClient {
        Self::with_timeouts(Timeouts::default())
    }
    pub(crate) fn with_timeouts(_timeouts: Timeouts) -> StorageClient {
        StorageClient { https: ureq::Agent::new_with_defaults(), loopback: ureq::Agent::new_with_defaults() }
    }
    pub fn put_part(&self, _part: &PartAddress, _body: &[u8]) -> PutOutcome {
        PutOutcome::Failed(StorageError::Other)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectUploads {
    pub media: bool,
    pub steps: bool,
}

pub fn direct_uploads(_server: &str, _token: &str) -> DirectUploads {
    DirectUploads::default()
}

#[cfg(test)]
mod tests;
