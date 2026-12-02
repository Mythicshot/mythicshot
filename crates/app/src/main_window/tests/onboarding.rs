//! The first-run tour in the main window: the welcome card, the lit control and its card, what
//! a click outside does, the keys, and Help › Show me around. Drawn headless, as the window's
//! other tests draw it.

use eframe::egui;

use super::*;
use crate::onboarding::{self, Path, Stage, Target};

fn input(size: egui::Vec2, events: Vec<egui::Event>) -> egui::RawInput {
    egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), events, ..Default::default() }
}

/// One frame at `size`; every text drawn.
fn frame_at(ctx: &egui::Context, s: &mut Shared, size: egui::Vec2, events: Vec<egui::Event>) -> Vec<String> {
    fn collect(shape: &egui::Shape, into: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => into.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, into)),
            _ => {}
        }
    }
    let mut out = ctx.run_ui(input(size, events), |ui| window_ui(ui, s));
    out.textures_delta.clear();
    let mut texts = Vec::new();
    out.shapes.iter().for_each(|c| collect(&c.shape, &mut texts));
    texts
}

fn full() -> egui::Vec2 {
    egui::vec2(SIZE[0], SIZE[1])
}

fn click(at: egui::Pos2) -> Vec<Vec<egui::Event>> {
    let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    vec![vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)], vec![]]
}

fn key(k: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]
}

#[test]
fn the_welcome_card_shows_over_the_window_with_both_choices() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    let texts = frame_at(&ctx, &mut s, full(), vec![]);
    for word in [onboarding::WELCOME_TITLE, onboarding::WELCOME_TEXT, onboarding::LOCAL_CHOICE, onboarding::LOCAL_CHOICE_TEXT, onboarding::LOCAL_STEPS, onboarding::CLOUD_CHOICE, onboarding::CLOUD_STEPS, onboarding::SKIP_TOUR, onboarding::WELCOME_NOTE] {
        assert!(texts.iter().any(|t| t == word), "{word:?} missing in {texts:?}");
    }
    // Esc is Skip.
    frame_at(&ctx, &mut s, full(), key(egui::Key::Escape));
    assert_eq!(s.tour.stage, Stage::Off);
    assert!(s.tour.take_seen());
}

#[test]
fn the_lit_rectangle_is_the_controls_and_follows_a_resize() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    let ctx = crate::theme::test_context();
    let mut seen = Vec::new();
    for size in [full(), egui::vec2(MIN_SIZE[0], MIN_SIZE[1]), full()] {
        frame_at(&ctx, &mut s, size, vec![]);
        let texts = frame_at(&ctx, &mut s, size, vec![]);
        let tiles = onboarding::rect_of(&ctx, Target::Tiles).expect("the tiles were marked");
        assert_eq!(onboarding::lit_rect(&ctx), Some(tiles), "at {size:?}");
        assert!(texts.iter().any(|t| t == "Take a screenshot") && texts.iter().any(|t| t == "Step 1 of 5"), "{texts:?}");
        assert!(texts.iter().any(|t| t == onboarding::TRY_IT));
        seen.push(tiles);
    }
    assert_ne!(seen[0], seen[1], "a narrower window moves the tiles, and the light with them");
    assert_eq!(seen[0], seen[2]);
}

#[test]
fn clicks_outside_the_card_and_the_lit_control_are_ignored_and_the_lit_control_works() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    frame_at(&ctx, &mut s, full(), vec![]);
    // The sidebar's Tours entry is in the dimmed part: nothing happens.
    let tours = egui::pos2(60.0, 80.0);
    for events in click(tours) {
        frame_at(&ctx, &mut s, full(), events);
    }
    assert_eq!(s.nav.page(), Page::Home);
    assert_eq!(s.tour.stage, Stage::Showing(0));
    // The lit Region tile is the person's own capture: it runs, and the tour follows it.
    let tiles = onboarding::rect_of(&ctx, Target::Tiles).unwrap();
    for events in click(tiles.left_center() + egui::vec2(20.0, 0.0)) {
        frame_at(&ctx, &mut s, full(), events);
    }
    assert_eq!(s.capture, Some(Command::Region));
    assert_eq!(s.tour.stage, Stage::Capturing);
}

#[test]
fn enter_and_right_go_on_left_goes_back_and_escape_skips() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    frame_at(&ctx, &mut s, full(), key(egui::Key::ArrowRight));
    assert_eq!(s.tour.stage, Stage::Showing(1));
    frame_at(&ctx, &mut s, full(), key(egui::Key::Enter));
    assert_eq!(s.tour.stage, Stage::Showing(2));
    frame_at(&ctx, &mut s, full(), key(egui::Key::ArrowLeft));
    assert_eq!(s.tour.stage, Stage::Showing(1));
    frame_at(&ctx, &mut s, full(), key(egui::Key::Escape));
    assert_eq!(s.tour.stage, Stage::Off);
    assert!(s.tour.take_seen());
}

#[test]
fn help_show_me_around_starts_the_tour_again() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Preferences);
    let mut out = PageOut::default();
    s.menu_entry(Entry::ShowMeAround, &mut out);
    s.take(out);
    assert_eq!(s.tour.stage, Stage::Welcome);
    assert_eq!(s.nav.page(), Page::Home);
}

#[test]
fn leaving_the_steps_page_hides_the_tour_and_resume_brings_it_back() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    // A page switch the tour did not make (the menu, say).
    s.nav.go(Page::Tours);
    frame_at(&ctx, &mut s, full(), vec![]);
    let texts = frame_at(&ctx, &mut s, full(), vec![]);
    assert_eq!(s.tour.stage, Stage::Paused(0));
    assert!(texts.iter().any(|t| t == onboarding::PAUSED) && texts.iter().any(|t| t == onboarding::RESUME), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Take a screenshot"), "no card over the wrong page");
    s.tour.resume();
    frame_at(&ctx, &mut s, full(), vec![]);
    assert_eq!((s.nav.page(), s.tour.stage), (Page::Home, Stage::Showing(0)));
}

#[test]
fn try_it_now_waits_while_something_is_busy() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    s.busy = true;
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    frame_at(&ctx, &mut s, full(), vec![]);
    let at = onboarding::button_rect(&ctx, onboarding::TRY_IT).expect("Try it now is drawn").center();
    for events in click(at) {
        frame_at(&ctx, &mut s, full(), events);
    }
    assert_eq!((s.capture, s.tour.stage), (None, Stage::Showing(0)));
    s.busy = false;
    frame_at(&ctx, &mut s, full(), vec![]);
    for events in click(at) {
        frame_at(&ctx, &mut s, full(), events);
    }
    assert_eq!((s.capture, s.tour.stage), (Some(Command::Region), Stage::Capturing));
}

#[test]
fn tab_reaches_only_the_card_and_the_lit_control() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    s.tour.choose(Path::Local);
    let ctx = crate::theme::test_context();
    frame_at(&ctx, &mut s, full(), vec![]);
    for _ in 0..12 {
        frame_at(&ctx, &mut s, full(), key(egui::Key::Tab));
        frame_at(&ctx, &mut s, full(), vec![]);
        let Some(id) = ctx.memory(|m| m.focused()) else { continue };
        let rect = ctx.read_response(id).map(|r| r.rect).expect("the focused widget");
        let card = onboarding::card_rect(&ctx).expect("the card");
        let lit = onboarding::lit_rect(&ctx).expect("the light").expand(8.0);
        assert!(card.contains_rect(rect) || lit.contains_rect(rect), "focus on a dimmed control: {rect:?} (card {card:?}, lit {lit:?})");
    }
}

#[test]
fn the_welcome_card_keeps_skip_reachable_in_the_smallest_window() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = shared(tmp.path());
    s.nav.request(Page::Home);
    s.tour.welcome();
    let ctx = crate::theme::test_context();
    let small = egui::vec2(MIN_SIZE[0], MIN_SIZE[1]);
    frame_at(&ctx, &mut s, small, vec![]);
    frame_at(&ctx, &mut s, small, vec![]);
    let skip = onboarding::button_rect(&ctx, onboarding::SKIP_TOUR).expect("Skip the tour is drawn");
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, small).contains_rect(skip), "{skip:?}");
    for events in click(skip.center()) {
        frame_at(&ctx, &mut s, small, events);
    }
    assert_eq!(s.tour.stage, Stage::Off);
}
