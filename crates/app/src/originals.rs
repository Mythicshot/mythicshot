//! The clean originals of stamped uploads (Plan 7d).
//!
//! When a workspace's uploads carry the Mythicshot stamp (on its trial, as `GET /api/v1/me` says
//! with `stamp_uploads`), only the uploaded copy is stamped. The clean version is kept, with a list
//! of what each one belongs to, so that it can later replace its stamped upload:
//!
//! - an image: the clean picture as a PNG file in this folder;
//! - a clip: the clean MP4 or GIF, made in the same pass as the stamped one;
//! - a tour: its project in the saved recordings. The list names the project's folder; the project
//!   is an ordinary saved recording (kept even when "keep recordings" is off), shown, counted and
//!   removed where saved recordings are. Nothing here ever deletes it: deleting the clean copies
//!   drops the tour's entry from the list and leaves the recording alone.
//!
//! The folder is `%LOCALAPPDATA%\Mythicshot\data\originals`, beside the saved recordings'
//! `projects`, which does not roam and belongs to the current Windows account alone, like every
//! other private file of the app. Everything this module deletes is a file in that folder that it
//! named itself.
//!
//! The list is `originals.json`. Every read-modify-write holds the system's own lock on
//! `originals.lock`, a file that stays; the system lets go of it when the app ends, however it
//! ends. A new list is written beside the old one and renamed over it, so a crash mid-write leaves
//! one or the other. A list that cannot be read is never written over: a busy one fails the change,
//! a damaged one is moved aside as `originals.json.bad-<id>` (only under the lock), and one of a
//! newer format is left alone. It holds addresses of the configured site and links of shared
//! items, never a sign-in token or a storage address. An entry is added only once the site has
//! committed the upload. Nothing about originals is logged beyond counts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

/// The list's file name in the originals folder.
pub const LIST_FILE: &str = "originals.json";
/// The file whose system lock is held around every read-modify-write of the list. It stays.
const LOCK_FILE: &str = "originals.lock";
/// What the name of a kept original starts with.
const ORIGINAL: &str = "o-";
/// What a file being written starts with: not yet an original, removed when its upload fails.
const PENDING: &str = ".pending-";
/// The list's format.
const VERSION: u32 = 1;
/// A half-kept file, a list's temporary file or a damaged list older than this is left over.
const LEFT_OVER: Duration = Duration::from_secs(3600);
/// How long a change waits for the lock another copy of the app holds.
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// That uploads are to be stamped, and for which workspace: from an account answer that said
/// `stamp_uploads: true`. None everywhere else: no stamp, every request as before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamping {
    /// The workspace's id, when the site says it (`workspace_id`).
    pub workspace_id: Option<String>,
}

impl Stamping {
    /// What an account answer says: Some only for a plain `stamp_uploads: true`.
    pub fn of(ws: &crate::publish::Workspace) -> Option<Stamping> {
        ws.stamp_uploads.then(|| Stamping { workspace_id: ws.id.clone() })
    }

    /// Asked again by the upload's own job, with its own token, right before it creates anything:
    /// the workspace the upload goes to, as it is now. Any failure is no stamp (the page stamps).
    pub fn now(server: &str, token: &str) -> Option<Stamping> {
        crate::publish::workspace(server, token).ok().and_then(|ws| Stamping::of(&ws))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Clip,
    Tour,
}

/// One clean original and the upload it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// This entry's own id; also the name of its file, before the extension.
    pub id: String,
    /// The configured site the upload went to.
    pub server: String,
    pub workspace_id: Option<String>,
    pub kind: Kind,
    /// The item's id (`med_…`) or the tour's (`tour_…`).
    pub item_id: String,
    /// A tour's chapter that the upload made or replaced.
    #[serde(default)]
    pub chapter_id: Option<String>,
    /// The item's link as the site gave it, when it gave one.
    #[serde(default)]
    pub link: Option<String>,
    /// The original's files in this folder (an image or a clip: one). Empty for a tour.
    #[serde(default)]
    pub files: Vec<String>,
    /// A tour: its project's folder in the saved recordings.
    #[serde(default)]
    pub project: Option<PathBuf>,
    /// What the files or the project took when it was kept, in bytes.
    pub bytes: u64,
    /// When it was kept, in milliseconds since 1970.
    pub created_at_ms: u64,
    /// Whether the site stored the mark (its answer to the create).
    pub stored_stamped: bool,
    /// An image's or a clip's type as uploaded: `image/png`, `image/gif` or `video/mp4`.
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// What "Replace stamped uploads with clean copies" last found for certain about this upload,
    /// when it could not be replaced: it stays listed, with its files, until the user deletes the
    /// clean copies. Left out when there is nothing, so a list without it is the list of before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Seen>,
}

/// What a replace run found for certain about an upload it could not replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeenWhy {
    /// The site answered that it has no such item.
    Gone,
    /// The site stored the mark for it once, and its item reads unmarked now.
    Clean,
    /// Its clean file is surely not in the folder.
    Missing,
}

/// [`SeenWhy`], and when it was found, in milliseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub why: SeenWhy,
    pub at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct List {
    version: u32,
    entries: Vec<Entry>,
    /// The sites and workspaces whose windows have pointed to "Replace stamped uploads with clean
    /// copies" once already: `<site> <workspace id>`. Left out while empty, so a list without it
    /// is the list of before; an older version reads past it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    nudged: Vec<String>,
}

/// Why the list could not be used. It is never written over in any of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Another program holds it, or it cannot be read for now.
    Busy,
    /// It is damaged; moved aside to this name by a change (None from a read, which moves nothing,
    /// or when even moving it failed).
    Damaged(Option<String>),
    /// It is of a newer format than this version of the app knows.
    Newer(u32),
    /// The lock could not be had or made, or the new list not written.
    Unwritable,
}

impl From<ListError> for io::Error {
    fn from(e: ListError) -> io::Error {
        io::Error::other(format!("{e:?}"))
    }
}

/// What the clean copies of images and clips take now. Tour recordings are saved recordings and
/// are counted there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub bytes: u64,
    pub count: usize,
}

/// Inside this app, one list change at a time; the system lock does the same between copies of it.
static LIST_LOCK: Mutex<()> = Mutex::new(());
/// Moves every time the list changes, so a page that shows the clean copies reads again.
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// [`EPOCH`]: it moves when the list changes.
pub fn epoch() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A name no other file of this run or of another one takes: the time, the process and a count.
fn fresh_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{ORIGINAL}{}-{}-{}", now_ms(), std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// How long ago a file was last written; a time that cannot be read counts as new.
fn age(meta: &std::fs::Metadata) -> Duration {
    meta.modified().ok().and_then(|m| m.elapsed().ok()).unwrap_or(Duration::ZERO)
}

/// Whether `path` is a real folder: not a link or a junction, not a file.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

/// Whether `path` is surely gone: the system says so. Any other failure to look is not that.
fn surely_gone(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// The clean originals' folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Originals {
    dir: PathBuf,
}

/// A clean file written into the folder before its upload is committed. Dropped without
/// [`Originals::commit`], it is removed: an upload that failed leaves no original behind.
#[derive(Debug)]
pub struct Pending {
    path: PathBuf,
    ext: String,
    bytes: u64,
    kept: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// An entry before it is kept: everything but its id, files, size and time.
#[derive(Debug, Clone)]
pub struct Draft {
    pub server: String,
    pub workspace_id: Option<String>,
    pub kind: Kind,
    pub item_id: String,
    pub chapter_id: Option<String>,
    pub link: Option<String>,
    pub stored_stamped: bool,
    pub content_type: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u64>,
}

/// The system lock on the lock file, let go of when dropped (the file stays).
struct Locked(std::fs::File);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// What a change does when the list it finds is damaged: once it is moved aside, start a new one,
/// or give up.
#[derive(Clone, Copy, PartialEq)]
enum OnDamage {
    StartAfresh,
    GiveUp,
}

impl Originals {
    pub fn at(dir: PathBuf) -> Originals {
        Originals { dir }
    }

    /// The folder for this user: `originals` beside the saved recordings in the app's local data
    /// folder (a debug build with `MYTHICSHOT_CONFIG_DIR` uses that folder, a test build its own).
    pub fn default_dir() -> Option<PathBuf> {
        crate::project::Store::default_root().and_then(|projects| projects.parent().map(|d| d.join("originals")))
    }

    /// The originals of this user, or None when the app's data folder cannot be found.
    pub fn here() -> Option<Originals> {
        Self::default_dir().map(Originals::at)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn list_path(&self) -> PathBuf {
        self.dir.join(LIST_FILE)
    }

    /// The system lock on the lock file, had within [`LOCK_WAIT`] or not at all.
    fn lock(&self) -> Result<Locked, ListError> {
        std::fs::create_dir_all(&self.dir).map_err(|_| ListError::Unwritable)?;
        let path = self.dir.join(LOCK_FILE);
        // Read access is enough for the lock: a lock file made read-only still locks.
        let file = match std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => std::fs::File::open(&path).map_err(|_| ListError::Unwritable)?,
            Err(_) => return Err(ListError::Unwritable),
        };
        let until = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Locked(file)),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return Err(ListError::Unwritable),
            }
        }
    }

    /// The list as it is on disk. A missing list is an empty one; nothing else is. A damaged list
    /// is moved aside only when `locked`.
    fn read_list(&self, locked: bool) -> Result<List, ListError> {
        let path = self.list_path();
        let mut bytes = None;
        for _ in 0..20 {
            match std::fs::read(&path) {
                Ok(b) => {
                    bytes = Some(b);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(List { version: VERSION, ..Default::default() }),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        let bytes = bytes.ok_or(ListError::Busy)?;
        // The format first, so a newer list is left alone even when this version cannot read its entries.
        let version = serde_json::from_slice::<serde_json::Value>(&bytes).ok().and_then(|v| v.get("version").and_then(serde_json::Value::as_u64));
        if let Some(v) = version.filter(|v| *v > u64::from(VERSION)) {
            return Err(ListError::Newer(u32::try_from(v).unwrap_or(u32::MAX)));
        }
        match serde_json::from_slice::<List>(&bytes) {
            Ok(list) => Ok(list),
            Err(_) if locked => {
                let aside = format!("{LIST_FILE}.bad-{}", fresh_id());
                let moved = std::fs::rename(&path, self.dir.join(&aside)).is_ok();
                Err(ListError::Damaged(moved.then_some(aside)))
            }
            Err(_) => Err(ListError::Damaged(None)),
        }
    }

    /// Writes the list beside itself and renames it over the old one.
    fn write_list(&self, list: &List) -> Result<(), ListError> {
        let text = serde_json::to_vec_pretty(list).map_err(|_| ListError::Unwritable)?;
        let tmp = self.dir.join(format!("{LIST_FILE}.{}.tmp", fresh_id()));
        let written = (|| {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&text)?;
            f.sync_all()
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Err(ListError::Unwritable);
        }
        // A file that something else holds open for a moment (a virus scan) is tried again.
        for _ in 0..20 {
            if std::fs::rename(&tmp, self.list_path()).is_ok() {
                EPOCH.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_file(&tmp);
        Err(ListError::Unwritable)
    }

    /// Reads the list, lets `change` change it, and writes it back when it says so, all under the
    /// lock and nothing else. A list that cannot be read is neither changed nor written; a damaged
    /// one is moved aside, and a new one started when `on_damage` says so.
    fn change<T>(&self, on_damage: OnDamage, change: impl FnOnce(&mut List) -> (T, bool)) -> Result<T, ListError> {
        let _inside = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _between = self.lock()?;
        let mut list = match self.read_list(true) {
            Ok(list) => list,
            Err(ListError::Damaged(Some(_))) if on_damage == OnDamage::StartAfresh => List { version: VERSION, ..Default::default() },
            Err(e) => return Err(e),
        };
        let (out, write) = change(&mut list);
        if write {
            list.version = VERSION;
            self.write_list(&list)?;
        }
        Ok(out)
    }

    /// Every entry, oldest first, or why the list cannot be read. Reading takes no lock: a list is
    /// only ever replaced whole, by a rename, and a read moves nothing.
    pub fn try_entries(&self) -> Result<Vec<Entry>, ListError> {
        self.read_list(false).map(|l| l.entries)
    }

    /// Every entry, oldest first; none when the list cannot be read.
    pub fn entries(&self) -> Vec<Entry> {
        self.try_entries().unwrap_or_default()
    }

    /// Writes a clean file of `bytes` into the folder, not yet an original.
    pub fn put_bytes(&self, ext: &str, bytes: &[u8]) -> io::Result<Pending> {
        self.put_with(ext, |path| std::fs::write(path, bytes))
    }

    /// Has `write` write a clean file into the folder at the path it is given, not yet an original.
    pub fn put_with(&self, ext: &str, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<Pending> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{PENDING}{}.{ext}", fresh_id()));
        let mut pending = Pending { path, ext: ext.to_string(), bytes: 0, kept: false };
        write(&pending.path)?;
        pending.bytes = std::fs::metadata(&pending.path)?.len();
        Ok(pending)
    }

    /// Moves the clean file at `from` into the folder (a copy when it is on another drive), not
    /// yet an original. `from` is gone afterwards either way.
    pub fn adopt(&self, from: &Path, ext: &str) -> io::Result<Pending> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{PENDING}{}.{ext}", fresh_id()));
        let bytes = std::fs::metadata(from)?.len();
        let pending = Pending { path, ext: ext.to_string(), bytes, kept: false };
        if std::fs::rename(from, &pending.path).is_err() {
            std::fs::copy(from, &pending.path)?;
            let _ = std::fs::remove_file(from);
        }
        Ok(pending)
    }

    /// The upload of `pending` was committed: it becomes an original, named by its entry, and the
    /// entry goes on the list. On any error the file is removed and the list is as it was.
    pub fn commit(&self, mut pending: Pending, draft: Draft) -> io::Result<Entry> {
        let out = self.change(OnDamage::StartAfresh, |list| {
            let id = fresh_id();
            let name = format!("{id}.{}", pending.ext);
            let target = self.dir.join(&name);
            if std::fs::rename(&pending.path, &target).is_err() {
                return (None, false);
            }
            pending.path = target;
            let entry = Self::entry_of(id, draft, vec![name], None, pending.bytes);
            list.entries.push(entry.clone());
            (Some(entry), true)
        })?;
        let entry = out.ok_or_else(|| io::Error::other("the clean copy could not be named"))?;
        pending.kept = true;
        Ok(entry)
    }

    /// A tour's stamped upload was committed and its project kept at `project`: one entry for it,
    /// in place of any earlier one for the same chapter.
    pub fn add_tour(&self, draft: Draft, project: PathBuf, bytes: u64) -> io::Result<Entry> {
        Ok(self.change(OnDamage::StartAfresh, |list| {
            let same = |e: &Entry| e.kind == Kind::Tour && e.server == draft.server && e.item_id == draft.item_id && e.chapter_id == draft.chapter_id;
            list.entries.retain(|e| !same(e));
            let entry = Self::entry_of(fresh_id(), draft, Vec::new(), Some(project), bytes);
            list.entries.push(entry.clone());
            (entry, true)
        })?)
    }

    /// An unstamped upload or update of the tour's chapter was committed: what is online is newer
    /// than the listed original, so its entry goes. The recording stays. True when one was listed.
    pub fn forget_tour(&self, server: &str, tour_id: &str, chapter_id: &str) -> io::Result<bool> {
        if !self.list_path().exists() {
            return Ok(false);
        }
        Ok(self.change(OnDamage::GiveUp, |list| {
            let before = list.entries.len();
            list.entries.retain(|e| !(e.kind == Kind::Tour && e.server == server && e.item_id == tour_id && e.chapter_id.as_deref() == Some(chapter_id)));
            let gone = list.entries.len() != before;
            (gone, gone)
        })?)
    }

    /// [`Originals::commit`] for a clip whose clean preview picture is kept beside it, as its
    /// second file (named `<entry id>-preview.<ext>`): what a later replace sends as the item's
    /// preview. A preview that cannot be named is left out, and the entry is kept all the same.
    pub fn commit_with(&self, pending: Pending, preview: Option<Pending>, draft: Draft) -> io::Result<Entry> {
        let Some(mut preview) = preview else { return self.commit(pending, draft) };
        let mut pending = pending;
        let out = self.change(OnDamage::StartAfresh, |list| {
            let id = fresh_id();
            let name = format!("{id}.{}", pending.ext);
            let target = self.dir.join(&name);
            if std::fs::rename(&pending.path, &target).is_err() {
                return (None, false);
            }
            pending.path = target;
            let mut files = vec![name];
            let preview_name = format!("{id}-preview.{}", preview.ext);
            if std::fs::rename(&preview.path, self.dir.join(&preview_name)).is_ok() {
                preview.path = self.dir.join(&preview_name);
                preview.kept = true;
                files.push(preview_name);
            }
            let bytes = pending.bytes + if preview.kept { preview.bytes } else { 0 };
            let entry = Self::entry_of(id, draft, files, None, bytes);
            list.entries.push(entry.clone());
            (Some(entry), true)
        });
        let entry = match out {
            Ok(Some(entry)) => entry,
            Ok(None) => return Err(io::Error::other("the clean copy could not be named")),
            Err(e) => {
                // The preview may have been named, but the list was not written: it goes with the clip.
                preview.kept = false;
                return Err(e.into());
            }
        };
        pending.kept = true;
        Ok(entry)
    }

    /// The stamped upload of entry `id` was replaced online by its clean original, as the site
    /// confirmed: the entry leaves the list and, for an image or a clip, the files it names in this
    /// folder are deleted (only names the app gives, `o-…`, with no folder in them). A tour's
    /// recording is a saved recording and is never deleted here. A file that cannot be deleted is
    /// left as a stray copy, which "Delete clean copies" removes; the entry goes either way, since
    /// what is online is clean now. Nothing about the entry is logged beyond a count.
    pub fn finish_replaced(&self, id: &str) -> io::Result<()> {
        if !self.list_path().exists() {
            return Ok(());
        }
        let left = self.change(OnDamage::GiveUp, |list| {
            let Some(at) = list.entries.iter().position(|e| e.id == id) else { return (false, false) };
            let e = list.entries.remove(at);
            let mut left = false;
            if e.kind != Kind::Tour {
                for f in e.files.iter().filter(|f| f.starts_with(ORIGINAL) && !f.contains(['/', '\\']) && !f.contains("..")) {
                    let path = self.dir.join(f);
                    if std::fs::remove_file(&path).is_err() && !surely_gone(&path) {
                        left = true;
                    }
                }
            }
            (left, true)
        })?;
        if left {
            eprintln!("Clean originals: a replaced copy could not be deleted (1 item).");
        }
        Ok(())
    }

    /// Notes on entry `id` what a replace run found for certain (None takes the note off). Only
    /// the list changes: no file is touched.
    pub fn mark_seen(&self, id: &str, why: Option<SeenWhy>) -> io::Result<()> {
        if !self.list_path().exists() {
            return Ok(());
        }
        self.change(OnDamage::GiveUp, |list| match list.entries.iter_mut().find(|e| e.id == id) {
            Some(e) if e.seen.map(|s| s.why) != why => {
                e.seen = why.map(|why| Seen { why, at_ms: now_ms() });
                ((), true)
            }
            _ => ((), false),
        })?;
        Ok(())
    }

    /// Whether a share or publish window that just heard `ws` from `server` points, this once, to
    /// "Replace stamped uploads with clean copies": the site says the workspace's uploads are not
    /// stamped, and the list holds a stamped upload of this site and workspace that it has not
    /// pointed to before. A yes is noted in the list, so it is said once per site and workspace.
    /// No list, or one that cannot be changed, is a no.
    pub fn nudge_once(&self, server: &str, ws: &crate::publish::Workspace) -> bool {
        let (Some(id), false) = (ws.id.as_deref(), ws.stamp_uploads) else { return false };
        let Ok(server) = crate::publish::check_server(server) else { return false };
        if !self.list_path().exists() || !self.entries().iter().any(|e| e.server == server && e.workspace_id.as_deref() == Some(id)) {
            return false;
        }
        let key = format!("{server} {id}");
        self.change(OnDamage::GiveUp, |list| {
            let fresh = !list.nudged.contains(&key) && list.entries.iter().any(|e| e.server == server && e.workspace_id.as_deref() == Some(id));
            if fresh {
                list.nudged.push(key.clone());
            }
            (fresh, fresh)
        })
        .unwrap_or(false)
    }

    fn entry_of(id: String, d: Draft, files: Vec<String>, project: Option<PathBuf>, bytes: u64) -> Entry {
        Entry {
            id,
            server: d.server,
            workspace_id: d.workspace_id,
            kind: d.kind,
            item_id: d.item_id,
            chapter_id: d.chapter_id,
            link: d.link,
            files,
            project,
            bytes,
            created_at_ms: now_ms(),
            stored_stamped: d.stored_stamped,
            content_type: d.content_type,
            width: d.width,
            height: d.height,
            duration_ms: d.duration_ms,
            seen: None,
        }
    }

    /// What the clean copies of images and clips take now. Entries whose file or project is surely
    /// gone are taken off the list on the way (a project removed with its tour, say); anything
    /// else that cannot be looked at keeps its entry.
    pub fn usage(&self) -> Usage {
        if !self.list_path().exists() {
            return Usage::default();
        }
        let gone = |e: &Entry| match e.kind {
            Kind::Tour => e.project.as_deref().is_some_and(surely_gone),
            // The clean image or clip itself, its first file; a kept preview beside it that is
            // gone never takes the entry off.
            _ => e.files.first().is_some_and(|f| surely_gone(&self.dir.join(f))),
        };
        let entries = self
            .change(OnDamage::GiveUp, |list| {
                let before = list.entries.len();
                list.entries.retain(|e| !gone(e));
                let pruned = list.entries.len() != before;
                (list.entries.clone(), pruned)
            })
            .unwrap_or_else(|_| self.entries());
        let mut usage = Usage::default();
        for e in entries.iter().filter(|e| e.kind != Kind::Tour) {
            let sizes: Vec<u64> = e.files.iter().filter_map(|f| std::fs::symlink_metadata(self.dir.join(f)).ok()).filter(|m| m.is_file()).map(|m| m.len()).collect();
            if !sizes.is_empty() {
                usage.bytes = usage.bytes.saturating_add(sizes.iter().sum());
                usage.count += 1;
            }
        }
        usage
    }

    /// Deletes every clean copy: the image and clip files the app named in this folder, then their
    /// entries, and the entries of tours (their recordings are saved recordings and stay). A file
    /// that cannot be deleted keeps its entry. A half-kept file, a list's temporary file or a damaged
    /// list younger than an hour stays (an upload may be under way). Nothing outside this folder is
    /// touched, and nothing at all when the folder is not a real folder or the list cannot be read.
    /// Answers how many were deleted, or the page's sentence.
    pub fn delete_all(&self) -> Result<usize, String> {
        if surely_gone(&self.dir) {
            return Ok(0);
        }
        if !real_dir(&self.dir) {
            return Err(LIST_UNREADABLE.to_string());
        }
        let result = self.change(OnDamage::GiveUp, |list| {
            let mut deleted = 0;
            let mut failed = false;
            let mut kept = Vec::new();
            for e in list.entries.drain(..) {
                if e.kind == Kind::Tour {
                    continue;
                }
                let mut all = true;
                for f in e.files.iter().filter(|f| f.starts_with(ORIGINAL) && !f.contains(['/', '\\'])) {
                    let path = self.dir.join(f);
                    if std::fs::remove_file(&path).is_err() && !surely_gone(&path) {
                        all = false;
                    }
                }
                if all {
                    deleted += 1;
                } else {
                    failed = true;
                    kept.push(e);
                }
            }
            let listed: Vec<String> = kept.iter().flat_map(|e| e.files.clone()).collect();
            if let Ok(read) = std::fs::read_dir(&self.dir) {
                for f in read.flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    let Ok(meta) = std::fs::symlink_metadata(f.path()) else { continue };
                    if !meta.is_file() || listed.contains(&name) {
                        continue;
                    }
                    let stray = name.starts_with(ORIGINAL);
                    let list_file = name.starts_with(&format!("{LIST_FILE}.")) && (name.ends_with(".tmp") || name.starts_with(&format!("{LIST_FILE}.bad-")));
                    let left_over = (name.starts_with(PENDING) || list_file) && age(&meta) > LEFT_OVER;
                    if !(stray || left_over) {
                        continue;
                    }
                    match std::fs::remove_file(f.path()) {
                        Ok(()) => deleted += usize::from(stray),
                        Err(_) => failed = true,
                    }
                }
            }
            list.entries = kept;
            ((deleted, failed), true)
        });
        match result {
            Ok((n, false)) => {
                eprintln!("Clean originals: {n} deleted.");
                Ok(n)
            }
            Ok((_, true)) => Err(NOT_ALL_DELETED.to_string()),
            Err(ListError::Newer(_)) => Err(LIST_NEWER.to_string()),
            Err(ListError::Unwritable) => Err(LIST_UNCHANGEABLE.to_string()),
            Err(_) => Err(LIST_UNREADABLE.to_string()),
        }
    }
}

/// Shares the stamped `item` (its file and preview carry the stamp) and keeps `clean`, its clean
/// original already written into the folder, once the site has committed the item. A clean copy
/// that could not be written or kept never fails the share: [`crate::publish::share::Shared::kept_clean`]
/// says so, and the window tells it once. A share that fails leaves no original behind. A clip's
/// clean preview picture (`clean_preview`) is kept beside it, for the replace to send.
#[allow(clippy::too_many_arguments)]
pub fn share_and_keep(
    server: &str,
    token: &str,
    item: &crate::publish::share::Item,
    access: &crate::publish::access::Access,
    stamping: &Stamping,
    originals: Option<&Originals>,
    clean: io::Result<Pending>,
    clean_preview: Option<Pending>,
    progress: impl FnMut(u64, u64) -> bool,
) -> Result<crate::publish::share::Shared, crate::publish::share::ShareError> {
    use crate::publish::share::{self, Kind as ItemKind};
    let mut shared = share::share_as(server, token, item, access, true, progress)?;
    let kind = match item.media.kind() {
        ItemKind::Image => Kind::Image,
        ItemKind::Clip => Kind::Clip,
    };
    let draft = Draft {
        server: crate::publish::check_server(server).unwrap_or_else(|_| server.to_string()),
        workspace_id: stamping.workspace_id.clone(),
        kind,
        item_id: shared.id.clone(),
        chapter_id: None,
        link: shared.link.clone(),
        stored_stamped: shared.stamped == Some(true),
        content_type: Some(item.media.content_type().to_string()),
        width: Some(item.width),
        height: Some(item.height),
        duration_ms: item.duration_ms,
    };
    let kept = match (originals, clean) {
        (Some(o), Ok(pending)) => o.commit_with(pending, clean_preview, draft).is_ok(),
        _ => false,
    };
    if !kept {
        eprintln!("Clean originals: a clean copy could not be kept (1 item).");
    }
    shared.kept_clean = Some(kept);
    Ok(shared)
}

/// Said when some clean originals could not be deleted. Wording proposed, for approval.
pub const NOT_ALL_DELETED: &str = "Some clean copies could not be deleted. Close anything that has them open and try again.";
/// Said when the list of clean copies cannot be read, so nothing was deleted. Proposed, for approval.
pub const LIST_UNREADABLE: &str = "Mythicshot could not read its list of clean copies, so nothing was deleted. Try again in a moment.";
/// Said when the list's lock cannot be had or made, or the folder cannot be written, so nothing was deleted. Proposed, for approval.
pub const LIST_UNCHANGEABLE: &str = "Mythicshot could not change its list of clean copies, so nothing was deleted.";
/// Said when the list was written by a newer version of the app, so nothing was deleted. Proposed, for approval.
pub const LIST_NEWER: &str = "This list of clean copies was written by a newer Mythicshot, so nothing was deleted.";

pub mod replace;

#[cfg(test)]
mod tests;
