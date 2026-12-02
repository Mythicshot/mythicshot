use super::*;
use eframe::egui::{Pos2, Rect, pos2, vec2};
use crate::settings::Settings;

fn default_keys() -> Keys {
    Keys::of(&Settings::default(), &|_| false)
}

#[test]
fn the_welcome_card_says_what_the_mockup_says() {
    assert_eq!(WELCOME_TITLE, "Welcome to Mythicshot");
    assert_eq!(WELCOME_TEXT, "Capture your screen, record GIFs, and turn your clicks into a guided tour. How do you want to use it?");
    assert_eq!((LOCAL_CHOICE, LOCAL_CHOICE_TEXT, LOCAL_STEPS), ("On this computer only", "Record, edit and save to your own files. No account, nothing goes online.", "5 short steps"));
    assert_eq!((CLOUD_CHOICE, CLOUD_CHOICE_TEXT, CLOUD_STEPS), ("This computer and Mythicshot Cloud", "Everything above, plus share with a link. Free trial, no card needed.", "7 short steps"));
    assert_eq!(SKIP_TOUR, "Skip the tour");
    assert_eq!(WELCOME_NOTE, "You can change this any time. The tour is under Help › Show me around.");
    assert_eq!((SKIP, BACK, NEXT, FINISH), ("Skip", "Back", "Next", "Start using Mythicshot"));
    assert_eq!(SHOW_ME_AROUND, "Show me around");
}

#[test]
fn each_path_has_the_mockups_steps_in_its_order() {
    let keys = default_keys();
    assert_eq!((keys.region.as_str(), keys.record.as_str()), ("PrtSc", "Shift+PrtSc"));
    let local = steps(Path::Local, &keys);
    let shape: Vec<_> = local.iter().map(|s| (s.title, s.target, s.page, s.side)).collect();
    assert_eq!(
        shape,
        [
            ("Take a screenshot", Some(Target::Tiles), Page::Home, Side::Below),
            ("Record a GIF or a tour", Some(Target::RecordTile), Page::Home, Side::Below),
            ("Your files stay with you", Some(Target::Recent), Page::Home, Side::Above),
            ("Make it yours", Some(Target::NavPreferences), Page::Home, Side::Right),
            ("You are set", None, Page::Home, Side::Center),
        ]
    );
    let cloud = steps(Path::Cloud, &keys);
    let shape: Vec<_> = cloud.iter().map(|s| (s.title, s.target, s.page, s.side, s.code, s.add_form)).collect();
    assert_eq!(
        shape,
        [
            ("Take a screenshot", Some(Target::Tiles), Page::Home, Side::Below, false, false),
            ("Record a GIF or a tour", Some(Target::RecordTile), Page::Home, Side::Below, false, false),
            ("Connect to Mythicshot Cloud", Some(Target::NavWorkspace), Page::Home, Side::Right, false, false),
            ("Choose Mythicshot Cloud", Some(Target::AddForm), Page::Workspace, Side::Right, false, true),
            ("Type the code in your browser", Some(Target::CodeView), Page::Workspace, Side::Right, true, true),
            ("Publish and share", Some(Target::Tiles), Page::Home, Side::Below, false, false),
            ("You are set", None, Page::Home, Side::Center, false, false),
        ]
    );
}

#[test]
fn the_step_texts_are_the_mockups_words_with_the_default_shortcuts() {
    let keys = default_keys();
    let local: Vec<String> = steps(Path::Local, &keys).into_iter().map(|s| s.text).collect();
    assert_eq!(
        local,
        [
            "Click Region or press PrtSc, then drag over part of the screen. It opens in the editor, where you can add arrows and text or hide anything private.",
            "Click Record or press Shift+PrtSc. Press it again to stop. In the editor, choose Tour and every click you made becomes a step.",
            "Everything you save is in the Mythicshot folder in your Pictures. Find it again under Recent, with Show in folder.",
            "Shortcuts, where files are saved and how recordings behave are in Preferences.",
            "Press PrtSc to take your first screenshot. If you ever want to share with a link, open Workspace.",
        ]
    );
    let cloud: Vec<String> = steps(Path::Cloud, &keys).into_iter().map(|s| s.text).collect();
    assert_eq!(
        cloud[2..],
        [
            "Sharing needs an account. Open Workspace to connect this computer to yours. No account yet? You can make one in the next step, free.",
            "It is already selected. Press Sign in: Mythicshot shows a code and opens your browser.",
            "Sign in or sign up there with your email address, then type this code on the Connections page. This computer is then connected.",
            "After a capture, choose Publish to… in the editor. The link is copied for you: paste it to whoever should see it.",
            "Press PrtSc to take your first screenshot. Your free trial has 90 days and 100 MB.",
        ]
    );
}

#[test]
fn the_shortcuts_named_follow_the_settings() {
    let mut s = Settings::default();
    s.hotkeys.insert(crate::hotkeys::Action::CaptureRegion, "control+KeyQ".into());
    s.hotkeys.insert(crate::hotkeys::Action::RecordRegion, String::new());
    let keys = Keys::of(&s, &|_| false);
    assert_eq!((keys.region.as_str(), keys.record.as_str()), ("Ctrl+Q", ""));
    let texts: Vec<String> = steps(Path::Local, &keys).into_iter().map(|s| s.text).collect();
    assert!(texts[0].starts_with("Click Region or press Ctrl+Q, then drag"), "{}", texts[0]);
    // No key for Record: the step names only the tile.
    assert_eq!(texts[1], "Click Record. Click Stop on the recording bar to finish. In the editor, choose Tour and every click you made becomes a step.");
    assert!(texts[4].starts_with("Press Ctrl+Q to take your first screenshot."), "{}", texts[4]);
}

#[test]
fn the_count_and_the_side_trip_count_read_plainly() {
    assert_eq!(count(2, 5), "Step 2 of 5");
    assert_eq!(side_count(7, 2, 3), "Step 1 of 7 · 2 of 3");
}

#[test]
fn a_fresh_install_is_no_settings_file_and_no_saved_recording() {
    let dir = std::env::temp_dir().join(format!("mythicshot-test-onboarding-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(is_fresh(true, None));
    assert!(is_fresh(true, Some(&dir)), "no projects folder yet");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(is_fresh(true, Some(&dir)), "an empty one");
    std::fs::create_dir_all(dir.join("site")).unwrap();
    assert!(!is_fresh(true, Some(&dir)), "something was saved before");
    // An update: the settings file was there.
    assert!(!is_fresh(false, None));
    std::fs::remove_dir_all(&dir).unwrap();
    // What loading the settings tells: a file that is not there is a first start.
    let missing = Settings::load_with_for_test(&dir.join("settings.toml"));
    assert!(missing.first_start && !missing.onboarding_seen);
}

#[test]
fn finishing_or_skipping_marks_the_tour_seen_and_help_starts_it_again() {
    let mut t = Tour::default();
    assert!(!t.is_active());
    t.welcome();
    assert_eq!(t.stage, Stage::Welcome);
    t.skip();
    assert_eq!(t.stage, Stage::Off);
    assert!(t.take_seen(), "skipped on the welcome card");
    assert!(!t.take_seen(), "said once");
    // Help › Show me around: again, whatever was seen.
    t.welcome();
    t.choose(Path::Local);
    assert_eq!(t.stage, Stage::Showing(0));
    t.back();
    assert_eq!(t.stage, Stage::Showing(0), "no step before the first");
    for _ in 0..4 {
        t.next();
    }
    assert_eq!(t.stage, Stage::Showing(4));
    t.back();
    assert_eq!(t.stage, Stage::Showing(3));
    t.next();
    t.next();
    assert_eq!(t.stage, Stage::Off, "Start using Mythicshot ends it");
    assert!(t.take_seen());
    // Skip in the middle.
    t.welcome();
    t.choose(Path::Cloud);
    t.next();
    t.skip();
    assert_eq!(t.stage, Stage::Off);
    assert!(t.take_seen());
}

#[test]
fn navigation_steps_switch_the_page_and_open_the_add_form() {
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Cloud);
    assert_eq!(t.take_go_to(), Some(Page::Home));
    t.next();
    t.next();
    assert_eq!(t.take_go_to(), Some(Page::Home));
    t.next();
    assert_eq!(t.stage, Stage::Showing(3));
    assert_eq!(t.take_go_to(), Some(Page::Workspace));
    assert!(t.take_add_form(), "the add form, Mythicshot Cloud chosen");
    assert!(!t.take_add_form());
}

#[test]
fn nothing_is_captured_without_try_it_now_or_the_persons_own_action() {
    let mut t = Tour::default();
    t.welcome();
    assert_eq!(t.try_it(), None, "not on the welcome card");
    t.choose(Path::Local);
    t.next();
    assert_eq!(t.try_it(), None, "only at step 1");
    t.back();
    // Moving through the steps never asks for a capture by itself.
    assert_eq!(t.stage, Stage::Showing(0));
    assert_eq!(t.try_it(), Some(Command::Region), "the Region tile's own capture");
    assert_eq!(t.stage, Stage::Capturing);
    // Cancelled with Esc: step 1 again, as it was.
    assert!(t.capture_cancelled());
    assert_eq!(t.stage, Stage::Showing(0));
    assert!(!t.capture_cancelled(), "only a capture the tour waits for");
    // The person's own capture at step 1 (the lit tile, or the shortcut) is followed too.
    t.own_capture(Command::Region);
    assert_eq!(t.stage, Stage::Capturing);
    let id = eframe::egui::ViewportId::from_hash_of("editor-1");
    assert!(t.follow_into_editor(id));
    assert_eq!((t.stage, t.editor()), (Stage::InEditor, Some(id)));
    t.back_from_editor();
    assert_eq!(t.stage, Stage::Showing(1), "on to step 2");
    assert_eq!(t.take_go_to(), Some(Page::Home));
    // An editor that opens at any other step is not followed.
    assert!(!t.follow_into_editor(id));
    // A capture at another step is not taken as one to follow.
    t.own_capture(Command::Region);
    assert_eq!(t.stage, Stage::Showing(1));
}

#[test]
fn a_shortcut_capture_while_step_1_shows_is_followed_into_the_editor() {
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Cloud);
    let id = eframe::egui::ViewportId::from_hash_of("editor-2");
    assert!(t.follow_into_editor(id), "from step 1 itself");
    assert_eq!(t.stage, Stage::InEditor);
}

#[test]
fn the_side_trip_points_at_the_editors_tools_save_and_publishing_on_the_cloud_path_only() {
    let facts = EditorFacts { arrow: ("Arrow".into(), "A".into()), text: ("Text".into(), "T".into()), hide: ("Obfuscate".into(), "B".into()), save_key: "Ctrl+S".into(), folder: "C:\\Users\\Robin\\Pictures\\Mythicshot".into() };
    let local = SideTrip::new(Path::Local, 5, &facts);
    assert_eq!(local.cards.iter().map(|c| (c.title, c.target)).collect::<Vec<_>>(), [(SIDE_DRAW, Target::Tools), (SIDE_SAVE, Target::Save)]);
    let cloud = SideTrip::new(Path::Cloud, 7, &facts);
    assert_eq!(cloud.cards.iter().map(|c| (c.title, c.target)).collect::<Vec<_>>(), [(SIDE_DRAW, Target::Tools), (SIDE_SAVE, Target::Save), (SIDE_PUBLISH, Target::SendTo)]);
    assert_eq!(cloud.cards[0].text, "Pick a tool on the left: Arrow (A) and Text (T) point things out, and Obfuscate (B) hides anything private.");
    assert_eq!(cloud.cards[1].text, "Press Save in the toolbar, or Ctrl+S. The picture goes to C:\\Users\\Robin\\Pictures\\Mythicshot.");
    assert_eq!(cloud.cards[2].text, "Open Send to… and choose Publish to… to share it with a link. That works once this computer is connected, which the next steps show.");
    assert_eq!(cloud.count(), "Step 1 of 7 · 1 of 3");
}

#[test]
fn a_successful_sign_in_moves_on_from_the_code_step_and_the_step_before_it() {
    for from in [3, 4] {
        let mut t = Tour::default();
        t.welcome();
        t.choose(Path::Cloud);
        for _ in 0..from {
            t.next();
        }
        t.signed_in();
        assert_eq!(t.stage, Stage::Showing(5), "from step {}", from + 1);
    }
    // At any other step it changes nothing.
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Cloud);
    t.next();
    t.signed_in();
    assert_eq!(t.stage, Stage::Showing(1));
}

#[test]
fn the_tour_hides_off_its_page_or_behind_a_dialog_and_resumes_where_it_was() {
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Local);
    t.next();
    // Another page: hidden, waiting.
    t.observe(Page::Tours, false, true);
    assert_eq!(t.stage, Stage::Paused(1));
    t.resume();
    assert_eq!((t.stage, t.take_go_to()), (Stage::Showing(1), Some(Page::Home)));
    // A dialog over the page.
    t.observe(Page::Home, true, true);
    assert_eq!(t.stage, Stage::Paused(1));
    t.resume();
    // The window closed.
    t.observe(Page::Home, false, false);
    assert_eq!(t.stage, Stage::Paused(1));
    // On the Cloud path, opening the lit Workspace entry is the next step, and the sign-in
    // window is the code step's own.
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Cloud);
    t.next();
    t.next();
    t.observe(Page::Workspace, false, true);
    assert_eq!(t.stage, Stage::Showing(3));
    t.observe(Page::Workspace, true, true);
    assert_eq!(t.stage, Stage::Showing(4), "pressing Sign in opened the code window");
    t.observe(Page::Workspace, true, true);
    assert_eq!(t.stage, Stage::Showing(4));
    // While the capture is on screen the closed window is expected.
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Local);
    t.try_it();
    t.observe(Page::Home, false, false);
    assert_eq!(t.stage, Stage::Capturing);
}

// ---- Review fixes ----

#[test]
fn a_key_that_does_not_reach_mythicshot_is_not_named() {
    // PrtSc not registered (the installer option was off, or registering it failed).
    let keys = Keys::of(&Settings::default(), &|a| a == crate::hotkeys::Action::CaptureRegion);
    assert_eq!(keys.region, "");
    let texts: Vec<String> = steps(Path::Local, &keys).into_iter().map(|s| s.text).collect();
    assert!(texts[0].starts_with("Click Region, then drag over part of the screen."), "{}", texts[0]);
    assert_eq!(texts[4], "Click Region on Home to take your first screenshot. If you ever want to share with a link, open Workspace.");
    assert!(texts[1].contains("Shift+PrtSc"), "Record is registered: {}", texts[1]);
}

#[test]
fn clicking_the_lit_preferences_entry_moves_on_and_stays_on_preferences() {
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Local);
    for _ in 0..3 {
        t.next();
    }
    t.take_go_to();
    t.take_add_form();
    t.observe(Page::Preferences, false, true);
    assert_eq!(t.stage, Stage::Showing(4), "on to \"You are set\"");
    assert_eq!(t.take_go_to(), None, "the person stays on Preferences");
    t.observe(Page::Preferences, false, true);
    assert_eq!(t.stage, Stage::Showing(4), "the last card shows on any page");
}

#[test]
fn a_cancelled_sign_in_goes_back_to_choose_mythicshot_cloud() {
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Cloud);
    for _ in 0..4 {
        t.next();
    }
    assert_eq!(t.stage, Stage::Showing(4));
    t.sign_in_cancelled();
    assert_eq!(t.stage, Stage::Showing(3));
    // Elsewhere it changes nothing.
    t.sign_in_cancelled();
    assert_eq!(t.stage, Stage::Showing(3));
}

#[test]
fn the_code_step_lights_the_form_when_the_sign_in_window_is_gone() {
    let keys = default_keys();
    let code = steps(Path::Cloud, &keys).into_iter().find(|s| s.code).unwrap();
    assert_eq!(code.targets(), [Target::CodeView, Target::AddForm]);
    assert_eq!(steps(Path::Cloud, &keys)[0].targets(), [Target::Tiles]);
}

#[test]
fn only_step_1_and_the_tours_own_capture_are_followed_into_the_editor() {
    let id = eframe::egui::ViewportId::from_hash_of("editor-3");
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Local);
    t.observe(Page::Tours, false, true);
    assert_eq!(t.stage, Stage::Paused(0));
    assert!(!t.follow_into_editor(id), "not while paused");
    t.resume();
    assert!(t.follow_into_editor(id));
}

#[test]
fn show_me_around_during_the_editor_cards_clears_them_and_editor_buttons_act_only_there() {
    let id = eframe::egui::ViewportId::from_hash_of("editor-4");
    let mut t = Tour::default();
    t.welcome();
    t.choose(Path::Local);
    assert!(t.follow_into_editor(id));
    t.welcome();
    assert_eq!((t.stage, t.editor()), (Stage::Welcome, None));
    // Back and Skip from an editor card do nothing unless the tour is in the editor.
    t.back_from_editor();
    t.skip_from_editor();
    assert_eq!(t.stage, Stage::Welcome);
    assert!(!t.take_seen());
    t.choose(Path::Local);
    t.follow_into_editor(id);
    t.skip_from_editor();
    assert_eq!(t.stage, Stage::Off);
    assert!(t.take_seen());
}

#[test]
fn a_capture_the_tour_waits_for_that_left_nothing_on_screen_counts_as_cancelled() {
    assert!(capture_lost(false, false, false, false));
    assert!(!capture_lost(true, false, false, false), "the overlay is up");
    assert!(!capture_lost(false, true, false, false), "waiting for the window to go");
    assert!(!capture_lost(false, false, true, false), "the destination picker is open: never reopened over it");
    assert!(!capture_lost(false, false, false, true), "asked for, not taken yet");
}

#[test]
fn the_first_start_at_sign_in_waits_for_the_window_and_any_other_opens_it() {
    assert_eq!(start_at_launch(true, false, false), (true, true));
    assert_eq!(start_at_launch(true, false, true), (true, false), "at sign-in: the welcome waits for the window");
    assert_eq!(start_at_launch(false, false, false), (false, false), "an update");
    assert_eq!(start_at_launch(true, true, false), (false, false), "seen already");
}

#[test]
fn the_tours_keys_wait_while_a_field_takes_typing_or_a_dialog_is_open() {
    let ctx = crate::theme::test_context();
    let enter = || vec![eframe::egui::Event::Key { key: eframe::egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: eframe::egui::Modifiers::NONE }];
    let run = |events: Vec<eframe::egui::Event>, focus: bool, dialog: bool| {
        let mut got = None;
        let mut text = String::new();
        let mut out = ctx.run_ui(eframe::egui::RawInput { events, ..Default::default() }, |ui| {
            let field = ui.text_edit_singleline(&mut text);
            if focus {
                field.request_focus();
            } else {
                field.surrender_focus();
            }
            got = keys_when_free(ui.ctx(), dialog);
        });
        out.textures_delta.clear();
        got
    };
    // Focus settles over a frame.
    run(vec![], true, false);
    assert_eq!(run(enter(), true, false), None, "typing in a field");
    run(vec![], false, false);
    assert_eq!(run(enter(), false, true), None, "a dialog is open");
    assert_eq!(run(enter(), false, false), Some(Pressed::Next));
}

/// The places tried for a card, and that it never covers what it points at.
#[test]
fn a_card_never_covers_its_lit_rectangle() {
    let size = vec2(310.0, 170.0);
    let compact = vec2(300.0, 44.0);
    for screen in [Rect::from_min_size(Pos2::ZERO, vec2(920.0, 740.0)), Rect::from_min_size(Pos2::ZERO, vec2(640.0, 420.0))] {
        for lit in [
            Rect::from_min_size(pos2(180.0, 60.0), vec2(600.0, 240.0)),
            Rect::from_min_size(pos2(180.0, 300.0), vec2(400.0, 100.0)),
            Rect::from_min_size(pos2(10.0, 120.0), vec2(150.0, 36.0)),
            Rect::from_min_size(pos2(500.0, 10.0), vec2(120.0, 400.0)),
        ] {
            let lit = lit.intersect(screen);
            for side in [Side::Below, Side::Above, Side::Right, Side::Left] {
                let at = place_card(screen, Some(lit), side, size, compact);
                assert!(!at.rect.intersects(lit.expand(PAD)), "{screen:?} {lit:?} {side:?}: {at:?}");
                assert!(screen.contains_rect(at.rect), "{screen:?} {lit:?} {side:?}: {at:?}");
            }
        }
    }
    // The side asked for first, when it has room.
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(920.0, 740.0));
    let lit = Rect::from_min_size(pos2(200.0, 100.0), vec2(300.0, 100.0));
    assert!(place_card(screen, Some(lit), Side::Below, size, compact).rect.top() > lit.bottom());
    assert!(place_card(screen, Some(lit), Side::Right, size, compact).rect.left() > lit.right());
}
