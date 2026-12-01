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

/// The originals folder's files but the lock, which stays for good.
fn files_but_lock(dir: &Path) -> Vec<String> {
    files_in(dir).into_iter().filter(|n| n != "originals.lock").collect()
}

#[test]
fn nothing_kept_is_an_empty_list_and_no_space() {
    let (_t, o) = folder();
    assert!(o.entries().is_empty());
    assert_eq!((o.usage().count, o.usage().bytes), (0, 0));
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
    assert_eq!((o.usage().count, o.usage().bytes), (1, 13));
    assert_eq!(files_but_lock(o.dir()), vec![entry.files[0].clone(), LIST_FILE.to_string()], "no temporary file is left");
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
fn a_damaged_list_is_moved_aside_only_by_a_change_under_the_lock() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"one").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let damaged = b"{\"version\":1,\"entr";
    std::fs::write(o.dir().join(LIST_FILE), damaged).unwrap();
    // A read without the lock never moves it.
    assert!(matches!(o.try_entries(), Err(ListError::Damaged(_))));
    assert_eq!(std::fs::read(o.dir().join(LIST_FILE)).unwrap(), damaged, "left where it is by a read");
    assert!(o.usage().count <= 1);
    // A change moves it aside, kept as it was, and starts a new list.
    o.commit(o.put_bytes("png", b"two").unwrap(), draft(Kind::Image, "med_2")).unwrap();
    let aside: Vec<String> = files_in(o.dir()).into_iter().filter(|n| n.starts_with(&format!("{LIST_FILE}.bad-"))).collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read(o.dir().join(&aside[0])).unwrap(), damaged);
    assert_eq!(o.entries().len(), 1);
}

#[test]
fn a_list_of_a_newer_format_is_left_alone_and_says_so() {
    let (_t, o) = folder();
    std::fs::create_dir_all(o.dir()).unwrap();
    let newer = br#"{"version":2,"entries":[{"id":"o-1","something":"new"}]}"#;
    std::fs::write(o.dir().join(LIST_FILE), newer).unwrap();
    assert_eq!(o.try_entries(), Err(ListError::Newer(2)));
    assert!(o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).is_err());
    assert!(o.add_tour(tour("tour_1"), PathBuf::from("p"), 1).is_err());
    assert_eq!(o.delete_all(), Err("This list of clean copies was written by a newer Mythicshot, so nothing was deleted.".to_string()));
    assert_eq!(std::fs::read(o.dir().join(LIST_FILE)).unwrap(), newer);
    assert_eq!(files_but_lock(o.dir()), vec![LIST_FILE.to_string()]);
}

#[cfg(windows)]
#[test]
fn a_busy_list_fails_the_change_and_deletes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_t, o) = folder();
    let kept = o.commit(o.put_bytes("png", b"one").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let before = std::fs::read(o.dir().join(LIST_FILE)).unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(o.dir().join(LIST_FILE)).unwrap();
    assert_eq!(o.try_entries(), Err(ListError::Busy));
    assert!(o.commit(o.put_bytes("png", b"two").unwrap(), draft(Kind::Image, "med_2")).is_err(), "a failure to keep");
    assert_eq!(o.delete_all(), Err(LIST_UNREADABLE.to_string()));
    drop(held);
    assert_eq!(std::fs::read(o.dir().join(LIST_FILE)).unwrap(), before);
    assert!(o.dir().join(&kept.files[0]).exists(), "nothing was deleted");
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

/// The lock is the system's own lock on a file that stays: another holder is waited for however
/// old the file is, and nothing is ever taken over by age.
#[test]
fn the_lock_is_a_system_lock_on_a_file_that_stays() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let lock = o.dir().join("originals.lock");
    assert!(lock.is_file(), "the lock file is never deleted");
    // Another copy of the app holds it, and has for long.
    let held = std::fs::OpenOptions::new().read(true).write(true).open(&lock).unwrap();
    held.lock().unwrap();
    held.set_modified(SystemTime::now() - Duration::from_secs(600)).unwrap();
    let o2 = o.clone();
    let keeper = std::thread::spawn(move || o2.commit(o2.put_bytes("png", b"y").unwrap(), draft(Kind::Image, "med_2")).map(|_| ()));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(o.entries().len(), 1, "it waits; an old lock is not taken over");
    held.unlock().unwrap();
    keeper.join().unwrap().unwrap();
    assert_eq!(o.entries().len(), 2);
    assert!(lock.is_file());
}

#[test]
fn a_held_lock_fails_the_change_after_about_five_seconds() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let held = std::fs::OpenOptions::new().read(true).write(true).open(o.dir().join("originals.lock")).unwrap();
    held.lock().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(o.delete_all(), Err("Mythicshot could not change its list of clean copies, so nothing was deleted.".to_string()));
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(4) && waited < Duration::from_secs(30), "{waited:?}");
    assert!(o.commit(o.put_bytes("png", b"y").unwrap(), draft(Kind::Image, "med_2")).is_err());
    held.unlock().unwrap();
    assert_eq!(o.entries().len(), 1);
}

#[test]
fn a_lock_file_that_cannot_be_made_says_the_list_could_not_be_changed() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    std::fs::remove_file(o.dir().join("originals.lock")).unwrap();
    std::fs::create_dir(o.dir().join("originals.lock")).unwrap();
    assert_eq!(o.delete_all(), Err("Mythicshot could not change its list of clean copies, so nothing was deleted.".to_string()));
    assert_eq!(o.entries().len(), 1, "nothing was deleted");
}

#[test]
fn a_read_only_lock_file_still_locks() {
    let (_t, o) = folder();
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let lock = o.dir().join("originals.lock");
    let mut perms = std::fs::metadata(&lock).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&lock, perms.clone()).unwrap();
    let kept = o.commit(o.put_bytes("png", b"y").unwrap(), draft(Kind::Image, "med_2"));
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&lock, perms).unwrap();
    assert!(kept.is_ok(), "{kept:?}");
    assert_eq!(o.entries().len(), 2);
}

#[test]
fn an_old_list_with_a_field_no_longer_known_loads_and_loses_it_at_the_next_write() {
    let (_t, o) = folder();
    std::fs::create_dir_all(o.dir()).unwrap();
    let old = r#"{"version":1,"entries":[{"id":"o-1","server":"https://demo.example.com","workspace_id":null,"kind":"tour","item_id":"tour_1","chapter_id":"ch_1","project":"C:/p","project_only_for_this":true,"bytes":10,"created_at_ms":1,"stored_stamped":true}]}"#;
    std::fs::write(o.dir().join(LIST_FILE), old).unwrap();
    assert_eq!(o.entries().len(), 1);
    o.commit(o.put_bytes("png", b"x").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let text = std::fs::read_to_string(o.dir().join(LIST_FILE)).unwrap();
    assert!(!text.contains("project_only_for_this"), "{text}");
    assert_eq!(o.entries().len(), 2);
}

// ---- Tours: a recording is never deleted by this feature ----

#[test]
fn deleting_them_all_deletes_the_apps_own_files_and_tour_entries_but_never_a_recording() {
    let (t, o) = folder();
    let store = t.path().join("projects");
    o.commit(o.put_bytes("png", b"image").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    o.commit(o.put_bytes("gif", b"clip").unwrap(), draft(Kind::Clip, "med_2")).unwrap();
    std::fs::write(o.dir().join("notes.txt"), b"mine").unwrap();
    std::fs::write(o.dir().join(".pending-o-9-9-1.png"), b"in flight").unwrap();
    let old_pending = o.dir().join(".pending-o-9-9-2.png");
    std::fs::write(&old_pending, b"half").unwrap();
    age_by(&old_pending, Duration::from_secs(7200));
    let old_tmp = o.dir().join(format!("{LIST_FILE}.o-9-9-3.tmp"));
    std::fs::write(&old_tmp, b"{").unwrap();
    age_by(&old_tmp, Duration::from_secs(7200));
    let old_bad = o.dir().join(format!("{LIST_FILE}.bad-o-9-9-4"));
    std::fs::write(&old_bad, b"{").unwrap();
    age_by(&old_bad, Duration::from_secs(7200));
    let young_bad = format!("{LIST_FILE}.bad-o-9-9-5");
    std::fs::write(o.dir().join(&young_bad), b"{").unwrap();
    // Tour entries in every state there has ever been, in the saved recordings and outside them.
    let (a, b, c) = (project_in(&store, "p1"), project_in(&store, "p2"), project_in(t.path(), "outside"));
    o.add_tour(tour("tour_1"), a.clone(), 10).unwrap();
    o.add_tour(tour("tour_2"), b.clone(), 10).unwrap();
    o.add_tour(tour("tour_3"), c.clone(), 10).unwrap();
    // No removal of anything outside the folder is even possible: delete_all takes none.
    let n = o.delete_all();
    assert_eq!(n, Ok(2), "the image and the clip");
    assert!(a.join("project.json").exists() && b.join("project.json").exists() && c.join("project.json").exists(), "every recording stays");
    assert!(o.entries().is_empty(), "the clean copies are dropped, tour entries included");
    assert_eq!(files_but_lock(o.dir()), vec![".pending-o-9-9-1.png".to_string(), "notes.txt".to_string(), LIST_FILE.to_string(), young_bad]);
}

#[cfg(windows)]
#[test]
fn a_file_that_cannot_be_deleted_keeps_its_entry() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_t, o) = folder();
    let stuck = o.commit(o.put_bytes("png", b"open").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let gone = o.commit(o.put_bytes("png", b"free").unwrap(), draft(Kind::Image, "med_2")).unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(o.dir().join(&stuck.files[0])).unwrap();
    assert_eq!(o.delete_all(), Err(NOT_ALL_DELETED.to_string()));
    drop(held);
    assert!(o.dir().join(&stuck.files[0]).exists());
    assert_eq!(o.entries(), vec![stuck], "only the one that went is taken off");
    assert!(!o.dir().join(&gone.files[0]).exists());
}

#[test]
fn an_originals_folder_that_is_not_a_real_folder_is_left_alone() {
    let (t, _) = folder();
    let not_a_folder = t.path().join("originals");
    std::fs::write(&not_a_folder, b"a file").unwrap();
    let o = Originals::at(not_a_folder.clone());
    assert_eq!(o.delete_all(), Err(LIST_UNREADABLE.to_string()));
    assert_eq!(std::fs::read(&not_a_folder).unwrap(), b"a file");
}

/// A junction where the folder should be (made without elevation by the system's own tool):
/// nothing behind it is touched.
#[cfg(windows)]
#[test]
fn an_originals_folder_that_is_a_junction_is_left_alone() {
    let (t, _) = folder();
    let elsewhere = t.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("o-1-2-3.png"), b"someone else's").unwrap();
    let link = t.path().join("originals");
    let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&elsewhere).output().is_ok_and(|o| o.status.success());
    if !made {
        eprintln!("skipped: a junction could not be made here");
        return;
    }
    let o = Originals::at(link.clone());
    assert_eq!(o.delete_all(), Err(LIST_UNREADABLE.to_string()));
    assert!(elsewhere.join("o-1-2-3.png").exists(), "nothing behind the junction was deleted");
    let _ = std::fs::remove_dir(&link);
}

// ---- What they take ----

#[test]
fn usage_counts_only_the_image_and_clip_files_and_takes_off_only_what_is_surely_gone() {
    let (t, o) = folder();
    let image = o.commit(o.put_bytes("png", b"image").unwrap(), draft(Kind::Image, "med_1")).unwrap();
    let clip = o.commit(o.put_bytes("gif", b"clip").unwrap(), draft(Kind::Clip, "med_2")).unwrap();
    let p1 = project_in(t.path(), "p1");
    o.add_tour(tour("tour_1"), p1.clone(), 10).unwrap();
    o.add_tour(tour("tour_2"), project_in(t.path(), "p2"), 10).unwrap();
    std::fs::write(o.dir().join("o-stray.png"), b"stray").unwrap();
    let u = o.usage();
    assert_eq!((u.count, u.bytes), (2, 5 + 4), "tour recordings are saved recordings, counted there");
    // Something not a file where the clip's file was: not surely gone, so the entry stays.
    std::fs::remove_file(o.dir().join(&clip.files[0])).unwrap();
    std::fs::create_dir(o.dir().join(&clip.files[0])).unwrap();
    // A file where a project's folder was: not surely gone either.
    std::fs::remove_dir_all(&p1).unwrap();
    std::fs::write(&p1, b"not a folder").unwrap();
    // The image's file really gone: its entry goes.
    std::fs::remove_file(o.dir().join(&image.files[0])).unwrap();
    o.usage();
    let left: Vec<String> = o.entries().into_iter().map(|e| e.item_id).collect();
    assert_eq!(left, vec!["med_2".to_string(), "tour_1".to_string(), "tour_2".to_string()]);
}

#[test]
fn a_tour_entry_is_removed_by_its_site_tour_and_chapter() {
    let (t, o) = folder();
    o.add_tour(tour("tour_1"), project_in(t.path(), "p1"), 1).unwrap();
    o.add_tour(Draft { chapter_id: Some("ch_2".into()), ..tour("tour_1") }, project_in(t.path(), "p2"), 1).unwrap();
    // An unstamped upload over chapter 1: its listed original is older than what is online.
    assert!(o.forget_tour("https://demo.example.com", "tour_1", "ch_1").unwrap());
    let left: Vec<Option<String>> = o.entries().into_iter().map(|e| e.chapter_id).collect();
    assert_eq!(left, vec![Some("ch_2".into())]);
    assert!(t.path().join("p1").join("project.json").exists(), "the recording stays");
}

#[test]
fn keeping_moves_the_epoch() {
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
