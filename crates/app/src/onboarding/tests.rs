use super::*;
use crate::settings::Settings;

fn default_keys() -> Keys {
    Keys::of(&Settings::default())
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
    let keys = Keys::of(&s);
    assert_eq!((keys.region.as_str(), keys.record.as_str()), ("Ctrl+Q", ""));
    let texts: Vec<String> = steps(Path::Local, &keys).into_iter().map(|s| s.text).collect();
    assert!(texts[0].starts_with("Click Region or press Ctrl+Q, then drag"), "{}", texts[0]);
    // No key for Record: the step names only the tile.
    assert!(texts[1].starts_with("Click Record. Press it again to stop."), "{}", texts[1]);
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
