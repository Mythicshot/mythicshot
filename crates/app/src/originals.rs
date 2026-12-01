//! The clean originals of stamped uploads (Plan 7d).
//!
//! When a workspace's uploads carry the Mythicshot stamp (on its trial, as `GET /api/v1/me` says
//! with `stamp_uploads`), only the uploaded copy is stamped. The clean version is kept here, with
//! a list of what each one belongs to, so that it can later replace its stamped upload:
//!
//! - an image: the clean picture as a PNG file in this folder;
//! - a clip: the clean MP4 or GIF, made in the same pass as the stamped one;
//! - a tour: its project in the saved recordings. The list names the project's folder; the file
//!   is the project itself, not a copy. A project that exists only because of the stamped upload
//!   (none was there before and "keep recordings" was off) is marked as such; only such a project
//!   is ever deleted with the clean copies. Anything the user does to keep it (an upload or
//!   update of it with the setting on, or turning the setting on) takes the mark off.
//!
//! The folder is `%LOCALAPPDATA%\Mythicshot\data\originals`, beside the saved recordings'
//! `projects`, which does not roam and belongs to the current Windows account alone, like every
//! other private file of the app. The list is `originals.json`. It is read and written under a
//! lock file (`originals.lock`) so that two copies of the app never lose each other's entries; a
//! new list is written beside it and renamed over it, so a crash mid-write leaves the old list or
//! the new one. A list that cannot be read is never written over: a busy one fails the change, a
//! damaged one is moved aside as `originals.json.bad-<id>`, and one of a newer format is left
//! alone. It holds addresses of the configured site and links of shared items, never a sign-in
//! token or a storage address. An entry is added only once the site has committed the upload.
//! Nothing about originals is logged beyond counts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// The list's file name in the originals folder.
pub const LIST_FILE: &str = "originals.json";
/// The lock held around every read-modify-write of the list.
const LOCK_FILE: &str = "originals.lock";
/// What the name of a kept original starts with.
const ORIGINAL: &str = "o-";
/// What a file being written starts with: not yet an original, removed when its upload fails.
const PENDING: &str = ".pending-";
/// The list's format.
const VERSION: u32 = 1;
/// A half-kept file or a list's temporary file older than this is left over from a crash.
const LEFT_OVER: Duration = Duration::from_secs(3600);
/// A lock file older than this was left by a copy of the app that stopped while holding it.
const STALE_LOCK: Duration = Duration::from_secs(60);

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
    /// A tour whose project exists only because this upload was stamped: no project was there
    /// before its save, and "keep recordings" was off. Deleting the clean copies removes it.
    #[serde(default)]
    pub project_only_for_this: bool,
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
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct List {
    version: u32,
    entries: Vec<Entry>,
}

/// Why the list could not be used. It is never written over in any of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Another program holds it, or it cannot be read for now.
    Busy,
    /// It is damaged; moved aside to this name (None when even that failed).
    Damaged(Option<String>),
    /// It is of a newer format than this version of the app knows.
    Newer(u32),
    /// The lock could not be taken, or the new list not written.
    Unwritable,
}

impl From<ListError> for io::Error {
    fn from(e: ListError) -> io::Error {
        io::Error::other(format!("{e:?}"))
    }
}

/// What the clean originals take now: how many there are and their bytes, and how many of them
/// are tour recordings kept only for their stamped upload (deleted with the clean copies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub bytes: u64,
    pub count: usize,
    pub recordings: usize,
}

/// Inside this app, one list change at a time; the lock file does the same between copies of it.
static LIST_LOCK: Mutex<()> = Mutex::new(());
/// Moves every time an original is kept or taken off the list, so a page that shows them reads again.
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

/// Whether `path` is a real folder: not a link, not a file.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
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

/// The lock file, removed when dropped.
struct Locked(PathBuf);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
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

    /// The lock file, taken within a few seconds or not at all. One left by a copy of the app
    /// that stopped while holding it is taken over once it is a minute old.
    fn lock(&self) -> Result<Locked, ListError> {
        std::fs::create_dir_all(&self.dir).map_err(|_| ListError::Unwritable)?;
        let path = self.dir.join(LOCK_FILE);
        for _ in 0..100 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(Locked(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if std::fs::metadata(&path).is_ok_and(|m| age(&m) > STALE_LOCK) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(ListError::Unwritable)
    }

    /// The list as it is on disk. A missing list is an empty one; nothing else is.
    fn read_list(&self) -> Result<List, ListError> {
        let path = self.list_path();
        let mut bytes = None;
        for _ in 0..20 {
            match std::fs::read(&path) {
                Ok(b) => {
                    bytes = Some(b);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(List { version: VERSION, entries: Vec::new() }),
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
            Err(_) => {
                let aside = format!("{LIST_FILE}.bad-{}", fresh_id());
                let moved = std::fs::rename(&path, self.dir.join(&aside)).is_ok();
                Err(ListError::Damaged(moved.then_some(aside)))
            }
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
    /// lock. A list that cannot be read is neither changed nor written.
    fn change<T>(&self, change: impl FnOnce(&mut List) -> (T, bool)) -> Result<T, ListError> {
        let _inside = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _between = self.lock()?;
        let mut list = self.read_list()?;
        let (out, write) = change(&mut list);
        if write {
            list.version = VERSION;
            self.write_list(&list)?;
        }
        Ok(out)
    }

    /// Every entry, oldest first, or why the list cannot be read.
    /// Reading needs no lock: a list is only ever replaced whole, by a rename.
    pub fn try_entries(&self) -> Result<Vec<Entry>, ListError> {
        self.read_list().map(|l| l.entries)
    }

    /// Every entry, oldest first; none when the list cannot be read.
    pub fn entries(&self) -> Vec<Entry> {
        self.try_entries().unwrap_or_default()
    }

    /// Writes a clean file of `bytes` into the folder, not yet an original.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn put_bytes(&self, ext: &str, bytes: &[u8]) -> io::Result<Pending> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{PENDING}{}.{ext}", fresh_id()));
        let pending = Pending { path, ext: ext.to_string(), bytes: bytes.len() as u64, kept: false };
        std::fs::write(&pending.path, bytes)?;
        Ok(pending)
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
        let out = self.change(|list| {
            let id = fresh_id();
            let name = format!("{id}.{}", pending.ext);
            let target = self.dir.join(&name);
            if std::fs::rename(&pending.path, &target).is_err() {
                return (None, false);
            }
            pending.path = target;
            let entry = Self::entry_of(id, draft, vec![name], None, false, pending.bytes);
            list.entries.push(entry.clone());
            (Some(entry), true)
        })?;
        let entry = out.ok_or_else(|| io::Error::other("the clean copy could not be named"))?;
        pending.kept = true;
        Ok(entry)
    }

    /// A tour's upload was committed and its project kept at `project`: one entry for it, in
    /// place of any earlier one for the same chapter. `only_for_this` is true only when no project
    /// was there before this save and "keep recordings" was off; it is never carried over.
    pub fn add_tour(&self, draft: Draft, project: PathBuf, only_for_this: bool, bytes: u64) -> io::Result<Entry> {
        Ok(self.change(|list| {
            let same = |e: &Entry| e.kind == Kind::Tour && e.server == draft.server && e.item_id == draft.item_id && e.chapter_id == draft.chapter_id;
            list.entries.retain(|e| !same(e));
            let entry = Self::entry_of(fresh_id(), draft, Vec::new(), Some(project), only_for_this, bytes);
            list.entries.push(entry.clone());
            (entry, true)
        })?)
    }

    /// The project in `dir` was kept by the user's own doing: it is a saved recording now, and
    /// deleting the clean copies leaves it. True when an entry was marked.
    pub fn unflag(&self, dir: &Path) -> io::Result<bool> {
        if !self.list_path().exists() {
            return Ok(false);
        }
        Ok(self.change(|list| {
            let mut any = false;
            for e in list.entries.iter_mut().filter(|e| e.project_only_for_this && e.project.as_deref() == Some(dir)) {
                e.project_only_for_this = false;
                any = true;
            }
            (any, any)
        })?)
    }

    /// "Keep recordings" was turned on: every project kept only for a stamped upload is the
    /// user's saved recording from now on.
    pub fn unflag_all(&self) -> io::Result<usize> {
        if !self.list_path().exists() {
            return Ok(0);
        }
        Ok(self.change(|list| {
            let mut n = 0;
            for e in list.entries.iter_mut().filter(|e| e.project_only_for_this) {
                e.project_only_for_this = false;
                n += 1;
            }
            (n, n > 0)
        })?)
    }

    /// Not yet: takes off the entry of a tour's chapter.
    pub fn forget_tour(&self, _server: &str, _tour_id: &str, _chapter_id: &str) -> io::Result<bool> {
        Ok(false)
    }

    fn entry_of(id: String, d: Draft, files: Vec<String>, project: Option<PathBuf>, only: bool, bytes: u64) -> Entry {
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
            project_only_for_this: only,
            bytes,
            created_at_ms: now_ms(),
            stored_stamped: d.stored_stamped,
            content_type: d.content_type,
            width: d.width,
            height: d.height,
            duration_ms: d.duration_ms,
        }
    }

    /// What the clean originals take now. Entries whose file or project is gone are taken off
    /// the list on the way (a project removed on the Tours page, a tour deleted). Counts only
    /// what is listed: the originals' files, and the projects kept only for their stamped upload.
    pub fn usage(&self) -> Usage {
        if !self.list_path().exists() {
            return Usage::default();
        }
        let gone = |e: &Entry| match e.kind {
            Kind::Tour => !e.project.as_ref().is_some_and(|p| real_dir(p)),
            _ => e.files.is_empty() || e.files.iter().any(|f| !self.dir.join(f).is_file()),
        };
        let entries = self
            .change(|list| {
                let before = list.entries.len();
                list.entries.retain(|e| !gone(e));
                let pruned = list.entries.len() != before;
                (list.entries.clone(), pruned)
            })
            .unwrap_or_else(|_| self.entries());
        let mut usage = Usage::default();
        for e in entries {
            match e.kind {
                Kind::Tour if e.project_only_for_this => {
                    if let Some(p) = e.project.as_deref().filter(|p| real_dir(p)) {
                        usage.bytes = usage.bytes.saturating_add(crate::project::Store::project_bytes(p));
                        usage.count += 1;
                        usage.recordings += 1;
                    }
                }
                Kind::Tour => {}
                _ => {
                    let bytes: u64 = e.files.iter().filter_map(|f| std::fs::symlink_metadata(self.dir.join(f)).ok()).filter(|m| m.is_file()).map(|m| m.len()).sum();
                    usage.bytes = usage.bytes.saturating_add(bytes);
                    usage.count += 1;
                }
            }
        }
        usage
    }

    /// Deletes every clean original: the files the app named in this folder, and the projects
    /// kept only for a stamped tour that lie in the saved recordings at `store_root` (through
    /// `remove_project`, the saved recordings' own removal). What is deleted is deleted, not moved
    /// to the recycle bin. A half-kept file younger than an hour belongs to an upload still going
    /// and stays. An entry whose project is anywhere else is dropped from the list, never
    /// deleted. With a list that cannot be read nothing is deleted. Answers how many originals
    /// were deleted, or the page's sentence.
    pub fn delete_all(&self, store_root: Option<&Path>, remove_project: &dyn Fn(&Path) -> bool) -> Result<usize, String> {
        if !self.dir.exists() {
            return Ok(0);
        }
        if !real_dir(&self.dir) {
            return Err(NOT_ALL_DELETED.to_string());
        }
        let in_store = |p: &Path| store_root.is_some_and(|root| p.starts_with(root));
        let result = self.change(|list| {
            let mut deleted = 0;
            let mut failed = false;
            let mut kept = Vec::new();
            for e in list.entries.drain(..) {
                match (e.kind, e.project.clone()) {
                    (Kind::Tour, Some(dir)) if e.project_only_for_this && in_store(&dir) => {
                        if remove_project(&dir) {
                            deleted += 1;
                        } else {
                            failed = true;
                            kept.push(e);
                        }
                    }
                    // Kept only for this, but not where saved recordings are: not this app's to delete.
                    (Kind::Tour, Some(_)) if e.project_only_for_this => {}
                    (Kind::Tour, _) => kept.push(e),
                    _ => {}
                }
            }
            if let Ok(read) = std::fs::read_dir(&self.dir) {
                for f in read.flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    let Ok(meta) = std::fs::symlink_metadata(f.path()) else { continue };
                    if !meta.is_file() {
                        continue;
                    }
                    let original = name.starts_with(ORIGINAL);
                    let left_over = (name.starts_with(PENDING) || (name.starts_with(&format!("{LIST_FILE}.")) && name.ends_with(".tmp"))) && age(&meta) > LEFT_OVER;
                    if !(original || left_over) {
                        continue;
                    }
                    match std::fs::remove_file(f.path()) {
                        Ok(()) => deleted += usize::from(original),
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
            Err(_) => Err(LIST_UNREADABLE.to_string()),
        }
    }
}

/// Shares the stamped `item` (its file and preview carry the stamp) and keeps `clean`, its clean
/// original already written into the folder, once the site has committed the item. A clean copy
/// that could not be written or kept never fails the share: [`crate::publish::share::Shared::kept_clean`]
/// says so, and the window tells it once. A share that fails leaves no original behind.
#[allow(clippy::too_many_arguments)]
pub fn share_and_keep(
    server: &str,
    token: &str,
    item: &crate::publish::share::Item,
    access: &crate::publish::access::Access,
    stamping: &Stamping,
    originals: Option<&Originals>,
    clean: io::Result<Pending>,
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
        (Some(o), Ok(pending)) => o.commit(pending, draft).is_ok(),
        _ => false,
    };
    if !kept {
        eprintln!("Clean originals: a clean copy could not be kept (1 item).");
    }
    shared.kept_clean = Some(kept);
    Ok(shared)
}

/// "Keep recordings" was turned on: the projects kept only for stamped uploads are the user's
/// saved recordings from now on. Off the calling thread; nothing is said.
pub fn keep_turned_on() {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        if let Some(o) = Originals::here() {
            let _ = o.unflag_all();
        }
    });
}

/// Said when some clean originals could not be deleted. Wording proposed, for approval.
pub const NOT_ALL_DELETED: &str = "Some clean copies could not be deleted. Close anything that has them open and try again.";
/// Said when the list of clean copies cannot be read, so nothing was deleted. Proposed, for approval.
pub const LIST_UNREADABLE: &str = "Mythicshot could not read its list of clean copies, so nothing was deleted. Try again in a moment.";

#[cfg(test)]
mod tests;
