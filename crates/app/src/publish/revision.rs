//! "Update tour" and the site's web editor: a tour uploaded from this computer may be edited on
//! the site afterwards. The site counts the revisions of a tour's draft (`draft_version`); the
//! saved project remembers the one this computer's last upload made. Before an update sends
//! anything, the site is asked for the tour's revision now: when it moved on, the person is asked
//! whether to replace the changes made on the site. A site that does not say (an older one), or
//! a project that remembers none, updates as before, without a question.

use std::sync::{Arc, Mutex};

/// Proposed wording, waiting for the owner: the question's heading.
pub const CHANGED_HEADING: &str = "Replace the changes made on the site?";
/// Proposed wording: what updating would do.
pub const CHANGED_TEXT: &str = "This tour was changed on the site since you uploaded it from this computer. Updating from this computer replaces those changes.";
/// The default button: nothing is sent.
pub const KEEP: &str = "Cancel";
/// Proposed wording: the button that updates all the same.
pub const REPLACE: &str = "Replace changes";

/// Where the revision of a tour's draft is read: the site ([`Site`]), or a stand-in in tests.
pub trait Revisions {
    /// The revision of tour `tour_id`'s draft now; None when the site does not say.
    fn current(&self, tour_id: &str) -> Result<Option<u64>, String>;
}

/// The site at `server`, asked with `token`: the tour list's `draft_version`.
pub struct Site<'a> {
    pub server: &'a str,
    pub token: &'a str,
}

impl Revisions for Site<'_> {
    fn current(&self, tour_id: &str) -> Result<Option<u64>, String> {
        super::draft_version_of(self.server, self.token, tour_id)
    }
}

/// What an update is to do before it sends anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Update, as before.
    Go,
    /// The tour was changed on the site since this computer's last upload: ask first.
    Ask,
}

/// Whether to ask before updating tour `tour_id`, whose project remembers `remembered`.
pub fn check(remembered: Option<u64>, site: &dyn Revisions, tour_id: &str) -> Check {
    let Some(remembered) = remembered else { return Check::Go };
    match site.current(tour_id) {
        Ok(Some(now)) if now != remembered => Check::Ask,
        _ => Check::Go,
    }
}

/// What [`Guard::poll`] came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Polled<T> {
    /// Still asking the site.
    Waiting,
    /// Update now, with what the update was started with.
    Go(T),
    /// Ask the person ([`Guard::answer`]).
    Ask,
}

/// An "Update tour" held back until the site was asked, and, when it changed, until the person
/// answered: what the update was started with (`T`), and the check, on a thread of its own.
pub struct Guard<T> {
    pending: Option<T>,
    result: Arc<Mutex<Option<Check>>>,
    asking: bool,
}

impl<T> Guard<T> {
    /// Hold the update `pending` back while `work` (the check) runs on a thread of its own.
    pub fn begin(pending: T, work: impl FnOnce() -> Check + Send + 'static) -> Guard<T> {
        let result: Arc<Mutex<Option<Check>>> = Arc::default();
        let slot = result.clone();
        std::thread::spawn(move || {
            let c = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(Check::Go);
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
        });
        Guard { pending: Some(pending), result, asking: false }
    }

    /// Take in the check's end.
    pub fn poll(&mut self) -> Polled<T> {
        if self.asking || self.pending.is_none() {
            return if self.asking { Polled::Ask } else { Polled::Waiting };
        }
        let done = *self.result.lock().unwrap_or_else(|e| e.into_inner());
        match done {
            None => Polled::Waiting,
            Some(Check::Go) => self.pending.take().map_or(Polled::Waiting, Polled::Go),
            Some(Check::Ask) => {
                self.asking = true;
                Polled::Ask
            }
        }
    }

    /// Whether the question is up.
    #[cfg(test)]
    pub fn asking(&self) -> bool {
        self.asking
    }

    /// The person's answer: Some(what to update with) for "Replace changes", None for Cancel
    /// (nothing is sent).
    pub fn answer(&mut self, replace: bool) -> Option<T> {
        if !self.asking {
            return None;
        }
        self.asking = false;
        let pending = self.pending.take();
        if replace { pending } else { None }
    }

    /// Whether nothing is left to do: the update went, or was cancelled.
    pub fn is_done(&self) -> bool {
        self.pending.is_none() && !self.asking
    }
}

#[cfg(test)]
mod tests;

/// Draw the question over `ctx`; Some(true) for "Replace changes", Some(false) for Cancel (also
/// Escape and Enter: Cancel is the default).
pub fn ask_ui(ctx: &eframe::egui::Context) -> Option<bool> {
    use eframe::egui;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) || i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
        return Some(false);
    }
    let mut answer = None;
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(crate::theme::DIALOG_PAD);
    crate::share_ui::modal(egui::Id::unique("update-replaces-web-edits")).frame(frame).show(ctx, |ui| {
        crate::theme::roomy(ui);
        ui.set_width(crate::theme::DIALOG_WIDTH);
        ui.heading(CHANGED_HEADING);
        crate::theme::block_gap(ui);
        crate::profiles_ui::note(ui, crate::profiles_ui::Tone::Warn, CHANGED_TEXT);
        crate::theme::block_gap(ui);
        ui.horizontal(|ui| {
            if ui.add(crate::theme::primary_button(KEEP)).clicked() {
                answer = Some(false);
            }
            if ui.add(crate::theme::danger_button(REPLACE)).clicked() {
                answer = Some(true);
            }
        });
    });
    answer
}
