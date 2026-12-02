//! The first-run tour: once after a fresh install (never after an update), and again from
//! Help › Show me around. A welcome card offers two paths; each step lights one real control
//! of the main window and puts a card beside it. Skeleton: the tests come first.

use crate::main_window::Page;
use crate::tray::Command;

pub const WELCOME_TITLE: &str = "";
pub const WELCOME_TEXT: &str = "";
pub const LOCAL_CHOICE: &str = "";
pub const LOCAL_CHOICE_TEXT: &str = "";
pub const LOCAL_STEPS: &str = "";
pub const CLOUD_CHOICE: &str = "";
pub const CLOUD_CHOICE_TEXT: &str = "";
pub const CLOUD_STEPS: &str = "";
pub const SKIP_TOUR: &str = "";
pub const WELCOME_NOTE: &str = "";
pub const SKIP: &str = "";
pub const BACK: &str = "";
pub const NEXT: &str = "";
pub const FINISH: &str = "";
pub const TRY_IT: &str = "";
pub const BACK_TO_TOUR: &str = "";
pub const PAUSED: &str = "";
pub const RESUME: &str = "";
pub const END_TOUR: &str = "";
pub const SHOW_ME_AROUND: &str = "";
pub const SIDE_DRAW: &str = "";
pub const SIDE_SAVE: &str = "";
pub const SIDE_PUBLISH: &str = "";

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
    /// The step that shows the sign-in code.
    pub code: bool,
    /// The step needs the Workspace page's add form.
    pub add_form: bool,
}

/// The shortcuts the steps name, as the hotkey settings show them now; empty for none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Keys {
    pub region: String,
    pub record: String,
}

impl Keys {
    pub fn of(settings: &crate::settings::Settings) -> Keys {
        let _ = settings;
        Keys::default()
    }
}

/// The steps of `path`, naming `keys`.
pub fn steps(path: Path, keys: &Keys) -> Vec<Step> {
    let _ = (path, keys);
    Vec::new()
}

/// "Step 2 of 5".
pub fn count(n: usize, of: usize) -> String {
    let _ = (n, of);
    String::new()
}

/// "Step 1 of 7 · 2 of 3": a card of the side trip into the editor.
pub fn side_count(of: usize, card: usize, cards: usize) -> String {
    let _ = (of, card, cards);
    String::new()
}

/// Whether this run follows a fresh install: no settings file was there when the app started,
/// and no saved recording either.
pub fn is_fresh(settings_missing: bool, projects: Option<&std::path::Path>) -> bool {
    let _ = (settings_missing, projects);
    false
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
    pub keys: Keys,
    seen: bool,
    go_to: Option<Page>,
    add_form: bool,
    editor: Option<eframe::egui::ViewportId>,
}

impl Tour {
    pub fn welcome(&mut self) {}
    pub fn choose(&mut self, path: Path) {
        let _ = path;
    }
    pub fn next(&mut self) {}
    pub fn back(&mut self) {}
    pub fn skip(&mut self) {}
    pub fn take_seen(&mut self) -> bool {
        false
    }
    pub fn steps(&self) -> Vec<Step> {
        Vec::new()
    }
    pub fn step(&self) -> Option<Step> {
        None
    }
    pub fn take_go_to(&mut self) -> Option<Page> {
        None
    }
    pub fn take_add_form(&mut self) -> bool {
        false
    }
    pub fn try_it(&mut self) -> Option<Command> {
        None
    }
    pub fn own_capture(&mut self, cmd: Command) {
        let _ = cmd;
    }
    pub fn capture_cancelled(&mut self) -> bool {
        false
    }
    pub fn follow_into_editor(&mut self, id: eframe::egui::ViewportId) -> bool {
        let _ = id;
        false
    }
    pub fn editor(&self) -> Option<eframe::egui::ViewportId> {
        self.editor
    }
    pub fn back_from_editor(&mut self) {}
    pub fn signed_in(&mut self) {}
    /// What the window shows now (`page`, and whether a dialog is open): pauses or moves on.
    pub fn observe(&mut self, page: Page, dialog: bool, window_open: bool) {
        let _ = (page, dialog, window_open);
    }
    pub fn resume(&mut self) {}
    pub fn is_active(&self) -> bool {
        false
    }
}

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
        let _ = (path, facts);
        SideTrip { cards: Vec::new(), at: 0, of }
    }

    /// "Step 1 of 7 · 2 of 3".
    pub fn count(&self) -> String {
        String::new()
    }
}

/// Marks where a control a step may light was drawn this frame, in this window.
pub fn mark(ctx: &eframe::egui::Context, target: Target, rect: eframe::egui::Rect) {
    let _ = (ctx, target, rect);
}

/// Where `target` was drawn this frame in the window drawing now.
pub fn rect_of(ctx: &eframe::egui::Context, target: Target) -> Option<eframe::egui::Rect> {
    let _ = (ctx, target);
    None
}

/// The rectangle the tour lit in the last frame of the window drawing now.
pub fn lit_rect(ctx: &eframe::egui::Context) -> Option<eframe::egui::Rect> {
    let _ = ctx;
    None
}

#[cfg(test)]
mod tests;
