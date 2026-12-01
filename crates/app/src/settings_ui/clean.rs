//! The Output tab's section about the clean copies of stamped uploads ([`crate::originals`]):
//! what the clean copies of images and clips take, and one button that deletes them all after a
//! question, the way a saved recording is removed. Tour recordings are saved recordings: they are
//! counted and removed in the saved recordings' own section, never here. What the clean copies
//! take is read on a thread of its own, when the tab is opened, after a project is saved or
//! removed, after the list changes and after a delete; drawing never reads the disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, RichText};

use crate::originals::replace::{Plan, Running, Summary};
use crate::originals::{self, Originals, Usage};
use crate::theme;

/// The section's heading. Proposed, for approval.
pub const HEADING: &str = "Clean copies of stamped uploads";
/// The hover text of the size line. Proposed, for approval.
pub const ABOUT: &str = "On a trial, what you upload carries the Mythicshot stamp, and Mythicshot keeps the clean copy here.";
/// The button, and the yes of its question. Proposed, for approval.
pub const DELETE: &str = "Delete clean copies";
/// The no of the question. Proposed, for approval.
pub const KEEP_THEM: &str = "Keep them";
/// The question. Proposed, for approval.
pub const QUESTION: &str = "Delete every clean copy? The stamped uploads stay online, but they can no longer be replaced with clean copies. This cannot be undone.";

/// The size line with nothing kept. Proposed, for approval.
pub const NONE_KEPT: &str = "No clean copies are kept.";

/// The size line: how many clean copies are kept and what they take. Proposed, for approval.
pub fn size_line(usage: Usage) -> String {
    match usage.count {
        0 => NONE_KEPT.to_string(),
        1 => format!("1 clean copy takes {}.", crate::publish_ui::size_text(usage.bytes)),
        n => format!("{n} clean copies take {}.", crate::publish_ui::size_text(usage.bytes)),
    }
}

/// What a delete answers: how many were deleted, or the page's sentence for a failure.
pub type Deleted = Result<usize, String>;

/// While the preview is asked of the site. Proposed, for approval.
pub const CHECKING: &str = "Checking with the site…";
/// The preview's yes. Proposed, for approval.
pub const REPLACE_YES: &str = "Replace";
/// The preview's no. Proposed, for approval.
pub const NOT_NOW: &str = "Not now";
/// The heading over what cannot be replaced, in the preview. Proposed, for approval.
pub const CANNOT: &str = "These cannot be replaced:";
/// The preview when nothing can be replaced. Proposed, for approval.
pub const NOTHING_TO_REPLACE: &str = "None of the stamped uploads can be replaced.";
/// Closes a preview with nothing to replace. Proposed, for approval.
pub const CLOSE: &str = "Close";
/// Stops a run. Proposed, for approval.
pub const CANCEL: &str = "Cancel";
/// After Cancel, until the upload in flight is given up. Proposed, for approval.
pub const CANCELLING: &str = "Cancelling…";
/// The heading over what was not replaced, in the summary. Proposed, for approval.
pub const NOT_REPLACED: &str = "Not replaced:";

/// What the preview says will happen. Proposed, for approval.
pub fn preview_line(counts: crate::originals::replace::Counts) -> String {
    let _ = counts;
    String::new()
}

/// The progress line of a run. Proposed, for approval.
pub fn running_line(n: usize, of: usize, label: &str) -> String {
    let _ = (n, of, label);
    String::new()
}

/// The first line of a run's summary. Proposed, for approval.
pub fn replaced_line(n: usize) -> String {
    let _ = n;
    String::new()
}

/// One upload that cannot be or was not replaced, and why.
pub fn why_line(label: &str, why: &str) -> String {
    let _ = (label, why);
    String::new()
}

/// Where "Replace stamped uploads with clean copies" stands.
#[derive(Default)]
pub enum Replacing {
    /// Not offered, or not known yet.
    #[default]
    Idle,
    /// The site is asked whether to offer it.
    Asking(Receiver<bool>),
    Offered,
    /// The preview is asked of the site.
    Checking(Receiver<Result<Plan, String>>),
    Preview(Plan),
    Running { running: Arc<Running>, done: Receiver<Summary> },
    Done(Summary),
    /// It stopped before anything was sent: the sentence.
    Refused(String),
}

/// Ask whether to offer the action; start the preview; start a run.
pub struct ReplaceHooks<'a> {
    pub offer: &'a mut dyn FnMut() -> Receiver<bool>,
    pub plan: &'a mut dyn FnMut() -> Receiver<Result<Plan, String>>,
    pub run: &'a mut dyn FnMut(Plan, Arc<Running>) -> Receiver<Summary>,
}

/// What the section knows.
#[derive(Default)]
pub struct CleanCopies {
    /// The originals' folder, looked up when first needed; inside, None when this user has none.
    dir: Option<Option<PathBuf>>,
    usage: Option<Usage>,
    reading: Option<Receiver<Usage>>,
    /// [`crate::project::epoch`] when the newest read was started.
    read_at: Option<u64>,
    /// The question is showing.
    pub asking: bool,
    deleting: Option<Receiver<Deleted>>,
    /// What the last delete has to say, if anything.
    pub note: Option<String>,
    /// "Replace stamped uploads with clean copies".
    pub replacing: Replacing,
}

impl CleanCopies {
    /// For the originals' folder `dir`; None stands for a user whose folder cannot be found.
    #[cfg(test)]
    pub fn at(dir: Option<PathBuf>) -> CleanCopies {
        CleanCopies { dir: Some(dir), ..Default::default() }
    }

    fn dir(&mut self) -> Option<PathBuf> {
        self.dir.get_or_insert_with(|| if cfg!(test) { None } else { Originals::default_dir() }).clone()
    }

    /// What the clean copies take, once the first read is back.
    pub fn usage(&self) -> Option<Usage> {
        self.usage
    }

    /// Take a finished delete and a finished read, and start a read with `read` when the tab was
    /// just `opened`, a project was saved or removed (`epoch` moved) or a delete ended.
    pub fn refresh(&mut self, epoch: u64, opened: bool, read: &mut dyn FnMut(&Path) -> Receiver<Usage>) {
        let dir = self.dir();
        if opened {
            self.asking = false;
            self.note = None;
        }
        if let Some(running) = &self.deleting {
            let said = match running.try_recv() {
                Err(TryRecvError::Empty) => None,
                Ok(said) => Some(said),
                Err(TryRecvError::Disconnected) => Some(Err(originals::NOT_ALL_DELETED.to_string())),
            };
            if let Some(said) = said {
                self.deleting = None;
                self.read_at = None;
                self.note = said.err();
            }
        }
        if let Some(running) = &self.reading {
            match running.try_recv() {
                Ok(usage) => self.usage = Some(usage),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            self.reading = None;
        }
        let Some(dir) = dir else {
            self.usage = Some(Usage::default());
            return;
        };
        if self.deleting.is_none() && (opened || self.read_at != Some(epoch)) {
            self.read_at = Some(epoch);
            self.reading = Some(read(&dir));
        }
    }

    /// The button: its question shows. Nothing is deleted yet; nothing to delete asks nothing.
    pub fn ask(&mut self) {
        if self.deleting.is_none() && self.usage.is_some_and(|u| u.count > 0) {
            self.asking = true;
            self.note = None;
        }
    }

    /// "Keep them": the question goes, and nothing else happens.
    pub fn keep(&mut self) {
        self.asking = false;
    }

    /// The question was answered with "Delete clean copies": `delete` is asked for the folder.
    pub fn confirm(&mut self, delete: &mut dyn FnMut(&Path) -> Receiver<Deleted>) {
        if !std::mem::take(&mut self.asking) || self.deleting.is_some() {
            return;
        }
        if let Some(dir) = self.dir() {
            self.note = None;
            self.deleting = Some(delete(&dir));
        }
    }

    pub fn busy(&self) -> bool {
        self.deleting.is_some()
    }

    /// Ask the site whether to offer the action when the tab was just `opened`, and take finished answers.
    pub fn refresh_replace(&mut self, opened: bool, hooks: &mut ReplaceHooks<'_>) {
        let _ = (opened, hooks);
    }

    /// The action was pressed: the preview is asked of the site.
    pub fn press_replace(&mut self, hooks: &mut ReplaceHooks<'_>) {
        let _ = hooks;
    }

    /// The preview's yes: the run starts.
    pub fn confirm_replace(&mut self, hooks: &mut ReplaceHooks<'_>) {
        let _ = hooks;
    }

    /// The preview's no, or Close.
    pub fn not_now(&mut self) {}

    /// Cancel: the run stops after the upload in flight is given up.
    pub fn cancel_replace(&mut self) {}

    /// Whether a run is under way.
    pub fn replacing_now(&self) -> bool {
        false
    }
}

/// Read what the clean copies in `dir` take, on a thread of its own, and draw again when done.
pub fn read_in_background(dir: &Path, ctx: egui::Context) -> Receiver<Usage> {
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let _ = tx.send(Originals::at(dir).usage());
        ctx.request_repaint();
    });
    rx
}

/// Delete every clean copy in `dir` on a thread of its own, and draw again when done. Tour
/// recordings stay: they are saved recordings.
pub fn delete_in_background(dir: &Path, ctx: egui::Context) -> Receiver<Deleted> {
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let said = Originals::at(dir).delete_all();
        let _ = tx.send(said);
        ctx.request_repaint();
    });
    rx
}

/// Ask, on a thread of its own with the active profile's token, whether to offer the action.
pub fn offer_in_background(ctx: egui::Context) -> Receiver<bool> {
    let _ = ctx;
    std::sync::mpsc::channel().1
}

/// The preview, on a thread of its own with the active profile's token.
pub fn plan_in_background(ctx: egui::Context) -> Receiver<Result<Plan, String>> {
    let _ = ctx;
    std::sync::mpsc::channel().1
}

/// The run, on a thread of its own with the active profile's token.
pub fn run_in_background(plan: Plan, running: Arc<Running>, ctx: egui::Context) -> Receiver<Summary> {
    let _ = (plan, running, ctx);
    std::sync::mpsc::channel().1
}

/// Draw the section; `delete` starts a confirmed delete, `replace` the action's steps.
pub fn section(ui: &mut egui::Ui, clean: &mut CleanCopies, delete: &mut dyn FnMut(&Path) -> Receiver<Deleted>, replace: &mut ReplaceHooks<'_>) {
    let _ = &replace;
    let Some(usage) = clean.usage() else { return };
    // Only someone who has some: a workspace that never uploaded on its trial sees nothing new.
    if usage.count == 0 && clean.note.is_none() && !clean.busy() {
        return;
    }
    theme::section_heading(ui, HEADING);
    ui.add(egui::Label::new(RichText::new(size_line(usage)).color(theme::MUTED)).wrap()).on_hover_text(ABOUT);
    ui.add_space(theme::SPACE_1);
    enum Click {
        Ask,
        Delete,
        Keep,
    }
    let mut click = None;
    if clean.asking {
        theme::danger_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(QUESTION).color(theme::DANGER_TEXT)).wrap());
            ui.add_space(theme::SPACE_1);
            ui.horizontal(|ui| {
                if ui.add(theme::danger_button(DELETE)).clicked() {
                    click = Some(Click::Delete);
                }
                if ui.button(KEEP_THEM).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    click = Some(Click::Keep);
                }
            });
        });
    } else {
        let some = usage.count > 0;
        if ui.add_enabled(some && !clean.busy(), egui::Button::new(DELETE)).clicked() {
            click = Some(Click::Ask);
        }
    }
    if let Some(note) = &clean.note {
        theme::caution_line(ui, note, theme::BODY_SIZE, theme::Fit::Wrap);
    }
    match click {
        Some(Click::Ask) => clean.ask(),
        Some(Click::Keep) => clean.keep(),
        Some(Click::Delete) => clean.confirm(delete),
        None => {}
    }
    theme::block_gap(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn ready<T: Send + 'static>(v: T) -> Receiver<T> {
        let (tx, rx) = channel();
        tx.send(v).unwrap();
        rx
    }

    #[test]
    fn the_size_line_counts_and_measures() {
        assert_eq!(size_line(Usage::default()), NONE_KEPT);
        assert_eq!(size_line(Usage { bytes: 2_621_440, count: 1 }), "1 clean copy takes 2.5 MB.");
        assert_eq!(size_line(Usage { bytes: 3 * 1_048_576, count: 4 }), "4 clean copies take 3.0 MB.");
    }

    #[test]
    fn it_reads_on_opening_and_after_a_delete_and_never_while_drawing() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        let mut reads = 0;
        c.refresh(1, true, &mut |_| {
            reads += 1;
            ready(Usage { bytes: 10, count: 2 })
        });
        assert_eq!(reads, 1);
        c.refresh(1, false, &mut |_| unreachable!("no second read while one is back and nothing changed"));
        assert_eq!(c.usage(), Some(Usage { bytes: 10, count: 2 }));
        c.refresh(1, false, &mut |_| unreachable!());
        // A project saved meanwhile: read again.
        c.refresh(2, false, &mut |_| ready(Usage { bytes: 12, count: 3 }));
        c.refresh(2, false, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage { bytes: 12, count: 3 }));
    }

    #[test]
    fn a_delete_needs_its_question_answered() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 2 }));
        c.refresh(1, false, &mut |_| unreachable!());
        // Without the question there is nothing to confirm.
        c.confirm(&mut |_| unreachable!("nothing deletes without the question"));
        c.ask();
        assert!(c.asking);
        c.keep();
        assert!(!c.asking);
        c.confirm(&mut |_| unreachable!("a question answered no deletes nothing"));
        c.ask();
        let mut asked = Vec::new();
        c.confirm(&mut |dir| {
            asked.push(dir.to_path_buf());
            ready(Ok(2))
        });
        assert_eq!(asked, vec![PathBuf::from("C:/o")]);
        assert!(c.busy());
        // The delete ends: read again, and nothing to say.
        c.refresh(1, false, &mut |_| ready(Usage::default()));
        assert!(!c.busy() && c.note.is_none());
        c.refresh(1, false, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage::default()));
        // Nothing left: the button asks nothing.
        c.ask();
        assert!(!c.asking);
    }

    #[test]
    fn a_delete_that_fails_says_so() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 1 }));
        c.refresh(1, false, &mut |_| unreachable!());
        c.ask();
        c.confirm(&mut |_| ready(Err(originals::NOT_ALL_DELETED.to_string())));
        c.refresh(1, false, &mut |_| ready(Usage { bytes: 10, count: 1 }));
        assert_eq!(c.note.as_deref(), Some(originals::NOT_ALL_DELETED));
    }

    #[test]
    fn the_size_line_never_says_none_take_something() {
        // Never "0 clean copies take" anything.
        assert_eq!(size_line(Usage { bytes: 500, count: 0 }), NONE_KEPT);
    }

    /// The section drawn with copies kept: its heading, the size line, the button; asked, the
    /// question with the recordings counted and its two buttons.
    #[test]
    fn the_section_is_drawn_with_copies_present() {
        fn texts(shape: &egui::Shape, into: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => into.push(t.galley.text().replace('\n', " ")),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, into)),
                _ => {}
            }
        }
        let drawn = |c: &mut CleanCopies| {
            let ctx = crate::theme::test_context();
            let mut all = Vec::new();
            for _ in 0..2 {
                let fake = Fake::new(false);
                let mut out = with_hooks(&fake, |h| ctx.run_ui(egui::RawInput::default(), |ui| section(ui, c, &mut |_| unreachable!(), h)));
                out.textures_delta.clear();
                all.clear();
                out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
            }
            all.join(" | ")
        };
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 3 * 1_048_576, count: 3 }));
        c.refresh(1, false, &mut |_| unreachable!());
        let page = drawn(&mut c);
        for want in [HEADING, "3 clean copies take 3.0 MB.", DELETE] {
            assert!(page.contains(want), "{want} in {page}");
        }
        c.ask();
        let page = drawn(&mut c);
        assert!(page.contains(QUESTION) && !page.contains("deleted too"), "{page}");
        assert!(page.contains(KEEP_THEM));
        // Nothing kept: nothing drawn.
        let mut none = CleanCopies::at(None);
        none.refresh(1, true, &mut |_| unreachable!());
        assert_eq!(drawn(&mut none), "");
    }

    // ---- Replace stamped uploads with clean copies ----

    use crate::originals::replace::{self, Counts};
    use crate::originals::{Entry, Kind};
    use std::cell::RefCell;

    fn entry(kind: Kind, item: &str) -> Entry {
        Entry { id: format!("o-{item}"), server: "https://demo.example.com".into(), workspace_id: Some("ws_1".into()), kind, item_id: item.into(), chapter_id: None, link: None, files: vec![], project: None, bytes: 1, created_at_ms: 1_795_000_000_000, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None }
    }

    fn a_plan() -> Plan {
        Plan { workspace_id: "ws_1".into(), replace: vec![entry(Kind::Image, "a"), entry(Kind::Image, "b"), entry(Kind::Clip, "c"), entry(Kind::Tour, "tour_1")], not: vec![(entry(Kind::Image, "d"), replace::MISSING)] }
    }

    /// Hooks that answer at once: the offer as `offer` says, the preview with `plan`, a run with
    /// `summary`; and count what was asked.
    struct Fake {
        offers: usize,
        plans: usize,
        runs: Vec<(Plan, Arc<Running>)>,
        offer: bool,
        plan: Result<Plan, String>,
        summary: Option<Summary>,
    }

    impl Fake {
        fn new(offer: bool) -> RefCell<Fake> {
            RefCell::new(Fake { offers: 0, plans: 0, runs: vec![], offer, plan: Ok(a_plan()), summary: None })
        }
    }

    fn with_hooks<T>(fake: &RefCell<Fake>, f: impl FnOnce(&mut ReplaceHooks<'_>) -> T) -> T {
        let mut offer = || {
            let mut fk = fake.borrow_mut();
            fk.offers += 1;
            ready(fk.offer)
        };
        let mut plan = || {
            let mut fk = fake.borrow_mut();
            fk.plans += 1;
            ready(fk.plan.clone())
        };
        let mut run = |p: Plan, r: Arc<Running>| {
            let mut fk = fake.borrow_mut();
            fk.runs.push((p, r));
            let (tx, rx) = channel();
            if let Some(s) = fk.summary.clone() {
                tx.send(s).unwrap();
            } else {
                std::mem::forget(tx);
            }
            rx
        };
        f(&mut ReplaceHooks { offer: &mut offer, plan: &mut plan, run: &mut run })
    }

    #[test]
    fn the_offer_is_asked_when_the_tab_opens_and_never_while_drawing() {
        let fake = Fake::new(true);
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert_eq!(fake.borrow().offers, 1, "asked once, when the tab opened");
        assert!(matches!(c.replacing, Replacing::Offered));
        // Opened again: asked again (an upgrade may have happened meanwhile).
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        assert_eq!(fake.borrow().offers, 2);
        // Not offered: nothing shows.
        let fake = Fake::new(false);
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(c.replacing, Replacing::Idle));
    }

    #[test]
    fn pressing_it_shows_the_preview_before_anything_is_sent_and_not_now_sends_nothing() {
        let fake = Fake::new(true);
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.confirm_replace(h));
        assert!(fake.borrow().runs.is_empty(), "no run without the preview");
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(&c.replacing, Replacing::Preview(p) if *p == a_plan()));
        assert!(fake.borrow().runs.is_empty());
        c.not_now();
        assert!(matches!(c.replacing, Replacing::Offered));
        with_hooks(&fake, |h| c.confirm_replace(h));
        assert!(fake.borrow().runs.is_empty(), "a preview answered no starts nothing");
    }

    #[test]
    fn the_preview_yes_runs_the_plan_and_cancel_reaches_the_run() {
        let fake = Fake::new(true);
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        with_hooks(&fake, |h| c.confirm_replace(h));
        assert_eq!(fake.borrow().runs.len(), 1);
        assert_eq!(fake.borrow().runs[0].0, a_plan());
        assert!(c.replacing_now());
        // Delete clean copies waits for the run.
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 2 }));
        c.refresh(1, false, &mut |_| unreachable!());
        c.ask();
        assert!(!c.asking, "no delete while a run is under way");
        c.cancel_replace();
        assert!(fake.borrow().runs[0].1.cancelled());
    }

    #[test]
    fn the_summary_follows_the_run_and_the_usage_is_read_again() {
        let fake = Fake::new(true);
        fake.borrow_mut().summary = Some(Summary { replaced: 3, not: vec![("Image of 1 Nov 2026".into(), replace::GONE_ON_SITE.into())], stopped: None, unpublished: 0 });
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 2 }));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        with_hooks(&fake, |h| c.confirm_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(&c.replacing, Replacing::Done(s) if s.replaced == 3));
        let mut reads = 0;
        c.refresh(1, false, &mut |_| {
            reads += 1;
            ready(Usage::default())
        });
        assert_eq!(reads, 1, "what the clean copies take is read again after a run");
    }

    #[test]
    fn a_preview_refused_says_why_and_offers_the_action_again() {
        let fake = Fake::new(true);
        fake.borrow_mut().plan = Err(replace::STILL_STAMPED.to_string());
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(&c.replacing, Replacing::Refused(s) if s == replace::STILL_STAMPED));
        with_hooks(&fake, |h| c.press_replace(h));
        assert_eq!(fake.borrow().plans, 2);
    }

    #[test]
    fn the_lines_count_and_name_plainly() {
        assert_eq!(preview_line(Counts { images: 2, clips: 1, tours: 1 }), "This replaces 2 images, 1 clip and 1 tour online with their clean copies. Their links stay the same.");
        assert_eq!(preview_line(Counts { images: 1, clips: 0, tours: 0 }), "This replaces 1 image online with its clean copy. Its link stays the same.");
        assert_eq!(preview_line(Counts { images: 0, clips: 2, tours: 3 }), "This replaces 2 clips and 3 tours online with their clean copies. Their links stay the same.");
        assert_eq!(running_line(2, 5, "Clip of 1 Nov 2026"), "Replacing 2 of 5: Clip of 1 Nov 2026");
        assert_eq!(replaced_line(0), "Nothing was replaced.");
        assert_eq!(replaced_line(1), "1 upload was replaced with its clean copy.");
        assert_eq!(replaced_line(4), "4 uploads were replaced with their clean copies.");
        assert_eq!(why_line("Image of 1 Nov 2026", replace::MISSING), "Image of 1 Nov 2026: The clean original is not on this computer.");
    }

    fn page_of(c: &mut CleanCopies, fake: &RefCell<Fake>) -> String {
        fn texts(shape: &egui::Shape, into: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => into.push(t.galley.text().replace('\n', " ")),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, into)),
                _ => {}
            }
        }
        let ctx = crate::theme::test_context();
        let mut all = Vec::new();
        for _ in 0..2 {
            let mut out = with_hooks(fake, |h| ctx.run_ui(egui::RawInput::default(), |ui| section(ui, c, &mut |_| unreachable!(), h)));
            out.textures_delta.clear();
            all.clear();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
        }
        all.join(" | ")
    }

    #[test]
    fn the_section_draws_the_action_the_preview_the_progress_and_the_summary() {
        let fake = Fake::new(true);
        // Only tours are kept: no clean copies to count, but the action shows.
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage::default()));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        let page = page_of(&mut c, &fake);
        assert!(page.contains(HEADING) && page.contains(replace::ACTION), "{page}");
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        let page = page_of(&mut c, &fake);
        for want in [preview_line(a_plan().counts()), CANNOT.to_string(), why_line(&replace::label(&a_plan().not[0].0), replace::MISSING), REPLACE_YES.to_string(), NOT_NOW.to_string()] {
            assert!(page.contains(&want), "{want} in {page}");
        }
        with_hooks(&fake, |h| c.confirm_replace(h));
        let running = fake.borrow().runs[0].1.clone();
        running.set_now(2, 4, "Clip of 1 Nov 2026");
        let page = page_of(&mut c, &fake);
        assert!(page.contains("Replacing 2 of 4: Clip of 1 Nov 2026") && page.contains(CANCEL), "{page}");
        c.cancel_replace();
        assert!(page_of(&mut c, &fake).contains(CANCELLING));
        // A preview with nothing to replace.
        let fake = Fake::new(true);
        fake.borrow_mut().plan = Ok(Plan { workspace_id: "ws_1".into(), replace: vec![], not: vec![(entry(Kind::Clip, "x"), replace::GONE_ON_SITE)] });
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage::default()));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        let page = page_of(&mut c, &fake);
        assert!(page.contains(NOTHING_TO_REPLACE) && page.contains(CLOSE) && !page.contains(REPLACE_YES), "{page}");
        // The summary.
        let fake = Fake::new(true);
        fake.borrow_mut().summary = Some(Summary { replaced: 1, not: vec![("Image of 1 Nov 2026".into(), replace::GONE_ON_SITE.into())], stopped: Some(replace::NO_ROOM.into()), unpublished: 1 });
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage::default()));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        with_hooks(&fake, |h| c.confirm_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        let page = page_of(&mut c, &fake);
        for want in [replaced_line(1), NOT_REPLACED.to_string(), why_line("Image of 1 Nov 2026", replace::GONE_ON_SITE), replace::NO_ROOM.to_string(), replace::PUBLISH_TOURS.to_string()] {
            assert!(page.contains(&want), "{want} in {page}");
        }
    }

    #[test]
    fn a_user_without_a_data_folder_has_none() {
        let mut c = CleanCopies::at(None);
        c.refresh(1, true, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage::default()));
    }
}
