//! Mythicshot: a tray app that captures the screen.
//!
//! The root eframe window is the region-selector overlay. It stays hidden
//! until a capture starts, then covers the whole desktop. Hotkeys, tray menu
//! clicks and raw key events (only while the Preferences page records a new
//! shortcut) arrive on one channel and wake the UI. The main window (Home,
//! Tours, Workspace, Preferences) is a second window, see `main_window`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_icon;
mod capture_log;
mod capture_window;
mod crash_log;
mod dialogs;
mod editor_ui;
mod glass_band;
mod home_ui;
mod hotkeys;
mod hook;
mod icons;
mod input;
mod live_draw;
mod main_window;
mod menu_bar;
mod onboarding;
mod open_image;
mod originals;
mod overlay;
mod place_picture;
mod placement;
mod password;
mod platform;
mod popups;
mod profiles;
mod profiles_ui;
mod project;
mod publish;
mod publish_ui;
mod recorder_ui;
mod settings;
mod settings_ui;
mod sign_in_ui;
mod share_ui;
mod site;
mod site_ui;
#[cfg(test)]
mod snapshot;
mod theme;
mod tray;
mod update;
mod update_ui;
mod tour;
mod tour_cards;
mod tour_view;
mod tours_ui;
mod video;
mod video_editor;
mod workspace_ui;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, ViewportBuilder, ViewportCommand};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use mythicshot_capture::{PxRect, grab_desktop};
use mythicshot_destinations::{self as dest, DestId, Sent};
use tray_icon::TrayIconEvent;
use tray_icon::menu::MenuEvent;

use hotkeys::{Action, EditorAction, Hotkeys, Recorded, ShortcutRecorder};
use overlay::{Outcome, Overlay};
use settings::Settings;
use settings_ui::{Bind, SettingsState, UiAction};
use tray::{Command, Tray};

enum AppEvent {
    Hotkey(u32),
    /// A Print Screen shortcut taken by the input hook.
    Taken(Action),
    Menu(tray_icon::menu::MenuId),
    TrayClick,
    Key(rdev::EventType),
    /// A key or click logged for the recording in progress.
    Input(mythicshot_editor::overlays::InputEvent),
    /// The thread that expanded a recording kept as a video has ended: the project it was asked
    /// to open, and the recording ready for an editor or why there is none.
    ProjectOpened(Box<(project::ProjectKey, Result<project::Loaded, project::LoadError>)>),
    /// The thread that read a picture file has ended: the file, and its picture or why there is none.
    ImageLoaded(Box<(u64, PathBuf, Result<image::RgbaImage, image::ImageError>)>),
}

/// A recording kept as a video that is being expanded for an editor, on a thread of its own.
/// At most one at a time: the Tours page refuses a second ([`tours_ui::Model::begin_open`]).
struct Opening {
    /// Set by Cancel on the tour's row, and when the app closes.
    cancel: Arc<AtomicBool>,
    /// The folder the frames are expanded into.
    temp: PathBuf,
    thread: std::thread::JoinHandle<()>,
}

/// What the thread that expands a recording is given.
struct OpenJob {
    /// The folder of saved recordings; None when this user has none.
    store: Option<project::Store>,
    key: project::ProjectKey,
    /// What reads the video, asked on the thread: the answer can wait for the search for ffmpeg.
    codec: Box<dyn FnOnce() -> Option<&'static dyn mythicshot_recording::VideoCodec> + Send>,
    /// The room left on the disk a folder is on.
    free: fn(&Path) -> Option<u64>,
    temp: PathBuf,
    cancel: Arc<AtomicBool>,
    /// Where the frames done are reported: the tour's row.
    rows: tours_ui::OpenRows,
    tx: Sender<AppEvent>,
    /// Wakes the app once the event is sent.
    wake: Box<dyn Fn() + Send>,
}

/// Expand a recording kept as a video on a thread of its own. What comes of it arrives as one
/// [`AppEvent::ProjectOpened`]; the window never waits for it.
fn start_opening(job: OpenJob) -> Opening {
    let (cancel, temp) = (job.cancel.clone(), job.temp.clone());
    let thread = std::thread::spawn(move || {
        let OpenJob { store, key, codec, free, temp, cancel, rows, tx, wake } = job;
        let report = |result: Result<project::Loaded, project::LoadError>| {
            // Nobody is left to take it: the frames it was expanded into go with it.
            if let Err(mpsc::SendError(AppEvent::ProjectOpened(lost))) = tx.send(AppEvent::ProjectOpened(Box::new((key.clone(), result))))
                && let Ok(loaded) = &lost.1
            {
                loaded.rec.delete_files();
            }
        };
        // A search for ffmpeg that breaks off still ends in a report, like work that does
        // ([`tours_ui::open_video`]): the row would say "opening" for the rest of the run.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(codec)) {
            Ok(codec) => tours_ui::open_video(&tours_ui::VideoOpen { store: store.as_ref(), codec, temp: &temp, cancel: &cancel, free: &free }, &key, &rows, report),
            Err(_) => report(Err(project::LoadError::Damaged("the search for ffmpeg broke off".into()))),
        }
        wake();
    });
    Opening { cancel, temp, thread }
}

/// When the app closes: stop the expansion that runs, give it `wait` to let go, and remove the
/// folder it wrote into, also when the recording was ready and no editor had taken it yet.
fn stop_opening(opening: Opening, rx: &Receiver<AppEvent>, wait: Duration) {
    opening.cancel.store(true, Ordering::SeqCst);
    let until = Instant::now() + wait;
    while !opening.thread.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::ProjectOpened(done) = event
            && let Ok(loaded) = &done.1
        {
            loaded.rec.delete_files();
        }
    }
    // What a thread that has not ended in time still holds stays, and goes at a later start.
    tours_ui::remove_edit_folder(&opening.temp);
}

struct App {
    settings: Settings,
    hotkeys: Hotkeys,
    tray: Tray,
    rx: Receiver<AppEvent>,
    tx: Sender<AppEvent>,
    overlay: Option<Overlay>,
    /// Placing and showing the overlay's window for the capture on screen.
    presenting: Option<capture_window::Presenting>,
    /// Keeping the hidden root window over the desktop between captures.
    parking: capture_window::Parking,
    /// Showing the root window as the recording bar, until it is on screen.
    bar_showing: Option<capture_window::BarShowing>,
    /// What started the command being run, for the capture log.
    trigger: &'static str,
    /// The main window's state, shared with its viewport.
    window: Arc<std::sync::Mutex<main_window::Shared>>,
    /// The page the main window was asked to open on, until its next frame.
    window_request: Option<main_window::Request>,
    /// The window the user was in before Mythicshot, to give focus back to before a capture.
    last_foreground: main_window::LastForeground,
    /// A capture started from the main window, waiting for the window to be gone.
    hide_then_run: main_window::HideThenRun,
    settings_state: SettingsState,
    recorder: ShortcutRecorder,
    key_hook_started: bool,
    /// Open editors; the flag is true until the window has been shown once.
    editors: Vec<(editor_ui::EditorWindow, bool)>,
    icon: Arc<egui::IconData>,
    listening: Arc<AtomicBool>,
    snipping_tool: Option<bool>,
    pickers: Vec<popups::PickerWindow>,
    toast: popups::Toast,
    /// The recording in progress, and GIFs being encoded.
    session: Option<recorder_ui::Session>,
    /// Key and click events for the recording in progress.
    rec_events: Vec<mythicshot_editor::overlays::InputEvent>,
    /// Read by the input hook thread: where to send events while recording.
    tap: Arc<std::sync::Mutex<Option<input::Tap>>>,
    /// When to save editor preferences that changed.
    prefs_save_at: Option<Instant>,
    /// A save of the settings file failed: what is to be saved is still in memory, and is saved again later.
    save_retry: settings::SaveRetry,
    encoding: Vec<recorder_ui::EncodeJob>,
    /// The root window is kept out of screen capture once its handle is known.
    root_hidden_from_capture: bool,
    /// The root window's native handle, from the frame being drawn.
    root: Option<platform::WindowId>,
    /// When to give focus back to the app being recorded.
    refocus_at: Option<Instant>,
    hidden_at_start: bool,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    started: Instant,
    /// Wakes the UI from the input hook's thread. The hook must answer
    /// Windows quickly or Windows quietly removes it, and asking egui for a
    /// repaint can wait on the UI thread, so a relay thread does that instead.
    wake: mpsc::Sender<()>,
    /// Draw was pressed during the countdown.
    draw_when_live: bool,
    /// The recording kept as a video that is being expanded for an editor.
    opening: Option<Opening>,
    /// The picture files being read for an editor, on threads of their own; the newest request wins.
    images: open_image::ImageLoads,
    /// Quit asked the editors that would lose something, and waits for their answers.
    quitting: bool,
    /// The capture waiting in `hide_then_run` came from an editor's menu bar, for the capture log.
    menu_capture: bool,
    /// The update check at start was handed to the updater (on the first frame, once the UI is up).
    update_started: bool,
    /// The quit that runs is the update's: the verified installer it closes the app for.
    update_quit: Option<(update::Release, PathBuf)>,
    /// The installer, checked again and held open so nothing can change it, and when the app
    /// closes for it: msiexec is started on it as the very last thing the app does.
    install_on_exit: Option<update::Verified>,
    update_close_at: Option<Instant>,
    /// What asked the app to close (Quit, an update), for `on_exit`: a close nobody asked for
    /// leaves a line in `crash.log`.
    closing: Option<&'static str>,
    /// When a close request last reached the root window (see `logic`), for `on_exit`.
    last_close_request: Option<Instant>,
    /// Whether the input hook still gets input (see `hook::Liveness`).
    hook_watch: hook::Liveness,
}

/// How long "Checked. Mythicshot will close..." stands before the app closes for the installer.
const UPDATE_CLOSE_AFTER: Duration = Duration::from_millis(1500);

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        // Dark, in the brand's colours and fonts, whatever Windows uses.
        theme::apply(&ctx);
        app_icon::set_for_all_windows(cc);
        let (tx, rx) = mpsc::channel();

        let hk_tx = tx.clone();
        let hk_ctx = ctx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state() == HotKeyState::Pressed {
                let _ = hk_tx.send(AppEvent::Hotkey(e.id()));
                hk_ctx.request_repaint();
            }
        }));
        let menu_tx = tx.clone();
        let menu_ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            let _ = menu_tx.send(AppEvent::Menu(e.id));
            menu_ctx.request_repaint();
        }));
        let tray_tx = tx.clone();
        let tray_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: tray_icon::MouseButton::Left, button_state: tray_icon::MouseButtonState::Up, .. } = e {
                let _ = tray_tx.send(AppEvent::TrayClick);
                tray_ctx.request_repaint();
            }
        }));

        let mut settings = Settings::load();
        // Once per install, and on disk before anything else can change the address.
        let mut save_retry = settings::SaveRetry::default();
        let settled = publish_ui::settle_first_binding(&mut settings);
        // The one connection of the versions before profiles becomes the first profile, once.
        // A store that cannot be used now changes nothing: the next start tries again.
        let migrated_before = settings.profiles_migrated;
        let made = profiles::migrate(&mut settings, &publish::OsKeys).unwrap_or_else(|e| {
            eprintln!("Profiles: the existing connection was not carried over this time: {e}");
            publish_ui::set_migration_problem(Some(e));
            None
        });
        if settled || settings.profiles_migrated != migrated_before {
            save_retry.record(&settings.save(), Instant::now());
        }
        // The old credential entry goes only once the settings that name its profile are on disk.
        if !save_retry.pending()
            && let Err(e) = profiles::remove_legacy(&settings, &publish::OsKeys)
        {
            eprintln!("Profiles: the old credential entry stays for now: {e}");
        }
        publish_ui::set_migrated(made);
        publish_ui::init(&settings);
        let mut hotkeys = Hotkeys::new();
        hotkeys.take_print_screen = settings.take_print_screen;
        for a in Action::ALL {
            hotkeys.apply(*a, settings.binding(*a));
            match (hotkeys.errors.get(a), settings.binding(*a)) {
                (Some(e), b) => eprintln!("hotkey {} [{b}]: {e}", a.label()),
                (None, "") => eprintln!("hotkey {}: no shortcut", a.label()),
                (None, b) if hotkeys.is_taken(*a) => eprintln!("hotkey {} [{b}]: taken by the input hook", a.label()),
                (None, b) => eprintln!("hotkey {} [{b}]: registered", a.label()),
            }
        }
        let displays: Vec<String> = mythicshot_capture::list_monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let primary = if m.primary { " (primary)" } else { "" };
                format!("Display {}{primary}  ·  {}×{}", i + 1, m.rect.w, m.rect.h)
            })
            .collect();
        let tray = Tray::new(&settings, &displays).expect("create tray icon");
        let window = Arc::new(std::sync::Mutex::new(main_window::Shared::new(settings_ui::Shared {
            settings: settings.clone(),
            errors: HashMap::new(),
            snipping_tool: None,
            autostart: false,
            state: SettingsState::default(),
            actions: Vec::new(),
        })));
        // Updates: mythicshot.com, the app's own updates folder and capture.log. Nothing is asked
        // before the first frame (see `tick_update`).
        let mut window_request = main_window::start_request(std::env::args());
        if let Ok(mut s) = window.lock() {
            let wake = ctx.clone();
            s.update = update_ui::Updater::new(Arc::new(update_ui::Official), update::Version::running()).with_wake(move || wake.request_repaint());
            // The note an in-app update left: read and removed now, so its popup shows once. The
            // relaunch after an install starts in the tray, so the main window opens to hold it.
            let (request, after) = s.start_with_note(window_request, &update::pending::path(), std::time::SystemTime::now(), update::Version::running());
            window_request = request;
            if let Some(after) = after {
                update::log(&format!("after update: {after}"));
            }
            // The first run after a fresh install: no settings file was there, and nothing was
            // saved before. The main window opens on Home with the tour's welcome card. Never
            // after an update, whose settings file is there.
            // A first start at sign-in (`--autostart`, in the tray) does not pop the window open:
            // the welcome shows the first time the person opens it.
            let fresh = settings.first_start && onboarding::is_fresh(true, project::Store::default_root().as_deref());
            let at_sign_in = std::env::args().any(|a| a == platform::AUTOSTART_ARG);
            let (welcome, open) = onboarding::start_at_launch(fresh, settings.onboarding_seen, at_sign_in);
            if welcome {
                s.tour.welcome();
            }
            if open {
                window_request = Some(main_window::Request::Page(main_window::Page::Home));
            }
        }
        // Deletes a past run could not finish: the Tours page offers to carry them on.
        if let Ok(s) = window.lock() {
            // A delete is noted in the file before its first request, on the job's own thread.
            // A file that could not be read at start-up is never written over, here either:
            // with no way to write its note, a new delete is refused on the Tours page.
            s.tours.unfinished().start(settings.unfinished_deletes.clone(), settings.note_saver());
        }

        let mut app = Self {
            settings,
            hotkeys,
            tray,
            rx,
            tx,
            overlay: None,
            presenting: None,
            parking: capture_window::Parking::start(),
            bar_showing: None,
            trigger: "other",
            window,
            window_request,
            last_foreground: main_window::LastForeground::default(),
            hide_then_run: main_window::HideThenRun::default(),
            settings_state: SettingsState::default(),
            recorder: ShortcutRecorder::default(),
            key_hook_started: false,
            editors: Vec::new(),
            icon: app_icon::window(),
            listening: Arc::new(AtomicBool::new(false)),
            snipping_tool: platform::snipping_tool_owns_prtsc(),
            pickers: Vec::new(),
            toast: popups::Toast::new(),
            session: None,
            rec_events: Vec::new(),
            tap: Arc::new(std::sync::Mutex::new(None)),
            prefs_save_at: None,
            save_retry,
            encoding: Vec::new(),
            root_hidden_from_capture: false,
            root: None,
            refocus_at: None,
            hidden_at_start: false,
            started: Instant::now(),
            draw_when_live: false,
            opening: None,
            images: open_image::ImageLoads::default(),
            quitting: false,
            menu_capture: false,
            update_started: false,
            update_quit: None,
            install_on_exit: None,
            update_close_at: None,
            closing: None,
            last_close_request: None,
            hook_watch: hook::Liveness::default(),
            wake: {
                let (wake, woken) = mpsc::channel::<()>();
                let relay = ctx.clone();
                std::thread::spawn(move || {
                    while woken.recv().is_ok() {
                        relay.request_repaint();
                    }
                });
                wake
            },
        };
        // A picture read waiting for an app-wide slot starts once any window's read gives one back.
        let wake = ctx.clone();
        app.images.set_wake(move || wake.request_repaint());
        platform::stop_raw_keyboard_input();
        app.publish_taken_keys();
        app
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::Hotkey(_) | AppEvent::Taken(_) => {
                    if self.listening.load(Ordering::Relaxed) || self.overlay.is_some() {
                        continue;
                    }
                    let action = match ev {
                        AppEvent::Taken(a) => a,
                        AppEvent::Hotkey(id) => match self.hotkeys.action_for(id) {
                            Some(a) => a,
                            None => continue,
                        },
                        _ => continue,
                    };
                    if self.session.is_some() {
                        // While recording, the record keys stop it and the pause key pauses.
                        match action {
                            Action::PauseRecording => self.recording_action(ctx, recorder_ui::BarAction::PauseToggle),
                            Action::LiveDraw => self.recording_action(ctx, recorder_ui::BarAction::ToggleDraw),
                            Action::RecordRegion | Action::RecordLastRegion | Action::RecordWindow | Action::RecordFullScreen => {
                                self.recording_action(ctx, recorder_ui::BarAction::Stop)
                            }
                            _ => {}
                        }
                        continue;
                    }
                    self.trigger = if matches!(ev, AppEvent::Taken(_)) { "hotkey (hook)" } else { "hotkey" };
                    self.run(ctx, Command::from_action(action));
                }
                AppEvent::Menu(id) => {
                    if let Some(cmd) = self.tray.command(&id) {
                        self.trigger = "tray menu";
                        self.run(ctx, cmd);
                    }
                }
                AppEvent::TrayClick => {
                    if let Some(cmd) = tray::left_click(self.settings.tray_left_click, self.activity()) {
                        self.trigger = "tray click";
                        self.run(ctx, cmd);
                    }
                }
                AppEvent::Key(ev) => self.record_key(&ev),
                AppEvent::ProjectOpened(done) => {
                    let (key, result) = *done;
                    self.project_opened(key, result);
                }
                AppEvent::ImageLoaded(done) => {
                    let (generation, path, result) = *done;
                    self.image_loaded(ctx, generation, &path, result);
                }
                AppEvent::Input(ev) => {
                    if self.session.is_some() {
                        self.rec_events.push(ev);
                    }
                }
            }
        }
        // A picture read that waited for an app-wide slot, now that one is free.
        if let Some(job) = self.images.retry() {
            self.start_image_read(ctx, job);
        }
    }

    /// What is on screen that a tray click must not disturb. A capture started from the main
    /// window counts from the moment its tile is clicked.
    fn activity(&self) -> tray::Activity {
        tray::Activity { overlay: self.overlay.is_some(), session: self.session.is_some(), picker: !self.pickers.is_empty(), pending: self.hide_then_run.is_waiting() }
    }

    fn run(&mut self, ctx: &egui::Context, cmd: Command) {
        // The main window never opens over a capture, whether asked for by a click or from the menu.
        if !tray::allowed(cmd, self.activity()) {
            return;
        }
        // A capture waiting for the main window to be gone gives way to whatever runs now.
        if cmd.changes_the_screen() {
            self.hide_then_run.cancel();
        }
        match cmd {
            Command::Region => self.start_overlay(ctx),
            Command::LastRegion => match self.settings.last_region {
                Some([x, y, w, h]) => self.capture_now(ctx, |_| Some((PxRect::new(x, y, w as u32, h as u32), "Region".into()))),
                None => self.start_overlay(ctx),
            },
            Command::Window => self.capture_now(ctx, |d| d.focused_window().map(|w| (w.rect, w.title.clone()))),
            Command::FullScreen => self.capture_now(ctx, |d| Some((d.bounds, "Full screen".into()))),
            Command::Record => self.start_overlay_mode(ctx, true),
            Command::RecordLastRegion => match self.settings.last_region {
                Some([x, y, w, h]) => self.start_recording(ctx, PxRect::new(x, y, w as u32, h as u32), "Region".into()),
                None => self.start_overlay_mode(ctx, true),
            },
            Command::RecordWindow => match grab_desktop().ok().and_then(|d| d.focused_window().map(|w| (w.rect, w.title.clone()))) {
                Some((rect, title)) => self.start_recording(ctx, rect, title),
                None => self.notify("No window to record".into()),
            },
            Command::RecordFullScreen => {
                let (cx, cy) = platform::cursor_pos().unwrap_or((0, 0));
                let monitors = mythicshot_capture::list_monitors();
                match monitors.iter().find(|m| m.rect.contains(cx, cy)).or_else(|| monitors.iter().find(|m| m.primary)) {
                    Some(m) => self.start_recording(ctx, m.rect, "Full screen".into()),
                    None => self.notify("No screen to record".into()),
                }
            }
            Command::PauseRecording => self.recording_action(ctx, recorder_ui::BarAction::PauseToggle),
            Command::LiveDraw => self.recording_action(ctx, recorder_ui::BarAction::ToggleDraw),
            Command::Display(i) => self.capture_now(ctx, move |d| d.monitors.get(i).map(|m| (m.rect, format!("Display {}", i + 1)))),
            Command::FromClipboard => match dest::image_from_clipboard() {
                Ok(img) => self.captured(ctx, img, "Clipboard image".into()),
                Err(e) => self.notify(e),
            },
            Command::OpenFile => self.open_file(ctx),
            Command::ToggleDestination(d) => {
                self.settings.toggle_destination(d);
                self.settings_changed();
            }
            Command::ToggleMagnifier => {
                self.settings.magnifier = !self.settings.magnifier;
                self.settings_changed();
            }
            // The main window, on Home or on Preferences. Already open, it comes to the front on that page.
            Command::OpenApp | Command::Preferences => self.window_request = main_window::request_for(cmd),
            Command::OpenFolder => platform::open_folder(&self.settings.output_dir),
            Command::Update => {
                if let Ok(mut s) = self.window.lock() {
                    s.update.tray_update();
                }
                // The main window comes forward with its line, unless a capture is on screen.
                if tray::allowed(Command::OpenApp, self.activity()) {
                    self.window_request = Some(main_window::Request::Open);
                }
            }
            Command::ReconnectShortcuts => self.reconnect_shortcuts(),
            Command::Exit => self.quit(ctx),
        }
    }

    /// The tray's "Reconnect shortcuts", run only when the person clicks it: every global shortcut
    /// is let go of and registered again now, the input hook is handed its table of taken keys
    /// again (the hook itself is left as it is), and one log line says how it went. A shortcut
    /// that cannot be had again is shown on the Hotkeys tab, as after start-up, and named in a
    /// notice.
    fn reconnect_shortcuts(&mut self) {
        self.hotkeys.take_print_screen = self.settings.take_print_screen;
        let done = self.hotkeys.reconnect(|a| self.settings.binding(a).to_string());
        self.publish_taken_keys();
        capture_log::append(&[capture_log::shortcuts_reconnected_line(&capture_log::now(), &done)]);
        self.notify(done.notice());
    }

    /// Quit from the File menu or the tray: at once when nothing would be lost; otherwise each
    /// editor that would lose something asks first, and work still running keeps the app.
    fn quit(&mut self, ctx: &egui::Context) {
        if self.quitting {
            return;
        }
        let running = self.session.is_some() || !self.encoding.is_empty();
        let mut guards: Vec<_> = self.editors.iter().filter_map(|(w, _)| w.editor.lock().ok()).collect();
        let start = editor_ui::start_quit(&mut guards, running);
        drop(guards);
        match start {
            editor_ui::QuitStart::Exit => self.close_app(ctx, "quit"),
            editor_ui::QuitStart::Asked => self.quitting = true,
            editor_ui::QuitStart::StillRunning => self.notify(editor_ui::STILL_RUNNING.into()),
        }
    }

    /// Close the app, `why` being what asked (see `closing`).
    fn close_app(&mut self, ctx: &egui::Context, why: &'static str) {
        self.closing = Some(why);
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// While Quit waits for the editors' answers: go once all agreed, stay on a Cancel.
    fn tick_quit(&mut self, ctx: &egui::Context) {
        if !self.quitting {
            return;
        }
        let mut guards: Vec<_> = self.editors.iter().filter_map(|(w, _)| w.editor.lock().ok()).collect();
        let progress = editor_ui::quit_progress(&mut guards);
        drop(guards);
        match progress {
            editor_ui::QuitProgress::Waiting => ctx.request_repaint_after(Duration::from_millis(200)),
            editor_ui::QuitProgress::Cancelled => {
                self.quitting = false;
                // A Cancel in an editor's question calls the update off: nothing is closed or lost.
                if self.update_quit.take().is_some()
                    && let Ok(mut s) = self.window.lock()
                {
                    s.update.quit_cancelled();
                }
            }
            editor_ui::QuitProgress::Exit => {
                self.quitting = false;
                match self.update_quit.take() {
                    Some((release, path)) => self.close_for_update(release, path),
                    None => self.close_app(ctx, "quit"),
                }
            }
        }
    }

    /// What an update waits for: a recording or its countdown, a GIF being saved, a capture on
    /// screen or a picker waiting, a recording or a picture file being opened, a publish, update, share or Tours
    /// job (each holds its profile), a tour export, an add to a site, an editor that exports,
    /// publishes or is still reading a picture to place, and an editor of a saved recording, whose
    /// edits not sent to the site a close would drop ([`editor_ui::Editor::holds_update`]). An
    /// editor with unsaved changes asks its own question when the app closes.
    fn work_running(&self) -> bool {
        self.session.is_some()
            || !self.encoding.is_empty()
            || self.opening.is_some()
            || self.images.pending()
            || self.activity().busy()
            || profiles::holds::global().any_held()
            || publish_ui::any_running()
            || site::adds_in_flight() > 0
            || profiles_ui::endings_in_flight()
            || self.editors.iter().any(|(w, _)| w.editor.lock().is_ok_and(|e| e.holds_update()))
    }

    /// Updates, every frame: start the check once the UI is up, take in what the background work
    /// ended with, open what the line asked for, keep the tray entry, and once the installer is
    /// verified and nothing runs, close the app for it the way Quit does.
    fn tick_update(&mut self, ctx: &egui::Context) {
        let running = self.work_running();
        let (asks, label, ready) = {
            let Ok(mut s) = self.window.lock() else { return };
            if !std::mem::replace(&mut self.update_started, true) {
                s.update.start(self.settings.check_for_updates);
            }
            s.update.poll(chrono::Local::now().naive_local());
            if self.install_on_exit.is_none() {
                s.update.set_waiting(running);
            }
            // While the installer waits for running work, look again about once a second.
            if let Some(after) = s.update.wake_after() {
                ctx.request_repaint_after(after);
            }
            (std::mem::take(&mut s.update.asks), s.update.tray_label(), s.update.ready())
        };
        for update_ui::Ask::Open(page, anchor) in asks {
            let opened = if anchor.is_empty() { dest::open_url(page) } else { dest::open_url_at(page, &anchor) };
            if let Err(e) = opened {
                self.notify(e);
            }
        }
        self.tray.set_update(label);
        match (self.update_close_at, ready) {
            // The line said it closes; now it does, unless something started meanwhile.
            (Some(at), ready) if Instant::now() >= at => {
                self.update_close_at = None;
                let mut guards: Vec<_> = self.editors.iter().filter_map(|(w, _)| w.editor.lock().ok()).collect();
                let start = editor_ui::start_quit(&mut guards, running);
                drop(guards);
                match start {
                    editor_ui::QuitStart::Exit => self.close_app(ctx, "update"),
                    // Something to lose or something running after all: the installer is let go and waits again.
                    editor_ui::QuitStart::Asked | editor_ui::QuitStart::StillRunning => {
                        self.install_on_exit = None;
                        if matches!(start, editor_ui::QuitStart::Asked) {
                            self.quitting = true;
                            self.update_quit = ready;
                        }
                        update::log("install: put off, something started");
                    }
                }
            }
            (Some(_), _) => ctx.request_repaint_after(Duration::from_millis(100)),
            (None, Some((release, path))) if !running && !self.quitting && self.install_on_exit.is_none() => {
                let mut guards: Vec<_> = self.editors.iter().filter_map(|(w, _)| w.editor.lock().ok()).collect();
                let start = editor_ui::start_quit(&mut guards, false);
                drop(guards);
                match start {
                    editor_ui::QuitStart::Exit => self.close_for_update(release, path),
                    // Editors with unsaved changes ask first, as for Quit; see `tick_quit`.
                    editor_ui::QuitStart::Asked => {
                        self.quitting = true;
                        self.update_quit = Some((release, path));
                    }
                    editor_ui::QuitStart::StillRunning => {}
                }
            }
            _ => {}
        }
    }

    /// Check the installer once more and hold it open, save the settings, and close shortly:
    /// msiexec starts on the held file in `on_exit`. A file that no longer matches is deleted
    /// and the line says the download did not match.
    fn close_for_update(&mut self, release: update::Release, path: PathBuf) {
        match update::open_verified(&path, &release) {
            Ok(held) => {
                update::log(&format!("install: {} checked again, Mythicshot closes", release.version()));
                self.save_settings();
                if let Ok(mut s) = self.window.lock() {
                    s.update.set_waiting(false);
                }
                self.install_on_exit = Some(held);
                self.update_close_at = Some(Instant::now() + UPDATE_CLOSE_AFTER);
            }
            Err(e) => {
                update::log(&format!("install: refused ({e})"));
                if let Ok(mut s) = self.window.lock() {
                    s.update.install_refused();
                }
            }
        }
    }

    fn start_overlay(&mut self, ctx: &egui::Context) {
        self.start_overlay_mode(ctx, false);
    }

    fn start_overlay_mode(&mut self, ctx: &egui::Context, record: bool) {
        // One selector at a time: a second (from the tray menu, say) would take the first one's
        // place without ending it.
        if self.session.is_some() || self.overlay.is_some() {
            return;
        }
        let started = Instant::now();
        let desktop = match grab_desktop() {
            Ok(d) => d,
            Err(e) => return self.notify(format!("Capture failed: {e}")),
        };
        // The window is placed in pixels and shown once it is right, frame by frame: see `capture_window`.
        let target = overlay::geometry::window_rect(desktop.bounds, 0);
        let mut lines = vec![capture_log::header(&capture_log::now(), std::mem::replace(&mut self.trigger, "other"), record)];
        lines.extend(desktop.monitors.iter().enumerate().map(|(i, m)| capture_log::monitor_line(i, m)));
        let before = self.root.and_then(capture_window::state);
        lines.push(capture_log::request_line(desktop.bounds, ctx.pixels_per_point(), target, before));
        // The parked window against the displays as Windows reports them now: a DPI that is not
        // the one Windows gives it where it sits, or displays that changed since it was parked,
        // are logged and settled again before the selector is shown.
        // The light reading every check compares with; the full listing taken for the picture is
        // compared with it once here, so a disagreement between the two shows in the log.
        // A monitor going as it is read leaves the reading incomplete: read again, else compare
        // with the listing the picture was taken with, so the check for changed displays stays on.
        let displays = capture_window::DisplaySet::capture_baseline(capture_window::DisplaySet::now, &desktop.monitors);
        if capture_window::listings_disagree(&desktop.monitors, &displays) {
            lines.push(capture_log::listings_line(&capture_window::DisplaySet::from_monitors(&desktop.monitors).describe(), &displays.describe()));
        }
        let (notes, settle) = self.parking.capture_notes(&displays, before);
        lines.extend(notes);
        self.presenting = Some(capture_window::Presenting::new(target, started, lines, displays, settle));
        self.overlay = Some(Overlay::new(desktop, self.settings.magnifier, record));
    }

    /// Freeze the desktop and take a rectangle (and a title for it) without showing the overlay.
    fn capture_now(&mut self, ctx: &egui::Context, pick: impl FnOnce(&mythicshot_capture::Desktop) -> Option<(PxRect, String)>) {
        let desktop = match grab_desktop() {
            Ok(d) => d,
            Err(e) => return self.notify(format!("Capture failed: {e}")),
        };
        match pick(&desktop).and_then(|(r, title)| desktop.crop(r).map(|img| (img, title))) {
            Some((img, title)) => self.captured(ctx, img, title),
            None => self.notify("Nothing to capture there".into()),
        }
    }

    fn finish_overlay(&mut self, ctx: &egui::Context, outcome: Outcome) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        let Some(ov) = self.overlay.take() else { return };
        if let Some(p) = self.presenting.take() {
            let finish = match outcome {
                Outcome::Capture(rect) => capture_log::finish_line("capture", ov.selection_pt, Some(rect), rect.intersect(&ov.desktop.bounds)),
                _ => capture_log::finish_line("cancel", None, None, None),
            };
            p.end(finish);
        }
        self.settings.magnifier = ov.magnifier;
        // A capture the tour waited for at step 1 was cancelled: step 1 again, in the window.
        if !matches!(outcome, Outcome::Capture(_)) && !ov.record {
            self.tour_capture_ended();
        }
        if let Outcome::Capture(rect) = outcome {
            self.settings.last_region = Some([rect.x, rect.y, rect.w as i32, rect.h as i32]);
            self.save_settings();
            // A window picked in the overlay keeps its title for the file name.
            let title = ov.desktop.windows.iter().find(|w| w.rect == rect).map(|w| w.title.clone()).unwrap_or_else(|| "Region".into());
            if ov.record {
                self.start_recording(ctx, rect, title);
            } else if let Some(img) = ov.desktop.crop(rect) {
                self.captured(ctx, img, title);
            }
        }
    }

    /// Show the control bar, count down, then record `rect`.
    fn start_recording(&mut self, _ctx: &egui::Context, rect: PxRect, title: String) {
        if self.session.is_some() {
            return;
        }
        match recorder_ui::Session::new(rect, title, self.settings.countdown_secs, self.settings.record_fps) {
            Ok(s) => {
                self.rec_events.clear();
                // The bar (the root window) is placed in pixels on the area's monitor, at that
                // monitor's scale, and shown once drawn there: see `capture_window::BarShowing`.
                self.bar_showing = Some(capture_window::BarShowing::new(s.bar_rect()));
                self.refocus_at = Some(Instant::now() + Duration::from_millis(150));
                self.session = Some(s);
                self.draw_when_live = false;
                // The recorder has the processor and the disk to itself: nothing is stored as video meanwhile.
                project::set_recording(true);
                self.hotkeys.set_recording(true);
                self.publish_taken_keys();
            }
            Err(e) => self.notify(e),
        }
    }

    /// A control-bar button or recording hotkey.
    fn recording_action(&mut self, ctx: &egui::Context, action: recorder_ui::BarAction) {
        use recorder_ui::BarAction;
        match action {
            BarAction::ToggleKeys => {
                self.settings.record_keys = !self.settings.record_keys;
                self.settings_changed();
                if let Ok(mut t) = self.tap.lock() {
                    if let Some(t) = t.as_mut() {
                        t.set_keys(self.settings.record_keys);
                    }
                }
            }
            BarAction::PauseToggle => {
                if let Some(s) = self.session.as_mut() {
                    s.toggle_pause();
                }
            }
            BarAction::ToggleDraw => {
                let Some(s) = self.session.as_mut() else { return };
                let Some(clock) = s.clock() else {
                    // Still counting down: start drawing when recording starts.
                    self.draw_when_live = !self.draw_when_live;
                    return;
                };
                let on = !s.draw.is_on();
                s.draw.set_on(on, Some(clock));
                if let Ok(mut t) = self.tap.lock() {
                    if let Some(t) = t.as_mut() {
                        t.drawing = on;
                    }
                }
                if !on {
                    // Give focus back to the app being recorded.
                    self.refocus_at = Some(Instant::now() + Duration::from_millis(150));
                }
            }
            BarAction::Restart => {
                if let Some(Err(e)) = self.session.as_mut().map(|s| s.restart()) {
                    // The session is over. Left in place it would wait in its countdown and start
                    // the recorder on a later tick, after everything was told that no session runs.
                    if let Some(s) = self.session.take() {
                        s.discard();
                    }
                    self.end_session(ctx);
                    self.notify(e);
                }
            }
            BarAction::Discard => {
                if let Some(s) = self.session.take() {
                    s.discard();
                }
                self.end_session(ctx);
            }
            BarAction::Stop => {
                let Some(mut s) = self.session.take() else { return };
                let title = s.title.clone();
                let draw = std::mem::take(&mut s.draw);
                self.end_session(ctx);
                match s.stop() {
                    None => {}
                    Some(Err(e)) => self.notify(e),
                    Some(Ok(rec)) if rec.frames.is_empty() => {
                        rec.delete();
                        self.notify("Nothing was recorded".into());
                    }
                    Some(Ok(rec)) => {
                        let events = std::mem::take(&mut self.rec_events);
                        let items = draw.into_items(&rec);
                        self.recording_done(rec, events, items, title);
                    }
                }
            }
        }
    }

    /// Hide the control bar and stop logging input. The glass band went with the session.
    fn end_session(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        self.bar_showing = None;
        // The bar moved the root window onto one monitor: back over the desktop once it is hidden.
        self.parking.request("after recording");
        self.refocus_at = None;
        if let Ok(mut t) = self.tap.lock() {
            *t = None;
        }
        // Recordings may be stored as video again.
        project::set_recording(false);
        // The recording keys go back to other apps.
        self.hotkeys.set_recording(false);
        self.publish_taken_keys();
    }

    /// A finished recording: open it in the GIF editor if the editor is a
    /// destination, otherwise export a GIF straight away.
    fn recording_done(&mut self, rec: mythicshot_recording::Recording, events: Vec<mythicshot_editor::overlays::InputEvent>, items: Vec<mythicshot_editor::Item>, title: String) {
        let keys = events.iter().filter(|e| matches!(e.kind, mythicshot_editor::overlays::InputKind::KeyDown(_))).count();
        eprintln!("recording: {} frames, {} input events ({keys} key presses)", rec.frames.len(), events.len());
        let rec = Arc::new(rec);
        if self.settings.has_destination(DestId::Editor) || self.settings.has_destination(DestId::Picker) {
            self.open_video_editor(rec, events, items, title);
            return;
        }
        match dest::new_path_with_extension(&self.settings.dest_context(&title), "gif") {
            Ok(path) => {
                self.toast.post("Encoding GIF…".into(), None);
                let edit = video::Edit::new(&rec, self.settings.overlays);
                let spec = recorder_ui::ExportSpec { format: mythicshot_recording::export::Format::Gif, quality: self.settings.gif_quality, loop_forever: true, video_fps: self.settings.record_fps };
                self.encoding.push(recorder_ui::EncodeJob::start(rec, items, events, edit, spec, path, true));
            }
            Err(e) => {
                rec.delete_files();
                self.notify(e);
            }
        }
    }

    /// Each frame while recording: countdown, the glass band kept on top, errors, focus.
    fn tick_recording(&mut self, ctx: &egui::Context) {
        match self.bar_showing.as_mut().map(|bar| bar.tick(ctx, self.root)) {
            Some(capture_window::BarState::Shown) => self.bar_showing = None,
            Some(capture_window::BarState::Failed) => {
                // An unseen bar for a whole recording is worse than no recording.
                self.bar_showing = None;
                if let Some(s) = self.session.take() {
                    s.discard();
                }
                self.end_session(ctx);
                self.notify("The recording bar could not be shown, so the recording did not start.".into());
                return;
            }
            Some(capture_window::BarState::Pending) | None => {}
        }
        // Once recording is live, point the input hook at it.
        if let Some(clock) = self.session.as_ref().and_then(|s| s.clock()) {
            let origin = self.session.as_ref().map(|s| (s.rect.x, s.rect.y)).unwrap_or_default();
            let mut started = false;
            if let Ok(mut t) = self.tap.lock() {
                if t.is_none() {
                    *t = Some(input::Tap::new(clock, origin, self.settings.record_keys));
                    started = true;
                }
            }
            if started {
                self.ensure_input_hook();
                if std::mem::take(&mut self.draw_when_live) {
                    self.recording_action(ctx, recorder_ui::BarAction::ToggleDraw);
                }
            }
        }
        if let Some(s) = self.session.as_mut() {
            if let Err(e) = s.tick() {
                self.recording_action(ctx, recorder_ui::BarAction::Stop);
                self.notify(e);
                return;
            }
            let rect = s.rect;
            s.draw.show(ctx, rect);
        }
        if self.session.as_ref().is_some_and(|s| s.draw.take_done()) {
            self.recording_action(ctx, recorder_ui::BarAction::ToggleDraw);
        }
        if self.refocus_at.is_some_and(|t| Instant::now() >= t) {
            self.refocus_at = None;
            if let Some(h) = self.session.as_ref().and_then(|s| s.previous_foreground) {
                platform::set_foreground(h);
            }
        }
        // GIFs being encoded: progress in the toast, then the result.
        let mut finished = Vec::new();
        for (i, job) in self.encoding.iter().enumerate() {
            match job.take_result() {
                Some(r) => finished.push((i, r)),
                None => self.toast.post(format!("Encoding GIF… {:.0}%", job.progress() * 100.0), None),
            }
        }
        for (i, r) in finished.into_iter().rev() {
            self.encoding.remove(i);
            match r {
                Ok((path, size)) => {
                    let msg = format!("Saved GIF ({:.1} MB) {}", size as f64 / 1_048_576.0, path.display());
                    eprintln!("{msg}");
                    self.toast.post(msg, Some(path));
                }
                Err(e) => self.notify(format!("GIF export failed: {e}")),
            }
        }
    }

    /// A new capture: show the picker, or send it to every chosen destination.
    fn captured(&mut self, _ctx: &egui::Context, img: image::RgbaImage, title: String) {
        if self.settings.has_destination(DestId::Picker) {
            self.pickers.push(popups::PickerWindow::new(img, title));
        } else {
            let list: Vec<DestId> = self.settings.destinations().to_vec();
            self.send_to(img, title, &list);
        }
    }

    /// A capture the first-run tour was waiting for ended without an editor to follow into: the
    /// tour shows step 1 again, unchanged, in the main window.
    fn tour_capture_ended(&mut self) {
        let back = self.window.lock().is_ok_and(|mut s| s.tour.capture_cancelled());
        if back && tray::allowed(Command::OpenApp, self.activity()) {
            self.window_request = Some(main_window::Request::Page(main_window::Page::Home));
        }
    }

    /// The first-run tour and the editors: an editor opened from a capture at step 1 gets the
    /// side trip's cards; "Back to the tour" there (or that editor closing) brings the main window
    /// back with step 2; Skip there ends the tour. The editor itself is never closed by the tour.
    fn tour_editors(&mut self) {
        // The safety net: a capture the tour waits for that left nothing on screen (it failed,
        // was dropped, went to a file only, or its picker closed without an editor) shows step 1
        // again. Never while the picker is open: the window is not reopened over it.
        let capturing = self.window.lock().is_ok_and(|s| s.tour.stage == onboarding::Stage::Capturing && s.capture.is_none());
        if capturing && onboarding::capture_lost(self.overlay.is_some(), self.hide_then_run.is_waiting(), !self.pickers.is_empty(), false) {
            self.tour_capture_ended();
        }
        let followed = self.window.lock().ok().and_then(|s| s.tour.editor());
        let (mut back, mut skip) = (false, false);
        let mut open = false;
        for (w, _) in &self.editors {
            if let Ok(mut e) = w.editor.lock() {
                back |= e.take_tour_back();
                skip |= e.take_tour_skip();
                open |= Some(w.id) == followed && !e.closed;
                // Cards left from a tour that started again (Help › Show me around) go.
                if Some(w.id) != followed && e.tour_side.is_some() {
                    e.tour_side = None;
                }
            }
        }
        if followed.is_some() && !open {
            back = true;
        }
        if !(back || skip) {
            return;
        }
        // Only while the tour is in its editor state: both do nothing otherwise.
        if let Ok(mut s) = self.window.lock() {
            if skip { s.tour.skip_from_editor() } else { s.tour.back_from_editor() }
        }
        if back && !skip && tray::allowed(Command::OpenApp, self.activity()) {
            self.window_request = Some(main_window::Request::Page(main_window::Page::Home));
        }
    }

    /// Run destinations in order and confirm with one toast.
    fn send_to(&mut self, img: image::RgbaImage, title: String, list: &[DestId]) {
        let list: Vec<DestId> = if list.is_empty() { vec![DestId::Editor] } else { list.to_vec() };
        let mut messages = Vec::new();
        let mut path = None;
        for d in list {
            match d {
                DestId::Editor => self.open_editor(img.clone(), title.clone(), true),
                DestId::Picker => {}
                d => match dest::send(d, &img, &self.settings.dest_context(&title)) {
                    Ok(Sent::Cancelled) => {}
                    Ok(sent) => {
                        if path.is_none() {
                            path = sent.path().map(|p| p.to_path_buf());
                        }
                        messages.push(sent.describe());
                    }
                    Err(e) => messages.push(e),
                },
            }
        }
        if !messages.is_empty() {
            eprintln!("{}", messages.join(" | "));
            self.toast.post(messages.join("\n"), path);
        }
    }

    fn show_pickers(&mut self, ctx: &egui::Context) {
        let mut chosen = Vec::new();
        self.pickers.retain_mut(|p| {
            let Ok(mut state) = p.state.lock() else { return false };
            match std::mem::replace(&mut state.pick, popups::Pick::Waiting) {
                popups::Pick::Waiting => true,
                popups::Pick::Cancelled => false,
                popups::Pick::Chosen(d) => {
                    let img = std::mem::replace(&mut state.img, image::RgbaImage::new(1, 1));
                    chosen.push((img, state.title.clone(), d));
                    false
                }
            }
        });
        for (img, title, d) in chosen {
            self.send_to(img, title, &[d]);
        }
        for p in &mut self.pickers {
            p.show(ctx);
        }
    }

    /// Show a new editor window. Its menu bar shows the global shortcuts beside Capture region and Record region.
    fn add_editor(&mut self, mut editor: editor_ui::Editor) {
        editor.global_keys = self.settings.hotkeys.clone();
        self.editors.push((editor_ui::EditorWindow::new(editor), true));
    }

    /// Open `img` in a new editor. `from_capture`: it is a capture's picture (never an opened or
    /// dropped file), which the first-run tour follows when it was taken at step 1.
    fn open_editor(&mut self, img: image::RgbaImage, title: String, from_capture: bool) {
        let editor = editor_ui::Editor::new(img, title.clone(), self.settings.editor_keys.clone(), self.settings.dest_context(&title), self.settings.editor.clone());
        self.add_editor(editor);
        if !from_capture {
            return;
        }
        // A picture taken at the tour's step 1 (its "Try it now", the lit tile or the shortcut):
        // the tour follows it into this editor.
        let Some((w, _)) = self.editors.last() else { return };
        let trip = self.window.lock().ok().and_then(|mut s| {
            let path = s.tour.path?;
            let of = s.tour.steps().len();
            s.tour.follow_into_editor(w.id).then(|| onboarding::SideTrip::new(path, of, &onboarding::EditorFacts::of(&self.settings)))
        });
        if let (Some(trip), Ok(mut e)) = (trip, w.editor.lock()) {
            e.tour_side = Some(trip);
        }
    }

    /// Open a recording in the editor's video mode (the GIF editor).
    fn open_video_editor(&mut self, rec: Arc<mythicshot_recording::Recording>, events: Vec<mythicshot_editor::overlays::InputEvent>, items: Vec<mythicshot_editor::Item>, title: String) {
        let s = &self.settings;
        match editor_ui::Editor::new_video(rec.clone(), events, items, title.clone(), s.editor_keys.clone(), s.dest_context(&title), s.overlays, s.editor.clone()) {
            Ok(editor) => self.add_editor(editor),
            Err(e) => {
                rec.delete_files();
                self.notify(format!("Could not open the recording: {e}"));
            }
        }
    }

    /// Open the recording saved on this computer for a tour's chapter in the editor it was
    /// published from: Edit on the Tours page. When it cannot be opened, the Tours page says
    /// why on that tour's row. A recording kept as frames opens at once. One kept as a video is
    /// expanded first, on a thread of its own, with its progress on the row; the editor opens
    /// when [`AppEvent::ProjectOpened`] arrives.
    fn open_saved_project(&mut self, ctx: &egui::Context, key: project::ProjectKey) {
        let store = project::Store::default_root().map(project::Store::at);
        if let Some(opened) = open_at_once(store.as_ref(), &key, &self.settings) {
            match opened {
                Ok(editor) => self.add_editor(editor),
                Err(sentence) => self.edit_failed(&key, sentence),
            }
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        // The page refuses a second recording while one opens, and says so on the row.
        let Some(rows) = self.window.lock().ok().and_then(|s| s.tours.begin_open(&key, cancel.clone()).then(|| s.tours.open_rows())) else { return };
        let wake = ctx.clone();
        self.opening = Some(start_opening(OpenJob {
            store,
            key,
            // The one search of this run: when it has not ended yet, the thread waits for it.
            codec: Box::new(|| mythicshot_recording::ffmpeg::find_now().filter(|ffmpeg| ffmpeg.can_archive()).map(|ffmpeg| ffmpeg as &dyn mythicshot_recording::VideoCodec)),
            free: project::free_bytes,
            temp: tours_ui::new_edit_folder(&tours_ui::edit_base()),
            cancel,
            rows,
            tx: self.tx.clone(),
            wake: Box::new(move || wake.request_repaint()),
        }));
    }

    /// The expansion of a recording kept as a video has ended: open it in an editor, say on the
    /// tour's row why it did not open, or do nothing after a cancel.
    fn project_opened(&mut self, key: project::ProjectKey, result: Result<project::Loaded, project::LoadError>) {
        let cancelled = self.opening.take().is_some_and(|opening| opening.cancel.load(Ordering::SeqCst));
        if let Ok(s) = self.window.lock() {
            s.tours.open_ended(&key);
        }
        match after_open(cancelled, result).map(|ready| ready.and_then(|loaded| open_loaded(loaded, &self.settings))) {
            Some(Ok(editor)) => self.add_editor(editor),
            Some(Err(sentence)) => self.edit_failed(&key, sentence),
            None => {}
        }
    }

    fn edit_failed(&mut self, key: &project::ProjectKey, sentence: &str) {
        if let Ok(s) = self.window.lock() {
            s.tours.edit_failed(key, sentence);
        }
    }

    fn open_file(&mut self, ctx: &egui::Context) {
        let Some(path) = open_image::pick(&self.settings.output_dir) else { return };
        self.open_image_file(ctx, path);
    }

    /// Read the picture file at `path` within [`open_image::load`]'s limits on a thread of its
    /// own, so the windows stay responsive; [`AppEvent::ImageLoaded`] brings it back, and the
    /// editor is made here, on the app's thread. A request while others are being read is taken
    /// too: the newest wins ([`open_image::ImageLoads`]).
    fn open_image_file(&mut self, ctx: &egui::Context, path: PathBuf) {
        if let Some(job) = self.images.request(path) {
            self.start_image_read(ctx, job);
        }
    }

    fn start_image_read(&mut self, ctx: &egui::Context, job: open_image::ReadJob) {
        let (tx, wake) = (self.tx.clone(), ctx.clone());
        job.spawn(|img| img, move |generation, path, result| {
            let _ = tx.send(AppEvent::ImageLoaded(Box::new((generation, path, result))));
            wake.request_repaint();
        });
    }

    /// A picture file has been read: open it in an editor or say it could not be opened, when it
    /// is the newest request's; an older one is dropped without a word.
    fn image_loaded(&mut self, ctx: &egui::Context, generation: u64, path: &Path, result: Result<image::RgbaImage, image::ImageError>) {
        let (settled, next) = self.images.finished(generation, path, result);
        if let Some(job) = next {
            self.start_image_read(ctx, job);
        }
        match settled {
            open_image::Settled::Open(img, title) => self.open_editor(img, title, false),
            open_image::Settled::Failed(sentence) => self.notify(sentence),
            open_image::Settled::Superseded => {}
        }
    }

    fn show_editors(&mut self, ctx: &egui::Context) {
        self.collect_editor_prefs();
        let busy = self.activity().busy();
        for (w, _) in &self.editors {
            if let Ok(mut e) = w.editor.lock() {
                e.busy = busy;
            }
        }
        // What the editors' menu bars asked for since the last frame, in the order they asked.
        let requests: Vec<menu_bar::AppRequest> = self.editors.iter().filter_map(|(w, _)| w.editor.lock().ok().map(|mut e| std::mem::take(&mut e.app_requests))).flatten().collect();
        for request in requests {
            self.menu_request(ctx, request);
        }
        self.tick_quit(ctx);
        self.tour_editors();
        self.editors.retain(|(w, _)| !w.is_closed());
        for (w, first) in &mut self.editors {
            w.show(ctx, self.icon.clone(), std::mem::take(first));
        }
    }

    /// Pick up styles, tool and export choices changed in any editor, share
    /// them with the other open editors, and save them shortly after the last
    /// change (a slider drag changes them every frame).
    fn collect_editor_prefs(&mut self) {
        let mut changed: Option<settings::EditorPrefs> = None;
        for (w, _) in &self.editors {
            if let Ok(mut e) = w.editor.lock() {
                if std::mem::take(&mut e.prefs_changed) {
                    changed = Some(e.prefs.clone());
                }
                if let Some(o) = e.overlay_default.take() {
                    self.settings.overlays = o;
                    self.prefs_save_at = Some(Instant::now() + Duration::from_millis(500));
                }
            }
        }
        if let Some(prefs) = changed {
            for (w, _) in &self.editors {
                if let Ok(mut e) = w.editor.lock() {
                    // Other editors keep their current tool; they get the styles and export choices.
                    let tool = std::mem::take(&mut e.prefs.tool);
                    e.prefs = prefs.clone();
                    e.prefs.tool = tool;
                }
            }
            self.settings.editor = prefs;
            self.prefs_save_at = Some(Instant::now() + Duration::from_millis(500));
        }
        if self.prefs_save_at.is_some_and(|t| Instant::now() >= t) {
            self.prefs_save_at = None;
            self.save_settings();
        }
    }

    /// Do what a window's menu bar asked of the app. Showing the main window is held back while
    /// something is being captured, as from the tray menu.
    fn menu_request(&mut self, ctx: &egui::Context, request: menu_bar::AppRequest) {
        use menu_bar::AppRequest;
        match request {
            // A capture from an editor's File menu waits a moment, as one from the main window does,
            // so the menu has closed and the editor has drawn again before the desktop is taken.
            AppRequest::Run(cmd @ (Command::Region | Command::Record)) => {
                if tray::pending_may_run(self.activity()) {
                    self.menu_capture = true;
                    self.hide_then_run.start(cmd, Instant::now());
                }
            }
            AppRequest::Run(cmd) => {
                self.trigger = "menu bar";
                self.run(ctx, cmd);
            }
            AppRequest::Page(page) => {
                if tray::allowed(Command::OpenApp, self.activity()) {
                    self.window_request = Some(main_window::Request::Page(page));
                }
            }
            AppRequest::Preferences(tab) => {
                if tray::allowed(Command::Preferences, self.activity()) {
                    if let Ok(mut s) = self.window.lock() {
                        s.open_preferences(tab);
                    }
                    self.window_request = Some(main_window::Request::Page(main_window::Page::Preferences));
                }
            }
            // As Preferences is shown from an editor, with the check its Check now starts.
            AppRequest::CheckForUpdates => {
                if tray::allowed(Command::Preferences, self.activity()) {
                    if let Ok(mut s) = self.window.lock() {
                        s.check_for_updates();
                    }
                    self.window_request = Some(main_window::Request::Page(main_window::Page::Preferences));
                }
            }
            // Help › Show me around: the main window on Home, with the tour's welcome card.
            AppRequest::ShowMeAround => {
                if tray::allowed(Command::OpenApp, self.activity()) {
                    if let Ok(mut s) = self.window.lock() {
                        s.tour.welcome();
                    }
                    self.window_request = Some(main_window::Request::Page(main_window::Page::Home));
                }
            }
            AppRequest::LogFolder => {
                // `crash.log` and `capture.log` are beside the settings file.
                if let Some(dir) = Settings::path().parent() {
                    platform::open_folder(dir);
                }
            }
            AppRequest::Troubleshooting => {
                // The app points nowhere else for help: the README the installer puts beside the program.
                match std::env::current_exe().map(|exe| menu_bar::readme_beside(&exe)) {
                    Ok(readme) if readme.is_file() => platform::open_path(&readme),
                    _ => self.notify(menu_bar::NO_README.into()),
                }
            }
            // The browser or the mail program; a failure is said as Download page has always said it.
            AppRequest::DownloadPage | AppRequest::ReportProblem | AppRequest::SendFeedback => {
                if let Some(Err(e)) = menu_bar::open_link(request) {
                    self.notify(e);
                }
            }
        }
    }

    fn notify(&mut self, msg: String) {
        eprintln!("{msg}");
        self.toast.post(msg, None);
    }

    /// How an update ended that ran on after its editor was closed: the editor's status bar is
    /// gone, so it is said here. The job has written it to the log already.
    fn show_background_notices(&mut self) {
        let said = video_editor::background_notices().take();
        if !said.is_empty() {
            // Several that ended together share the one notification, a line each.
            self.toast.post(said.join("
"), None);
        }
    }

    /// Write to the settings file what the tour pages and their background jobs noted since the
    /// last look: a delete that did not finish (or one that now has), and the address the saved
    /// token belongs to. Neither is a secret, and neither is edited on the Preferences page.
    ///
    /// A save that failed earlier is tried again here too, a while after it failed; `now_or_never`
    /// (the app is closing) does not wait for that.
    fn save_publish_state(&mut self, now_or_never: bool) {
        let unfinished = self.window.lock().is_ok_and(|s| s.tours.unfinished().is_changed());
        let wanted = unfinished || publish_ui::has_token_site_change() || publish_ui::has_book_change() || self.save_retry.pending();
        if wanted && (now_or_never || self.save_retry.allows(Instant::now())) {
            self.save_settings();
        }
    }

    /// Every save of the settings file goes through here: what the background jobs noted is
    /// taken in first, with their list held still, so a save can never write an older list
    /// over a note a job has just put on disk.
    fn save_settings(&mut self) {
        if let Some(site) = publish_ui::take_token_site_change() {
            self.settings.publish_saved_for = Some(site);
        }
        if let Some(book) = publish_ui::take_book_change() {
            book.write_to(&mut self.settings);
        }
        let unfinished = self.window.lock().map(|s| s.tours.unfinished()).ok();
        let mut result = Ok(());
        match unfinished {
            Some(unfinished) => {
                unfinished.settle(|list| {
                    if let Some(list) = list {
                        self.settings.unfinished_deletes = list;
                    }
                    result = self.settings.save();
                    result.is_ok()
                });
            }
            None => result = self.settings.save(),
        }
        // A save that failed loses nothing: the settings stay in memory, and are saved again
        // by the next change, a while from now, or when the app closes.
        self.save_retry.record(&result, Instant::now());
    }

    fn settings_changed(&mut self) {
        self.save_settings();
        publish_ui::set_keep_recordings(self.settings.keep_published_recordings);
        publish_ui::set_warn_gb(self.settings.saved_recordings_warn_gb);
        project::set_enabled(self.settings.store_recordings_as_video);
        self.tray.sync(&self.settings);
        for (w, _) in &self.editors {
            if let Ok(mut e) = w.editor.lock() {
                e.keys = self.settings.editor_keys.clone();
                e.global_keys = self.settings.hotkeys.clone();
                e.set_output(self.settings.dest_context(""));
            }
        }
    }

    /// Register every global shortcut again, after the Print Screen choice changed.
    fn apply_hotkeys(&mut self) {
        self.hotkeys.take_print_screen = self.settings.take_print_screen;
        for a in Action::ALL {
            let b = self.settings.binding(*a).to_string();
            self.hotkeys.apply(*a, &b);
        }
        self.publish_taken_keys();
    }

    /// Tell the input hook which shortcuts to take now (recording ones only
    /// while a recording is on), starting it if any are.
    fn publish_taken_keys(&mut self) {
        let taken = self.hotkeys.taken();
        if taken.is_empty() && !self.key_hook_started {
            return;
        }
        let (tx, wake, listening) = (self.tx.clone(), self.wake.clone(), self.listening.clone());
        hook::set_taken_keys(taken, move |a| {
            // Recording a new shortcut: let the key through to the recorder.
            if listening.load(Ordering::Relaxed) {
                return false;
            }
            let _ = tx.send(AppEvent::Taken(a));
            let _ = wake.send(());
            true
        });
        self.ensure_input_hook();
    }

    fn set_binding(&mut self, bind: Bind, binding: String) {
        match bind {
            Bind::Global(action) => {
                self.settings.hotkeys.insert(action, binding.clone());
                self.hotkeys.apply(action, &binding);
                if hotkeys::print_screen_mods(&binding).is_some() || action.while_recording() || self.key_hook_started {
                    self.publish_taken_keys();
                }
            }
            Bind::Editor(action) => {
                self.settings.editor_keys.insert(action, binding);
            }
        }
        self.settings_changed();
    }

    /// Errors for the Hotkeys tab: global shortcuts the OS refused, and editor
    /// shortcuts used twice (the second one would never fire).
    fn binding_errors(&self) -> HashMap<Bind, String> {
        let mut errors: HashMap<Bind, String> = self.hotkeys.errors.iter().map(|(a, e)| (Bind::Global(*a), e.clone())).collect();
        let mut seen: HashMap<String, EditorAction> = HashMap::new();
        for a in EditorAction::ALL {
            let b = self.settings.editor_binding(*a).to_ascii_lowercase();
            if b.is_empty() {
                continue;
            }
            match seen.get(&b) {
                Some(first) => {
                    errors.insert(Bind::Editor(*a), format!("Already used by \"{}\"", first.label()));
                }
                None => {
                    seen.insert(b, *a);
                }
            }
        }
        errors
    }

    fn listen(&mut self, action: Option<Bind>) {
        self.settings_state.listening = action;
        self.recorder = ShortcutRecorder::default();
        self.listening.store(action.is_some(), Ordering::Relaxed);
        if action.is_some() {
            self.ensure_input_hook();
        }
    }

    /// Start the one input hook this process may have (rdev allows one). It
    /// forwards keys only while the settings page records a shortcut, and keys
    /// and clicks only while a recording is running.
    fn ensure_input_hook(&mut self) {
        if self.key_hook_started {
            return;
        }
        self.key_hook_started = true;
        let (tx, flag, tap, wake) = (self.tx.clone(), self.listening.clone(), self.tap.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let mut pointer = (0.0, 0.0);
            let result = hook::listen(move |ev: rdev::EventType| {
                if let rdev::EventType::MouseMove { x, y } = ev {
                    pointer = (x, y);
                    return;
                }
                if flag.load(Ordering::Relaxed) {
                    let _ = tx.send(AppEvent::Key(ev));
                    let _ = wake.send(());
                }
                // try_lock: the hook must never wait (see `wake`).
                if let Some(ev) = tap.try_lock().ok().and_then(|mut t| t.as_mut().and_then(|t| t.convert(&ev, pointer))) {
                    let _ = tx.send(AppEvent::Input(ev));
                }
            });
            // The release build has no console: the capture log says it.
            if let Err(e) = result {
                capture_log::append(&[capture_log::hook_failed_line(&capture_log::now(), &e)]);
            }
        });
    }

    fn record_key(&mut self, ev: &rdev::EventType) {
        let Some(action) = self.settings_state.listening else { return };
        match self.recorder.feed(ev) {
            Recorded::Pending => {}
            Recorded::Cancel => self.stop_listening(),
            Recorded::Clear => {
                self.stop_listening();
                self.set_binding(action, String::new());
            }
            Recorded::Done(binding) => {
                self.stop_listening();
                self.set_binding(action, binding);
            }
        }
    }

    fn stop_listening(&mut self) {
        self.settings_state.listening = None;
        self.listening.store(false, Ordering::Relaxed);
    }

    /// Each frame: apply what the main window queued, start a capture it asked for once it is
    /// hidden, and keep it drawn while it is open.
    fn main_window(&mut self, ctx: &egui::Context) {
        self.save_publish_state(false);
        // "+ Add profile…" or "Manage profiles…" in a dialog: the Workspace page takes it.
        if publish_ui::has_profiles_request()
            && self.window.lock().is_ok_and(|s| !s.nav.is_open() || s.nav.page() != main_window::Page::Workspace)
            && tray::allowed(Command::OpenApp, self.activity())
        {
            self.window_request = Some(main_window::Request::Page(main_window::Page::Workspace));
        }
        if self.save_retry.pending() {
            ctx.request_repaint_after(settings::SAVE_RETRY_AFTER);
        }
        // Pull what the window did since our last frame.
        let (actions, edited, tab, capture, edit_project, requests, open, window_size) = {
            let mut s = self.window.lock().expect("main window state");
            s.settle(ctx);
            let actions = std::mem::take(&mut s.prefs.actions);
            let edited = if actions.is_empty() { None } else { Some(s.prefs.settings.clone()) };
            (actions, edited, s.prefs.state.tab, s.capture.take(), s.edit_project.take(), std::mem::take(&mut s.app_requests), s.open_image.take(), s.size_to_save.take())
        };
        // The first-run tour was finished or skipped: it never starts by itself again.
        if self.window.lock().is_ok_and(|mut s| s.tour.take_seen()) {
            self.settings.onboarding_seen = true;
            if let Ok(mut s) = self.window.lock() {
                s.prefs.settings.onboarding_seen = true;
            }
            self.save_settings();
        }
        // The user gave the main window a size by hand: it opens at that size from now on.
        if main_window::size_changes(&mut self.settings, window_size) {
            self.save_settings();
        }
        // The Open image tile: exactly what the tray's "Open image from file…" runs. A picture
        // dropped on the window opens the same way as one picked there. The window stays.
        match open {
            Some(open_image::OpenImage::Pick) => self.run(ctx, Command::OpenFile),
            Some(open_image::OpenImage::Dropped(path)) => self.open_image_file(ctx, path),
            None => {}
        }
        for request in requests {
            self.menu_request(ctx, request);
        }
        self.settings_state.tab = tab;
        let edited = edited.unwrap_or_else(|| self.settings.clone());
        // Which app the user is in, for a capture started from the main window.
        if let Some(front) = platform::foreground_window() {
            self.last_foreground.note(front, platform::window_kind(front));
        }
        for a in actions {
            match a {
                UiAction::Listen(action) => self.listen(Some(action)),
                UiAction::StopListening => self.stop_listening(),
                UiAction::SetBinding(action, b) => {
                    self.stop_listening();
                    self.set_binding(action, b);
                }
                UiAction::ResetAll => {
                    self.stop_listening();
                    for a in Action::ALL {
                        self.set_binding(Bind::Global(*a), a.default_binding().to_string());
                    }
                    for a in EditorAction::ALL {
                        self.set_binding(Bind::Editor(*a), a.default_binding().to_string());
                    }
                }
                UiAction::OpenSettingsFolder => {
                    if let Some(dir) = Settings::path().parent() {
                        platform::open_folder(dir);
                    }
                }
                UiAction::SettingsChanged => {
                    // The General and Output tabs and the Workspace page edit fields directly; shortcuts go through SetBinding.
                    self.settings.take_edited(&edited);
                    self.settings_changed();
                }
                UiAction::SetTakePrintScreen(on) => {
                    self.settings.take_print_screen = on;
                    self.apply_hotkeys();
                    self.settings_changed();
                }
                UiAction::SetAutostart(on) => {
                    if let Err(e) = platform::set_autostart(on) {
                        self.notify(e);
                    }
                }
                // A page switch: the main window takes it and never queues it.
                UiAction::OpenWorkspace => {}
            }
        }
        // Edit on the Tours page: the saved recording opens in an editor; the window stays.
        if let Some(key) = edit_project {
            self.open_saved_project(ctx, key);
        }
        // A Home tile: close the window so it is not in the picture, then capture. It stays
        // closed afterwards, so it never comes back over the overlay or the editor.
        if let Some(cmd) = capture {
            if let Ok(mut s) = self.window.lock() {
                s.close_window();
                s.settle(ctx);
            }
            self.window_request = None;
            self.menu_capture = false;
            // Focus goes back to the app the user came from, so "Window" captures that one.
            if let Some(previous) = self.last_foreground.get() {
                platform::set_foreground(previous);
            }
            self.hide_then_run.start(cmd, Instant::now());
        }
        if let Some(cmd) = self.hide_then_run.take_due(Instant::now()) {
            // Anything started in the meantime dropped it already (see `run`); this is the last check.
            if tray::pending_may_run(self.activity()) {
                // "Window" never captures one of our own windows.
                let front = platform::foreground_window().map(platform::window_kind);
                self.trigger = if std::mem::take(&mut self.menu_capture) { "menu bar" } else { "app window" };
                self.run(ctx, main_window::tile_command(cmd, front));
            }
        }
        if let Some(wait) = self.hide_then_run.due_in(Instant::now()) {
            ctx.request_repaint_after(wait);
        }

        // Push the current state back and keep the window drawn while it is open.
        // A closed window costs nothing more per frame.
        let open = self.window.lock().map(|s| s.nav.is_open()).unwrap_or(false);
        if !open && self.window_request.is_none() {
            return;
        }
        {
            let mut s = self.window.lock().expect("main window state");
            s.busy = self.activity().busy();
            let p = &mut s.prefs;
            p.settings = self.settings.clone();
            p.errors = self.binding_errors();
            p.snipping_tool = self.snipping_tool;
            p.autostart = platform::autostart_enabled();
            p.state.listening = self.settings_state.listening;
        }
        main_window::show(ctx, &self.window, self.icon.clone(), self.window_request.take());
    }
}

/// What a close request to the root window does. The root window is the capture overlay, the
/// recording bar, or hidden; Alt+F4 or a WM_CLOSE meant for another program can reach it. The app
/// itself ends only through Quit or an update (`closing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAnswer {
    /// Quit or an update asked: the app closes.
    Allow,
    /// The capture on screen ends as cancelled, as Escape ends it.
    CancelCapture,
    /// The recording stops and is kept, as the bar's Stop button does (the bar has no close).
    StopRecording,
    /// Nothing on screen: nothing to do.
    Ignore,
}

fn close_answer(closing: Option<&str>, overlay: bool, recording: bool) -> CloseAnswer {
    match (closing, overlay, recording) {
        (Some(_), _, _) => CloseAnswer::Allow,
        (None, true, _) => CloseAnswer::CancelCapture,
        (None, false, true) => CloseAnswer::StopRecording,
        (None, false, false) => CloseAnswer::Ignore,
    }
}

impl eframe::App for App {
    /// Runs before every frame, and also while nothing is shown: a close request to the root
    /// window is answered here, so it never ends the app unasked.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        self.last_close_request = Some(Instant::now());
        let answer = close_answer(self.closing, self.overlay.is_some(), self.session.is_some());
        if answer == CloseAnswer::Allow {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        let done = match answer {
            CloseAnswer::CancelCapture => {
                self.finish_overlay(ctx, Outcome::Cancel);
                "capture cancelled"
            }
            CloseAnswer::StopRecording => {
                self.recording_action(ctx, recorder_ui::BarAction::Stop);
                "recording stopped and kept, as its Stop button does"
            }
            _ => "ignored, nothing on screen",
        };
        capture_log::append(&[capture_log::close_request_line(&capture_log::now(), done)]);
    }

    /// A publish or tour export still running is cancelled and given a few seconds to remove what it
    /// wrote (a tour export's temporary file or partial folder); a publish's temporary folder goes if it
    /// has not ended in time.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The UI framework comes here on every way out it takes, an error of its own included.
        crash_log::flush_repeats();
        if let Some(line) = crash_log::unexpected_exit_line(&crash_log::now(), self.closing.is_some(), self.last_close_request.map(|t| t.elapsed().as_secs()), crash_log::last_error().as_deref()) {
            crash_log::append_at(&crash_log::path(), &line);
        }
        // A size the main window was given by hand in the last moments is saved first, before
        // the waits below.
        let window_size = self.window.lock().ok().and_then(|mut s| s.size_at_exit());
        if main_window::size_changes(&mut self.settings, window_size) {
            self.save_settings();
        }
        // A recording that is being expanded for an editor stops at its next frame, and the
        // folder it was expanded into is removed.
        if let Some(opening) = self.opening.take() {
            stop_opening(opening, &self.rx, Duration::from_secs(2));
        }
        // A recording that is being stored as video is left as its frames: the conversion stops at
        // its next frame and is given a moment, so that no ffmpeg runs on after the app.
        project::shutdown(Duration::from_secs(3));
        publish_ui::shutdown(std::time::Duration::from_secs(5));
        // A delete that was noted as unfinished in the last moments is on disk before the app is gone,
        // and so is a change whose save failed earlier, if the file can be written by now.
        self.save_publish_state(true);
        // An add to a site was cancelled above; one already swapping its tour in finishes or rolls back first.
        site::wait_for_adds(std::time::Duration::from_secs(30));
        // Closing for an update: msiexec starts on the installer checked and held open since, as
        // the very last thing. The handle stays open until the process has gone, so the file
        // cannot be changed, moved or deleted before then.
        if let Some(held) = self.install_on_exit.take() {
            match update::start_installer(&held, update::Version::running(), &update::pending::path(), &update::WindowsLaunch) {
                Ok(true) => update::log("install: msiexec started"),
                Ok(false) => update::log("install: msiexec started, the note for the next start could not be written"),
                Err(e) => update::log(&format!("install: not started ({e})")),
            }
            std::mem::forget(held);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Transparent, so the live draw window can be see-through. Every
        // other window paints its own background.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.root = root_window(frame);
        if !self.root_hidden_from_capture {
            self.root_hidden_from_capture = self.root.is_some_and(platform::exclude_from_capture);
        }
        if !self.hidden_at_start {
            // eframe shows the root window after its first frame even when it was
            // built invisible; hide it until a capture starts.
            self.hidden_at_start = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        // Ctrl and plus, minus or 0 zoom every window, or none, as the setting says; egui reads
        // the switch at the end of each pass.
        settings_ui::set_zoom_keys(&ctx, self.settings.zoom_with_keys);
        self.handle_events(&ctx);
        self.tick_update(&ctx);

        // Test hook: open an image file in the editor at start.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("MYTHICSHOT_TEST_OPEN") {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !DONE.swap(true, Ordering::Relaxed) {
                if let Ok(img) = image::open(&path) {
                    self.open_editor(img.to_rgba8(), "Test image".into(), false);
                }
            }
        }

        // Test hook: open Preferences the way the tray does, N ms after start.
        #[cfg(debug_assertions)]
        if let Some(ms) = std::env::var("MYTHICSHOT_TEST_PREFS_MS").ok().and_then(|v| v.parse::<u128>().ok()) {
            static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if self.started.elapsed().as_millis() > ms && !DONE.swap(true, Ordering::Relaxed) {
                self.run(&ctx, Command::Preferences);
            }
        }

        if let Some(ov) = self.overlay.as_mut() {
            let client = self.presenting.as_mut().and_then(|p| p.before_frame(&ctx, self.root));
            ov.on_screen = self.presenting.as_ref().is_none_or(capture_window::Presenting::on_screen);
            let moved = self.presenting.as_ref().is_some_and(capture_window::Presenting::moved);
            match ov.ui(ui, client, moved) {
                Outcome::Continue => {
                    let after = self.presenting.as_mut().map(|p| p.after_frame(&ctx, &ov.note));
                    if let Some(notice) = capture_window::abort_notice(after) {
                        self.finish_overlay(&ctx, Outcome::Cancel);
                        self.notify(notice.into());
                    }
                }
                outcome => self.finish_overlay(&ctx, outcome),
            }
        } else if let Some(action) = self.session.as_ref().and_then(|s| s.bar_ui(ui, self.settings.record_keys)) {
            self.recording_action(&ctx, action);
        }
        if self.overlay.is_none() && self.session.is_none() {
            self.parking.tick(self.root);
        }
        // Once a second: the input hook against Windows' record of input. Only noted, nothing done.
        if self.key_hook_started
            && let (Some((system, now)), Some(hook_tick)) = (platform::input_ticks(), hook::last_event_tick())
            && let hook::Verdict::Suspect { lag_ms } = self.hook_watch.check(now, system, hook_tick)
        {
            capture_log::append(&[capture_log::hook_suspect_line(&capture_log::now(), lag_ms)]);
        }
        self.tick_recording(&ctx);
        self.show_editors(&ctx);
        self.show_pickers(&ctx);
        self.show_background_notices();
        self.toast.show(&ctx);
        self.main_window(&ctx);
        // Keep the event loop ticking slowly while hidden so queued events are never stranded.
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// The root window's native handle.
#[cfg(windows)]
fn root_window(frame: &eframe::Frame) -> Option<platform::WindowId> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
fn root_window(_frame: &eframe::Frame) -> Option<platform::WindowId> {
    None
}

/// Whether opening the recording saved for `key` can take long, and so runs on a thread of its
/// own: when it is kept as a video. A recording kept as frames, and one that is not there or
/// cannot be read, is answered at once.
fn needs_thread(store: Option<&project::Store>, key: &project::ProjectKey) -> bool {
    store.is_some_and(|store| store.form_of(key) == Some(project::Form::Video))
}

/// [`open_at_once`] as the tests of the Tours page ask it: a recording kept as a video, which
/// the app opens on a thread, answers here that it needs ffmpeg.
#[cfg(test)]
fn open_saved(store: Option<&project::Store>, key: &project::ProjectKey, settings: &Settings) -> Result<editor_ui::Editor, &'static str> {
    open_at_once(store, key, settings).unwrap_or(Err(tours_ui::NEEDS_FFMPEG))
}

/// Open the recording saved for `key` in an editor on the caller's thread, when that can be
/// done at once; None when it runs on a thread of its own ([`start_opening`]): the recording
/// is kept as a video.
fn open_at_once(store: Option<&project::Store>, key: &project::ProjectKey, settings: &Settings) -> Option<Result<editor_ui::Editor, &'static str>> {
    if needs_thread(store, key) {
        return None;
    }
    at_once(store.ok_or(project::LoadError::NotSaved).and_then(|store| store.load(key)), settings)
}

/// What a load on the caller's thread ended in: an editor, or the sentence for the tour's
/// row. None when it found the recording kept as a video after all (the conversion queue
/// stored it so between the look at its form and the load): nothing is wrong, and opening it
/// is the thread's.
fn at_once(loaded: Result<project::Loaded, project::LoadError>, settings: &Settings) -> Option<Result<editor_ui::Editor, &'static str>> {
    match loaded {
        Err(project::LoadError::NeedsFfmpeg) => None,
        Err(e) => Some(Err(tours_ui::load_sentence(&e).unwrap_or(tours_ui::SAVED_DAMAGED))),
        Ok(loaded) => Some(open_loaded(loaded, settings)),
    }
}

/// What the app does with an expansion that has ended, `cancelled` being whether Cancel was
/// pressed for it: the recording to put into an editor, the sentence for the tour's row, or
/// None for nothing at all. A recording that was ready when Cancel was pressed goes to no
/// editor: its frames are removed and its project is let go of. A cancelled open says nothing,
/// whatever it ended with.
fn after_open(cancelled: bool, result: Result<project::Loaded, project::LoadError>) -> Option<Result<project::Loaded, &'static str>> {
    match result {
        Ok(loaded) if cancelled => {
            loaded.rec.delete_files();
            None
        }
        Ok(loaded) => Some(Ok(loaded)),
        Err(_) if cancelled => None,
        Err(e) => tours_ui::load_sentence(&e).map(Err),
    }
}

/// Put a loaded project into an editor. The error is the sentence for the tour's row.
fn open_loaded(loaded: project::Loaded, settings: &Settings) -> Result<editor_ui::Editor, &'static str> {
    let (title, rec) = (loaded.restored.title.clone(), loaded.rec.clone());
    // A recording that cannot be read after all: the editor has let go of the project again,
    // and frames that were expanded for it are removed (a saved recording's own are not its to remove).
    editor_ui::Editor::open_project(loaded, settings.editor_keys.clone(), settings.dest_context(&title), settings.overlays, settings.editor.clone()).map_err(|_| {
        rec.delete_files();
        tours_ui::SAVED_DAMAGED
    })
}

fn main() -> eframe::Result {
    // A build with the test stubs answers every file dialog, clipboard, print, mail and browser
    // call with a stub: it must never run as the app.
    if dest::STUBBED {
        eprintln!("This is a test build of Mythicshot; it does not run as the app.");
        std::process::exit(2);
    }
    // Before any other thread starts: panics on every thread, and the errors the UI framework
    // ends the app on without one, go to `crash.log` (see `crash_log`).
    crash_log::install_panic_hook();
    crash_log::install_logger();
    // Steps the installer runs; these never start the app.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--installer") {
        platform::installer_step(args.get(i + 1).map(String::as_str).unwrap_or(""));
        return Ok(());
    }
    // Debug builds can run beside an installed copy for tests.
    let second_allowed = cfg!(debug_assertions) && std::env::var_os("MYTHICSHOT_TEST_SECOND_COPY").is_some();
    if !second_allowed && !platform::single_instance() {
        eprintln!("Mythicshot is already running");
        return Ok(());
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: ViewportBuilder::default()
            .with_title("Mythicshot")
            // An empty icon: eframe would otherwise put its own on the first window that becomes active.
            // The windows get theirs from `app_icon`.
            .with_icon(Arc::new(egui::IconData::default()))
            .with_visible(false)
            .with_decorations(false)
            .with_taskbar(false)
            .with_always_on_top()
            // eframe's OpenGL backend picks one pixel format for every window from
            // the root; it must have alpha for the live draw window to be see-through.
            .with_transparent(true)
            .with_resizable(false)
            .with_position([-32000.0, -32000.0])
            .with_inner_size([1.0, 1.0]),
        run_and_return: false,
        ..Default::default()
    };
    eframe::run_native("Mythicshot", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tours_ui::tests::{FakeCodec, temp_store, video_project};

    const SITE: &str = "https://tours.example.com";
    const TOUR: &str = "tour_bbbbbbbbbbbbbbbbbbbbbbbb";
    const CHAPTER: &str = "ch_aaaaaaaaaaaaaaaaaaaaaaaa";

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The job the app starts for Edit on a recording kept as a video, with a codec of the test's.
    fn job(store: &project::Store, key: &project::ProjectKey, codec: FakeCodec, temp: &Path, tx: Sender<AppEvent>) -> OpenJob {
        let codec: &'static FakeCodec = Box::leak(Box::new(codec));
        OpenJob { store: Some(store.clone()), key: key.clone(), codec: Box::new(move || Some(codec as &dyn mythicshot_recording::VideoCodec)), free: |_| None, temp: temp.to_path_buf(), cancel: Arc::default(), rows: tours_ui::OpenRows::default(), tx, wake: Box::new(|| {}) }
    }

    /// A close request (Alt+F4, or a WM_CLOSE meant for another program) to the root window: on
    /// the capture overlay it cancels the capture, on the recording bar it stops and keeps the
    /// recording, hidden it is ignored; the app closes only for Quit or an update.
    #[test]
    fn a_close_request_ends_what_is_on_screen_and_never_the_app_unasked() {
        assert_eq!(close_answer(None, true, false), CloseAnswer::CancelCapture);
        assert_eq!(close_answer(None, true, true), CloseAnswer::CancelCapture, "the overlay is in front");
        assert_eq!(close_answer(None, false, true), CloseAnswer::StopRecording);
        assert_eq!(close_answer(None, false, false), CloseAnswer::Ignore);
        for (overlay, recording) in [(false, false), (true, false), (false, true)] {
            assert_eq!(close_answer(Some("quit"), overlay, recording), CloseAnswer::Allow);
            assert_eq!(close_answer(Some("update"), overlay, recording), CloseAnswer::Allow);
        }
        assert_eq!(
            capture_log::close_request_line("t", "capture cancelled"),
            "-- t close request to the capture window (Alt+F4 or another program): capture cancelled; the app stays open"
        );
    }

    #[test]
    fn an_open_that_runs_when_the_app_closes_is_cancelled_and_its_folder_removed() {
        let (tmp, store) = temp_store();
        let saved = video_project(&store, SITE, TOUR, CHAPTER, "Testing");
        let temp = tours_ui::new_edit_folder(&tmp.path().join("edits"));

        // The expansion is in the middle of its work when the app closes.
        let (tx, rx) = mpsc::channel();
        let (reached, waiting) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
        let (at_work, hold) = (reached.clone(), waiting.clone());
        let slow = FakeCodec {
            during: Some(Box::new(move |i| {
                at_work.store(true, Ordering::SeqCst);
                // The second picture takes as long as the test says, a minute at most.
                let until = Instant::now() + Duration::from_secs(60);
                while i == 1 && hold.load(Ordering::SeqCst) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(2));
                }
            })),
            ..FakeCodec::default()
        };
        let opening = start_opening(job(&store, &saved.key, slow, &temp, tx));
        until("the expansion is at work", || reached.load(Ordering::SeqCst) && temp.is_dir());
        assert!(!opening.thread.is_finished(), "the app's thread never waited for it");
        let (cancel, started) = (opening.cancel.clone(), Instant::now());
        // The picture is done right after the app said stop: the next one is never read.
        let release = waiting.clone();
        std::thread::spawn(move || {
            until("the app said stop", || cancel.load(Ordering::SeqCst));
            release.store(false, Ordering::SeqCst);
        });
        stop_opening(opening, &rx, Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(1), "it stopped within a second: {:?}", started.elapsed());
        assert!(!temp.exists(), "the folder it was expanded into is removed");
        assert!(rx.try_recv().is_err(), "nothing is left waiting for an app that is gone");

        // The recording was ready and no editor had taken it yet when the app closes.
        let (tx, rx) = mpsc::channel();
        let opening = start_opening(job(&store, &saved.key, FakeCodec::default(), &temp, tx));
        until("the expansion has ended", || opening.thread.is_finished());
        assert!(temp.join("frames.zst").is_file());
        stop_opening(opening, &rx, Duration::ZERO);
        assert!(!temp.exists());

        // The app is gone before the expansion ends: the thread removes what it made.
        let (tx, rx) = mpsc::channel();
        waiting.store(true, Ordering::SeqCst);
        let hold = waiting.clone();
        let late = FakeCodec {
            during: Some(Box::new(move |_| {
                let until = Instant::now() + Duration::from_secs(60);
                while hold.load(Ordering::SeqCst) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(2));
                }
            })),
            ..FakeCodec::default()
        };
        let opening = start_opening(job(&store, &saved.key, late, &temp, tx));
        until("the expansion is at work", || temp.is_dir());
        drop(rx);
        waiting.store(false, Ordering::SeqCst);
        until("the expansion has ended", || opening.thread.is_finished());
        assert!(!temp.exists());

        // None of it changed the project or left it open: it opens once more, and reaches the app as one event.
        let (tx, rx) = mpsc::channel();
        let opening = start_opening(job(&store, &saved.key, FakeCodec::default(), &temp, tx));
        until("the expansion has ended", || opening.thread.is_finished());
        let Ok(AppEvent::ProjectOpened(done)) = rx.try_recv() else { panic!("the app was not told") };
        assert!(rx.try_recv().is_err(), "it is told once");
        let (key, result) = *done;
        let loaded = result.expect("the recording opens");
        assert_eq!((key, loaded.rec.frames.len()), (saved.key.clone(), 3));
        loaded.rec.delete_files();
    }

    #[test]
    fn a_search_for_ffmpeg_that_breaks_off_still_reports_the_open_as_ended() {
        let (tmp, store) = temp_store();
        let saved = video_project(&store, SITE, TOUR, CHAPTER, "Testing");
        let temp = tours_ui::new_edit_folder(&tmp.path().join("edits"));
        let (tx, rx) = mpsc::channel();
        let woken = Arc::new(AtomicBool::new(false));
        let wake = woken.clone();
        let broken = OpenJob { codec: Box::new(|| panic!("the search for ffmpeg of this test breaks off")), wake: Box::new(move || wake.store(true, Ordering::SeqCst)), ..job(&store, &saved.key, FakeCodec::default(), &temp, tx) };
        let opening = start_opening(broken);
        until("the thread has ended", || opening.thread.is_finished());
        let Ok(AppEvent::ProjectOpened(done)) = rx.try_recv() else { panic!("the app was not told, and the row would say opening for the rest of the run") };
        assert!(rx.try_recv().is_err(), "it is told once");
        let (key, result) = *done;
        assert_eq!(key, saved.key);
        let error = result.err().expect("nothing opened");
        assert_eq!(tours_ui::load_sentence(&error), Some(tours_ui::SAVED_DAMAGED));
        assert!(woken.load(Ordering::SeqCst) && !temp.exists());
        // The project was never touched: it opens with a search that works.
        let (tx, rx) = mpsc::channel();
        let opening = start_opening(job(&store, &saved.key, FakeCodec::default(), &temp, tx));
        until("the expansion has ended", || opening.thread.is_finished());
        stop_opening(opening, &rx, Duration::ZERO);
    }

    /// A recording expanded from a video, as the opening thread hands it over, and its folder.
    fn expanded(tmp: &Path, store: &project::Store, key: &project::ProjectKey) -> (project::Loaded, PathBuf) {
        let temp = tours_ui::new_edit_folder(&tmp.join("edits"));
        let loaded = store.load_with(key, &project::Expand { codec: Some(&FakeCodec::default()), temp: &temp, keep_going: &|_, _| true });
        (loaded.expect("the recording expands"), temp)
    }

    #[test]
    fn what_the_app_does_with_an_open_that_ended_depends_on_cancel_and_the_result() {
        use project::LoadError;
        let (tmp, store) = temp_store();
        let saved = video_project(&store, SITE, TOUR, CHAPTER, "Testing");
        // Ready, and nobody cancelled: it goes to an editor, with its frames.
        let (loaded, temp) = expanded(tmp.path(), &store, &saved.key);
        let Some(Ok(loaded)) = after_open(false, Ok(loaded)) else { panic!("a recording that is ready opens") };
        assert!(temp.join("frames.zst").is_file());
        loaded.rec.delete_files();
        drop(loaded);
        // Ready, but Cancel was pressed when the last frame was through: no editor, the frames
        // are removed and the project is let go of.
        let (loaded, temp) = expanded(tmp.path(), &store, &saved.key);
        assert!(after_open(true, Ok(loaded)).is_none());
        assert!(!temp.exists());
        assert!(!matches!(store.load(&saved.key), Err(LoadError::AlreadyOpen)));
        // It did not open: the sentence of the reason.
        for (error, sentence) in [(LoadError::NeedsFfmpeg, tours_ui::NEEDS_FFMPEG), (LoadError::VideoDamaged, tours_ui::VIDEO_DAMAGED), (LoadError::NoRoom, tours_ui::NO_ROOM), (LoadError::AlreadyOpen, tours_ui::ALREADY_OPEN), (LoadError::Damaged("anything".into()), tours_ui::SAVED_DAMAGED)] {
            assert_eq!(after_open(false, Err(error.clone())).map(|said| said.err()), Some(Some(sentence)), "{error:?}");
            // Cancelled, whatever it ended with: nothing is said.
            assert!(after_open(true, Err(error)).is_none());
        }
        assert!(after_open(false, Err(LoadError::Cancelled)).is_none());
        assert!(after_open(true, Err(LoadError::Cancelled)).is_none());
    }

    #[test]
    fn a_recording_that_became_a_video_while_it_was_asked_for_goes_to_the_thread() {
        use project::LoadError;
        let (_tmp, store) = temp_store();
        let settings = Settings::default();
        let frames = crate::tours_ui::tests::save_project(&store, SITE, TOUR, CHAPTER, "Testing");
        // Kept as frames: opened at once.
        assert!(matches!(open_at_once(Some(&store), &frames.key, &settings), Some(Ok(_))));
        // The queue stored it as video between the look at its form and the load: the load says
        // it needs ffmpeg, and that is the thread's to find out, not a sentence for the row.
        assert!(at_once(Err(LoadError::NeedsFfmpeg), &settings).is_none());
        // Every other answer is given at once.
        for (error, sentence) in [(LoadError::NotSaved, tours_ui::NOT_SAVED), (LoadError::AlreadyOpen, tours_ui::ALREADY_OPEN), (LoadError::Newer, tours_ui::SAVED_NEWER), (LoadError::Damaged("anything".into()), tours_ui::SAVED_DAMAGED)] {
            assert_eq!(at_once(Err(error), &settings).map(|opened| opened.err()), Some(Some(sentence)));
        }
        // A project that is a video when it is looked at never tries the load on the window's thread.
        let video = video_project(&store, SITE, "tour_aaaaaaaaaaaaaaaaaaaaaaaa", CHAPTER, "Getting started");
        assert!(open_at_once(Some(&store), &video.key, &settings).is_none());
        assert!(matches!(open_at_once(None, &video.key, &settings), Some(Err(sentence)) if sentence == tours_ui::NOT_SAVED));
    }
}
