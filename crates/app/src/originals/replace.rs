//! "Replace stamped uploads with clean copies" (Plan 7d, card P8): once the site says a
//! workspace's uploads are no longer stamped (`stamp_uploads` false), each stamped image and clip
//! listed in [`super::Originals`] for that site and workspace is replaced online by its clean
//! original, keeping its link. Tours are not replaced here: they are listed, and updated one at a
//! time with the app's own "Update tour", which takes a tour's entry off the list when it commits
//! an unstamped update of that chapter.
//!
//! - It is offered ([`offered`], [`offer_now`]) only when the account answer, asked with the
//!   profile's own token when the Preferences section is shown, says the uploads are not stamped
//!   on a site that has the replace route (0.1.106 or newer), and the list holds at least one image
//!   or clip of that site and workspace whose clean file is on this computer and that no run found
//!   gone or clean. Never on a timer.
//! - The preview ([`plan`]) only reads: the account, then each image and clip of the signed-in
//!   site and workspace whose clean original is here is checked on the site (it is still there,
//!   and still marked stamped). Nothing on the list or in the folder changes. Nothing is asked
//!   about an entry of another site or workspace: the token never goes with its ids.
//! - The run ([`run`]), before EACH upload, asks who is signed in now and asks the account once
//!   more with that token, and stops when the uploads are stamped again, another site or workspace
//!   is signed in, or the sign-in is gone. Each upload is checked on the site again right before it
//!   goes, then sent through the share's own code ([`crate::publish::share::replace`]), clean and
//!   with no `stamped`. One run at a time in this app.
//! - A kept clean file is deleted in exactly one case: a replace of exactly that item the site
//!   confirmed (its commit's answer naming the item, or the item's own read showing it online,
//!   unmarked, with this file's size and type): [`Originals::finish_replaced`]. An upload the run
//!   cannot replace stays listed with its files; what it found for certain (gone from the site,
//!   clean there, its original missing) is noted on the entry, and "Delete clean copies" remains
//!   the user's way to clear them. Nothing here ever touches a tour's recording.

use std::io::Read;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{Entry, Kind, Originals, SeenWhy};
use crate::publish::Workspace;
use crate::publish::share::{self, ItemNow, MediaType, ReplaceError};

/// The action, in the Preferences section for clean copies. Approved wording.
pub const ACTION: &str = "Replace stamped uploads with clean copies";
/// Why an upload cannot be replaced: its clean file is gone. Approved wording.
pub const MISSING: &str = "The clean original is not on this computer.";
/// Why an upload cannot be replaced: the site no longer has it. Proposed, for approval.
pub const GONE_ON_SITE: &str = "It is no longer on the site.";
/// Why an upload is not replaced: the site says it is not stamped any more. Proposed, for approval.
pub const ALREADY_CLEAN: &str = "It is not stamped on the site any more.";
/// Why an upload cannot be replaced: it went to another workspace or site than the signed-in one. Proposed, for approval.
pub const ELSEWHERE: &str = "It was uploaded to another workspace or site.";
/// Why an upload was not replaced now: the site could not be asked, or what it did cannot be told. Proposed, for approval.
pub const NOT_CHECKED: &str = "Mythicshot could not check it on the site.";
/// Why an upload was not replaced: the site still holds unfinished replaces of it (they age out in a day). Proposed, for approval.
pub const TRY_LATER: &str = "The site still has unfinished replaces of it. Try it again tomorrow.";
/// Why an upload was not replaced: only some people may view it, and its clean copy is too large for that. Proposed, for approval.
pub const RESTRICTED: &str = "It is too large to replace while only some people can view it.";
/// Why an upload was not replaced: the site does not take a file that large. Proposed, for approval.
pub const TOO_LARGE: &str = "Its clean copy is larger than the site takes.";
/// Why an upload was not replaced, for anything else. Proposed, for approval.
pub const FAILED: &str = "Mythicshot could not replace it. Try again later.";
/// The preview stops: the workspace is still stamped. Proposed, for approval.
pub const STILL_STAMPED: &str = "Your workspace's uploads still carry the stamp, so nothing was replaced.";
/// The preview stops: the signed-in workspace cannot be told. Proposed, for approval.
pub const WHICH_WORKSPACE: &str = "Mythicshot could not tell which workspace you are signed in to, so nothing was replaced.";
/// The preview stops: the list of clean copies cannot be read. Proposed, for approval.
pub const LIST_UNREADABLE: &str = "Mythicshot could not read its list of clean copies, so nothing was replaced. Try again in a moment.";
/// The run stops: the workspace's uploads carry the stamp again. Proposed, for approval.
pub const STAMPED_AGAIN: &str = "Your workspace's uploads carry the stamp again, so nothing more was replaced.";
/// The run stops: another site or workspace is signed in than the preview's. Proposed, for approval.
pub const OTHER_WORKSPACE: &str = "You are signed in to another workspace now, so nothing more was replaced.";
/// The preview stops: the site cannot be reached to ask about the account. Proposed, for approval.
pub const NOT_REACHED: &str = "Mythicshot could not reach the site, so nothing was replaced. Try again in a moment.";
/// The run stops: the site cannot be reached to ask about the account. Proposed, for approval.
pub const UNREACHABLE: &str = "Mythicshot could not reach the site, so nothing more was replaced.";
/// The run stops: the site cannot replace uploads (409 `replace_unavailable`). Proposed, for approval.
pub const UNAVAILABLE: &str = "This site cannot replace uploads yet, so nothing more was replaced.";
/// The preview stops: the site's version has no replace route (before 0.1.106). Proposed, for approval.
pub const CANNOT_REPLACE_HERE: &str = "This site cannot replace uploads yet, so nothing was replaced.";
/// The run stops: the workspace can no longer upload (its subscription ended). Proposed, for approval.
pub const ENDED: &str = "This workspace can no longer upload, so nothing more was replaced.";
/// The first site version with the replace route.
const REPLACE_SINCE: (u32, u32, u32) = (0, 1, 106);

/// Whether a site of this version replaces an item's file: 0.1.106 and newer, compared by number.
/// No version, or one that is not `major.minor.patch`, is a no.
pub fn replaces_files(version: Option<&str>) -> bool {
    crate::publish::version_at_least(version, REPLACE_SINCE)
}

/// The run stops: no room for a clean copy beside the stamped one. Proposed, for approval.
pub const NO_ROOM: &str = "Your workspace has no room to replace the next upload. Delete things you no longer need, and try again.";
/// The run stops: the site is busy and named no wait. Proposed, for approval.
pub const BUSY: &str = "The site is busy. Try again later.";
/// The run was cancelled with uploads left. Proposed, for approval.
pub const STOPPED: &str = "Stopped. The rest were not replaced.";
/// The run stops: another run of this is under way in this app. Proposed, for approval.
pub const ALREADY_RUNNING: &str = "Stamped uploads are being replaced already. Wait for that to finish.";
/// A run's thread ended without a word, or something in it broke. Proposed, for approval.
pub const SOMETHING_WRONG: &str = "Something went wrong, so nothing more was replaced.";
/// The nudge, once, in the share and publish windows. Proposed, for approval.
pub const NUDGE: &str = "Your uploads no longer carry the stamp. To replace the stamped ones with clean copies, go to Preferences › Output.";

/// How long the first frame of an old clip may take ffmpeg.
const FRAME_TIME: Duration = Duration::from_secs(30);
/// The originals folders a run is under way for, in this app: one run at a time for each.
static RUNNING: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());

/// A run's hold on its originals folder, let go of when dropped (a panic included).
struct OneRun(std::path::PathBuf);

impl OneRun {
    fn take(dir: &Path) -> Option<OneRun> {
        let mut held = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if held.iter().any(|d| d == dir) {
            return None;
        }
        held.push(dir.to_path_buf());
        Some(OneRun(dir.to_path_buf()))
    }
}

impl Drop for OneRun {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).retain(|d| *d != self.0);
    }
}

/// The line for the tours of this workspace, which this flow never replaces. Proposed, for approval.
pub fn tours_line(n: usize) -> String {
    let how = "Tours are updated one at a time: on the Tours page, choose Edit on the tour, then Update tour.";
    if n == 1 { format!("1 tour stays stamped here. {how}") } else { format!("{n} tours stay stamped here. {how}") }
}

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
}

/// Who is signed in now: the active profile's site and token, or the sentence that says why not.
pub type SignedIn<'a> = &'a dyn Fn() -> Result<(String, String), String>;

/// What a preview or a run works with.
pub struct Place<'a> {
    pub originals: &'a Originals,
    /// Asked before the preview and before each upload of a run.
    pub signed_in: SignedIn<'a>,
    /// The ffmpeg that takes an old clip's first frame as its preview; None when there is none.
    pub ffmpeg: Option<&'a Path>,
}

/// What the preview found: the site and workspace it is about, what will be replaced, the tours
/// that are only listed, and what cannot be replaced, with why.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub server: String,
    pub workspace_id: String,
    pub replace: Vec<Entry>,
    pub tours: Vec<Entry>,
    pub not: Vec<(Entry, &'static str)>,
}

impl Plan {
    pub fn counts(&self) -> Counts {
        let n = |k: Kind| self.replace.iter().filter(|e| e.kind == k).count();
        Counts { images: n(Kind::Image), clips: n(Kind::Clip) }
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
    /// Each upload that was not replaced: its label and why, in this card's words.
    pub not: Vec<(String, String)>,
    /// The tours of this workspace, which are only listed.
    pub tours: usize,
    /// Why the run stopped before the end, if it did.
    pub stopped: Option<String>,
}

/// Whether an entry belongs to this site and workspace: the same site address, and a workspace id
/// the site said for both. An entry without one cannot be told apart, and is not.
fn ours(e: &Entry, server: &str, workspace_id: &str) -> bool {
    e.server == server && e.workspace_id.as_deref() == Some(workspace_id)
}

/// Whether to offer the action: the account answer says this workspace's uploads are not stamped,
/// and the list holds at least one image or clip of this site and workspace that can be tried
/// (its clean file is here).
pub fn offered(originals: &Originals, server: &str, ws: &Workspace) -> bool {
    let (Some(id), false, true, Ok(server)) = (ws.id.as_deref(), ws.stamp_uploads, replaces_files(ws.version.as_deref()), crate::publish::check_server(server)) else { return false };
    let worth = |e: &Entry| !matches!(e.seen.map(|s| s.why), Some(SeenWhy::Gone | SeenWhy::Clean));
    originals.entries().iter().any(|e| e.kind != Kind::Tour && ours(e, &server, id) && worth(e) && on_this_computer(originals, e) == Here::Yes)
}

/// [`offered`], with the account asked now with the profile's own token. Nothing is asked when
/// the list holds no image or clip.
pub fn offer_now(originals: &Originals, server: &str, token: &str) -> Result<bool, String> {
    if !originals.entries().iter().any(|e| e.kind != Kind::Tour) {
        return Ok(false);
    }
    let ws = crate::publish::workspace(server, token)?;
    Ok(offered(originals, server, &ws))
}

/// Who is signed in now and what the site says of the workspace: the site, the token and the
/// workspace id when its uploads are not stamped; else the sentence that stops.
fn signed_in_now(place: &Place<'_>, stamped: &str, unreachable: &str, cannot: &str) -> Result<(String, String, String), String> {
    let (server, token) = (place.signed_in)()?;
    let ws = crate::publish::workspace(&server, &token).map_err(|e| if e == crate::publish::REJECTED_TOKEN { e } else { unreachable.to_string() })?;
    if ws.stamp_uploads {
        return Err(stamped.to_string());
    }
    if !replaces_files(ws.version.as_deref()) {
        return Err(cannot.to_string());
    }
    let id = ws.id.ok_or_else(|| WHICH_WORKSPACE.to_string())?;
    let server = crate::publish::check_server(&server).map_err(|_| unreachable.to_string())?;
    Ok((server, token, id))
}

/// Whether the clean original of an image or a clip is on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Here {
    Yes,
    /// Surely not: the system says there is no such file.
    No,
    /// It cannot be told (another error, a folder in its place, details its upload needs missing).
    Unknown,
}

fn on_this_computer(originals: &Originals, e: &Entry) -> Here {
    let (Some(_), Some(_), Some(_), Some(file)) = (media_type(e), e.width, e.height, e.files.first().filter(|f| is_own_name(f))) else { return Here::Unknown };
    match std::fs::symlink_metadata(originals.dir().join(file)) {
        Ok(m) if m.is_file() => Here::Yes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Here::No,
        _ => Here::Unknown,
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
/// not. An answer that cannot be had is [`NOT_CHECKED`]; a refused token stops.
fn on_site(server: &str, token: &str, e: &Entry) -> Result<Option<&'static str>, String> {
    match share::item_now(server, token, &e.item_id) {
        Ok(ItemNow::Gone) => Ok(Some(GONE_ON_SITE)),
        // Unmarked online is clean only for an upload the site once stored the mark for; one whose
        // mark it never stored (the upgrade race) carries the stamp in its file all the same.
        Ok(ItemNow::Online { stamped: false }) if e.stored_stamped => Ok(Some(ALREADY_CLEAN)),
        Ok(ItemNow::Online { .. }) => Ok(None),
        Err(e) if e == crate::publish::REJECTED_TOKEN => Err(e),
        Err(_) => Ok(Some(NOT_CHECKED)),
    }
}

/// What the run found for certain about an upload it could not replace is noted on its entry (or
/// a note taken off when the site says it can be replaced after all). The entry and its files stay:
/// nothing but a confirmed replace deletes a kept file. Any other reason notes nothing.
fn note(originals: &Originals, e: &Entry, why: Option<&str>) {
    let seen = match why {
        Some(GONE_ON_SITE) => Some(SeenWhy::Gone),
        Some(ALREADY_CLEAN) => Some(SeenWhy::Clean),
        Some(MISSING) => Some(SeenWhy::Missing),
        Some(_) => return,
        None => None,
    };
    if e.seen.map(|s| s.why) != seen && originals.mark_seen(&e.id, seen).is_err() {
        eprintln!("Clean originals: the list could not be changed (1 item).");
    }
}

/// The preview: checks every image and clip of the signed-in site and workspace before anything is
/// sent. An error is the sentence that stops it.
pub fn plan(place: &Place<'_>) -> Result<Plan, String> {
    let entries = place.originals.try_entries().map_err(|_| LIST_UNREADABLE.to_string())?;
    let (server, token, workspace_id) = signed_in_now(place, STILL_STAMPED, NOT_REACHED, CANNOT_REPLACE_HERE)?;
    let mut plan = Plan { server: server.clone(), workspace_id: workspace_id.clone(), replace: Vec::new(), tours: Vec::new(), not: Vec::new() };
    for e in entries {
        if !ours(&e, &server, &workspace_id) {
            plan.not.push((e, ELSEWHERE));
        } else if e.kind == Kind::Tour {
            plan.tours.push(e);
        } else {
            // The preview only reads: nothing on the list or in the folder changes here.
            match on_this_computer(place.originals, &e) {
                Here::No => plan.not.push((e, MISSING)),
                Here::Unknown => plan.not.push((e, NOT_CHECKED)),
                Here::Yes => match on_site(&server, &token, &e)? {
                    None => plan.replace.push(e),
                    Some(why) => plan.not.push((e, why)),
                },
            }
        }
    }
    Ok(plan)
}

/// How one upload of a run ended.
enum Done {
    Replaced,
    /// Not replaced; the run goes on.
    Not(&'static str),
    /// Not replaced; the run stops here with this sentence.
    Stop(String),
}

/// The run: one upload at a time, in the order of the preview. Before each one: who is signed in
/// and what the site says of the workspace, the entry still on the list, and the upload still
/// stamped on the site.
pub fn run(place: &Place<'_>, plan: &Plan, running: &Running) -> Summary {
    let mut summary = Summary { tours: plan.tours.len(), ..Default::default() };
    let Some(_one_run) = OneRun::take(place.originals.dir()) else {
        summary.stopped = Some(ALREADY_RUNNING.to_string());
        return summary;
    };
    let total = plan.replace.len();
    for (i, e) in plan.replace.iter().enumerate() {
        if running.cancelled() {
            summary.stopped = Some(STOPPED.to_string());
            break;
        }
        let label = label(e);
        running.set_now(i + 1, total, &label);
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(place, plan, e, running))).unwrap_or_else(|_| Done::Stop(SOMETHING_WRONG.to_string()));
        match done {
            Done::Replaced => summary.replaced += 1,
            Done::Not(why) => summary.not.push((label, why.to_string())),
            Done::Stop(why) => {
                summary.stopped = Some(why);
                break;
            }
        }
    }
    running.clear();
    if summary.replaced > 0 || !summary.not.is_empty() {
        eprintln!("Clean originals: {} replaced, {} not.", summary.replaced, summary.not.len());
    }
    summary
}

/// One upload of a run.
fn one(place: &Place<'_>, plan: &Plan, e: &Entry, running: &Running) -> Done {
    // Who is signed in now: another site than the preview's is not even asked.
    match (place.signed_in)() {
        Err(why) => return Done::Stop(why),
        Ok((server, _)) if crate::publish::check_server(&server).ok().as_deref() != Some(plan.server.as_str()) => return Done::Stop(OTHER_WORKSPACE.to_string()),
        Ok(_) => {}
    }
    // And what the site says of the workspace: the preview's, unstamped.
    let (server, token, workspace_id) = match signed_in_now(place, STAMPED_AGAIN, UNREACHABLE, UNAVAILABLE) {
        Ok(now) => now,
        Err(why) => return Done::Stop(why),
    };
    if server != plan.server || workspace_id != plan.workspace_id || !ours(e, &server, &workspace_id) {
        return Done::Stop(OTHER_WORKSPACE.to_string());
    }
    // Taken off the list meanwhile (deleted, or settled by another check): left alone.
    match place.originals.try_entries() {
        Ok(listed) if listed.iter().any(|l| l.id == e.id) => {}
        Ok(_) => return Done::Not(NOT_CHECKED),
        // A list that is busy, damaged or newer: nothing more is done with it.
        Err(_) => return Done::Stop(LIST_UNREADABLE.to_string()),
    }
    match on_this_computer(place.originals, e) {
        Here::Yes => {}
        Here::No => {
            note(place.originals, e, Some(MISSING));
            return Done::Not(MISSING);
        }
        Here::Unknown => return Done::Not(NOT_CHECKED),
    }
    match on_site(&server, &token, e) {
        // Worth replacing after all: any earlier note goes.
        Ok(None) => note(place.originals, e, None),
        Ok(Some(why)) => {
            note(place.originals, e, Some(why));
            return Done::Not(why);
        }
        Err(why) => return Done::Stop(why),
    }
    let done = media(place, &server, &token, e, running);
    match &done {
        Done::Replaced => {
            if place.originals.finish_replaced(&e.id).is_err() {
                eprintln!("Clean originals: the list could not be changed after a replace (1 item).");
            }
        }
        Done::Not(why) => note(place.originals, e, Some(why)),
        Done::Stop(_) => {}
    }
    done
}

/// An image or a clip: its kept clean file, with a clean preview, through the share's code. Every
/// refusal is said in this card's words.
fn media(place: &Place<'_>, server: &str, token: &str, e: &Entry, running: &Running) -> Done {
    let (Some(media), Some(width), Some(height), Some(file)) = (media_type(e), e.width, e.height, e.files.first()) else { return Done::Not(NOT_CHECKED) };
    let dir = place.originals.dir();
    let data = match std::fs::read(dir.join(file)) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Done::Not(MISSING),
        Err(_) => return Done::Not(NOT_CHECKED),
    };
    let preview = preview_of(dir, e, media, &data, place.ffmpeg, &|| !running.cancelled());
    let item = share::Item { media, data, width, height, duration_ms: e.duration_ms, title: String::new(), preview };
    match share::replace(server, token, &e.item_id, &item, |_, _| !running.cancelled()) {
        Ok(_) => Done::Replaced,
        Err(ReplaceError::Gone) => Done::Not(GONE_ON_SITE),
        Err(ReplaceError::TooManyOpen) => Done::Not(TRY_LATER),
        Err(ReplaceError::TooLargeToRestrict) => Done::Not(RESTRICTED),
        Err(ReplaceError::TooLarge) => Done::Not(TOO_LARGE),
        Err(ReplaceError::Unconfirmed) => Done::Not(NOT_CHECKED),
        Err(ReplaceError::Failed(why)) => {
            eprintln!("Clean originals: a replace failed ({} characters of detail kept out of the log).", why.len());
            Done::Not(FAILED)
        }
        Err(ReplaceError::Unavailable) => Done::Stop(UNAVAILABLE.to_string()),
        Err(ReplaceError::Ended) => Done::Stop(ENDED.to_string()),
        Err(ReplaceError::Full { .. }) => Done::Stop(NO_ROOM.to_string()),
        Err(ReplaceError::Wait(seconds)) => Done::Stop(wait_line(seconds)),
        Err(ReplaceError::SignedOut) => Done::Stop(crate::publish::REJECTED_TOKEN.to_string()),
        Err(ReplaceError::Cancelled) => Done::Stop(STOPPED.to_string()),
    }
}

/// The clean preview of an upload: an image's own picture made small; a clip's kept preview, else
/// a GIF's first frame, else an MP4's first frame through ffmpeg when there is one. None when there
/// is none: the item then goes without one.
fn preview_of(dir: &Path, e: &Entry, media: MediaType, data: &[u8], ffmpeg: Option<&Path>, go_on: &dyn Fn() -> bool) -> Option<Vec<u8>> {
    match media {
        MediaType::Png => image::load_from_memory_with_format(data, image::ImageFormat::Png).ok().and_then(|img| share::preview_of(&img.to_rgba8())),
        MediaType::Gif | MediaType::Mp4 => {
            let kept = e.files.get(1).filter(|f| is_own_name(f)).and_then(|f| std::fs::read(dir.join(f)).ok()).filter(|p| p.len() <= share::PREVIEW_MAX_BYTES);
            kept.or_else(|| match media {
                MediaType::Gif => image::load_from_memory_with_format(data, image::ImageFormat::Gif).ok().and_then(|img| share::preview_of(&img.to_rgba8())),
                _ => ffmpeg.and_then(|exe| first_frame(exe, &dir.join(e.files.first()?), go_on)).and_then(|img| share::preview_of(&img)),
            })
        }
    }
}

/// The first frame of the video at `file`, through ffmpeg: one run with no console window, its
/// arguments as a list, its error text thrown away, stopped after [`FRAME_TIME`]. None on any failure.
fn first_frame(exe: &Path, file: &Path, go_on: &dyn Fn() -> bool) -> Option<image::RgbaImage> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"]).arg(file).args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"]);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.by_ref().take(64 << 20).read_to_end(&mut bytes);
        bytes
    });
    let until = Instant::now() + FRAME_TIME;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            // Stopped at its time limit, or at a cancel.
            Ok(None) if Instant::now() < until && go_on() => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let bytes = reader.join().ok()?;
    if !ended {
        return None;
    }
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).ok().map(|img| img.to_rgba8())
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
