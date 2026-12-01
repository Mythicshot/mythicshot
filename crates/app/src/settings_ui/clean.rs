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

/// What the preview says will happen: how many images and clips. Proposed, for approval.
pub fn preview_line(counts: crate::originals::replace::Counts) -> String {
    let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let parts: Vec<String> = [(counts.images, "image", "images"), (counts.clips, "clip", "clips")].into_iter().filter(|(n, _, _)| *n > 0).map(|(n, one, many)| count(n, one, many)).collect();
    let what = parts.join(" and ");
    if counts.images + counts.clips == 1 {
        format!("This replaces {what} online with its clean copy. Its link stays the same.")
    } else {
        format!("This replaces {what} online with their clean copies. Their links stay the same.")
    }
}

/// The progress line of a run: which upload of how many, and which. Proposed, for approval.
pub fn running_line(n: usize, of: usize, label: &str) -> String {
    format!("Replacing {n} of {of}: {label}")
}

/// The first line of a run's summary. Proposed, for approval.
pub fn replaced_line(n: usize) -> String {
    match n {
        0 => "Nothing was replaced.".to_string(),
        1 => "1 upload was replaced with its clean copy.".to_string(),
        n => format!("{n} uploads were replaced with their clean copies."),
    }
}

/// One upload that cannot be or was not replaced, and why.
pub fn why_line(label: &str, why: &str) -> String {
    format!("{label}: {why}")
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
        if self.deleting.is_none() && !self.replace_open() && self.usage.is_some_and(|u| u.count > 0) {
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

    /// Ask the site whether to offer the action when the tab was just `opened` (never otherwise,
    /// and never on a timer), and take the answers that are back. Drawing never asks anything.
    pub fn refresh_replace(&mut self, opened: bool, hooks: &mut ReplaceHooks<'_>) {
        if self.dir().is_none() {
            self.replacing = Replacing::Idle;
            return;
        }
        let settled = matches!(self.replacing, Replacing::Idle | Replacing::Offered | Replacing::Done(_) | Replacing::Refused(_) | Replacing::Asking(_));
        if opened && settled {
            self.replacing = Replacing::Asking((hooks.offer)());
        }
        let next = match &self.replacing {
            Replacing::Asking(rx) => match rx.try_recv() {
                Ok(true) => Some(Replacing::Offered),
                Ok(false) | Err(TryRecvError::Disconnected) => Some(Replacing::Idle),
                Err(TryRecvError::Empty) => None,
            },
            Replacing::Checking(rx) => match rx.try_recv() {
                Ok(Ok(plan)) => Some(Replacing::Preview(plan)),
                Ok(Err(why)) => Some(Replacing::Refused(why)),
                Err(TryRecvError::Disconnected) => Some(Replacing::Refused(crate::originals::replace::SOMETHING_WRONG.to_string())),
                Err(TryRecvError::Empty) => None,
            },
            Replacing::Running { done, .. } => match done.try_recv() {
                Ok(summary) => Some(Replacing::Done(summary)),
                Err(TryRecvError::Disconnected) => Some(Replacing::Done(Summary { stopped: Some(crate::originals::replace::SOMETHING_WRONG.to_string()), ..Default::default() })),
                Err(TryRecvError::Empty) => None,
            },
            _ => None,
        };
        if let Some(next) = next {
            // A run changed the list and the folder: what the clean copies take is read again.
            if matches!(next, Replacing::Done(_)) {
                self.read_at = None;
            }
            self.replacing = next;
        }
    }

    /// The action was pressed: the preview is asked of the site. Nothing is sent but questions.
    pub fn press_replace(&mut self, hooks: &mut ReplaceHooks<'_>) {
        if self.deleting.is_none() && matches!(self.replacing, Replacing::Offered | Replacing::Done(_) | Replacing::Refused(_)) {
            self.asking = false;
            self.replacing = Replacing::Checking((hooks.plan)());
        }
    }

    /// The preview's yes: the run starts, with the plan the preview showed.
    pub fn confirm_replace(&mut self, hooks: &mut ReplaceHooks<'_>) {
        if self.deleting.is_some() {
            return;
        }
        if let Replacing::Preview(plan) = &self.replacing
            && !plan.replace.is_empty()
        {
            let running = Arc::new(Running::default());
            let done = (hooks.run)(plan.clone(), running.clone());
            self.replacing = Replacing::Running { running, done };
        }
    }

    /// The preview's no, or Close: nothing was sent, and the action is offered again.
    pub fn not_now(&mut self) {
        if matches!(self.replacing, Replacing::Preview(_)) {
            self.replacing = Replacing::Offered;
        }
    }

    /// Cancel: the upload in flight is given up, and nothing after it starts.
    pub fn cancel_replace(&mut self) {
        if let Replacing::Running { running, .. } = &self.replacing {
            running.cancel();
        }
    }

    /// Whether a run is under way.
    #[cfg(test)]
    pub fn replacing_now(&self) -> bool {
        matches!(self.replacing, Replacing::Running { .. })
    }

    /// Whether a check, a preview or a run of the action is showing: Delete clean copies waits.
    fn replace_open(&self) -> bool {
        matches!(self.replacing, Replacing::Checking(_) | Replacing::Preview(_) | Replacing::Running { .. })
    }

    /// Whether the section has anything of the action to show.
    fn replace_shown(&self) -> bool {
        !matches!(self.replacing, Replacing::Idle | Replacing::Asking(_))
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

/// Where the background work gets what it needs: the clean copies' folder, who is signed in now
/// (the active profile's site and token, asked each time, so a sign-out or a switch of profile
/// counts at once), and the ffmpeg that takes an old clip's first frame. A test hands in its own.
#[derive(Clone)]
pub struct Source {
    pub originals: Option<Originals>,
    pub signed_in: Arc<dyn Fn() -> Result<(String, String), String> + Send + Sync>,
    pub ffmpeg: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
}

impl Source {
    /// This user's folder, the active profile's token through the credential store, the ffmpeg found.
    pub fn app() -> Source {
        Source {
            originals: Originals::here(),
            signed_in: Arc::new(|| {
                let pin = crate::publish_ui::pin();
                crate::publish_ui::token_for_pin(&pin).map(|token| (pin.server, token))
            }),
            ffmpeg: Arc::new(|| mythicshot_recording::ffmpeg::find_now().map(|f| f.exe().to_path_buf())),
        }
    }
}

/// Ask, on a thread of its own with the active profile's token, whether to offer the action.
/// Draws again when done. Nothing is asked when the list holds no image or clip.
pub fn offer_in_background(source: Source, ctx: egui::Context) -> Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let offered = source.originals.as_ref().is_some_and(|o| (source.signed_in)().ok().is_some_and(|(server, token)| crate::originals::replace::offer_now(o, &server, &token).unwrap_or(false)));
        let _ = tx.send(offered);
        ctx.request_repaint();
    });
    rx
}

/// The preview, on a thread of its own with the active profile's token. Draws again when done.
pub fn plan_in_background(source: Source, ctx: egui::Context) -> Receiver<Result<Plan, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let planned = match &source.originals {
            Some(originals) => crate::originals::replace::plan(&crate::originals::replace::Place { originals, signed_in: &*source.signed_in, ffmpeg: None }),
            None => Err(crate::originals::replace::LIST_UNREADABLE.to_string()),
        };
        let _ = tx.send(planned);
        ctx.request_repaint();
    });
    rx
}

/// The run of `plan`, on a thread of its own, which `running` follows and cancels; who is signed
/// in is asked before each upload. Draws again while it goes, and when done.
pub fn run_in_background(plan: Plan, running: Arc<Running>, source: Source, ctx: egui::Context) -> Receiver<Summary> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The page shows which upload is in flight: drawn again while the run goes.
        let (stop, ticker) = (Arc::new(std::sync::atomic::AtomicBool::new(false)), ctx.clone());
        let stopped = stop.clone();
        let tick = std::thread::spawn(move || {
            while !stopped.load(std::sync::atomic::Ordering::SeqCst) {
                ticker.request_repaint();
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        });
        let summary = match &source.originals {
            Some(originals) => {
                let ffmpeg = (source.ffmpeg)();
                crate::originals::replace::run(&crate::originals::replace::Place { originals, signed_in: &*source.signed_in, ffmpeg: ffmpeg.as_deref() }, &plan, &running)
            }
            None => Summary { stopped: Some(crate::originals::replace::LIST_UNREADABLE.to_string()), ..Default::default() },
        };
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = tick.join();
        let _ = tx.send(summary);
        ctx.request_repaint();
    });
    rx
}
/// What a click in the action's part of the section asks for.
enum ReplaceClick {
    Press,
    Yes,
    NotNow,
    Cancel,
}

/// The action's part of the section: the button, the preview, the progress or the summary.
fn replace_part(ui: &mut egui::Ui, clean: &CleanCopies) -> Option<ReplaceClick> {
    use crate::originals::replace::{self, label};
    let mut click = None;
    let muted = |ui: &mut egui::Ui, text: &str| {
        ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED)).wrap());
    };
    match &clean.replacing {
        Replacing::Idle | Replacing::Asking(_) => return None,
        Replacing::Offered | Replacing::Done(_) | Replacing::Refused(_) => {
            if let Replacing::Done(summary) = &clean.replacing {
                ui.add(egui::Label::new(replaced_line(summary.replaced)).wrap());
                if !summary.not.is_empty() {
                    muted(ui, NOT_REPLACED);
                    for (what, why) in &summary.not {
                        muted(ui, &why_line(what, why));
                    }
                }
                if let Some(stopped) = &summary.stopped {
                    theme::caution_line(ui, stopped, theme::BODY_SIZE, theme::Fit::Wrap);
                }
                if summary.tours > 0 {
                    muted(ui, &replace::tours_line(summary.tours));
                }
                ui.add_space(theme::SPACE_1);
            }
            if let Replacing::Refused(why) = &clean.replacing {
                theme::caution_line(ui, why, theme::BODY_SIZE, theme::Fit::Wrap);
            }
            if ui.add_enabled(!clean.busy(), egui::Button::new(replace::ACTION)).clicked() {
                click = Some(ReplaceClick::Press);
            }
        }
        Replacing::Checking(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                muted(ui, CHECKING);
            });
        }
        Replacing::Preview(plan) => {
            theme::caution_box(ui, |ui| {
                ui.set_width(ui.available_width());
                let some = !plan.replace.is_empty();
                ui.add(egui::Label::new(if some { preview_line(plan.counts()) } else { NOTHING_TO_REPLACE.to_string() }).wrap());
                if !plan.not.is_empty() {
                    ui.add_space(theme::SPACE_1);
                    muted(ui, CANNOT);
                    for (e, why) in &plan.not {
                        muted(ui, &why_line(&label(e), why));
                    }
                }
                if !plan.tours.is_empty() {
                    ui.add_space(theme::SPACE_1);
                    muted(ui, &replace::tours_line(plan.tours.len()));
                }
                ui.add_space(theme::SPACE_1);
                ui.horizontal(|ui| {
                    if some && ui.button(REPLACE_YES).clicked() {
                        click = Some(ReplaceClick::Yes);
                    }
                    if ui.button(if some { NOT_NOW } else { CLOSE }).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        click = Some(ReplaceClick::NotNow);
                    }
                });
            });
        }
        Replacing::Running { running, .. } => {
            match running.now() {
                Some((n, of, what)) => {
                    ui.add(egui::Label::new(running_line(n, of, &what)).wrap());
                    ui.add(egui::ProgressBar::new((n.saturating_sub(1)) as f32 / of.max(1) as f32));
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        muted(ui, CHECKING);
                    });
                }
            }
            if running.cancelled() {
                muted(ui, CANCELLING);
            } else if ui.button(CANCEL).clicked() {
                click = Some(ReplaceClick::Cancel);
            }
        }
    }
    ui.add_space(theme::SPACE_1);
    click
}

/// Draw the section; `delete` starts a confirmed delete, `replace` the action's steps.
pub fn section(ui: &mut egui::Ui, clean: &mut CleanCopies, delete: &mut dyn FnMut(&Path) -> Receiver<Deleted>, replace: &mut ReplaceHooks<'_>) {
    let Some(usage) = clean.usage() else { return };
    // Only someone who has some: a workspace that never uploaded on its trial sees nothing new.
    if usage.count == 0 && clean.note.is_none() && !clean.busy() && !clean.replace_shown() {
        return;
    }
    theme::section_heading(ui, HEADING);
    if usage.count > 0 || clean.note.is_some() || clean.busy() {
        ui.add(egui::Label::new(RichText::new(size_line(usage)).color(theme::MUTED)).wrap()).on_hover_text(ABOUT);
        ui.add_space(theme::SPACE_1);
    }
    match replace_part(ui, clean) {
        Some(ReplaceClick::Press) => clean.press_replace(replace),
        Some(ReplaceClick::Yes) => clean.confirm_replace(replace),
        Some(ReplaceClick::NotNow) => clean.not_now(),
        Some(ReplaceClick::Cancel) => clean.cancel_replace(),
        None => {}
    }
    if usage.count == 0 && !clean.asking && clean.note.is_none() && !clean.busy() {
        theme::block_gap(ui);
        return;
    }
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
        if ui.add_enabled(some && !clean.busy() && !clean.replace_open(), egui::Button::new(DELETE)).clicked() {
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
        Entry { id: format!("o-{item}"), server: "https://demo.example.com".into(), workspace_id: Some("ws_1".into()), kind, item_id: item.into(), chapter_id: None, link: None, files: vec![], project: None, bytes: 1, created_at_ms: 1_795_000_000_000, stored_stamped: true, content_type: None, width: None, height: None, duration_ms: None, seen: None }
    }

    fn a_plan() -> Plan {
        Plan { server: "https://demo.example.com".into(), workspace_id: "ws_1".into(), replace: vec![entry(Kind::Image, "a"), entry(Kind::Image, "b"), entry(Kind::Clip, "c")], tours: vec![entry(Kind::Tour, "tour_1")], not: vec![(entry(Kind::Image, "d"), replace::MISSING)] }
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
        fake.borrow_mut().summary = Some(Summary { replaced: 3, not: vec![("Image of 1 Nov 2026".into(), replace::GONE_ON_SITE.into())], tours: 0, stopped: None });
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
        assert_eq!(preview_line(Counts { images: 2, clips: 1 }), "This replaces 2 images and 1 clip online with their clean copies. Their links stay the same.");
        assert_eq!(preview_line(Counts { images: 1, clips: 0 }), "This replaces 1 image online with its clean copy. Its link stays the same.");
        assert_eq!(preview_line(Counts { images: 0, clips: 2 }), "This replaces 2 clips online with their clean copies. Their links stay the same.");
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
        // No clean copies to count (the list holds only what the offer found), but the action shows.
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage::default()));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        let page = page_of(&mut c, &fake);
        assert!(page.contains(HEADING) && page.contains(replace::ACTION), "{page}");
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        let page = page_of(&mut c, &fake);
        for want in [preview_line(a_plan().counts()), CANNOT.to_string(), why_line(&replace::label(&a_plan().not[0].0), replace::MISSING), replace::tours_line(1), REPLACE_YES.to_string(), NOT_NOW.to_string()] {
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
        fake.borrow_mut().plan = Ok(Plan { server: "https://demo.example.com".into(), workspace_id: "ws_1".into(), replace: vec![], tours: vec![], not: vec![(entry(Kind::Clip, "x"), replace::GONE_ON_SITE)] });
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
        fake.borrow_mut().summary = Some(Summary { replaced: 1, not: vec![("Image of 1 Nov 2026".into(), replace::GONE_ON_SITE.into())], tours: 2, stopped: Some(replace::NO_ROOM.into()) });
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage::default()));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        with_hooks(&fake, |h| c.press_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        with_hooks(&fake, |h| c.confirm_replace(h));
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        let page = page_of(&mut c, &fake);
        for want in [replaced_line(1), NOT_REPLACED.to_string(), why_line("Image of 1 Nov 2026", replace::GONE_ON_SITE), replace::NO_ROOM.to_string(), replace::tours_line(2)] {
            assert!(page.contains(&want), "{want} in {page}");
        }
    }

    #[test]
    fn a_thread_that_ends_without_a_word_says_something_went_wrong() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.replacing = Replacing::Checking(channel().1);
        let fake = Fake::new(true);
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(&c.replacing, Replacing::Refused(s) if s == replace::SOMETHING_WRONG), "a preview's thread");
        c.replacing = Replacing::Running { running: Arc::new(Running::default()), done: channel().1 };
        with_hooks(&fake, |h| c.refresh_replace(false, h));
        assert!(matches!(&c.replacing, Replacing::Done(s) if s.stopped.as_deref() == Some(replace::SOMETHING_WRONG)), "a run's thread");
    }

    #[test]
    fn delete_clean_copies_waits_while_a_check_a_preview_or_a_run_shows() {
        let fake = Fake::new(true);
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 2 }));
        c.refresh(1, false, &mut |_| unreachable!());
        with_hooks(&fake, |h| c.refresh_replace(true, h));
        c.replacing = Replacing::Checking(channel().1);
        c.ask();
        assert!(!c.asking, "while the check is under way");
        c.replacing = Replacing::Preview(a_plan());
        c.ask();
        assert!(!c.asking, "while the preview shows");
        c.not_now();
        c.ask();
        assert!(c.asking, "offered again: the delete can be asked");
    }

    /// The real background functions, with a stand-in site, a stand-in token source and the test's
    /// own folder: the offer, the preview and the run, each on its own thread.
    #[test]
    fn the_background_functions_offer_preview_and_run_with_the_profiles_token() {
        use crate::originals::Draft;
        use crate::publish::replace_testkit::{WS, plain_site};
        use std::sync::Mutex;
        let s = plain_site();
        let tmp = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let originals = Originals::at(tmp.path().join("originals"));
        let server = crate::publish::check_server(&s.base()).unwrap();
        let png = crate::publish::share::png_bytes(&image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255]))).unwrap();
        let draft = Draft { server, workspace_id: Some(WS.into()), kind: Kind::Image, item_id: "med_aaaaaaaaaaaaaaaaaaaaaaaa".into(), chapter_id: None, link: None, stored_stamped: true, content_type: Some("image/png".into()), width: Some(8), height: Some(8), duration_ms: None };
        originals.commit(originals.put_bytes("png", &png).unwrap(), draft).unwrap();
        s.hold("med_aaaaaaaaaaaaaaaaaaaaaaaa", "image", "image/png", b"stamped");
        let base = s.base();
        let signed_in: Arc<Mutex<Result<(String, String), String>>> = Arc::new(Mutex::new(Ok((base.clone(), crate::publish::tests::TOKEN.to_string()))));
        let now = signed_in.clone();
        let source = Source { originals: Some(originals.clone()), signed_in: Arc::new(move || now.lock().unwrap().clone()), ffmpeg: Arc::new(|| None) };
        let d = std::time::Duration::from_secs(30);
        let ctx = egui::Context::default();
        assert!(offer_in_background(source.clone(), ctx.clone()).recv_timeout(d).unwrap(), "offered");
        let plan = plan_in_background(source.clone(), ctx.clone()).recv_timeout(d).unwrap().unwrap();
        assert_eq!(plan.counts(), replace::Counts { images: 1, clips: 0 });
        // Signed out between the preview and Yes: the run says so and sends nothing.
        *signed_in.lock().unwrap() = Err("Sign in again on the Workspace page.".into());
        let summary = run_in_background(plan.clone(), Arc::new(Running::default()), source.clone(), ctx.clone()).recv_timeout(d).unwrap();
        assert_eq!(summary.stopped.as_deref(), Some("Sign in again on the Workspace page."));
        assert!(!s.lines().iter().any(|l| l.starts_with("POST")));
        // Signed in again: the run replaces it.
        *signed_in.lock().unwrap() = Ok((base, crate::publish::tests::TOKEN.to_string()));
        let summary = run_in_background(plan, Arc::new(Running::default()), source, ctx).recv_timeout(d).unwrap();
        assert_eq!((summary.replaced, summary.stopped), (1, None));
        assert!(!s.item("med_aaaaaaaaaaaaaaaaaaaaaaaa").unwrap().stamped);
        assert!(originals.entries().is_empty());
    }

    #[test]
    fn a_user_without_a_data_folder_has_none() {
        let mut c = CleanCopies::at(None);
        c.refresh(1, true, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage::default()));
    }
}
