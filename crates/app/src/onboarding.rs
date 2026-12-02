//! The first-run tour: once on the first run after a fresh install (never after an update), and
//! again whenever Help › Show me around is chosen. A welcome card offers two paths; each step
//! lights one real control of the main window (the rest of the window dimmed and taking no
//! clicks) and puts a card beside it with the step's words, its place and Skip, Back and Next.
//!
//! The tour only points, with one exception the person asks for: step 1's "Try it now" starts
//! the Region tile's own capture. When a capture made at step 1 (that button, the lit tile or
//! the shortcut) opens the editor, the tour follows it there for at most three cards on the
//! editor's real controls ([`SideTrip`]), then comes back to step 2 on Home. The editor is left
//! open as it is: nothing of the picture is ever discarded by the tour.
//!
//! The tour hides (and offers to resume) when the window shows another page than the step's, a
//! dialog the step does not expect is open, or the window is closed: it never draws over the
//! wrong screen. Finishing or skipping it marks it seen in the settings.
//!
//! The words are the approved mockup's; the shortcuts named are the hotkey settings' own.

use std::cell::Cell;

use eframe::egui::{self, CornerRadius, Id, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::hotkeys::{self, Action, EditorAction};
use crate::main_window::Page;
use crate::theme;
use crate::tray::Command;

// ---- What the tour says (the approved mockup's words; the editor cards' are proposed) ----

pub const WELCOME_TITLE: &str = "Welcome to Mythicshot";
pub const WELCOME_TEXT: &str = "Capture your screen, record GIFs, and turn your clicks into a guided tour. How do you want to use it?";
pub const LOCAL_CHOICE: &str = "On this computer only";
pub const LOCAL_CHOICE_TEXT: &str = "Record, edit and save to your own files. No account, nothing goes online.";
pub const LOCAL_STEPS: &str = "5 short steps";
pub const CLOUD_CHOICE: &str = "This computer and Mythicshot Cloud";
pub const CLOUD_CHOICE_TEXT: &str = "Everything above, plus share with a link. Free trial, no card needed.";
pub const CLOUD_STEPS: &str = "7 short steps";
pub const SKIP_TOUR: &str = "Skip the tour";
pub const WELCOME_NOTE: &str = "You can change this any time. The tour is under Help › Show me around.";
pub const SKIP: &str = "Skip";
pub const BACK: &str = "Back";
pub const NEXT: &str = "Next";
pub const FINISH: &str = "Start using Mythicshot";
/// Proposed: step 1's button that starts the Region tile's own capture.
pub const TRY_IT: &str = "Try it now";
/// Proposed: the last editor card's Next.
pub const BACK_TO_TOUR: &str = "Back to the tour";
/// Proposed: the line while the tour is hidden.
pub const PAUSED: &str = "The tour is paused.";
/// Proposed.
pub const RESUME: &str = "Resume the tour";
/// Proposed.
pub const END_TOUR: &str = "End the tour";
/// The Help menu's entry.
pub const SHOW_ME_AROUND: &str = "Show me around";
/// Proposed: the editor cards' titles.
pub const SIDE_DRAW: &str = "Draw on it";
pub const SIDE_SAVE: &str = "Save it";
pub const SIDE_PUBLISH: &str = "Share it with a link";

/// The card's width, and the room kept between the lit control and the card.
const CARD_WIDTH: f32 = 310.0;
const WELCOME_WIDTH: f32 = 540.0;
const GAP: f32 = 14.0;
/// How far the gold outline stands off the lit control.
pub const PAD: f32 = 6.0;
const EDGE: f32 = 12.0;

/// Which way the person wants to use Mythicshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Local,
    Cloud,
}

/// A real control a step lights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// The Home page's Capture tiles.
    Tiles,
    /// The Record tile.
    RecordTile,
    /// The Home page's Recent list.
    Recent,
    /// The sidebar's Preferences entry.
    NavPreferences,
    /// The sidebar's Workspace entry.
    NavWorkspace,
    /// The Workspace page's add form.
    AddForm,
    /// The sign-in window with its code.
    CodeView,
    /// The editor's tool column.
    Tools,
    /// The editor's Save button.
    Save,
    /// The editor's "Send to…" button.
    SendTo,
}

/// Where the card sits beside its control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Below,
    Above,
    Right,
    Left,
    Center,
}

/// One step of a path.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub title: &'static str,
    pub text: String,
    pub target: Option<Target>,
    pub page: Page,
    pub side: Side,
    /// The step that shows the sign-in code: the sign-in window is this step's own.
    pub code: bool,
    /// The step needs the Workspace page's add form.
    pub add_form: bool,
    /// The step shows on whatever page is up (the last, centred card).
    pub any_page: bool,
}

impl Step {
    /// The controls the step lights, the first one drawn. The code step lights the add form
    /// once the sign-in window is gone (its "Switch to it" and the like are clickable then).
    pub fn targets(&self) -> Vec<Target> {
        let mut list: Vec<Target> = self.target.into_iter().collect();
        if self.code {
            list.push(Target::AddForm);
        }
        list
    }
}

/// Where a card goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub rect: Rect,
    /// The one-line card: no room for the whole one beside the control.
    pub compact: bool,
    /// No room anywhere in the window without covering the control (the sign-in window in the
    /// smallest window): the card is not drawn until there is.
    pub hidden: bool,
}

/// A card's usual size, and the height of the one-line card.
pub const CARD_SIZE: Vec2 = vec2(CARD_WIDTH, 170.0);
pub const COMPACT_HEIGHT: f32 = 44.0;

/// Where a card of `size` goes beside `lit`, never over it: the step's own side first, then
/// below, above, left and right, the first with room in the window. With room on no side, the
/// one-line card (`compact`, as wide as it can be) above or below it, else in a corner of the
/// window clear of it; with no room even for that, hidden. Without a light, centred.
pub fn place_card(screen: Rect, lit: Option<Rect>, side: Side, size: Vec2, compact: Vec2) -> Placement {
    let inner = screen.shrink(EDGE);
    let Some(lit) = lit else {
        return Placement { rect: Rect::from_center_size(screen.center(), size.min(inner.size())), compact: false, hidden: false };
    };
    let keep = lit.expand(PAD);
    let fits = |r: Rect| inner.contains_rect(r) && !r.intersects(keep);
    let try_side = |side: Side, size: Vec2| -> Option<Rect> {
        let (x, y) = match side {
            Side::Below => (keep.min.x, keep.max.y + GAP),
            Side::Above => (keep.min.x, keep.min.y - size.y - GAP),
            Side::Right => (keep.max.x + GAP, keep.min.y),
            Side::Left => (keep.min.x - size.x - GAP, keep.min.y),
            Side::Center => return None,
        };
        // Slid along its side to stay inside the window.
        let (x, y) = match side {
            Side::Below | Side::Above => (x.clamp(inner.min.x, (inner.max.x - size.x).max(inner.min.x)), y),
            _ => (x, y.clamp(inner.min.y, (inner.max.y - size.y).max(inner.min.y))),
        };
        Some(Rect::from_min_size(pos2(x, y), size)).filter(|r| fits(*r))
    };
    let mut order = vec![side];
    for s in [Side::Below, Side::Above, Side::Left, Side::Right] {
        if !order.contains(&s) {
            order.push(s);
        }
    }
    if let Some(rect) = order.iter().find_map(|s| try_side(*s, size)) {
        return Placement { rect, compact: false, hidden: false };
    }
    let compact = vec2(compact.x.min(inner.width()), compact.y);
    if let Some(rect) = [Side::Below, Side::Above].iter().find_map(|s| try_side(*s, compact)) {
        return Placement { rect, compact: true, hidden: false };
    }
    let corners = [inner.left_top(), pos2(inner.max.x - compact.x, inner.min.y), pos2(inner.min.x, inner.max.y - compact.y), inner.max - compact];
    match corners.iter().map(|c| Rect::from_min_size(*c, compact)).find(|r| !r.intersects(keep)) {
        Some(rect) => Placement { rect, compact: true, hidden: false },
        None => Placement { rect: Rect::from_min_size(corners[3], compact), compact: true, hidden: true },
    }
}

/// Whether a capture the tour waits for left nothing on screen: no overlay, no window waiting
/// to go, no destination picker, and nothing asked for and not taken yet. The tour then shows
/// step 1 again: it is never left invisible.
pub fn capture_lost(overlay: bool, waiting: bool, picker: bool, queued: bool) -> bool {
    !(overlay || waiting || picker || queued)
}

/// At the start: whether the welcome card is to show, and whether the window opens for it now.
/// A first start at sign-in (in the tray) leaves the window closed; the welcome shows the first
/// time the person opens it.
pub fn start_at_launch(fresh: bool, seen: bool, at_sign_in: bool) -> (bool, bool) {
    let show = fresh && !seen;
    (show, show && !at_sign_in)
}

/// The shortcuts the steps name, as the hotkey settings show them now; empty for none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Keys {
    pub region: String,
    pub record: String,
}

impl Keys {
    /// The shortcuts from `settings`; one `unavailable` says does not reach Mythicshot (not
    /// registered, or Print Screen kept by Windows) is left out.
    pub fn of(settings: &crate::settings::Settings, unavailable: &dyn Fn(Action) -> bool) -> Keys {
        let key = |a: Action| if unavailable(a) { String::new() } else { hotkeys::display(settings.binding(a)) };
        Keys { region: key(Action::CaptureRegion), record: key(Action::RecordRegion) }
    }
}

/// " or press PrtSc", or nothing for no key.
fn or_press(key: &str) -> String {
    if key.is_empty() { String::new() } else { format!(" or press {key}") }
}

/// "Press PrtSc to take your first screenshot." or, with no key, the tile's way.
fn first_shot(key: &str) -> String {
    if key.is_empty() { "Click Region on Home to take your first screenshot.".to_string() } else { format!("Press {key} to take your first screenshot.") }
}

/// How a recording starts and stops: with its key when it has one, else with the recording bar's
/// Stop button.
fn record_text(key: &str) -> String {
    if key.is_empty() { "Click Record. Click Stop on the recording bar to finish.".to_string() } else { format!("Click Record or press {key}. Press it again to stop.") }
}

fn step(title: &'static str, text: String, target: Option<Target>, page: Page, side: Side) -> Step {
    Step { title, text, target, page, side, code: false, add_form: false, any_page: target.is_none() }
}

/// The steps of `path`, naming `keys`.
pub fn steps(path: Path, keys: &Keys) -> Vec<Step> {
    let mut list = vec![
        step("Take a screenshot", format!("Click Region{}, then drag over part of the screen. It opens in the editor, where you can add arrows and text or hide anything private.", or_press(&keys.region)), Some(Target::Tiles), Page::Home, Side::Below),
        step("Record a GIF or a tour", format!("{} In the editor, choose Tour and every click you made becomes a step.", record_text(&keys.record)), Some(Target::RecordTile), Page::Home, Side::Below),
    ];
    match path {
        Path::Local => list.extend([
            step("Your files stay with you", "Everything you save is in the Mythicshot folder in your Pictures. Find it again under Recent, with Show in folder.".into(), Some(Target::Recent), Page::Home, Side::Above),
            step("Make it yours", "Shortcuts, where files are saved and how recordings behave are in Preferences.".into(), Some(Target::NavPreferences), Page::Home, Side::Right),
            step("You are set", format!("{} If you ever want to share with a link, open Workspace.", first_shot(&keys.region)), None, Page::Home, Side::Center),
        ]),
        Path::Cloud => list.extend([
            step("Connect to Mythicshot Cloud", "Sharing needs an account. Open Workspace to connect this computer to yours. No account yet? You can make one in the next step, free.".into(), Some(Target::NavWorkspace), Page::Home, Side::Right),
            Step { add_form: true, ..step("Choose Mythicshot Cloud", "It is already selected. Press Sign in: Mythicshot shows a code and opens your browser.".into(), Some(Target::AddForm), Page::Workspace, Side::Right) },
            Step { code: true, add_form: true, ..step("Type the code in your browser", "Sign in or sign up there with your email address, then type this code on the Connections page. This computer is then connected.".into(), Some(Target::CodeView), Page::Workspace, Side::Right) },
            step("Publish and share", "After a capture, choose Publish to… in the editor. The link is copied for you: paste it to whoever should see it.".into(), Some(Target::Tiles), Page::Home, Side::Below),
            step("You are set", format!("{} Your free trial has 90 days and 100 MB.", first_shot(&keys.region)), None, Page::Home, Side::Center),
        ]),
    }
    list
}

/// "Step 2 of 5".
pub fn count(n: usize, of: usize) -> String {
    format!("Step {n} of {of}")
}

/// "Step 1 of 7 · 2 of 3": a card of the side trip into the editor.
pub fn side_count(of: usize, card: usize, cards: usize) -> String {
    format!("Step 1 of {of} · {card} of {cards}")
}

/// Whether this run follows a fresh install: no settings file was there when the app started,
/// and nothing was saved before (the saved recordings' folder is missing or empty). An update
/// always finds the settings file the earlier version wrote.
pub fn is_fresh(settings_missing: bool, projects: Option<&std::path::Path>) -> bool {
    settings_missing && projects.is_none_or(|dir| std::fs::read_dir(dir).map_or(true, |mut d| d.next().is_none()))
}

/// Where the tour is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Off,
    Welcome,
    Showing(usize),
    /// Hidden, waiting for "Resume the tour".
    Paused(usize),
    /// "Try it now", or the person's own capture at step 1: the capture is on screen.
    Capturing,
    /// Following the picture into the editor (a side trip of step 1).
    InEditor,
}

/// The tour's state, kept with the main window.
#[derive(Debug, Default)]
pub struct Tour {
    pub stage: Stage,
    pub path: Option<Path>,
    /// The shortcuts the steps name; the window keeps them up to date with the settings.
    pub keys: Keys,
    seen: bool,
    go_to: Option<Page>,
    add_form: bool,
    editor: Option<egui::ViewportId>,
}

impl Tour {
    /// The welcome card: at the first start after a fresh install, and from Help › Show me around.
    pub fn welcome(&mut self) {
        self.stage = Stage::Welcome;
        self.path = None;
        self.editor = None;
        self.go_to = Some(Page::Home);
    }

    pub fn choose(&mut self, path: Path) {
        if self.stage == Stage::Welcome {
            self.path = Some(path);
            self.show(0);
        }
    }

    /// Show step `i`, switching the page for the person as the step needs.
    fn show(&mut self, i: usize) {
        self.stage = Stage::Showing(i);
        if let Some(s) = self.steps().get(i) {
            if !s.any_page {
                self.go_to = Some(s.page);
            }
            self.add_form = s.add_form;
        }
    }

    /// Next; on the last step, "Start using Mythicshot" ends the tour.
    pub fn next(&mut self) {
        let Stage::Showing(i) = self.stage else { return };
        if i + 1 >= self.steps().len() { self.end() } else { self.show(i + 1) }
    }

    pub fn back(&mut self) {
        if let Stage::Showing(i) = self.stage
            && i > 0
        {
            self.show(i - 1);
        }
    }

    /// Skip (or End the tour, or finishing it): it is seen, and never starts by itself again.
    pub fn skip(&mut self) {
        if self.stage != Stage::Off {
            self.end();
        }
    }

    fn end(&mut self) {
        self.stage = Stage::Off;
        self.editor = None;
        self.add_form = false;
        self.seen = true;
    }

    /// Whether the tour was finished or skipped since the last call: the app notes it in the settings.
    pub fn take_seen(&mut self) -> bool {
        std::mem::take(&mut self.seen)
    }

    pub fn steps(&self) -> Vec<Step> {
        self.path.map(|p| steps(p, &self.keys)).unwrap_or_default()
    }

    /// The page a step switched to, for the window to show, once.
    pub fn take_go_to(&mut self) -> Option<Page> {
        self.go_to.take()
    }

    /// Whether a step wants the Workspace page's add form open (with Mythicshot Cloud chosen), once.
    pub fn take_add_form(&mut self) -> bool {
        std::mem::take(&mut self.add_form)
    }

    /// "Try it now" at step 1: the Region tile's own capture, the only capture the tour starts,
    /// and only when asked.
    pub fn try_it(&mut self) -> Option<Command> {
        (self.stage == Stage::Showing(0)).then(|| {
            self.stage = Stage::Capturing;
            Command::Region
        })
    }

    /// The person started a capture themselves (the lit tile) while step 1 shows: followed too.
    pub fn own_capture(&mut self, cmd: Command) {
        if self.stage == Stage::Showing(0) && matches!(cmd, Command::Region | Command::Window | Command::FullScreen) {
            self.stage = Stage::Capturing;
        }
    }

    /// The capture the tour waited for ended without a picture (Esc, or it went to a file only):
    /// step 1 again, unchanged. True when it was one the tour waited for.
    pub fn capture_cancelled(&mut self) -> bool {
        if self.stage != Stage::Capturing {
            return false;
        }
        self.show(0);
        true
    }

    /// An editor opened with a picture: followed into it when the capture was made at step 1.
    pub fn follow_into_editor(&mut self, id: egui::ViewportId) -> bool {
        if !matches!(self.stage, Stage::Capturing | Stage::Showing(0)) {
            return false;
        }
        self.stage = Stage::InEditor;
        self.editor = Some(id);
        true
    }

    pub fn editor(&self) -> Option<egui::ViewportId> {
        self.editor
    }

    /// "Back to the tour" in the editor (or the editor closed meanwhile): step 2 on Home.
    /// A sign-in window closed before it passed: back to "Choose Mythicshot Cloud".
    pub fn sign_in_cancelled(&mut self) {
        if let Stage::Showing(i) = self.stage
            && i > 0
            && self.steps().get(i).is_some_and(|s| s.code)
        {
            self.show(i - 1);
        }
    }

    /// Skip on an editor card: only while the tour is in that editor.
    pub fn skip_from_editor(&mut self) {
        if self.stage == Stage::InEditor {
            self.end();
        }
    }

    pub fn back_from_editor(&mut self) {
        if self.stage == Stage::InEditor {
            self.editor = None;
            self.show(1);
        }
    }

    /// A sign-in succeeded: from the code step, or the step before it, on to the step after it.
    pub fn signed_in(&mut self) {
        let Stage::Showing(i) = self.stage else { return };
        let steps = self.steps();
        let Some(code) = steps.iter().position(|s| s.code) else { return };
        if i == code || i + 1 == code {
            self.show(code + 1);
        }
    }

    /// What the window shows now: the page, whether a dialog is open, whether the window is
    /// open. Off the step's page or behind a dialog the step does not expect, the tour hides
    /// and waits to be resumed; a page or dialog that is the next step's own moves it on.
    pub fn observe(&mut self, page: Page, dialog: bool, window_open: bool) {
        let Stage::Showing(i) = self.stage else { return };
        let steps = self.steps();
        let Some(step) = steps.get(i) else { return };
        if !window_open {
            self.stage = Stage::Paused(i);
            return;
        }
        let next = steps.get(i + 1);
        // The lit sidebar entry opened its page: the tour moves on, as the person did.
        let nav = match step.target {
            Some(Target::NavPreferences) => Some(Page::Preferences),
            Some(Target::NavWorkspace) => Some(Page::Workspace),
            _ => None,
        };
        if nav == Some(page) && page != step.page && next.is_some_and(|n| n.page == page || n.any_page) {
            self.show(i + 1);
            return;
        }
        if dialog && !step.code {
            match next {
                Some(n) if n.code && n.page == page => self.show(i + 1),
                _ => self.stage = Stage::Paused(i),
            }
            return;
        }
        if page != step.page && !step.any_page {
            match next {
                Some(n) if n.page == page => self.show(i + 1),
                _ => self.stage = Stage::Paused(i),
            }
        }
    }

    /// "Resume the tour": back to the step's page.
    pub fn resume(&mut self) {
        if let Stage::Paused(i) = self.stage {
            self.show(i);
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_active(&self) -> bool {
        self.stage != Stage::Off
    }
}

// ---- The side trip into the editor ----

/// One card of the side trip into the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct SideCard {
    pub title: &'static str,
    pub text: String,
    pub target: Target,
}

/// What the side trip's cards name: the editor's real tool names and keys, the Save key and
/// the folder pictures go to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EditorFacts {
    pub arrow: (String, String),
    pub text: (String, String),
    pub hide: (String, String),
    pub save_key: String,
    pub folder: String,
}

impl EditorFacts {
    /// From the editor keys and the output folder in `settings`.
    pub fn of(settings: &crate::settings::Settings) -> EditorFacts {
        let tool = |a: EditorAction| (a.label().trim_end_matches(" tool").to_string(), hotkeys::display(settings.editor_binding(a)));
        EditorFacts { arrow: tool(EditorAction::Arrow), text: tool(EditorAction::Text), hide: tool(EditorAction::Obfuscate), save_key: hotkeys::display(settings.editor_binding(EditorAction::Save)), folder: settings.output_dir.display().to_string() }
    }
}

/// "Arrow (A)", or "Arrow" with no key.
fn named(tool: &(String, String)) -> String {
    if tool.1.is_empty() { tool.0.clone() } else { format!("{} ({})", tool.0, tool.1) }
}

/// The side trip into the editor after the first screenshot: at most three cards.
#[derive(Debug, Clone, PartialEq)]
pub struct SideTrip {
    pub cards: Vec<SideCard>,
    pub at: usize,
    /// The path's step count, for "Step 1 of N".
    pub of: usize,
}

impl SideTrip {
    pub fn new(path: Path, of: usize, facts: &EditorFacts) -> SideTrip {
        let save = if facts.save_key.is_empty() { "Press Save in the toolbar.".to_string() } else { format!("Press Save in the toolbar, or {}.", facts.save_key) };
        let mut cards = vec![
            SideCard { title: SIDE_DRAW, text: format!("Pick a tool on the left: {} and {} point things out, and {} hides anything private.", named(&facts.arrow), named(&facts.text), named(&facts.hide)), target: Target::Tools },
            SideCard { title: SIDE_SAVE, text: format!("{save} The picture goes to {}.", facts.folder), target: Target::Save },
        ];
        if path == Path::Cloud {
            cards.push(SideCard { title: SIDE_PUBLISH, text: format!("Open Send to… and choose {} to share it with a link. That works once this computer is connected, which the next steps show.", crate::share_ui::MENU_ENTRY), target: Target::SendTo });
        }
        SideTrip { cards, at: 0, of }
    }

    /// "Step 1 of 7 · 2 of 3".
    pub fn count(&self) -> String {
        side_count(self.of, self.at + 1, self.cards.len())
    }
}

/// What a side-trip card's buttons came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideOut {
    /// "Back to the tour": step 2 on Home; the editor stays as it is.
    Back,
    /// Skip: the whole tour ends.
    Skip,
}

// ---- Where the controls are, and what was lit ----

thread_local! {
    /// A dialog was drawn in the frame of the window drawing now (see [`note_dialog`]).
    static DIALOG: Cell<bool> = const { Cell::new(false) };
}

/// Every dialog of the app says it was drawn ([`crate::share_ui::modal`]): the tour hides behind
/// one its step does not expect. Windows are drawn one after another on one thread.
pub fn note_dialog() {
    DIALOG.with(|d| d.set(true));
}

/// Whether a dialog was drawn since the last call.
pub fn take_dialog() -> bool {
    DIALOG.with(|d| d.replace(false))
}

fn mark_id(ctx: &egui::Context, target: Target) -> Id {
    Id::unique(("tour-target", ctx.viewport_id(), target))
}

/// Marks where a control a step may light was drawn this frame, in this window.
pub fn mark(ctx: &egui::Context, target: Target, rect: Rect) {
    let (frame, id) = (ctx.cumulative_frame_nr(), mark_id(ctx, target));
    ctx.data_mut(|d| d.insert_temp(id, (frame, rect)));
}

/// Where `target` was drawn in the last frame of the window drawing now.
pub fn rect_of(ctx: &egui::Context, target: Target) -> Option<Rect> {
    let (frame, id) = (ctx.cumulative_frame_nr(), mark_id(ctx, target));
    // Marked this frame, or (read after the frame) in the one before.
    ctx.data(|d| d.get_temp::<(u64, Rect)>(id)).filter(|(f, _)| *f + 1 >= frame).map(|(_, r)| r)
}

fn lit_id(ctx: &egui::Context) -> Id {
    Id::unique(("tour-lit", ctx.viewport_id()))
}

fn set_lit(ctx: &egui::Context, lit: Option<Rect>) {
    let id = lit_id(ctx);
    ctx.data_mut(|d| d.insert_temp(id, lit));
}

/// The rectangle the tour lit in the last frame of the window drawing now.
#[cfg_attr(not(test), allow(dead_code))]
pub fn lit_rect(ctx: &egui::Context) -> Option<Rect> {
    let id = lit_id(ctx);
    ctx.data(|d| d.get_temp::<Option<Rect>>(id)).flatten()
}

// ---- Drawing ----

/// What a card's buttons (or its keys) came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    Next,
    Back,
    Skip,
    TryIt,
}

/// Dim the window but `lit` (which keeps its brightness, outlined in gold), taking every click
/// on the dimmed part so nothing behind it reacts. The lit control itself stays clickable.
fn shade(ctx: &egui::Context, salt: &str, lit: Option<Rect>) {
    let screen = ctx.content_rect();
    set_lit(ctx, lit);
    let parts: Vec<Rect> = match lit {
        None => vec![screen],
        Some(r) => {
            let r = r.expand(PAD).intersect(screen);
            vec![
                Rect::from_min_max(screen.min, pos2(screen.max.x, r.min.y)),
                Rect::from_min_max(pos2(screen.min.x, r.max.y), screen.max),
                Rect::from_min_max(pos2(screen.min.x, r.min.y), pos2(r.min.x, r.max.y)),
                Rect::from_min_max(pos2(r.max.x, r.min.y), pos2(screen.max.x, r.max.y)),
            ]
        }
    };
    for (i, part) in parts.into_iter().enumerate() {
        if part.width() <= 0.0 || part.height() <= 0.0 {
            continue;
        }
        egui::Area::new(Id::unique((salt, "dim", i))).order(egui::Order::Foreground).fixed_pos(part.min).interactable(true).show(ctx, |ui| {
            // Takes clicks, never the keyboard focus.
            let (rect, _) = ui.allocate_exact_size(part.size(), Sense::click_and_drag() - Sense::FOCUSABLE);
            ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::SCRIM_STRONG);
        });
    }
    if let Some(r) = lit {
        egui::Area::new(Id::unique((salt, "outline"))).order(egui::Order::Foreground).fixed_pos(r.min - Vec2::splat(PAD + 2.0)).interactable(false).show(ctx, |ui| {
            ui.painter().rect_stroke(r.expand(PAD), CornerRadius::same(theme::RADIUS_LG), Stroke::new(2.0, theme::GOLD), StrokeKind::Outside);
        });
    }
}

fn button_id(ctx: &egui::Context, label: &str) -> Id {
    Id::unique(("tour-button", ctx.viewport_id(), label))
}

fn card_id(ctx: &egui::Context) -> Id {
    Id::unique(("tour-card-rect", ctx.viewport_id()))
}

/// Note where a tour button was drawn, for the tests, and where the card is.
fn note_rect(ctx: &egui::Context, id: Id, rect: Rect) {
    ctx.data_mut(|d| d.insert_temp(id, rect));
}

/// Where the button labelled `label` was drawn in the tour's last frame.
#[cfg_attr(not(test), allow(dead_code))]
pub fn button_rect(ctx: &egui::Context, label: &str) -> Option<Rect> {
    let id = button_id(ctx, label);
    ctx.data(|d| d.get_temp::<Rect>(id))
}

/// Where the step's card was drawn in the last frame.
pub fn card_rect(ctx: &egui::Context) -> Option<Rect> {
    let id = card_id(ctx);
    ctx.data(|d| d.get_temp::<Rect>(id))
}

/// A tour button: drawn, noted, and its response.
fn tour_button(ui: &mut egui::Ui, enabled: bool, button: egui::Button<'_>, label: &str) -> egui::Response {
    let resp = ui.add_enabled(enabled, button);
    note_rect(ui.ctx(), button_id(ui.ctx(), label), resp.rect);
    resp
}

/// What a card shows.
struct CardView<'a> {
    title: &'a str,
    text: &'a str,
    place: &'a str,
    back: bool,
    skip: bool,
    next: &'a str,
    /// Step 1's "Try it now": Some(whether it can be pressed now).
    try_it: Option<bool>,
}

/// A card: title, text, its place, then Skip, Back and Next (and step 1's "Try it now"), beside
/// `lit` and never over it. With no room for the whole card, a one-line card: the title, the
/// place and the buttons. Returns what was pressed, and the ids of its buttons.
fn card(ctx: &egui::Context, salt: &str, lit: Option<Rect>, side: Side, view: &CardView<'_>) -> (Option<Pressed>, Vec<Id>) {
    let id = Id::unique((salt, "card"));
    let screen = ctx.content_rect();
    let size = ctx.memory(|m| m.area_rect(id)).map_or(CARD_SIZE, |r| r.size());
    // The full card's size, measured when it was last drawn whole.
    let full = ctx.data(|d| d.get_temp::<Vec2>(id.with("full"))).unwrap_or(size);
    let at = place_card(screen, lit, side, full, vec2((screen.width() - 2.0 * EDGE).min(560.0), COMPACT_HEIGHT));
    let mut pressed = None;
    let mut ids = Vec::new();
    if at.hidden {
        let none = Id::unique(("tour-card-rect", ctx.viewport_id()));
        ctx.data_mut(|d| d.remove::<Rect>(none));
        return (None, ids);
    }
    let shown = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(at.rect.min).show(ctx, |ui| {
        theme::card_frame().inner_margin(if at.compact { theme::SPACE_2 } else { theme::SPACE_4 }).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::GOLD)).show(ui, |ui| {
            theme::roomy(ui);
            let inner = if at.compact { at.rect.width() - 2.0 * theme::SPACE_2 } else { CARD_WIDTH - 2.0 * theme::SPACE_4 };
            ui.set_width(inner);
            let buttons = |ui: &mut egui::Ui, ids: &mut Vec<Id>, pressed: &mut Option<Pressed>| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let main = if view.try_it.is_some() { egui::Button::new(view.next) } else { theme::primary_button(view.next) };
                    let r = tour_button(ui, true, main, view.next);
                    ids.push(r.id);
                    if r.clicked() {
                        *pressed = Some(Pressed::Next);
                    }
                    if view.back {
                        let r = tour_button(ui, true, egui::Button::new(BACK), BACK);
                        ids.push(r.id);
                        if r.clicked() {
                            *pressed = Some(Pressed::Back);
                        }
                    }
                    if view.skip {
                        let r = tour_button(ui, true, egui::Button::new(RichText::new(SKIP).color(theme::MUTED)).frame(false), SKIP);
                        ids.push(r.id);
                        if r.clicked() {
                            *pressed = Some(Pressed::Skip);
                        }
                    }
                    if at.compact
                        && let Some(enabled) = view.try_it
                    {
                        let r = tour_button(ui, enabled, theme::primary_button(TRY_IT), TRY_IT);
                        ids.push(r.id);
                        if r.clicked() {
                            *pressed = Some(Pressed::TryIt);
                        }
                    }
                    ui.label(RichText::new(view.place).size(theme::SMALL_SIZE).color(theme::MUTED));
                    if at.compact {
                        ui.add(egui::Label::new(theme::strong(RichText::new(view.title))).truncate());
                    }
                });
            };
            if at.compact {
                ui.horizontal(|ui| buttons(ui, &mut ids, &mut pressed));
                return;
            }
            ui.label(theme::strong(RichText::new(view.title).size(theme::STRONG_SIZE)));
            ui.add(egui::Label::new(RichText::new(view.text).color(theme::TEXT)).wrap());
            ui.add_space(theme::SPACE_2);
            if let Some(enabled) = view.try_it {
                let r = tour_button(ui, enabled, theme::primary_button(TRY_IT), TRY_IT);
                ids.push(r.id);
                if r.clicked() {
                    pressed = Some(Pressed::TryIt);
                }
            }
            ui.horizontal(|ui| buttons(ui, &mut ids, &mut pressed));
        });
    });
    let rect = shown.response.rect;
    note_rect(ctx, card_id(ctx), rect);
    if !at.compact {
        ctx.data_mut(|d| d.insert_temp(id.with("full"), rect.size()));
    }
    (pressed, ids)
}

/// While a card shows, only the card's buttons and the lit control take the keyboard: focus
/// that lands on a dimmed control goes to the card's first button, so Tab cycles the card and
/// the light.
fn keep_focus(ctx: &egui::Context, allowed: &[Rect], first: Option<Id>) {
    let Some(focused) = ctx.memory(|m| m.focused()) else { return };
    let inside = ctx.read_response(focused).is_some_and(|r| allowed.iter().any(|a| a.contains_rect(r.rect)));
    if !inside {
        ctx.memory_mut(|m| match first {
            Some(first) => m.request_focus(first),
            None => m.surrender_focus(focused),
        });
    }
}

/// The card's keys: Enter or Right is Next, Left is Back, Escape is Skip. Enter is left to a
/// focused button (it presses that button).
pub fn keys_pressed(ctx: &egui::Context) -> Option<Pressed> {
    let button_focused = ctx.memory(|m| m.focused()).is_some();
    ctx.input_mut(|i| {
        let mut take = |k| i.consume_key(egui::Modifiers::NONE, k);
        if take(egui::Key::Escape) {
            Some(Pressed::Skip)
        } else if take(egui::Key::ArrowRight) || (!button_focused && take(egui::Key::Enter)) {
            Some(Pressed::Next)
        } else if take(egui::Key::ArrowLeft) {
            Some(Pressed::Back)
        } else {
            None
        }
    })
}

/// The card's keys, only while no text field takes typing and no dialog of the app or the
/// editor is open: those keys are theirs (Escape closes the dialog first).
pub fn keys_when_free(ctx: &egui::Context, dialog: bool) -> Option<Pressed> {
    if dialog || ctx.text_edit_focused() { None } else { keys_pressed(ctx) }
}

/// The welcome card, centred, the window dimmed. Its middle scrolls when the window is lower
/// than the card, so its note and "Skip the tour" are always in view.
fn welcome_ui(ctx: &egui::Context, tour: &mut Tour, dialog: bool) {
    shade(ctx, "tour-welcome", None);
    if !dialog && !ctx.text_edit_focused() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        tour.skip();
        return;
    }
    let id = Id::unique("tour-welcome-card");
    let screen = ctx.content_rect();
    let width = WELCOME_WIDTH.min(screen.width() - 2.0 * EDGE);
    let size = ctx.memory(|m| m.area_rect(id)).map_or(vec2(width, 300.0), |r| r.size());
    let pos = place_card(screen, None, Side::Center, size, size).rect.min;
    let (mut chosen, mut skip) = (None, false);
    let mut ids = Vec::new();
    let shown = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        theme::card_frame().inner_margin(theme::SPACE_4).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::BORDER_STRONG)).show(ui, |ui| {
            theme::roomy(ui);
            let inner = width - 2.0 * theme::SPACE_4;
            ui.set_width(inner);
            ui.set_max_width(inner);
            // The footer's room is kept; the rest scrolls inside the card.
            let room = (screen.height() - 2.0 * EDGE - 2.0 * theme::SPACE_4 - 70.0).max(60.0);
            egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                let mut title = egui::text::LayoutJob::default();
                let font = egui::FontId::new(theme::HEADING_SIZE + 4.0, theme::heading_family());
                let welcome = WELCOME_TITLE.strip_suffix("Mythicshot").unwrap_or(WELCOME_TITLE);
                title.append(welcome, 0.0, egui::TextFormat::simple(font.clone(), theme::TEXT));
                title.append(&WELCOME_TITLE[welcome.len()..], 0.0, egui::TextFormat::simple(font, theme::GOLD));
                ui.label(title);
                ui.add(egui::Label::new(RichText::new(WELCOME_TEXT).color(theme::MUTED)).wrap());
                ui.add_space(theme::SPACE_2);
                ui.columns(2, |cols| {
                    for (col, (path, name, text, tag)) in cols.iter_mut().zip([(Path::Local, LOCAL_CHOICE, LOCAL_CHOICE_TEXT, LOCAL_STEPS), (Path::Cloud, CLOUD_CHOICE, CLOUD_CHOICE_TEXT, CLOUD_STEPS)]) {
                        let width = col.available_width();
                        let (clicked, id) = choice(col, width, name, text, tag);
                        ids.push(id);
                        if clicked {
                            chosen = Some(path);
                        }
                    }
                });
            });
            ui.add_space(theme::SPACE_2);
            ui.add(egui::Label::new(RichText::new(WELCOME_NOTE).size(theme::SMALL_SIZE).color(theme::MUTED)).wrap());
            let r = tour_button(ui, true, egui::Button::new(SKIP_TOUR), SKIP_TOUR);
            ids.push(r.id);
            if r.clicked() {
                skip = true;
            }
        });
    });
    note_rect(ctx, card_id(ctx), shown.response.rect);
    keep_focus(ctx, &[shown.response.rect], ids.first().copied());
    if let Some(path) = chosen {
        tour.choose(path);
    } else if skip {
        tour.skip();
    }
}

/// One of the welcome card's two choices: a button with its name, its sentence and its count.
fn choice(ui: &mut egui::Ui, width: f32, name: &str, text: &str, tag: &str) -> (bool, Id) {
    let frame = egui::Frame::new().fill(theme::SURFACE).stroke(Stroke::new(1.0, theme::BORDER_STRONG)).corner_radius(theme::RADIUS_MD).inner_margin(theme::SPACE_3);
    let inner = frame.show(ui, |ui| {
        ui.set_width(width - 2.0 * theme::SPACE_3);
        ui.label(theme::strong(RichText::new(name).size(theme::STRONG_SIZE)));
        ui.add(egui::Label::new(RichText::new(text).size(theme::SMALL_SIZE).color(theme::MUTED)).wrap());
        ui.label(RichText::new(tag).size(theme::SMALL_SIZE).color(theme::PRIMARY_TEXT));
    });
    let resp = ui.interact(inner.response.rect, ui.scope_id().with(("tour-choice", name)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_stroke(inner.response.rect, CornerRadius::same(theme::RADIUS_MD), Stroke::new(1.0, theme::GOLD), StrokeKind::Inside);
    }
    (resp.clicked(), resp.id)
}

/// The line while the tour is hidden, at the foot of the window: Resume or End. It covers
/// nothing else.
fn paused_ui(ctx: &egui::Context, tour: &mut Tour) {
    let id = Id::unique("tour-paused");
    let screen = ctx.content_rect();
    let size = ctx.memory(|m| m.area_rect(id)).map_or(vec2(380.0, 44.0), |r| r.size());
    let pos = pos2(screen.center().x - size.x / 2.0, screen.max.y - size.y - EDGE);
    let (mut resume, mut end) = (false, false);
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        theme::card_frame().inner_margin(theme::SPACE_2).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::GOLD)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(PAUSED).color(theme::TEXT));
                if ui.add(theme::primary_button(RESUME)).clicked() {
                    resume = true;
                }
                if ui.button(END_TOUR).clicked() {
                    end = true;
                }
            });
        });
    });
    if resume {
        tour.resume();
    } else if end {
        tour.skip();
    }
}

/// The tour over the main window, drawn last: the welcome card, a step's light and card, or the
/// paused line. `dialog`: a dialog of the app is open (the step's own sign-in window included);
/// `busy`: a capture or recording is going on, as the tiles know. Some(command) when "Try it
/// now" asks for the Region tile's capture.
pub fn window_ui(ctx: &egui::Context, tour: &mut Tour, dialog: bool, busy: bool) -> Option<Command> {
    match tour.stage {
        Stage::Welcome => {
            welcome_ui(ctx, tour, dialog);
            None
        }
        Stage::Paused(_) => {
            set_lit(ctx, None);
            paused_ui(ctx, tour);
            None
        }
        Stage::Showing(i) => {
            let steps = tour.steps();
            let step = steps.get(i)?.clone();
            let lit = step.targets().into_iter().find_map(|t| rect_of(ctx, t));
            let side = if lit.is_some() { step.side } else { Side::Center };
            shade(ctx, "tour-step", lit);
            let last = i + 1 == steps.len();
            let place = count(i + 1, steps.len());
            let view = CardView { title: step.title, text: &step.text, place: &place, back: i > 0, skip: !last, next: if last { FINISH } else { NEXT }, try_it: (i == 0).then_some(!busy) };
            let (mut pressed, ids) = card(ctx, "tour-step", lit, side, &view);
            let mut allowed: Vec<Rect> = card_rect(ctx).into_iter().collect();
            allowed.extend(lit.map(|l| l.expand(PAD + 2.0)));
            if !dialog {
                keep_focus(ctx, &allowed, ids.first().copied());
            }
            if pressed.is_none() {
                pressed = keys_when_free(ctx, dialog);
            }
            match pressed {
                Some(Pressed::Next) => tour.next(),
                Some(Pressed::Back) => tour.back(),
                Some(Pressed::Skip) if !last => tour.skip(),
                Some(Pressed::Skip) => tour.next(),
                Some(Pressed::TryIt) if !busy => return tour.try_it(),
                _ => {}
            }
            None
        }
        Stage::Off | Stage::Capturing | Stage::InEditor => {
            set_lit(ctx, None);
            None
        }
    }
}

/// The side trip's card over an editor window, drawn last in it. `keys`: the card keys the
/// editor took before its own (none while one of its dialogs is open). Some when it ends.
pub fn side_ui(ctx: &egui::Context, trip: &mut SideTrip, keys: Option<Pressed>, dialog: bool) -> Option<SideOut> {
    let card_now = trip.cards.get(trip.at)?.clone();
    let lit = rect_of(ctx, card_now.target);
    let side = match card_now.target {
        Target::Tools => Side::Right,
        _ if lit.is_some() => Side::Below,
        _ => Side::Center,
    };
    shade(ctx, "tour-side", lit);
    let last = trip.at + 1 == trip.cards.len();
    let place = trip.count();
    let view = CardView { title: card_now.title, text: &card_now.text, place: &place, back: trip.at > 0, skip: true, next: if last { BACK_TO_TOUR } else { NEXT }, try_it: None };
    let (pressed, ids) = card(ctx, "tour-side", lit, side, &view);
    let mut allowed: Vec<Rect> = card_rect(ctx).into_iter().collect();
    allowed.extend(lit.map(|l| l.expand(PAD + 2.0)));
    if !dialog {
        keep_focus(ctx, &allowed, ids.first().copied());
    }
    match pressed.or(keys) {
        Some(Pressed::Next) if last => return Some(SideOut::Back),
        Some(Pressed::Next) => trip.at += 1,
        Some(Pressed::Back) if trip.at > 0 => trip.at -= 1,
        Some(Pressed::Skip) => return Some(SideOut::Skip),
        _ => {}
    }
    ctx.request_repaint();
    None
}

#[cfg(test)]
mod tests;
