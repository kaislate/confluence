//! The wall: every plugin a pane of glass, lit when it is kept. The pointer
//! paints the choice; the wheel, the middle button and F move the wall.

use std::collections::HashMap;
use std::sync::Arc;

use confluence_api::{FileScan, Keep, Library};
use eframe::egui::{
    self, accesskit, epaint::TextShape, Color32, Galley, Id, Painter, PointerButton, Pos2, Rect, Sense, Stroke, Ui,
    Vec2, WidgetInfo, WidgetType,
};

use super::layout::{self, Tile, Wall};
use super::model::{kind_of, Group, Grouping, MakerColors};
use super::parts::{self, ink, Stand};
use crate::gear::lit::{Batch, Material};
use crate::gear::motion::{Curve, Motion};
use crate::gear::paint::{self, alpha, mix};
use crate::gear::skins::GearSkin;

const FLY: f32 = 0.42;
const REGROUP: f32 = 0.55;
/// How far a wave of light travels in a second, in wall units.
const WAVE_SPEED: f32 = 1500.0;
const WAVE_FOR: f32 = 0.9;
/// The line of a tile that is a name in two rows.
const TWO_ROWS: u8 = 3;
const READING: f32 = 0.92;
const ZOOM_MAX: f32 = 3.0;

/// A value on its way from one place to another on a clock of its own.
#[derive(Clone, Copy, Debug, Default)]
struct Anim {
    from: f32,
    to: f32,
    start: f64,
    secs: f32,
}

impl Anim {
    fn still(v: f32) -> Anim {
        Anim { from: v, to: v, ..Anim::default() }
    }

    fn at(&self, now: f64) -> f32 {
        if self.secs <= 0.0 {
            return self.to;
        }
        let k = ((now - self.start) as f32 / self.secs).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * Curve::Enter.at(k)
    }

    fn go(&mut self, to: f32, now: f64, after: f32, secs: f32) -> f64 {
        if self.to == to {
            return 0.0;
        }
        *self = Anim { from: self.at(now), to, start: now + f64::from(after), secs };
        self.start + f64::from(secs)
    }
}

/// What the wall shows of one plugin.
#[derive(Clone, Debug)]
struct Pane {
    on: Anim,
    waiting: Anim,
    rise: Anim,
    dim: Anim,
    /// Where it flies from when the wall is regrouped, and when it left.
    from: Rect,
    left: f64,
    /// Its tile.
    tile: usize,
}

struct Wave {
    at: Pos2,
    start: f64,
}

#[derive(Clone, Copy, Debug)]
struct Camera {
    /// The wall's point at the view's middle.
    at: Pos2,
    zoom: f32,
}

/// A stroke of the brush.
struct Brush {
    keep: Keep,
    last: Pos2,
    /// What it changed: plugin and how it was.
    done: Vec<(usize, Keep)>,
    /// A press on a lit tile: put out if the pointer never leaves it.
    tap: Option<usize>,
}

/// What the wall wants done.
pub enum Event {
    /// These were changed already, in one stroke; as they were before.
    Painted { keep: Keep, was: Vec<(usize, Keep)> },
    /// A nameplate was pressed.
    Flip(usize),
}

pub struct WallView {
    pub groups: Vec<Group>,
    pub colors: MakerColors,
    wall: Wall,
    sizes: Vec<u8>,
    panes: Vec<Pane>,
    camera: Camera,
    fly: Option<(Camera, Camera, f64)>,
    /// The whole wall is in view because it was asked for.
    whole: bool,
    placed: bool,
    view: Rect,
    stroke: Option<Brush>,
    waves: Vec<Wave>,
    /// Tiles the pointer warmed: they cool down after it.
    warm: HashMap<usize, (f32, f32)>,
    plates: HashMap<usize, f32>,
    /// Something moves until then.
    busy: f64,
    /// Regrouping flies until then: no tile answers the pointer.
    flying: f64,
    galleys: HashMap<(usize, u8, u16, u16), Arc<Galley>>,
    /// Laid out anew only when the font atlas was: then every galley is stale.
    probe: Option<Arc<Galley>>,
    pub cursor: Option<usize>,
    pub hovered: Option<usize>,
}

impl Default for WallView {
    fn default() -> Self {
        WallView {
            groups: Vec::new(),
            colors: MakerColors::default(),
            wall: Wall::default(),
            sizes: Vec::new(),
            panes: Vec::new(),
            camera: Camera { at: Pos2::ZERO, zoom: 1.0 },
            fly: None,
            whole: false,
            placed: false,
            view: Rect::NOTHING,
            stroke: None,
            waves: Vec::new(),
            warm: HashMap::new(),
            plates: HashMap::new(),
            busy: 0.0,
            flying: 0.0,
            galleys: HashMap::new(),
            probe: None,
            cursor: None,
            hovered: None,
        }
    }
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * t, a.max + (b.max - a.max) * t)
}

impl WallView {
    /// Lays the wall out for `lib`. `was` gives each plugin its place in the
    /// library before (`None`: it is new), so panes keep their light and fly
    /// from where they were.
    pub fn build(&mut self, lib: &Library, by: Grouping, was: &[Option<usize>], motion: &Motion) {
        let now = motion.now();
        let first = self.panes.is_empty();
        let old = std::mem::take(&mut self.panes);
        let places: Vec<Rect> = old.iter().map(|o| self.place(o, now)).collect();
        self.groups = super::model::groups(lib, by);
        self.colors = MakerColors::new(lib);
        self.sizes = super::model::sizes(lib);
        self.wall = self.packed();
        self.galleys.clear();
        self.warm.clear();
        self.plates.clear();
        self.stroke = None;
        let mut tile_of = vec![0; lib.plugins.len()];
        for (t, tile) in self.wall.tiles.iter().enumerate() {
            tile_of[tile.plugin] = t;
        }
        let secs = if motion.reduce { 0.0 } else { 0.25 };
        let mut moved = false;
        for (i, p) in lib.plugins.iter().enumerate() {
            let there = self.wall.tiles[tile_of[i]].rect;
            let before = was.get(i).copied().flatten().and_then(|j| old.get(j));
            let on = f32::from(u8::from(p.keep == Keep::Kept));
            let waiting = f32::from(u8::from(p.keep == Keep::Undecided));
            let mut pane = match before {
                Some(o) => Pane { from: there, left: 0.0, tile: tile_of[i], ..o.clone() },
                None => Pane {
                    on: Anim::still(if first { on } else { 0.0 }),
                    waiting: Anim::still(if first { waiting } else { 0.0 }),
                    rise: Anim::still(0.0),
                    dim: Anim::still(0.0),
                    from: there,
                    left: 0.0,
                    tile: tile_of[i],
                },
            };
            if let Some(from) = was.get(i).copied().flatten().and_then(|j| places.get(j).copied()) {
                if from != there {
                    pane.from = from;
                    // They set off one after another, across the wall.
                    pane.left = now + f64::from(there.center().to_vec2().length() / 9000.0).min(0.35);
                    moved = true;
                }
            }
            self.busy = self.busy.max(pane.on.go(on, now, 0.0, secs)).max(pane.waiting.go(waiting, now, 0.0, secs));
            self.panes.push(pane);
        }
        if moved && !motion.reduce {
            self.flying = now + f64::from(REGROUP) + 0.35;
            self.busy = self.busy.max(self.flying);
        } else {
            self.flying = 0.0;
            for p in &mut self.panes {
                p.from = self.wall.tiles[p.tile].rect;
            }
        }
        self.cursor = self.cursor.and_then(|c| was.iter().position(|w| *w == Some(c)));
        self.hovered = None;
    }

    fn packed(&self) -> Wall {
        let view = if self.view.is_positive() { self.view.size() } else { Vec2::new(1200.0, 640.0) };
        // A wall as wide as the window reads downwards; a very large one
        // takes the window's shape instead, or it would be a ribbon.
        let page = (view.x - 24.0).max(200.0) / READING;
        let width =
            if self.sizes.len() > 700 { layout::width_for(&self.groups, &self.sizes, view).max(page) } else { page };
        layout::pack(&self.groups, &self.sizes, width)
    }

    /// Where a pane is now, in wall units: at its tile, or on its way there.
    fn place(&self, p: &Pane, now: f64) -> Rect {
        let Some(tile) = self.wall.tiles.get(p.tile) else { return p.from };
        if now >= self.flying {
            return tile.rect;
        }
        let k = ((now - p.left) as f32 / REGROUP).clamp(0.0, 1.0);
        lerp_rect(p.from, tile.rect, Curve::Enter.at(k))
    }

    /// How much of a tile's lettering is there, 0..1: none while it flies, as
    /// tiles cross over each other.
    fn landed(&self, i: usize, now: f64) -> f32 {
        let p = &self.panes[i];
        let still = now >= self.flying || self.wall.tiles.get(p.tile).is_some_and(|t| t.rect == p.from);
        if still {
            return 1.0;
        }
        (((now - p.left) as f32 / REGROUP - 0.7) / 0.3).clamp(0.0, 1.0)
    }

    /// Shows up what `found` says (`None`: everything is as usual), a wave
    /// running out from the first match.
    pub fn show_up(&mut self, found: Option<&[bool]>, motion: &Motion) {
        let now = motion.now();
        let origin = found.and_then(|f| f.iter().position(|f| *f)).and_then(|i| Some(self.tile(i)?.rect.center()));
        for i in 0..self.panes.len() {
            let is = found.map(|f| f.get(i).copied().unwrap_or(false));
            let at = self.wall.tiles[self.panes[i].tile].rect.center();
            let far = origin.map_or(0.0, |o| (at - o).length());
            let (after, secs) = if motion.reduce { (0.0, 0.0) } else { ((far / 4200.0).min(0.35), 0.24) };
            let p = &mut self.panes[i];
            let a = p.rise.go(f32::from(u8::from(is == Some(true))), now, after, secs);
            let b = p.dim.go(f32::from(u8::from(is == Some(false))), now, after * 0.5, secs);
            self.busy = self.busy.max(a).max(b);
        }
    }

    /// Shows plugin `i` as `keep`, `after` seconds from now.
    fn turn(&mut self, i: usize, keep: Keep, after: f32, motion: &Motion) {
        let Some(p) = self.panes.get_mut(i) else { return };
        let secs = if motion.reduce { 0.0 } else { 0.22 };
        let after = if motion.reduce { 0.0 } else { after };
        let on = p.on.go(f32::from(u8::from(keep == Keep::Kept)), motion.now(), after, secs);
        let waiting = p.waiting.go(f32::from(u8::from(keep == Keep::Undecided)), motion.now(), after, secs);
        self.busy = self.busy.max(on).max(waiting);
    }

    /// Shows `changes` spreading out from plugin `from` with a wave of light.
    pub fn spread(&mut self, changes: &[(usize, Keep)], from: Option<usize>, motion: &Motion) {
        let from = from.or(changes.first().map(|c| c.0));
        let Some(origin) = from.and_then(|i| Some(self.tile(i)?.rect.center())) else { return };
        for (i, keep) in changes {
            let far = self.tile(*i).map_or(0.0, |t| (t.rect.center() - origin).length());
            self.turn(*i, *keep, (far / WAVE_SPEED).min(0.6), motion);
        }
        self.wave(origin, motion);
    }

    fn wave(&mut self, at: Pos2, motion: &Motion) {
        if motion.reduce {
            return;
        }
        if self.waves.len() >= 6 {
            self.waves.remove(0);
        }
        self.waves.push(Wave { at, start: motion.now() });
        self.busy = self.busy.max(motion.now() + f64::from(WAVE_FOR));
    }

    fn tile(&self, plugin: usize) -> Option<&Tile> {
        self.wall.tiles.get(self.panes.get(plugin)?.tile)
    }

    fn color(&self, plugin: usize) -> Option<Color32> {
        Some(self.groups.get(self.tile(plugin)?.plot)?.color)
    }

    fn to_screen(&self, r: Rect) -> Rect {
        let c = self.view.center();
        let at = |q: Pos2| c + (q - self.camera.at) * self.camera.zoom;
        Rect::from_min_max(at(r.min), at(r.max))
    }

    fn to_wall(&self, q: Pos2) -> Pos2 {
        self.camera.at + (q - self.view.center()) / self.camera.zoom
    }

    fn fit_zoom(&self) -> f32 {
        let room = self.view.size() - Vec2::splat(24.0);
        let s = self.wall.size.max(Vec2::splat(1.0));
        (room.x / s.x).min(room.y / s.y).clamp(0.02, 1.4)
    }

    /// The camera kept over the wall; a wall smaller than the view is centred.
    fn held(&self, c: Camera) -> Camera {
        let zoom = c.zoom.clamp(self.fit_zoom().min(READING), ZOOM_MAX);
        let half = self.view.size() / 2.0 / zoom;
        let margin = 14.0 / zoom;
        let one = |at: f32, half: f32, size: f32| {
            if size + 2.0 * margin <= 2.0 * half {
                size / 2.0
            } else {
                at.clamp(half - margin, size + margin - half)
            }
        };
        let size = self.wall.size;
        Camera { at: Pos2::new(one(c.at.x, half.x, size.x), one(c.at.y, half.y, size.y)), zoom }
    }

    /// Where reading begins: the top left, at a size names are read at.
    fn reading(&self) -> Camera {
        let zoom = self.fit_zoom().max(READING);
        self.held(Camera { at: Pos2::ZERO, zoom })
    }

    fn fly_to(&mut self, to: Camera, motion: &Motion) {
        let to = self.held(to);
        if motion.reduce {
            self.camera = to;
            return;
        }
        self.fly = Some((self.camera, to, motion.now()));
        self.busy = self.busy.max(motion.now() + f64::from(FLY));
    }

    /// The whole wall, or back to reading size.
    pub fn fit(&mut self, motion: &Motion) {
        self.whole = !self.whole;
        let to = if self.whole {
            Camera { at: (self.wall.size / 2.0).to_pos2(), zoom: self.fit_zoom() }
        } else {
            self.reading()
        };
        self.fly_to(to, motion);
    }

    /// Shows plugin `i`, moving only if it is out of sight.
    pub fn reveal(&mut self, i: usize, motion: &Motion) {
        let Some(r) = self.tile(i).map(|t| t.rect) else { return };
        let there = self.fly.map_or(self.camera, |f| f.1);
        let half = self.view.size() / 2.0 / there.zoom;
        let seen = Rect::from_center_size(there.at, half * 2.0);
        if !seen.contains_rect(r.expand(8.0)) {
            self.fly_to(Camera { at: r.center(), zoom: there.zoom }, motion);
        }
    }

    /// The cursor a step `dir`; the first press shows it.
    pub fn step(&mut self, dir: Vec2, motion: &Motion) {
        let next = match self.cursor.and_then(|c| self.panes.get(c)) {
            Some(p) => layout::step(&self.wall.tiles, p.tile, dir).map(|t| self.wall.tiles[t].plugin),
            None => self.hovered.or(self.wall.tiles.first().map(|t| t.plugin)),
        };
        if let Some(i) = next {
            self.cursor = Some(i);
            self.reveal(i, motion);
        }
    }

    fn hit(&self, q: Pos2) -> Option<usize> {
        let q = self.to_wall(q);
        let plot = self.wall.plots.iter().position(|r| r.contains(q))?;
        self.wall
            .tiles
            .iter()
            .find(|t| t.plot == plot && t.rect.expand(layout::GAP / 2.0).contains(q))
            .map(|t| t.plugin)
    }

    fn plate(&self, plot: Rect) -> Rect {
        Rect::from_min_size(plot.min, Vec2::new(plot.width(), layout::PLATE + 4.0))
    }

    /// Moves the wall and paints on it.
    fn pointer(&mut self, ui: &Ui, area: &egui::Response, lib: &mut Library, motion: &mut Motion) -> Vec<Event> {
        let mut out = Vec::new();
        let over = area.contains_pointer();
        let (at, scroll, zoom, middle, shift, alt) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.smooth_scroll_delta(),
                i.zoom_delta(),
                i.pointer.middle_down(),
                i.modifiers.shift,
                i.modifiers.alt,
            )
        });
        if let Some((from, to, start)) = self.fly {
            let k = ((motion.now() - start) as f32 / FLY).clamp(0.0, 1.0);
            let e = Curve::Enter.at(k);
            let zoom = from.zoom * (to.zoom / from.zoom).powf(e);
            self.camera = Camera { at: from.at + (to.at - from.at) * e, zoom };
            if k >= 1.0 {
                self.fly = None;
            }
        }
        if over {
            let before = (self.camera.at, self.camera.zoom);
            if zoom != 1.0 {
                let q = at.unwrap_or(self.view.center());
                let under = self.to_wall(q);
                let to = self.held(Camera { zoom: self.camera.zoom * zoom, ..self.camera });
                self.camera.zoom = to.zoom;
                self.camera.at = under - (q - self.view.center()) / to.zoom;
            } else if scroll != Vec2::ZERO {
                let by = if shift && scroll.x == 0.0 { Vec2::new(scroll.y, 0.0) } else { scroll };
                self.camera.at -= by / self.camera.zoom;
            }
            if middle && area.dragged_by(PointerButton::Middle) {
                self.camera.at -= area.drag_delta() / self.camera.zoom;
            }
            if before != (self.camera.at, self.camera.zoom) {
                self.fly = None;
                self.whole = false;
                self.camera = self.held(self.camera);
            }
        }
        // The brush: the press decides whether it lights or puts out.
        let down = |b| area.is_pointer_button_down_on() && ui.input(|i| i.pointer.button_pressed(b));
        let pressed = if down(PointerButton::Primary) {
            Some(if alt { Keep::Resting } else { Keep::Kept })
        } else if down(PointerButton::Secondary) {
            Some(Keep::Resting)
        } else {
            None
        };
        if let (Some(keep), Some(q)) = (pressed, at) {
            let w = self.to_wall(q);
            if let Some(g) = self.wall.plots.iter().position(|r| self.plate(*r).contains(w)) {
                out.push(Event::Flip(g));
            } else {
                let on = self.hit(q);
                let tap = on.filter(|i| keep == Keep::Kept && lib.plugins[*i].keep == Keep::Kept);
                let mut stroke = Brush { keep, last: q, done: Vec::new(), tap };
                if let Some(i) = on.filter(|_| tap.is_none()) {
                    self.touch(i, &mut stroke, lib, motion);
                }
                self.stroke = Some(stroke);
            }
        }
        if let (Some(mut stroke), Some(q)) = (self.stroke.take(), at) {
            let moved = q - stroke.last;
            if moved.length() > 3.0 {
                let left = stroke.tap.is_some_and(|t| self.hit(q) != Some(t));
                if left {
                    stroke.tap = None;
                }
                let steps = (moved.length() / (10.0 * self.camera.zoom).max(3.0)).ceil().min(400.0);
                for k in 1..=steps as usize {
                    if let Some(i) = self.hit(stroke.last + moved * (k as f32 / steps)) {
                        if stroke.tap.is_none() {
                            self.touch(i, &mut stroke, lib, motion);
                        }
                    }
                }
                stroke.last = q;
            }
            if ui.input(|i| i.pointer.primary_down() || i.pointer.secondary_down()) {
                self.stroke = Some(stroke);
            } else {
                if let Some(i) = stroke.tap {
                    stroke.keep = Keep::Resting;
                    self.touch(i, &mut stroke, lib, motion);
                }
                if !stroke.done.is_empty() {
                    out.push(Event::Painted { keep: stroke.keep, was: stroke.done });
                }
            }
        }
        self.hovered = at.filter(|_| over && motion.now() >= self.flying).and_then(|q| self.hit(q));
        out
    }

    /// The plugins a stroke in progress has changed.
    pub(super) fn painting(&self) -> impl Iterator<Item = usize> + '_ {
        self.stroke.iter().flat_map(|s| s.done.iter().map(|d| d.0))
    }

    /// The brush on tile `i`.
    fn touch(&mut self, i: usize, stroke: &mut Brush, lib: &mut Library, motion: &Motion) {
        let p = &mut lib.plugins[i];
        if p.keep == stroke.keep {
            return;
        }
        stroke.done.push((i, p.keep));
        (p.keep, p.decided) = (stroke.keep, true);
        self.turn(i, stroke.keep, 0.0, motion);
        if let Some(t) = self.tile(i).copied() {
            self.wave(t.rect.center(), motion);
        }
    }

    /// Draws the wall in `r` and takes what the pointer does on it.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        lib: &mut Library,
        by: Grouping,
        s: &GearSkin,
        motion: &mut Motion,
    ) -> Vec<Event> {
        let resized = (r.size() - self.view.size()).abs().max_elem() > 0.5 || !self.placed;
        self.view = r;
        if resized {
            let whole = self.whole;
            self.wall = self.packed();
            for t in 0..self.wall.tiles.len() {
                let Tile { plugin, rect, .. } = self.wall.tiles[t];
                (self.panes[plugin].tile, self.panes[plugin].from) = (t, rect);
            }
            self.camera = if whole {
                Camera { at: (self.wall.size / 2.0).to_pos2(), zoom: self.fit_zoom() }
            } else if self.placed {
                self.held(self.camera)
            } else {
                self.reading()
            };
            self.fly = None;
            self.placed = true;
        }
        let area = ui.interact(r, Id::new("library-wall"), Sense::click_and_drag());
        let out = self.pointer(ui, &area, lib, motion);
        self.cool(ui, &area, motion);
        let now = motion.now();
        self.waves.retain(|w| ((now - w.start) as f32) < WAVE_FOR);
        if now < self.busy {
            motion.wake();
        }
        if self.galleys.len() > 12_000 {
            self.galleys.clear();
        }
        self.draw(ui, r, lib, by, s, now);
        out
    }

    /// Warms what is under the pointer, cools the rest.
    fn cool(&mut self, ui: &Ui, area: &egui::Response, motion: &mut Motion) {
        let dt = ui.input(|i| i.stable_dt).min(0.05);
        let step = |v: &mut f32, to: f32, rate: f32| {
            *v = if motion.reduce || (to - *v).abs() < 0.01 { to } else { *v + (to - *v) * (1.0 - (-rate * dt).exp()) };
            *v != to
        };
        let mut moving = false;
        if let Some(h) = self.hovered {
            self.warm.entry(h).or_default();
        }
        let down = self.stroke.is_some();
        self.warm.retain(|i, (warm, press)| {
            let on = self.hovered == Some(*i);
            moving |= step(warm, f32::from(u8::from(on)), if on { 26.0 } else { 7.0 });
            moving |= step(press, f32::from(u8::from(on && down)), 34.0);
            on || *warm > 0.0 || *press > 0.0
        });
        let at = ui.input(|i| i.pointer.latest_pos()).filter(|_| area.contains_pointer()).map(|q| self.to_wall(q));
        let plate = at.and_then(|q| self.wall.plots.iter().position(|r| self.plate(*r).contains(q)));
        if let Some(g) = plate {
            self.plates.entry(g).or_default();
        }
        self.plates.retain(|g, v| {
            let on = plate == Some(*g);
            moving |= step(v, f32::from(u8::from(on)), if on { 24.0 } else { 8.0 });
            on || *v > 0.0
        });
        if plate.is_some() || self.hovered.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if moving {
            motion.wake();
        }
    }

    fn draw(&mut self, ui: &mut Ui, r: Rect, lib: &Library, by: Grouping, s: &GearSkin, now: f64) {
        let ctx = ui.ctx().clone();
        let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
        let probe = p.layout_no_wrap("Library".into(), paint::font(&ctx, "label", 12.0), Color32::PLACEHOLDER);
        if !self.probe.as_ref().is_some_and(|q| Arc::ptr_eq(q, &probe)) {
            self.galleys.clear();
            self.probe = Some(probe);
        }
        let z = self.camera.zoom;
        let mut b = Batch::new();
        // The plots, and their light: the more is kept, the brighter.
        let plots: Vec<(usize, Rect)> = self.wall.plots.iter().map(|q| self.to_screen(*q)).enumerate().collect();
        let plots: Vec<(usize, Rect)> = plots.into_iter().filter(|(_, q)| q.expand(20.0).intersects(r)).collect();
        let mut kept = vec![0usize; self.groups.len()];
        for t in &self.wall.tiles {
            kept[t.plot] += usize::from(lib.plugins[t.plugin].keep == Keep::Kept);
        }
        let bright = |g: usize| kept[g] as f32 / self.groups[g].plugins.len().max(1) as f32;
        for (g, q) in &plots {
            let color = self.groups[*g].color;
            let floor = mix(parts::dark(s), color, 0.05 + 0.05 * bright(*g));
            b.recess(*q, 12.0 * z, 5.0 * z, Material { rough: 0.45, ..Material::brushed(floor) });
            if ui.is_enabled() {
                parts::spill(&ctx, *q, color, 0.36 * bright(*g));
            }
        }
        b.paint(&p);
        // The panes; those that stand out come last, over their neighbours.
        let clear = r.expand(24.0);
        let mut seen: Vec<(usize, Rect, Stand)> = Vec::new();
        for t in &self.wall.tiles {
            let pane = &self.panes[t.plugin];
            let q = self.to_screen(self.place(pane, now));
            if !q.intersects(clear) {
                continue;
            }
            let (hover, press) = self.warm.get(&t.plugin).copied().unwrap_or_default();
            let mut st = Stand {
                on: pane.on.at(now),
                waiting: pane.waiting.at(now),
                hover,
                press,
                rise: pane.rise.at(now),
                dim: pane.dim.at(now),
                wave: 0.0,
            };
            for w in &self.waves {
                let t_ = (now - w.start) as f32;
                let front = (t.rect.center() - w.at).length() - t_ * WAVE_SPEED;
                st.wave += (-(front / 90.0).powi(2)).exp() * (1.0 - t_ / WAVE_FOR).max(0.0);
            }
            seen.push((t.plugin, st.rect(q), st));
        }
        seen.sort_by(|a, b| (a.2.hover + a.2.rise).total_cmp(&(b.2.hover + b.2.rise)));
        let raised = seen.partition_point(|s| s.2.hover + s.2.rise <= 0.01);
        for part in [&seen[..raised], &seen[raised..]] {
            let mut b = Batch::new();
            for (i, q, st) in part {
                let color = self.tint(*i, lib, by);
                let radius = (8.0 * z).min(q.height() * 0.3);
                parts::pane(&mut b, *q, radius, color, st, s);
            }
            b.paint(&p);
            for (i, q, st) in part {
                self.face(&p, *i, *q, lib, by, st, now);
            }
        }
        if let Some(q) = self.cursor.and_then(|c| seen.iter().find(|s| s.0 == c)).map(|s| s.1) {
            p.rect_stroke(q.expand(3.0), 10.0 * z, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Outside);
        }
        self.plates(ui, &p, &plots, &kept, s, now);
        // Read out, and pressed, tile by tile.
        for (i, q, _) in &seen {
            self.accessible(ui, r, *i, *q, lib);
        }
    }

    fn tint(&self, i: usize, lib: &Library, by: Grouping) -> Color32 {
        match by {
            Grouping::Maker | Grouping::Kind => self.color(i).unwrap_or(Color32::GRAY),
            Grouping::Use | Grouping::Folder => self.colors.of(&lib.plugins[i].maker),
        }
    }

    /// A tile for screen readers and tests: a button that is not in the way
    /// of the brush.
    fn accessible(&self, ui: &Ui, clip: Rect, i: usize, q: Rect, lib: &Library) {
        let p = &lib.plugins[i];
        let q = q.intersect(clip);
        if !q.is_positive() {
            return;
        }
        let id = Id::new(("library-tile", &p.path));
        let resp = ui.interact(q, id, Sense::hover());
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, p.keep == Keep::Kept, super::spoken(p)));
        ui.ctx().accesskit_node_builder(id, |n| n.add_action(accesskit::Action::Click));
    }

    /// The plugin a screen reader pressed.
    pub fn asked(&self, ui: &Ui, lib: &Library) -> Option<usize> {
        let asks = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::AccessKitActionRequest(_))));
        let pressed = |p: &confluence_api::LibraryPlugin| {
            ui.input(|i| i.has_accesskit_action_request(Id::new(("library-tile", &p.path)), accesskit::Action::Click))
        };
        asks.then(|| lib.plugins.iter().position(pressed)).flatten()
    }

    /// Line `key` of a tile; a name beside a photo may take two.
    fn galley(&mut self, p: &Painter, key: (usize, u8), text: &str, size: f32, bold: bool, width: f32) -> Arc<Galley> {
        let (size2, width2) = ((size * 4.0).round() as u16, (width / 4.0).max(1.0) as u16);
        let make = || {
            let font = paint::font(p.ctx(), if bold { "label-bold" } else { "label" }, f32::from(size2) / 4.0);
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, Color32::PLACEHOLDER);
            job.wrap = egui::text::TextWrapping::truncate_at_width(f32::from(width2) * 4.0);
            if key.1 == TWO_ROWS {
                (job.wrap.max_rows, job.wrap.break_anywhere) = (2, false);
            }
            p.layout_job(job)
        };
        self.galleys.entry((key.0, key.1, size2, width2)).or_insert_with(make).clone()
    }

    /// What is written on a tile, as much as its size on the screen allows.
    #[allow(clippy::too_many_arguments)]
    fn face(&mut self, p: &Painter, i: usize, q: Rect, lib: &Library, by: Grouping, st: &Stand, now: f64) {
        let one = &lib.plugins[i];
        let h = layout::TILE.y * self.camera.zoom;
        let color = self.tint(i, lib, by);
        let lit = st.on.max(st.waiting * 0.7);
        let k = self.landed(i, now) * (0.42 + 0.55 * lit + 0.2 * st.hover + 0.25 * st.rise) * (1.0 - 0.62 * st.dim);
        let tall = q.height() > h * 1.5;
        let photo = q.height() >= 54.0 && crate::photos::has(p.ctx(), crate::photos::key_of(one));
        let pad = (7.0 * self.camera.zoom).max(3.0);
        if h < 13.0 {
            return self.marks(p, q, one, st, pad);
        }
        let size = (h * 0.255).clamp(7.0, 17.0) * if tall { 1.22 } else { 1.0 };
        let sign = Rect::from_min_size(
            Pos2::new(q.right() - pad - h * 0.36, q.bottom() - pad - h * 0.30),
            Vec2::new(h * 0.36, h * 0.30),
        );
        let shade = mix(color, Color32::WHITE, 0.45);
        // Room for its picture, as wide as a photo is worth.
        let window = if photo || tall {
            let high = q.height() - 2.0 * pad;
            let wide = high * if photo { 1.42 } else { 1.0 };
            let wide = wide.min(q.width() * if tall { 0.56 } else { 0.5 });
            Some(Rect::from_min_max(Pos2::new(q.right() - pad - wide, q.top() + pad), q.max - Vec2::splat(pad)))
        } else {
            None
        };
        if let Some(art) = window {
            parts::picture(p, art, 5.0 * self.camera.zoom.min(1.6), one, color, k.min(1.0), st.hover, false);
        } else if h >= 24.0 && q.width() > 70.0 {
            parts::sign(p, sign, kind_of(one), Stroke::new((h * 0.03).max(1.0), alpha(shade, 0.8 * k)));
        }
        let width = window.map_or(q.right(), |w| w.left()) - q.left() - 2.0 * pad;
        let row = if window.is_some() && h >= 40.0 { TWO_ROWS } else { 0 };
        let name = self.galley(p, (i, row), &one.name, size, true, width.max(12.0));
        let text = ink(k);
        if h < 26.0 {
            p.galley(Pos2::new(q.left() + pad, q.center().y - name.size().y / 2.0), name, text);
        } else {
            let y = q.top() + h * 0.13;
            let under = y + name.size().y;
            p.galley(Pos2::new(q.left() + pad, y), name, text);
            let sub =
                if by == Grouping::Maker || one.maker.is_empty() { kind_of(one).label() } else { one.maker.as_str() };
            let sub = self.galley(
                p,
                (i, 1),
                sub,
                size * 0.84,
                false,
                (width - if window.is_some() { 0.0 } else { h * 0.4 }).max(12.0),
            );
            if under + sub.size().y < q.bottom() - pad * 0.5 {
                p.galley(Pos2::new(q.left() + pad, under + h * 0.02), sub, ink(k * 0.78));
            }
        }
        if tall && one.projects > 0 {
            let used = format!("{} projects", one.projects);
            let g = self.galley(p, (i, 2), &used, size * 0.84, true, width.max(12.0));
            p.galley(Pos2::new(q.left() + pad, q.bottom() - pad - g.size().y), g, alpha(shade, k));
        }
        if self.landed(i, now) > 0.5 {
            self.marks(p, q, one, st, pad);
        }
    }

    /// The star, and lamps for what needs a look.
    fn marks(&self, p: &Painter, q: Rect, one: &confluence_api::LibraryPlugin, st: &Stand, pad: f32) {
        let z = self.camera.zoom.clamp(0.4, 1.5);
        let mut at = Pos2::new(q.right() - pad.max(5.0), q.top() + pad.max(5.0));
        let mut next = |w: f32| {
            let c = at;
            at.x -= w * z;
            c
        };
        let k = 1.0 - 0.6 * st.dim;
        let gold = Color32::from_rgb(0xff, 0xc4, 0x2e);
        if one.star {
            parts::star(p, next(12.0), 5.2 * z, alpha(gold, k));
        }
        let lamp = |c: Pos2, color: Color32| {
            p.circle_filled(c, 5.0 * z, alpha(color, 0.25 * k));
            p.circle_filled(c, 2.6 * z, alpha(color, k));
        };
        if one.keep == Keep::Kept && matches!(one.scan, FileScan::Failed(_)) {
            lamp(next(11.0), Color32::from_rgb(0xff, 0x3b, 0x3b));
        }
        if !one.in_use.is_empty() {
            lamp(next(11.0), Color32::from_rgb(0x2e, 0xf0, 0x7c));
        }
        if one.keep == Keep::Undecided {
            lamp(next(11.0), gold);
        }
    }

    /// The nameplates. They stay in sight while any of their plot is.
    fn plates(&mut self, ui: &mut Ui, p: &Painter, plots: &[(usize, Rect)], kept: &[usize], s: &GearSkin, now: f64) {
        let z = self.camera.zoom;
        let h = layout::PLATE * z;
        let mut b = Batch::new();
        let mut words = Vec::new();
        let fade =
            if now < self.flying { 1.0 - ((self.flying - now) as f32 / (REGROUP + 0.35)).clamp(0.0, 1.0) } else { 1.0 };
        for (g, q) in plots {
            let group = &self.groups[*g];
            let warm = self.plates.get(g).copied().unwrap_or(0.0);
            let r = Rect::from_min_size(
                q.min + Vec2::new(layout::PAD, 6.0) * z,
                Vec2::new(q.width() - 2.0 * layout::PAD * z, h - 2.0 * z),
            );
            let share = kept[*g] as f32 / group.plugins.len().max(1) as f32;
            let r = r.translate(Vec2::new(0.0, -1.5 * warm));
            if h > 7.0 {
                let badge = Rect::from_min_size(r.min, Vec2::splat(r.height()));
                let face = mix(
                    mix(parts::dark(s), Color32::from_rgb(0x30, 0x34, 0x40), 0.75),
                    group.color,
                    0.12 + 0.25 * warm,
                );
                b.fade(fade);
                b.glow(r, 5.0 * z, 26.0, group.color, 0.45 * warm);
                b.shadow(r, 5.0 * z, 5.0 + 5.0 * warm, Vec2::new(1.5, 3.0), 0.7);
                b.pane(r, 5.0 * z, face, 0.96, group.color, 0.25 + 0.75 * warm, warm);
                b.fade(1.0);
                words.push((
                    *g,
                    r,
                    badge,
                    parts::badge(&mut b, badge.shrink(2.0 * z), &group.title, group.color, share),
                    warm,
                ));
            }
            let title = format!("{}: {} of {} kept", group.title, kept[*g], group.plugins.len());
            let seen = r.intersect(self.view);
            if seen.is_positive() {
                let id = Id::new(("library-plate", &group.title));
                let resp = ui.interact(seen, id, Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &title));
                ui.ctx().accesskit_node_builder(id, |n| n.add_action(accesskit::Action::Click));
            }
        }
        b.paint(p);
        let titles: Vec<(String, usize)> =
            words.iter().map(|w| (self.groups[w.0].title.clone(), self.groups[w.0].plugins.len())).collect();
        for ((g, r, badge, letters, warm), (title, all)) in words.into_iter().zip(titles) {
            if r.height() < 11.0 {
                continue;
            }
            letters(p);
            let size = (r.height() * 0.54).clamp(8.0, 16.0);
            let count = if warm > 0.5 {
                if kept[g] == all {
                    "Rest all".to_string()
                } else {
                    "Keep all".to_string()
                }
            } else {
                format!("{}/{all}", kept[g])
            };
            let count = p.layout_no_wrap(count, paint::font(p.ctx(), "label-bold", size * 0.86), Color32::PLACEHOLDER);
            let right = r.right() - 6.0 * z;
            let room = right - count.size().x - 8.0 * z - badge.right() - 6.0 * z;
            let key = (usize::MAX - g, 0);
            let name = self.galley(p, key, &title, size, true, room.max(8.0));
            p.galley(
                Pos2::new(badge.right() + 6.0 * z, r.center().y - name.size().y / 2.0),
                name,
                ink((0.86 + 0.14 * warm) * fade),
            );
            let c = mix(Color32::WHITE, self.groups[g].color, 0.35);
            p.add(TextShape::new(
                Pos2::new(right - count.size().x, r.center().y - count.size().y / 2.0),
                count,
                alpha(c, 0.85 * fade),
            ));
        }
    }

    /// The group whose nameplate a screen reader pressed.
    pub fn asked_group(&self, ui: &Ui) -> Option<usize> {
        let pressed = |g: &Group| {
            ui.input(|i| i.has_accesskit_action_request(Id::new(("library-plate", &g.title)), accesskit::Action::Click))
        };
        self.groups.iter().position(pressed)
    }

    /// The group of plugin `i`.
    pub fn group_of(&self, i: usize) -> Option<usize> {
        Some(self.tile(i)?.plot)
    }

    /// Something on the wall still moves.
    pub fn moving(&self, now: f64) -> bool {
        now < self.busy || !self.warm.is_empty()
    }

    /// Where plugin `i` is on the screen (for tests).
    pub fn rect_of(&self, i: usize) -> Option<Rect> {
        Some(self.to_screen(self.tile(i)?.rect))
    }
}
