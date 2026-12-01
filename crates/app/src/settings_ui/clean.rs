//! The Output tab's section about the clean copies of stamped uploads ([`crate::originals`]):
//! what they take, and one button that deletes them all after a question, the way a saved
//! recording is removed. What they take is read on a thread of its own, when the tab is opened,
//! after a project is saved or removed and after a delete; drawing never reads the disk.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, RichText};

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

/// The question, with a sentence counting the tour recordings that go with the clean copies:
/// those kept only for a stamped upload. Nothing more when there are none. Proposed, for approval.
pub fn question(recordings: usize) -> String {
    match recordings {
        0 => QUESTION.to_string(),
        1 => format!("{QUESTION} 1 tour recording kept only for this is deleted too."),
        n => format!("{QUESTION} {n} tour recordings kept only for this are deleted too."),
    }
}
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

/// Delete every clean copy in `dir` on a thread of its own, and draw again when done. A tour's
/// project kept only for its stamped upload is removed by the saved recordings' own removal.
pub fn delete_in_background(dir: &Path, ctx: egui::Context) -> Receiver<Deleted> {
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        let root = crate::project::Store::default_root();
        let store = root.clone().map(crate::project::Store::at);
        let remove = |project: &Path| match &store {
            Some(s) => s.remove_project(project).is_ok(),
            None => false,
        };
        let said = Originals::at(dir).delete_all(root.as_deref(), &remove);
        let _ = tx.send(said);
        ctx.request_repaint();
    });
    rx
}

/// Draw the section; `delete` starts a confirmed delete.
pub fn section(ui: &mut egui::Ui, clean: &mut CleanCopies, delete: &mut dyn FnMut(&Path) -> Receiver<Deleted>) {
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
            ui.add(egui::Label::new(RichText::new(question(usage.recordings)).color(theme::DANGER_TEXT)).wrap());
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
        assert_eq!(size_line(Usage { bytes: 2_621_440, count: 1, recordings: 0 }), "1 clean copy takes 2.5 MB.");
        assert_eq!(size_line(Usage { bytes: 3 * 1_048_576, count: 4, recordings: 0 }), "4 clean copies take 3.0 MB.");
    }

    #[test]
    fn it_reads_on_opening_and_after_a_delete_and_never_while_drawing() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        let mut reads = 0;
        c.refresh(1, true, &mut |_| {
            reads += 1;
            ready(Usage { bytes: 10, count: 2, recordings: 0 })
        });
        assert_eq!(reads, 1);
        c.refresh(1, false, &mut |_| unreachable!("no second read while one is back and nothing changed"));
        assert_eq!(c.usage(), Some(Usage { bytes: 10, count: 2, recordings: 0 }));
        c.refresh(1, false, &mut |_| unreachable!());
        // A project saved meanwhile: read again.
        c.refresh(2, false, &mut |_| ready(Usage { bytes: 12, count: 3, recordings: 0 }));
        c.refresh(2, false, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage { bytes: 12, count: 3, recordings: 0 }));
    }

    #[test]
    fn a_delete_needs_its_question_answered() {
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 2, recordings: 0 }));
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
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 10, count: 1, recordings: 0 }));
        c.refresh(1, false, &mut |_| unreachable!());
        c.ask();
        c.confirm(&mut |_| ready(Err(originals::NOT_ALL_DELETED.to_string())));
        c.refresh(1, false, &mut |_| ready(Usage { bytes: 10, count: 1, recordings: 0 }));
        assert_eq!(c.note.as_deref(), Some(originals::NOT_ALL_DELETED));
    }

    #[test]
    fn the_question_counts_the_recordings_that_go_with_them() {
        assert_eq!(question(0), QUESTION);
        assert_eq!(question(1), format!("{QUESTION} 1 tour recording kept only for this is deleted too."));
        assert_eq!(question(3), format!("{QUESTION} 3 tour recordings kept only for this are deleted too."));
        // Never "0 clean copies take" anything.
        assert_eq!(size_line(Usage { bytes: 500, count: 0, recordings: 0 }), NONE_KEPT);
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
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| section(ui, c, &mut |_| unreachable!()));
                out.textures_delta.clear();
                all.clear();
                out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
            }
            all.join(" | ")
        };
        let mut c = CleanCopies::at(Some(PathBuf::from("C:/o")));
        c.refresh(1, true, &mut |_| ready(Usage { bytes: 3 * 1_048_576, count: 3, recordings: 1 }));
        c.refresh(1, false, &mut |_| unreachable!());
        let page = drawn(&mut c);
        for want in [HEADING, "3 clean copies take 3.0 MB.", DELETE] {
            assert!(page.contains(want), "{want} in {page}");
        }
        c.ask();
        let page = drawn(&mut c);
        assert!(page.contains("1 tour recording kept only for this is deleted too."), "{page}");
        assert!(page.contains(KEEP_THEM));
        // Nothing kept: nothing drawn.
        let mut none = CleanCopies::at(None);
        none.refresh(1, true, &mut |_| unreachable!());
        assert_eq!(drawn(&mut none), "");
    }

    #[test]
    fn a_user_without_a_data_folder_has_none() {
        let mut c = CleanCopies::at(None);
        c.refresh(1, true, &mut |_| unreachable!());
        assert_eq!(c.usage(), Some(Usage::default()));
    }
}
