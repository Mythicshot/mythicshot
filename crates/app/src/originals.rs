//! The clean originals of stamped uploads (Plan 7d).
//!
//! When a workspace's uploads carry the Mythicshot stamp (on its trial, as `GET /api/v1/me` says
//! with `stamp_uploads`), only the uploaded copy is stamped. The clean version is kept here, with
//! a list of what each one belongs to, so that it can later replace its stamped upload:
//!
//! - an image: the clean picture as a PNG file in this folder;
//! - a clip: the clean MP4 or GIF, made in the same pass as the stamped one;
//! - a tour: its project in the saved recordings, kept even when "keep recordings" is off. The
//!   list names the project's folder; the file is the project itself, not a copy.
//!
//! The folder is `originals` in the app's local data folder (beside `projects`), which does not
//! roam and belongs to the current Windows account alone, like every other private file of the
//! app. The list is `originals.json`: a new file is written beside it and renamed over it, so a
//! crash mid-write leaves the old list or the new one, never half of one. It holds addresses of
//! the configured site and links of shared items, never a sign-in token or a storage address. An
//! entry is added only once the site has committed the upload. Nothing about originals is logged
//! beyond counts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// The list's file name in the originals folder.
pub const LIST_FILE: &str = "originals.json";
/// What a file being written starts with: not yet an original, removed when its upload fails.
const PENDING: &str = ".pending-";
/// The list's format.
const VERSION: u32 = 1;

/// That uploads are to be stamped, and for which workspace: from the account answer the window
/// already has (`stamp_uploads` true). None everywhere else: no stamp, every request as before.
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
    /// A tour whose project was kept only because the upload was stamped ("keep recordings" off):
    /// deleting the clean originals removes it too. Otherwise it is a saved recording like any.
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

/// What the clean originals take now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub bytes: u64,
    pub count: usize,
}

/// One list is written at a time, whichever job keeps an original.
static LIST_LOCK: Mutex<()> = Mutex::new(());

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A name no other file of this run or of another one takes: the time, the process and a count.
fn fresh_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("o-{}-{}-{}", now_ms(), std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// The clean originals' folder.
#[derive(Debug, Clone)]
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

    fn read_list(&self) -> List {
        match std::fs::read(self.list_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => List::default(),
        }
    }

    /// Writes the list beside itself and renames it over the old one.
    fn write_list(&self, list: &List) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let text = serde_json::to_vec_pretty(list).map_err(io::Error::other)?;
        let tmp = self.dir.join(format!("{LIST_FILE}.{}.tmp", fresh_id()));
        let written = (|| {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&text)?;
            f.sync_all()
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        // A file that something else holds open for a moment (a virus scan) is tried again.
        let mut last = None;
        for _ in 0..20 {
            match std::fs::rename(&tmp, self.list_path()) {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(e),
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = std::fs::remove_file(&tmp);
        Err(last.unwrap_or_else(|| io::Error::other("the list could not be renamed")))
    }

    /// Every entry, oldest first. A list that is missing or cannot be read is empty.
    pub fn entries(&self) -> Vec<Entry> {
        self.read_list().entries
    }

    /// Writes a clean file of `bytes` into the folder, not yet an original.
    pub fn put_bytes(&self, ext: &str, bytes: &[u8]) -> io::Result<Pending> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{PENDING}{}.{ext}", fresh_id()));
        let pending = Pending { path, ext: ext.to_string(), bytes: bytes.len() as u64, kept: false };
        std::fs::write(&pending.path, bytes)?;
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
    /// entry goes on the list. On an error the file is removed and the list is as it was.
    pub fn commit(&self, mut pending: Pending, draft: Draft) -> io::Result<Entry> {
        let _one = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let id = fresh_id();
        let name = format!("{id}.{}", pending.ext);
        std::fs::rename(&pending.path, self.dir.join(&name))?;
        pending.path = self.dir.join(&name);
        let entry = Self::entry_of(id, draft, vec![name], None, false, pending.bytes);
        let mut list = self.read_list();
        list.version = VERSION;
        list.entries.push(entry.clone());
        self.write_list(&list)?;
        pending.kept = true;
        Ok(entry)
    }

    /// A tour's upload was committed and its project kept at `project`: one entry for it. An
    /// update of a tour already listed replaces that entry (the project was saved over).
    pub fn add_tour(&self, draft: Draft, project: PathBuf, only_for_this: bool, bytes: u64) -> io::Result<Entry> {
        let _one = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.read_list();
        list.version = VERSION;
        let same = |e: &Entry| e.kind == Kind::Tour && e.server == draft.server && e.item_id == draft.item_id && e.chapter_id == draft.chapter_id;
        // Kept only for this before stays so: an update with "keep recordings" on does not make
        // the stamped upload's own project a saved recording the user never asked for.
        let was_only = list.entries.iter().any(|e| same(e) && e.project_only_for_this);
        list.entries.retain(|e| !same(e));
        let entry = Self::entry_of(fresh_id(), draft, Vec::new(), Some(project), only_for_this || was_only, bytes);
        list.entries.push(entry.clone());
        self.write_list(&list)?;
        Ok(entry)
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

    /// What the clean originals take: every file in the folder but the list (a file a crash left
    /// half-kept included), and the projects kept only for a stamped tour, as they are now.
    pub fn usage(&self) -> Usage {
        let mut usage = Usage::default();
        if let Ok(read) = std::fs::read_dir(&self.dir) {
            for e in read.flatten() {
                let name = e.file_name();
                if name == LIST_FILE {
                    continue;
                }
                if let Ok(meta) = std::fs::symlink_metadata(e.path())
                    && meta.is_file()
                {
                    usage.bytes = usage.bytes.saturating_add(meta.len());
                    usage.count += usize::from(!name.to_string_lossy().starts_with('.') && !name.to_string_lossy().ends_with(".tmp"));
                }
            }
        }
        for e in self.entries() {
            if e.kind == Kind::Tour && e.project_only_for_this && e.project.as_ref().is_some_and(|p| p.is_dir()) {
                usage.bytes = usage.bytes.saturating_add(crate::project::Store::project_bytes(e.project.as_deref().unwrap_or(Path::new(""))));
                usage.count += 1;
            }
        }
        usage
    }

    /// Deletes every clean original: the folder's files, and the projects kept only for a stamped
    /// tour (through `remove_project`, the saved recordings' own removal). What is deleted is
    /// deleted, not moved to the recycle bin. The list keeps only tours whose projects are saved
    /// recordings anyway. Answers how many originals were deleted, or a sentence for a failure.
    pub fn delete_all(&self, remove_project: &dyn Fn(&Path) -> bool) -> Result<usize, String> {
        let _one = LIST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.read_list();
        let mut deleted = 0;
        let mut failed = false;
        let mut kept = Vec::new();
        for e in list.entries.drain(..) {
            match (e.kind, &e.project) {
                (Kind::Tour, Some(dir)) if e.project_only_for_this => {
                    if remove_project(dir) {
                        deleted += 1;
                    } else {
                        failed = true;
                        kept.push(e);
                    }
                }
                (Kind::Tour, _) => kept.push(e),
                _ => {}
            }
        }
        // Every file of the folder but the list: originals, and anything a crash left half-kept.
        if let Ok(read) = std::fs::read_dir(&self.dir) {
            for e in read.flatten() {
                if e.file_name() == LIST_FILE {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
                if !meta.is_file() {
                    continue;
                }
                match std::fs::remove_file(e.path()) {
                    Ok(()) => deleted += usize::from(!e.file_name().to_string_lossy().starts_with('.')),
                    Err(_) => failed = true,
                }
            }
        }
        list.version = VERSION;
        list.entries = kept;
        if self.write_list(&list).is_err() {
            failed = true;
        }
        if failed { Err(NOT_ALL_DELETED.to_string()) } else { Ok(deleted) }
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

/// Said when some clean originals could not be deleted. Wording proposed, for approval.
pub const NOT_ALL_DELETED: &str = "Some clean copies could not be deleted. Close anything that has them open and try again.";

#[cfg(test)]
mod tests;
