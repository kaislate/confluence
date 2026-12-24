//! The system's own file dialog, on a thread of its own: it blocks until it is
//! closed, and the window must keep drawing meters meanwhile.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use eframe::egui;

/// What is being asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Audio files, any number.
    Clips,
    /// One picture.
    Image,
    Folder,
}

/// At most one dialog at a time.
#[derive(Default)]
pub struct FileDialog {
    open: Option<(Ask, Receiver<Vec<PathBuf>>)>,
}

impl FileDialog {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Opens the dialog; its answer comes from [`take_files`](Self::take_files).
    pub fn open(&mut self, ask: Ask, ctx: &egui::Context) {
        if self.is_open() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("confluence-file-dialog".into()).spawn(move || {
            let dialog = rfd::FileDialog::new();
            let files = match ask {
                Ask::Clips => dialog
                    .set_title("Add sounds")
                    .add_filter("Audio", &["wav", "mp3", "ogg", "flac", "m4a", "aac"])
                    .add_filter("All files", &["*"])
                    .pick_files()
                    .unwrap_or_default(),
                Ask::Image => dialog
                    .set_title("Choose an image")
                    .add_filter("PNG image", &["png"])
                    .pick_file()
                    .into_iter()
                    .collect(),
                Ask::Folder => {
                    dialog.set_title("Folders of music projects").pick_folders().unwrap_or_default()
                }
            };
            let _ = tx.send(files);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.open = Some((ask, rx));
        }
    }

    /// The files chosen, once, when the dialog has closed with some.
    pub fn take_files(&mut self) -> Option<(Ask, Vec<PathBuf>)> {
        let (ask, rx) = self.open.as_ref()?;
        let ask = *ask;
        match rx.try_recv() {
            Ok(files) => {
                self.open = None;
                (!files.is_empty()).then_some((ask, files))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.open = None;
                None
            }
        }
    }
}
