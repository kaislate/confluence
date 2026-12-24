//! The plugin library: choose which plugins are scanned and offered, on a
//! wall of glass, by a search, or one card at a time.
//!
//! For a plugin browser: [`kept`] and [`shelves`] are the plugins to offer
//! and the filters over them, [`Query`] a search over them, [`kind_of`],
//! [`MakerColors`] and [`picture`] what to show of each. The library itself
//! is [`LibraryUi::library`].

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use confluence_api::{Command, FileScan, Keep, Library, LibraryPlugin, LibraryStatus, NewPlugins, Response};
use eframe::egui::{
    self, Align, Align2, Color32, Id, Key, Layout, Modifiers, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo, WidgetType,
};

use crate::commands::Edit;
use crate::gear::lit;
use crate::gear::motion::Motion;
use crate::gear::paint::{self, alpha};
use crate::gear::skins::{GearSkin, OLED_CYAN};

mod deck;
mod layout;
mod model;
mod parts;
mod sheets;
mod wall;

pub use model::{
    ago, groups, kept, kind_by_name, kind_of, monogram, shelves, size_text, Chip, Group, Grouping, Kind, MakerColors,
    Query, Shelf, ShelfKind,
};
pub use parts::{picture, sign};
use wall::{Event, WallView};

/// The library is asked for again at most this often while it changes.
const ASK_EVERY: Duration = Duration::from_millis(300);
/// An answer that never came is not waited for longer than this.
const ASK_TIMEOUT: Duration = Duration::from_secs(5);
const UNDO: usize = 200;
const SEARCH: &str = "library-search";

/// A plugin as a screen reader says it: "Pro-R by FabFilter, kept".
pub fn spoken(p: &LibraryPlugin) -> String {
    let maker = if p.maker.is_empty() { String::new() } else { format!(" by {}", p.maker) };
    let keep = match p.keep {
        Keep::Kept => "kept",
        Keep::Resting => "resting",
        Keep::Undecided => "new",
    };
    format!("{}{maker}, {keep}", p.name)
}

fn open_id() -> Id {
    Id::new("open-plugin-library")
}

/// Asks the window to show the plugin library, from any screen.
pub fn ask_open(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(open_id(), true));
    ctx.request_repaint();
}

/// Whether it was asked for since last looked.
pub fn asked_open(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(open_id())).unwrap_or(false)
}

pub enum Action {
    Send(Edit),
    /// Back to the screen it was opened from.
    Close,
    Say(String),
}

/// One change of many plugins, by path: (path, before, after).
type Step = Vec<(String, Keep, Keep)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sheet {
    Options,
    Learn,
    Failed,
    Photos,
}

#[derive(Default)]
pub struct LibraryUi {
    lib: Option<Library>,
    asked: Option<Instant>,
    /// When the last answer came.
    heard: Option<Instant>,
    /// Choices the engine has not answered, and how many commands they are in.
    unanswered: HashMap<String, Keep>,
    outstanding: usize,
    wall: WallView,
    by: Grouping,
    chip: Chip,
    query: String,
    /// What the chip and the search find together; `None`: all is shown.
    found: Option<Vec<bool>>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    deck: Option<deck::Deck>,
    sheet: Option<Sheet>,
    learn: sheets::Learn,
    /// The name being typed for a new shelf.
    naming: Option<String>,
    focus: Option<Id>,
    /// Asked to keep only what this chip holds.
    only: Option<Chip>,
}

/// The engine photographs the plugins in `paths`, or with none all that have
/// no photo yet.
fn take_photos(paths: Vec<String>) -> Action {
    Action::Send(Edit::Library(Command::TakePhotos { paths }))
}

fn can_photograph(p: &LibraryPlugin) -> bool {
    p.keep == Keep::Kept && matches!(p.scan, FileScan::Done(_))
}

/// How many kept plugins have no photo, and were not tried in vain.
fn photos_missing(lib: &Library) -> usize {
    lib.plugins.iter().flat_map(|p| p.without_photo()).filter(|p| p.missed.is_none()).count()
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl LibraryUi {
    /// The library as last heard, with the choices made here since.
    pub fn library(&self) -> Option<&Library> {
        self.lib.as_ref()
    }

    /// Stars were given or taken elsewhere: shown before the engine answers.
    pub fn starred(&mut self, paths: &[String], on: bool) {
        for p in self.lib.iter_mut().flat_map(|l| &mut l.plugins).filter(|p| paths.contains(&p.path)) {
            p.star = on;
        }
    }

    /// Another engine, or the same one restarted: everything is asked again.
    pub fn forget_answers(&mut self) {
        (self.asked, self.heard, self.outstanding) = (None, None, 0);
        self.unanswered.clear();
        if let Some(l) = &mut self.lib {
            l.revision = 0;
        }
    }

    /// Whether to ask for the library now, given the engine's `revision`; and
    /// if not yet, when to look again.
    pub fn wants(&mut self, revision: u64, now: Instant) -> Result<(), Option<Duration>> {
        if self.lib.as_ref().is_some_and(|l| l.revision == revision) {
            return Err(None);
        }
        let since = |t: Option<Instant>, d: Duration| t.and_then(|t| d.checked_sub(now.saturating_duration_since(t)));
        if let Some(left) = since(self.asked, ASK_TIMEOUT).or(since(self.heard, ASK_EVERY)) {
            return Err(Some(left.max(Duration::from_millis(20))));
        }
        self.asked = Some(now);
        Ok(())
    }

    /// The engine's answer to a question of the library's.
    pub fn reply(&mut self, response: Response, now: Instant, motion: &Motion) {
        let Response::Library(lib) = response else { return };
        (self.asked, self.heard) = (None, Some(now));
        self.set(*lib, motion);
    }

    /// A command of the library's was answered.
    pub fn answered(&mut self, c: &Command, ok: bool) {
        if matches!(c, Command::GetLibrary) {
            self.asked = None;
        }
        if matches!(c, Command::ChoosePlugins { .. }) {
            self.outstanding = self.outstanding.saturating_sub(1);
        }
        if !ok {
            // What the engine has is the truth: ask for it.
            self.unanswered.clear();
            if let Some(l) = &mut self.lib {
                l.revision = 0;
            }
        }
    }

    /// Takes over `lib` if only its photos are other ones: the wall, and a
    /// stroke being painted on it, stay as they are.
    fn only_photos(&mut self, lib: &mut Library) -> bool {
        let Some(old) = &mut self.lib else { return false };
        let (dir, revision) = (std::mem::take(&mut lib.photos_dir), lib.revision);
        let photos: Vec<_> = lib.plugins.iter_mut().map(|p| std::mem::take(&mut p.photos)).collect();
        old.photos_dir.clear();
        old.revision = revision;
        old.plugins.iter_mut().for_each(|p| p.photos.clear());
        // What the stroke changed so far is not the engine's to know yet.
        let mut painted = Vec::new();
        for i in self.wall.painting() {
            if let (Some(o), Some(p)) = (old.plugins.get(i), lib.plugins.get_mut(i)) {
                painted.push((i, p.keep, p.decided));
                (p.keep, p.decided) = (o.keep, o.decided);
            }
        }
        let same = old == lib;
        if !same {
            for (i, keep, decided) in painted {
                (lib.plugins[i].keep, lib.plugins[i].decided) = (keep, decided);
            }
        }
        let to = if same { old } else { lib };
        to.photos_dir = dir;
        to.plugins.iter_mut().zip(photos).for_each(|(p, photos)| p.photos = photos);
        same
    }

    /// Shows `lib`.
    pub fn set(&mut self, mut lib: Library, motion: &Motion) {
        if self.outstanding == 0 {
            self.unanswered.clear();
        }
        for p in &mut lib.plugins {
            if let Some(keep) = self.unanswered.get(&p.path) {
                (p.keep, p.decided) = (*keep, true);
            }
        }
        if self.only_photos(&mut lib) {
            return;
        }
        let old: HashMap<&str, usize> =
            self.lib.iter().flat_map(|l| l.plugins.iter().enumerate()).map(|(i, p)| (p.path.as_str(), i)).collect();
        let was: Vec<Option<usize>> = lib.plugins.iter().map(|p| old.get(p.path.as_str()).copied()).collect();
        self.wall.build(&lib, self.by, &was, motion);
        if let Chip::Shelf(name) = &self.chip {
            if !lib.shelves.iter().any(|s| &s.name == name) {
                self.chip = Chip::All;
            }
        }
        self.lib = Some(lib);
        self.find(motion);
    }

    /// Clusters the wall by something else.
    pub fn group_by(&mut self, by: Grouping, motion: &Motion) {
        if self.by == by {
            return;
        }
        self.by = by;
        if let Some(lib) = &self.lib {
            let was: Vec<Option<usize>> = (0..lib.plugins.len()).map(Some).collect();
            self.wall.build(lib, by, &was, motion);
        }
        self.find(motion);
    }

    /// Finds what the chip and the search say.
    fn find(&mut self, motion: &Motion) {
        let Some(lib) = &self.lib else { return };
        let q = Query::new(&self.query);
        self.found = (!q.is_empty() || self.chip != Chip::All)
            .then(|| lib.plugins.iter().enumerate().map(|(i, p)| self.chip.holds(lib, i) && q.finds(p)).collect());
        self.wall.show_up(self.found.as_deref(), motion);
    }

    fn matches(&self) -> Vec<usize> {
        let all = self.lib.as_ref().map_or(0, |l| l.plugins.len());
        match &self.found {
            Some(f) => (0..all).filter(|i| f[*i]).collect(),
            None => (0..all).collect(),
        }
    }

    /// Makes `these` `keep`, as one step that can be undone; the light
    /// spreads from plugin `from`.
    fn choose(&mut self, these: &[usize], keep: Keep, from: Option<usize>, motion: &Motion, out: &mut Vec<Action>) {
        let Some(lib) = &self.lib else { return };
        // Those already so are decided now, too.
        let step: Step = these
            .iter()
            .map(|i| &lib.plugins[*i])
            .filter(|p| p.keep != keep || !p.decided)
            .map(|p| (p.path.clone(), p.keep, keep))
            .collect();
        self.apply(&step, from, motion, out);
        self.remember(step);
    }

    fn remember(&mut self, step: Step) {
        if step.iter().any(|(_, a, b)| a != b) {
            self.redo.clear();
            self.undo.push(step);
            if self.undo.len() > UNDO {
                self.undo.remove(0);
            }
        }
    }

    fn apply(&mut self, step: &Step, from: Option<usize>, motion: &Motion, out: &mut Vec<Action>) {
        let Some(lib) = &mut self.lib else { return };
        if step.is_empty() {
            return;
        }
        let to: HashMap<&str, Keep> = step.iter().map(|(p, _, k)| (p.as_str(), *k)).collect();
        let mut changes = Vec::new();
        for (i, p) in lib.plugins.iter_mut().enumerate() {
            if let Some(keep) = to.get(p.path.as_str()) {
                if p.keep != *keep {
                    changes.push((i, *keep));
                }
                (p.keep, p.decided) = (*keep, *keep != Keep::Undecided);
            }
        }
        self.wall.spread(&changes, from, motion);
        self.send(step, out);
    }

    fn send(&mut self, step: &Step, out: &mut Vec<Action>) {
        let choices: Vec<(String, Keep)> = step.iter().map(|(p, _, k)| (p.clone(), *k)).collect();
        self.unanswered.extend(choices.iter().cloned());
        self.outstanding += 1;
        out.push(Action::Send(Edit::Library(Command::ChoosePlugins { choices })));
    }

    fn step_back(&mut self, back: bool, motion: &Motion, out: &mut Vec<Action>) {
        let Some(step) = (if back { &mut self.undo } else { &mut self.redo }).pop() else { return };
        let turned: Step =
            step.iter().map(|(p, a, b)| if back { (p.clone(), *b, *a) } else { (p.clone(), *a, *b) }).collect();
        self.apply(&turned, None, motion, out);
        if back { &mut self.redo } else { &mut self.undo }.push(step);
    }

    /// A group is lit whole, or put out whole when all of it is lit.
    fn flip_group(&mut self, g: usize, from: Option<usize>, motion: &Motion, out: &mut Vec<Action>) {
        let (Some(lib), Some(group)) = (&self.lib, self.wall.groups.get(g)) else { return };
        let these = group.plugins.clone();
        let all = these.iter().all(|i| lib.plugins[*i].keep == Keep::Kept);
        self.choose(&these, if all { Keep::Resting } else { Keep::Kept }, from.or(these.first().copied()), motion, out);
    }

    /// Opens the deck, or goes back to the wall.
    pub fn deal(&mut self, open: bool) {
        self.deck = open.then(deck::Deck::default);
        self.sheet = None;
    }

    pub fn dealing(&self) -> bool {
        self.deck.is_some()
    }

    /// Opens the sheet that reads the user's projects (for tests and pictures).
    pub fn open_learning(&mut self) {
        self.sheet = Some(Sheet::Learn);
    }

    /// Opens the sheet about photos (for tests and pictures).
    pub fn open_photos(&mut self) {
        self.sheet = Some(Sheet::Photos);
    }

    /// Something moves on its own.
    pub fn moving(&self, motion: &Motion) -> bool {
        self.wall.moving(motion.now()) || self.deck.as_ref().is_some_and(deck::Deck::moving)
    }

    /// Where the tile of `name` is on the screen (for tests).
    pub fn tile_of(&self, name: &str) -> Option<Rect> {
        self.wall.rect_of(self.lib.as_ref()?.plugins.iter().position(|p| p.name == name)?)
    }

    fn keys(&mut self, ui: &mut Ui, motion: &Motion, out: &mut Vec<Action>) {
        // Dialogs, the palette and text have the keys first.
        let typing = ui.ctx().memory(|m| m.focused()).is_some();
        let search = ui.ctx().memory(|m| m.has_focus(Id::new(SEARCH)));
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.focus = Some(Id::new(SEARCH));
            return;
        }
        if search || typing {
            return; // the field's own keys are read where it is drawn
        }
        let hit = |m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        let redo = hit(Modifiers::COMMAND, Key::Y) || hit(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        if redo {
            self.step_back(false, motion, out);
        } else if hit(Modifiers::COMMAND, Key::Z) {
            self.step_back(true, motion, out);
        }
        if self.sheet.is_some() {
            if hit(Modifiers::NONE, Key::Escape) {
                self.sheet = None;
            }
            return;
        }
        if self.deck.is_some() {
            return;
        }
        if hit(Modifiers::COMMAND | Modifiers::SHIFT, Key::A) {
            self.choose(&self.matches(), Keep::Resting, self.wall.cursor, motion, out);
        } else if hit(Modifiers::COMMAND, Key::A) {
            self.choose(&self.matches(), Keep::Kept, self.wall.cursor, motion, out);
        }
        for (key, dir) in [
            (Key::ArrowLeft, -Vec2::X),
            (Key::ArrowRight, Vec2::X),
            (Key::ArrowUp, -Vec2::Y),
            (Key::ArrowDown, Vec2::Y),
        ] {
            if hit(Modifiers::NONE, key) {
                self.wall.step(dir, motion);
            }
        }
        let at = self.wall.cursor.or(self.wall.hovered);
        if hit(Modifiers::NONE, Key::Space) {
            if let (Some(i), Some(lib)) = (at, &self.lib) {
                let keep = if lib.plugins[i].keep == Keep::Kept { Keep::Resting } else { Keep::Kept };
                self.choose(&[i], keep, Some(i), motion, out);
            }
        }
        if hit(Modifiers::NONE, Key::M) {
            if let Some(g) = at.and_then(|i| self.wall.group_of(i)) {
                self.flip_group(g, at, motion, out);
            }
        }
        if hit(Modifiers::NONE, Key::S) {
            if let (Some(i), Some(lib)) = (at, &mut self.lib) {
                let p = &mut lib.plugins[i];
                p.star = !p.star;
                out.push(Action::Send(Edit::Library(Command::StarPlugins { paths: vec![p.path.clone()], on: p.star })));
            }
        }
        if hit(Modifiers::NONE, Key::P) {
            if let (Some(i), Some(lib)) = (at, &self.lib) {
                let one = &lib.plugins[i];
                out.push(if can_photograph(one) {
                    take_photos(vec![one.path.clone()])
                } else {
                    Action::Say(format!("Only kept plugins are photographed: {} is not one", one.name))
                });
            }
        }
        if hit(Modifiers::NONE, Key::F) {
            self.wall.fit(motion);
        }
        if hit(Modifiers::NONE, Key::D) {
            self.deal(true);
        }
        if hit(Modifiers::NONE, Key::Slash) {
            self.focus = Some(Id::new(SEARCH));
        }
        for (key, by) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4].into_iter().zip(Grouping::ALL) {
            if hit(Modifiers::NONE, key) {
                self.group_by(by, motion);
            }
        }
        if hit(Modifiers::NONE, Key::Escape) {
            if self.wall.cursor.take().is_some() {
            } else if self.found.is_some() {
                self.query.clear();
                self.chip = Chip::All;
                self.find(motion);
            } else {
                out.push(Action::Close);
            }
        }
    }

    /// Draws the whole screen. `status` is the engine's, `editable`: it
    /// answers; `keys`: nothing over the screen has the keyboard.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        status: &LibraryStatus,
        editable: bool,
        keys: bool,
        s: &GearSkin,
        motion: &mut Motion,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(lib) = &self.lib {
            crate::photos::follow(ui.ctx(), lib);
        }
        let full = ui.max_rect();
        paint::ground(ui.painter(), full, s);
        if !editable {
            ui.disable();
        }
        let small = full.height() < 460.0;
        let (head, chips, foot) = if small { (44.0, 30.0, 30.0) } else { (56.0, 38.0, 46.0) };
        let cut = |a: f32, b: f32| Rect::from_min_max(Pos2::new(full.left(), a), Pos2::new(full.right(), b));
        let head = cut(full.top(), full.top() + head);
        let chips = cut(head.bottom(), head.bottom() + chips);
        let foot = cut(full.bottom() - foot, full.bottom());
        let stage =
            Rect::from_min_max(Pos2::new(full.left() + 8.0, chips.bottom()), Pos2::new(full.right() - 8.0, foot.top()));
        if keys && editable {
            self.keys(ui, motion, &mut out);
        }
        self.showcase(ui, stage, s);
        if self.lib.is_none() {
            let text = if editable { "Looking at your plugin folders\u{2026}" } else { "The engine is not running" };
            let f = paint::font(ui.ctx(), "label-bold", 15.0);
            ui.painter().text(stage.center(), Align2::CENTER_CENTER, text, f, parts::ink(0.8));
        } else if self.lib.as_ref().is_some_and(|l| l.plugins.is_empty()) {
            let f = paint::font(ui.ctx(), "label-bold", 15.0);
            let text = "No CLAP or VST3 plugins in the plugin folders";
            ui.painter().text(stage.center(), Align2::CENTER_CENTER, text, f, parts::ink(0.8));
        } else if self.deck.is_some() {
            self.show_deck(ui, stage, keys && editable && self.sheet.is_none(), s, motion, &mut out);
        } else {
            self.show_wall(ui, stage, s, motion, &mut out);
        }
        self.header(ui, head, status, s, motion, &mut out);
        self.chips(ui, chips, status, s, motion, &mut out);
        self.strip(ui, foot, status, s, motion, &mut out);
        if let Some(sheet) = self.sheet {
            self.show_sheet(ui, stage, sheet, status, s, motion, &mut out);
        }
        out
    }

    /// The dark cabinet everything stands in.
    fn showcase(&self, ui: &Ui, r: Rect, s: &GearSkin) {
        let p = ui.painter();
        let mut b = lit::Batch::new();
        b.recess(r, 14.0, 9.0, lit::Material { rough: 0.35, ..lit::Material::brushed(parts::dark(s)) });
        b.paint(p);
    }

    fn show_wall(&mut self, ui: &mut Ui, r: Rect, s: &GearSkin, motion: &mut Motion, out: &mut Vec<Action>) {
        let Some(mut lib) = self.lib.take() else { return };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(3.0)));
        if self.sheet.is_some() {
            child.disable();
        }
        child.set_clip_rect(r.shrink(3.0).intersect(ui.clip_rect()));
        let events = self.wall.show(&mut child, r.shrink(3.0), &mut lib, self.by, s, motion);
        let asked = self.wall.asked(ui, &lib);
        let group = self.wall.asked_group(ui);
        for e in events {
            match e {
                Event::Painted { keep, was } => {
                    // Already shown: only told to the engine and remembered.
                    let step: Step = was.iter().map(|(i, k)| (lib.plugins[*i].path.clone(), *k, keep)).collect();
                    self.send(&step, out);
                    self.remember(step);
                }
                Event::Flip(g) => {
                    self.lib = Some(lib);
                    self.flip_group(g, None, motion, out);
                    let Some(l) = self.lib.take() else { return };
                    lib = l;
                }
            }
        }
        self.lib = Some(lib);
        if let (Some(i), Some(lib)) = (asked, &self.lib) {
            let keep = if lib.plugins[i].keep == Keep::Kept { Keep::Resting } else { Keep::Kept };
            self.choose(&[i], keep, Some(i), motion, out);
        }
        if let Some(g) = group {
            self.flip_group(g, None, motion, out);
        }
    }

    fn show_deck(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        keys: bool,
        s: &GearSkin,
        motion: &mut Motion,
        out: &mut Vec<Action>,
    ) {
        let (Some(deck), Some(lib)) = (&mut self.deck, &self.lib) else { return };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        match deck.show(&mut child, r.shrink(3.0), lib, &self.wall.colors, now_secs(), keys, s, motion) {
            Some(deck::Move::Decide(these, keep)) => self.choose(&these, keep, None, motion, out),
            Some(deck::Move::Leave) => self.deal(false),
            Some(deck::Move::Photo(i)) => out.push(take_photos(vec![lib.plugins[i].path.clone()])),
            None => {}
        }
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &mut Motion,
        out: &mut Vec<Action>,
    ) {
        let narrow = r.width() < 960.0;
        let inner = r.shrink2(Vec2::new(12.0, 0.0));
        let mut end = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)));
        end.spacing_mut().item_spacing.x = 6.0;
        if paint::pill_labeled(&mut end, "\u{d7}", "Close the plugin library", s).clicked() {
            out.push(Action::Close);
        }
        let open = self.sheet == Some(Sheet::Options);
        if paint::pill_latched(&mut end, "Options", "Library options", open, s).clicked() {
            self.sheet = if open { None } else { Some(Sheet::Options) };
        }
        let waits = self.lib.as_ref().map_or(0, |l| deck::waiting(l).len());
        let deal = if self.deck.is_some() { "The wall".to_string() } else { format!("Deck {waits}") };
        let says = if self.deck.is_some() {
            "Back to the wall".to_string()
        } else {
            format!("Decide one by one: {waits} to go")
        };
        if paint::pill_lit(&mut end, &deal, &says, self.deck.is_none() && status.undecided > 0, s).clicked() {
            self.deal(self.deck.is_none());
        }
        end.add_space(4.0);
        if self.deck.is_none() {
            for by in Grouping::ALL.into_iter().rev() {
                if paint::pill_lit(
                    &mut end,
                    by.label(),
                    &format!("Group by {}", by.label().to_lowercase()),
                    self.by == by,
                    s,
                )
                .clicked()
                {
                    self.group_by(by, motion);
                }
            }
        }
        let left = Rect::from_min_max(inner.min, Pos2::new(end.min_rect().left() - 12.0, inner.bottom()));
        // The count, or the work under way.
        let title_w = if narrow { 0.0 } else { 146.0 };
        if !narrow {
            paint::etched_text(
                ui.painter(),
                left.left_center(),
                Align2::LEFT_CENTER,
                "PLUGIN LIBRARY",
                s,
                s.ground_ink,
                13.0,
                true,
                0.10,
                0.95,
            );
        }
        let oled_w = if narrow { (left.width() * 0.42).min(190.0) } else { (left.width() * 0.40).clamp(180.0, 330.0) };
        let h = if r.height() < 50.0 { 30.0 } else { 36.0 };
        let oled = Rect::from_min_size(Pos2::new(left.left() + title_w, r.center().y - h / 2.0), Vec2::new(oled_w, h));
        self.readout(ui, oled, status, s);
        let well =
            Rect::from_min_max(Pos2::new(oled.right() + 12.0, oled.top()), Pos2::new(left.right(), oled.bottom()));
        if well.width() > 60.0 {
            self.search(ui, well, s, motion, out);
        }
    }

    fn readout(&self, ui: &mut Ui, r: Rect, status: &LibraryStatus, s: &GearSkin) {
        let work =
            status.scanning.as_ref().map(|w| ("Scanning", w)).or(status.learning.as_ref().map(|w| ("Reading", w)));
        let work = work.or(status.photographing.as_ref().map(|w| ("Photographing", w)));
        let kept = self
            .lib
            .as_ref()
            .map_or(status.kept as usize, |l| l.plugins.iter().filter(|p| p.keep == Keep::Kept).count());
        let all =
            self.lib.as_ref().map_or((status.kept + status.resting + status.undecided) as usize, |l| l.plugins.len());
        let text = match work {
            Some((what, w)) if r.width() < 150.0 => {
                format!("{what} {}/{}", (w.done + 1).min(w.total.max(1)), w.total)
            }
            Some((_, w)) if r.width() < 200.0 => format!("{}/{} {}", (w.done + 1).min(w.total.max(1)), w.total, w.name),
            Some((what, w)) => format!("{what} {} of {} \u{b7} {}", (w.done + 1).min(w.total.max(1)), w.total, w.name),
            None => format!("{kept} of {all} kept"),
        };
        let resp = ui.interact(r, Id::new("library-readout"), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &text));
        paint::oled_line(ui.painter(), r, s, &text.to_uppercase(), 16.0, s.oled);
        let share = match work {
            Some((_, w)) => w.done as f32 / w.total.max(1) as f32,
            None => kept as f32 / all.max(1) as f32,
        };
        let bar = Rect::from_min_max(
            Pos2::new(r.left() + 7.0, r.bottom() - 5.0),
            Pos2::new(r.right() - 7.0, r.bottom() - 3.0),
        );
        let c = if work.is_some() { crate::gear::skins::AMBER } else { s.oled };
        ui.painter().rect_filled(bar, 1.0, alpha(c, 0.18));
        ui.painter().rect_filled(
            Rect::from_min_size(bar.min, Vec2::new(bar.width() * share, bar.height())),
            1.0,
            alpha(c, 0.9),
        );
        if let (None, Some(l)) = (work, &self.lib) {
            if l.unchanged > 0 {
                let many = |n: u32| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
                let time = Duration::from_millis(l.saved_ms).as_secs();
                let time = if time >= 90 { format!("{} minutes", time / 60) } else { format!("{time} seconds") };
                resp.on_hover_text(format!(
                    "{} had not changed and were not scanned again: about {time} saved.",
                    many(l.unchanged)
                ));
            }
        }
    }

    fn search(&mut self, ui: &mut Ui, r: Rect, s: &GearSkin, motion: &Motion, out: &mut Vec<Action>) {
        let id = Id::new(SEARCH);
        let mut done = None;
        if ui.ctx().memory(|m| m.has_focus(id)) {
            let (keep, rest, esc) = ui.input_mut(|i| {
                let rest = i.consume_key(Modifiers::SHIFT, Key::Enter);
                (i.consume_key(Modifiers::NONE, Key::Enter), rest, i.consume_key(Modifiers::NONE, Key::Escape))
            });
            done = keep.then_some(Keep::Kept).or(rest.then_some(Keep::Resting));
            if esc {
                if self.query.is_empty() {
                    ui.ctx().memory_mut(|m| m.surrender_focus(id));
                } else {
                    self.query.clear();
                    self.find(motion);
                }
            }
        }
        paint::oled_well(ui.painter(), r, s);
        let mut field = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(10.0, 5.0))));
        let font = paint::font(ui.ctx(), "oled", 18.0);
        let before = self.query.clone();
        if self.query.is_empty() {
            let at = Pos2::new(r.left() + 10.0, r.center().y);
            ui.painter().text(at, Align2::LEFT_CENTER, "/ reverb -mono", font.clone(), alpha(OLED_CYAN, 0.5));
        }
        let text = field.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .frame(egui::Frame::NONE)
                .font(font)
                .text_color(OLED_CYAN)
                .desired_width(f32::INFINITY),
        );
        text.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Search the plugin library"));
        if self.focus == Some(id) {
            self.focus = None;
            text.request_focus();
        }
        if self.query != before {
            self.find(motion);
        }
        if let Some(keep) = done.filter(|_| self.found.is_some()) {
            let these = self.matches();
            self.choose(&these, keep, None, motion, out);
        }
    }

    fn chips(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &Motion,
        out: &mut Vec<Action>,
    ) {
        let Some(lib) = &self.lib else { return };
        let count = |c: &Chip| (0..lib.plugins.len()).filter(|i| c.holds(lib, *i)).count();
        let mut all: Vec<(Chip, usize)> = vec![(Chip::All, lib.plugins.len())];
        for c in [Chip::Kept, Chip::Resting, Chip::New, Chip::Failed, Chip::Starred, Chip::InUse, Chip::Instruments] {
            let n = count(&c);
            if n > 0 || self.chip == c {
                all.push((c, n));
            }
        }
        let own: Vec<(Chip, usize)> =
            lib.shelves.iter().map(|s| (Chip::Shelf(s.name.clone()), s.plugins.len())).collect();
        let inner = r.shrink2(Vec2::new(12.0, 0.0));
        let mut chosen = None;
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        egui::ScrollArea::horizontal()
            .id_salt("library-chips")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut row, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), r.height()),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (c, n) in all {
                            if paint::pill_lit(
                                ui,
                                &format!("{}  {n}", c.label()),
                                &format!("Show {}: {n}", c.label().to_lowercase()),
                                self.chip == c,
                                s,
                            )
                            .clicked()
                            {
                                chosen = Some(c);
                            }
                        }
                        ui.add_space(10.0);
                        paint::etched_text(
                            ui.painter(),
                            ui.cursor().left_center(),
                            Align2::LEFT_CENTER,
                            "SHELVES",
                            s,
                            s.ground_ink,
                            10.0,
                            true,
                            0.14,
                            0.7,
                        );
                        ui.add_space(56.0);
                        for (c, n) in own {
                            if paint::pill_lit(
                                ui,
                                &format!("{}  {n}", c.label()),
                                &format!("Shelf {}: {n}", c.label()),
                                self.chip == c,
                                s,
                            )
                            .clicked()
                            {
                                chosen = Some(c);
                            }
                        }
                        self.shelf_tools(ui, s, out);
                        if status.failed > 0 {
                            ui.add_space(10.0);
                            let red = Color32::from_rgb(0xff, 0x3b, 0x3b);
                            if paint::pill_tinted(
                                ui,
                                &format!("{} would not load\u{2026}", status.failed),
                                "Show plugins that would not load",
                                red,
                                s,
                            )
                            .clicked()
                            {
                                self.sheet = Some(Sheet::Failed);
                            }
                        }
                    },
                );
            });
        if let Some(c) = chosen {
            self.chip = if self.chip == c { Chip::All } else { c };
            self.find(motion);
        }
    }

    /// Making, using, changing and deleting shelves.
    fn shelf_tools(&mut self, ui: &mut Ui, s: &GearSkin, out: &mut Vec<Action>) {
        let send = |c: Command| Action::Send(Edit::Library(c));
        let paths = |ui: &LibraryUi| -> Vec<String> {
            let Some(lib) = &ui.lib else { return Vec::new() };
            // What is found, or without a search what is kept.
            let these = ui.matches().into_iter().map(|i| &lib.plugins[i]);
            these.filter(|p| ui.found.is_some() || p.keep == Keep::Kept).map(|p| p.path.clone()).collect()
        };
        match &mut self.naming {
            Some(name) => {
                let edit = ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text("Shelf name")
                        .desired_width(120.0)
                        .char_limit(confluence_api::MAX_SHELF_NAME),
                );
                edit.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Name of the new shelf"));
                if self.focus == Some(Id::new("shelf-name")) {
                    self.focus = None;
                    edit.request_focus();
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let esc = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
                let name = name.trim().to_string();
                if (paint::pill_labeled(ui, "Save", "Save the shelf", s).clicked() || enter) && !name.is_empty() {
                    out.push(send(Command::PutShelf { name: name.clone(), paths: paths(self) }));
                    out.push(Action::Say(format!("Saved shelf {name}")));
                    self.naming = None;
                } else if esc || paint::pill_labeled(ui, "\u{d7}", "No new shelf", s).clicked() {
                    self.naming = None;
                }
            }
            None => {
                let what = if self.found.is_some() { "these" } else { "what is kept" };
                if paint::pill_labeled(ui, "+ Shelf", &format!("New shelf of {what}"), s).clicked() {
                    self.naming = Some(String::new());
                    self.focus = Some(Id::new("shelf-name"));
                }
            }
        }
        if let Chip::Shelf(name) = self.chip.clone() {
            if paint::pill_labeled(ui, "Keep only these", &format!("Keep only shelf {name}"), s).clicked() {
                self.sheet = None;
                self.only = Some(Chip::Shelf(name.clone()));
            }
            if paint::pill_labeled(ui, "Delete shelf", &format!("Delete shelf {name}"), s).clicked() {
                out.push(send(Command::DeleteShelf { name }));
            }
        }
    }

    /// Keeps `these` and rests every other, as one step.
    fn keep_only(&mut self, these: impl Fn(&Library, usize) -> bool, motion: &Motion, out: &mut Vec<Action>) {
        let Some(lib) = &self.lib else { return };
        let to = |i: usize| if these(lib, i) { Keep::Kept } else { Keep::Resting };
        let step: Step = (0..lib.plugins.len())
            .map(|i| (&lib.plugins[i], to(i)))
            .filter(|(p, k)| p.keep != *k || !p.decided)
            .map(|(p, k)| (p.path.clone(), p.keep, k))
            .collect();
        self.apply(&step, None, motion, out);
        self.remember(step);
    }

    /// The bottom line: the plugin under the pointer, or what a search found.
    #[allow(clippy::too_many_arguments)]
    fn strip(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        status: &LibraryStatus,
        s: &GearSkin,
        motion: &Motion,
        out: &mut Vec<Action>,
    ) {
        let Some(lib) = &self.lib else { return };
        let ctx = ui.ctx().clone();
        let inner = r.shrink2(Vec2::new(14.0, 0.0));
        let ink = |k: f32| s.text(s.ground_ink, k);
        let (bold, plain) = (paint::font(&ctx, "label-bold", 13.0), paint::font(&ctx, "label", 12.5));
        let mut end = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)));
        end.spacing_mut().item_spacing.x = 6.0;
        let mut found = None;
        if self.found.is_some() && self.deck.is_none() {
            let n = self.matches().len();
            if paint::pill_labeled(&mut end, "Rest them", &format!("Rest the {n} found"), s).clicked() {
                found = Some(Keep::Resting);
            }
            if paint::pill_labeled(&mut end, "Keep them", &format!("Keep the {n} found"), s).clicked() {
                found = Some(Keep::Kept);
            }
            let g = end.painter().layout_no_wrap(format!("{n} found"), bold.clone(), ink(1.0));
            let (at, l) = end.allocate_exact_size(g.size(), Sense::hover());
            l.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{n} found")));
            end.painter().galley(at.min, g, ink(1.0));
        }
        // The way to the photos, while there is something to do about them.
        let missing = photos_missing(lib);
        if let Some(w) = &status.photographing {
            let text = format!("Photos {} of {}\u{2026}", (w.done + 1).min(w.total), w.total);
            if paint::pill_lit(&mut end, &text, "Photos are being taken: show them", true, s).clicked() {
                self.sheet = Some(Sheet::Photos);
            }
        } else if missing > 0 && self.found.is_none() {
            let text = format!("Take photos\u{2026}  {missing}");
            if paint::pill_labeled(&mut end, &text, &format!("Take photos of {missing} plugins"), s).clicked() {
                self.sheet = Some(Sheet::Photos);
            }
        }
        let shown = if self.deck.is_some() { None } else { self.wall.hovered.or(self.wall.cursor) };
        let p = ui.painter();
        let room = end.min_rect().left() - inner.left() - 14.0;
        match shown {
            Some(i) => {
                let one = &lib.plugins[i];
                let c = self.wall.colors.of(&one.maker);
                let face = Rect::from_center_size(Pos2::new(inner.left() + 11.0, r.center().y), Vec2::splat(22.0));
                let mut b = lit::Batch::new();
                let letters = parts::badge(&mut b, face, &one.maker, c, 1.0);
                b.paint(p);
                letters(p);
                let name = paint::truncated(
                    p,
                    Pos2::new(face.right() + 9.0, r.center().y),
                    Align2::LEFT_CENTER,
                    &one.name,
                    bold,
                    ink(1.0),
                    room * 0.4,
                );
                let mut facts = vec![
                    one.maker.clone(),
                    kind_of(one).label().into(),
                    format!("{} {}", one.format.label(), one.version).trim().into(),
                ];
                match &one.scan {
                    FileScan::Failed(why) if one.keep == Keep::Kept => {
                        facts.insert(0, format!("Would not load: {why}"))
                    }
                    FileScan::Done(n) if *n > 1 => facts.push(format!("{n} plugins")),
                    _ => {}
                }
                if !one.in_use.is_empty() {
                    facts.insert(0, format!("In use: {}", one.in_use.join(", ")));
                }
                if one.projects > 0 {
                    facts.push(format!(
                        "in {} of your projects, last {}",
                        one.projects,
                        ago(one.last_used, now_secs())
                    ));
                }
                facts.push(size_text(one.bytes));
                facts.retain(|f| !f.is_empty());
                let from = name.right() + 12.0;
                paint::truncated(
                    p,
                    Pos2::new(from, r.center().y),
                    Align2::LEFT_CENTER,
                    &facts.join("  \u{b7}  "),
                    plain,
                    ink(0.78),
                    inner.left() + room - from,
                );
            }
            None => {
                let text = if self.deck.is_some() {
                    "Drag the card, or use the arrow keys. Ctrl+Z takes a decision back."
                } else {
                    "Drag to light, right-drag to put out. Wheel moves, Ctrl+wheel zooms, F shows all, / searches, D deals, P takes a photo."
                };
                paint::truncated(
                    p,
                    Pos2::new(inner.left(), r.center().y),
                    Align2::LEFT_CENTER,
                    text,
                    plain,
                    ink(0.7),
                    room,
                );
            }
        }
        if let Some(keep) = found {
            let these = self.matches();
            self.choose(&these, keep, None, motion, out);
        }
        if let Some(c) = self.only.take() {
            self.keep_only(|lib, i| c.holds(lib, i), motion, out);
            self.chip = Chip::All;
            self.find(motion);
        }
    }

    /// Everything waits for a decision again.
    fn start_over(&mut self, motion: &Motion, out: &mut Vec<Action>) {
        let all: Vec<usize> = (0..self.lib.as_ref().map_or(0, |l| l.plugins.len())).collect();
        self.choose(&all, Keep::Undecided, None, motion, out);
    }

    fn set_policy(&mut self, policy: NewPlugins, out: &mut Vec<Action>) {
        if let Some(l) = &mut self.lib {
            l.new_plugins = policy;
        }
        out.push(Action::Send(Edit::Library(Command::SetNewPlugins { policy })));
    }
}
