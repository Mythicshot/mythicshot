//! "Replace stamped uploads with clean copies" (Plan 7d, card P8): once the site says a
//! workspace's uploads are no longer stamped, each stamped upload listed in [`super::Originals`]
//! for that site and workspace is replaced online by its clean original, keeping its link.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mythicshot_recording::VideoCodec;

use super::{Entry, Kind, Originals};

/// The action, in the Preferences section for clean copies. Approved wording.
pub const ACTION: &str = "Replace stamped uploads with clean copies";
/// Why an upload cannot be replaced: its clean file or project is gone. Approved wording.
pub const MISSING: &str = "The clean original is not on this computer.";
/// Why an upload cannot be replaced: the site no longer has it. Proposed, for approval.
pub const GONE_ON_SITE: &str = "It is no longer on the site.";
/// Why an upload is not replaced: the site says it is not stamped any more. Proposed, for approval.
pub const ALREADY_CLEAN: &str = "It is not stamped on the site any more.";
/// Why an upload cannot be replaced: it went to another workspace or site than the signed-in one. Proposed, for approval.
pub const ELSEWHERE: &str = "It was uploaded to another workspace or site.";
/// Why an upload cannot be replaced now: the site could not be asked about it. Proposed, for approval.
pub const NOT_CHECKED: &str = "Mythicshot could not check it on the site.";
/// The run stops before anything is sent: the workspace is stamped (again). Proposed, for approval.
pub const STILL_STAMPED: &str = "Your workspace's uploads still carry the stamp, so nothing was replaced.";
/// The run stops before anything is sent: the signed-in workspace cannot be told. Proposed, for approval.
pub const WHICH_WORKSPACE: &str = "Mythicshot could not tell which workspace you are signed in to, so nothing was replaced.";
/// The run stops: no room for a clean copy beside the stamped one. Proposed, for approval.
pub const NO_ROOM: &str = "Your workspace has no room to replace the next upload. Delete things you no longer need, and try again.";
/// The run stops: the site is busy and said no wait. Proposed, for approval.
pub const BUSY: &str = "The site is busy. Try again later.";
/// The run was cancelled. Proposed, for approval.
pub const STOPPED: &str = "Stopped. The rest were not replaced.";
/// Some tours were updated but are not public in their clean form yet. Proposed, for approval.
pub const PUBLISH_TOURS: &str = "Publish the updated tours from the Tours page to show their clean copies.";

/// The nudge, once, in the share and publish windows. Proposed, for approval.
pub const NUDGE: &str = "Your uploads no longer carry the stamp. To replace the stamped ones with clean copies, go to Preferences › Output.";

/// After an account answer the share or publish window already asked for: whether to show the
/// nudge now (once per site and workspace, and only while the list holds its uploads).
pub fn nudge_after(server: &str, ws: &crate::publish::Workspace) -> bool {
    let _ = (server, ws);
    false
}

/// The run stops on a long wait: when to try again. Proposed, for approval.
pub fn wait_line(seconds: Option<u32>) -> String {
    let _ = seconds;
    String::new()
}

/// What the preview counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub images: usize,
    pub clips: usize,
    pub tours: usize,
}

/// What a run is about: the site, the token and where it may write temporary files.
pub struct Place<'a> {
    pub originals: &'a Originals,
    pub server: &'a str,
    pub token: &'a str,
    /// The folder a tour's bundle is written into (in a new folder of its own).
    pub temp: &'a Path,
    /// What reads a recording kept as a video; None when there is no ffmpeg.
    pub codec: Option<&'a dyn VideoCodec>,
}

/// What the preview found: what will be replaced, and what cannot be, with why.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub workspace_id: String,
    pub replace: Vec<Entry>,
    pub not: Vec<(Entry, &'static str)>,
}

impl Plan {
    pub fn counts(&self) -> Counts {
        Counts::default()
    }
}

/// A run under way: what is in flight, and the cancel.
#[derive(Debug, Default)]
pub struct Running {
    cancel: AtomicBool,
    now: Mutex<Option<(usize, usize, String)>>,
}

impl Running {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    /// The upload in flight is the `n`-th of `of`.
    pub fn set_now(&self, n: usize, of: usize, label: &str) {
        let _ = (n, of, label);
    }
    /// The upload in flight: its place, how many in all, and its label.
    pub fn now(&self) -> Option<(usize, usize, String)> {
        self.now.lock().ok().and_then(|n| n.clone())
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Summary {
    pub replaced: usize,
    /// Each upload that was not replaced: its label and why.
    pub not: Vec<(String, String)>,
    /// Why the run stopped before the end, if it did.
    pub stopped: Option<String>,
    /// Tours that were updated but not published.
    pub unpublished: usize,
}

/// Whether to offer the action: the account answer says this workspace's uploads are not stamped,
/// and the list holds at least one stamped upload for this site and workspace.
pub fn offered(originals: &Originals, server: &str, ws: &crate::publish::Workspace) -> bool {
    let _ = (originals, server, ws);
    false
}

/// [`offered`], with the account asked now with the profile's own token.
pub fn offer_now(originals: &Originals, server: &str, token: &str) -> Result<bool, String> {
    let _ = (originals, server, token);
    Err(String::new())
}

/// The preview: checks every entry before anything is sent.
pub fn plan(place: &Place<'_>) -> Result<Plan, String> {
    let _ = place;
    Err(String::new())
}

/// The run: one upload at a time.
pub fn run(place: &Place<'_>, plan: &Plan, running: &Running) -> Summary {
    let _ = (place, plan, running);
    Summary::default()
}

/// How an upload is named in the preview and the summary.
pub fn label(e: &Entry) -> String {
    let _ = e;
    String::new()
}

#[allow(dead_code)]
fn unused(_: PathBuf, _: Kind) {}

#[cfg(test)]
mod tests;
