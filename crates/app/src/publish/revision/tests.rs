use std::cell::Cell;
use std::time::{Duration, Instant};

use super::*;

/// A site that answers `now`, counting how often it was asked.
struct StandIn {
    now: Result<Option<u64>, String>,
    asked: Cell<usize>,
}

impl StandIn {
    fn at(now: Option<u64>) -> StandIn {
        StandIn { now: Ok(now), asked: Cell::new(0) }
    }
}

impl Revisions for StandIn {
    fn current(&self, tour_id: &str) -> Result<Option<u64>, String> {
        assert_eq!(tour_id, "tour_1");
        self.asked.set(self.asked.get() + 1);
        self.now.clone()
    }
}

#[test]
fn only_a_revision_that_moved_on_since_the_last_upload_asks_first() {
    // Unchanged: no question.
    assert_eq!(check(Some(3), &StandIn::at(Some(3)), "tour_1"), Check::Go);
    // Changed on the site (edited in the web editor): ask.
    assert_eq!(check(Some(3), &StandIn::at(Some(5)), "tour_1"), Check::Ask);
    // An older site says nothing: as today.
    assert_eq!(check(Some(3), &StandIn::at(None), "tour_1"), Check::Go);
    // A site that cannot be asked: as today; the update itself says what is wrong.
    assert_eq!(check(Some(3), &StandIn { now: Err("no answer".into()), asked: Cell::new(0) }, "tour_1"), Check::Go);
    // A project that remembers none (saved by an earlier version, or an older site): the site
    // is not even asked.
    let site = StandIn::at(Some(5));
    assert_eq!(check(None, &site, "tour_1"), Check::Go);
    assert_eq!(site.asked.get(), 0);
}

/// Poll `g` until the check ended.
fn settle<T>(g: &mut Guard<T>) -> Polled<T> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match g.poll() {
            Polled::Waiting => {
                assert!(Instant::now() < deadline, "the check did not end");
                std::thread::sleep(Duration::from_millis(2));
            }
            done => return done,
        }
    }
}

#[test]
fn an_update_waits_for_the_check_and_a_changed_tour_waits_for_the_answer() {
    let sent = std::sync::atomic::AtomicUsize::new(0);
    let send = |what: &str| {
        assert_eq!(what, "update");
        sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    };
    // Unchanged: the update goes, without a question.
    let mut g = Guard::begin("update", || check(Some(3), &StandIn::at(Some(3)), "tour_1"));
    match settle(&mut g) {
        Polled::Go(what) => send(what),
        other => panic!("{other:?}"),
    }
    assert!(!g.asking());
    assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Changed: the question, and Cancel sends nothing, ever.
    let mut g = Guard::begin("update", || check(Some(3), &StandIn::at(Some(4)), "tour_1"));
    assert_eq!(settle(&mut g), Polled::Ask);
    assert!(g.asking());
    assert_eq!(g.answer(false), None);
    assert!(!g.asking());
    assert_eq!(g.poll(), Polled::Waiting, "nothing is left to send");
    assert_eq!(g.answer(true), None, "a late answer sends nothing either");
    assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Changed, and "Replace changes": the update goes.
    let mut g = Guard::begin("update", || check(Some(3), &StandIn::at(Some(4)), "tour_1"));
    assert_eq!(settle(&mut g), Polled::Ask);
    send(g.answer(true).expect("replace sends"));
    assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 2);
    // An older site: as today.
    let mut g = Guard::begin("update", || check(Some(3), &StandIn::at(None), "tour_1"));
    assert_eq!(settle(&mut g), Polled::Go("update"));
}

#[test]
fn the_question_names_the_consequence_and_cancel_is_the_default() {
    assert_eq!(CHANGED_TEXT, "This tour was changed on the site since you uploaded it from this computer. Updating from this computer replaces those changes.");
    assert_eq!((KEEP, REPLACE), ("Cancel", "Replace changes"));
}
