//! What slides over the wall: options, reading the user's projects, and the
//! plugins that would not load.

use confluence_api::{Command, FileScan, Keep, LibraryStatus, LibraryWork, NewPlugins, PluginPhoto};
use eframe::egui::{self, Align2, Id, Pos2, Rect, RichText, Sense, Ui, Vec2, WidgetInfo, WidgetType};

use super::{ago, now_secs, Action, LibraryUi, Sheet};
use crate::commands::Edit;
use crate::file_dialog::{Ask, FileDialog};
use crate::gear::motion::{Curve, Motion, ENTER};
use crate::gear::paint::{self, alpha};
use crate::gear::skins::{GearSkin, AMBER};

#[derive(Default)]
pub struct Learn {
    folders: Vec<String>,
    typed: String,
    /// The folders read last time were filled in.
    filled: bool,
    dialog: FileDialog,
}

fn send(c: Command) -> Action {
    Action::Send(Edit::Library(c))
}

/// How far some work is, on a small screen.
fn progress(ui: &mut Ui, w: &LibraryWork, what: &str, s: &GearSkin) {
    // The one in hand, counted as the readout counts it.
    let at = (w.done + 1).min(w.total);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{what} {at} of {}", w.total)));
    let text = format!("{at} OF {}  {}", w.total, w.name.to_uppercase());
    paint::oled_line(ui.painter(), r, s, &text, 16.0, AMBER);
    let bar = Rect::from_min_size(
        Pos2::new(r.left() + 6.0, r.bottom() - 5.0),
        Vec2::new((r.width() - 12.0) * w.done as f32 / w.total.max(1) as f32, 2.0),
    );
    ui.painter().rect_filled(bar, 1.0, alpha(AMBER, 0.9));
}

impl LibraryUi {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_sheet(
        &mut self,
        ui: &mut Ui,
        stage: Rect,
        sheet: Sheet,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &mut Motion,
        out: &mut Vec<Action>,
    ) {
        // A press beside it closes it.
        let away = ui.interact(stage, Id::new("library-sheet-away"), Sense::click());
        ui.painter().rect_filled(stage, 14.0, egui::Color32::from_black_alpha(110));
        let w = (stage.width() - 16.0).min(440.0);
        let slide = motion.tween_from(Id::new(("library-sheet", sheet as u8)), 0.0, 1.0, Curve::Enter, ENTER);
        let r = Rect::from_min_max(
            Pos2::new(stage.right() - 8.0 - w, stage.top() + 8.0),
            Pos2::new(stage.right() - 8.0, stage.bottom() - 8.0),
        );
        let r = r.translate(Vec2::new((1.0 - slide) * 60.0, 0.0));
        ui.interact(r, Id::new("library-sheet"), Sense::click());
        paint::floating(ui.painter(), r, s, 14);
        let (title, sub) = match sheet {
            Sheet::Options => ("Library options", "What is kept, and what becomes of new plugins."),
            Sheet::Learn => ("Learn from my projects", "Read here, on this computer, and never changed."),
            Sheet::Photos => ("Photos of your plugins", "Each is known by its own face."),
            Sheet::Failed => ("Would not load", "Kept plugins that failed their scan."),
        };
        let p = ui.painter();
        p.text(
            r.min + Vec2::new(18.0, 24.0),
            Align2::LEFT_CENTER,
            title,
            paint::font(ui.ctx(), "label-bold", 17.0),
            s.text(s.ink, 1.0),
        );
        p.text(
            r.min + Vec2::new(18.0, 44.0),
            Align2::LEFT_CENTER,
            sub,
            paint::font(ui.ctx(), "label", 12.5),
            s.text(s.ink, 0.72),
        );
        let close = Rect::from_min_size(Pos2::new(r.right() - 74.0, r.top() + 14.0), Vec2::new(60.0, 26.0));
        let done = ui
            .scope_builder(egui::UiBuilder::new().max_rect(close), |ui| {
                paint::pill_labeled(ui, "Done", "Close this sheet", s)
            })
            .inner
            .clicked();
        let body = Rect::from_min_max(Pos2::new(r.left() + 18.0, r.top() + 62.0), r.max - Vec2::new(14.0, 12.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
        child.set_clip_rect(body.expand2(Vec2::new(6.0, 0.0)).intersect(ui.clip_rect()));
        child.visuals_mut().override_text_color = Some(s.text(s.ink, 0.92));
        egui::ScrollArea::vertical().id_salt(("library-sheet-body", sheet as u8)).show(&mut child, |ui| {
            ui.set_width(body.width() - 8.0);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 9.0);
            match sheet {
                Sheet::Options => self.options(ui, status, s, motion, out),
                Sheet::Photos => self.photos(ui, status, s, true, out),
                Sheet::Learn => self.learn_sheet(ui, status, s, motion, out),
                Sheet::Failed => self.failed_sheet(ui, s, motion, out),
            }
        });
        if (done || away.clicked()) && self.sheet == Some(sheet) {
            self.sheet = None;
        }
    }

    /// Taking photos: what it means, how far it is, and with `all` who has none.
    fn photos(&mut self, ui: &mut Ui, status: &LibraryStatus, s: &GearSkin, all: bool, out: &mut Vec<Action>) {
        let Some(lib) = &self.lib else { return };
        let font = paint::font(ui.ctx(), "label", 12.5);
        let small = |t: String| RichText::new(t).font(font.clone()).color(s.text(s.ink, 0.75));
        let one = |f: &dyn Fn(&&PluginPhoto) -> bool| {
            lib.plugins.iter().filter(|p| p.keep == Keep::Kept).flat_map(|p| &p.photos).filter(f).count()
        };
        let (taken, of) = (one(&|p| p.stamp != 0), one(&|_| true));
        ui.label(small(
            "A plugin is photographed when you open its window. To photograph the others, each is opened briefly, out of sight, in a process of its own. One may ask for its licence: it is given up after 20 seconds."
                .into(),
        ));
        ui.label(RichText::new(format!("{taken} of {of} kept plugins have a photo.")));
        if let Some(w) = &status.photographing {
            progress(ui, w, "Photographing", s);
            if paint::pill_labeled(ui, "Stop", "Stop taking photos", s).clicked() {
                out.push(send(Command::StopPhotos));
            }
        } else {
            let left = super::photos_missing(lib);
            ui.add_enabled_ui(left > 0, |ui| {
                let text = if left > 0 { format!("Take photos of {left}") } else { "Take photos".into() };
                if paint::pill_lit(ui, &text, "Take the photos that are missing", left > 0, s).clicked() {
                    out.push(super::take_photos(Vec::new()));
                }
            });
        }
        let kept = lib.plugins.iter().filter(|p| super::can_photograph(p));
        let missed: Vec<(&str, &str, &str)> = kept
            .flat_map(|p| p.without_photo().map(move |f| (p, f)))
            .filter_map(|(p, f)| Some((p.name.as_str(), f.missed.as_deref()?, p.path.as_str())))
            .collect();
        if !all || missed.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} could not be photographed", missed.len())));
            if paint::pill_labeled(ui, "Try them again", "Try all that have no photo again", s).clicked() {
                let mut paths: Vec<String> = missed.iter().map(|m| m.2.to_string()).collect();
                paths.dedup();
                out.push(super::take_photos(paths));
            }
        });
        for (name, why, path) in missed {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new(name).font(paint::font(ui.ctx(), "label-bold", 14.0)));
                if paint::pill_labeled(ui, "Try again", &format!("Photograph {name} again"), s).clicked() {
                    out.push(super::take_photos(vec![path.to_string()]));
                }
            });
            let mut why = why.to_string();
            if let Some(first) = why.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            ui.label(small(format!("{}.", why.trim_end_matches('.'))));
        }
    }

    fn options(
        &mut self,
        ui: &mut Ui,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &mut Motion,
        out: &mut Vec<Action>,
    ) {
        let head = |ui: &mut Ui, text: &str| {
            ui.add_space(4.0);
            ui.label(RichText::new(text).font(paint::font(ui.ctx(), "label-bold", 13.0)));
        };
        let note = |ui: &mut Ui, text: String| {
            ui.label(RichText::new(text).font(paint::font(ui.ctx(), "label", 12.5)).color(s.text(s.ink, 0.75)));
        };
        let Some(lib) = &self.lib else { return };
        let (policy, instruments) =
            (lib.new_plugins, (0..lib.plugins.len()).filter(|i| lib.plugins[*i].instrument).collect::<Vec<_>>());
        let playing = instruments.iter().filter(|i| lib.plugins[**i].keep == Keep::Kept).count();
        head(ui, "When I install a plugin");
        ui.horizontal_wrapped(|ui| {
            let all = [
                (NewPlugins::Ask, "Ask me"),
                (NewPlugins::KeepKnownMakers, "Keep if I keep its maker"),
                (NewPlugins::KeepAll, "Keep it"),
            ];
            for (to, name) in all {
                if paint::pill_lit(ui, name, &format!("New plugins: {}", name.to_lowercase()), policy == to, s)
                    .clicked()
                {
                    self.set_policy(to, out);
                }
            }
        });
        note(ui, "Asked ones wait in the deck, unscanned.".into());
        head(ui, "Instruments");
        note(
            ui,
            format!(
                "{} plugins say they are instruments: a MIDI keyboard plays them, on top of what comes into their bus.",
                instruments.len()
            ),
        );
        ui.add_enabled_ui(playing > 0, |ui| {
            if paint::pill_labeled(ui, &format!("Rest all {playing} instruments"), "Rest all instruments", s).clicked()
            {
                self.choose(&instruments, Keep::Resting, None, motion, out);
                self.sheet = None;
            }
        });
        head(ui, "Photos");
        self.photos(ui, status, s, false, out);
        head(ui, "My projects");
        note(ui, "See which plugins your own music uses, and keep those.".into());
        if paint::pill_labeled(ui, "Learn from my projects\u{2026}", "Learn from my projects", s).clicked() {
            self.sheet = Some(Sheet::Learn);
        }
        head(ui, "Start over");
        note(
            ui,
            "Nothing is kept until you say so. Ctrl+Z takes it back. Plugins in your mix stay where they are.".into(),
        );
        ui.horizontal_wrapped(|ui| {
            if paint::pill_labeled(ui, "Decide from scratch", "Decide from scratch", s).clicked() {
                self.start_over(motion, out);
                self.deal(true);
            }
            if paint::pill_labeled(ui, "Look for new plugins", "Look for new plugins", s).clicked() {
                out.push(send(Command::RescanPlugins { paths: Vec::new() }));
            }
        });
    }

    fn learn_sheet(
        &mut self,
        ui: &mut Ui,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &mut Motion,
        out: &mut Vec<Action>,
    ) {
        let Some(lib) = &self.lib else { return };
        if !self.learn.filled {
            self.learn.filled = true;
            self.learn.folders.clone_from(&lib.learned.folders);
        }
        if let Some((Ask::Folder, files)) = self.learn.dialog.take_files() {
            self.learn.folders.extend(files.into_iter().map(|f| f.display().to_string()));
            self.learn.folders.dedup();
        }
        let (font, ink) = (paint::font(ui.ctx(), "label", 12.5), s.text(s.ink, 0.78));
        let small = |t: &str| RichText::new(t).font(font.clone()).color(ink);
        ui.label(small("Point at the folders your music projects are in. Confluence reads the project files (.als, .rpp, .song, .dawproject, .flp, .cpr and others) to see which plugins they use. Only the counts are remembered."));
        let mut gone = None;
        for (i, f) in self.learn.folders.iter().enumerate() {
            ui.horizontal(|ui| {
                if paint::pill_labeled(ui, "\u{d7}", &format!("Remove folder {f}"), s).clicked() {
                    gone = Some(i);
                }
                ui.add(egui::Label::new(f).truncate());
            });
        }
        if let Some(i) = gone {
            self.learn.folders.remove(i);
        }
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.learn.typed)
                    .hint_text("A folder of projects")
                    .desired_width(ui.available_width() - 150.0),
            );
            edit.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "A folder of projects"));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if paint::pill_labeled(ui, "Add", "Add the folder", s).clicked() || enter {
                let f = self.learn.typed.trim().trim_matches('"').to_string();
                if !f.is_empty() && !self.learn.folders.contains(&f) {
                    self.learn.folders.push(f);
                }
                self.learn.typed.clear();
            }
            if paint::pill_labeled(ui, "Browse\u{2026}", "Browse for a folder", s).clicked() {
                self.learn.dialog.open(Ask::Folder, ui.ctx());
            }
        });
        if let Some(w) = &status.learning {
            progress(ui, w, "Reading", s);
            if paint::pill_labeled(ui, "Stop", "Stop reading", s).clicked() {
                out.push(send(Command::StopLearning));
            }
            return;
        }
        ui.add_enabled_ui(!self.learn.folders.is_empty(), |ui| {
            if paint::pill_lit(ui, "Read them", "Read my projects", !self.learn.folders.is_empty(), s).clicked() {
                out.push(send(Command::LearnFromProjects { folders: self.learn.folders.clone() }));
            }
        });
        let l = &lib.learned;
        if l.at == 0 {
            return;
        }
        ui.add_space(6.0);
        let used = lib.plugins.iter().filter(|p| p.projects > 0).count();
        let read = format!(
            "{} projects read {}. They use {used} of your {} plugins.",
            l.files,
            ago(l.at, now_secs()),
            lib.plugins.len()
        );
        ui.label(RichText::new(read).font(paint::font(ui.ctx(), "label-bold", 14.0)));
        if l.unreadable > 0 {
            ui.label(small(&format!("{} could not be read: damaged, too large, or only in the cloud.", l.unreadable)));
        }
        if used > 0 {
            let name = format!("Keep the {used} you use");
            if paint::pill_lit(ui, &name, &name, true, s).clicked() {
                // What the mix uses now is used, too.
                self.keep_only(|lib, i| lib.plugins[i].projects > 0 || !lib.plugins[i].in_use.is_empty(), motion, out);
                self.sheet = None;
            } else {
                ui.label(small("The others rest: they are not deleted, and Ctrl+Z brings them back."));
            }
        }
    }

    fn failed_sheet(&mut self, ui: &mut Ui, s: &GearSkin, motion: &mut Motion, out: &mut Vec<Action>) {
        let Some(lib) = &self.lib else { return };
        let failed: Vec<(usize, String, String, String)> = lib
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.keep == Keep::Kept)
            .filter_map(|(i, p)| match &p.scan {
                FileScan::Failed(why) => Some((i, p.name.clone(), why.replace(&p.path, "It"), p.path.clone())),
                _ => None,
            })
            .collect();
        if failed.is_empty() {
            ui.label("Every kept plugin loads.");
            return;
        }
        ui.horizontal(|ui| {
            if paint::pill_labeled(ui, "Try all again", "Try all again", s).clicked() {
                out.push(send(Command::RescanPlugins { paths: failed.iter().map(|f| f.3.clone()).collect() }));
            }
            if paint::pill_labeled(ui, "Rest them all", "Rest all that would not load", s).clicked() {
                let these: Vec<usize> = failed.iter().map(|f| f.0).collect();
                self.choose(&these, Keep::Resting, None, motion, out);
            }
        });
        for (i, name, why, path) in failed {
            ui.separator();
            ui.label(RichText::new(&name).font(paint::font(ui.ctx(), "label-bold", 14.0)));
            ui.label(RichText::new(why).font(paint::font(ui.ctx(), "label", 12.5)).color(s.text(s.ink, 0.8)));
            ui.horizontal(|ui| {
                if paint::pill_labeled(ui, "Try again", &format!("Try {name} again"), s).clicked() {
                    out.push(send(Command::RescanPlugins { paths: vec![path.clone()] }));
                }
                if paint::pill_labeled(ui, "Rest it", &format!("Rest {name}"), s).clicked() {
                    self.choose(&[i], Keep::Resting, Some(i), motion, out);
                }
            });
        }
    }
}
