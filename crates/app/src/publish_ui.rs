//! "Publish tour": the server and token state the editor reads, the reason the
//! export panel's button is disabled, the running publishes, the tour picker with its
//! choice between publishing now and a private draft, and the result screen.
//!
//! Everything that talks to the network or the credential store runs on a background
//! thread. The token is never held here: each background job loads it from the store
//! itself and drops it when done, so it never reaches the UI thread after it is saved.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::theme::{self, Strong as _};
use crate::project::{self, Store};
use crate::profiles::{self, Book, Live, Pin};
use crate::publish::access::{Access, Granted};
use crate::publish::{self, Finished, Images, Outcome, RemoteTour, Target};
use crate::originals::Stamping;
use crate::share_ui::{self, who};

/// The result screen's copy button, beside the tour's link.
const COPY: &str = "Copy";

/// The server's cap on a tour title, in characters.
pub const TITLE_MAX: usize = 200;
/// From this many characters the title field shows its count.
const TITLE_COUNT_FROM: usize = 180;
/// Longest tour title shown in a picker row before it is cut with an ellipsis.
pub(crate) const ROW_TITLE_MAX: usize = 40;
/// Prefix of the temporary folder a publish writes its bundle into.
pub const TEMP_PREFIX: &str = "mythicshot-publish-";
/// How long a copy button says "Copied" after a copy that worked.
pub const COPIED_FOR: Duration = Duration::from_secs(2);
/// A leftover publish folder older than this is removed at start-up.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// What a save of a recording that was cut off left behind is removed at start-up once it is this old.
const STAGING_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// What a conversion that was cut off left behind is removed at start-up once it is this old:
/// no conversion of this run has started yet, and an hour leaves alone one that another
/// Mythicshot on this computer is in the middle of.
const CONVERTING_AFTER: Duration = Duration::from_secs(60 * 60);

/// Whether an API token is saved. The token itself is never kept here.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenStatus {
    /// Not looked up yet, or being looked up.
    Checking,
    Saved,
    Missing,
    /// The credential store cannot be used (locked, unavailable), or what it holds is
    /// not a token: the store's message.
    Unavailable(String),
}

/// The server address from the settings and whether a token is saved, shared by the
/// settings window and every editor. `generation` makes a slow lookup that finishes
/// after a newer one leave the newer answer in place.
struct Config {
    server: String,
    /// Debug builds: the server from `MYTHICSHOT_TEST_PUBLISH`, used instead of the saved one
    /// and never written to the settings file.
    test_server: Option<String>,
    token: TokenStatus,
    /// The profiles, the lookups of the active profile's token, and whether the settings file is
    /// behind: see [`Wired`].
    wired: Wired,
    /// The site address the saved token belongs to (as the address rule writes it); None when it is tied to none.
    saved_for: Option<String>,
    /// A new value of `saved_for` the settings file does not hold yet ("" for none).
    saved_for_change: Option<String>,
    /// The setting: an upload keeps its recording on this computer, to be edited later.
    keep_recordings: bool,
    /// The setting: how many GB the saved recordings may take before a publish says so; 0 for never.
    warn_gb: u32,
    /// A page or a dialog asked for the add form or the list of profiles on the Workspace page.
    profiles_request: Option<ProfilesRequest>,
    /// The name the update that adds profiles gave the existing connection, said this run.
    migrated: Option<String>,
    /// Why that update could not run at this start (the credential store's sentence).
    migration_problem: Option<String>,
    /// The profile the previous publish of this run went with ([`note_published`]).
    last_published: Option<String>,
}

static CONFIG: Mutex<Config> = Mutex::new(Config {
    server: String::new(),
    test_server: None,
    token: TokenStatus::Checking,
    wired: Wired { book: Book { list: Vec::new(), active: None, legacy: None }, live: Live { generation: 0, looked: None }, changed: false },
    saved_for: None,
    saved_for_change: None,
    keep_recordings: true,
    warn_gb: 0,
    profiles_request: None,
    migrated: None,
    migration_problem: None,
    last_published: None,
});

/// The decisions about the profiles that the shared state takes, apart from it, so they are
/// tested without the global: the profiles (`server`, `saved_for` and the token follow the
/// active one), the lookups of the active profile's token (each switch or change starts a new
/// one, and a refusal counts only for the profile and the lookup it was made with), and whether
/// the settings file is behind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wired {
    pub book: Book,
    pub live: Live,
    pub changed: bool,
}

impl Wired {
    /// A new lookup for the active profile: the one before stops counting.
    pub fn begin(&mut self) -> (u64, Option<String>) {
        self.live.begin(&self.book)
    }

    /// Make `id` active, and start its lookup; None for no such profile.
    pub fn switch(&mut self, id: &str) -> Option<(u64, Option<String>)> {
        if !self.book.switch(id) {
            return None;
        }
        self.changed = true;
        Some(self.begin())
    }

    /// Take a change made on a copy (`new`, from `before`), keeping what happened meanwhile, and
    /// start a new lookup.
    pub fn take_change(&mut self, before: &Book, new: &Book) -> (u64, Option<String>) {
        let merged = profiles::merge(before, &self.book, new);
        if merged != self.book {
            self.book = merged;
            self.changed = true;
        }
        self.begin()
    }

    /// A refusal of the token looked up last goes on the profile it was looked up for, only.
    pub fn sync(&mut self, refused: &dyn Fn(&str) -> bool) {
        if self.live.attribute(&mut self.book, refused) {
            self.changed = true;
        }
    }

    /// Whether the active profile cannot be used now.
    pub fn refused(&self, refused: &dyn Fn(&str) -> bool) -> bool {
        self.live.active_refused(&self.book, refused)
    }
}

fn config() -> std::sync::MutexGuard<'static, Config> {
    CONFIG.lock().unwrap_or_else(|e| e.into_inner())
}

/// At start-up: take the server from the settings, look up the token and remove
/// publish folders a crash or a forced quit left behind.
pub fn init(settings: &crate::settings::Settings) {
    // Test hook: the server to publish to, for a check against a local server. In memory
    // only, never saved, and never the token.
    #[cfg(debug_assertions)]
    if let Ok(server) = std::env::var("MYTHICSHOT_TEST_PUBLISH") {
        config().test_server = Some(server);
    }
    {
        let mut c = config();
        c.wired.book = Book::of(settings);
        follow_active(&mut c);
    }
    set_keep_recordings(settings.keep_published_recordings);
    set_warn_gb(settings.saved_recordings_warn_gb);
    project::set_enabled(settings.store_recordings_as_video);
    // The active profile is checked once at start, like after every switch; and the profile
    // the update that adds profiles just made, also when another one is active.
    let made = config().migrated.is_some();
    std::thread::spawn(move || {
        refresh_token_now();
        check_active_profile();
        if made && pin().profile.as_deref() != Some(profiles::MIGRATED_ID) {
            check_profile(profiles::MIGRATED_ID);
        }
    });
    std::thread::spawn(|| {
        let temp = std::env::temp_dir();
        sweep_stale(&temp, STALE_AFTER);
        crate::share_ui::sweep_stale(&temp, STALE_AFTER);
    });
    // Look for ffmpeg once per run, on a thread of its own and never on the UI thread (it runs
    // the program twice): the MP4 and WebM exports are offered only when this has found one,
    // and neither it nor the tidying below waits for the other.
    std::thread::spawn(|| {
        mythicshot_recording::ffmpeg::find_now();
    });
    // The saved recordings' folder is looked at off the UI thread, whatever the switches say:
    // what an earlier run could not finish is finished either way. Then this thread is the
    // conversion queue's for the rest of the run.
    std::thread::spawn(|| {
        let store = Store::default_root().map(Store::at);
        if let Some(store) = &store {
            tidy_saved_recordings(store);
        }
        // What expansions for an editor left in the temporary folder when an earlier run was cut off.
        crate::tours_ui::sweep_stale_edits(&crate::tours_ui::edit_base(), std::process::id(), crate::tours_ui::EDIT_STALE_AFTER);
        // Answers what the search above found, once it has: the program is not run again.
        project::start(store.as_ref(), mythicshot_recording::ffmpeg::find_now(), project::gate());
    });
}

/// What a start does to the folder of saved recordings, in the order the store asks for: put
/// back a recording a cut-off save moved aside, finish removals a closed editor was holding
/// up, and remove what cut-off saves left behind a day or more ago; then finish what a swap
/// of frames for a video that was cut off left to do, and remove what cut-off conversions left
/// behind an hour or more ago. No saved recording is removed by it. Never call it on the UI
/// thread.
pub fn tidy_saved_recordings(store: &Store) {
    store.recover_replaced();
    store.finish_removals();
    store.sweep_staging(STAGING_AFTER);
    store.finish_conversions();
    store.sweep_converting(CONVERTING_AFTER);
}

/// The setting "keep the recording when I publish a tour": set at start-up and whenever the
/// settings change.
pub fn set_keep_recordings(keep: bool) {
    config().keep_recordings = keep;
}

/// Whether an upload keeps its recording on this computer.
pub fn keeps_recordings() -> bool {
    config().keep_recordings
}

/// The setting "warn me when saved recordings take more than": set at start-up and whenever
/// the settings change. 0 means no warning.
pub fn set_warn_gb(gb: u32) {
    config().warn_gb = gb;
}

/// How many GB the saved recordings may take before a publish that goes past it says so; 0
/// until the settings are read, and when no limit is set.
pub fn warn_gb() -> u32 {
    config().warn_gb
}

/// The address and the token's site follow the active profile; none without one.
fn follow_active(c: &mut Config) {
    let server = c.wired.book.active().map(|p| p.server.clone());
    c.server = server.clone().unwrap_or_default();
    c.saved_for = server.and_then(|s| publish::check_server(&s).ok());
}

/// The server publishes go to: the test hook's when set, else the saved one.
pub fn server() -> String {
    let c = config();
    c.test_server.clone().unwrap_or_else(|| c.server.clone())
}

/// The test hook's server, when it overrides the saved one.
pub fn test_server() -> Option<String> {
    config().test_server.clone()
}

pub fn token_status() -> TokenStatus {
    config().token.clone()
}

/// A number that changes every time the token is looked up again: at start-up and after
/// each Save and Forget. What was read from the site with an earlier number may belong to
/// another token, so the pages read it again.
pub fn token_epoch() -> u64 {
    config().wired.live.generation
}

/// Look the token up on this thread; never call it on the UI thread.
pub fn refresh_token_now() {
    let (generation, key) = begin_refresh(&mut config());
    finish_refresh(generation, key);
}

/// A new lookup of the active profile's token: the windows show "Checking" from now on, and
/// what was read from the site with the earlier number is read again.
fn begin_refresh(c: &mut Config) -> (u64, Option<String>) {
    c.token = TokenStatus::Checking;
    c.wired.begin()
}

fn finish_refresh(generation: u64, profile: Option<String>) {
    let (status, fingerprint) = match profile.as_deref().map(|id| publish::load_token_at(&publish::OsKeys, &publish::profile_key(id))) {
        Some(Ok(Some(mut token))) => {
            let fingerprint = publish::token_fingerprint(&token);
            wipe(&mut token);
            (TokenStatus::Saved, Some(fingerprint))
        }
        None | Some(Ok(None)) => (TokenStatus::Missing, None),
        Some(Err(e)) => (TokenStatus::Unavailable(e), None),
    };
    let mut c = config();
    if c.wired.live.finish(generation, profile, fingerprint) {
        c.token = status;
    }
}

/// Whether the active profile cannot be used until it is signed in again: the site refused its
/// token (401), now or before. Such a token is saved but does not connect; the windows say so.
/// It stays so until a new sign-in for the same account passes the check, also when the site
/// would take the old token again. A site that is merely unreachable changes nothing.
pub fn token_refused() -> bool {
    sync_profile_state();
    let c = config();
    c.wired.refused(&publish::is_refused)
}

/// A refusal of the token looked up last makes the profile it was looked up for (and no other)
/// need a new sign-in, and the settings file is told.
pub fn sync_profile_state() {
    let mut c = config();
    c.wired.sync(&publish::is_refused);
}

/// What the windows add to [`publish::REJECTED_TOKEN`] for a token the site no longer takes.
pub const SIGN_IN_AGAIN: &str = "Sign in again on the Workspace page of the main window.";

/// The whole sentence for a token the site refused: with a profile, that it needs a new sign-in.
pub fn refused_reason() -> String {
    match config().wired.book.active() {
        Some(p) => profiles::needs_sign_in(&p.name),
        None => format!("{} {SIGN_IN_AGAIN}", publish::REJECTED_TOKEN),
    }
}

// ---- The token belongs to one site ----

/// Where to sort out a token that belongs to another address.
pub const FIX_ON_WORKSPACE: &str = "Choose on the Workspace page whether to use it for this address instead or replace it.";
pub const USE_IT_HERE: &str = "Use it for this address instead";
/// Beside that button: what pressing it does to the address the token belonged to.
pub const USE_IT_HERE_MEANS: &str = "The token will then be used only for this address, and no longer for the one it was saved for. Or replace the token above.";

/// Why the saved token may not be sent to `server`, when it may not: it was saved for
/// another address, or for none. None when it may, and for an address that is not one (the
/// address rule reports that itself). `bound` is the address the token belongs to.
pub fn binding_problem(bound: Option<&str>, server: &str) -> Option<String> {
    let server = publish::check_server(server).ok()?;
    match bound.and_then(|b| publish::check_server(b).ok()) {
        Some(b) if b == server => None,
        Some(b) => Some(match publish::host_of(&b) {
            Some(host) if publish::host_of(&server).as_deref() != Some(host.as_str()) => format!("The saved token belongs to {host}, so it is not sent to this address."),
            _ => format!("The saved token belongs to {b}, so it is not sent to this address."),
        }),
        None => Some("The saved token is not tied to a site address yet, so it is not sent anywhere.".to_string()),
    }
}

/// What a settings file from before the token was tied to an address records, once per
/// install: the address configured at this very start when it is usable, none (an empty
/// string) otherwise. It does not wait for the credential store, which may be locked or
/// slow: whatever token is in it was saved while this address was the configured one.
/// None when nothing is to be done: the adoption already ran, or the file records an address.
pub fn first_binding(settled: bool, recorded: Option<&str>, server: &str) -> Option<String> {
    if settled || recorded.is_some() {
        return None;
    }
    Some(publish::check_server(server).unwrap_or_default())
}

/// Run the one-time adoption on the settings read at start-up, and mark it as run whatever
/// it did, so that it never runs again: from then on a token with no recorded address is
/// tied to none, and only the user ties it. True when the settings changed and must be saved.
pub fn settle_first_binding(settings: &mut crate::settings::Settings) -> bool {
    if settings.publish_binding_settled {
        return false;
    }
    if let Some(site) = first_binding(false, settings.publish_saved_for.as_deref(), &settings.publish_server) {
        settings.publish_saved_for = Some(site);
    }
    settings.publish_binding_settled = true;
    true
}

/// The address the saved token belongs to. In a debug build run with the test hook, that is
/// the hook's address: it was named on purpose for this run.
pub fn token_site() -> Option<String> {
    let c = config();
    match &c.test_server {
        Some(test) => publish::check_server(test).ok(),
        None => c.saved_for.clone(),
    }
}

/// What the Workspace page calls when a token is saved or forgotten. With profiles a token
/// belongs to its profile's address and to nothing else, so nothing is tied here.
pub fn bind_token(site: Option<String>) {
    let _ = site;
}

/// A new binding the settings file does not hold yet, once.
pub fn take_token_site_change() -> Option<String> {
    config().saved_for_change.take()
}

pub fn has_token_site_change() -> bool {
    config().saved_for_change.is_some()
}

/// The active profile's token for a job that is about to send it to `server`, and to nowhere
/// else: refused for any other address than the profile's, whatever the caller checked. A job
/// that runs a while takes a [`pin`] when it starts and uses [`token_for_pin`], so a switch of
/// profile meanwhile changes nothing for it.
pub fn token_for(server: &str) -> Result<String, String> {
    token_for_pin(&pin_for(server))
}

/// The active profile, for a job starting now that sends to `server`.
pub fn pin_for(server: &str) -> Pin {
    Pin { server: server.to_string(), ..pin() }
}

/// The profile a job starting now uses, and the address it sends to: always the active profile,
/// the one the Workspace page shows. Nothing else (such as the profile published to last) picks it.
pub fn pin() -> Pin {
    let book = book();
    let server = {
        let c = config();
        c.test_server.clone().unwrap_or_else(|| c.server.clone())
    };
    pin_in(&book, server)
}

/// The profile the previous publish of this run went with: a publish dialog says so when its
/// own profile is another one. Only ever said, never used to pick a profile.
pub fn last_published() -> Option<String> {
    config().last_published.clone()
}

/// A publish (an image, a clip or a tour) starts now with the profile `pin` names.
pub fn note_published(pin: &Pin) {
    if let Some(id) = &pin.profile {
        config().last_published = Some(id.clone());
    }
}

/// Proposed wording: the status line while "Update tour" asks the site whether the tour was
/// changed there.
pub const CHECKING_TOUR: &str = "Checking the tour…";
/// Proposed wording: the dialog's refusal when the profile changed while the tour was checked.
pub const PROFILE_CHANGED_WHILE_CHECKING: &str = "The profile changed while the tour was being checked, so nothing was updated. Check the profile and update again.";
/// Proposed wording: the same when another publish started meanwhile.
pub const JOB_STARTED_WHILE_CHECKING: &str = "Another upload started while the tour was being checked, so nothing was updated. Update again once it has finished.";

/// Why an "Update tour" held back for the check may not start now: the profile it was started
/// with (`started`) is no longer the active one (`now`) or is gone from `book`, or another job
/// runs. None when it may.
pub fn pending_update_problem(started: &Pin, now: &Pin, book: &Book, job_running: bool) -> Option<&'static str> {
    let same = started.profile == now.profile && started.server == now.server && started.profile.as_deref().is_none_or(|id| book.get(id).is_some());
    if !same {
        return Some(PROFILE_CHANGED_WHILE_CHECKING);
    }
    job_running.then_some(JOB_STARTED_WHILE_CHECKING)
}

/// What the tour dialog says under its heading: where the tour goes ([`share_ui::destination_line`]
/// for the active profile), then the line a switch since the last publish of this session (`last`)
/// gets ([`profiles::switch_notice`]). Empty without an active profile.
pub fn destination_lines(book: &Book, last: Option<&str>) -> Vec<String> {
    let Some(p) = book.active() else { return Vec::new() };
    let mut lines: Vec<String> = share_ui::destination_line(p.workspace.as_deref(), &p.server, p.account.as_deref()).into_iter().collect();
    lines.extend(profiles::switch_notice(book, Some(&p.id), last));
    lines
}

/// [`destination_lines`] for the app's own profiles, drawn under a tour dialog's heading: where
/// it goes muted, a switch since the last publish in the app's caution box.
fn destination_ui(ui: &mut egui::Ui) {
    for (i, line) in destination_lines(&book(), last_published().as_deref()).iter().enumerate() {
        ui.add_space(theme::SPACE_1);
        if i == 0 {
            ui.add(egui::Label::new(RichText::new(line).color(theme::MUTED)).wrap());
        } else {
            theme::caution_box(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(line).color(theme::CAUTION_TEXT)).wrap());
            });
        }
    }
}

/// The profile a job starting now with the profiles `book` uses, sending to `server`.
pub fn pin_in(book: &Book, server: String) -> Pin {
    Pin { profile: book.active().map(|p| p.id.clone()), server }
}

/// The token of the profile `pin` names, for `pin.server` only; see [`profiles::token_for`].
/// In a debug build run with the test hook, the hook's address takes the place of the profile's.
pub fn token_for_pin(pin: &Pin) -> Result<String, String> {
    let (book, test) = {
        let c = config();
        (c.wired.book.clone(), c.test_server.clone())
    };
    match test {
        Some(test) => profiles::token_for_hook(&book, &publish::OsKeys, pin, &test),
        None => profiles::token_for(&book, &publish::OsKeys, pin),
    }
}

// ---- Profiles ----

/// What a page or a dialog asks of the Workspace page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfilesRequest {
    Add,
    Manage,
}

/// The profiles and the active one, as they are now.
pub fn book() -> Book {
    #[cfg(test)]
    if let Some(book) = TEST_BOOK.with(|b| b.borrow().clone()) {
        return book;
    }
    config().wired.book.clone()
}

#[cfg(test)]
thread_local! {
    /// The profiles a test draws a page with, on its own thread only (see [`with_test_book`]).
    static TEST_BOOK: std::cell::RefCell<Option<Book>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` with [`book`] answering `book` on this thread: a picture of a page with profiles,
/// without touching the app's own.
#[cfg(test)]
pub fn with_test_book<R>(book: Book, f: impl FnOnce() -> R) -> R {
    TEST_BOOK.with(|b| *b.borrow_mut() = Some(book));
    let r = f();
    TEST_BOOK.with(|b| *b.borrow_mut() = None);
    r
}

/// Make `id` the active profile: the address, the token, the Tours page and every dialog that
/// has not started a job follow it; a running job keeps the profile it started with. The token
/// is looked up again and the site asked once, off this thread. False for no such profile.
pub fn switch_profile(id: &str) -> bool {
    let (generation, key) = {
        let mut c = config();
        let Some(started) = c.wired.switch(id) else { return false };
        c.token = TokenStatus::Checking;
        follow_active(&mut c);
        started
    };
    std::thread::spawn(move || {
        finish_refresh(generation, key);
        check_active_profile();
    });
    true
}

/// One change of the profiles at a time, so that a change made on a copy is never lost to another.
static CHANGING: Mutex<()> = Mutex::new(());

/// Change the profiles with `change` on the thread that calls (it may use the credential store:
/// never the UI thread), then follow the active one and look its token up again. The change runs
/// on a copy, without the shared state locked while the store is used; what happened to the
/// profiles meanwhile (a switch, a refusal, a check) is kept ([`profiles::merge`]).
pub fn change_profiles<T>(change: impl FnOnce(&mut Book, &dyn publish::KeyStore) -> T) -> T {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let before = config().wired.book.clone();
    let mut new = before.clone();
    let out = change(&mut new, &publish::OsKeys);
    let (generation, key) = {
        let mut c = config();
        c.token = TokenStatus::Checking;
        let started = c.wired.take_change(&before, &new);
        follow_active(&mut c);
        started
    };
    finish_refresh(generation, key);
    out
}

/// Whether anything on this computer holds `ending`'s token now: asked just before it is ended,
/// under the same lock as every change of the profiles, so a profile saved meanwhile with the
/// same token is seen. Only the credential store is read; nothing is sent.
pub fn still_held(ending: &profiles::Ending) -> bool {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let book = config().wired.book.clone();
    ending.held_in(&book, &publish::OsKeys)
}

/// A hold on the token of the profile `pin` names, for a job that is about to read it and send
/// it: a removal or a "Sign in again" ends that token at its site only once every such job let
/// go ([`profiles::holds`]). Taken before the token is read, and kept (moved into the job) until
/// the job ends; None for a job without a profile.
pub fn hold(pin: &Pin) -> Option<profiles::holds::Hold> {
    pin.profile.as_deref().map(|id| profiles::holds::global().hold(id))
}

/// Ask the site once who the active profile's token belongs to, on this thread.
pub fn check_active_profile() {
    if let Some(id) = pin().profile {
        check_profile(&id);
    }
}

/// Ask the site once, with profile `id`'s own token, who it belongs to, on this thread: the
/// answer is kept for that profile alone (its workspace label and its identity), and a refusal
/// (401) makes that profile need a new sign-in. A first profile that turns out to be the account
/// of another profile is joined to it.
pub fn check_profile(id: &str) {
    let Some(server) = config().wired.book.get(id).map(|p| p.server.clone()) else { return };
    let pin = Pin { profile: Some(id.to_string()), server };
    let Ok(mut token) = token_for_pin(&pin) else { return };
    let answer = publish::workspace(&pin.server, &token);
    wipe(&mut token);
    match answer {
        Ok(ws) => note_check(id, &pin.server, &ws),
        Err(e) if e == publish::REJECTED_TOKEN => {
            let mut c = config();
            if profiles::mark_refused(&mut c.wired.book, id) {
                c.wired.changed = true;
            }
        }
        Err(_) => {}
    }
}

/// A check of profile `id` with its own token at `server` passed with `ws`: kept for that
/// profile only, whichever is active now. On this thread (a join uses the credential store).
pub fn note_check(id: &str, server: &str, ws: &publish::Workspace) {
    let twin = {
        let mut c = config();
        if profiles::note_check(&mut c.wired.book, id, server, ws) {
            c.wired.changed = true;
        }
        let legacy = c.wired.book.legacy.as_deref() == Some(id);
        legacy.then(|| profiles::twin_of(&c.wired.book, id)).flatten()
    };
    if let Some(to) = twin {
        let from = id.to_string();
        let joined = change_profiles(|book, store| profiles::attach(book, store, &from, &to));
        if let Err(e) = joined {
            eprintln!("Profiles: could not join the first profile to its twin: {e}");
        }
    }
}

/// The profiles as the settings file should now hold them, once after each change.
pub fn take_book_change() -> Option<Book> {
    let mut c = config();
    std::mem::take(&mut c.wired.changed).then(|| c.wired.book.clone())
}

pub fn has_book_change() -> bool {
    config().wired.changed
}

/// Ask for the add form or the list of profiles on the Workspace page.
pub fn request_profiles(request: ProfilesRequest) {
    config().profiles_request = Some(request);
}

pub fn take_profiles_request() -> Option<ProfilesRequest> {
    config().profiles_request.take()
}

pub fn has_profiles_request() -> bool {
    config().profiles_request.is_some()
}

/// The update that adds profiles made the existing connection the profile with this name.
pub fn set_migrated(name: Option<String>) {
    config().migrated = name;
}

/// The update that adds profiles could not run at this start: the credential store's sentence,
/// shown on the Workspace and Tours pages. It is tried again at the next start.
pub fn set_migration_problem(problem: Option<String>) {
    config().migration_problem = problem;
}

pub fn migration_problem() -> Option<String> {
    config().migration_problem.clone()
}

/// What the pages say this run about that, with the profile's name as it is now; None when it
/// made none, or the profile is gone.
pub fn migrated_notice() -> Option<String> {
    let c = config();
    c.migrated.as_ref()?;
    c.wired.book.legacy.as_deref().and_then(|id| c.wired.book.get(id)).map(|p| profiles::migrated(&p.name))
}

/// Sign out of the active profile: its token is removed from this computer and it waits for a
/// new sign-in. On the thread that calls: never the UI thread.
pub fn forget_active_token() -> Result<(), String> {
    change_profiles(|book, store| match book.active.clone() {
        Some(id) => profiles::sign_out(book, store, &id),
        None => Ok(()),
    })
}

/// A token is never stored for a profile without its check (the add form on the Workspace
/// page does that): what the Workspace page's own Save would do is refused.
pub fn store_without_check(token: &str) -> Result<(), String> {
    let _ = token;
    Err(ADD_SERVER_AND_TOKEN.to_string())
}

/// Overwrite a string's bytes, then empty it, so a token typed into a field does not
/// linger in freed memory.
pub fn wipe(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference into `bytes`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
    drop(bytes);
}

// ---- Running publishes ----

/// One publish in progress: its cancel flag, whether it has ended, and its temporary folder.
#[derive(Default)]
pub struct Run {
    cancel: AtomicBool,
    done: AtomicBool,
    dir: Mutex<Option<PathBuf>>,
    /// Every temporary folder the job named, for a test to see that each is gone.
    #[cfg(test)]
    dirs: Mutex<Vec<PathBuf>>,
    /// Set once the upload is in and the publish step runs: the images copied so far, when known.
    publishing: Mutex<Option<Option<Images>>>,
    /// Who can view the tour, as far as this publish goes.
    viewing: Mutex<Viewing>,
    /// What the result says about a stamped upload.
    stamp: Mutex<StampNote>,
}

/// What a tour's result says about its stamp, each once: the recording was kept so the tour can
/// be replaced with a clean copy although `keep recordings` is off, the clean copy could not be
/// kept, or the upload carries the stamp although the site stored no mark (said only when the
/// clean copy was kept).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StampNote {
    pub kept_for_stamp: bool,
    pub clean_not_kept: bool,
    pub unmarked: bool,
}

impl StampNote {
    /// The result's lines, in the order they show.
    pub fn lines(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.clean_not_kept {
            out.push(CLEAN_NOT_KEPT);
        }
        if self.kept_for_stamp {
            out.push(KEPT_FOR_STAMP);
        }
        // It says a clean copy was kept: only when one was.
        if self.unmarked && !self.clean_not_kept {
            out.push(STAMPED_UNMARKED);
        }
        out
    }
}

/// Who can view a tour after a publish: whether the publish asked for a restriction, and what
/// the site said it applied. The addresses are never part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Viewing {
    /// The publish asked for "Only people I choose" or "Only me". Its result screen offers no
    /// "Try again": that would publish without the restriction.
    pub restricted: bool,
    pub granted: Option<Granted>,
    /// A restricted publish that did not finish: what is left on the site.
    pub left: Option<Left>,
}

/// What a restricted publish that did not finish left on the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// The tour it created was deleted again: nothing is left.
    Deleted,
    /// It created the tour, and deleting it did not go through: a draft anyone could be shown.
    StillThere,
    /// A draft that was there before: publishing it plainly makes it public.
    Draft,
    /// The site took who can view before the publish stopped: the draft keeps it. The site
    /// retires such a publish after 15 minutes (at the workspace's next publish, unpublish, tour
    /// list or item create), and the tour stays a restricted draft.
    Restricted,
    /// The site published it for anyone, and taking it down again failed.
    Online,
}

// ---- Tours whose restriction was not applied ----

/// The tours whose restricted publish did not finish in this session, so that the Tours page
/// asks before publishing one for anyone. In memory only; never the addresses.
static UNFINISHED_RESTRICTIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn unfinished_restrictions() -> std::sync::MutexGuard<'static, Vec<String>> {
    UNFINISHED_RESTRICTIONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A restricted publish of `tour_id` has its draft on the site and has not finished.
pub fn note_unfinished_restriction(tour_id: &str) {
    let mut list = unfinished_restrictions();
    if !list.iter().any(|t| t == tour_id) {
        list.push(tour_id.to_string());
    }
}

/// That publish finished, the tour is gone, or the user chose to publish it for anyone.
pub fn settle_restriction(tour_id: &str) {
    unfinished_restrictions().retain(|t| t != tour_id);
}

/// Whether a plain publish of `tour_id` must be asked about first.
pub fn restriction_unfinished(tour_id: &str) -> bool {
    unfinished_restrictions().iter().any(|t| t == tour_id)
}

static RUNS: Mutex<Vec<Arc<Run>>> = Mutex::new(Vec::new());

fn runs() -> std::sync::MutexGuard<'static, Vec<Arc<Run>>> {
    RUNS.lock().unwrap_or_else(|e| e.into_inner())
}

impl Run {
    /// A new publish, known to [`shutdown`] until it finishes.
    pub fn begin() -> Arc<Run> {
        let run = Arc::new(Run::default());
        runs().push(run.clone());
        run
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// The publish step has started, or moved on: `images` is the server's last count.
    pub fn set_publishing(&self, images: Option<Images>) {
        if let Ok(mut p) = self.publishing.lock() {
            *p = Some(images);
        }
    }

    /// None while writing and uploading; Some in the publish step, with the count when the server gave one.
    pub fn publishing(&self) -> Option<Option<Images>> {
        self.publishing.lock().ok().and_then(|p| *p)
    }

    pub fn set_viewing(&self, viewing: Viewing) {
        if let Ok(mut v) = self.viewing.lock() {
            *v = viewing;
        }
    }

    pub fn viewing(&self) -> Viewing {
        self.viewing.lock().map(|v| *v).unwrap_or_default()
    }

    pub fn set_stamp_note(&self, note: StampNote) {
        if let Ok(mut s) = self.stamp.lock() {
            *s = note;
        }
    }

    pub fn stamp_note(&self) -> StampNote {
        self.stamp.lock().map(|s| *s).unwrap_or_default()
    }

    pub fn set_dir(&self, dir: Option<PathBuf>) {
        #[cfg(test)]
        if let (Some(d), Ok(mut all)) = (&dir, self.dirs.lock()) {
            all.push(d.clone());
        }
        if let Ok(mut d) = self.dir.lock() {
            *d = dir;
        }
    }

    /// Every temporary folder this job named.
    #[cfg(test)]
    pub fn dirs_named(&self) -> Vec<PathBuf> {
        self.dirs.lock().map(|d| d.clone()).unwrap_or_default()
    }

    /// The publish has ended and removed its folder.
    pub fn finish(self: &Arc<Self>) {
        self.set_dir(None);
        self.done.store(true, Ordering::Relaxed);
        runs().retain(|r| !Arc::ptr_eq(r, self));
    }
}

/// Whether a publish or a tour export is running now. An app update waits for it.
pub fn any_running() -> bool {
    !runs().is_empty()
}

/// On quit: cancel every publish, give them up to `wait` to send their abort, then
/// remove the temporary folder of any that is still running.
pub fn shutdown(wait: Duration) {
    let list: Vec<Arc<Run>> = runs().clone();
    if list.is_empty() {
        return;
    }
    for r in &list {
        r.cancel();
    }
    let until = Instant::now() + wait;
    while Instant::now() < until && list.iter().any(|r| !r.done.load(Ordering::Relaxed)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    for r in list.iter().filter(|r| !r.done.load(Ordering::Relaxed)) {
        let dir = r.dir.lock().ok().and_then(|d| d.clone());
        if let Some(dir) = dir {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// A folder name `tempfile` gives a publish: the prefix and six letters or digits.
pub fn is_publish_dir_name(name: &str) -> bool {
    name.strip_prefix(TEMP_PREFIX).is_some_and(|rest| rest.len() == 6 && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Remove publish folders in `temp` older than `age`: only real folders (not links) with
/// exactly the publish name, holding nothing but the bundle folder `tour`.
pub fn sweep_stale(temp: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        if !name.to_str().is_some_and(is_publish_dir_name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
        if !meta.is_dir() || meta.modified().ok().and_then(|m| m.elapsed().ok()).is_none_or(|a| a < age) {
            continue;
        }
        let only_bundle = std::fs::read_dir(e.path()).map(|inner| inner.flatten().all(|i| i.file_name() == "tour")).unwrap_or(false);
        if only_bundle {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

// ---- Why the button is disabled ----

/// Why "Publish tour…" cannot be used right now.
#[derive(Debug, Clone, PartialEq)]
pub enum Blocked {
    Exporting,
    NoSteps,
    NoServer,
    BadServer(String),
    NoToken,
    Checking,
    Store(String),
    /// The saved token belongs to another address than the configured one.
    OtherSite(String),
    /// The site refused the saved token (401) the last time it was sent.
    Refused,
}

pub const ADD_SERVER_AND_TOKEN: &str = "Add a site address and a token on the Workspace page of the main window to publish.";

/// What stops a publish, in the order the user would fix it; None when it can start.
/// `bound` is the address the saved token belongs to ([`token_site`]). A token the site has
/// refused ([`token_refused`]) blocks it too.
pub fn publish_blocked(exporting: bool, has_steps: bool, server: &str, token: &TokenStatus, bound: Option<&str>) -> Option<Blocked> {
    publish_blocked_with(exporting, has_steps, server, token, bound, token_refused())
}

/// [`publish_blocked`] with whether the site refused the saved token given.
pub fn publish_blocked_with(exporting: bool, has_steps: bool, server: &str, token: &TokenStatus, bound: Option<&str>, refused: bool) -> Option<Blocked> {
    if exporting {
        return Some(Blocked::Exporting);
    }
    if !has_steps {
        return Some(Blocked::NoSteps);
    }
    if server.trim().is_empty() {
        return Some(Blocked::NoServer);
    }
    if let Err(e) = publish::check_server(server) {
        return Some(Blocked::BadServer(e));
    }
    match token {
        TokenStatus::Saved => binding_problem(bound, server).map(|p| Blocked::OtherSite(format!("{p} {FIX_ON_WORKSPACE}"))).or(refused.then_some(Blocked::Refused)),
        TokenStatus::Missing => Some(Blocked::NoToken),
        TokenStatus::Checking => Some(Blocked::Checking),
        TokenStatus::Unavailable(e) => Some(Blocked::Store(e.clone())),
    }
}

impl Blocked {
    /// The line under the button. A running export and a tour without steps get none:
    /// the status bar and the tour line already say why.
    pub fn reason(&self) -> Option<String> {
        match self {
            Blocked::Exporting | Blocked::NoSteps => None,
            Blocked::NoServer | Blocked::NoToken => Some(ADD_SERVER_AND_TOKEN.to_string()),
            Blocked::BadServer(e) | Blocked::Store(e) | Blocked::OtherSite(e) => Some(e.clone()),
            Blocked::Checking => Some("Checking for a saved token…".to_string()),
            Blocked::Refused => Some(refused_reason()),
        }
    }

    /// What the picker says when "Upload draft" cannot start: always a sentence.
    pub fn refusal(&self) -> String {
        match self {
            Blocked::Exporting => "Wait for the running export to finish, then upload.".to_string(),
            Blocked::NoSteps => "This recording has no tour steps to upload.".to_string(),
            other => other.reason().unwrap_or_default(),
        }
    }
}

fn count(n: u32, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// The right-hand side of a picker row: "3 chapters · 14 steps · published".
pub fn tour_row_detail(t: &RemoteTour) -> String {
    format!("{} · {} · {}", count(t.chapters, "chapter", "chapters"), count(t.steps, "step", "steps"), t.status)
}

/// A whole picker row as one line: "Title · 3 chapters · 14 steps · draft".
#[cfg_attr(not(test), allow(dead_code))]
pub fn tour_row_label(t: &RemoteTour) -> String {
    format!("{} · {}", t.title, tour_row_detail(t))
}

/// Where a trial uploads (the share and publish windows), only while its uploads carry the stamp.
/// Approved by the owner on 2026-11-30 (Plan 7d).
pub const TRIAL_STAMP: &str = "On a trial, what you upload carries the Mythicshot stamp. Your copy on this computer stays clean.";
/// Under the link of a stamped upload whose clean copy could not be kept. Proposed, for approval.
pub const CLEAN_NOT_KEPT: &str = "Mythicshot could not keep a clean copy of this upload on this computer. The upload itself worked.";
/// Under the link or on the result of an upload that carries the stamp although the site stored no
/// mark for it (the workspace left its trial meanwhile). Proposed, for approval.
pub const STAMPED_UNMARKED: &str = "This upload carries the Mythicshot stamp. Mythicshot kept a clean copy, so it can be replaced later.";
/// On a tour's result when `keep recordings` is off and the recording was kept only because the
/// upload was stamped. Proposed, for approval.
pub const KEPT_FOR_STAMP: &str = "The recording is kept on this computer so the tour can be replaced with a clean copy later. You can remove it under Preferences › Output.";

/// The size of what is saved on this computer, as the Tours page and Preferences both write
/// it: KB under a megabyte, MB with one decimal, whole megabytes from a hundred up, and GB
/// with one decimal from a gigabyte.
pub fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if bytes < 1_048_576 {
        format!("{} KB", (bytes + 512) / 1024)
    } else if mb < 99.95 {
        format!("{mb:.1} MB")
    } else if bytes < 1_073_741_824 {
        format!("{mb:.0} MB")
    } else {
        format!("{:.1} GB", mb / 1024.0)
    }
}

/// A title cut to `max` characters, the last one an ellipsis, when it is longer.
pub fn short_title(title: &str, max: usize) -> String {
    if title.chars().count() <= max { title.to_string() } else { format!("{}…", title.chars().take(max.saturating_sub(1)).collect::<String>().trim_end()) }
}

/// The count shown beside the title field near the limit, "185 / 200".
pub fn title_count(title: &str) -> Option<String> {
    let n = title.chars().count();
    (n >= TITLE_COUNT_FROM).then(|| format!("{n} / {TITLE_MAX}"))
}

// ---- Publish now, or a private draft ----

/// What "Publish tour" does with the upload. Publishing now is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    PublishNow,
    Draft,
}

/// What the upload goes into, as far as the hints care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goes {
    NewTour,
    /// A new chapter of a tour that is not public.
    DraftTour,
    /// A new chapter of a tour that is public now.
    PublicTour,
}

impl Mode {
    pub const ALL: [Mode; 2] = [Mode::PublishNow, Mode::Draft];

    pub fn label(self) -> &'static str {
        match self {
            Mode::PublishNow => "Publish now",
            Mode::Draft => "Upload as a private draft",
        }
    }

    /// The dialog's main button.
    pub fn button(self) -> &'static str {
        match self {
            Mode::PublishNow => "Publish",
            Mode::Draft => "Upload draft",
        }
    }

    /// The line under the option. The server publishes a tour whole, and a draft upload
    /// leaves what is public untouched, so a chapter of an existing tour says so.
    pub fn hint(self, into: Goes) -> &'static str {
        match (self, into) {
            (Mode::PublishNow, Goes::NewTour) => "Anyone with the link can view it.",
            (Mode::PublishNow, Goes::DraftTour) => "Publishes the whole tour with this chapter. Anyone with the link can view it.",
            (Mode::PublishNow, Goes::PublicTour) => "Republishes the whole tour with this chapter. Anyone with the link can view it.",
            (Mode::Draft, Goes::NewTour | Goes::DraftTour) => "Nothing goes public.",
            (Mode::Draft, Goes::PublicTour) => "Nothing new goes public. The public version stays as it is.",
        }
    }
}

/// The status-bar message during the publish step: "Publishing… 12 of 22 images".
pub fn publishing_message(images: Option<Images>) -> String {
    match images {
        None => "Publishing…".to_string(),
        Some((done, 1)) => format!("Publishing… {done} of 1 image"),
        Some((done, total)) => format!("Publishing… {done} of {total} images"),
    }
}

// ---- Keeping the recording ----

/// What became of keeping the recording of an upload on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// Saved. `left_out`: what could not be saved with it, in words for a sentence ("the cover
    /// logo", "a pasted picture"); empty when everything was. `over`: this save took the saved
    /// recordings past the limit, with what they take now in bytes and the limit in GB; `None`
    /// when it did not, also when they were past it before.
    Saved { left_out: Vec<String>, over: Option<(u64, u32)> },
    /// The setting is off: nothing was saved, and there is nothing to say.
    Off,
    /// Not saved; the reason, as the store words it (lower-case, to follow [`NOT_KEPT`]), or
    /// [`project::NOT_PUT_BACK`], a sentence that stands alone.
    Failed(String),
}

/// An upload that worked: what became of it on the site, and of its recording on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct PublishDone {
    pub finished: Finished,
    pub kept: Kept,
}

/// Before the reason a recording could not be kept; true for a new tour and for a chapter
/// added to one. The wording is proposed and waits for the owner's approval.
pub const NOT_KEPT: &str = "The recording could not be saved on this computer, so it can't be edited later: ";
/// Before the list of what a kept recording was saved without. The wording is proposed and waits for the owner's approval.
pub const KEPT_WITHOUT: &str = "The recording was saved for later editing, but without ";
/// The reason when this computer has no folder for saved recordings: keeping is simply off.
/// The wording is proposed and waits for the owner's approval.
pub const NO_FOLDER_FOR_RECORDINGS: &str = "the folder for saved recordings could not be found on this computer.";
/// The reason when saving broke off for no reason the store could name.
/// The wording is proposed and waits for the owner's approval.
pub const KEEPING_BROKE_OFF: &str = "saving failed because of an internal error.";

/// What the project format calls a thing that could not be saved or restored, and what
/// several of them are called after their number. The wording is proposed and waits for the
/// owner's approval.
const SEVERAL: [(&str, &str); 5] = [
    ("a pasted picture", "pasted pictures"),
    ("an annotation on a frame the recording does not have", "annotations on frames the recording does not have"),
    ("an annotation that could not be read", "annotations that could not be read"),
    ("an annotation of a kind this version does not know", "annotations of a kind this version does not know"),
    ("an annotation far outside the picture", "annotations far outside the picture"),
];

/// The end of a sentence that lists `things`: "the cover logo and 2 pasted pictures.". Each
/// kind is named once, in the order it came up, with its number when there are several.
pub fn listed(things: &[String]) -> String {
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for thing in things.iter().map(|t| t.as_str()) {
        match kinds.iter_mut().find(|(kind, _)| *kind == thing) {
            Some((_, n)) => *n += 1,
            None => kinds.push((thing, 1)),
        }
    }
    let named: Vec<String> = kinds
        .iter()
        .map(|(kind, n)| match (n, SEVERAL.iter().find(|(one, _)| one == kind)) {
            (1, _) => kind.to_string(),
            (n, Some((_, several))) => format!("{n} {several}"),
            (n, None) => format!("{kind} ({n} times)"),
        })
        .collect();
    match named.split_last() {
        None => ".".to_string(),
        Some((last, [])) => format!("{last}."),
        Some((last, rest)) => format!("{} and {last}.", rest.join(", ")),
    }
}

/// Before the reason the saved recording could not be rewritten after an update: the site has
/// the changes and the recording on this computer does not. The wording is proposed and waits
/// for the owner's approval.
pub const UPDATE_NOT_SAVED: &str = "The changes were uploaded, but the recording saved on this computer could not be updated, so it no longer matches the tour: ";

/// The result screen's sentence about the recording, when there is something to say: it could
/// not be kept, or it was kept without something. After an `update` the recording was saved
/// before, so a save that failed is said as what it is: the saved one no longer matches.
pub fn kept_note(kept: &Kept, update: bool) -> Option<String> {
    match kept {
        Kept::Off => None,
        Kept::Saved { left_out, .. } if left_out.is_empty() => None,
        Kept::Saved { left_out, .. } => Some(format!("{KEPT_WITHOUT}{}", listed(left_out))),
        Kept::Failed(reason) if reason == project::NOT_PUT_BACK => Some(reason.clone()),
        Kept::Failed(reason) if update => Some(format!("{UPDATE_NOT_SAVED}{reason}")),
        Kept::Failed(reason) => Some(format!("{NOT_KEPT}{reason}")),
    }
}

/// What a save that worked says about the limit: `Some` with the new total and the limit only
/// when this save crossed it. `after` is what the saved recordings take once it is saved and
/// `added` what this save added, so what they took before is the difference; a total that was
/// past the limit already, one still within it, and no limit (0) are all `None`.
pub fn went_over(after: u64, added: u64, limit_gb: u32) -> Option<(u64, u32)> {
    project::pushed_over(after.saturating_sub(added), after, limit_gb).then_some((after, limit_gb))
}

/// The result screen's sentence about the limit, when this publish took the saved recordings
/// past it. Nothing is removed or held back because of it.
pub fn over_note(kept: &Kept) -> Option<String> {
    match kept {
        Kept::Saved { over: Some((bytes, limit_gb)), .. } => Some(project::over_limit_sentence(*bytes, *limit_gb)),
        Kept::Saved { over: None, .. } | Kept::Off | Kept::Failed(_) => None,
    }
}

// ---- The result screen ----

/// What the tour was before this upload, as far as the app knows: the result screen needs
/// it to say the truth about a tour that was already public, and to count the tour's steps.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Before {
    /// The tour was public already. An upload that is not published leaves that version live.
    pub public: bool,
    /// Its public link, when the tour list gave one.
    pub link: Option<String>,
    /// The steps it had: 0 for a new tour, None when not known.
    pub steps: Option<u32>,
}

impl Before {
    /// A tour that this upload creates.
    pub fn new_tour() -> Before {
        Before { public: false, link: None, steps: Some(0) }
    }

    /// A tour from the picker's list.
    pub fn of(tour: &RemoteTour) -> Before {
        Before { public: tour.status == "published", link: tour.link.clone(), steps: Some(tour.steps) }
    }
}

/// After an update that was uploaded and not published, whatever the reason.
const UPDATE_NOT_PUBLIC: &str = "The update is uploaded, but the public page still shows the previous version.";
/// After an update the site would not publish, because that would publish more than the update.
/// The wording is proposed and waits for the owner's approval.
pub const UPDATE_HELD: &str = "This tour has other changes that were never published, so the update was uploaded without publishing. Publish the changes from the Tours page when all of it is ready.";

/// The result screen's heading. `update` is whether a chapter was replaced over the same link
/// ("Update tour"), as opposed to a new tour or a new chapter.
pub fn result_heading(outcome: &Outcome, update: bool) -> &'static str {
    match (outcome, update) {
        (Outcome::Public { .. }, false) => "Tour published",
        (Outcome::Draft | Outcome::NotPublic { .. }, false) => "Draft uploaded",
        // Only an update is ever held back. Should one come up otherwise, it is an upload that is not public.
        (Outcome::Held, false) => "Draft uploaded",
        (Outcome::Public { .. }, true) => "Tour updated",
        (Outcome::Draft, true) => "Draft updated",
        (Outcome::NotPublic { .. }, true) => "Update uploaded",
        (Outcome::Held, true) => "Update uploaded",
    }
}

/// The step count beside the tour's title, always the tour's own when it can be known:
/// after a publish the server's count; otherwise what the tour had plus what was
/// uploaded. When what the tour had is not known, the upload's count, named as such.
/// An update replaces a chapter, so what the tour had is never added to it: without a
/// publish the count is the replaced chapter's new one, named as the chapter's.
pub fn result_steps(done: &Finished, before: &Before, update: bool) -> String {
    let n = |steps: usize| count(u32::try_from(steps).unwrap_or(u32::MAX), "step", "steps");
    match (&done.outcome, update, before.steps) {
        (Outcome::Public { .. }, _, _) => n(done.steps),
        (Outcome::Draft | Outcome::NotPublic { .. } | Outcome::Held, true, _) => format!("this chapter: {}", n(done.steps)),
        (_, false, Some(had)) => n(done.steps.saturating_add(had as usize)),
        (_, false, None) => format!("this chapter: {}", n(done.steps)),
    }
}

/// Whether the tour is public after this upload, in the line's last words. A tour that
/// was public before stays public whatever became of this upload: the server switches
/// versions only when a publish finishes. After an update the site itself has said what the
/// tour is: a draft, or public with the update waiting.
fn result_visibility(outcome: &Outcome, before: &Before, update: bool) -> &'static str {
    match (outcome, update) {
        (Outcome::Public { .. }, _) => "public",
        (Outcome::Draft, true) => "not public",
        (Outcome::NotPublic { .. } | Outcome::Held, true) => "the public version is unchanged",
        (_, false) if before.public => "the public version is unchanged",
        (_, false) => "not public",
    }
}

/// "Customer onboarding · 14 steps · public".
pub fn result_line(title: &str, done: &Finished, before: &Before, update: bool) -> String {
    format!("{} · {} · {}", short_title(title, ROW_TITLE_MAX), result_steps(done, before, update), result_visibility(&done.outcome, before, update))
}

/// Where the upload stands when it was not published, as a sentence.
fn uploaded_sentence(before: &Before, update: bool) -> &'static str {
    if update {
        UPDATE_NOT_PUBLIC
    } else if before.public {
        "The draft is uploaded; the public version is unchanged."
    } else {
        "The draft is uploaded, but it is not public."
    }
}

/// What else the result screen has to say, and whether it is an error.
pub fn result_note(outcome: &Outcome, before: &Before, update: bool) -> Option<(String, bool)> {
    match outcome {
        Outcome::Draft | Outcome::Public { url: Some(_) } => None,
        Outcome::Public { url: None } if before.link.is_some() => None,
        Outcome::Public { url: None } => Some(("The tour is public, but the server gave no link that can be shown. Look it up in the server's tour list.".to_string(), false)),
        // Not an error: the site did what is safe, and the user finishes it on the Tours page.
        Outcome::Held if update => Some((UPDATE_HELD.to_string(), false)),
        Outcome::Held => None,
        Outcome::NotPublic { cancelled: true, .. } => Some((format!("Publishing was cancelled. {}", uploaded_sentence(before, update)), false)),
        Outcome::NotPublic { cancelled: false, error } => Some((format!("{error} {}", uploaded_sentence(before, update)), true)),
    }
}

/// The link the result screen offers: the new one after a publish; for a tour that was
/// public before and still is, the link the tour list gave.
pub fn result_link<'a>(outcome: &'a Outcome, before: &'a Before) -> Option<&'a str> {
    match outcome {
        Outcome::Public { url: Some(url) } => Some(url),
        Outcome::Public { url: None } => before.link.as_deref(),
        Outcome::Draft | Outcome::NotPublic { .. } => before.link.as_deref().filter(|_| before.public),
        // Held back: the tour is public, and its link still shows the version before the update.
        Outcome::Held => before.link.as_deref().filter(|_| before.public),
    }
}

/// The one-line message for the status bar and the log. It never holds the link.
pub fn result_status(done: &Finished, before: &Before, update: bool) -> String {
    if update {
        // The count is the tour's after a publish, and the replaced chapter's new one for a draft.
        let steps = count(u32::try_from(done.steps).unwrap_or(u32::MAX), "step", "steps");
        return match &done.outcome {
            Outcome::Public { .. } => format!("Tour updated: {steps}"),
            Outcome::Draft => format!("Draft updated: {steps}"),
            Outcome::NotPublic { .. } => "Update uploaded: the public page still shows the previous version".to_string(),
            Outcome::Held => "Update uploaded: the public page still shows the previous version".to_string(),
        };
    }
    let steps = result_steps(done, before, false);
    let rest = if before.public { "the public version is unchanged" } else { "the draft is uploaded, but not public" };
    match &done.outcome {
        Outcome::Public { .. } => format!("Tour published: {steps}"),
        Outcome::Draft if before.public => format!("Tour uploaded as a draft: {steps}; the public version is unchanged"),
        Outcome::Draft => format!("Tour uploaded as a draft: {steps}"),
        // Only an update is ever held back; said as the draft upload it then is.
        Outcome::Held if before.public => format!("Tour uploaded as a draft: {steps}; the public version is unchanged"),
        Outcome::Held => format!("Tour uploaded as a draft: {steps}"),
        Outcome::NotPublic { cancelled: true, .. } => format!("Publishing cancelled: {rest}"),
        Outcome::NotPublic { cancelled: false, .. } => format!("Publishing failed: {rest}"),
    }
}

/// What the user chose on the result screen.
#[derive(Debug, Clone, PartialEq)]
pub enum ResultAction {
    Done,
    /// Publish the uploaded tour again, without uploading; see [`take_retry`].
    Retry,
    /// Open the public link in the browser; the screen stays.
    Open(String),
}

/// What "Try again" needs: the tour to publish, and what the next result screen shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Retry {
    pub title: String,
    pub before: Before,
    pub tour_id: String,
    /// The chapter the upload made, as its commit answered.
    pub chapter_id: String,
    /// The steps the upload had.
    pub steps: usize,
    /// What became of the upload's recording. A retry publishes only: it saves nothing again,
    /// and its result screen says what the first one said.
    pub kept: Kept,
    /// The upload was an update of a chapter: the next result screen words it as one.
    pub update: bool,
}

/// "Try again": takes the result screen away and says what to publish, but only when
/// the publish can start. While another job runs the screen stays as it is, so the
/// result and its "Try again" are never lost.
pub fn take_retry(screen: &mut Option<ResultDialog>, job_running: bool) -> Option<Retry> {
    if job_running || !screen.as_ref().is_some_and(ResultDialog::can_retry) {
        return None;
    }
    screen.take().map(|d| Retry { title: d.title, before: d.before, tour_id: d.done.tour_id, chapter_id: d.done.chapter_id, steps: d.done.steps, kept: d.kept, update: d.update })
}

/// The screen after a publish or a draft upload: what happened, and for a public tour its link.
pub struct ResultDialog {
    title: String,
    before: Before,
    done: Finished,
    kept: Kept,
    /// A chapter was replaced over the same link, as opposed to a new tour or a new chapter.
    update: bool,
    /// When Copy last put the link on the clipboard, by [`ResultDialog::clock`].
    copied: Option<Instant>,
    /// The time "Copied" is measured by; the tests move their own.
    clock: Box<dyn Fn() -> Instant + Send>,
    /// Who can view the tour, as this publish left it.
    viewing: Viewing,
    /// What this upload's stamp leaves to say.
    stamp: StampNote,
}

/// The result line's last words for a tour that went public restricted.
fn restricted_words(granted: Granted) -> &'static str {
    match granted {
        Granted::People(_) => who::ONLY_PEOPLE_WORDS,
        Granted::Me => who::ONLY_ME_WORDS,
    }
}

impl ResultDialog {
    pub fn new(title: String, before: Before, done: PublishDone) -> ResultDialog {
        ResultDialog { title, before, done: done.finished, kept: done.kept, update: false, copied: None, clock: Box::new(Instant::now), viewing: Viewing::default(), stamp: StampNote::default() }
    }

    /// The screen of a publish that set who can view (see [`Viewing`]).
    pub fn with_viewing(mut self, viewing: Viewing) -> ResultDialog {
        self.viewing = viewing;
        self
    }

    /// The screen of a stamped upload (see [`StampNote`]).
    pub fn with_stamp(mut self, stamp: StampNote) -> ResultDialog {
        self.stamp = stamp;
        self
    }

    /// The lines about the stamp, each said once.
    pub(crate) fn stamp_lines(&self) -> Vec<&'static str> {
        self.stamp.lines()
    }

    /// Who can open the tour now, when the site said it is restricted and the tour went public.
    fn granted(&self) -> Option<Granted> {
        self.viewing.granted.filter(|_| matches!(self.done.outcome, Outcome::Public { .. }))
    }

    /// "Customer onboarding · 14 steps · public", or "… · only you" for a restricted tour; only
    /// the title for a tour that was deleted again.
    fn line(&self) -> String {
        if self.viewing.left == Some(Left::Deleted) {
            return short_title(&self.title, ROW_TITLE_MAX);
        }
        let line = result_line(&self.title, &self.done, &self.before, self.update);
        match self.granted() {
            Some(g) => match line.strip_suffix("public") {
                Some(rest) => format!("{rest}{}", restricted_words(g)),
                None => line,
            },
            None => line,
        }
    }

    /// The screen's heading.
    fn heading(&self) -> &'static str {
        if self.viewing.left == Some(Left::Deleted) {
            return who::NOT_PUBLISHED_HEADING;
        }
        result_heading(&self.done.outcome, self.update)
    }

    /// What else the screen says, and whether it is an error. A restricted publish that did not
    /// finish says what is left on the site, never "not public" after a sentence about who can view.
    fn note(&self) -> Option<(String, bool)> {
        if let (true, Some(left), Outcome::NotPublic { cancelled, error }) = (self.viewing.restricted, self.viewing.left, &self.done.outcome) {
            let base = if *cancelled { "Publishing was cancelled.".to_string() } else { error.clone() };
            let tail = match left {
                Left::Deleted => Some(who::NOTHING_LEFT),
                Left::StillThere => Some(who::STILL_THERE),
                Left::Draft => Some(who::DRAFT_PUBLIC_IF_PUBLISHED),
                Left::Restricted => Some(who::STAYS_AS_CHOSEN),
                Left::Online => None,
            };
            let text = match tail {
                Some(tail) => format!("{base} {tail}"),
                None => base,
            };
            return Some((text, !cancelled));
        }
        result_note(&self.done.outcome, &self.before, self.update)
    }

    /// The small lock line under the link, for a restricted tour.
    fn lock(&self) -> Option<String> {
        self.granted().map(who::online_line)
    }

    /// The screen on another clock than the real one.
    #[cfg(test)]
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + 'static) -> ResultDialog {
        self.clock = Box::new(clock);
        self
    }

    /// How long Copy still says "Copied"; None when it does not.
    fn copied_left(&self) -> Option<Duration> {
        let since = (self.clock)().saturating_duration_since(self.copied?);
        COPIED_FOR.checked_sub(since).filter(|left| !left.is_zero())
    }

    /// The screen after "Update tour", and after "Try again" for an update.
    pub fn after_update(title: String, before: Before, done: PublishDone) -> ResultDialog {
        ResultDialog { update: true, ..ResultDialog::new(title, before, done) }
    }

    /// The sentence about the recording on this computer, when the screen has one.
    fn kept_line(&self) -> Option<String> {
        // A stamped upload's recording is its clean copy: that it could not be kept is said once,
        // by the stamp's own line, not by the setting's.
        if self.stamp.clean_not_kept && matches!(self.kept, Kept::Failed(_)) {
            return None;
        }
        kept_note(&self.kept, self.update)
    }

    /// The sentence about the limit, when this publish went past it. An update saves over a
    /// recording that was there already, so it never has one.
    fn over_line(&self) -> Option<String> {
        if self.update { None } else { over_note(&self.kept) }
    }

    fn url(&self) -> Option<&str> {
        result_link(&self.done.outcome, &self.before)
    }

    /// The link is the version published before, not something this upload made.
    fn link_is_older(&self) -> bool {
        !matches!(self.done.outcome, Outcome::Public { .. })
    }

    /// What a press on "Open in browser" asks for.
    fn open_action(&self) -> Option<ResultAction> {
        // Opened for viewing: the site shows "Back to dashboard". The link shown and copied stays as it is.
        self.url().map(|u| ResultAction::Open(publish::share::viewing_link(u)))
    }

    fn can_retry(&self) -> bool {
        matches!(self.done.outcome, Outcome::NotPublic { cancelled: false, .. }) && !self.viewing.restricted
    }

    /// Draw the screen; Some once the user picks something. Escape and Enter are "Done",
    /// and both keys are taken from the editor.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<ResultAction> {
        let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        if escape || enter {
            return Some(ResultAction::Done);
        }
        let mut action = None;
        let copied = self.copied_left().is_some();
        share_ui::modal(egui::Id::unique("publish-tour-result")).frame(share_ui::window_frame(ctx)).show(ctx, |ui| {
            theme::roomy(ui);
            ui.set_width(share_ui::WINDOW_WIDTH);
            share_ui::heading_label(ui, self.heading());
            ui.label(RichText::new(self.line()).color(theme::MUTED)).on_hover_text(&self.title);
            if let Some((note, is_error)) = self.note() {
                ui.add_space(theme::SPACE_2);
                ui.add(egui::Label::new(RichText::new(note).color(if is_error { theme::DANGER_TEXT } else { theme::MUTED })).wrap());
            }
            // Not an error of the upload: the tour is on the site either way.
            if let Some(note) = self.kept_line() {
                ui.add_space(theme::SPACE_2);
                ui.add(egui::Label::new(RichText::new(note).color(theme::MUTED)).wrap());
            }
            for line in self.stamp_lines() {
                ui.add_space(theme::SPACE_2);
                ui.add(egui::Label::new(RichText::new(line).color(theme::MUTED)).wrap());
            }
            // A line of its own under it: the recording was kept, and nothing is removed.
            if let Some(note) = self.over_line() {
                ui.add_space(theme::SPACE_2);
                ui.add(egui::Label::new(RichText::new(note).color(theme::MUTED)).wrap());
            }
            let url = self.url().map(str::to_string);
            if let Some(url) = &url {
                share_ui::gap(ui, share_ui::BLOCK_GAP);
                if self.link_is_older() {
                    ui.label(RichText::new("The public version's link:").color(theme::MUTED).size(theme::SMALL_SIZE));
                }
                if share_ui::link_row(ui, url, COPY, copied).clicked() {
                    ctx.copy_text(url.clone());
                    self.copied = Some((self.clock)());
                    // This frame still says Copy: the next one, now, says Copied.
                    ctx.request_repaint();
                }
            }
            if let Some(lock) = self.lock() {
                ui.add_space(theme::SPACE_2);
                who::lock_line(ui, &lock, theme::MUTED);
            }
            share_ui::gap(ui, share_ui::BLOCK_GAP);
            // With a link the accent belongs to Copy; without one it stays on Done, as before.
            let retry = self.can_retry();
            let mut row = Vec::new();
            if url.is_some() {
                row.push(share_ui::ActionButton { label: share_ui::OPEN_IN_BROWSER, accent: false });
            }
            if retry {
                row.push(share_ui::ActionButton { label: "Try again", accent: false });
            }
            row.push(share_ui::ActionButton { label: "Done", accent: url.is_none() });
            let mut responses = share_ui::action_row(ui, &row).into_iter();
            if url.is_some() && responses.next().is_some_and(|r| r.clicked()) {
                action = self.open_action();
            }
            if retry && responses.next().is_some_and(|r| r.on_hover_text("Publish the uploaded draft, without uploading it again").clicked()) {
                action = Some(ResultAction::Retry);
            }
            if responses.next().is_some_and(|r| r.clicked()) {
                action = Some(ResultAction::Done);
            }
        });
        // A frame for when "Copied" goes back, worked out after a click on Copy; none after that.
        match self.copied_left() {
            Some(left) => ctx.request_repaint_after(left),
            None => self.copied = None,
        }
        action
    }
}

// ---- The picker ----

enum ListState {
    Loading,
    Loaded(Vec<RemoteTour>),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Choice {
    New,
    Tour(String),
}

/// The tour and chapter an editor's recording was saved for: what "Update tour" replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTarget {
    pub tour_id: String,
    pub chapter_id: String,
    pub tour_title: String,
}

/// Whether the dialog can offer "Update", from what the site said so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOffer {
    /// The site is still being asked.
    Checking,
    /// The tour is on the site, and the site can replace a chapter. `public`: the tour is public now.
    Offered { public: bool },
    /// The site is older than 0.1.4, or tells no version.
    SiteTooOld,
    /// The tour is not in the workspace's list.
    TourGone,
}

/// What the dialog offers for the tour `tour_id`. `version_known` is whether the site has
/// answered about itself (`version` is what it said, None for a site that tells none), and
/// `tours` the workspace's list once it is read. The version decides first: a site that cannot
/// replace a chapter is not asked for its list.
pub fn update_offer(version_known: bool, version: Option<&str>, tours: Option<&[RemoteTour]>, tour_id: &str) -> UpdateOffer {
    if !version_known {
        return UpdateOffer::Checking;
    }
    if !publish::supports_update(version) {
        return UpdateOffer::SiteTooOld;
    }
    match tours {
        None => UpdateOffer::Checking,
        Some(tours) => match tours.iter().find(|t| t.id == tour_id) {
            Some(t) => UpdateOffer::Offered { public: t.is_public() },
            None => UpdateOffer::TourGone,
        },
    }
}

/// The first choice of an editor with a tour and chapter to replace. Approved wording.
pub const REPLACE_LABEL: &str = "Replace this chapter";
/// The second: a new chapter of one of the workspace's tours. Approved wording.
pub const CHAPTER_LABEL: &str = "Add as a new chapter to";

/// The muted line under "Replace this chapter": `"Chapter one" in Customer onboarding. The link
/// stays the same.` Approved wording; both titles are cut like a row of the tour list.
pub fn replace_hint(chapter_title: &str, tour_title: &str) -> String {
    format!("\"{}\" in {}. The link stays the same.", short_title(chapter_title, ROW_TITLE_MAX), short_title(tour_title, ROW_TITLE_MAX))
}

/// Under "Replace this chapter", what replacing does to a tour that is public now. Wording
/// given by the owner's review.
pub const REPLACE_PUBLIC: &str = "The public page changes when the update is done.";
/// The same for a draft, or a tour that is not published now. Wording given by the owner's review.
pub const REPLACE_DRAFT: &str = "The tour stays a draft.";

/// The third choice. Approved wording.
pub const NEW_TOUR_LABEL: &str = "New tour";
pub const NEW_TOUR_HINT: &str = "A new link. The existing tour is left as it is.";
pub const UPDATE_BUTTON: &str = "Update tour";
/// Why Update is not offered on an older site. The wording is proposed and waits for the owner's approval.
pub const UPDATE_NEEDS_NEWER_SITE: &str = "Updating a tour over the same link needs a site running version 0.1.4 or newer.";
/// Why Update is not offered for a tour the site does not list. The wording is proposed and waits for the owner's approval.
pub const TOUR_NOT_ON_SITE: &str = "This tour is no longer on the site, so it can be published as a new tour or a new chapter.";
/// Why Update is not offered when the site address in Workspace is not the one the recording
/// was saved for: its tour may well exist, on the other site. The wording is proposed and waits
/// for the owner's approval.
pub const SAVED_FOR_ANOTHER_ADDRESS: &str = "This recording was saved for another site address, so here it can be published as a new tour or a new chapter.";
/// Why Replace is not offered for a chapter the site said it no longer has, when the editor
/// last tried to replace it. The wording is proposed and waits for the owner's approval.
pub const CHAPTER_NOT_ON_SITE: &str = "This chapter is no longer on the site, so it can be published as a new tour or a new chapter.";
/// Under the Update choice, when the cover logo could not be opened with the recording and
/// has not been added again: an update of the tour's first chapter carries the tour's
/// settings, so the tour on the site would lose its logo. The wording is proposed and waits
/// for the owner's approval.
pub const UPDATE_REMOVES_LOGO: &str = "The cover logo could not be opened with this recording, so updating removes it from the tour. Add the logo again in Properties to keep it.";

/// The line under the Update choice about a cover logo that is missing: only while Update is
/// offered, and only for a recording that was opened without its logo and still has none.
fn logo_warning(shown: &Shown, logo_missing: bool) -> Option<&'static str> {
    (logo_missing && matches!(shown, Shown::Update { .. })).then_some(UPDATE_REMOVES_LOGO)
}

/// Whether pressing Update again can work after an update failed with `error`: not when the
/// tour or the chapter is gone, and not on a site that cannot replace a chapter.
pub fn update_can_be_tried_again(error: &str) -> bool {
    !(publish::is_gone(error) || publish::is_chapter_gone(error) || publish::needs_newer_site(error))
}

/// Why an upload did not start, as the dialog shows it: a heading and a small line only for a
/// message that has them, around the sentence.
#[derive(Debug, PartialEq)]
struct Refusal<'a> {
    heading: Option<&'static str>,
    body: &'a str,
    note: Option<&'static str>,
}

fn refusal_parts(why: &str) -> Refusal<'_> {
    match publish::full_workspace(why) {
        Some(body) => Refusal { heading: Some(publish::FULL_HEADING), body, note: Some(publish::FULL_NOTE) },
        None => Refusal { heading: None, body: why, note: None },
    }
}

/// Draw why the last upload did not start, under the dialog's choices.
fn show_refusal(ui: &mut egui::Ui, why: &str) {
    let r = refusal_parts(why);
    ui.add_space(theme::SPACE_2);
    if let Some(heading) = r.heading {
        ui.add(egui::Label::new(RichText::new(heading).color(theme::DANGER_TEXT).bold()).wrap());
        ui.add_space(2.0);
    }
    ui.add(egui::Label::new(RichText::new(r.body).color(theme::DANGER_TEXT)).wrap());
    if let Some(note) = r.note {
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(note).color(theme::MUTED).size(theme::SMALL_SIZE)).wrap());
    }
}

/// The dialog to show again after a publish or an update ended with `error` and nothing
/// uploaded; None when none comes back. `left` is the dialog as the user left it when the
/// upload started. A workspace without room brings that very dialog back, with its title, its
/// choice and its mode, and the message under them: nothing is chosen for the user. Any other
/// failed update gets the dialog `again` makes for it; a cancel brings nothing back.
pub fn dialog_after_refusal(left: Option<Picker>, error: String, updating: bool, again: impl FnOnce(String) -> Option<Picker>) -> Option<Picker> {
    if error == publish::CANCELLED {
        return None;
    }
    match left.filter(|_| publish::full_workspace(&error).is_some()) {
        Some(mut picker) => {
            picker.refuse(error);
            Some(picker)
        }
        None if updating => again(error),
        None => None,
    }
}

/// The three things the dialog of an editor with a tour and chapter to replace can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditChoice {
    /// "Replace this chapter".
    Update,
    /// "Add as a new chapter to" a tour of the list.
    Chapter,
    NewTour,
}

/// What a dialog opened through Edit shows, from what is known.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    /// The site is being asked: nothing can be chosen.
    Asking,
    /// The site could not be asked; the reason, beside "Retry". Only a new tour can be chosen.
    Failed(String),
    /// Update is offered, first and by default.
    Update { public: bool },
    /// Update is not offered, with the line that says why when there is one to say. A new
    /// chapter and a new tour still are.
    OnlyNew(Option<&'static str>),
}

/// What is chosen: Update when it is offered and nothing else was picked. A new chapter or a
/// new tour only once the user picked it, also while Update is not offered, so that Enter never
/// makes a new tour or chapter of what was meant as an update. Those two can be picked while the
/// site is still asked.
fn edit_choice(shown: &Shown, picked: Option<EditChoice>) -> Option<EditChoice> {
    match (picked, shown) {
        (None | Some(EditChoice::Update), Shown::Update { .. }) => Some(EditChoice::Update),
        (None | Some(EditChoice::Update), _) => None,
        (Some(other), _) => Some(other),
    }
}

/// The main button of a dialog opened through Edit.
fn edit_button(shown: &Shown, choice: Option<EditChoice>, mode: Mode) -> &'static str {
    match (choice, shown) {
        (Some(EditChoice::Update), _) | (None, Shown::Asking) => UPDATE_BUTTON,
        (Some(EditChoice::NewTour | EditChoice::Chapter), _) | (None, _) => mode.button(),
    }
}

/// Why a dialog opened through Edit does not offer Update, whatever the site says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    No,
    /// The sentence under the choices already says why (an update that just failed).
    Said,
    /// With this line.
    Because(&'static str),
}

/// The state of the dialog of an editor with a tour and chapter to replace.
struct EditMode {
    target: EditTarget,
    /// What the user picked; None leaves "Replace this chapter" chosen while it is offered.
    picked: Option<EditChoice>,
    /// The tour a new chapter goes into: the editor's own until another row is picked.
    chapter_tour: Option<String>,
    block: Block,
    /// The recording was opened without its cover logo, and has none now.
    logo_missing: bool,
    /// What the site says its version is: None until it answered, Some(None) for a site that tells none.
    version: Arc<Mutex<Option<Option<String>>>>,
}

/// What the user chose in the picker.
pub enum PickerOutcome {
    Cancel,
    /// Replace the chapter `target` names with this recording, under the chapter title `title`;
    /// `before` is what the tour was, as the site's list said, and `target.tour_title` the
    /// tour's title as that list has it.
    /// `stamp`: the workspace's uploads carry the stamp, as the dialog's account answer said.
    Update { title: String, target: EditTarget, before: Before, stamp: Option<Stamping> },
    /// Upload with this title (the new tour's, or the chapter's) into this target, then
    /// publish it or leave it a draft. `tour_title` names the tour on the result screen,
    /// and `before` is what that tour was. `access` is who can view it once published: always
    /// public for a draft and for a tour that was published before.
    Upload { title: String, target: Target, mode: Mode, tour_title: String, before: Before, access: Access, stamp: Option<Stamping> },
}

/// What the picker shows about who can view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhoShown {
    /// Nothing: a draft upload, or an update, publishes nothing new.
    Nothing,
    /// The choice: a tour that is published now for the first time, as far as the app knows.
    Choice,
    /// The line that says it is changed in the dashboard: a tour that is published already.
    Dashboard,
}

/// The line under a mode, with "Anyone with the link can view it." left out while a
/// restriction is chosen; None when nothing is left.
fn mode_hint(mode: Mode, into: Goes, restricted: bool) -> Option<&'static str> {
    let hint = mode.hint(into);
    if !restricted || mode != Mode::PublishNow {
        return Some(hint);
    }
    let rest = hint.strip_suffix("Anyone with the link can view it.").unwrap_or(hint).trim_end();
    (!rest.is_empty()).then_some(rest)
}

/// The "Publish tour" dialog: a new tour with an editable title, or a new chapter of
/// one of the workspace's tours, loaded on a background thread.
pub struct Picker {
    server: String,
    title: String,
    /// The recording's title, used as the chapter's title when adding to a tour.
    default_title: String,
    choice: Choice,
    mode: Mode,
    list: Arc<Mutex<ListState>>,
    /// Why the last "Publish" or "Upload draft" could not start.
    refused: Option<String>,
    /// Set when the editor was opened through Edit: the dialog offers Update or a new tour.
    edit: Option<EditMode>,
    /// What the site's version says about who can view (a dialog opened through Edit reads its own).
    site: Arc<Mutex<who::Site>>,
    /// Whether the workspace's uploads carry the stamp, from the same account answer; None until
    /// it says yes, so a site that cannot be asked, or an older one, gets no stamp.
    stamping: Arc<Mutex<Option<Stamping>>>,
    /// The same answer said the uploads are no longer stamped while stamped ones are kept: the
    /// dialog points, this once, to "Replace stamped uploads with clean copies".
    nudge: Arc<Mutex<bool>>,
    /// Who can view: never remembered, and the addresses are overwritten when the dialog goes.
    who: who::Form,
}

impl Picker {
    fn new(server: String, title: &str) -> Picker {
        let title = short_title(title, TITLE_MAX);
        Picker {
            server,
            title: title.clone(),
            default_title: title,
            choice: Choice::New,
            mode: Mode::default(),
            list: Arc::new(Mutex::new(ListState::Loading)),
            refused: None,
            edit: None,
            site: Arc::new(Mutex::new(who::Site::Unknown)),
            stamping: Arc::new(Mutex::new(None)),
            nudge: Arc::new(Mutex::new(false)),
            who: who::Form::default(),
        }
    }

    /// The dialog of an editor opened through Edit, before anything is asked of the site.
    fn new_for_edit(server: String, title: &str, target: EditTarget, block: Block) -> Picker {
        let chapter_tour = Some(target.tour_id.clone());
        let edit = EditMode { target, picked: None, chapter_tour, block, logo_missing: false, version: Arc::new(Mutex::new(None)) };
        Picker { edit: Some(edit), ..Picker::new(server, title) }
    }

    /// The dialog of an editor opened through Edit: Update first and by default, or a new
    /// tour. The site is asked for its version and its tours on a background thread.
    pub fn open_for_edit(server: String, title: String, target: EditTarget) -> Picker {
        let picker = Picker::new_for_edit(server, &title, target, Block::No);
        picker.load_for_edit();
        picker
    }

    /// The same dialog for a recording whose tour belongs to another site address than the
    /// one configured now: Replace is not offered, with the line that says why. The site that
    /// is configured is asked for its tours, for a new chapter, and its version, for who can view.
    pub fn open_for_edit_elsewhere(server: String, title: String, target: EditTarget) -> Picker {
        let picker = Picker::new_for_edit(server, &title, target, Block::Because(SAVED_FOR_ANOTHER_ADDRESS));
        picker.load_for_edit();
        picker
    }

    /// Tell a dialog opened through Edit that the recording was opened without its cover logo
    /// and still has none: the Update choice then says what updating does to the tour's logo.
    pub fn with_logo_missing(mut self, missing: bool) -> Picker {
        if let Some(edit) = self.edit.as_mut() {
            edit.logo_missing = missing;
        }
        self
    }

    /// The tour the recording was saved for, as the site's list has it now; None until the
    /// list is read, and for a tour it does not hold.
    fn site_tour(&self) -> Option<RemoteTour> {
        let edit = self.edit.as_ref()?;
        match &*self.list.lock().ok()? {
            ListState::Loaded(tours) => tours.iter().find(|t| t.id == edit.target.tour_id).cloned(),
            _ => None,
        }
    }

    /// The title of the tour the recording was saved for: the one the site has now (the tour
    /// may have been renamed since the recording was saved), and until the site has said, the
    /// one saved with the recording.
    fn tour_title(&self) -> String {
        let saved = self.edit.as_ref().map(|e| e.target.tour_title.clone()).unwrap_or_default();
        self.site_tour().map(|t| t.title).filter(|t| !t.trim().is_empty()).unwrap_or(saved)
    }

    /// The line under the Update choice about a missing cover logo, when it shows.
    fn logo_line(&self, shown: &Shown) -> Option<&'static str> {
        logo_warning(shown, self.edit.as_ref().is_some_and(|e| e.logo_missing))
    }

    /// The same dialog for a chapter the site said it no longer has: Replace is not offered, with
    /// the line that says why; its tour stays picked for a new chapter.
    pub fn open_for_edit_chapter_gone(server: String, title: String, target: EditTarget) -> Picker {
        let picker = Picker::new_for_edit(server, &title, target, Block::Because(CHAPTER_NOT_ON_SITE));
        picker.load_for_edit();
        picker
    }

    /// The same dialog after an update failed with `error`: it says why, and offers Update
    /// again only when pressing it again can work. A new chapter and a new tour are offered
    /// either way, and the site is asked again for its tours.
    pub fn open_after_failed_update(server: String, title: String, target: EditTarget, error: String) -> Picker {
        let picker = Picker::after_failed_update(server, title, target, error);
        picker.load_for_edit();
        picker
    }

    /// [`Picker::open_after_failed_update`] before anything is asked of the site.
    fn after_failed_update(server: String, title: String, target: EditTarget, error: String) -> Picker {
        let block = if update_can_be_tried_again(&error) { Block::No } else { Block::Said };
        let mut picker = Picker::new_for_edit(server, &title, target, block);
        picker.refuse(error);
        picker
    }

    /// What is chosen now, from what is shown.
    fn edit_choice_now(&self, shown: &Shown) -> Option<EditChoice> {
        edit_choice(shown, self.edit.as_ref().and_then(|e| e.picked))
    }

    /// The tour a new chapter goes into: the one picked, while the list holds it.
    fn chapter_tour(&self) -> Option<String> {
        let id = self.edit.as_ref()?.chapter_tour.clone()?;
        match &*self.list.lock().ok()? {
            ListState::Loaded(tours) => tours.iter().any(|t| t.id == id).then_some(id),
            _ => None,
        }
    }

    /// The user picked one of the three choices.
    fn edit_pick(&mut self, pick: EditChoice) {
        let Some(edit) = self.edit.as_mut() else { return };
        edit.picked = Some(pick);
        self.choice = match pick {
            EditChoice::Chapter => edit.chapter_tour.clone().map_or(Choice::New, Choice::Tour),
            EditChoice::Update | EditChoice::NewTour => Choice::New,
        };
    }

    /// The user picked a tour of the list: a new chapter of it is chosen.
    fn pick_chapter_tour(&mut self, id: String) {
        if let Some(edit) = self.edit.as_mut() {
            edit.chapter_tour = Some(id);
        }
        self.edit_pick(EditChoice::Chapter);
    }

    /// Ask the site what it is and what it has, for the dialog of an editor with a tour and
    /// chapter to replace: its version, which says whether a chapter can be replaced and who can
    /// view, and its tours, for Replace and for a new chapter.
    fn load_for_edit(&self) {
        let Some(edit) = &self.edit else { return };
        if let Ok(mut l) = self.list.lock() {
            *l = ListState::Loading;
        }
        if let Ok(mut v) = edit.version.lock() {
            *v = None;
        }
        let (list, version, server, stamping, nudge) = (self.list.clone(), edit.version.clone(), self.server.clone(), self.stamping.clone(), self.nudge.clone());
        std::thread::spawn(move || {
            let result = token_for(&server).and_then(|token| {
                let ws = publish::workspace(&server, &token)?;
                if let Ok(mut s) = stamping.lock() {
                    *s = Stamping::of(&ws);
                }
                if crate::originals::replace::nudge_after(&server, &ws)
                    && let Ok(mut n) = nudge.lock()
                {
                    *n = true;
                }
                let told = ws.version;
                if let Ok(mut v) = version.lock() {
                    *v = Some(told);
                }
                publish::list_tours(&server, &token)
            });
            let state = match result {
                Ok(tours) => ListState::Loaded(tours),
                Err(e) => ListState::Failed(e),
            };
            if let Ok(mut l) = list.lock() {
                *l = state;
            }
        });
    }

    /// What a dialog opened through Edit shows now.
    fn shown(&self) -> Shown {
        let Some(edit) = &self.edit else { return Shown::OnlyNew(None) };
        match edit.block {
            Block::Said => return Shown::OnlyNew(None),
            Block::Because(why) => return Shown::OnlyNew(Some(why)),
            Block::No => {}
        }
        let version = edit.version.lock().ok().and_then(|v| v.clone());
        let Ok(list) = self.list.lock() else { return Shown::Asking };
        let tours = match &*list {
            ListState::Loaded(tours) => Some(tours.as_slice()),
            ListState::Loading | ListState::Failed(_) => None,
        };
        match (update_offer(version.is_some(), version.as_ref().and_then(|v| v.as_deref()), tours, &edit.target.tour_id), &*list) {
            (UpdateOffer::Checking, ListState::Failed(e)) => Shown::Failed(e.clone()),
            (UpdateOffer::Checking, _) => Shown::Asking,
            (UpdateOffer::Offered { public }, _) => Shown::Update { public },
            (UpdateOffer::SiteTooOld, _) => Shown::OnlyNew(Some(UPDATE_NEEDS_NEWER_SITE)),
            (UpdateOffer::TourGone, _) => Shown::OnlyNew(Some(TOUR_NOT_ON_SITE)),
        }
    }

    /// What the main button of a dialog opened through Edit would do now; None when it cannot be pressed.
    fn edit_outcome(&self, shown: &Shown) -> Option<PickerOutcome> {
        let edit = self.edit.as_ref()?;
        match edit_choice(shown, edit.picked)? {
            EditChoice::NewTour if self.choice == Choice::New => (!self.title.trim().is_empty() && self.who_ready(self.who_shown(shown))).then(|| self.try_upload()).flatten(),
            // Only into a tour the list holds now, and the one the dialog shows as picked.
            EditChoice::Chapter if self.chapter_tour().is_some_and(|id| self.choice == Choice::Tour(id)) => self.who_ready(self.who_shown(shown)).then(|| self.try_upload()).flatten(),
            EditChoice::NewTour | EditChoice::Chapter => None,
            EditChoice::Update => {
                // What the tour is, as the list this offer came from said: its title too, which
                // the result screen shows and the saved recording takes over.
                let tour = self.site_tour()?;
                let target = EditTarget { tour_title: self.tour_title(), ..edit.target.clone() };
                Some(PickerOutcome::Update { title: self.default_title.clone(), target, before: Before::of(&tour), stamp: self.stamping_now() })
            }
        }
    }

    /// Draw the dialog of an editor that has a tour and chapter to replace; see [`Picker::show`].
    /// "Publish now" or "Upload draft" first, then the three choices: "Replace this chapter"
    /// (the default when the site offers it), "Add as a new chapter to" with the workspace's
    /// tours (the editor's own tour picked) and "New tour" with its title.
    fn show_edit(&mut self, ctx: &egui::Context) -> Option<PickerOutcome> {
        if !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return Some(PickerOutcome::Cancel);
        }
        self.sync_site();
        let enter = !self.who.typing(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let shown = self.shown();
        let tour_title = self.tour_title();
        let logo_line = self.logo_line(&shown);
        let choice = self.edit_choice_now(&shown);
        let who_shown = self.who_shown(&shown);
        let mut outcome = None;
        let (mut retry, mut pick, mut row) = (false, None, None);
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(theme::DIALOG_PAD);
        share_ui::modal(egui::Id::unique("publish-tour-picker")).frame(frame).show(ctx, |ui| {
            theme::roomy(ui);
            ui.set_width(theme::DIALOG_WIDTH);
            ui.horizontal(|ui| {
                ui.heading("Publish tour");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    crate::profiles_ui::dropdown(ui, "publish-picker", true);
                });
            });
            destination_ui(ui);
            ui.add_space(theme::SPACE_1);
            let hint = |ui: &mut egui::Ui, text: &str| {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED).size(theme::SMALL_SIZE)).wrap());
                });
            };
            // Publish now or a draft: for a new chapter or a new tour. An update keeps the tour as
            // it is, published or a draft, so neither applies to it.
            let replacing = choice == Some(EditChoice::Update);
            let into = self.goes();
            let restricted = who_shown == WhoShown::Choice && self.who.chosen() != who::Choice::Anyone;
            for mode in Mode::ALL {
                if ui.add_enabled(!replacing, egui::RadioButton::new(!replacing && self.mode == mode, mode.label())).clicked() {
                    self.mode = mode;
                }
                if !replacing && let Some(line) = self.hint_line(mode, into, restricted) {
                    hint(ui, line);
                }
            }
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(theme::SPACE_2);
            // Why "Replace this chapter" cannot be chosen, when it cannot.
            match &shown {
                Shown::Asking => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(RichText::new("Loading tours…").color(theme::MUTED));
                    });
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Shown::Failed(e) => {
                    ui.add(egui::Label::new(RichText::new(e).color(theme::DANGER_TEXT)).wrap());
                    if ui.button("Retry").clicked() {
                        retry = true;
                    }
                }
                Shown::OnlyNew(Some(why)) => {
                    ui.add(egui::Label::new(RichText::new(*why).color(theme::MUTED)).wrap());
                }
                Shown::OnlyNew(None) | Shown::Update { .. } => {}
            }
            // 1. Replace this chapter: shown while the site is asked (it cannot be chosen yet) and when it is offered.
            if matches!(shown, Shown::Asking | Shown::Update { .. }) {
                ui.add_space(theme::SPACE_1);
                let offered = matches!(shown, Shown::Update { .. });
                if ui.add_enabled(offered, egui::RadioButton::new(replacing, REPLACE_LABEL)).clicked() {
                    pick = Some(EditChoice::Update);
                }
                hint(ui, &replace_hint(&self.default_title, &tour_title));
                if let Shown::Update { public } = shown {
                    hint(ui, if public { REPLACE_PUBLIC } else { REPLACE_DRAFT });
                }
                if let Some(line) = logo_line {
                    hint(ui, line);
                }
            }
            // 2. Add as a new chapter to one of the workspace's tours.
            ui.add_space(theme::SPACE_2);
            let chapter = choice == Some(EditChoice::Chapter);
            let listed = matches!(self.list.lock().as_deref(), Ok(ListState::Loaded(t)) if !t.is_empty());
            if ui.add_enabled(listed, egui::RadioButton::new(chapter, CHAPTER_LABEL)).clicked() {
                pick = Some(EditChoice::Chapter);
            }
            let picked_tour = self.chapter_tour();
            let list_lock = self.list.clone();
            if let Ok(list) = list_lock.lock() {
                match &*list {
                    ListState::Loaded(tours) if tours.is_empty() => hint(ui, "This workspace has no tours yet."),
                    ListState::Loaded(tours) => {
                        egui::ScrollArea::vertical().id_salt("publish-tour-chapter-list").max_height(160.0).show(ui, |ui| {
                            for t in tours {
                                ui.horizontal(|ui| {
                                    ui.add_space(24.0);
                                    let on = chapter && picked_tour.as_deref() == Some(t.id.as_str());
                                    if ui.radio(on, short_title(&t.title, ROW_TITLE_MAX)).on_hover_text(&t.title).clicked() {
                                        row = Some(t.id.clone());
                                    }
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(tour_row_detail(t)).color(theme::MUTED).size(theme::SMALL_SIZE));
                                    });
                                });
                            }
                        });
                    }
                    // The spinner and the reason are above while Replace waits for the same answer;
                    // otherwise the list shows them itself, as the dialog of a new recording does.
                    ListState::Loading if !matches!(shown, Shown::Asking) => {
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            ui.add(egui::Spinner::new());
                            ui.label(RichText::new("Loading tours…").color(theme::MUTED));
                        });
                        ctx.request_repaint_after(Duration::from_millis(100));
                    }
                    ListState::Failed(e) if !matches!(shown, Shown::Failed(_)) => {
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            ui.add(egui::Label::new(RichText::new(e).color(theme::DANGER_TEXT)).wrap());
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            if ui.button("Retry").clicked() {
                                retry = true;
                            }
                        });
                    }
                    ListState::Loading | ListState::Failed(_) => {}
                }
            }
            // 3. New tour, with its title.
            ui.add_space(theme::SPACE_2);
            let new_chosen = choice == Some(EditChoice::NewTour);
            if theme::choices(ui, |ui| ui.radio(new_chosen, NEW_TOUR_LABEL)).clicked() {
                pick = Some(EditChoice::NewTour);
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let count = title_count(&self.title);
                let width = ui.available_width() - if count.is_some() { 70.0 } else { 0.0 };
                // Only while "New tour" is chosen, as in the dialog of a new recording: focus that
                // reaches it never changes the choice, so Enter after Tab still does what was chosen.
                let field = egui::TextEdit::singleline(&mut self.title).char_limit(TITLE_MAX).hint_text("Tour title").desired_width(width);
                ui.add_enabled(new_chosen, field);
                if let Some(count) = count {
                    ui.label(RichText::new(count).color(theme::MUTED).size(theme::SMALL_SIZE));
                }
            });
            hint(ui, NEW_TOUR_HINT);
            self.show_who(ui, who_shown);
            self.show_trial_line(ui);
            if let Some(why) = &self.refused {
                show_refusal(ui, why);
            }
            ui.add_space(16.0);
            let can = self.edit_outcome(&shown).is_some();
            let label = if chapter { self.main_label() } else { edit_button(&shown, choice, self.mode) };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(can, theme::primary_button(label)).clicked() {
                    outcome = self.edit_outcome(&shown);
                }
                if ui.button("Cancel").clicked() {
                    outcome = Some(PickerOutcome::Cancel);
                }
            });
        });
        let clicked_row = row.is_some();
        if let Some(id) = row {
            self.pick_chapter_tour(id);
        } else if let Some(pick) = pick {
            self.edit_pick(pick);
        }
        if retry {
            self.load_for_edit();
        }
        // Publishing a remembered tour for anyone takes a click on the button that says so.
        if outcome.is_none() && enter && pick.is_none() && !clicked_row && !retry && !self.opens_remembered() {
            outcome = self.edit_outcome(&shown);
        }
        outcome
    }

    pub fn open(server: String, title: String) -> Picker {
        let picker = Picker::new(server, &title);
        picker.load();
        picker
    }

    /// Keep the dialog open and say why the upload did not start.
    pub fn refuse(&mut self, why: String) {
        self.refused = Some(why);
    }

    fn load(&self) {
        if let Ok(mut l) = self.list.lock() {
            *l = ListState::Loading;
        }
        let (list, server, site, stamping, nudge) = (self.list.clone(), self.server.clone(), self.site.clone(), self.stamping.clone(), self.nudge.clone());
        std::thread::spawn(move || {
            let token = token_for(&server);
            let state = match token.as_ref().map_err(String::clone).and_then(|token| publish::list_tours(&server, token)) {
                Ok(tours) => ListState::Loaded(tours),
                Err(e) => ListState::Failed(e),
            };
            if let Ok(mut l) = list.lock() {
                *l = state;
            }
            // Then the site's version, which says whether who can view can be chosen: asked
            // after the list, so a slow answer never holds the list up. A site that could not be
            // asked offers only "Anyone with the link", and says so.
            let answer = token.and_then(|token| publish::workspace(&server, &token));
            if let (Ok(ws), Ok(mut s)) = (&answer, stamping.lock()) {
                *s = Stamping::of(ws);
            }
            // The answer this dialog asks for anyway: no request of its own.
            if let Ok(ws) = &answer
                && crate::originals::replace::nudge_after(&server, ws)
                && let Ok(mut n) = nudge.lock()
            {
                *n = true;
            }
            let told = answer.map(|ws| who::Site::of(ws.version.as_deref())).unwrap_or(who::Site::Failed);
            if let Ok(mut s) = site.lock() {
                *s = told;
            }
        });
    }

    /// Whether the workspace's uploads carry the stamp, as the account answer said it last.
    fn stamping_now(&self) -> Option<Stamping> {
        self.stamping.lock().ok().and_then(|s| s.clone())
    }

    /// The site said whether this workspace's uploads carry the stamp.
    #[cfg(test)]
    pub(crate) fn set_stamping(&self, stamping: Option<Stamping>) {
        if let Ok(mut s) = self.stamping.lock() {
            *s = stamping;
        }
    }

    /// Whether to point to "Replace stamped uploads with clean copies".
    #[cfg(test)]
    pub(crate) fn set_nudge(&self, on: bool) {
        if let Ok(mut n) = self.nudge.lock() {
            *n = on;
        }
    }

    /// The line that says a trial's uploads carry the stamp; else, once, the line that points to
    /// "Replace stamped uploads with clean copies"; nothing otherwise.
    fn trial_line(&self) -> Option<&'static str> {
        match self.stamping_now() {
            Some(_) => Some(TRIAL_STAMP),
            None => self.nudge.lock().is_ok_and(|n| *n).then_some(crate::originals::replace::NUDGE),
        }
    }

    fn show_trial_line(&self, ui: &mut egui::Ui) {
        if let Some(line) = self.trial_line() {
            ui.add_space(theme::SPACE_2);
            ui.add(egui::Label::new(RichText::new(line).color(theme::MUTED)).wrap());
        }
    }

    fn can_upload(&self) -> bool {
        let target = match self.choice {
            Choice::New => !self.title.trim().is_empty(),
            Choice::Tour(_) => true,
        };
        target && self.who_ready(self.who_shown(&Shown::OnlyNew(None)))
    }

    /// Take in what the site said about its version.
    fn sync_site(&mut self) {
        let site = match &self.edit {
            Some(edit) => match edit.version.lock().ok().and_then(|v| v.clone()) {
                Some(version) => who::Site::of(version.as_deref()),
                None if matches!(self.list.lock().as_deref(), Ok(ListState::Failed(_))) => who::Site::Failed,
                None => who::Site::Unknown,
            },
            None => self.site.lock().map(|s| *s).unwrap_or_default(),
        };
        if site != who::Site::Unknown {
            self.who.set_site(site);
        }
    }

    /// What the dialog shows about who can view now. `shown` is what a dialog opened through
    /// Edit shows (any value for the other dialog).
    fn who_shown(&self, shown: &Shown) -> WhoShown {
        if let Some(edit) = &self.edit {
            match edit_choice(shown, edit.picked) {
                // A new chapter or a new tour: as in the dialog of a new recording, below.
                Some(EditChoice::NewTour | EditChoice::Chapter) => {}
                // An update publishes only a tour that is public already.
                Some(EditChoice::Update) if matches!(shown, Shown::Update { public: true }) => return WhoShown::Dashboard,
                _ => return WhoShown::Nothing,
            }
        }
        if self.mode == Mode::Draft {
            return WhoShown::Nothing;
        }
        match (&self.choice, self.chosen_tour()) {
            (Choice::Tour(_), Some(t)) if t.is_public() || t.published_at.is_some() => WhoShown::Dashboard,
            _ => WhoShown::Choice,
        }
    }

    /// Whether who can view lets the main button be used: no addresses wait to be fixed.
    fn who_ready(&self, shown: WhoShown) -> bool {
        shown != WhoShown::Choice || self.who.problem().is_none()
    }

    /// Who can view as the upload sends it: only when the choice is shown. None while the
    /// addresses cannot be sent: nothing starts then.
    fn access(&self, shown: WhoShown) -> Option<Access> {
        match shown {
            WhoShown::Choice => self.who.access().ok(),
            WhoShown::Nothing | WhoShown::Dashboard => Some(Access::Public),
        }
    }

    /// Whether the main button would publish for anyone a tour whose restricted publish did not
    /// finish: the button then says so and the line under "Publish now" is the question's text,
    /// so the click is the informed choice (Enter does not stand for it).
    fn opens_remembered(&self) -> bool {
        // Only an existing tour of this dialog's list can be remembered, so only for a new chapter.
        // An update publishes only a tour that is public already.
        let Choice::Tour(id) = &self.choice else { return false };
        let chapter = match &self.edit {
            None => true,
            Some(edit) => edit_choice(&self.shown(), edit.picked) == Some(EditChoice::Chapter),
        };
        chapter
            && self.mode == Mode::PublishNow
            && restriction_unfinished(id)
            && self.who_shown(&Shown::OnlyNew(None)) == WhoShown::Choice
            && self.who.chosen() == who::Choice::Anyone
    }

    /// The main button's label.
    fn main_label(&self) -> &'static str {
        if self.opens_remembered() { who::CONFIRM_PUBLISH } else { self.mode.button() }
    }

    /// The line under a mode.
    fn hint_line(&self, mode: Mode, into: Goes, restricted: bool) -> Option<&'static str> {
        if mode == Mode::PublishNow && self.opens_remembered() {
            return Some(who::CONFIRM_TEXT);
        }
        mode_hint(mode, into, restricted)
    }

    /// The line about the dashboard: for a tour published now, or published before.
    fn dashboard_line(&self) -> &'static str {
        match self.chosen_tour() {
            Some(t) if !t.is_public() && t.published_at.is_some() => who::PUBLISHED_BEFORE,
            _ => who::CHANGE_IN_DASHBOARD,
        }
    }

    /// Draw who can view: the choice, or the line about the dashboard.
    fn show_who(&mut self, ui: &mut egui::Ui, shown: WhoShown) {
        match shown {
            WhoShown::Nothing => {}
            WhoShown::Dashboard => {
                ui.add_space(theme::SPACE_2);
                ui.add(egui::Label::new(RichText::new(self.dashboard_line()).color(theme::MUTED)).wrap());
            }
            WhoShown::Choice => {
                ui.add_space(theme::SPACE_2);
                for part in self.who.parts() {
                    ui.add_space(theme::SPACE_1);
                    who::draw_part(ui, &part, &mut self.who, theme::MUTED);
                }
            }
        }
    }

    /// The chosen tour's row, when a tour is chosen and the list holds it.
    fn chosen_tour(&self) -> Option<RemoteTour> {
        let Choice::Tour(id) = &self.choice else { return None };
        match &*self.list.lock().ok()? {
            ListState::Loaded(tours) => tours.iter().find(|t| &t.id == id).cloned(),
            _ => None,
        }
    }

    /// What the upload goes into, for the hints.
    fn goes(&self) -> Goes {
        match (&self.choice, self.chosen_tour()) {
            (Choice::New, _) => Goes::NewTour,
            (Choice::Tour(_), Some(t)) if t.status == "published" => Goes::PublicTour,
            (Choice::Tour(_), _) => Goes::DraftTour,
        }
    }

    /// What the main button does in a test, where it can be used.
    #[cfg(test)]
    fn upload(&self) -> PickerOutcome {
        self.try_upload().expect("the upload can start")
    }

    /// What the main button does: None while who can view cannot be sent.
    fn try_upload(&self) -> Option<PickerOutcome> {
        let access = self.access(self.who_shown(&self.shown()))?;
        Some(self.upload_as(access))
    }

    fn upload_as(&self, access: Access) -> PickerOutcome {
        match &self.choice {
            Choice::New => {
                let title = self.title.trim().to_string();
                PickerOutcome::Upload { title: title.clone(), target: Target::New, mode: self.mode, tour_title: title, before: Before::new_tour(), access, stamp: self.stamping_now() }
            }
            Choice::Tour(id) => {
                // A tour the list no longer holds: its title and what it was are not known.
                let tour = self.chosen_tour();
                let before = tour.as_ref().map(Before::of).unwrap_or_default();
                let tour_title = tour.map_or_else(|| self.default_title.clone(), |t| t.title);
                PickerOutcome::Upload { title: self.default_title.clone(), target: Target::Chapter(id.clone()), mode: self.mode, tour_title, before, access, stamp: self.stamping_now() }
            }
        }
    }

    /// Draw the dialog; Some once the user cancels or chooses. Escape cancels and Enter
    /// is the main button when it can be used; both keys are taken from the editor.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<PickerOutcome> {
        if self.edit.is_some() {
            return self.show_edit(ctx);
        }
        let mut outcome = None;
        let mut retry = false;
        if !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            return Some(PickerOutcome::Cancel);
        }
        self.sync_site();
        let enter = !self.who.typing(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(theme::DIALOG_PAD);
        share_ui::modal(egui::Id::unique("publish-tour-picker")).frame(frame).show(ctx, |ui| {
            theme::roomy(ui);
            ui.set_width(theme::DIALOG_WIDTH);
            ui.horizontal(|ui| {
                ui.heading("Publish tour");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    crate::profiles_ui::dropdown(ui, "publish-picker", true);
                });
            });
            destination_ui(ui);
            ui.add_space(theme::SPACE_1);
            let into = self.goes();
            let restricted = self.who_shown(&Shown::OnlyNew(None)) == WhoShown::Choice && self.who.chosen() != who::Choice::Anyone;
            for mode in Mode::ALL {
                if theme::choices(ui, |ui| ui.radio(self.mode == mode, mode.label())).clicked() {
                    self.mode = mode;
                }
                if let Some(hint) = self.hint_line(mode, into, restricted) {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.add(egui::Label::new(RichText::new(hint).color(theme::MUTED).size(theme::SMALL_SIZE)).wrap());
                    });
                }
            }
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(theme::SPACE_2);
            if theme::choices(ui, |ui| ui.radio(self.choice == Choice::New, "New tour")).clicked() {
                self.choice = Choice::New;
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let count = title_count(&self.title);
                let width = ui.available_width() - if count.is_some() { 70.0 } else { 0.0 };
                let edit = egui::TextEdit::singleline(&mut self.title).char_limit(TITLE_MAX).hint_text("Tour title").desired_width(width);
                if ui.add_enabled(self.choice == Choice::New, edit).gained_focus() {
                    self.choice = Choice::New;
                }
                if let Some(count) = count {
                    ui.label(RichText::new(count).color(theme::MUTED).size(theme::SMALL_SIZE));
                }
            });
            ui.add_space(12.0);
            ui.label(RichText::new("Or add as a new chapter to").color(theme::MUTED));
            ui.add_space(theme::SPACE_1);
            // Before the list is locked: what it says is read from the list.
            let who_shown = self.who_shown(&Shown::OnlyNew(None));
            let list_lock = self.list.clone();
            let guard = list_lock.lock();
            let Ok(list) = guard else { return };
            match &*list {
                ListState::Loading => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(RichText::new("Loading tours…").color(theme::MUTED));
                    });
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                ListState::Failed(e) => {
                    ui.add(egui::Label::new(RichText::new(e).color(theme::DANGER_TEXT)).wrap());
                    if ui.button("Retry").clicked() {
                        retry = true;
                    }
                }
                ListState::Loaded(tours) if tours.is_empty() => {
                    ui.label(RichText::new("This workspace has no tours yet.").color(theme::MUTED));
                }
                ListState::Loaded(tours) => {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for t in tours {
                            let chosen = self.choice == Choice::Tour(t.id.clone());
                            ui.horizontal(|ui| {
                                if ui.radio(chosen, short_title(&t.title, ROW_TITLE_MAX)).on_hover_text(&t.title).clicked() {
                                    self.choice = Choice::Tour(t.id.clone());
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(tour_row_detail(t)).color(theme::MUTED).size(theme::SMALL_SIZE));
                                });
                            });
                        }
                    });
                }
            }
            drop(list);
            self.show_who(ui, who_shown);
            self.show_trial_line(ui);
            if let Some(why) = &self.refused {
                show_refusal(ui, why);
            }
            ui.add_space(16.0);
            let can_upload = self.can_upload();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let upload = theme::primary_button(self.main_label());
                if ui.add_enabled(can_upload, upload).clicked() {
                    outcome = self.try_upload();
                }
                if ui.button("Cancel").clicked() {
                    outcome = Some(PickerOutcome::Cancel);
                }
            });
        });
        // Publishing a remembered tour for anyone takes a click on the button that says so.
        if outcome.is_none() && enter && self.can_upload() && !self.opens_remembered() {
            outcome = self.try_upload();
        }
        if retry {
            self.choice = Choice::New;
            self.load();
        }
        outcome
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn two_profiles(active: &str) -> Wired {
        let p = |id: &str| profiles::Profile { id: id.into(), name: id.into(), server: "https://tours.example.com".into(), account: None, workspace: None, identity: None, state: profiles::State::Ready, named: true };
        Wired { book: Book { list: vec![p("pa"), p("pb")], active: Some(active.into()), legacy: None }, ..Wired::default() }
    }

    #[test]
    fn a_refusal_is_put_on_the_profile_its_token_was_looked_up_for_never_the_active_one() {
        let refused = |fp: &str| fp == "fp-a";
        // A's token was looked up (by this lookup), and B is the active profile.
        let mut w = two_profiles("pb");
        w.live.looked = Some(profiles::Looked { profile: "pa".into(), generation: w.live.generation, fingerprint: "fp-a".into() });
        w.sync(&refused);
        assert_eq!((w.book.get("pa").unwrap().state, w.book.get("pb").unwrap().state), (profiles::State::SignInAgain, profiles::State::Ready));
        assert!(w.changed && !w.refused(&refused));
    }

    #[test]
    fn after_a_switch_a_change_or_a_renewal_an_earlier_refusal_lands_nowhere_else() {
        let refused = |fp: &str| fp == "fp-a";
        let looked_up_a = |w: &mut Wired| {
            let (generation, profile) = w.begin();
            assert!(w.live.finish(generation, profile, Some("fp-a".into())));
        };
        // A switch.
        let mut w = two_profiles("pa");
        looked_up_a(&mut w);
        w.switch("pb").unwrap();
        w.sync(&refused);
        assert!(!w.refused(&refused));
        assert_eq!(w.book.get("pb").unwrap().state, profiles::State::Ready);
        // A change of the profiles (A removed on a copy): B active, nothing inherited.
        let mut w = two_profiles("pa");
        looked_up_a(&mut w);
        let before = w.book.clone();
        let mut new = before.clone();
        new.list.retain(|p| p.id != "pa");
        new.active = Some("pb".into());
        w.take_change(&before, &new);
        w.sync(&refused);
        assert!(!w.refused(&refused));
        assert_eq!(w.book.get("pb").unwrap().state, profiles::State::Ready);
        // A renewal of A: Ready again, and its old token's refusal does not take that back.
        let mut w = two_profiles("pa");
        looked_up_a(&mut w);
        w.sync(&refused);
        assert_eq!(w.book.get("pa").unwrap().state, profiles::State::SignInAgain);
        let before = w.book.clone();
        let mut new = before.clone();
        new.list[0].state = profiles::State::Ready;
        w.take_change(&before, &new);
        w.sync(&refused);
        assert!(!w.refused(&refused));
        assert_eq!(w.book.get("pa").unwrap().state, profiles::State::Ready);
    }

    /// `publish_blocked` with the token saved for the very address that is asked about.
    fn blocked(exporting: bool, has_steps: bool, server: &str, token: &TokenStatus) -> Option<Blocked> {
        publish_blocked(exporting, has_steps, server, token, publish::check_server(server).ok().as_deref())
    }

    #[test]
    fn the_token_is_only_for_the_address_it_was_saved_for() {
        let home = Some("https://tours.example.com");
        assert_eq!(binding_problem(home, "https://tours.example.com"), None);
        assert_eq!(binding_problem(home, " https://Tours.Example.com/ "), None, "the same address written another way");
        // Another host: a typo in the top-level domain, a look-alike, a new server.
        for other in ["https://tours.example.co", "https://tours.exarnple.com", "https://example.com", "http://localhost:8787"] {
            assert_eq!(binding_problem(home, other).as_deref(), Some("The saved token belongs to tours.example.com, so it is not sent to this address."), "{other}");
        }
        // The same host at another port or path is another address too, and is named in full.
        assert_eq!(binding_problem(home, "https://tours.example.com:8443").as_deref(), Some("The saved token belongs to https://tours.example.com, so it is not sent to this address."));
        assert!(binding_problem(home, "https://tours.example.com/demo").is_some());
        // Tied to nothing, or to something that is not an address.
        for unbound in [None, Some(""), Some("tours.example.com")] {
            assert_eq!(binding_problem(unbound, "https://tours.example.com").as_deref(), Some("The saved token is not tied to a site address yet, so it is not sent anywhere."), "{unbound:?}");
        }
        // An address that is not one is the address rule's to report.
        assert_eq!(binding_problem(home, "tours.example"), None);
        assert_eq!(binding_problem(home, ""), None);
        for s in [FIX_ON_WORKSPACE, &binding_problem(None, "https://a.example.com").unwrap()] {
            assert!(s.ends_with('.') && !s.contains('!'), "{s}");
        }
    }

    #[test]
    fn publishing_is_blocked_while_the_token_belongs_to_another_address() {
        let saved = TokenStatus::Saved;
        let b = publish_blocked(false, true, "https://tours.example.co", &saved, Some("https://tours.example.com")).expect("blocked");
        assert_eq!(b, Blocked::OtherSite(format!("The saved token belongs to tours.example.com, so it is not sent to this address. {FIX_ON_WORKSPACE}")));
        assert_eq!(b.reason(), Some(b.refusal()));
        assert!(b.refusal().contains("Workspace page"));
        assert!(matches!(publish_blocked(false, true, "https://tours.example.com", &saved, None), Some(Blocked::OtherSite(_))));
        assert_eq!(publish_blocked(false, true, "https://tours.example.com", &saved, Some("https://tours.example.com")), None);
        // What comes first is still said first.
        assert_eq!(publish_blocked(true, true, "https://tours.example.co", &saved, Some("https://tours.example.com")), Some(Blocked::Exporting));
        assert_eq!(publish_blocked(false, true, "https://tours.example.co", &TokenStatus::Missing, Some("https://tours.example.com")), Some(Blocked::NoToken));
    }

    /// The settings as the next start reads them from the file.
    fn restarted(settings: &crate::settings::Settings) -> crate::settings::Settings {
        toml::from_str(&toml::to_string_pretty(settings).unwrap()).unwrap()
    }

    /// What the pages say about the saved token and `server`, with these settings.
    fn problem(settings: &crate::settings::Settings) -> Option<String> {
        let bound = settings.publish_saved_for.as_deref().and_then(|a| publish::check_server(a).ok());
        binding_problem(bound.as_deref(), &settings.publish_server)
    }

    #[test]
    fn a_normal_upgrade_ties_the_token_to_the_configured_address() {
        // A file from before the tie: an address, no record.
        let mut s: crate::settings::Settings = toml::from_str("publish_server = \" https://Tours.Example.com/ \"\n").unwrap();
        assert!(!s.publish_binding_settled && s.publish_saved_for.is_none());
        assert!(settle_first_binding(&mut s));
        assert_eq!((s.publish_saved_for.as_deref(), s.publish_binding_settled), (Some("https://tours.example.com"), true));
        assert_eq!(problem(&s), None);
        // The next start does nothing, and the file says why.
        let mut s = restarted(&s);
        assert!(!settle_first_binding(&mut s));
        assert_eq!(s.publish_saved_for.as_deref(), Some("https://tours.example.com"));
        // A file of the version that recorded the address but had no flag yet keeps its record.
        let mut s: crate::settings::Settings = toml::from_str("publish_server = \"https://new.example.com\"\npublish_saved_for = \"https://old.example.com\"\n").unwrap();
        assert!(settle_first_binding(&mut s));
        assert_eq!((s.publish_saved_for.as_deref(), s.publish_binding_settled), (Some("https://old.example.com"), true));
        let mut s: crate::settings::Settings = toml::from_str("publish_server = \"https://new.example.com\"\npublish_saved_for = \"\"\n").unwrap();
        assert!(settle_first_binding(&mut s));
        assert_eq!(s.publish_saved_for.as_deref(), Some(""));
    }

    #[test]
    fn the_adoption_does_not_wait_for_the_token_so_a_later_address_is_never_adopted() {
        // First start: the credential store is locked or still being read. That is not asked at all.
        let mut s: crate::settings::Settings = toml::from_str("publish_server = \"https://tours.example.com\"\n").unwrap();
        assert!(settle_first_binding(&mut s));
        assert_eq!(s.publish_saved_for.as_deref(), Some("https://tours.example.com"));
        // The address is changed afterwards, and the app is started again with the store usable.
        s.publish_server = "https://tours.example.co".into();
        let mut s = restarted(&s);
        assert!(!settle_first_binding(&mut s));
        assert_eq!(s.publish_saved_for.as_deref(), Some("https://tours.example.com"), "still the address of the first start");
        assert_eq!(problem(&s).as_deref(), Some("The saved token belongs to tours.example.com, so it is not sent to this address."));
        assert!(matches!(publish_blocked(false, true, &s.publish_server, &TokenStatus::Saved, s.publish_saved_for.as_deref()), Some(Blocked::OtherSite(_))));
    }

    #[test]
    fn with_no_address_at_the_first_start_the_token_is_tied_to_none_for_good() {
        for first in ["", "http://tours.example.com", "not an address"] {
            let mut s = crate::settings::Settings::default();
            s.publish_server = first.into();
            assert!(settle_first_binding(&mut s), "{first:?}");
            assert_eq!((s.publish_saved_for.as_deref(), s.publish_binding_settled), (Some(""), true), "{first:?}");
            // An address typed afterwards is not adopted, at this start or any later one.
            s.publish_server = "https://tours.example.com".into();
            let mut s = restarted(&s);
            assert!(!settle_first_binding(&mut s));
            assert_eq!(problem(&s).as_deref(), Some("The saved token is not tied to a site address yet, so it is not sent anywhere."), "{first:?}");
        }
        // The flag alone decides: with it set and no record at all, nothing is adopted either.
        let mut s = crate::settings::Settings::default();
        (s.publish_server, s.publish_binding_settled) = ("https://tours.example.com".into(), true);
        assert!(!settle_first_binding(&mut s));
        assert_eq!(s.publish_saved_for, None);
        assert_eq!(problem(&s).as_deref(), Some("The saved token is not tied to a site address yet, so it is not sent anywhere."));
        assert_eq!(first_binding(true, None, "https://tours.example.com"), None);
        assert_eq!(first_binding(false, Some(""), "https://tours.example.com"), None);
        assert_eq!(first_binding(false, None, "https://tours.example.com").as_deref(), Some("https://tours.example.com"));
    }

    #[test]
    fn the_tie_survives_the_settings_file_and_holds_no_token() {
        // The record survives the settings file, and holds no token.
        let mut settings = crate::settings::Settings::default();
        settings.publish_binding_settled = true;
        settings.publish_saved_for = Some("https://tours.example.com".into());
        let text = toml::to_string_pretty(&settings).unwrap();
        assert!(!text.to_ascii_lowercase().contains("token"), "{text}");
        let read: crate::settings::Settings = toml::from_str(&text).unwrap();
        assert_eq!(read.publish_saved_for.as_deref(), Some("https://tours.example.com"));
        settings.publish_saved_for = Some(String::new());
        let read: crate::settings::Settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(read.publish_saved_for.as_deref(), Some(""), "tied to none is a record too");
    }

    fn tour(title: &str, chapters: u32, steps: u32, status: &str) -> RemoteTour {
        RemoteTour { id: "t1".into(), title: title.into(), status: status.into(), chapters, steps, link: None, updated_at: None, published_at: None, unpublished_changes: false }
    }

    #[test]
    fn publish_is_ready_with_steps_a_server_and_a_saved_token() {
        assert_eq!(blocked(false, true, "https://tours.example.com", &TokenStatus::Saved), None);
        assert_eq!(blocked(false, true, "http://localhost:8787/", &TokenStatus::Saved), None);
    }

    #[test]
    fn each_missing_piece_has_its_own_disabled_reason() {
        let ok = "https://tours.example.com";
        // A running export or no steps: disabled, with no extra line (the status bar and the tour line say why).
        assert_eq!(blocked(true, true, ok, &TokenStatus::Saved), Some(Blocked::Exporting));
        assert_eq!(Blocked::Exporting.reason(), None);
        assert_eq!(blocked(false, false, ok, &TokenStatus::Saved), Some(Blocked::NoSteps));
        assert_eq!(Blocked::NoSteps.reason(), None);
        // No server, or no token: the approved line.
        assert_eq!(blocked(false, true, "  ", &TokenStatus::Saved), Some(Blocked::NoServer));
        assert_eq!(blocked(false, true, "", &TokenStatus::Missing), Some(Blocked::NoServer));
        assert_eq!(Blocked::NoServer.reason().as_deref(), Some(ADD_SERVER_AND_TOKEN));
        assert_eq!(blocked(false, true, ok, &TokenStatus::Missing), Some(Blocked::NoToken));
        assert_eq!(Blocked::NoToken.reason().as_deref(), Some(ADD_SERVER_AND_TOKEN));
        // A server address that cannot be used says what is wrong with it.
        let bad = blocked(false, true, "http://tours.example.com", &TokenStatus::Saved);
        assert!(matches!(&bad, Some(Blocked::BadServer(e)) if e.contains("https://")), "{bad:?}");
        assert!(bad.unwrap().reason().unwrap().contains("https://"));
        // A token still being looked up, and a locked store, which is not "no token".
        assert_eq!(blocked(false, true, ok, &TokenStatus::Checking), Some(Blocked::Checking));
        assert_eq!(Blocked::Checking.reason().as_deref(), Some("Checking for a saved token…"));
        let locked = "Could not use the credential store: the credential store is locked or not reachable.";
        let b = blocked(false, true, ok, &TokenStatus::Unavailable(locked.into()));
        assert_eq!(b, Some(Blocked::Store(locked.into())));
        assert_eq!(b.unwrap().reason().as_deref(), Some(locked));
    }

    #[test]
    fn a_token_the_site_refused_blocks_publishing_and_sharing_and_points_to_the_workspace_page() {
        let ok = "https://tours.example.com";
        let saved = TokenStatus::Saved;
        assert_eq!(publish_blocked_with(false, true, ok, &saved, Some(ok), true), Some(Blocked::Refused));
        assert_eq!(publish_blocked_with(false, true, ok, &saved, Some(ok), false), None);
        // The existing sentence, and where to fix it.
        assert_eq!(Blocked::Refused.reason().as_deref(), Some("The server rejected the API token. Sign in again on the Workspace page of the main window."));
        assert_eq!(Blocked::Refused.refusal(), refused_reason());
        // What comes first still comes first: an export, an address, a token tied elsewhere.
        assert_eq!(publish_blocked_with(true, true, ok, &saved, Some(ok), true), Some(Blocked::Exporting));
        assert!(matches!(publish_blocked_with(false, true, ok, &saved, Some("https://other.example.com"), true), Some(Blocked::OtherSite(_))));
        assert_eq!(publish_blocked_with(false, true, ok, &TokenStatus::Missing, Some(ok), true), Some(Blocked::NoToken));
    }

    #[test]
    fn a_refused_upload_always_says_why() {
        let all = [Blocked::Exporting, Blocked::NoSteps, Blocked::NoServer, Blocked::BadServer("Bad address.".into()), Blocked::NoToken, Blocked::Checking, Blocked::Store("Locked.".into()), Blocked::Refused];
        for b in all {
            assert!(!b.refusal().is_empty(), "{b:?}");
        }
        assert!(Blocked::Exporting.refusal().contains("export"));
        assert_eq!(Blocked::NoToken.refusal(), ADD_SERVER_AND_TOKEN);
    }

    #[test]
    fn picker_rows_name_chapters_steps_and_status() {
        assert_eq!(tour_row_label(&tour("Title", 3, 14, "draft")), "Title · 3 chapters · 14 steps · draft");
        assert_eq!(tour_row_detail(&tour("Customer onboarding", 3, 14, "published")), "3 chapters · 14 steps · published");
        assert_eq!(tour_row_detail(&tour("One", 1, 1, "draft")), "1 chapter · 1 step · draft");
        assert_eq!(tour_row_detail(&tour("Empty", 0, 0, "draft")), "0 chapters · 0 steps · draft");
    }

    #[test]
    fn long_titles_are_cut_with_an_ellipsis_and_the_count_shows_near_the_limit() {
        assert_eq!(short_title("Customer onboarding", 40), "Customer onboarding");
        assert_eq!(short_title("abcdefghij", 5), "abcd…");
        assert_eq!(short_title("ab de fghij", 4), "ab…");
        assert_eq!(short_title(&"é".repeat(41), 40).chars().count(), 40);
        assert_eq!(title_count(&"a".repeat(179)), None);
        assert_eq!(title_count(&"a".repeat(185)).as_deref(), Some("185 / 200"));
        assert_eq!(Picker::new(String::new(), &"x".repeat(250)).title.chars().count(), TITLE_MAX);
    }

    #[test]
    fn only_old_publish_folders_with_the_exact_name_are_swept() {
        assert!(is_publish_dir_name("mythicshot-publish-a1B2c3"));
        for name in ["mythicshot-publish-", "mythicshot-publish-abc", "mythicshot-publish-abcdefg", "mythicshot-publish-ab.def", "other-abcdef", "Mythicshot-publish-abcdef"] {
            assert!(!is_publish_dir_name(name), "{name}");
        }
        let tmp = tempfile::tempdir().unwrap();
        let mk = |name: &str, inner: &[&str]| {
            let d = tmp.path().join(name);
            std::fs::create_dir(&d).unwrap();
            for i in inner {
                std::fs::create_dir(d.join(i)).unwrap();
            }
            d
        };
        let ours = mk("mythicshot-publish-abc123", &["tour"]);
        let empty = mk("mythicshot-publish-def456", &[]);
        let foreign = mk("mythicshot-publish-ghi789", &["tour", "other"]);
        let unrelated = mk("something-else", &[]);
        let file = tmp.path().join("mythicshot-publish-jkl012");
        std::fs::write(&file, b"x").unwrap();
        // Nothing is old enough yet.
        sweep_stale(tmp.path(), Duration::from_secs(3600));
        assert!(ours.exists() && empty.exists());
        // With no age limit, only our own folders go.
        sweep_stale(tmp.path(), Duration::ZERO);
        assert!(!ours.exists() && !empty.exists());
        assert!(foreign.exists() && unrelated.exists() && file.exists());
    }

    #[test]
    fn shutdown_cancels_and_removes_the_folder_of_a_publish_still_running() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mythicshot-publish-zzz999");
        std::fs::create_dir_all(dir.join("tour")).unwrap();
        let run = Run::begin();
        run.set_dir(Some(dir.clone()));
        shutdown(Duration::from_millis(100));
        assert!(run.is_cancelled());
        assert!(!dir.exists());
        run.finish();
        assert!(!runs().iter().any(|r| Arc::ptr_eq(r, &run)));
    }

    #[test]
    fn wipe_empties_the_string() {
        let mut s = String::from("dp_secret");
        wipe(&mut s);
        assert!(s.is_empty());
    }

    #[test]
    fn publish_now_is_the_default_and_the_button_follows_the_choice() {
        let mut p = Picker::new(String::new(), "Demo");
        assert_eq!(p.mode, Mode::PublishNow);
        assert_eq!(Mode::default(), Mode::PublishNow);
        assert_eq!(p.mode.button(), "Publish");
        assert!(matches!(p.upload(), PickerOutcome::Upload { mode: Mode::PublishNow, target: Target::New, ref tour_title, ref before, .. } if tour_title == "Demo" && *before == Before::new_tour()));
        p.mode = Mode::Draft;
        assert_eq!(p.mode.button(), "Upload draft");
        assert!(matches!(p.upload(), PickerOutcome::Upload { mode: Mode::Draft, .. }));
        assert_eq!(Mode::ALL.map(Mode::label), ["Publish now", "Upload as a private draft"]);
    }

    #[test]
    fn the_dialog_says_a_trial_stamps_only_when_the_site_says_so_and_the_upload_takes_it() {
        let p = Picker::new(String::new(), "Demo");
        assert_eq!(p.trial_line(), None);
        assert!(matches!(p.upload(), PickerOutcome::Upload { stamp: None, .. }), "no answer, no stamp");
        let trial = Stamping { workspace_id: Some("ws_1".into()) };
        p.set_stamping(Some(trial.clone()));
        assert_eq!(p.trial_line(), Some(TRIAL_STAMP));
        assert!(matches!(p.upload(), PickerOutcome::Upload { stamp: Some(ref s), .. } if *s == trial));
        // It is drawn in the dialog.
        let ctx = crate::theme::test_context();
        let mut p = p;
        let mut drawn: Vec<String> = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = p.show(ui.ctx());
            });
            out.textures_delta.clear();
            fn texts(shape: &egui::Shape, into: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(t) => into.push(t.galley.text().to_string()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, into)),
                    _ => {}
                }
            }
            drawn.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut drawn));
        }
        assert!(drawn.iter().any(|t| t.replace('\n', " ").contains("what you upload carries the Mythicshot stamp")), "the line is drawn: {drawn:?}");
        p.set_stamping(None);
        assert_eq!(p.trial_line(), None);
    }

    #[test]
    fn the_dialog_points_to_the_replace_once_the_site_says_its_uploads_are_no_longer_stamped() {
        let p = Picker::new(String::new(), "Demo");
        assert_eq!(p.trial_line(), None);
        p.set_nudge(true);
        assert_eq!(p.trial_line(), Some(crate::originals::replace::NUDGE));
        // A trial's line wins: the two never show together.
        p.set_stamping(Some(Stamping { workspace_id: Some("ws_1".into()) }));
        assert_eq!(p.trial_line(), Some(TRIAL_STAMP));
    }

    #[test]
    fn the_hints_say_what_goes_public() {
        assert_eq!(Mode::PublishNow.hint(Goes::NewTour), "Anyone with the link can view it.");
        assert_eq!(Mode::Draft.hint(Goes::NewTour), "Nothing goes public.");
        assert_eq!(Mode::Draft.hint(Goes::DraftTour), "Nothing goes public.");
        // The server publishes a tour whole, and a draft upload leaves the public version alone.
        assert!(Mode::PublishNow.hint(Goes::DraftTour).starts_with("Publishes the whole tour"));
        assert!(Mode::PublishNow.hint(Goes::PublicTour).starts_with("Republishes the whole tour"));
        assert_eq!(Mode::Draft.hint(Goes::PublicTour), "Nothing new goes public. The public version stays as it is.");
        for mode in Mode::ALL {
            for into in [Goes::DraftTour, Goes::PublicTour] {
                assert!(mode.hint(into).ends_with('.'));
            }
        }
    }

    #[test]
    fn a_chapter_goes_into_the_chosen_tour_and_the_result_names_that_tour() {
        let mut p = Picker::new(String::new(), "Recording");
        let mut public = tour("Customer onboarding", 3, 14, "published");
        public.id = "tour_bbbbbbbbbbbbbbbbbbbbbbbb".into();
        *p.list.lock().unwrap() = ListState::Loaded(vec![tour("Draft one", 1, 2, "draft"), public]);
        assert_eq!(p.goes(), Goes::NewTour);
        p.choice = Choice::Tour("t1".into());
        assert_eq!(p.goes(), Goes::DraftTour);
        p.choice = Choice::Tour("tour_bbbbbbbbbbbbbbbbbbbbbbbb".into());
        assert_eq!(p.goes(), Goes::PublicTour);
        p.mode = Mode::Draft;
        match p.upload() {
            PickerOutcome::Upload { title, target, mode, tour_title, before, access, .. } => {
                assert_eq!(access, Access::Public);
                assert_eq!((title.as_str(), tour_title.as_str(), mode), ("Recording", "Customer onboarding", Mode::Draft));
                assert_eq!(target, Target::Chapter("tour_bbbbbbbbbbbbbbbbbbbbbbbb".into()));
                // The result screen is told the tour was public, and how many steps it had.
                assert_eq!(before, Before { public: true, link: None, steps: Some(14) });
            }
            PickerOutcome::Cancel | PickerOutcome::Update { .. } => panic!("not an upload"),
        }
        p.choice = Choice::Tour("t1".into());
        assert!(matches!(p.upload(), PickerOutcome::Upload { before: Before { public: false, steps: Some(2), .. }, .. }));
        // A tour that is not in the list: nothing is known about it, and nothing is claimed.
        p.choice = Choice::Tour("gone".into());
        assert!(matches!(p.upload(), PickerOutcome::Upload { before: Before { public: false, link: None, steps: None }, .. }));
    }

    #[test]
    fn the_publish_step_shows_the_servers_count() {
        assert_eq!(publishing_message(None), "Publishing…");
        assert_eq!(publishing_message(Some((12, 22))), "Publishing… 12 of 22 images");
        assert_eq!(publishing_message(Some((0, 1))), "Publishing… 0 of 1 image");
        let run = Run::default();
        assert_eq!(run.publishing(), None);
        run.set_publishing(None);
        assert_eq!(run.publishing(), Some(None));
        run.set_publishing(Some((12, 22)));
        assert_eq!(run.publishing(), Some(Some((12, 22))));
    }

    const TOUR_ID: &str = "tour_aaaaaaaaaaaaaaaaaaaaaaaa";
    const LINK: &str = "https://tours.example.com/t/abc";

    const CHAPTER_ID: &str = "ch_0123456789abcdef01234567";

    fn finished(steps: usize, outcome: Outcome) -> Finished {
        Finished { tour_id: TOUR_ID.into(), chapter_id: CHAPTER_ID.into(), steps, outcome }
    }

    /// An upload whose recording was kept whole.
    fn done(steps: usize, outcome: Outcome) -> PublishDone {
        PublishDone { finished: finished(steps, outcome), kept: Kept::Saved { left_out: vec![], over: None } }
    }

    fn failed() -> Outcome {
        Outcome::NotPublic { cancelled: false, error: "Could not publish the tour: the server is busy (HTTP 429). Try again later.".into() }
    }

    fn cancelled() -> Outcome {
        Outcome::NotPublic { cancelled: true, error: String::new() }
    }

    #[test]
    fn the_result_screen_says_what_happened_to_a_new_tour() {
        let new = Before::new_tour();
        let public = Outcome::Public { url: Some(LINK.into()) };
        assert_eq!(result_heading(&public, false), "Tour published");
        assert_eq!(result_line("Customer onboarding", &finished(14, public.clone()), &new, false), "Customer onboarding · 14 steps · public");
        assert_eq!(result_line("One", &finished(1, public.clone()), &new, false), "One · 1 step · public");
        assert_eq!(result_note(&public, &new, false), None);
        assert_eq!(result_link(&public, &new), Some(LINK));
        assert_eq!(result_status(&finished(14, public.clone()), &new, false), "Tour published: 14 steps");

        assert_eq!(result_heading(&Outcome::Draft, false), "Draft uploaded");
        assert_eq!(result_line("Customer onboarding", &finished(14, Outcome::Draft), &new, false), "Customer onboarding · 14 steps · not public");
        assert_eq!(result_line("One", &finished(1, Outcome::Draft), &new, false), "One · 1 step · not public");
        assert_eq!(result_note(&Outcome::Draft, &new, false), None);
        assert_eq!(result_link(&Outcome::Draft, &new), None);
        assert_eq!(result_status(&finished(1, Outcome::Draft), &new, false), "Tour uploaded as a draft: 1 step");

        // A publish that failed or was cancelled after the upload: the truth is "uploaded, not public".
        assert_eq!(result_heading(&failed(), false), "Draft uploaded");
        assert_eq!(result_line("One", &finished(2, failed()), &new, false), "One · 2 steps · not public");
        assert_eq!(result_note(&failed(), &new, false), Some(("Could not publish the tour: the server is busy (HTTP 429). Try again later. The draft is uploaded, but it is not public.".to_string(), true)));
        assert_eq!(result_note(&cancelled(), &new, false), Some(("Publishing was cancelled. The draft is uploaded, but it is not public.".to_string(), false)));
        assert_eq!(result_status(&finished(2, cancelled()), &new, false), "Publishing cancelled: the draft is uploaded, but not public");
        assert_eq!(result_status(&finished(2, failed()), &new, false), "Publishing failed: the draft is uploaded, but not public");
        assert_eq!(result_link(&failed(), &new), None);

        // Public without a usable link: say so, show none.
        let no_link = Outcome::Public { url: None };
        assert_eq!(result_heading(&no_link, false), "Tour published");
        assert!(result_note(&no_link, &new, false).is_some_and(|(n, is_error)| n.contains("no link") && !is_error));
        assert_eq!(result_link(&no_link, &new), None);
        // A long title is cut.
        assert!(result_line(&"x".repeat(100), &finished(2, Outcome::Draft), &new, false).chars().count() < 70);
    }

    #[test]
    fn a_tour_that_was_public_is_never_called_not_public() {
        // A chapter of 2 steps went into a public tour of 14; the tour list gave its link.
        let was = Before { public: true, link: Some(LINK.into()), steps: Some(14) };
        for outcome in [Outcome::Draft, failed(), cancelled()] {
            let done = finished(2, outcome.clone());
            assert_eq!(result_heading(&outcome, false), "Draft uploaded");
            let line = result_line("Customer onboarding", &done, &was, false);
            assert_eq!(line, "Customer onboarding · 16 steps · the public version is unchanged", "{outcome:?}");
            assert!(!line.contains("not public"));
            // The tour is public, so its link is still offered.
            assert_eq!(result_link(&outcome, &was), Some(LINK), "{outcome:?}");
            let status = result_status(&done, &was, false);
            assert!(status.contains("the public version is unchanged") && !status.contains("not public"), "{status}");
            assert!(!status.contains("https://"), "the link stays out of the status bar and the log");
        }
        assert_eq!(result_note(&Outcome::Draft, &was, false), None);
        assert_eq!(result_note(&failed(), &was, false), Some(("Could not publish the tour: the server is busy (HTTP 429). Try again later. The draft is uploaded; the public version is unchanged.".to_string(), true)));
        assert_eq!(result_note(&cancelled(), &was, false), Some(("Publishing was cancelled. The draft is uploaded; the public version is unchanged.".to_string(), false)));
        assert_eq!(result_status(&finished(2, Outcome::Draft), &was, false), "Tour uploaded as a draft: 16 steps; the public version is unchanged");

        // The list gave no link (today's server gives none): the words are the same, no link is shown.
        let no_link = Before { link: None, ..was.clone() };
        assert_eq!(result_line("T", &finished(2, Outcome::Draft), &no_link, false), "T · 16 steps · the public version is unchanged");
        assert_eq!(result_link(&Outcome::Draft, &no_link), None);
        // A link of a tour that is not public is never offered, whatever the list said.
        let draft_tour = Before { public: false, link: Some(LINK.into()), steps: Some(14) };
        assert_eq!(result_link(&Outcome::Draft, &draft_tour), None);
        assert_eq!(result_line("T", &finished(2, failed()), &draft_tour, false), "T · 16 steps · not public");

        // Republished: the new version is public, with the server's link, or the list's when it gave none.
        let republished = Outcome::Public { url: Some("https://tours.example.com/t/new".into()) };
        assert_eq!(result_line("T", &finished(16, republished.clone()), &was, false), "T · 16 steps · public");
        assert_eq!(result_link(&republished, &was), Some("https://tours.example.com/t/new"));
        assert_eq!(result_link(&Outcome::Public { url: None }, &was), Some(LINK));
        assert_eq!(result_note(&Outcome::Public { url: None }, &was, false), None);
    }

    #[test]
    fn the_step_count_is_the_tours_or_says_it_is_the_chapters() {
        // A new tour: what was uploaded is the tour.
        assert_eq!(result_steps(&finished(3, Outcome::Draft), &Before::new_tour(), false), "3 steps");
        // A chapter of 2 into a tour of 14: the tour has 16, published or not.
        let had = Before { public: false, link: None, steps: Some(14) };
        assert_eq!(result_steps(&finished(2, Outcome::Draft), &had, false), "16 steps");
        assert_eq!(result_steps(&finished(2, failed()), &had, false), "16 steps");
        // After a publish the server's count is the tour's; nothing is added to it.
        assert_eq!(result_steps(&finished(16, Outcome::Public { url: None }), &had, false), "16 steps");
        assert_eq!(result_steps(&finished(1, Outcome::Public { url: None }), &Before::new_tour(), false), "1 step");
        // What the tour had is not known: the count is named as the chapter's.
        let unknown = Before::default();
        assert_eq!(result_steps(&finished(2, Outcome::Draft), &unknown, false), "this chapter: 2 steps");
        assert_eq!(result_steps(&finished(1, cancelled()), &unknown, false), "this chapter: 1 step");
        assert_eq!(result_line("T", &finished(1, Outcome::Draft), &unknown, false), "T · this chapter: 1 step · not public");
        assert_eq!(result_steps(&finished(5, Outcome::Public { url: None }), &unknown, false), "5 steps");
    }

    #[test]
    fn try_again_keeps_the_result_screen_while_another_job_runs() {
        let was = Before { public: true, link: Some(LINK.into()), steps: Some(14) };
        let mut screen = Some(ResultDialog::new("Demo".into(), was.clone(), done(2, failed())));
        // A job is running: nothing starts, and the screen with its "Try again" stays.
        assert_eq!(take_retry(&mut screen, true), None);
        assert!(screen.as_ref().is_some_and(ResultDialog::can_retry));
        // Free: the screen goes and the retry names the uploaded tour, with what the next screen needs.
        assert_eq!(take_retry(&mut screen, false), Some(Retry { title: "Demo".into(), before: was.clone(), tour_id: TOUR_ID.into(), chapter_id: CHAPTER_ID.into(), steps: 2, kept: Kept::Saved { left_out: vec![], over: None }, update: false }));
        assert!(screen.is_none());
        assert_eq!(take_retry(&mut screen, false), None);
        // What the first screen said about the recording goes along, so the next one says it too.
        let not_kept = Kept::Failed("the disk is full.".into());
        let mut screen = Some(ResultDialog::new("Demo".into(), was.clone(), PublishDone { finished: finished(2, failed()), kept: not_kept.clone() }));
        assert_eq!(take_retry(&mut screen, false).map(|r| (r.chapter_id, r.kept)), Some((CHAPTER_ID.to_string(), not_kept)));
        // A screen that offers no "Try again" is never taken away by one.
        for outcome in [Outcome::Draft, cancelled(), Outcome::Public { url: Some(LINK.into()) }] {
            let mut screen = Some(ResultDialog::new("Demo".into(), was.clone(), done(2, outcome)));
            assert_eq!(take_retry(&mut screen, false), None);
            assert!(screen.is_some());
        }
    }

    #[test]
    fn the_result_screen_says_when_the_recording_could_not_be_kept() {
        let screen = |kept: Kept| ResultDialog::new("Demo".into(), Before::new_tour(), PublishDone { finished: finished(2, Outcome::Public { url: Some(LINK.into()) }), kept });
        // Kept whole, or the switch is off: nothing to say.
        assert_eq!(screen(Kept::Saved { left_out: vec![], over: None }).kept_line(), None);
        assert_eq!(screen(Kept::Off).kept_line(), None);
        // Not kept: one sentence with the store's reason after the colon.
        let failed_to_keep = screen(Kept::Failed(project::DISK_FULL.into()));
        assert_eq!(failed_to_keep.kept_line().as_deref(), Some("The recording could not be saved on this computer, so it can't be edited later: the disk is full."));
        // The upload itself is reported as it went: a kept recording is no part of that.
        assert_eq!(result_heading(&failed_to_keep.done.outcome, false), "Tour published");
        assert!(!failed_to_keep.can_retry());
        // No folder on this computer: the same sentence, with that reason.
        assert_eq!(screen(Kept::Failed(NO_FOLDER_FOR_RECORDINGS.into())).kept_line().as_deref(), Some("The recording could not be saved on this computer, so it can't be edited later: the folder for saved recordings could not be found on this computer."));
        assert_eq!(screen(Kept::Failed(project::SAVING_CANCELLED.into())).kept_line().as_deref(), Some("The recording could not be saved on this computer, so it can't be edited later: saving was cancelled."));
        assert_eq!(screen(Kept::Failed(KEEPING_BROKE_OFF.into())).kept_line().as_deref(), Some("The recording could not be saved on this computer, so it can't be edited later: saving failed because of an internal error."));
        // The one reason that is a sentence of its own is shown on its own.
        assert_eq!(screen(Kept::Failed(project::NOT_PUT_BACK.into())).kept_line().as_deref(), Some(project::NOT_PUT_BACK));
        // Kept, but without something: a full sentence that says how many of a kind.
        let without = screen(Kept::Saved { left_out: vec!["the cover logo".into(), "a pasted picture".into(), "a pasted picture".into()], over: None });
        assert_eq!(without.kept_line().as_deref(), Some("The recording was saved for later editing, but without the cover logo and 2 pasted pictures."));
        assert_eq!(screen(Kept::Saved { left_out: vec!["a pasted picture".into()], over: None }).kept_line().as_deref(), Some("The recording was saved for later editing, but without a pasted picture."));
        // Every case draws, with and without a link, and after a publish that failed.
        let ctx = crate::theme::test_context();
        for kept in [Kept::Off, Kept::Saved { left_out: vec!["the cover logo".into()], over: None }, Kept::Failed("the disk is full.".into())] {
            for outcome in [Outcome::Public { url: Some(LINK.into()) }, Outcome::Draft, failed()] {
                let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), PublishDone { finished: finished(2, outcome), kept: kept.clone() });
                let mut out = None;
                ctx.run_ui(egui::RawInput::default(), |ui| out = d.show(ui.ctx())).textures_delta.clear();
                assert_eq!(out, None);
            }
        }
    }

    #[test]
    fn a_list_names_each_kind_once_and_says_how_many() {
        let list = |things: &[&str]| listed(&things.iter().map(|t| t.to_string()).collect::<Vec<_>>());
        assert_eq!(list(&["the cover logo"]), "the cover logo.");
        assert_eq!(list(&["the cover logo", "a pasted picture"]), "the cover logo and a pasted picture.");
        assert_eq!(list(&["a pasted picture", "the cover logo", "a pasted picture", "an annotation that could not be read"]), "2 pasted pictures, the cover logo and an annotation that could not be read.");
        assert_eq!(list(&["an annotation on a frame the recording does not have"; 3]), "3 annotations on frames the recording does not have.");
        assert_eq!(list(&["an annotation of a kind this version does not know"; 2]), "2 annotations of a kind this version does not know.");
        assert_eq!(list(&["an annotation far outside the picture"; 2]), "2 annotations far outside the picture.");
        assert_eq!(list(&["an annotation that could not be read"; 12]), "12 annotations that could not be read.");
        // A kind this list has no word for is still counted.
        assert_eq!(list(&["a thing", "a thing"]), "a thing (2 times).");
        // Every kind the project format can name is known here by exactly its words.
        let format = include_str!("project/state.rs");
        for (one, _) in SEVERAL {
            assert!(format.contains(&format!("\"{one}\"")), "the project format no longer says: {one}");
        }
        let mut said: Vec<&str> = format.split("dropped.push(\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
        said.sort();
        said.dedup();
        let mut known: Vec<&str> = SEVERAL.iter().map(|(one, _)| *one).chain(["the cover logo"]).collect();
        known.sort();
        assert_eq!(said, known, "a new kind needs its word for several (the cover logo is only ever one)");
    }

    /// Tests that change the shared switch take this first, so they do not cross.
    pub(crate) static SWITCH: Mutex<()> = Mutex::new(());

    #[test]
    fn keeping_recordings_is_on_until_the_setting_says_otherwise() {
        // It leaves the shared switch as it found it.
        let _alone = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        let was = keeps_recordings();
        set_keep_recordings(false);
        assert!(!keeps_recordings());
        set_keep_recordings(true);
        assert!(keeps_recordings());
        set_keep_recordings(was);
    }

    // ---- The notice after a publish that went past the limit ----

    const GB: u64 = 1 << 30;
    const OVER_5: &str = "Saved recordings take 5.4 GB, more than the 5 GB you set. Nothing is removed automatically: remove recordings you no longer need in Preferences.";

    /// A recording kept whole by a publish that took the saved recordings to 5.4 GB with a limit of 5.
    fn kept_past_the_limit() -> Kept {
        Kept::Saved { left_out: vec![], over: Some((5_798_205_850, 5)) }
    }

    #[test]
    fn the_limit_is_the_settings_until_they_change() {
        // It leaves the shared setting as it found it.
        let _alone = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        let was = warn_gb();
        for gb in [5, 0, 1, 9999] {
            set_warn_gb(gb);
            assert_eq!(warn_gb(), gb);
        }
        set_warn_gb(was);
    }

    #[test]
    fn the_result_screen_says_when_this_publish_went_past_the_limit() {
        let screen = |kept: Kept, outcome: Outcome| ResultDialog::new("Demo".into(), Before::new_tour(), PublishDone { finished: finished(2, outcome), kept });
        let public = || Outcome::Public { url: Some(LINK.into()) };
        // Its own line, and no line about the recording itself: that was kept whole.
        let over = screen(kept_past_the_limit(), public());
        assert_eq!((over.over_line().as_deref(), over.kept_line()), (Some(OVER_5), None));
        // Kept without something and past the limit: two lines, neither changed by the other.
        let both = screen(Kept::Saved { left_out: vec!["the cover logo".into()], over: Some((5_798_205_850, 5)) }, public());
        assert_eq!(both.kept_line().as_deref(), Some("The recording was saved for later editing, but without the cover logo."));
        assert_eq!(both.over_line().as_deref(), Some(OVER_5));
        // Whatever became of the publish step, the recording was saved all the same; the upload
        // is reported as it went, and the screen draws with the line on it.
        let ctx = crate::theme::test_context();
        for outcome in [public(), Outcome::Public { url: None }, Outcome::Draft, failed(), cancelled()] {
            let mut d = screen(kept_past_the_limit(), outcome.clone());
            assert_eq!(d.over_line().as_deref(), Some(OVER_5), "{outcome:?}");
            assert_eq!(result_heading(&d.done.outcome, false), result_heading(&outcome, false));
            assert_eq!(d.can_retry(), matches!(outcome, Outcome::NotPublic { cancelled: false, .. }));
            let mut out = None;
            ctx.run_ui(egui::RawInput::default(), |ui| out = d.show(ui.ctx())).textures_delta.clear();
            assert_eq!(out, None, "{outcome:?}");
        }
        // "Try again" publishes only; its result screen says what the first one said.
        let mut first = Some(screen(kept_past_the_limit(), failed()));
        let retry = take_retry(&mut first, false).unwrap();
        assert_eq!(retry.kept, kept_past_the_limit());
        let again = ResultDialog::new(retry.title, retry.before, PublishDone { finished: finished(2, public()), kept: retry.kept });
        assert_eq!(again.over_line().as_deref(), Some(OVER_5));
        // An update saves over a recording that was there already: its screen never has the line.
        let update = ResultDialog::after_update("Demo".into(), Before::new_tour(), PublishDone { finished: finished(2, public()), kept: kept_past_the_limit() });
        assert_eq!(update.over_line(), None);
    }

    #[test]
    fn it_says_nothing_when_the_total_was_already_over_or_is_still_under_or_no_limit_is_set() {
        const MB: u64 = 1 << 20;
        // Under or exactly at the limit before, past it now: this publish did it.
        assert_eq!(went_over(5 * GB + 100 * MB, 172 * MB, 5), Some((5 * GB + 100 * MB, 5)));
        assert_eq!(went_over(5 * GB + 1, 1, 5), Some((5 * GB + 1, 5)), "exactly at the limit was not past it");
        assert_eq!(went_over(6 * GB, 6 * GB, 5), Some((6 * GB, 5)), "the first recording alone");
        assert_eq!(went_over(GB + 1, 2, 1), Some((GB + 1, 1)));
        // Already past it before this publish: said in Preferences, not here again.
        assert_eq!(went_over(6 * GB, 172 * MB, 5), None);
        assert_eq!(went_over(5 * GB + 2, 1, 5), None);
        // Still within it, also when exactly reaching it.
        assert_eq!(went_over(2 * GB, 172 * MB, 5), None);
        assert_eq!(went_over(5 * GB, 172 * MB, 5), None);
        assert_eq!(went_over(0, 0, 5), None);
        // No limit: never, whatever the recordings take.
        for (after, added) in [(0, 0), (6 * GB, 172 * MB), (u64::MAX, 1), (u64::MAX, u64::MAX)] {
            assert_eq!(went_over(after, added, 0), None);
        }
        // A save said to have added more than there is: before it there was nothing, never less.
        assert_eq!(went_over(6 * GB, u64::MAX, 5), Some((6 * GB, 5)));
        assert_eq!(went_over(GB, u64::MAX, 5), None);
        // The largest numbers do not overflow.
        assert_eq!(went_over(u64::MAX, 1, u32::MAX), None);
        assert_eq!(went_over(u64::MAX, u64::MAX, u32::MAX), Some((u64::MAX, u32::MAX)));
        // And a recording that was not saved, or one saved without crossing, has no sentence.
        for kept in [Kept::Off, Kept::Failed("the disk is full.".into()), Kept::Failed(project::NOT_PUT_BACK.into()), Kept::Saved { left_out: vec![], over: None }, Kept::Saved { left_out: vec!["the cover logo".into()], over: None }] {
            assert_eq!(over_note(&kept), None, "{kept:?}");
            let screen = ResultDialog::new("Demo".into(), Before::new_tour(), PublishDone { finished: finished(2, Outcome::Draft), kept });
            assert_eq!(screen.over_line(), None);
        }
    }

    #[test]
    fn the_sentence_names_the_total_and_the_limit_and_that_nothing_is_removed() {
        assert_eq!(over_note(&kept_past_the_limit()).as_deref(), Some(OVER_5));
        // The total as sizes are written everywhere else, and the limit as it was set.
        assert_eq!(
            over_note(&Kept::Saved { left_out: vec![], over: Some((1_288_490_189, 1)) }).as_deref(),
            Some("Saved recordings take 1.2 GB, more than the 1 GB you set. Nothing is removed automatically: remove recordings you no longer need in Preferences.")
        );
        // It is the sentence Preferences shows past the limit, word for word.
        for (bytes, gb) in [(5_798_205_850, 5), (GB + 1, 1), (10_000 * GB, 9999)] {
            let note = over_note(&Kept::Saved { left_out: vec![], over: Some((bytes, gb)) }).unwrap();
            assert_eq!(note, project::over_limit_sentence(bytes, gb));
            assert!(note.contains(&size_text(bytes)) && note.contains(&format!("the {gb} GB you set")) && note.contains("Nothing is removed automatically"), "{note}");
        }
        // What the recording was saved without is the other line's business.
        assert_eq!(over_note(&Kept::Saved { left_out: vec!["a pasted picture".into()], over: Some((5_798_205_850, 5)) }).as_deref(), Some(OVER_5));
    }

    #[test]
    fn a_start_finishes_what_a_cut_off_save_left_and_removes_no_recording() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("projects"));
        // No folder yet: nothing happens, and none is made.
        tidy_saved_recordings(&store);
        assert!(!store.root().exists());
        // A staging folder from two days ago goes; one from now, and anything else, stays.
        std::fs::create_dir_all(store.root()).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let old = store.root().join(format!(".staging-{}-0123456789abcdef", now - 2 * 24 * 60 * 60 * 1000));
        let fresh = store.root().join(format!(".staging-{now}-0123456789abcdef"));
        let other = store.root().join("mine");
        for dir in [&old, &fresh, &other] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("frames.zst"), b"x").unwrap();
        }
        tidy_saved_recordings(&store);
        assert!(!old.exists() && fresh.exists() && other.join("frames.zst").exists());
    }

    #[test]
    fn open_in_browser_asks_for_the_shown_link_and_nothing_else() {
        let was = Before { public: true, link: Some(LINK.into()), steps: Some(14) };
        let d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Public { url: Some("https://x.dev/t/a".into()) }));
        assert_eq!(d.open_action(), Some(ResultAction::Open("https://x.dev/t/a#from=dashboard".into())));
        assert!(!d.link_is_older());
        // A draft in a tour that is public: the older version's link, marked as such.
        let d = ResultDialog::new("Demo".into(), was, done(2, Outcome::Draft));
        assert_eq!(d.open_action(), Some(ResultAction::Open(format!("{LINK}#from=dashboard"))));
        assert!(d.link_is_older());
        // No link, nothing to open.
        let d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Draft));
        assert_eq!(d.open_action(), None);
        // Whatever is opened passes the opener's own rule.
        assert!(mythicshot_destinations::is_web_link(LINK));
    }

    #[test]
    fn only_a_failed_publish_can_be_tried_again() {
        let screen = |outcome| ResultDialog::new("Demo".into(), Before::new_tour(), done(2, outcome));
        assert!(screen(failed()).can_retry());
        assert!(!screen(cancelled()).can_retry());
        assert!(!screen(Outcome::Draft).can_retry());
        assert!(!screen(Outcome::Public { url: Some(LINK.into()) }).can_retry());
    }

    #[test]
    fn the_result_screen_draws_and_enter_or_escape_is_done() {
        let ctx = crate::theme::test_context();
        let key = |k: egui::Key| egui::RawInput { events: vec![egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }], ..Default::default() };
        let was = Before { public: true, link: Some(LINK.into()), steps: Some(14) };
        let cases = [Outcome::Public { url: Some("https://x.dev/t/a".into()) }, Outcome::Public { url: None }, Outcome::Draft, failed(), cancelled()];
        for (outcome, before) in cases.iter().cloned().map(|o| (o, Before::new_tour())).chain(cases.iter().cloned().map(|o| (o, was.clone()))) {
            let mut d = ResultDialog::new("Demo".into(), before, done(2, outcome));
            let mut out = None;
            ctx.run_ui(egui::RawInput::default(), |ui| out = d.show(ui.ctx())).textures_delta.clear();
            assert_eq!(out, None, "it stays until the user chooses");
            ctx.run_ui(key(egui::Key::Enter), |ui| out = d.show(ui.ctx())).textures_delta.clear();
            assert_eq!(out, Some(ResultAction::Done));
            ctx.run_ui(key(egui::Key::Escape), |ui| out = d.show(ui.ctx())).textures_delta.clear();
            assert_eq!(out, Some(ResultAction::Done));
        }
    }

    /// The tour picker and the result screen paint an opaque surface-raised frame, and no label
    /// sticks out of its button or field.
    #[test]
    fn the_picker_and_the_result_screen_are_opaque_dialogs() {
        let ctx = crate::theme::test_context();
        let mut p = Picker::new(String::new(), "Demo");
        let mut last = None;
        for _ in 0..3 {
            let time = ctx.input(|i| i.time) + 1.0;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0))), time: Some(time), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                p.show(ui.ctx());
            });
            out.textures_delta.clear();
            last = Some(out);
        }
        let out = last.unwrap();
        crate::theme::checks::assert_dialog_opaque(&out, "the tour picker");
        assert!(crate::theme::checks::assert_texts_fit(&out, "the tour picker") >= 2);
        let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Public { url: Some(LINK.into()) }));
        let out = draw_result(&ctx, &mut d);
        crate::theme::checks::assert_dialog_opaque(&out, "the result screen");
        assert!(crate::theme::checks::assert_texts_fit(&out, "the result screen") >= 1);
    }

    /// A few frames of the result screen, a second apart so it has faded in; the last one.
    fn draw_result(ctx: &egui::Context, d: &mut ResultDialog) -> egui::FullOutput {
        let mut last = None;
        for _ in 0..3 {
            let time = ctx.input(|i| i.time) + 1.0;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0))), time: Some(time), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                d.show(ui.ctx());
            });
            out.textures_delta.clear();
            last = Some(out);
        }
        last.unwrap()
    }

    #[test]
    fn the_result_screen_shows_its_link_in_the_share_windows_link_row_and_action_row() {
        use crate::share_ui::tests::{button_rect, content_rect, fills_on, near, text_rect};
        // The mockup's measures, written out: the content width, the link row, the buttons and the gap between them.
        const WINDOW_WIDTH: f32 = 520.0;
        const LINK_ROW_HEIGHT: f32 = 46.0;
        const BUTTON_HEIGHT: f32 = 44.0;
        const BUTTON_GAP: f32 = 12.0;
        let ctx = crate::theme::test_context();
        // Published: the link with Copy on its row, then Open in browser and Done, as wide as each other.
        let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Public { url: Some(LINK.into()) }));
        let out = draw_result(&ctx, &mut d);
        let window = content_rect(&ctx, &out);
        assert!(near(window.width(), WINDOW_WIDTH), "{window:?}");
        let (link, copy) = (text_rect(&out, LINK).expect("the link is drawn"), button_rect(&out, COPY));
        assert!(near(link.center().y, copy.center().y) && link.right() < copy.left() && near(copy.right(), window.right()));
        assert!(near(copy.height(), LINK_ROW_HEIGHT) && fills_on(&out, copy).contains(&theme::PRIMARY));
        let (open, done_button) = (button_rect(&out, "Open in browser"), button_rect(&out, "Done"));
        assert!(near(open.top(), done_button.top()) && open.top() > copy.bottom());
        assert!(near(open.width(), done_button.width()) && near(open.height(), BUTTON_HEIGHT) && near(done_button.left() - open.right(), BUTTON_GAP));
        assert!(!fills_on(&out, done_button).contains(&theme::PRIMARY), "the accent belongs to Copy");
        for line in ["Tour published", "Demo · 2 steps · public"] {
            assert!(text_rect(&out, line).is_some(), "{line}");
        }
        // A publish that failed in a public tour: the older link, and Try again between the two.
        let was = Before { public: true, link: Some(LINK.into()), steps: Some(14) };
        let mut d = ResultDialog::new("Demo".into(), was, done(2, failed()));
        let out = draw_result(&ctx, &mut d);
        let row: Vec<egui::Rect> = ["Open in browser", "Try again", "Done"].iter().map(|b| button_rect(&out, b)).collect();
        assert!(row.windows(2).all(|w| near(w[0].top(), w[1].top()) && near(w[0].width(), w[1].width()) && near(w[1].left() - w[0].right(), BUTTON_GAP)), "{row:?}");
        assert!(text_rect(&out, "The public version's link:").is_some() && text_rect(&out, LINK).is_some());
        // No link: Done alone across the row, with the accent as before.
        let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Draft));
        let out = draw_result(&ctx, &mut d);
        let only = button_rect(&out, "Done");
        assert!(near(only.width(), WINDOW_WIDTH) && near(only.height(), BUTTON_HEIGHT) && fills_on(&out, only).contains(&theme::PRIMARY));
        assert!(text_rect(&out, COPY).is_none() && text_rect(&out, "Open in browser").is_none());
    }

    #[test]
    fn copy_on_the_result_screen_says_copied_for_two_seconds_on_its_clock_and_asks_for_the_frames() {
        use crate::share_ui::tests::{button_rect, click_events, copied_texts, field_rect, frame_with, repaint_delay, text_rect};
        let ctx = crate::theme::test_context();
        let now = Arc::new(Mutex::new(Instant::now()));
        let shared = now.clone();
        let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Public { url: Some(LINK.into()) })).with_clock(move || *shared.lock().unwrap());
        let advance = |ms: u64| *now.lock().unwrap() += Duration::from_millis(ms);
        let out = draw_result(&ctx, &mut d);
        let copy_at = button_rect(&out, COPY).center();
        let field = field_rect(&ctx, &out);
        // A click on Copy: the link goes on the clipboard, and the next frame comes at once.
        let mut copies = Vec::new();
        let mut release = None;
        for events in click_events(copy_at) {
            let out = frame_with(&ctx, events, 0.05, &mut |c| assert_eq!(d.show(c), None));
            copies.extend(copied_texts(&out));
            release = Some(out);
        }
        assert_eq!(copies, vec![LINK.to_string()]);
        assert_eq!(repaint_delay(&release.unwrap()), Duration::ZERO);
        let out = frame_with(&ctx, vec![], 0.05, &mut |c| {
            d.show(c);
        });
        assert!(text_rect(&out, "Copied").is_some() && text_rect(&out, COPY).is_none());
        assert!(repaint_delay(&out) <= COPIED_FOR, "a frame for when it goes back");
        advance(1999);
        assert!(text_rect(&draw_result(&ctx, &mut d), "Copied").is_some());
        advance(1);
        let out = draw_result(&ctx, &mut d);
        assert!(text_rect(&out, COPY).is_some() && text_rect(&out, "Copied").is_none());
        assert!(repaint_delay(&out) > Duration::from_secs(60), "no repaint loop once it went back");
        // The field copies the whole link with Ctrl+C once it has focus, as in the share window.
        for events in click_events(field.center()) {
            frame_with(&ctx, events, 0.05, &mut |c| {
                d.show(c);
            });
        }
        let out = frame_with(&ctx, vec![egui::Event::Copy], 0.05, &mut |c| {
            d.show(c);
        });
        assert_eq!(copied_texts(&out), vec![LINK.to_string()]);
    }

    #[test]
    fn clicks_on_open_in_browser_and_done_on_the_result_screen_reach_the_editor() {
        use crate::share_ui::tests::{button_rect, click_events, frame_with};
        let ctx = crate::theme::test_context();
        let mut d = ResultDialog::new("Demo".into(), Before::new_tour(), done(2, Outcome::Public { url: Some(LINK.into()) }));
        let out = draw_result(&ctx, &mut d);
        for (button, expected) in [("Open in browser", ResultAction::Open(format!("{LINK}#from=dashboard"))), ("Done", ResultAction::Done)] {
            let at = button_rect(&out, button).center();
            let mut asked = Vec::new();
            for events in click_events(at) {
                frame_with(&ctx, events, 0.05, &mut |c| asked.extend(d.show(c)));
            }
            assert_eq!(asked, vec![expected]);
        }
    }

    #[test]
    fn enter_uploads_and_escape_cancels_the_picker() {
        let ctx = crate::theme::test_context();
        let key = |k: egui::Key| egui::RawInput { events: vec![egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }], ..Default::default() };
        let mut p = Picker::new(String::new(), "Demo");
        let mut out = None;
        ctx.run_ui(key(egui::Key::Enter), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        assert!(matches!(out, Some(PickerOutcome::Upload { ref title, target: Target::New, mode: Mode::PublishNow, .. }) if title == "Demo"));
        let mut out = None;
        ctx.run_ui(key(egui::Key::Escape), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        assert!(matches!(out, Some(PickerOutcome::Cancel)));
        // With no title, Enter does nothing.
        let mut p = Picker::new(String::new(), "  ");
        let mut out = None;
        ctx.run_ui(key(egui::Key::Enter), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        assert!(out.is_none());
    }

    // ---- The dialog of an editor opened through Edit ----

    fn edit_target() -> EditTarget {
        EditTarget { tour_id: TOUR_ID.into(), chapter_id: CHAPTER_ID.into(), tour_title: "Customer onboarding".into() }
    }

    /// The tour the editor's recording was saved for, as the site lists it.
    fn listed_tour(status: &str) -> RemoteTour {
        RemoteTour { id: TOUR_ID.into(), link: (status == "published").then(|| LINK.to_string()), ..tour("Customer onboarding", 2, 14, status) }
    }

    /// A dialog opened through Edit, with what the site said put in place by hand: nothing is asked of any site.
    fn edit_picker(version: Option<Option<&str>>, tours: Option<Vec<RemoteTour>>) -> Picker {
        let p = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::No);
        *p.edit.as_ref().unwrap().version.lock().unwrap() = version.map(|v| v.map(str::to_string));
        if let Some(tours) = tours {
            *p.list.lock().unwrap() = ListState::Loaded(tours);
        }
        p
    }

    fn pick_new(p: &mut Picker) {
        p.edit_pick(EditChoice::NewTour);
    }

    fn key_press(k: egui::Key) -> egui::RawInput {
        egui::RawInput { events: vec![egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }], ..Default::default() }
    }

    fn draw(p: &mut Picker, input: egui::RawInput) -> Option<PickerOutcome> {
        let ctx = crate::theme::test_context();
        let mut out = None;
        ctx.run_ui(input, |ui| out = p.show(ui.ctx())).textures_delta.clear();
        out
    }

    #[test]
    fn update_is_the_first_and_default_choice_and_the_button_says_update_tour() {
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), listed_tour("published")]));
        let shown = p.shown();
        assert_eq!(shown, Shown::Update { public: true });
        // Nothing was picked: Update is chosen, and the button says so.
        let choice = edit_choice(&shown, None);
        assert_eq!(choice, Some(EditChoice::Update));
        assert_eq!(edit_button(&shown, choice, p.mode), "Update tour");
        assert_eq!(REPLACE_LABEL, "Replace this chapter");
        assert_eq!(replace_hint("Chapter one", "Customer onboarding"), "\"Chapter one\" in Customer onboarding. The link stays the same.");
        assert_eq!(replace_hint(&"x".repeat(100), "T").chars().count(), "\"\" in T. The link stays the same.".chars().count() + ROW_TITLE_MAX);
        // The button replaces exactly the tour and chapter the recording was saved for, and
        // the result screen is told what the tour was.
        match p.edit_outcome(&shown) {
            Some(PickerOutcome::Update { title, target, before, .. }) => {
                assert_eq!((title.as_str(), &target), ("Chapter one", &edit_target()));
                assert_eq!(before, Before { public: true, link: Some(LINK.into()), steps: Some(14) });
            }
            _ => panic!("the button does not update"),
        }
        assert!(draw(&mut p, egui::RawInput::default()).is_none(), "it stays until the user chooses");
        // The second choice, once picked: the existing title field and Publish or Upload draft.
        pick_new(&mut p);
        let choice = edit_choice(&shown, Some(EditChoice::NewTour));
        assert_eq!(choice, Some(EditChoice::NewTour));
        assert_eq!(edit_button(&shown, choice, Mode::PublishNow), "Publish");
        assert_eq!(edit_button(&shown, choice, Mode::Draft), "Upload draft");
        assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Upload { target: Target::New, mode: Mode::PublishNow, ref title, ref tour_title, ref before, .. }) if title == "Chapter one" && tour_title == "Chapter one" && *before == Before::new_tour()));
        p.mode = Mode::Draft;
        assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Upload { target: Target::New, mode: Mode::Draft, .. })));
        // A new tour needs a title; an update does not ask for one.
        p.title = "  ".into();
        assert!(p.edit_outcome(&shown).is_none());
        p.edit.as_mut().unwrap().picked = None;
        assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Update { .. })));
        // A new tour was picked, not a new chapter of some tour.
        assert_eq!(p.choice, Choice::New);
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
    }

    #[test]
    fn the_hints_say_same_link_and_new_link() {
        assert_eq!(replace_hint("Chapter one", "Customer onboarding"), "\"Chapter one\" in Customer onboarding. The link stays the same.");
        assert_eq!(NEW_TOUR_LABEL, "New tour");
        assert_eq!(CHAPTER_LABEL, "Add as a new chapter to");
        assert_eq!(NEW_TOUR_HINT, "A new link. The existing tour is left as it is.");
        assert_eq!(UPDATE_BUTTON, "Update tour");
        for s in [replace_hint("a", "b").as_str(), NEW_TOUR_HINT, UPDATE_NEEDS_NEWER_SITE, TOUR_NOT_ON_SITE, SAVED_FOR_ANOTHER_ADDRESS, UPDATE_REMOVES_LOGO, UPDATE_HELD] {
            assert!(s.ends_with('.') && !s.contains('!'), "{s}");
        }
    }

    #[test]
    fn a_site_older_than_0_1_4_or_one_that_tells_no_version_offers_only_a_new_tour_and_says_why() {
        let tours = vec![listed_tour("published")];
        for version in [Some("0.1.3"), Some("0.1.0"), None, Some("abc"), Some("")] {
            assert_eq!(update_offer(true, version, Some(&tours), TOUR_ID), UpdateOffer::SiteTooOld, "{version:?}");
            // The version decides before the list is read.
            assert_eq!(update_offer(true, version, None, TOUR_ID), UpdateOffer::SiteTooOld, "{version:?}");
            let mut p = edit_picker(Some(version), Some(vec![]));
            let shown = p.shown();
            assert_eq!(shown, Shown::OnlyNew(Some("Updating a tour over the same link needs a site running version 0.1.4 or newer.")));
            // Update cannot be chosen or pressed; the one choice left is the user's to pick.
            assert_eq!(edit_choice(&shown, None), None);
            assert!(p.edit_outcome(&shown).is_none());
            assert_eq!(edit_button(&shown, None, p.mode), "Publish");
            assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none(), "Enter never makes a new tour of what was opened to update");
            pick_new(&mut p);
            assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Upload { target: Target::New, .. })));
            assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, .. })));
        }
        for version in ["0.1.4", "0.1.5", "0.2.0", "1.0.0"] {
            assert_eq!(update_offer(true, Some(version), Some(&tours), TOUR_ID), UpdateOffer::Offered { public: true }, "{version}");
        }
    }

    #[test]
    fn a_tour_that_is_no_longer_on_the_site_offers_only_a_new_tour_and_says_why() {
        let others = vec![tour("Another", 1, 3, "published")];
        assert_eq!(update_offer(true, Some("0.1.4"), Some(&others), TOUR_ID), UpdateOffer::TourGone);
        assert_eq!(update_offer(true, Some("0.1.4"), Some(&[]), TOUR_ID), UpdateOffer::TourGone);
        let mut p = edit_picker(Some(Some("0.1.4")), Some(others));
        let shown = p.shown();
        assert_eq!(shown, Shown::OnlyNew(Some("This tour is no longer on the site, so it can be published as a new tour or a new chapter.")));
        assert!(p.edit_outcome(&shown).is_none());
        assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none());
        pick_new(&mut p);
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, .. })));
    }

    #[test]
    fn a_recording_saved_for_another_site_address_says_so_and_offers_only_a_new_tour() {
        // The address in Workspace is not the one the recording was saved for: nothing is known
        // about its tour, so the dialog does not claim that it is gone. (The configured site is
        // asked for its tours, for a new chapter: `open_for_edit_elsewhere` loads, this does not.)
        let mut p = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::Because(SAVED_FOR_ANOTHER_ADDRESS));
        let shown = p.shown();
        assert_eq!(shown, Shown::OnlyNew(Some("This recording was saved for another site address, so here it can be published as a new tour or a new chapter.")));
        assert_ne!(SAVED_FOR_ANOTHER_ADDRESS, TOUR_NOT_ON_SITE);
        assert!(p.edit_outcome(&shown).is_none());
        assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none());
        // Even a list that names the tour does not bring Update back.
        *p.edit.as_ref().unwrap().version.lock().unwrap() = Some(Some("0.1.4".into()));
        *p.list.lock().unwrap() = ListState::Loaded(vec![listed_tour("published")]);
        assert_eq!(p.shown(), Shown::OnlyNew(Some(SAVED_FOR_ANOTHER_ADDRESS)));
        // A new tour is still the user's to pick.
        pick_new(&mut p);
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, .. })));
    }

    #[test]
    fn a_tour_renamed_on_the_site_is_named_as_the_site_names_it() {
        // The recording was saved when the tour was "Customer onboarding"; the site calls it otherwise now.
        let renamed = RemoteTour { title: "Onboarding, spring edition".into(), ..listed_tour("published") };
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), renamed]));
        let shown = p.shown();
        assert_eq!(p.tour_title(), "Onboarding, spring edition");
        assert_eq!(replace_hint("Chapter one", &p.tour_title()), "\"Chapter one\" in Onboarding, spring edition. The link stays the same.");
        // Update carries the site's title on: to the result screen, and into the saved recording.
        let Some(PickerOutcome::Update { title, target, before, .. }) = p.edit_outcome(&shown) else { panic!("the button does not update") };
        assert_eq!(title, "Chapter one", "the chapter's title is the recording's own");
        assert_eq!(target, EditTarget { tour_title: "Onboarding, spring edition".into(), ..edit_target() }, "the same tour and chapter, under the site's title");
        let done = PublishDone { finished: Finished { tour_id: TOUR_ID.into(), chapter_id: CHAPTER_ID.into(), steps: 14, outcome: Outcome::Public { url: Some(LINK.into()) } }, kept: Kept::Saved { left_out: vec![], over: None } };
        let screen = ResultDialog::after_update(target.tour_title.clone(), before.clone(), done.clone());
        assert_eq!(result_line(&screen.title, &screen.done, &screen.before, true), "Onboarding, spring edition · 14 steps · public");
        assert!(draw(&mut p, egui::RawInput::default()).is_none());

        // Until the site has said, and when it does not list the tour or gives it no title: the saved one.
        assert_eq!(edit_picker(None, None).tour_title(), "Customer onboarding");
        assert_eq!(edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft")])).tour_title(), "Customer onboarding");
        let blank = RemoteTour { title: "  ".into(), ..listed_tour("draft") };
        assert_eq!(edit_picker(Some(Some("0.1.4")), Some(vec![blank])).tour_title(), "Customer onboarding");
        // A tour that was not renamed is named as before.
        let same = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("published")]));
        assert!(matches!(same.edit_outcome(&same.shown()), Some(PickerOutcome::Update { ref target, .. }) if *target == edit_target()));
    }

    #[test]
    fn the_update_choice_says_when_updating_removes_the_cover_logo_and_only_then() {
        const LINE: &str = "The cover logo could not be opened with this recording, so updating removes it from the tour. Add the logo again in Properties to keep it.";
        let offered = || edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("published")]));
        // The recording lost its logo when it was opened, and Update is offered: the line shows, for a draft too.
        let mut p = offered().with_logo_missing(true);
        assert_eq!(p.logo_line(&p.shown()), Some(LINE));
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
        let draft = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("draft")])).with_logo_missing(true);
        assert_eq!(draft.logo_line(&draft.shown()), Some(LINE));
        // Update can still be pressed: the line warns, it does not refuse.
        assert!(matches!(p.edit_outcome(&p.shown()), Some(PickerOutcome::Update { .. })));
        // A recording that opened whole, or got its logo back: no line.
        let whole = offered();
        assert_eq!(whole.logo_line(&whole.shown()), None);
        assert_eq!(offered().with_logo_missing(false).logo_line(&Shown::Update { public: true }), None);
        // Not while Update is not offered: still asking, the site could not be asked, an older
        // site, a tour that is gone, another address, after an update that cannot be tried again.
        for shown in [Shown::Asking, Shown::Failed("Could not read the workspace.".into()), Shown::OnlyNew(Some(UPDATE_NEEDS_NEWER_SITE)), Shown::OnlyNew(Some(TOUR_NOT_ON_SITE)), Shown::OnlyNew(None)] {
            assert_eq!(logo_warning(&shown, true), None, "{shown:?}");
            assert_eq!(logo_warning(&shown, false), None, "{shown:?}");
        }
        for public in [true, false] {
            assert_eq!(logo_warning(&Shown::Update { public }, true), Some(LINE));
            assert_eq!(logo_warning(&Shown::Update { public }, false), None);
        }
        let elsewhere = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::Because(SAVED_FOR_ANOTHER_ADDRESS)).with_logo_missing(true);
        assert_eq!(elsewhere.logo_line(&elsewhere.shown()), None);
        // The dialog of a new recording has no such choice, and takes no such line.
        let fresh = Picker::new(String::new(), "Chapter one").with_logo_missing(true);
        assert_eq!(fresh.logo_line(&fresh.shown()), None);
        assert!(LINE.ends_with('.') && !LINE.contains('!'));
    }

    #[test]
    fn replace_cannot_be_chosen_while_the_site_is_still_being_asked_but_a_new_tour_can() {
        assert_eq!(update_offer(false, None, None, TOUR_ID), UpdateOffer::Checking);
        // Not even with a list in hand: the version is not known yet.
        assert_eq!(update_offer(false, None, Some(&[listed_tour("published")]), TOUR_ID), UpdateOffer::Checking);
        assert_eq!(update_offer(true, Some("0.1.4"), None, TOUR_ID), UpdateOffer::Checking);
        for mut p in [edit_picker(None, None), edit_picker(Some(Some("0.1.4")), None)] {
            let shown = p.shown();
            assert_eq!(shown, Shown::Asking);
            for picked in [None, Some(EditChoice::Update)] {
                assert_eq!(edit_choice(&shown, picked), None);
            }
            assert_eq!(edit_button(&shown, None, p.mode), "Update tour");
            assert!(p.edit_outcome(&shown).is_none());
            assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none(), "Enter makes nothing while nothing is chosen");
            assert!(matches!(draw(&mut p, key_press(egui::Key::Escape)), Some(PickerOutcome::Cancel)), "it can still be closed");
            // A new tour works while the site is asked: picked, it is the button and Enter.
            pick_new(&mut p);
            assert_eq!(edit_choice(&shown, Some(EditChoice::NewTour)), Some(EditChoice::NewTour));
            assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Upload { target: Target::New, .. })));
            assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, .. })));
        }
        // The site could not be asked: the reason shows beside Retry, Update is not offered,
        // and a new tour is only what the user picks.
        let mut p = edit_picker(None, None);
        *p.list.lock().unwrap() = ListState::Failed("Could not read the workspace: the server could not be reached.".into());
        let shown = p.shown();
        assert_eq!(shown, Shown::Failed("Could not read the workspace: the server could not be reached.".into()));
        assert_eq!(edit_choice(&shown, None), None);
        assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none());
        assert_eq!(edit_choice(&shown, Some(EditChoice::NewTour)), Some(EditChoice::NewTour));
    }

    #[test]
    fn a_draft_tour_is_updated_as_a_draft_and_the_hint_does_not_promise_a_public_page() {
        assert_eq!(update_offer(true, Some("0.1.4"), Some(&[listed_tour("draft")]), TOUR_ID), UpdateOffer::Offered { public: false });
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("draft")]));
        let shown = p.shown();
        assert_eq!(shown, Shown::Update { public: false });
        assert!(!replace_hint("Chapter one", "Customer onboarding").contains("public"));
        // The button is the same, and the result screen is told the tour was not public.
        assert_eq!(edit_button(&shown, edit_choice(&shown, None), p.mode), "Update tour");
        assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Update { before: Before { public: false, link: None, steps: Some(14) }, .. })));
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
    }

    #[test]
    fn enter_updates_and_escape_cancels() {
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("published")]));
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Update { ref target, .. }) if *target == edit_target()));
        assert!(matches!(draw(&mut p, key_press(egui::Key::Escape)), Some(PickerOutcome::Cancel)));
        // With "Publish as a new tour" picked, Enter is that choice's button.
        pick_new(&mut p);
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, mode: Mode::PublishNow, .. })));
        // An upload that could not start keeps the dialog, with the reason, and both choices.
        p.refuse("Wait for the running export to finish, then upload.".into());
        assert_eq!(p.shown(), Shown::Update { public: true });
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
    }

    #[test]
    fn a_failed_update_brings_the_dialog_back_with_the_reason_and_a_new_tour_still_offered() {
        // Pressing Update again cannot work: only a new tour is offered, and the site is not asked again.
        let again_is_pointless = [
            "Could not start the upload: that tour no longer exists.",
            "Could not start the upload: that chapter is no longer part of the tour.",
            "Could not start the upload: the site needs an update to version 0.1.4 or newer.",
        ];
        for error in again_is_pointless {
            assert!(!update_can_be_tried_again(error), "{error}");
            let mut p = Picker::after_failed_update(String::new(), "Chapter one".into(), edit_target(), error.into());
            assert_eq!(p.refused.as_deref(), Some(error));
            let shown = p.shown();
            assert_eq!(shown, Shown::OnlyNew(None), "the sentence already says why");
            assert!(p.edit_outcome(&shown).is_none());
            assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none());
            pick_new(&mut p);
            assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { target: Target::New, .. })), "{error}");
        }
        // Anything else may work the next time: Update stays, once the site has answered.
        for error in [
            "Could not finish the upload: the chapter was changed by another upload meanwhile. Update again.",
            "Could not start the upload: the chapter was changed by another upload meanwhile. Update again.",
            "Could not send step 3: the server could not be reached.",
        ] {
            assert!(update_can_be_tried_again(error), "{error}");
        }
        // Changed before the upload started: Update is offered again, as for a change before the commit.
        let mut p = edit_picker(Some(Some("0.1.55")), Some(vec![listed_tour("published")]));
        p.refuse("Could not start the upload: the chapter was changed by another upload meanwhile. Update again.".into());
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Update { .. })));
        // (What that dialog shows is `edit_picker`'s: opening it for real would ask a site.)
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("published")]));
        p.refuse("Could not finish the upload: the chapter was changed by another upload meanwhile. Update again.".into());
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Update { .. })));
        pick_new(&mut p);
        assert!(matches!(p.edit_outcome(&p.shown()), Some(PickerOutcome::Upload { target: Target::New, .. })));
    }

    const FULL: &str = "The tour was not uploaded. This tour needs 310 MB, and your workspace has 120 MB left of its 5.0 GB. Delete tours you no longer need, or ask for more room, and publish again. Tours that are already online are not affected.";

    #[test]
    fn a_full_workspace_is_shown_as_a_heading_the_sentence_and_a_small_line() {
        assert_eq!(
            refusal_parts(FULL),
            Refusal {
                heading: Some("The tour was not uploaded"),
                body: "This tour needs 310 MB, and your workspace has 120 MB left of its 5.0 GB. Delete tours you no longer need, or ask for more room, and publish again.",
                note: Some("Tours that are already online are not affected."),
            }
        );
        // Every other reason is one sentence, as it is.
        for why in ["Wait for the running export to finish, then upload.", "Could not start the upload: the server is busy (HTTP 429). Try again later.", ""] {
            assert_eq!(refusal_parts(why), Refusal { heading: None, body: why, note: None });
        }
    }

    #[test]
    fn after_a_full_workspace_the_dialog_is_back_with_the_message_and_update_still_there() {
        // Making room is the user's to do; after that the same update can work, so it stays offered.
        assert!(update_can_be_tried_again(FULL));
        let mut p = edit_picker(Some(Some("0.1.8")), Some(vec![listed_tour("published")]));
        p.refuse(FULL.into());
        assert_eq!(p.shown(), Shown::Update { public: true });
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Update { .. })));
        // The dialog for a new tour draws it too.
        let mut p = Picker::new(String::new(), "Demo");
        p.refuse(FULL.into());
        assert!(draw(&mut p, egui::RawInput::default()).is_none());
    }

    /// What a main-button press gave, in short.
    fn pressed(p: &mut Picker) -> String {
        match draw(p, key_press(egui::Key::Enter)) {
            Some(PickerOutcome::Upload { title, target, mode, .. }) => format!("upload {title:?} {target:?} {mode:?}"),
            Some(PickerOutcome::Update { target, .. }) => format!("update {}", target.chapter_id),
            Some(PickerOutcome::Cancel) => "cancel".into(),
            None => "nothing".into(),
        }
    }

    fn never(_: String) -> Option<Picker> {
        panic!("no other dialog is made")
    }

    #[test]
    fn after_a_full_workspace_the_dialog_comes_back_as_the_user_left_it() {
        // From an editor opened through Edit, "Publish as a new tour" with a typed title, as a draft.
        let mut p = edit_picker(Some(Some("0.1.8")), Some(vec![listed_tour("published")]));
        pick_new(&mut p);
        p.title = "A tour of its own".into();
        p.mode = Mode::Draft;
        let asked = pressed(&mut p);
        assert_eq!(asked, r#"upload "A tour of its own" New Draft"#);
        let mut back = dialog_after_refusal(Some(p), FULL.into(), false, never).expect("the dialog comes back");
        assert_eq!(back.refused.as_deref(), Some(FULL));
        assert_eq!(pressed(&mut back), asked, "never an update of the tour the recording was saved for");

        // A new chapter of a listed tour, published now.
        let mut p = Picker::new(String::new(), "Chapter two");
        *p.list.lock().unwrap() = ListState::Loaded(vec![listed_tour("draft")]);
        p.choice = Choice::Tour(TOUR_ID.into());
        let asked = pressed(&mut p);
        assert_eq!(asked, format!(r#"upload "Chapter two" Chapter("{TOUR_ID}") PublishNow"#));
        let mut back = dialog_after_refusal(Some(p), FULL.into(), false, never).unwrap();
        assert_eq!(back.refused.as_deref(), Some(FULL));
        assert_eq!(pressed(&mut back), asked);

        // A new tour with a typed title.
        let mut p = Picker::new(String::new(), "Demo");
        p.title = "Typed".into();
        let mut back = dialog_after_refusal(Some(p), FULL.into(), false, never).unwrap();
        assert_eq!(pressed(&mut back), r#"upload "Typed" New PublishNow"#);

        // An update: Update is still the choice, in the dialog that was left.
        let p = edit_picker(Some(Some("0.1.8")), Some(vec![listed_tour("published")]));
        let mut back = dialog_after_refusal(Some(p), FULL.into(), true, never).unwrap();
        assert_eq!(back.shown(), Shown::Update { public: true });
        assert_eq!(back.refused.as_deref(), Some(FULL));
        assert_eq!(pressed(&mut back), format!("update {CHAPTER_ID}"));
    }

    #[test]
    fn any_other_ending_brings_back_what_it_did_before() {
        let left = || Some(edit_picker(Some(Some("0.1.8")), Some(vec![listed_tour("published")])));
        // A failed update gets the dialog made for it, with the reason.
        let gone = "Could not start the upload: that tour no longer exists.";
        let made = dialog_after_refusal(left(), gone.into(), true, |e| {
            assert_eq!(e, gone);
            let mut p = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::Said);
            p.refuse(e);
            Some(p)
        })
        .unwrap();
        assert_eq!(made.shown(), Shown::OnlyNew(None));
        // A failed publish of a new tour or chapter says so in the status bar only.
        assert!(dialog_after_refusal(left(), "Could not send step 3: the server could not be reached.".into(), false, never).is_none());
        // A cancel is the user's own doing.
        assert!(dialog_after_refusal(left(), publish::CANCELLED.into(), true, never).is_none());
        assert!(dialog_after_refusal(left(), publish::CANCELLED.into(), false, never).is_none());
        // No dialog was left (the publish was not started from one): a full workspace on an
        // update still gets the update's dialog, and otherwise there is none to bring back.
        assert!(dialog_after_refusal(None, FULL.into(), true, |_| left()).is_some());
        assert!(dialog_after_refusal(None, FULL.into(), false, never).is_none());
    }

    // ---- Three choices: replace this chapter, a new chapter, a new tour ----

    /// The texts a frame drew, top to bottom, among `wanted`.
    fn drawn_in_order(out: &egui::FullOutput, wanted: &[&str]) -> Vec<String> {
        let mut found: Vec<(f32, String)> = wanted.iter().filter_map(|w| crate::share_ui::tests::text_rect(out, w).map(|r| (r.top(), w.to_string()))).collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, t)| t).collect()
    }

    /// What the dialog draws once it has settled: a few frames in one context.
    fn drawn(p: &mut Picker) -> egui::FullOutput {
        let ctx = crate::theme::test_context();
        let mut last = None;
        for _ in 0..4 {
            last = Some(crate::share_ui::tests::frame_with(&ctx, vec![], 0.05, &mut |c| {
                p.show(c);
            }));
        }
        last.unwrap()
    }

    #[test]
    fn an_editor_with_a_chapter_to_replace_offers_three_choices_under_publish_now_with_replace_first() {
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), listed_tour("published")]));
        let out = drawn(&mut p);
        let hint = "\"Chapter one\" in Customer onboarding. The link stays the same.";
        let order = drawn_in_order(&out, &[Mode::PublishNow.label(), Mode::Draft.label(), "Replace this chapter", hint, "Add as a new chapter to", "Another", "Customer onboarding", "New tour", "Update tour"]);
        assert_eq!(order, [Mode::PublishNow.label(), Mode::Draft.label(), "Replace this chapter", hint, "Add as a new chapter to", "Another", "Customer onboarding", "New tour", "Update tour"]);
        // Replace is chosen and the button says "Update tour"; Publish now or a draft does not change what it does.
        assert_eq!(p.edit_choice_now(&p.shown()), Some(EditChoice::Update));
        for mode in Mode::ALL {
            p.mode = mode;
            assert!(matches!(p.edit_outcome(&p.shown()), Some(PickerOutcome::Update { ref target, .. }) if *target == edit_target()));
        }
    }

    #[test]
    fn a_new_chapter_goes_into_the_editors_own_tour_unless_another_is_picked() {
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), listed_tour("published")]));
        p.edit_pick(EditChoice::Chapter);
        let shown = p.shown();
        assert_eq!(p.edit_choice_now(&shown), Some(EditChoice::Chapter));
        assert_eq!(p.chapter_tour().as_deref(), Some(TOUR_ID), "the editor's own tour is picked");
        // The button is the one of a new chapter, and Enter presses it.
        assert_eq!(edit_button(&shown, Some(EditChoice::Chapter), Mode::PublishNow), "Publish");
        assert_eq!(pressed(&mut p), format!(r#"upload "Chapter one" Chapter("{TOUR_ID}") PublishNow"#));
        let Some(PickerOutcome::Upload { tour_title, before, .. }) = p.edit_outcome(&shown) else { panic!("no upload") };
        assert_eq!((tour_title.as_str(), before), ("Customer onboarding", Before::of(&listed_tour("published"))));
        // A tour that is published already: who can view is changed in the dashboard.
        assert_eq!(p.who_shown(&shown), WhoShown::Dashboard);
        // Another tour of the list, picked by its row: a new chapter of it, as a draft too.
        p.pick_chapter_tour("t1".into());
        p.mode = Mode::Draft;
        assert_eq!(pressed(&mut p), r#"upload "Chapter one" Chapter("t1") Draft"#);
        // A draft never published, published now: who can view is the user's to choose.
        p.mode = Mode::PublishNow;
        assert_eq!(p.who_shown(&p.shown()), WhoShown::Choice);
        // A new tour, with its own title.
        p.edit_pick(EditChoice::NewTour);
        p.title = "A tour of its own".into();
        assert_eq!(pressed(&mut p), r#"upload "A tour of its own" New PublishNow"#);
        // And back to Replace.
        p.edit_pick(EditChoice::Update);
        assert_eq!(pressed(&mut p), format!("update {CHAPTER_ID}"));
    }

    #[test]
    fn a_click_on_a_tour_row_chooses_a_new_chapter_of_it() {
        use crate::share_ui::tests::{click_events, frame_with, text_rect};
        let ctx = crate::theme::test_context();
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), listed_tour("published")]));
        for _ in 0..3 {
            frame_with(&ctx, vec![], 0.05, &mut |c| assert!(p.show(c).is_none()));
        }
        let out = frame_with(&ctx, vec![], 0.05, &mut |c| assert!(p.show(c).is_none()));
        let at = text_rect(&out, "Another").expect("the row is drawn").center();
        for events in click_events(at) {
            frame_with(&ctx, events, 0.05, &mut |c| assert!(p.show(c).is_none()));
        }
        assert_eq!(p.edit_choice_now(&p.shown()), Some(EditChoice::Chapter));
        assert_eq!(pressed(&mut p), r#"upload "Chapter one" Chapter("t1") PublishNow"#);
        // A click on "New tour" chooses it.
        for _ in 0..3 {
            frame_with(&ctx, vec![], 0.05, &mut |c| assert!(p.show(c).is_none()));
        }
        let out = frame_with(&ctx, vec![], 0.05, &mut |c| assert!(p.show(c).is_none()));
        let at = text_rect(&out, NEW_TOUR_LABEL).unwrap().center();
        for events in click_events(at) {
            frame_with(&ctx, events, 0.05, &mut |c| assert!(p.show(c).is_none()));
        }
        assert_eq!(p.edit_choice_now(&p.shown()), Some(EditChoice::NewTour));
    }

    #[test]
    fn when_replace_cannot_be_offered_the_dialog_says_why_and_a_new_chapter_and_a_new_tour_still_work() {
        let others = vec![tour("Another", 1, 3, "draft"), listed_tour("published")];
        let cases: Vec<(Picker, Shown)> = vec![
            (edit_picker(Some(Some("0.1.3")), Some(others.clone())), Shown::OnlyNew(Some(UPDATE_NEEDS_NEWER_SITE))),
            (Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::Because(SAVED_FOR_ANOTHER_ADDRESS)), Shown::OnlyNew(Some(SAVED_FOR_ANOTHER_ADDRESS))),
            (Picker::after_failed_update(String::new(), "Chapter one".into(), edit_target(), "Could not start the upload: that chapter is no longer part of the tour.".into()), Shown::OnlyNew(None)),
        ];
        for (mut p, want) in cases {
            if !matches!(*p.list.lock().unwrap(), ListState::Loaded(_)) {
                *p.list.lock().unwrap() = ListState::Loaded(others.clone());
            }
            assert_eq!(p.shown(), want);
            // The reason is drawn, and nothing is chosen until the user picks: Enter makes nothing.
            let out = drawn(&mut p);
            if let Shown::OnlyNew(Some(why)) = want {
                assert!(crate::share_ui::tests::text_rect(&out, why).is_some(), "{why}");
            }
            assert!(crate::share_ui::tests::text_rect(&out, REPLACE_LABEL).is_none(), "Replace is not offered: {want:?}");
            assert_eq!(pressed(&mut p), "nothing");
            p.edit_pick(EditChoice::Chapter);
            assert_eq!(pressed(&mut p), format!(r#"upload "Chapter one" Chapter("{TOUR_ID}") PublishNow"#), "{want:?}");
            p.edit_pick(EditChoice::NewTour);
            assert_eq!(pressed(&mut p), r#"upload "Chapter one" New PublishNow"#, "{want:?}");
        }
        // Still asking: a new tour works; a new chapter needs the list first.
        let mut p = edit_picker(None, None);
        p.edit_pick(EditChoice::Chapter);
        assert_eq!(pressed(&mut p), "nothing", "no list yet");
        p.edit_pick(EditChoice::NewTour);
        assert_eq!(pressed(&mut p), r#"upload "Chapter one" New PublishNow"#);
    }

    #[test]
    fn a_remembered_tour_that_is_gone_from_the_site_falls_back_without_losing_the_choice_or_the_title() {
        // The editor uploaded this chapter earlier; the tour has since been deleted on the site.
        let mut p = edit_picker(Some(Some("0.1.8")), Some(vec![tour("Another", 1, 3, "draft")]));
        assert_eq!(p.shown(), Shown::OnlyNew(Some("This tour is no longer on the site, so it can be published as a new tour or a new chapter.")));
        assert_eq!(p.edit_outcome(&p.shown()).map(|_| ()), None);
        // Its own tour is not in the list, so a new chapter waits for a tour to be picked.
        p.edit_pick(EditChoice::Chapter);
        assert_eq!(p.chapter_tour(), None);
        assert_eq!(pressed(&mut p), "nothing");
        p.pick_chapter_tour("t1".into());
        assert_eq!(pressed(&mut p), r#"upload "Chapter one" Chapter("t1") PublishNow"#);
        // A title typed for a new tour stays while the user goes back and forth.
        p.edit_pick(EditChoice::NewTour);
        p.title = "Typed".into();
        p.edit_pick(EditChoice::Chapter);
        p.edit_pick(EditChoice::NewTour);
        assert_eq!(pressed(&mut p), r#"upload "Typed" New PublishNow"#);
        // A chapter removed or changed on the site meanwhile: the site's sentences come back as
        // before, the second offers Replace again.
        assert!(!update_can_be_tried_again("Could not start the upload: that chapter is no longer part of the tour."));
        assert!(update_can_be_tried_again("Could not finish the upload: the chapter was changed by another upload meanwhile. Update again."));
        let mut again = edit_picker(Some(Some("0.1.8")), Some(vec![listed_tour("published")]));
        again.refuse("Could not finish the upload: the chapter was changed by another upload meanwhile. Update again.".into());
        assert_eq!(pressed(&mut again), format!("update {CHAPTER_ID}"));
    }

    #[test]
    fn a_new_chapter_of_a_tour_whose_restricted_publish_did_not_finish_asks_on_the_button() {
        let id = "tour_9a9a9a9a9a9a9a9a9a9a0003";
        note_unfinished_restriction(id);
        let draft = RemoteTour { id: id.into(), ..tour("Half done", 1, 3, "draft") };
        let mut p = edit_picker(Some(Some("0.1.8")), Some(vec![draft, listed_tour("published")]));
        p.pick_chapter_tour(id.into());
        assert_eq!((p.who_shown(&p.shown()), p.who.chosen()), (WhoShown::Choice, who::Choice::Anyone));
        assert!(p.opens_remembered());
        assert_eq!(p.main_label(), who::CONFIRM_PUBLISH);
        assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none(), "Enter does not stand for that button");
        // Replace never asks: it publishes only a tour that is public already.
        p.edit_pick(EditChoice::Update);
        assert!(!p.opens_remembered());
        settle_restriction(id);
    }

    // ---- Review fixes: keyboard, what Replace does, the reasons, the list's states ----

    /// Frames of `p` in one context with `events` each, after it has settled.
    fn frames_of(p: &mut Picker, ctx: &egui::Context, events: Vec<Vec<egui::Event>>) -> (Vec<PickerOutcome>, egui::FullOutput) {
        let mut outcomes = Vec::new();
        let mut last = None;
        for _ in 0..3 {
            last = Some(crate::share_ui::tests::frame_with(ctx, vec![], 0.05, &mut |c| outcomes.extend(p.show(c))));
        }
        for ev in events {
            last = Some(crate::share_ui::tests::frame_with(ctx, ev, 0.05, &mut |c| outcomes.extend(p.show(c))));
        }
        (outcomes, last.unwrap())
    }

    #[test]
    fn tab_through_the_dialog_never_changes_replace_and_enter_still_replaces() {
        use crate::share_ui::tests::key_event;
        let ctx = crate::theme::test_context();
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![tour("Another", 1, 3, "draft"), listed_tour("published")]));
        let tabs: Vec<Vec<egui::Event>> = (0..20).map(|_| vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]).collect();
        let (outcomes, _) = frames_of(&mut p, &ctx, tabs);
        assert!(outcomes.is_empty());
        assert_eq!(p.edit_choice_now(&p.shown()), Some(EditChoice::Update), "focus alone never picks a choice");
        // Typing goes nowhere while "New tour" is not chosen: its title field is disabled.
        let (outcomes, _) = frames_of(&mut p, &ctx, vec![vec![egui::Event::Text("x".into())]]);
        assert!(outcomes.is_empty());
        assert_eq!(p.title, "Chapter one");
        let (outcomes, _) = frames_of(&mut p, &ctx, vec![vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]]);
        assert!(matches!(outcomes.as_slice(), [PickerOutcome::Update { target, .. }] if *target == edit_target()), "Enter replaces the chapter");
    }

    #[test]
    fn while_replace_is_chosen_no_mode_is_selected_and_a_line_says_what_happens() {
        assert_eq!(REPLACE_PUBLIC, "The public page changes when the update is done.");
        assert_eq!(REPLACE_DRAFT, "The tour stays a draft.");
        let ctx = crate::theme::test_context();
        // A public tour, after the user picked "Upload draft": the public page still changes.
        let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour("published")]));
        p.edit_pick(EditChoice::NewTour);
        p.mode = Mode::Draft;
        p.edit_pick(EditChoice::Update);
        let (_, out) = frames_of(&mut p, &ctx, vec![]);
        assert!(crate::share_ui::tests::text_rect(&out, "The public page changes when the update is done.").is_some());
        assert!(crate::share_ui::tests::text_rect(&out, "The tour stays a draft.").is_none());
        assert_eq!(selected_modes(&out), 0, "neither Publish now nor a draft looks chosen");
        // Back to a new tour: the mode the user picked is there again.
        p.edit_pick(EditChoice::NewTour);
        let (_, out) = frames_of(&mut p, &ctx, vec![]);
        assert_eq!(selected_modes(&out), 1);
        assert_eq!(p.mode, Mode::Draft);
        // A draft tour, or one not published: it stays a draft.
        for status in ["draft", "unpublished"] {
            let mut p = edit_picker(Some(Some("0.1.4")), Some(vec![listed_tour(status)]));
            let (_, out) = frames_of(&mut p, &ctx, vec![]);
            assert!(crate::share_ui::tests::text_rect(&out, "The tour stays a draft.").is_some(), "{status}");
            assert!(crate::share_ui::tests::text_rect(&out, "The public page changes when the update is done.").is_none(), "{status}");
        }
    }

    /// How many radio buttons of the two modes are drawn selected: the filled dot inside a radio
    /// (a small filled circle) on the row of each mode's label.
    fn selected_modes(out: &egui::FullOutput) -> usize {
        let shapes = crate::share_ui::tests::shapes_of(out);
        [Mode::PublishNow.label(), Mode::Draft.label()]
            .iter()
            .filter(|label| {
                let row = crate::share_ui::tests::text_rect(out, label).unwrap();
                shapes.iter().any(|s| matches!(s, egui::Shape::Circle(c) if c.radius < 4.0 && c.fill.a() > 0 && (c.center.y - row.center().y).abs() < 6.0 && c.center.x < row.left()))
            })
            .count()
    }

    #[test]
    fn the_reasons_say_that_a_new_tour_or_a_new_chapter_is_still_possible() {
        assert_eq!(TOUR_NOT_ON_SITE, "This tour is no longer on the site, so it can be published as a new tour or a new chapter.");
        assert_eq!(SAVED_FOR_ANOTHER_ADDRESS, "This recording was saved for another site address, so here it can be published as a new tour or a new chapter.");
        assert_eq!(CHAPTER_NOT_ON_SITE, "This chapter is no longer on the site, so it can be published as a new tour or a new chapter.");
        let mut gone = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), Block::Because(CHAPTER_NOT_ON_SITE));
        *gone.list.lock().unwrap() = ListState::Loaded(vec![listed_tour("published")]);
        *gone.edit.as_ref().unwrap().version.lock().unwrap() = Some(Some("0.1.4".into()));
        assert_eq!(gone.shown(), Shown::OnlyNew(Some("This chapter is no longer on the site, so it can be published as a new tour or a new chapter.")));
        // Its tour is still picked for a new chapter.
        gone.edit_pick(EditChoice::Chapter);
        assert_eq!(pressed(&mut gone), format!(r#"upload "Chapter one" Chapter("{TOUR_ID}") PublishNow"#));
    }

    #[test]
    fn the_tour_list_of_a_dialog_without_replace_shows_its_loading_its_error_and_retry() {
        let ctx = crate::theme::test_context();
        for block in [Block::Because(SAVED_FOR_ANOTHER_ADDRESS), Block::Said] {
            let mut p = Picker::new_for_edit(String::new(), "Chapter one", edit_target(), block);
            // Loading: the spinner's words, and the next frame is asked for.
            let (_, out) = frames_of(&mut p, &ctx, vec![]);
            assert!(crate::share_ui::tests::text_rect(&out, "Loading tours…").is_some(), "{block:?}");
            assert!(crate::share_ui::tests::repaint_delay(&out) <= Duration::from_millis(100), "{block:?}");
            // A token that cannot be used here: its reason, with Retry.
            let why = format!("The saved token belongs to tours.example.com, so it is not sent to this address. {FIX_ON_WORKSPACE}");
            *p.list.lock().unwrap() = ListState::Failed(why.clone());
            let (_, out) = frames_of(&mut p, &ctx, vec![]);
            assert!(crate::share_ui::tests::text_rect(&out, &why).is_some(), "{block:?}");
            assert!(crate::share_ui::tests::text_rect(&out, "Retry").is_some(), "{block:?}");
        }
    }

    // ---- The result screen after an update ----

    /// What the tour was when Update was pressed: public, 14 steps in two chapters, with its link.
    fn was_public() -> Before {
        Before { public: true, link: Some(LINK.into()), steps: Some(14) }
    }

    fn updated(steps: usize, outcome: Outcome) -> ResultDialog {
        ResultDialog::after_update("Customer onboarding".into(), was_public(), done(steps, outcome))
    }

    #[test]
    fn the_result_screen_says_tour_updated_with_the_same_link() {
        // Published: the site's own count of the tour, and the tour's link, which is the same one.
        let public = Outcome::Public { url: Some(LINK.into()) };
        assert_eq!(result_heading(&public, true), "Tour updated");
        assert_eq!(result_line("Customer onboarding", &finished(14, public.clone()), &was_public(), true), "Customer onboarding · 14 steps · public");
        assert_eq!(result_note(&public, &was_public(), true), None);
        assert_eq!(result_status(&finished(14, public.clone()), &was_public(), true), "Tour updated: 14 steps");
        assert_eq!(result_status(&finished(1, public.clone()), &was_public(), true), "Tour updated: 1 step");
        let screen = updated(14, public.clone());
        assert_eq!(screen.url(), Some(LINK));
        assert!(!screen.link_is_older() && !screen.can_retry());
        // The site gave no link this time: the one the tour had is still its link.
        assert_eq!(updated(14, Outcome::Public { url: None }).url(), Some(LINK));
        assert_eq!(result_note(&Outcome::Public { url: None }, &was_public(), true), None);

        // A tour that is a draft stays one.
        let draft = Before { public: false, link: None, steps: Some(14) };
        assert_eq!(result_heading(&Outcome::Draft, true), "Draft updated");
        assert_eq!(result_line("Customer onboarding", &finished(14, Outcome::Draft), &draft, true), "Customer onboarding · this chapter: 14 steps · not public");
        assert_eq!(result_note(&Outcome::Draft, &draft, true), None);
        assert_eq!(result_link(&Outcome::Draft, &draft), None);
        assert_eq!(result_status(&finished(14, Outcome::Draft), &draft, true), "Draft updated: 14 steps");
        // The site says draft although the list said public a moment ago: the site is believed.
        assert_eq!(result_line("T", &finished(3, Outcome::Draft), &was_public(), true), "T · this chapter: 3 steps · not public");

        // Every case draws, and the words of a new upload are untouched.
        let ctx = crate::theme::test_context();
        for outcome in [public.clone(), Outcome::Public { url: None }, Outcome::Draft, failed(), cancelled(), Outcome::Held] {
            for before in [was_public(), draft.clone()] {
                let mut d = ResultDialog::after_update("Demo".into(), before, done(2, outcome.clone()));
                let mut out = None;
                ctx.run_ui(egui::RawInput::default(), |ui| out = d.show(ui.ctx())).textures_delta.clear();
                assert_eq!(out, None);
            }
        }
        assert_eq!(result_heading(&public, false), "Tour published");
        assert_eq!(result_status(&finished(14, public), &was_public(), false), "Tour published: 14 steps");
    }

    #[test]
    fn an_update_whose_publish_failed_says_the_public_page_shows_the_previous_version_and_offers_try_again() {
        assert_eq!(result_heading(&failed(), true), "Update uploaded");
        assert_eq!(result_heading(&cancelled(), true), "Update uploaded");
        assert_eq!(
            result_note(&failed(), &was_public(), true),
            Some(("Could not publish the tour: the server is busy (HTTP 429). Try again later. The update is uploaded, but the public page still shows the previous version.".to_string(), true))
        );
        assert_eq!(result_note(&cancelled(), &was_public(), true), Some(("Publishing was cancelled. The update is uploaded, but the public page still shows the previous version.".to_string(), false)));
        for outcome in [failed(), cancelled()] {
            assert_eq!(result_line("Customer onboarding", &finished(3, outcome.clone()), &was_public(), true), "Customer onboarding · this chapter: 3 steps · the public version is unchanged");
            let status = result_status(&finished(3, outcome.clone()), &was_public(), true);
            assert_eq!(status, "Update uploaded: the public page still shows the previous version");
            assert!(!status.contains("https://"));
            // The tour is public all along: its link is offered, marked as the version before.
            let screen = updated(3, outcome);
            assert_eq!(screen.url(), Some(LINK));
            assert!(screen.link_is_older());
        }
        // "Try again" is offered after a failure only, and it names the chapter: it publishes,
        // and neither uploads nor saves again.
        assert!(updated(3, failed()).can_retry());
        assert!(!updated(3, cancelled()).can_retry());
        let mut screen = Some(updated(3, failed()));
        assert_eq!(take_retry(&mut screen, true), None, "not while another job runs");
        let retry = take_retry(&mut screen, false).unwrap();
        assert_eq!(retry, Retry { title: "Customer onboarding".into(), before: was_public(), tour_id: TOUR_ID.into(), chapter_id: CHAPTER_ID.into(), steps: 3, kept: Kept::Saved { left_out: vec![], over: None }, update: true });
        // A retry of a new upload is not one of an update.
        let mut screen = Some(ResultDialog::new("Demo".into(), was_public(), done(2, failed())));
        assert!(!take_retry(&mut screen, false).unwrap().update);
    }

    #[test]
    fn an_update_held_back_for_other_unpublished_changes_says_so() {
        let held = Outcome::Held;
        assert_eq!(result_heading(&held, true), "Update uploaded");
        assert_eq!(
            result_note(&held, &was_public(), true),
            Some(("This tour has other changes that were never published, so the update was uploaded without publishing. Publish the changes from the Tours page when all of it is ready.".to_string(), false))
        );
        assert_eq!(result_line("Customer onboarding", &finished(3, held.clone()), &was_public(), true), "Customer onboarding · this chapter: 3 steps · the public version is unchanged");
        assert_eq!(result_status(&finished(3, held.clone()), &was_public(), true), "Update uploaded: the public page still shows the previous version");
        // Publishing from here would publish the other changes too: no "Try again".
        let screen = updated(3, held.clone());
        assert!(!screen.can_retry());
        let mut screen = Some(screen);
        assert_eq!(take_retry(&mut screen, false), None);
        // The public version is still there, under the link it had.
        let screen = screen.unwrap();
        assert_eq!(screen.url(), Some(LINK));
        assert!(screen.link_is_older());
        assert_eq!(result_link(&held, &Before { public: false, link: Some(LINK.into()), steps: None }), None);
        // Only an update is ever held back; should it come up for another upload, nothing false is said.
        assert_eq!(result_heading(&held, false), "Draft uploaded");
        assert_eq!(result_note(&held, &was_public(), false), None);
        assert_eq!(result_status(&finished(2, held), &was_public(), false), "Tour uploaded as a draft: 16 steps; the public version is unchanged");
    }

    #[test]
    fn the_step_count_after_an_update_is_never_the_old_count_plus_the_new() {
        // The tour had 14 steps; the replaced chapter now has 3.
        for outcome in [Outcome::Draft, failed(), cancelled(), Outcome::Held] {
            assert_eq!(result_steps(&finished(3, outcome.clone()), &was_public(), true), "this chapter: 3 steps", "{outcome:?}");
            assert_eq!(result_steps(&finished(1, outcome.clone()), &Before::default(), true), "this chapter: 1 step", "{outcome:?}");
            let status = result_status(&finished(3, outcome.clone()), &was_public(), true);
            assert!(!status.contains("17") && !result_line("T", &finished(3, outcome), &was_public(), true).contains("17"), "{status}");
        }
        // After a publish the site counts the tour itself.
        assert_eq!(result_steps(&finished(12, Outcome::Public { url: None }), &was_public(), true), "12 steps");
        // A new chapter still adds up, as before.
        assert_eq!(result_steps(&finished(3, Outcome::Draft), &was_public(), false), "17 steps");
    }

    #[test]
    fn after_an_update_a_recording_that_could_not_be_saved_is_said_to_no_longer_match() {
        let failed_save = Kept::Failed("the project file could not be written.".into());
        assert_eq!(
            kept_note(&failed_save, true).as_deref(),
            Some("The changes were uploaded, but the recording saved on this computer could not be updated, so it no longer matches the tour: the project file could not be written.")
        );
        // The same reason after a first upload keeps its own sentence.
        assert_eq!(kept_note(&failed_save, false).as_deref(), Some("The recording could not be saved on this computer, so it can't be edited later: the project file could not be written."));
        assert_eq!(kept_note(&Kept::Saved { left_out: vec![], over: None }, true), None);
        assert_eq!(kept_note(&Kept::Saved { left_out: vec!["a pasted picture".into()], over: None }, true).as_deref(), Some("The recording was saved for later editing, but without a pasted picture."));
        // The screen shows it, whatever became of the publish, and the upload is reported as it went.
        for outcome in [Outcome::Public { url: Some(LINK.into()) }, Outcome::Draft, Outcome::Held, failed()] {
            let screen = ResultDialog::after_update("Demo".into(), was_public(), PublishDone { finished: finished(3, outcome.clone()), kept: failed_save.clone() });
            assert!(screen.kept_line().is_some_and(|l| l.starts_with(UPDATE_NOT_SAVED)), "{outcome:?}");
            assert_eq!(result_heading(&screen.done.outcome, true), result_heading(&outcome, true));
        }
        // "Try again" says it again: nothing is saved by a retry.
        let mut screen = Some(ResultDialog::after_update("Demo".into(), was_public(), PublishDone { finished: finished(3, failed()), kept: failed_save.clone() }));
        assert_eq!(take_retry(&mut screen, false).map(|r| (r.kept, r.update)), Some((failed_save, true)));
    }

    // ---- Who can view, when a tour is first published ----

    fn restricted_picker() -> Picker {
        let mut p = Picker::new(String::new(), "Demo");
        *p.site.lock().unwrap() = who::Site::Takes;
        p.sync_site();
        p
    }

    #[test]
    fn the_choice_shows_only_for_a_tour_published_now_for_the_first_time() {
        let mut p = restricted_picker();
        let mut public = tour("Customer onboarding", 3, 14, "published");
        public.id = "tour_bbbbbbbbbbbbbbbbbbbbbbbb".into();
        *p.list.lock().unwrap() = ListState::Loaded(vec![tour("Draft one", 1, 2, "draft"), public]);
        let shown = |p: &Picker| p.who_shown(&Shown::OnlyNew(None));
        assert_eq!(shown(&p), WhoShown::Choice, "a new tour");
        p.choice = Choice::Tour("t1".into());
        assert_eq!(shown(&p), WhoShown::Choice, "a draft the app knows of no publish of");
        p.choice = Choice::Tour("tour_bbbbbbbbbbbbbbbbbbbbbbbb".into());
        assert_eq!(shown(&p), WhoShown::Dashboard, "a tour that is published");
        p.mode = Mode::Draft;
        assert_eq!(shown(&p), WhoShown::Nothing, "a draft upload publishes nothing");
        p.choice = Choice::New;
        assert_eq!(shown(&p), WhoShown::Nothing);
        // A published tour's choice is never sent, whatever was picked before.
        p.mode = Mode::PublishNow;
        p.who.choose(who::Choice::OnlyMe);
        p.choice = Choice::Tour("tour_bbbbbbbbbbbbbbbbbbbbbbbb".into());
        assert!(matches!(p.upload(), PickerOutcome::Upload { access: Access::Public, .. }));
        assert_eq!(who::CHANGE_IN_DASHBOARD, "This tour is already published, so who can view is changed in the dashboard.");
    }

    #[test]
    fn a_new_tour_published_now_carries_the_choice_and_waits_for_addresses() {
        let mut p = restricted_picker();
        assert!(matches!(p.upload(), PickerOutcome::Upload { access: Access::Public, .. }), "anyone with the link by default");
        p.who.choose(who::Choice::People);
        assert!(!p.can_upload(), "no address yet");
        p.who.addresses = "a@example.com\nnope".into();
        assert!(!p.can_upload());
        p.who.addresses = "a@example.com".into();
        assert!(p.can_upload());
        assert!(matches!(p.upload(), PickerOutcome::Upload { access: Access::People(_), mode: Mode::PublishNow, .. }));
        p.who.choose(who::Choice::OnlyMe);
        assert!(matches!(p.upload(), PickerOutcome::Upload { access: Access::Me, .. }));
        // A draft sends nothing: there is no publish to carry it.
        p.mode = Mode::Draft;
        assert!(matches!(p.upload(), PickerOutcome::Upload { access: Access::Public, .. }));
        // A site too old offers only anyone.
        let mut old = Picker::new(String::new(), "Demo");
        *old.site.lock().unwrap() = who::Site::TooOld;
        old.sync_site();
        old.who.choose(who::Choice::OnlyMe);
        assert!(matches!(old.upload(), PickerOutcome::Upload { access: Access::Public, .. }));
        assert!(old.who.parts().contains(&who::Part::Muted(who::TOO_OLD.into())));
    }

    #[test]
    fn a_dialog_opened_through_edit_offers_the_choice_for_a_new_tour_and_the_dashboard_for_an_update() {
        let mut p = edit_picker(Some(Some("0.1.51")), Some(vec![listed_tour("published")]));
        p.sync_site();
        let shown = p.shown();
        assert_eq!(p.who_shown(&shown), WhoShown::Dashboard, "an update of a public tour");
        pick_new(&mut p);
        assert_eq!(p.who_shown(&shown), WhoShown::Choice);
        p.who.choose(who::Choice::People);
        assert!(p.edit_outcome(&shown).is_none(), "waits for addresses");
        p.who.addresses = "a@example.com".into();
        assert!(matches!(p.edit_outcome(&shown), Some(PickerOutcome::Upload { target: Target::New, access: Access::People(_), .. })));
        let mut draft = edit_picker(Some(Some("0.1.51")), Some(vec![listed_tour("draft")]));
        draft.sync_site();
        assert_eq!(draft.who_shown(&draft.shown()), WhoShown::Nothing, "an update of a draft publishes nothing");
    }

    #[test]
    fn the_publish_hint_drops_anyone_with_the_link_while_a_restriction_is_chosen() {
        assert_eq!(mode_hint(Mode::PublishNow, Goes::NewTour, false), Some("Anyone with the link can view it."));
        assert_eq!(mode_hint(Mode::PublishNow, Goes::NewTour, true), None);
        assert_eq!(mode_hint(Mode::PublishNow, Goes::DraftTour, true), Some("Publishes the whole tour with this chapter."));
        assert_eq!(mode_hint(Mode::Draft, Goes::NewTour, true), Some("Nothing goes public."));
    }

    #[test]
    fn enter_in_the_address_field_does_not_publish_the_tour() {
        let mut p = restricted_picker();
        p.who.choose(who::Choice::People);
        p.who.addresses = "a@example.com".into();
        let ctx = crate::theme::test_context();
        let mut out = None;
        ctx.run_ui(egui::RawInput::default(), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        ctx.memory_mut(|m| m.request_focus(p.who.addresses_id()));
        ctx.run_ui(egui::RawInput::default(), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        ctx.run_ui(key_press(egui::Key::Enter), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        assert!(out.is_none(), "Enter is a new line in the field");
        // Elsewhere Enter still publishes.
        ctx.memory_mut(|m| m.surrender_focus(p.who.addresses_id()));
        ctx.run_ui(key_press(egui::Key::Enter), |ui| out = p.show(ui.ctx())).textures_delta.clear();
        assert!(matches!(out, Some(PickerOutcome::Upload { access: Access::People(_), .. })));
    }

    fn published_done(outcome: Outcome) -> PublishDone {
        PublishDone { finished: Finished { tour_id: "tour_aaaaaaaaaaaaaaaaaaaaaaaa".into(), chapter_id: CHAPTER_ID.into(), steps: 3, outcome }, kept: Kept::Off }
    }

    #[test]
    fn the_result_of_a_restricted_publish_says_who_can_view_and_offers_no_try_again() {
        let public = Outcome::Public { url: Some("https://tours.example.com/t/abc".into()) };
        let r = ResultDialog::new("Demo".into(), Before::new_tour(), published_done(public.clone())).with_viewing(Viewing { restricted: true, granted: Some(Granted::People(2)), left: None });
        assert_eq!(r.line(), "Demo · 3 steps · only the people you chose");
        assert_eq!(r.lock().as_deref(), Some("Only the 2 people you chose can open it. Change this in the dashboard."));
        let me = ResultDialog::new("Demo".into(), Before::new_tour(), published_done(public.clone())).with_viewing(Viewing { restricted: true, granted: Some(Granted::Me), left: None });
        assert_eq!(me.line(), "Demo · 3 steps · only you");
        // A public tour is as before.
        let plain = ResultDialog::new("Demo".into(), Before::new_tour(), published_done(public));
        assert_eq!((plain.line().as_str(), plain.lock()), ("Demo · 3 steps · public", None));
        // A restricted publish that failed is not tried again: that would publish it for anyone.
        let failed = Outcome::NotPublic { cancelled: false, error: "This site cannot send mail, so it cannot restrict who can view. Nothing was published.".into() };
        let r = ResultDialog::new("Demo".into(), Before::new_tour(), published_done(failed.clone())).with_viewing(Viewing { restricted: true, granted: None, left: Some(Left::Draft) });
        assert!(!r.can_retry());
        assert_eq!(r.lock(), None);
        assert!(ResultDialog::new("Demo".into(), Before::new_tour(), published_done(failed)).can_retry());
    }

    // ---- After a restricted publish did not finish ----

    #[test]
    fn tours_whose_restriction_was_not_applied_are_remembered_in_memory_until_settled() {
        let id = "tour_cccccccccccccccccccccc01";
        assert!(!restriction_unfinished(id));
        note_unfinished_restriction(id);
        note_unfinished_restriction(id);
        assert!(restriction_unfinished(id));
        assert!(!restriction_unfinished("tour_cccccccccccccccccccccc02"));
        settle_restriction(id);
        assert!(!restriction_unfinished(id));
    }

    #[test]
    fn a_picker_whose_addresses_cannot_be_sent_starts_nothing() {
        let mut p = restricted_picker();
        p.who.choose(who::Choice::People);
        assert!(p.try_upload().is_none(), "no address");
        p.who.addresses = "a@example.com".into();
        assert!(matches!(p.try_upload(), Some(PickerOutcome::Upload { access: Access::People(_), .. })));
    }

    #[test]
    fn a_tour_published_before_and_unpublished_says_so_about_the_dashboard() {
        let mut p = restricted_picker();
        let mut once = tour("Was public", 1, 3, "draft");
        once.id = "tour_dddddddddddddddddddddddd".into();
        once.published_at = Some(1_700_000_000_000);
        let mut now = tour("Public", 1, 3, "published");
        now.id = "tour_eeeeeeeeeeeeeeeeeeeeeeee".into();
        *p.list.lock().unwrap() = ListState::Loaded(vec![once, now]);
        p.choice = Choice::Tour("tour_dddddddddddddddddddddddd".into());
        assert_eq!(p.who_shown(&Shown::OnlyNew(None)), WhoShown::Dashboard);
        assert_eq!(p.dashboard_line(), who::PUBLISHED_BEFORE);
        p.choice = Choice::Tour("tour_eeeeeeeeeeeeeeeeeeeeeeee".into());
        assert_eq!(p.dashboard_line(), who::CHANGE_IN_DASHBOARD);
    }

    fn after(outcome: Outcome, left: Left) -> ResultDialog {
        ResultDialog::new("Demo".into(), Before::new_tour(), published_done(outcome)).with_viewing(Viewing { restricted: true, granted: None, left: Some(left) })
    }

    fn refused() -> Outcome {
        Outcome::NotPublic { cancelled: false, error: "This site cannot send mail, so it cannot restrict who can view. Nothing was published.".into() }
    }

    #[test]
    fn the_result_of_a_restricted_publish_that_did_not_finish_says_what_is_left_on_the_site() {
        let cannot = "This site cannot send mail, so it cannot restrict who can view. Nothing was published.";
        let r = after(refused(), Left::Deleted);
        assert_eq!(r.heading(), "The tour was not published");
        assert_eq!(r.note(), Some((format!("{cannot} Nothing was left on the site."), true)));
        let r = after(refused(), Left::StillThere);
        assert_eq!(r.heading(), "Draft uploaded");
        assert_eq!(r.note(), Some((format!("{cannot} The draft is still on the site. Delete it on the Tours page, or publish it there only if anyone with the link may see it."), true)));
        let r = after(refused(), Left::Draft);
        assert_eq!(r.note(), Some((format!("{cannot} The draft is uploaded. Publishing it from the Tours page makes it visible to anyone with the link."), true)));
        let cancelled = Outcome::NotPublic { cancelled: true, error: String::new() };
        assert_eq!(after(cancelled.clone(), Left::Deleted).note(), Some(("Publishing was cancelled. Nothing was left on the site.".into(), false)));
        assert_eq!(after(cancelled.clone(), Left::Restricted).note(), Some(("Publishing was cancelled. The draft is uploaded. Who can view stays as you chose.".into(), false)));
        assert_eq!(after(cancelled, Left::Draft).note(), Some(("Publishing was cancelled. The draft is uploaded. Publishing it from the Tours page makes it visible to anyone with the link.".into(), false)));
        // The site published it and taking it down failed: that sentence alone, never "not public".
        let public = Outcome::NotPublic { cancelled: false, error: who::TOUR_NOT_APPLIED_PUBLIC.into() };
        let r = after(public, Left::Online);
        assert_eq!(r.note(), Some((who::TOUR_NOT_APPLIED_PUBLIC.to_string(), true)));
        assert!(!r.note().unwrap().0.contains("not public"));
        // Taken down again: said as it happened.
        let again = Outcome::NotPublic { cancelled: false, error: who::TOUR_UNPUBLISHED_AGAIN.into() };
        assert_eq!(after(again.clone(), Left::Deleted).note(), Some((format!("{} Nothing was left on the site.", who::TOUR_UNPUBLISHED_AGAIN), true)));
        assert_eq!(after(again, Left::Draft).note(), Some((format!("{} {}", who::TOUR_UNPUBLISHED_AGAIN, who::DRAFT_PUBLIC_IF_PUBLISHED), true)));
        // A publish that was never restricted says what it said before.
        let plain = ResultDialog::new("Demo".into(), Before::new_tour(), published_done(refused()));
        assert_eq!(plain.note(), Some((format!("{cannot} The draft is uploaded, but it is not public."), true)));
    }

    // ---- The picker and a tour whose restriction was not applied ----

    fn picker_with_draft(id: &str) -> Picker {
        let mut p = restricted_picker();
        let mut draft = tour("Draft", 1, 2, "draft");
        draft.id = id.to_string();
        *p.list.lock().unwrap() = ListState::Loaded(vec![draft]);
        p.choice = Choice::Tour(id.into());
        p
    }

    #[test]
    fn publishing_a_remembered_tour_for_anyone_from_the_picker_says_so_on_the_button() {
        let id = "tour_9a9a9a9a9a9a9a9a9a9a0001";
        note_unfinished_restriction(id);
        let mut p = picker_with_draft(id);
        assert!(p.opens_remembered());
        assert_eq!(p.main_label(), "Publish for anyone");
        assert_eq!(p.hint_line(Mode::PublishNow, Goes::DraftTour, false), Some(who::CONFIRM_TEXT));
        assert_eq!(p.hint_line(Mode::Draft, Goes::DraftTour, false), Some("Nothing goes public."));
        // Enter does not stand for that button: nothing starts until it is clicked.
        assert!(draw(&mut p, key_press(egui::Key::Enter)).is_none());
        // The click publishes it for anyone.
        assert!(matches!(p.try_upload(), Some(PickerOutcome::Upload { access: Access::Public, mode: Mode::PublishNow, .. })));
        // A restriction chosen, or a draft upload: the button is as before.
        p.who.choose(who::Choice::OnlyMe);
        assert!(!p.opens_remembered());
        assert_eq!(p.main_label(), "Publish");
        p.who.choose(who::Choice::Anyone);
        p.mode = Mode::Draft;
        assert!(!p.opens_remembered());
        assert_eq!(p.main_label(), "Upload draft");
        settle_restriction(id);
    }

    #[test]
    fn a_tour_that_is_not_remembered_reads_and_behaves_in_the_picker_as_before() {
        let id = "tour_9a9a9a9a9a9a9a9a9a9a0002";
        let mut p = picker_with_draft(id);
        assert!(!p.opens_remembered());
        assert_eq!(p.main_label(), "Publish");
        assert_eq!(p.hint_line(Mode::PublishNow, Goes::DraftTour, false), Some("Publishes the whole tour with this chapter. Anyone with the link can view it."));
        assert!(matches!(draw(&mut p, key_press(egui::Key::Enter)), Some(PickerOutcome::Upload { access: Access::Public, .. })));
    }

    // ---- Publishing to the right account ----

    #[test]
    fn the_tour_dialog_says_where_it_goes_and_a_switch_since_the_last_publish() {
        use crate::profiles::{Profile, State};
        let p = |id: &str, name: &str, account: &str, ws: &str| Profile { id: id.into(), name: name.into(), server: "https://tours.example.com".into(), account: Some(account.into()), workspace: Some(ws.into()), identity: None, state: State::Ready, named: true };
        let book = Book { list: vec![p("pa", "Cowfee Raid Tools · tours.example.com", "alex", "Cowfee Raid Tools"), p("pb", "billingtest · tours.example.com", "billingtest", "billingtest")], active: Some("pb".into()), legacy: None };
        assert_eq!(destination_lines(&book, None), vec!["To billingtest at tours.example.com, signed in as billingtest".to_string()]);
        assert_eq!(destination_lines(&book, Some("pb")).len(), 1);
        assert_eq!(destination_lines(&book, Some("pa"))[1], profiles::other_than_last("Cowfee Raid Tools · tours.example.com", "billingtest · tours.example.com"));
        assert!(destination_lines(&Book::default(), Some("pa")).is_empty());
        // A publish started now goes with the active profile.
        assert_eq!(pin_in(&book, "https://tours.example.com".into()).profile.as_deref(), Some("pb"));
    }

    #[test]
    fn an_update_held_for_the_check_starts_only_with_the_profile_it_was_started_with() {
        use crate::profiles::{Profile, State};
        let p = |id: &str| Profile { id: id.into(), name: id.into(), server: "https://tours.example.com".into(), account: None, workspace: None, identity: None, state: State::Ready, named: true };
        let book = Book { list: vec![p("pa"), p("pb")], active: Some("pa".into()), legacy: None };
        let pin = |id: &str| Pin { profile: Some(id.into()), server: "https://tours.example.com".into() };
        assert_eq!(pending_update_problem(&pin("pa"), &pin("pa"), &book, false), None);
        assert_eq!(pending_update_problem(&pin("pa"), &pin("pb"), &book, false), Some(PROFILE_CHANGED_WHILE_CHECKING), "switched meanwhile");
        let gone = Book { list: vec![p("pb")], active: Some("pb".into()), legacy: None };
        assert_eq!(pending_update_problem(&pin("pa"), &pin("pa"), &gone, false), Some(PROFILE_CHANGED_WHILE_CHECKING), "removed meanwhile");
        let moved = Pin { server: "https://other.example.com".into(), ..pin("pa") };
        assert_eq!(pending_update_problem(&pin("pa"), &moved, &book, false), Some(PROFILE_CHANGED_WHILE_CHECKING));
        assert_eq!(pending_update_problem(&pin("pa"), &pin("pa"), &book, true), Some(JOB_STARTED_WHILE_CHECKING));
        assert_eq!(CHECKING_TOUR, "Checking the tour…");
    }
}
