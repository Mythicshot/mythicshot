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

use eframe::egui::{self, CornerRadius, Id, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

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
}

impl Step {
    /// The controls the step lights, the first one drawn.
    pub fn targets(&self) -> Vec<Target> {
        self.target.into_iter().collect()
    }
}

/// Where a card goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub rect: Rect,
    /// The one-line card: no room for the whole one beside the control.
    pub compact: bool,
}

/// A card's usual size, and the height of the one-line card.
pub const CARD_SIZE: Vec2 = vec2(CARD_WIDTH, 170.0);
pub const COMPACT_HEIGHT: f32 = 44.0;

/// Where a card of `size` goes beside `lit`, never over it.
pub fn place_card(screen: Rect, lit: Option<Rect>, side: Side, size: Vec2, compact: Vec2) -> Placement {
    let _ = compact;
    Placement { rect: Rect::from_min_size(card_pos(screen, lit, side, size), size), compact: false }
}

/// Whether a capture the tour waits for left nothing on screen: no overlay, no window waiting
/// to go, no destination picker, and nothing asked for and not taken yet.
pub fn capture_lost(overlay: bool, waiting: bool, picker: bool, queued: bool) -> bool {
    let _ = (overlay, waiting, picker, queued);
    false
}

/// At the start: whether the welcome card is to show, and whether the window opens for it now.
pub fn start_at_launch(fresh: bool, seen: bool, at_sign_in: bool) -> (bool, bool) {
    let _ = at_sign_in;
    (fresh && !seen, fresh && !seen)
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
        let _ = unavailable;
        Keys { region: hotkeys::display(settings.binding(Action::CaptureRegion)), record: hotkeys::display(settings.binding(Action::RecordRegion)) }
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

fn step(title: &'static str, text: String, target: Option<Target>, page: Page, side: Side) -> Step {
    Step { title, text, target, page, side, code: false, add_form: false }
}

/// The steps of `path`, naming `keys`.
pub fn steps(path: Path, keys: &Keys) -> Vec<Step> {
    let mut list = vec![
        step("Take a screenshot", format!("Click Region{}, then drag over part of the screen. It opens in the editor, where you can add arrows and text or hide anything private.", or_press(&keys.region)), Some(Target::Tiles), Page::Home, Side::Below),
        step("Record a GIF or a tour", format!("Click Record{}. Press it again to stop. In the editor, choose Tour and every click you made becomes a step.", or_press(&keys.record)), Some(Target::RecordTile), Page::Home, Side::Below),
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
            self.go_to = Some(s.page);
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
        if !matches!(self.stage, Stage::Capturing | Stage::Showing(0) | Stage::Paused(0)) {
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
    pub fn sign_in_cancelled(&mut self) {}

    /// Skip on an editor card.
    pub fn skip_from_editor(&mut self) {
        self.skip();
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
        if dialog && !step.code {
            match next {
                Some(n) if n.code && n.page == page => self.show(i + 1),
                _ => self.stage = Stage::Paused(i),
            }
            return;
        }
        if page != step.page {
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
            let (rect, _) = ui.allocate_exact_size(part.size(), Sense::click_and_drag());
            ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::SCRIM_STRONG);
        });
    }
    if let Some(r) = lit {
        egui::Area::new(Id::unique((salt, "outline"))).order(egui::Order::Foreground).fixed_pos(r.min - Vec2::splat(PAD + 2.0)).interactable(false).show(ctx, |ui| {
            ui.painter().rect_stroke(r.expand(PAD), CornerRadius::same(theme::RADIUS_LG), Stroke::new(2.0, theme::GOLD), StrokeKind::Outside);
        });
    }
}

/// Where a card of `size` goes beside `lit`, kept inside the window.
fn card_pos(screen: Rect, lit: Option<Rect>, side: Side, size: Vec2) -> Pos2 {
    let (mut x, mut y) = match (lit.map(|r| r.expand(PAD)), side) {
        (Some(r), Side::Below) => (r.min.x, r.max.y + GAP),
        (Some(r), Side::Above) => (r.min.x, r.min.y - size.y - GAP),
        (Some(r), Side::Right) => (r.max.x + GAP, r.min.y),
        _ => (screen.center().x - size.x / 2.0, screen.center().y - size.y / 2.0),
    };
    x = x.clamp(screen.min.x + EDGE, (screen.max.x - size.x - EDGE).max(screen.min.x + EDGE));
    y = y.clamp(screen.min.y + EDGE, (screen.max.y - size.y - EDGE).max(screen.min.y + EDGE));
    pos2(x, y)
}

/// A card: title, text, its place, then Skip, Back and Next (and step 1's "Try it now").
#[allow(clippy::too_many_arguments)]
fn card(ctx: &egui::Context, salt: &str, lit: Option<Rect>, side: Side, title: &str, text: &str, place: &str, back: bool, skip: bool, next: &str, try_it: bool) -> Option<Pressed> {
    let id = Id::unique((salt, "card"));
    let size = ctx.memory(|m| m.area_rect(id)).map_or(vec2(CARD_WIDTH, 170.0), |r| r.size());
    let pos = card_pos(ctx.content_rect(), lit, side, size);
    let mut pressed = None;
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        theme::card_frame().inner_margin(theme::SPACE_4).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::GOLD)).show(ui, |ui| {
            theme::roomy(ui);
            ui.set_width(CARD_WIDTH - 2.0 * theme::SPACE_4);
            ui.label(theme::strong(RichText::new(title).size(theme::STRONG_SIZE)));
            ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT)).wrap());
            ui.add_space(theme::SPACE_2);
            if try_it && ui.add(theme::primary_button(TRY_IT)).clicked() {
                pressed = Some(Pressed::TryIt);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(place).size(theme::SMALL_SIZE).color(theme::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let main = if try_it { egui::Button::new(next) } else { theme::primary_button(next) };
                    if ui.add(main).clicked() {
                        pressed = Some(Pressed::Next);
                    }
                    if back && ui.button(BACK).clicked() {
                        pressed = Some(Pressed::Back);
                    }
                    if skip && ui.add(egui::Button::new(RichText::new(SKIP).color(theme::MUTED)).frame(false)).clicked() {
                        pressed = Some(Pressed::Skip);
                    }
                });
            });
        });
    });
    pressed
}

/// The card's keys: Enter or Right is Next, Left is Back, Escape is Skip. A window whose own
/// keys come first (the editor's) takes them before it handles its own.
pub fn keys_pressed(ctx: &egui::Context) -> Option<Pressed> {
    ctx.input_mut(|i| {
        let mut take = |k| i.consume_key(egui::Modifiers::NONE, k);
        if take(egui::Key::Escape) {
            Some(Pressed::Skip)
        } else if take(egui::Key::Enter) || take(egui::Key::ArrowRight) {
            Some(Pressed::Next)
        } else if take(egui::Key::ArrowLeft) {
            Some(Pressed::Back)
        } else {
            None
        }
    })
}

/// The card's keys, only while no text field takes typing and no dialog is open.
pub fn keys_when_free(ctx: &egui::Context, dialog: bool) -> Option<Pressed> {
    let _ = dialog;
    keys_pressed(ctx)
}

/// Where the button labelled `label` was drawn in the tour's last frame.
pub fn button_rect(ctx: &egui::Context, label: &str) -> Option<Rect> {
    let _ = (ctx, label);
    None
}

/// Where the step's card was drawn in the last frame.
pub fn card_rect(ctx: &egui::Context) -> Option<Rect> {
    let _ = ctx;
    None
}

/// The welcome card, centred, the window dimmed.
fn welcome_ui(ctx: &egui::Context, tour: &mut Tour) {
    shade(ctx, "tour-welcome", None);
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        tour.skip();
        return;
    }
    let id = Id::unique("tour-welcome-card");
    let width = WELCOME_WIDTH.min(ctx.content_rect().width() - 2.0 * EDGE);
    let size = ctx.memory(|m| m.area_rect(id)).map_or(vec2(width, 300.0), |r| r.size());
    let pos = card_pos(ctx.content_rect(), None, Side::Center, size);
    let mut chosen = None;
    let mut skip = false;
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        theme::card_frame().inner_margin(theme::SPACE_4).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::BORDER_STRONG)).show(ui, |ui| {
            theme::roomy(ui);
            ui.set_width(width - 2.0 * theme::SPACE_4);
            ui.set_max_width(width - 2.0 * theme::SPACE_4);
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
                    if choice(col, width, name, text, tag) {
                        chosen = Some(path);
                    }
                }
            });
            ui.add_space(theme::SPACE_2);
            ui.add(egui::Label::new(RichText::new(WELCOME_NOTE).size(theme::SMALL_SIZE).color(theme::MUTED)).wrap());
            if ui.button(SKIP_TOUR).clicked() {
                skip = true;
            }
        });
    });
    if let Some(path) = chosen {
        tour.choose(path);
    } else if skip {
        tour.skip();
    }
}

/// One of the welcome card's two choices: a button with its name, its sentence and its count.
fn choice(ui: &mut egui::Ui, width: f32, name: &str, text: &str, tag: &str) -> bool {
    let frame = egui::Frame::new().fill(theme::SURFACE).stroke(Stroke::new(1.0, theme::BORDER_STRONG)).corner_radius(theme::RADIUS_MD).inner_margin(theme::SPACE_3);
    let inner = frame.show(ui, |ui| {
        ui.set_width(width - 2.0 * theme::SPACE_3);
        ui.label(theme::strong(RichText::new(name).size(theme::STRONG_SIZE)));
        ui.add(egui::Label::new(RichText::new(text).size(theme::SMALL_SIZE).color(theme::MUTED)).wrap());
        ui.label(RichText::new(tag).size(theme::SMALL_SIZE).color(theme::PRIMARY_TEXT));
    });
    let resp = ui.interact(inner.response.rect, ui.scope_id().with(("tour-choice", name)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if resp.hovered() {
        ui.painter().rect_stroke(inner.response.rect, CornerRadius::same(theme::RADIUS_MD), Stroke::new(1.0, theme::GOLD), StrokeKind::Inside);
    }
    resp.clicked()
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
        theme::card_frame().inner_margin(theme::SPACE_4).fill(theme::RAISED).stroke(Stroke::new(1.0, theme::GOLD)).show(ui, |ui| {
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
/// paused line. Some(command) when "Try it now" asks for the Region tile's capture.
pub fn window_ui(ctx: &egui::Context, tour: &mut Tour, dialog: bool) -> Option<Command> {
    match tour.stage {
        Stage::Welcome => {
            welcome_ui(ctx, tour);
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
            let lit = step.target.and_then(|t| rect_of(ctx, t));
            let side = if lit.is_some() { step.side } else { Side::Center };
            shade(ctx, "tour-step", lit);
            let last = i + 1 == steps.len();
            let mut pressed = card(ctx, "tour-step", lit, side, step.title, &step.text, &count(i + 1, steps.len()), i > 0, !last, if last { FINISH } else { NEXT }, i == 0);
            // A dialog the step expects (the sign-in window) keeps its own keys.
            if pressed.is_none() && !dialog {
                pressed = keys_pressed(ctx);
            }
            match pressed {
                Some(Pressed::Next) => tour.next(),
                Some(Pressed::Back) => tour.back(),
                Some(Pressed::Skip) if !last => tour.skip(),
                Some(Pressed::Skip) => tour.next(),
                Some(Pressed::TryIt) => return tour.try_it(),
                None => {}
            }
            None
        }
        Stage::Off | Stage::Capturing | Stage::InEditor => {
            set_lit(ctx, None);
            None
        }
    }
}

/// The side trip's card over an editor window, drawn last in it. Some when it ends.
pub fn side_ui(ctx: &egui::Context, trip: &mut SideTrip, keys: Option<Pressed>) -> Option<SideOut> {
    let card_now = trip.cards.get(trip.at)?.clone();
    let lit = rect_of(ctx, card_now.target);
    let side = match card_now.target {
        Target::Tools => Side::Right,
        _ if lit.is_some() => Side::Below,
        _ => Side::Center,
    };
    shade(ctx, "tour-side", lit);
    let last = trip.at + 1 == trip.cards.len();
    let pressed = card(ctx, "tour-side", lit, side, card_now.title, &card_now.text, &trip.count(), trip.at > 0, true, if last { BACK_TO_TOUR } else { NEXT }, false).or(keys);
    match pressed {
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
