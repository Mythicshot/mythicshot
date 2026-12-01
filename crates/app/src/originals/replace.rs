//! "Replace stamped uploads with clean copies" (Plan 7d, card P8): once the site says a
//! workspace's uploads are no longer stamped (`stamp_uploads` false), each stamped upload listed in
//! [`super::Originals`] for that site and workspace is replaced online by its clean original,
//! keeping its link.
//!
//! - It is offered ([`offered`], [`offer_now`]) only when the account answer, asked with the
//!   profile's own token when the Preferences section is shown, says the uploads are not stamped
//!   and the list holds at least one upload of that site and workspace. Never on a timer.
//! - The preview ([`plan`]) is all questions: the account once more, then each entry of the
//!   signed-in site and workspace whose clean original is on this computer is checked on the site
//!   (it is still there, and still marked stamped), so nothing clean is overwritten. Nothing is
//!   asked about an entry of another site or workspace: the token never goes with its ids.
//! - The run ([`run`]) asks the account once more with its own token right before anything is
//!   sent, and stops when the uploads are stamped again or another workspace is signed in. Then
//!   one upload at a time, each checked on the site again right before it goes, through the same
//!   code paths as a share ([`crate::publish::share::replace`]) or "Update tour"
//!   ([`crate::video_editor::replace_tour`]), sending the clean original with no `stamped`.
//! - After each success the entry leaves the list and an image's or a clip's kept files are
//!   deleted ([`Originals::finish_replaced`]); a tour's recording is never deleted. A failure keeps
//!   the entry and its file, and the run goes on. A refused token, no room, a wait the site asks
//!   for that is longer than a minute and a cancel stop the run there.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mythicshot_recording::VideoCodec;

use super::{Entry, Kind, Originals};
use crate::publish::share::{self, ItemNow, MediaType, ReplaceError};
use crate::publish::{ChapterNow, Outcome, Workspace};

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
/// The preview stops: the list of clean copies cannot be read. Proposed, for approval.
pub const LIST_UNREADABLE: &str = "Mythicshot could not read its list of clean copies, so nothing was replaced. Try again in a moment.";
/// The run was cancelled. Proposed, for approval.
pub const STOPPED: &str = "Stopped. The rest were not replaced.";
/// Some tours were updated but are not public in their clean form yet. Proposed, for approval.
pub const PUBLISH_TOURS: &str = "Publish the updated tours from the Tours page to show their clean copies.";
/// The nudge, once, in the share and publish windows. Proposed, for approval.
pub const NUDGE: &str = "Your uploads no longer carry the stamp. To replace the stamped ones with clean copies, go to Preferences › Output.";

/// After an account answer the share or publish window already asked for: whether to show the
/// nudge now (once per site and workspace, and only while the list holds its uploads). Reads and
/// may write the list: for the window's own thread, never the UI thread.
pub fn nudge_after(server: &str, ws: &Workspace) -> bool {
    !ws.stamp_uploads && Originals::here().is_some_and(|o| o.nudge_once(server, ws))
}

/// The run stops on a long wait: when to try again, in whole minutes rounded up. Without a wait
/// the site named, [`BUSY`]. Proposed, for approval.
pub fn wait_line(seconds: Option<u32>) -> String {
    match seconds {
        Some(s) => {
            let minutes = s.min(24 * 3600).div_ceil(60).max(1);
            let unit = if minutes == 1 { "minute" } else { "minutes" };
            format!("The site asks Mythicshot to wait. Try again in about {minutes} {unit}.")
        }
        None => BUSY.to_string(),
    }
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
        let n = |k: Kind| self.replace.iter().filter(|e| e.kind == k).count();
        Counts { images: n(Kind::Image), clips: n(Kind::Clip), tours: n(Kind::Tour) }
    }
}

/// A run under way: what is in flight, and the cancel. Shared between the run's thread and the page.
#[derive(Debug, Default)]
pub struct Running {
    cancel: AtomicBool,
    now: Mutex<Option<(usize, usize, String)>>,
}

impl Running {
    /// Cancel: the upload in flight is given up, and nothing after it starts.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    /// The upload in flight is the `n`-th of `of`.
    pub fn set_now(&self, n: usize, of: usize, label: &str) {
        if let Ok(mut now) = self.now.lock() {
            *now = Some((n, of, label.to_string()));
        }
    }
    fn clear(&self) {
        if let Ok(mut now) = self.now.lock() {
            *now = None;
        }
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
    /// Tours that were updated but are not public in their clean form (other changes waiting, or
    /// a publish that did not finish).
    pub unpublished: usize,
}

/// Whether an entry belongs to the signed-in site and workspace: the same site address, and a
/// workspace id the site said for both. An entry without one cannot be told apart, and is not.
fn ours(e: &Entry, server: &str, workspace_id: &str) -> bool {
    e.server == server && e.workspace_id.as_deref() == Some(workspace_id)
}

/// Whether to offer the action: the account answer says this workspace's uploads are not stamped,
/// and the list holds at least one stamped upload for this site and workspace.
pub fn offered(originals: &Originals, server: &str, ws: &Workspace) -> bool {
    let (Some(id), false, Ok(server)) = (ws.id.as_deref(), ws.stamp_uploads, crate::publish::check_server(server)) else { return false };
    originals.entries().iter().any(|e| ours(e, &server, id))
}

/// [`offered`], with the account asked now with the profile's own token. Nothing is asked when
/// the list is empty.
pub fn offer_now(originals: &Originals, server: &str, token: &str) -> Result<bool, String> {
    if originals.entries().is_empty() {
        return Ok(false);
    }
    let ws = crate::publish::workspace(server, token)?;
    Ok(offered(originals, server, &ws))
}

/// The signed-in workspace, as the site says it now: its id when its uploads are not stamped, or
/// the sentence that stops everything before it starts.
fn unstamped_workspace(server: &str, token: &str) -> Result<String, String> {
    let ws = crate::publish::workspace(server, token)?;
    if ws.stamp_uploads {
        return Err(STILL_STAMPED.to_string());
    }
    ws.id.ok_or_else(|| WHICH_WORKSPACE.to_string())
}

/// Whether the clean original of `e` is on this computer: an image's or a clip's file in the
/// folder, with what its upload needs to say; a tour's saved recording.
fn on_this_computer(originals: &Originals, e: &Entry) -> bool {
    match e.kind {
        Kind::Tour => e.project.as_deref().is_some_and(|p| p.join("project.json").is_file()),
        _ => {
            media_type(e).is_some()
                && e.width.is_some()
                && e.height.is_some()
                && e.files.first().is_some_and(|f| is_own_name(f) && std::fs::symlink_metadata(originals.dir().join(f)).is_ok_and(|m| m.is_file()))
        }
    }
}

/// A name the folder's own files have: no folder in it.
fn is_own_name(name: &str) -> bool {
    name.starts_with(super::ORIGINAL) && !name.contains(['/', '\\']) && !name.contains("..")
}

fn media_type(e: &Entry) -> Option<MediaType> {
    match (e.kind, e.content_type.as_deref()?) {
        (Kind::Image, "image/png") => Some(MediaType::Png),
        (Kind::Clip, "image/gif") => Some(MediaType::Gif),
        (Kind::Clip, "video/mp4") => Some(MediaType::Mp4),
        _ => None,
    }
}

/// What the site says of the upload of `e` now: None when it can still be replaced, else why
/// not. An answer that cannot be had is [`NOT_CHECKED`], or the stop for a refused token.
fn on_site(place: &Place<'_>, e: &Entry) -> Result<Option<&'static str>, String> {
    let answer = match e.kind {
        Kind::Tour => crate::publish::chapter_now(place.server, place.token, &e.item_id, e.chapter_id.as_deref().unwrap_or_default()).map(|c| match c {
            ChapterNow::Gone => Some(GONE_ON_SITE),
            ChapterNow::Here { stamped: false } => Some(ALREADY_CLEAN),
            ChapterNow::Here { stamped: true } => None,
        }),
        _ => share::item_now(place.server, place.token, &e.item_id).map(|i| match i {
            ItemNow::Gone => Some(GONE_ON_SITE),
            ItemNow::Online { stamped: false } => Some(ALREADY_CLEAN),
            ItemNow::Online { stamped: true } => None,
        }),
    };
    match answer {
        Ok(why) => Ok(why),
        Err(e) if e == crate::publish::REJECTED_TOKEN => Err(e),
        Err(_) => Ok(Some(NOT_CHECKED)),
    }
}

/// The preview: checks every entry before anything is sent. An error is the sentence that stops
/// it (signed out, the workspace still stamped or not told, the list unreadable).
pub fn plan(place: &Place<'_>) -> Result<Plan, String> {
    let server = crate::publish::check_server(place.server)?;
    let entries = place.originals.try_entries().map_err(|_| LIST_UNREADABLE.to_string())?;
    let workspace_id = unstamped_workspace(place.server, place.token)?;
    let mut plan = Plan { workspace_id: workspace_id.clone(), replace: Vec::new(), not: Vec::new() };
    for e in entries {
        if !ours(&e, &server, &workspace_id) {
            plan.not.push((e, ELSEWHERE));
        } else if !on_this_computer(place.originals, &e) {
            plan.not.push((e, MISSING));
        } else {
            match on_site(place, &e)? {
                None => plan.replace.push(e),
                Some(why) => plan.not.push((e, why)),
            }
        }
    }
    Ok(plan)
}

/// How one upload of a run ended.
enum Done {
    Replaced { unpublished: bool },
    /// Not replaced; the run goes on.
    Not(String),
    /// Not replaced; the run stops here with this sentence.
    Stop(String),
}

/// The run: one upload at a time, in the order of the preview. Every entry is looked for in the
/// list and checked on the site again right before it goes.
pub fn run(place: &Place<'_>, plan: &Plan, running: &Running) -> Summary {
    let mut summary = Summary::default();
    // Right before anything is sent, with the run's own token: the workspace it goes to, as it is now.
    match unstamped_workspace(place.server, place.token) {
        Ok(id) if id == plan.workspace_id => {}
        Ok(_) => summary.stopped = Some(WHICH_WORKSPACE.to_string()),
        Err(why) => summary.stopped = Some(why),
    }
    if summary.stopped.is_some() {
        return summary;
    }
    let total = plan.replace.len();
    for (i, e) in plan.replace.iter().enumerate() {
        if running.cancelled() {
            summary.stopped = Some(STOPPED.to_string());
            break;
        }
        let label = label(e);
        running.set_now(i + 1, total, &label);
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(place, e, running))).unwrap_or_else(|_| Done::Not(NOT_CHECKED.to_string()));
        match done {
            Done::Replaced { unpublished } => {
                summary.replaced += 1;
                summary.unpublished += usize::from(unpublished);
            }
            Done::Not(why) => summary.not.push((label, why)),
            Done::Stop(why) => {
                summary.stopped = Some(why);
                break;
            }
        }
    }
    running.clear();
    if summary.replaced > 0 {
        eprintln!("Clean originals: {} replaced, {} not.", summary.replaced, summary.not.len());
    }
    summary
}

/// One upload of a run.
fn one(place: &Place<'_>, e: &Entry, running: &Running) -> Done {
    // Taken off the list meanwhile (deleted, or replaced by another run): left alone.
    if !place.originals.entries().iter().any(|listed| listed.id == e.id) {
        return Done::Not(MISSING.to_string());
    }
    if !on_this_computer(place.originals, e) {
        return Done::Not(MISSING.to_string());
    }
    match on_site(place, e) {
        Ok(None) => {}
        Ok(Some(why)) => return Done::Not(why.to_string()),
        Err(why) => return Done::Stop(why),
    }
    let done = match e.kind {
        Kind::Tour => tour(place, e, running),
        _ => media(place, e, running),
    };
    if matches!(done, Done::Replaced { .. }) && place.originals.finish_replaced(&e.id).is_err() {
        eprintln!("Clean originals: the list could not be changed after a replace (1 item).");
    }
    done
}

/// An image or a clip: its kept clean file, with a clean preview, through the share's code.
fn media(place: &Place<'_>, e: &Entry, running: &Running) -> Done {
    let (Some(media), Some(width), Some(height), Some(file)) = (media_type(e), e.width, e.height, e.files.first()) else { return Done::Not(MISSING.to_string()) };
    let dir = place.originals.dir();
    let Ok(data) = std::fs::read(dir.join(file)) else { return Done::Not(MISSING.to_string()) };
    let preview = preview_of(dir, e, media, &data);
    let item = share::Item { media, data, width, height, duration_ms: e.duration_ms, title: String::new(), preview };
    match share::replace(place.server, place.token, &e.item_id, &item, |_, _| !running.cancelled()) {
        Ok(_) => Done::Replaced { unpublished: false },
        Err(ReplaceError::Gone) => Done::Not(GONE_ON_SITE.to_string()),
        Err(ReplaceError::Full { .. }) => Done::Stop(NO_ROOM.to_string()),
        Err(ReplaceError::Wait(seconds)) => Done::Stop(wait_line(seconds)),
        Err(ReplaceError::SignedOut) => Done::Stop(crate::publish::REJECTED_TOKEN.to_string()),
        Err(ReplaceError::Cancelled) => Done::Stop(STOPPED.to_string()),
        Err(ReplaceError::Failed(why)) => Done::Not(if why.is_empty() { NOT_CHECKED.to_string() } else { why }),
    }
}

/// The clean preview of an upload: an image's own picture made small; a clip's kept preview, or
/// a GIF's first frame. None when there is none: the item then goes without one.
fn preview_of(dir: &Path, e: &Entry, media: MediaType, data: &[u8]) -> Option<Vec<u8>> {
    match media {
        MediaType::Png => image::load_from_memory_with_format(data, image::ImageFormat::Png).ok().and_then(|img| share::preview_of(&img.to_rgba8())),
        MediaType::Gif | MediaType::Mp4 => {
            let kept = e.files.get(1).filter(|f| is_own_name(f)).and_then(|f| std::fs::read(dir.join(f)).ok()).filter(|p| p.len() <= share::PREVIEW_MAX_BYTES);
            kept.or_else(|| match media {
                MediaType::Gif => image::load_from_memory_with_format(data, image::ImageFormat::Gif).ok().and_then(|img| share::preview_of(&img.to_rgba8())),
                _ => None,
            })
        }
    }
}

/// A tour: "Update tour" of the listed chapter from the listed recording, clean.
fn tour(place: &Place<'_>, e: &Entry, running: &Running) -> Done {
    let (Some(project), Some(chapter)) = (e.project.as_deref(), e.chapter_id.as_deref()) else { return Done::Not(MISSING.to_string()) };
    let result = crate::video_editor::replace_tour(project, place.server, place.token, &e.item_id, chapter, place.temp, place.codec, &|| !running.cancelled());
    match result {
        Ok(finished) => Done::Replaced { unpublished: matches!(finished.outcome, Outcome::Held | Outcome::NotPublic { .. }) },
        Err(why) if why == crate::publish::CANCELLED => Done::Stop(STOPPED.to_string()),
        Err(why) if why == crate::publish::REJECTED_TOKEN => Done::Stop(why),
        Err(why) if crate::publish::full_workspace(&why).is_some() => Done::Stop(NO_ROOM.to_string()),
        Err(why) if why.contains("(HTTP 429)") || why.contains("too many unfinished uploads") => Done::Stop(BUSY.to_string()),
        Err(why) if crate::publish::is_chapter_gone(&why) || crate::publish::is_gone(&why) => Done::Not(GONE_ON_SITE.to_string()),
        // The commit's answer was lost: what the chapter is now says whether it landed.
        Err(why) if why.contains("Check the tour list") => match crate::publish::chapter_now(place.server, place.token, &e.item_id, chapter) {
            Ok(ChapterNow::Here { stamped: false }) => Done::Replaced { unpublished: true },
            _ => Done::Not(why),
        },
        Err(why) => Done::Not(why),
    }
}

/// How an upload is named in the preview and the summary: what it is and the day it was kept.
pub fn label(e: &Entry) -> String {
    use chrono::TimeZone;
    let what = match e.kind {
        Kind::Image => "Image",
        Kind::Clip => "Clip",
        Kind::Tour => "Tour chapter",
    };
    let day = i64::try_from(e.created_at_ms).ok().and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single()).map(|t| t.format("%-d %b %Y").to_string());
    match day {
        Some(day) => format!("{what} of {day}"),
        None => what.to_string(),
    }
}

#[cfg(test)]
mod tests;
