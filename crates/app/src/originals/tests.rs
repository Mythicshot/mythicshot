use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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

fn tour(item: &str) -> Draft {
    Draft { link: None, content_type: None, width: None, height: None, chapter_id: Some("ch_1".into()), ..draft(Kind::Tour, item) }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    names.sort();
    names
}

fn age_by(path: &Path, by: Duration) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - by).unwrap();
}

fn project_in(root: &Path, name: &str) -> PathBuf {
    let p = root.join(name);
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("project.json"), b"0123456789").unwrap();
    p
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
    assert!(entry.files[0].starts_with("o-") && entry.files[0].ends_with(".png"));
    assert_eq!(std::fs::read(o.dir().join(&entry.files[0])).unwrap(), b"clean picture");
    assert_eq!(o.entries(), vec![entry.clone()]);
    assert_eq!(o.usage(), Usage { bytes: 13, count: 1, recordings: 0 });
    assert_eq!(files_in(o.dir()), vec![entry.files[0].clone(), LIST_FILE.to_string()], "no temporary or lock file is left");
}

#[test]
fn an_upload_that_never_committed_leaves_no_file_and_no_entry() {
    let (_t, o) = folder();
    drop(o.put_bytes("png", b"clean").unwrap());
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

// ---- A list that cannot be read is never written over ----

#[test]
fn a_damaged_list_is_moved_aside_and_never_written_over() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"one").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    std::fs::write(o.dir().join(LIST_FILE), b"{\"version\":1,\"entr").unwrap();
    assert!(matches!(o.try_entries(), Err(ListError::Damaged(Some(_)))));
    let aside: Vec<String> = files_in(o.dir()).into_iter().filter(|n| n.starts_with(&format!("{LIST_FILE}.bad-"))).collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read(o.dir().join(&aside[0])).unwrap(), b"{\"version\":1,\"entr", "kept as it was");
    // With it moved aside, a new list starts; the damaged one is never touched again.
    o.commit(o.put_bytes("png", b"two").unwrap(), draft(Kind::Image, "med_2")).unwrap();
    assert_eq!(o.entries().len(), 1);
    assert_eq!(std::fs::read(o.dir().join(&aside[0])).unwrap(), b"{\"version\":1,\"entr");
}

#[test]
fn a_list_of_a_newer_format_is_left_alone() {
    let (_t, o) = folder();
    std::fs::create_dir_all(o.dir()).unwrap();
    let newer = br#"{"version":2,"entries":[{"id":"o-1","something":"new"}]}"#;
    std::fs::write(o.dir().join(LIST_FILE), newer).unwrap();
    assert_eq!(o.try_entries(), Err(ListError::Newer(2)));
    // Keeping refuses; the clean file is not left behind; the list is untouched.
    assert!(o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).is_err());
    assert!(o.add_tour(tour("tour_1"), PathBuf::from("p"), false, 1).is_err());
    assert_eq!(o.delete_all(None, &|_| true), Err(LIST_UNREADABLE.to_string()));
    assert_eq!(std::fs::read(o.dir().join(LIST_FILE)).unwrap(), newer);
    assert_eq!(files_in(o.dir()), vec![LIST_FILE.to_string()]);
}

#[cfg(windows)]
#[test]
fn a_busy_list_fails_the_change_and_deletes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_t, o) = folder();
    let kept = o.commit(o.put_bytes("png", b"one").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let before = std::fs::read(o.dir().join(LIST_FILE)).unwrap();
    // Held open with no sharing: nobody can read it meanwhile.
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(o.dir().join(LIST_FILE)).unwrap();
    assert_eq!(o.try_entries(), Err(ListError::Busy));
    assert!(o.commit(o.put_bytes("png", b"two").unwrap(), draft(Kind::Image, "med_2")).is_err(), "a failure to keep");
    assert_eq!(o.delete_all(None, &|_| true), Err(LIST_UNREADABLE.to_string()));
    drop(held);
    assert_eq!(std::fs::read(o.dir().join(LIST_FILE)).unwrap(), before);
    assert!(o.dir().join(&kept.files[0]).exists(), "nothing was deleted");
    assert_eq!(o.entries(), vec![kept]);
}

// ---- The lock ----

#[test]
fn many_keepers_at_once_lose_no_entry() {
    let (_t, o) = folder();
    std::thread::scope(|s| {
        for t in 0..4 {
            let o = o.clone();
            s.spawn(move || {
                for i in 0..10 {
                    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, &format!("med_{t}_{i}"))).unwrap();
                }
            });
        }
    });
    assert_eq!(o.entries().len(), 40);
}

#[test]
fn another_copy_of_the_app_holding_the_lock_is_waited_for_and_a_stale_lock_is_taken_over() {
    let (_t, o) = folder();
    std::fs::create_dir_all(o.dir()).unwrap();
    let lock = o.dir().join("originals.lock");
    std::fs::write(&lock, b"").unwrap();
    let o2 = o.clone();
    let keeper = std::thread::spawn(move || o2.commit(o2.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).map(|_| ()));
    std::thread::sleep(Duration::from_millis(300));
    assert!(o.entries().is_empty(), "it waits while the other copy holds the list");
    std::fs::remove_file(&lock).unwrap();
    keeper.join().unwrap().unwrap();
    assert_eq!(o.entries().len(), 1);
    // A lock a stopped copy left a minute ago is taken over.
    std::fs::write(&lock, b"").unwrap();
    age_by(&lock, Duration::from_secs(120));
    o.commit(o.put_bytes("png", b"y").unwrap(), draft(Kind::Image, "med_2")).unwrap();
    assert_eq!(o.entries().len(), 2);
}

// ---- Tours: only what exists for the stamped upload alone is ever deleted ----

#[test]
fn a_tour_entry_is_marked_only_as_its_save_says_and_never_carries_the_mark_over() {
    let (t, o) = folder();
    let project = project_in(t.path(), "p");
    o.add_tour(tour("tour_1"), project.clone(), true, 100).unwrap();
    assert!(o.entries()[0].project_only_for_this);
    // An update of it: the project existed before that save, so it is not marked any more.
    let again = o.add_tour(tour("tour_1"), project.clone(), false, 120).unwrap();
    assert_eq!(o.entries(), vec![again.clone()]);
    assert!(!again.project_only_for_this);
}

#[test]
fn unflagging_makes_a_project_a_saved_recording() {
    let (t, o) = folder();
    let (a, b) = (project_in(t.path(), "a"), project_in(t.path(), "b"));
    o.add_tour(tour("tour_a"), a.clone(), true, 1).unwrap();
    o.add_tour(tour("tour_b"), b.clone(), true, 1).unwrap();
    assert!(o.unflag(&a).unwrap());
    assert!(!o.unflag(&a).unwrap(), "once is enough");
    let marked = |o: &Originals| o.entries().iter().filter(|e| e.project_only_for_this).count();
    assert_eq!(marked(&o), 1);
    assert_eq!(o.unflag_all().unwrap(), 1);
    assert_eq!(marked(&o), 0);
    // Nothing kept: nothing to unflag, and no list is made for it.
    let (_t2, empty) = folder();
    assert!(!empty.unflag(&a).unwrap());
    assert_eq!(empty.unflag_all().unwrap(), 0);
    assert!(!empty.dir().exists());
}

#[test]
fn deleting_them_all_deletes_only_what_the_app_named_and_the_projects_kept_only_for_them() {
    let (t, o) = folder();
    let store = t.path().join("projects");
    o.commit(o.put_bytes("png", b"image").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    o.commit(o.put_bytes("gif", b"clip").unwrap(), draft(Kind::Clip, "med_2")).unwrap();
    // A file somebody put here, an upload in flight, and leftovers of a crash an hour old.
    std::fs::write(o.dir().join("notes.txt"), b"mine").unwrap();
    std::fs::write(o.dir().join(".pending-o-9-9-1.png"), b"in flight").unwrap();
    let old_pending = o.dir().join(".pending-o-9-9-2.png");
    std::fs::write(&old_pending, b"half").unwrap();
    age_by(&old_pending, Duration::from_secs(7200));
    let old_tmp = o.dir().join(format!("{LIST_FILE}.o-9-9-3.tmp"));
    std::fs::write(&old_tmp, b"{").unwrap();
    age_by(&old_tmp, Duration::from_secs(7200));
    let only = project_in(&store, "p1");
    let saved_anyway = project_in(&store, "p2");
    let elsewhere = project_in(t.path(), "outside");
    o.add_tour(tour("tour_1"), only.clone(), true, 10).unwrap();
    let kept = o.add_tour(tour("tour_2"), saved_anyway.clone(), false, 10).unwrap();
    o.add_tour(tour("tour_3"), elsewhere.clone(), true, 10).unwrap();
    let removed: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
    let n = o.delete_all(Some(&store), &|dir| {
        removed.borrow_mut().push(dir.to_path_buf());
        std::fs::remove_dir_all(dir).is_ok()
    });
    assert_eq!(n, Ok(3), "two files and one project");
    assert_eq!(removed.into_inner(), vec![only.clone()]);
    assert!(saved_anyway.exists() && elsewhere.exists(), "a saved recording and anything outside the saved recordings stay");
    assert_eq!(files_in(o.dir()), vec![".pending-o-9-9-1.png".to_string(), "notes.txt".to_string(), LIST_FILE.to_string()]);
    assert_eq!(o.entries(), vec![kept], "the entry outside the store is dropped, the saved recording stays listed");
}

#[test]
fn a_project_that_cannot_be_removed_is_said_and_stays_listed() {
    let (t, o) = folder();
    let store = t.path().join("projects");
    o.add_tour(tour("tour_1"), project_in(&store, "p1"), true, 10).unwrap();
    assert_eq!(o.delete_all(Some(&store), &|_| false), Err(NOT_ALL_DELETED.to_string()));
    assert_eq!(o.entries().len(), 1);
}

#[test]
fn an_originals_folder_that_is_not_a_real_folder_is_left_alone() {
    let (t, _) = folder();
    let not_a_folder = t.path().join("originals");
    std::fs::write(&not_a_folder, b"a file").unwrap();
    let o = Originals::at(not_a_folder.clone());
    assert_eq!(o.delete_all(None, &|_| true), Err(NOT_ALL_DELETED.to_string()));
    assert_eq!(std::fs::read(&not_a_folder).unwrap(), b"a file");
}

// ---- What they take ----

#[test]
fn usage_counts_what_is_listed_and_takes_off_what_is_gone() {
    let (t, o) = folder();
    let image = o.commit(o.put_bytes("png", b"image").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    o.commit(o.put_bytes("gif", b"clip").unwrap(), draft(Kind::Clip, "med_2")).unwrap();
    let only = project_in(t.path(), "p1");
    o.add_tour(tour("tour_1"), only.clone(), true, 10).unwrap();
    o.add_tour(tour("tour_2"), project_in(t.path(), "p2"), false, 10).unwrap();
    // A stray original the list does not name counts for nothing.
    std::fs::write(o.dir().join("o-stray.png"), b"stray").unwrap();
    assert_eq!(o.usage(), Usage { bytes: 5 + 4 + 10, count: 3, recordings: 1 });
    // The image's file and the tour's project removed elsewhere: their entries go.
    std::fs::remove_file(o.dir().join(&image.files[0])).unwrap();
    std::fs::remove_dir_all(&only).unwrap();
    assert_eq!(o.usage(), Usage { bytes: 4, count: 1, recordings: 0 });
    assert_eq!(o.entries().len(), 2, "the clip and the saved recording stay listed");
}

#[test]
fn keeping_or_pruning_moves_the_epoch() {
    let (_t, o) = folder();
    let before = epoch();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    assert!(epoch() > before);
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
