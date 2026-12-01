use std::cell::RefCell;
use std::path::{Path, PathBuf};

use super::*;

fn folder() -> (tempfile::TempDir, Originals) {
    let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
    let o = Originals::at(tmp.path().join("originals"));
    (tmp, o)
}

fn draft(kind: Kind, item: &str) -> Draft {
    Draft {
        server: "https://demo.example.com".into(),
        workspace_id: Some("ws_1".into()),
        kind,
        item_id: item.into(),
        chapter_id: None,
        link: Some("https://img.example.com/i/abc".into()),
        stored_stamped: true,
        content_type: Some("image/png".into()),
        width: Some(10),
        height: Some(5),
        duration_ms: None,
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    names.sort();
    names
}

#[test]
fn nothing_kept_is_an_empty_list_and_no_space() {
    let (_t, o) = folder();
    assert!(o.entries().is_empty());
    assert_eq!(o.usage(), Usage::default());
    assert!(!o.dir().exists(), "nothing is made until something is kept");
}

#[test]
fn a_committed_original_is_listed_with_its_file() {
    let (_t, o) = folder();
    let pending = o.put_bytes("png", b"clean picture").unwrap();
    assert!(o.entries().is_empty(), "not listed before the commit");
    let entry = o.commit(pending, draft(Kind::Image, "med_1")).unwrap();
    assert_eq!(entry.files, vec![format!("{}.png", entry.id)]);
    assert_eq!(std::fs::read(o.dir().join(&entry.files[0])).unwrap(), b"clean picture");
    assert_eq!(entry.bytes, 13);
    assert_eq!(o.entries(), vec![entry.clone()]);
    assert_eq!(o.usage(), Usage { bytes: 13, count: 1 });
    assert_eq!(files_in(o.dir()), vec![entry.files[0].clone(), LIST_FILE.to_string()], "no temporary file is left");
}

#[test]
fn an_upload_that_never_committed_leaves_no_file_and_no_entry() {
    let (_t, o) = folder();
    let pending = o.put_bytes("png", b"clean").unwrap();
    drop(pending);
    assert!(o.entries().is_empty());
    assert!(files_in(o.dir()).is_empty());
}

#[test]
fn a_clip_is_moved_in_and_its_source_is_gone() {
    let (t, o) = folder();
    let src = t.path().join("clip.mp4");
    std::fs::write(&src, b"clean clip").unwrap();
    let pending = o.adopt(&src, "mp4").unwrap();
    assert!(!src.exists());
    let entry = o.commit(pending, Draft { kind: Kind::Clip, content_type: Some("video/mp4".into()), duration_ms: Some(1200), ..draft(Kind::Clip, "med_2") }).unwrap();
    assert!(entry.files[0].ends_with(".mp4"));
    assert_eq!(entry.duration_ms, Some(1200));
}

#[test]
fn the_list_survives_a_crash_mid_write() {
    let (_t, o) = folder();
    let first = o.commit(o.put_bytes("png", b"one").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    // A crash while the next list was being written leaves its temporary file, never a half list.
    std::fs::write(o.dir().join(format!("{LIST_FILE}.o-1-2-3.tmp")), b"{\"version\":1,\"entr").unwrap();
    assert_eq!(o.entries(), vec![first.clone()]);
    let second = o.commit(o.put_bytes("png", b"two").unwrap(), draft(Kind::Image, "med_2")).unwrap();
    assert_eq!(o.entries(), vec![first, second]);
    // A list that cannot be read at all reads as empty rather than failing anything.
    std::fs::write(o.dir().join(LIST_FILE), b"not json").unwrap();
    assert!(o.entries().is_empty());
}

#[test]
fn the_list_holds_no_token_and_no_storage_address() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let text = std::fs::read_to_string(o.dir().join(LIST_FILE)).unwrap();
    for field in ["server", "workspace_id", "kind", "item_id", "link", "files", "bytes", "created_at_ms", "stored_stamped"] {
        assert!(text.contains(&format!("\"{field}\"")), "{field} is recorded");
    }
    assert!(!text.contains("dp_") && !text.contains("token") && !text.contains("X-Amz"), "{text}");
}

#[test]
fn an_updated_tour_replaces_its_entry_and_stays_kept_only_for_this() {
    let (t, o) = folder();
    let project = t.path().join("projects").join("site").join("tour_1").join("ch_1");
    std::fs::create_dir_all(&project).unwrap();
    let d = Draft { chapter_id: Some("ch_1".into()), link: None, content_type: None, width: None, height: None, ..draft(Kind::Tour, "tour_1") };
    o.add_tour(d.clone(), project.clone(), true, 100).unwrap();
    // The update, saved with "keep recordings" on: the same project, still only for this upload.
    let again = o.add_tour(d.clone(), project.clone(), false, 120).unwrap();
    assert_eq!(o.entries(), vec![again.clone()]);
    assert!(again.project_only_for_this && again.bytes == 120);
    // Another chapter is an entry of its own.
    o.add_tour(Draft { chapter_id: Some("ch_2".into()), ..d }, project, false, 5).unwrap();
    assert_eq!(o.entries().len(), 2);
}

#[test]
fn deleting_them_all_deletes_files_and_only_the_projects_kept_for_them() {
    let (t, o) = folder();
    o.commit(o.put_bytes("png", b"image").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    o.commit(o.put_bytes("gif", b"clip").unwrap(), draft(Kind::Clip, "med_2")).unwrap();
    // A file a crash left half-kept is deleted too.
    std::fs::write(o.dir().join(".pending-o-9-9-9.png"), b"half").unwrap();
    let only = t.path().join("p1");
    let saved_anyway = t.path().join("p2");
    std::fs::create_dir_all(&only).unwrap();
    std::fs::create_dir_all(&saved_anyway).unwrap();
    std::fs::write(only.join("project.json"), b"0123456789").unwrap();
    let tour = |item: &str| Draft { link: None, content_type: None, width: None, height: None, chapter_id: Some("ch_1".into()), ..draft(Kind::Tour, item) };
    o.add_tour(tour("tour_1"), only.clone(), true, 10).unwrap();
    let kept = o.add_tour(tour("tour_2"), saved_anyway.clone(), false, 10).unwrap();
    assert_eq!(o.usage().count, 3, "two files and the project kept only for its tour");
    assert_eq!(o.usage().bytes, 5 + 4 + 4 + 10);
    let removed: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
    let n = o.delete_all(&|dir| {
        removed.borrow_mut().push(dir.to_path_buf());
        std::fs::remove_dir_all(dir).is_ok()
    });
    assert_eq!(n, Ok(3));
    assert_eq!(removed.into_inner(), vec![only.clone()], "only the project kept for its stamped upload");
    assert!(saved_anyway.exists());
    assert_eq!(files_in(o.dir()), vec![LIST_FILE.to_string()]);
    assert_eq!(o.entries(), vec![kept], "a tour whose project is a saved recording anyway stays listed");
    assert_eq!(o.usage(), Usage::default());
}

#[test]
fn a_project_that_cannot_be_removed_is_said_and_stays_listed() {
    let (t, o) = folder();
    let only = t.path().join("p1");
    std::fs::create_dir_all(&only).unwrap();
    let d = Draft { link: None, chapter_id: Some("ch_1".into()), ..draft(Kind::Tour, "tour_1") };
    o.add_tour(d, only, true, 10).unwrap();
    assert_eq!(o.delete_all(&|_| false), Err(NOT_ALL_DELETED.to_string()));
    assert_eq!(o.entries().len(), 1);
}

#[test]
fn stamping_is_only_a_plain_yes_of_the_site() {
    let ws = |stamp: bool, id: Option<&str>| crate::publish::Workspace { name: "W".into(), version: None, id: id.map(str::to_string), account: None, stamp_uploads: stamp };
    assert_eq!(Stamping::of(&ws(true, Some("ws_9"))), Some(Stamping { workspace_id: Some("ws_9".into()) }));
    assert_eq!(Stamping::of(&ws(true, None)), Some(Stamping { workspace_id: None }));
    assert_eq!(Stamping::of(&ws(false, Some("ws_9"))), None);
}

#[test]
fn the_folder_is_beside_the_saved_recordings_in_the_apps_own_data() {
    let dir = Originals::default_dir().unwrap();
    let projects = crate::project::Store::default_root().unwrap();
    assert_eq!(dir.parent(), projects.parent());
    assert_eq!(dir.file_name().unwrap(), "originals");
}
