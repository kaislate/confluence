//! The gallery of effects: a shelf of cards beside the rack, one part of it at
//! a time, and a wall of all of them over the whole window.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, Event, Id, Key, Layout, Modifiers, MouseWheelUnit, Pos2,
    Rect, Response, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use super::card::{self, ink, Card};
use super::stock::{self, Asked, Item, Library, Photo, Place, Sort, What};
use super::{Carried, Pick};
use crate::faces::picture::{self, Lean, Light, Portrait};
use crate::gear;
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Curve, Motion, SETTLE};
use crate::gear::paint::{self, alpha, mix, Touch};
use crate::gear::skins::{self, Finish, GearSkin};

/// Between cards.
const GAP: f32 = 10.0;
/// The docked rail of signs.
const RAIL_W: f32 = 38.0;
/// A heading between the wall's cards.
const HEAD_H: f32 = 30.0;

/// What the wall was opened for.
#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    /// To this place in the chain; `None`: its end.
    Add(Option<usize>),
    /// In place of the effect with this key.
    Replace { key: u32, name: String },
}

/// An effect chosen in the gallery.
pub struct Got {
    pub pick: Pick,
    pub key: String,
    pub who: Portrait,
    /// Where its card stood.
    pub from: Rect,
    /// More are to follow.
    pub stay: bool,
}

/// Rows that are scrolled a whole one at a time.
#[derive(Default)]
struct Reel {
    /// The first row shown, of those it can stop at.
    top: usize,
    /// Wheel movement not yet worth a row.
    owed: f32,
}

/// Where a list's lines are, and which of them it stops at.
#[derive(Default)]
struct Lines {
    at: Vec<(f32, f32)>,
    total: f32,
    stops: Vec<usize>,
}

impl Lines {
    /// The last stop that is any use: from it on, everything fits.
    fn last(&self, view: f32) -> usize {
        let fits = |s: &&usize| self.total - self.at[**s].0 <= view + 0.5;
        let found = self.stops.iter().position(|s| fits(&s));
        found.unwrap_or(self.stops.len().saturating_sub(1))
    }
}

impl Reel {
    /// Takes the wheel over `area` and returns how far the lines are up.
    fn turn(&mut self, ui: &Ui, area: Rect, lines: &Lines, motion: &mut Motion, id: Id) -> f32 {
        let view = area.height();
        if ui.rect_contains_pointer(area) {
            let row = lines.stops.first().map_or(80.0, |s| lines.at[*s].1).max(20.0);
            let steps = ui.input_mut(|i| {
                let turned: f32 = i
                    .events
                    .iter()
                    .filter_map(|e| match e {
                        Event::MouseWheel { unit, delta, modifiers, .. } if !modifiers.command => Some(match unit {
                            MouseWheelUnit::Line => delta.y.signum() * delta.y.abs().ceil(),
                            MouseWheelUnit::Page => delta.y * (view / row).floor().max(1.0),
                            MouseWheelUnit::Point => delta.y / row,
                        }),
                        _ => None,
                    })
                    .sum();
                i.smooth_scroll_delta = Vec2::ZERO;
                turned
            });
            self.owed -= steps;
            let whole = self.owed.round().clamp(-50.0, 50.0);
            self.owed -= whole;
            self.top = (self.top as f32 + whole).max(0.0) as usize;
        }
        self.top = self.top.min(lines.last(view));
        let target = lines.stops.get(self.top).map_or(0.0, |s| lines.at[*s].0);
        motion.spring(id, target, SETTLE)
    }

    /// Brings line `i` into a view this high.
    fn reveal(&mut self, i: usize, lines: &Lines, view: f32) {
        let Some(&(top, h)) = lines.at.get(i) else { return };
        let stop = |s: usize| lines.stops.get(s).map_or(0.0, |s| lines.at[*s].0);
        while self.top > 0 && stop(self.top) > top + 0.5 {
            self.top -= 1;
        }
        while self.top + 1 < lines.stops.len() && stop(self.top) + view < top + h - 0.5 {
            self.top += 1;
        }
    }
}

/// The last search, kept until something it depends on changes.
#[derive(Default)]
struct Found {
    of: Option<(Asked, u64)>,
    list: Arc<Vec<usize>>,
}

impl Found {
    /// Returns the list, and whether it is a new one.
    fn get(&mut self, items: &[Item], asked: Asked, lib: &dyn Library) -> (Arc<Vec<usize>>, bool) {
        let mut h = std::hash::DefaultHasher::new();
        lib.stamp().hash(&mut h);
        for i in items {
            i.name.hash(&mut h);
            if let What::Plugin(p) = i.what {
                (&p.vendor, p.path.len()).hash(&mut h);
            }
        }
        let of = (asked, h.finish());
        let new = self.of.as_ref() != Some(&of);
        if new {
            self.list = Arc::new(stock::find(items, &of.0, lib));
            self.of = Some(of);
        }
        (self.list.clone(), new)
    }
}

/// The full-window wall while it is open.
pub struct Wall {
    pub goal: Goal,
    pub query: String,
    pub place: Place,
    maker: Option<String>,
    /// The card the keys act on, in the order shown.
    pub at: usize,
    reel: Reel,
    /// When it opened, and when other cards last came.
    opened: f64,
    dealt: f64,
    /// Put the cursor into the search.
    seek: bool,
    /// Why nothing was added, and since when.
    note: Option<(String, f64)>,
    columns: usize,
}

/// What the gallery keeps from frame to frame.
#[derive(Default)]
pub struct Gallery {
    pub filter: String,
    /// The docked part shown; chosen when it is first drawn.
    pub place: Option<Place>,
    maker: Option<String>,
    reel: Reel,
    dealt: f64,
    /// The docked card last under the pointer.
    seen: usize,
    found: [Found; 2],
    pub sort: Sort,
    pub wall: Option<Wall>,
}

/// What the gallery is drawn with.
pub struct Room<'a, 'b> {
    pub all: &'a [Item<'a>],
    pub lib: &'b mut dyn Library,
    pub motion: &'b mut Motion,
    /// The bus an effect goes to.
    pub target: Option<String>,
    pub editable: bool,
    pub builtins: bool,
    /// Why nothing more fits.
    pub full: Option<&'static str>,
}

impl Gallery {
    pub fn open(&mut self, goal: Goal, now: f64, seek: bool) {
        self.wall = Some(Wall {
            goal,
            query: String::new(),
            place: Place::All,
            maker: None,
            at: 0,
            reel: Reel::default(),
            opened: now,
            dealt: now,
            seek,
            note: None,
            columns: 1,
        });
    }
}

/// The dark finish the gallery's glass has on every desk, applied to `ui`.
fn night(ui: &mut Ui) -> GearSkin {
    let s = GearSkin::preset(Finish::Graphite);
    let v = gear::visuals(&s);
    ui.style_mut().visuals = v;
    s
}

/// A line of text to type in.
fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let edit = egui::TextEdit::singleline(text).hint_text(hint).desired_width(width);
    ui.add(edit.margin(egui::Margin::symmetric(11, 4)))
}

/// The gallery's panel: smoked glass in a well.
fn panel(p: &egui::Painter, r: Rect, radius: f32, edge: Color32, k: f32) {
    if !lit::on(p.ctx()) {
        p.rect_filled(r, CornerRadius::same(radius as u8), Color32::from_rgb(0x12, 0x13, 0x19));
        p.rect_stroke(
            r,
            CornerRadius::same(radius as u8),
            Stroke::new(1.0, alpha(edge, 0.5)),
            egui::StrokeKind::Inside,
        );
        return;
    }
    let mut b = Batch::new();
    b.recess(r, radius, 6.0, Material { rough: 0.4, ..Material::plastic(Color32::from_rgb(0x0c, 0x0d, 0x12)) });
    b.pane(r, radius, Color32::from_rgb(0x10, 0x11, 0x18), 0.55, edge, k, 0.0);
    b.paint(p);
}

/// A key with a sign on it, lit in its colour while `on`; `label` is lettered
/// beside the sign.
#[allow(clippy::too_many_arguments)]
fn sign_key(ui: &Ui, r: Rect, id: Id, place: &Place, label: Option<&str>, on: bool, s: &GearSkin) -> Response {
    let resp = ui.interact(r, id, Sense::click());
    let what = format!("Show {}", place.title());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, &what));
    let (t, hue) = (paint::touch(ui.ctx(), &resp), card::hue(place));
    let p = ui.painter();
    let k = ui.ctx().animate_bool_with_time(id.with("on"), on, 0.14);
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        let face = GearSkin { accent: hue, ..*s };
        if k < 0.99 {
            b.fade(1.0 - k);
            paint::glass_key(&mut b, r, 9.0, &face, t, None);
        }
        if k > 0.01 {
            b.fade(k);
            b.shadow(r, 9.0, 6.0, Vec2::new(1.5, 3.0), 0.7);
            b.glow(r, 9.0, 16.0, hue, 0.40);
            let body = Material::plastic(mix(hue, Color32::BLACK, 0.82));
            b.lamp(r, 9.0, 3.0, 2.6, body, hue, 0.10 + 0.06 * t.hover, 1.0);
            b.pane(r, 9.0, mix(hue, Color32::BLACK, 0.7), 0.30, hue, 1.3, t.hover);
        }
        b.paint(p);
        lit::light(ui.ctx(), r.center(), 22.0, hue, 0.25 * k + 0.15 * t.hover, 90.0);
    } else {
        let face = mix(s.p2, hue, 0.55 * k + 0.15 * t.hover);
        p.rect_filled(r, CornerRadius::same(9), face);
    }
    let side = (r.height() * 0.46).min(16.0);
    let at = if label.is_some() { Pos2::new(r.left() + r.height() * 0.5, r.center().y) } else { r.center() };
    let ink = mix(mix(hue, Color32::WHITE, 0.25 * t.hover), Color32::WHITE, k);
    card::sign(p, Rect::from_center_size(at, Vec2::splat(side)), place, ink);
    if let Some(text) = label {
        let x = at.x + side * 0.5 + 8.0;
        let f = paint::font(ui.ctx(), "label-bold", 12.0);
        let p = p.with_clip_rect(r.intersect(p.clip_rect()));
        p.text(Pos2::new(x, r.center().y), Align2::LEFT_CENTER, text, f, Color32::WHITE);
    }
    resp
}

/// What was done to a card.
enum Done {
    Chosen(usize),
    Add(usize, Rect),
    Starred(usize),
    /// The pointer is on it.
    Over(usize),
    Dragged,
}

/// How a run of cards is dealt.
struct Deal<'x> {
    salt: &'x str,
    view: Rect,
    up: f32,
    /// When they were dealt: they come one after the other.
    since: f64,
    size: Vec2,
    chosen: Option<usize>,
    numbers: bool,
    /// What it is, beside the pointer.
    tips: bool,
    /// Lettered under each: what it does, or who makes it.
    kinds: bool,
}

/// Which cards stand on a line, or the heading there.
enum Line {
    Head(String, Color32, usize),
    Cards(Range<usize>),
}

/// Breaks `list` into lines of `columns`, under headings if `heads`.
fn lay(items: &[Item], list: &[usize], columns: usize, h: f32, heads: bool) -> (Vec<Line>, Lines) {
    let (mut out, mut lines, mut y) = (Vec::new(), Lines::default(), 0.0);
    let mut from = 0;
    while from < list.len() {
        let mut to = list.len();
        if heads {
            let (title, color) = stock::heading(&items[list[from]]);
            to = from + list[from..].iter().take_while(|i| stock::heading(&items[**i]).0 == title).count();
            out.push(Line::Head(title.to_string(), color, to - from));
            lines.at.push((y, HEAD_H));
            y += HEAD_H;
        }
        while from < to {
            let end = (from + columns.max(1)).min(to);
            lines.stops.push(out.len());
            out.push(Line::Cards(from..end));
            lines.at.push((y, h));
            y += h + GAP;
            from = end;
        }
    }
    lines.total = (y - GAP).max(0.0);
    (out, lines)
}

/// The visible cards of `lines`, worked and drawn.
fn deal(ui: &mut Ui, room: &mut Room, list: &[usize], lines: (&[Line], &Lines), d: &Deal) -> Vec<Done> {
    let mut done = Vec::new();
    let clip = d.view.expand2(Vec2::new(14.0, 0.0)).intersect(ui.clip_rect());
    let mut layer = ui.new_child(UiBuilder::new().id_salt(d.salt).max_rect(d.view));
    layer.set_clip_rect(clip);
    let ui = &mut layer;
    let pointer = ui.ctx().pointer_hover_pos();
    let (now, still) = (room.motion.now(), room.motion.reduce);
    let mut cards = Vec::new();
    let mut pluses = Vec::new();
    let mut nth = 0;
    let lively = d.size.x >= 100.0;
    for (line, (top, h)) in lines.0.iter().zip(&lines.1.at) {
        let y = d.view.top() + top - d.up;
        if y > d.view.bottom() || y + h < d.view.top() {
            continue;
        }
        let range = match line {
            Line::Head(title, color, count) => {
                heading(
                    ui.painter(),
                    Rect::from_min_size(Pos2::new(d.view.left(), y), Vec2::new(d.view.width(), *h)),
                    title,
                    *color,
                    *count,
                );
                continue;
            }
            Line::Cards(r) => r.clone(),
        };
        for (col, n) in range.enumerate() {
            let item = &room.all[list[n]];
            let key = item.key();
            let id = Id::new(("gallery-card", d.salt, &key));
            // Cards that are still there glide to their new places.
            let x = d.view.left() + col as f32 * (d.size.x + GAP);
            let x = room.motion.spring(id.with("x"), x, SETTLE);
            let y = d.view.top() - d.up + room.motion.spring(id.with("y"), *top, SETTLE);
            let r = Rect::from_min_size(Pos2::new(x, y), d.size);
            let resp = ui.interact(r.intersect(clip), id, Sense::click_and_drag());
            let what = format!("Load {}", item.name);
            let enabled = ui.is_enabled() && room.editable;
            resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &what));
            if resp.gained_focus() {
                done.push(Done::Chosen(n));
            }
            let who = item.portrait();
            if resp.drag_started() || resp.dragged() {
                resp.dnd_set_drag_payload(item.pick());
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                Carried { name: item.name.into(), who: who.clone(), key: key.clone(), from: r }.put(ui.ctx());
                done.push(Done::Dragged);
            }
            // A press that no pointer made: a screen reader.
            let pressed = resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary) && !resp.has_focus();
            let t = paint::touch(ui.ctx(), &resp);
            // The corner key: one click adds.
            let radius = (d.size.y * 0.13).clamp(10.0, 15.0);
            let spot = r.right_bottom() - Vec2::splat(radius + 7.0);
            let over = pointer.is_some_and(|q| r.contains(q) && clip.contains(q)) && ui.rect_contains_pointer(r);
            let mut add = resp.double_clicked() || pressed;
            if lively && over {
                let plus = ui.interact(
                    Rect::from_center_size(spot, Vec2::splat(radius * 2.0)),
                    id.with("plus"),
                    Sense::click(),
                );
                plus.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, format!("Add {}", item.name)));
                add |= plus.clicked();
                pluses.push((
                    spot,
                    radius * (1.0 + 0.12 * paint::touch(ui.ctx(), &plus).hover),
                    who.accent,
                    t.hover.max(0.6),
                ));
                let mark = Rect::from_center_size(Pos2::new(r.right() - 14.0, r.top() + 14.0), Vec2::splat(22.0));
                let star = ui.interact(mark, id.with("star"), Sense::click());
                let on = room.lib.starred(&key);
                let label = format!("{} is a favourite", item.name);
                star.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, on, &label));
                if star.clicked() {
                    done.push(Done::Starred(n));
                }
            }
            if add {
                done.push(Done::Add(n, r));
            } else if resp.clicked() {
                done.push(Done::Chosen(n));
            }
            let late = d.since + 0.022 * nth.min(16) as f64;
            nth += 1;
            let appear = if still || now >= late + 0.30 {
                1.0
            } else {
                room.motion.wake();
                Curve::Enter.at(((now - late) / 0.30).clamp(0.0, 1.0) as f32)
            };
            if over {
                done.push(Done::Over(n));
            }
            let over = over || resp.is_pointer_button_down_on();
            let hover = ui.ctx().animate_bool_with_time(id.with("near"), over, 0.16);
            cards.push(Card {
                r,
                who,
                name: item.name,
                sub: if d.kinds { item.kind } else { item.maker },
                hover: if still { hover.round() } else { hover },
                press: t.press,
                chosen: ui.ctx().animate_bool_with_time(id.with("chosen"), d.chosen == Some(n), 0.12),
                appear,
                star: room.lib.starred(&key),
                number: (d.numbers && n < 9).then_some(n + 1),
            });
            if d.tips {
                let about = item.about();
                resp.on_hover_ui(|ui| {
                    ui.set_max_width(280.0);
                    ui.strong(item.name);
                    ui.label(about);
                    ui.weak(match &room.target {
                        Some(bus) => format!("Double-click to add it to {bus}, or drag it onto a rack."),
                        None => "Add a bus first: effects are loaded into one.".to_string(),
                    });
                });
            }
        }
    }
    card::show(ui.painter(), &cards, pointer.filter(|_| !still));
    for (c, radius, accent, k) in pluses {
        card::plus(ui.painter(), c, radius, accent, k);
    }
    done
}

/// A heading: a lamp in its colour, the title, how many, and a rule.
fn heading(p: &egui::Painter, r: Rect, title: &str, color: Color32, count: usize) {
    let y = r.top() + 13.0;
    let lamp = Rect::from_center_size(Pos2::new(r.left() + 5.0, y), Vec2::new(4.0, 13.0));
    if lit::on(p.ctx()) {
        let mut b = Batch::new();
        b.lamp(lamp, 2.0, 1.0, 1.0, Material::plastic(mix(color, Color32::BLACK, 0.4)), color, 0.9, 1.0);
        b.glow(lamp, 2.0, 9.0, color, 0.4);
        b.paint(p);
    } else {
        p.rect_filled(lamp, CornerRadius::same(2), color);
    }
    let f = paint::font(p.ctx(), "label-bold", 13.0);
    let at = Pos2::new(r.left() + 15.0, y);
    let drawn = paint::truncated(p, at, Align2::LEFT_CENTER, title, f, ink(0.96), r.width() * 0.6);
    let f = paint::font(p.ctx(), "label", 11.0);
    let n = p.text(Pos2::new(drawn.right() + 8.0, y + 0.5), Align2::LEFT_CENTER, count.to_string(), f, ink(0.6));
    paint::fade(
        p,
        Rect::from_min_max(Pos2::new(n.right() + 10.0, y), Pos2::new(r.right(), y + 1.0)),
        alpha(color, 0.55),
        Color32::TRANSPARENT,
        false,
    );
}

/// How far along a list is: a bar of light at its side.
fn gauge(p: &egui::Painter, r: Rect, lines: &Lines, up: f32, color: Color32) {
    if lines.total <= r.height() + 1.0 {
        return;
    }
    let (from, len) = (up / lines.total, r.height() / lines.total);
    let track = Rect::from_min_max(Pos2::new(r.right() - 3.0, r.top() + 2.0), Pos2::new(r.right(), r.bottom() - 2.0));
    p.rect_filled(track, CornerRadius::same(2), ink(0.08));
    let top = track.top() + track.height() * from.clamp(0.0, 1.0);
    let end = (top + track.height() * len).min(track.bottom());
    let bar = Rect::from_min_max(Pos2::new(track.left(), top.min(end - 6.0)), Pos2::new(track.right(), end));
    p.rect_filled(bar.expand(2.0), CornerRadius::same(4), alpha(color, 0.25));
    p.rect_filled(bar, CornerRadius::same(2), mix(color, Color32::WHITE, 0.3));
}

fn nothing(p: &egui::Painter, r: Rect, title: &str, about: &str) {
    let f = paint::font(p.ctx(), "label-bold", 14.0);
    let c = r.center();
    p.text(c - Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, title, f, ink(0.9));
    let f = paint::font(p.ctx(), "label", 12.0);
    let mut job = egui::text::LayoutJob::simple(about.to_string(), f, ink(0.66), (r.width() - 16.0).min(360.0));
    job.halign = Align::Center;
    p.galley(c + Vec2::new(0.0, 0.0), p.layout_job(job), ink(0.66));
}

/// What stands where nothing is found.
fn why_empty(place: &Place, searched: bool) -> (&'static str, &'static str) {
    match place {
        _ if searched => ("Nothing by that name", "Try a maker, a kind, or how it should sound: warm, wide, punch."),
        Place::Favourites => ("No favourites yet", "Click the star on a card to keep it here."),
        Place::Recent => ("Nothing used yet", "What you add to a rack turns up here."),
        Place::Plugins => ("No plugins", "No CLAP or VST3 plugins were found on this machine."),
        _ => ("Nothing here", "This shelf is empty."),
    }
}

/// The shelf beside the rack.
pub fn docked(ui: &mut Ui, r: Rect, room: &mut Room, g: &mut Gallery) -> Vec<Got> {
    let mut out = Vec::new();
    let mut ui = ui.new_child(UiBuilder::new().id_salt("rack-browser").max_rect(r.shrink2(Vec2::new(10.0, 10.0))));
    let ui = &mut ui;
    let s = night(ui);
    let outer = Rect::from_min_max(r.min + Vec2::new(12.0, 10.0), r.max - Vec2::new(2.0, 10.0));
    let place = g
        .place
        .get_or_insert_with(|| match (room.lib.recent().is_empty(), room.builtins) {
            (false, _) => Place::Recent,
            (true, true) => Place::Built(crate::faces::plan::Category::Tone),
            (true, false) => Place::Plugins,
        })
        .clone();
    let searching = !g.filter.trim().is_empty();
    panel(ui.painter(), outer, 12.0, card::hue(&place), 0.30);
    let inner = outer.shrink(9.0);

    // The search, and the key that opens the wall.
    let row = Rect::from_min_size(inner.min, Vec2::new(inner.width(), 26.0));
    let mut top = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
    top.spacing_mut().item_spacing.x = 6.0;
    let field = field(&mut top, &mut g.filter, "Search effects", row.width() - 38.0);
    let entered = field.lost_focus() && top.input(|i| i.key_pressed(Key::Enter));
    let wide = Rect::from_min_max(Pos2::new(row.right() - 28.0, row.top()), row.max);
    if round_key(&top, wide, "Open the gallery", Glyph::Widen, &s).clicked() {
        let now = room.motion.now();
        g.open(Goal::Add(None), now, false);
        if let Some(w) = &mut g.wall {
            w.query = std::mem::take(&mut g.filter);
        }
        return out;
    }

    // The rail of signs.
    let places = Place::rail(room.builtins);
    let body = Rect::from_min_max(Pos2::new(inner.left(), row.bottom() + 9.0), inner.max);
    let pitch = (body.height() / places.len() as f32).clamp(17.0, 42.0);
    for (i, of) in places.iter().enumerate() {
        let k = Rect::from_min_size(
            Pos2::new(body.left(), body.top() + i as f32 * pitch),
            Vec2::new(RAIL_W - 6.0, pitch - 5.0),
        );
        let on = !searching && *of == place;
        let resp = sign_key(ui, k, ui.id().with(("sign", i)), of, None, on, &s);
        if resp.clicked() {
            g.place = Some(of.clone());
            g.filter.clear();
            (g.maker, g.reel) = (None, Reel::default());
            g.dealt = room.motion.now();
        }
        resp.on_hover_text_at_pointer(of.title());
    }
    let place = g.place.clone().unwrap_or(place);

    // What is on it.
    let right = Rect::from_min_max(Pos2::new(body.left() + RAIL_W + 2.0, body.top()), body.max);
    let title = Rect::from_min_size(right.min, Vec2::new(right.width(), 22.0));
    let asked = Asked {
        place: place.clone(),
        query: g.filter.trim().to_lowercase(),
        maker: g.maker.clone().filter(|_| !searching),
        sort: Sort::Shelves,
        few: true,
    };
    let (list, new) = g.found[0].get(room.all, asked, &*room.lib);
    if new {
        (g.reel.top, g.seen) = (0, 0);
    }
    let makers =
        if place == Place::Plugins && !searching && g.maker.is_none() { stock::makers(room.all) } else { Vec::new() };
    let view = Rect::from_min_max(
        Pos2::new(right.left(), title.bottom() + 3.0),
        Pos2::new(right.right() - 7.0, right.bottom()),
    );
    // Few makers, or few plugins: no need to go through the makers first.
    if makers.len() > 2 && list.len() > 8 {
        heading(ui.painter(), title, "Makers", card::hue(&place), makers.len());
        if let Some(m) = maker_tiles(ui, view, &makers, room, g) {
            g.maker = Some(m);
            g.reel = Reel::default();
            g.dealt = room.motion.now();
        }
        return out;
    }
    let name =
        if searching { "Found".to_string() } else { g.maker.clone().unwrap_or_else(|| place.title().to_string()) };
    let mut head = title;
    if g.maker.is_some() && !searching {
        let back = Rect::from_min_size(title.min + Vec2::new(0.0, 1.0), Vec2::splat(20.0));
        if round_key(ui, back, "Back to the makers", Glyph::Back, &s).clicked() {
            (g.maker, g.reel, g.dealt) = (None, Reel::default(), room.motion.now());
        }
        head.min.x += 26.0;
    }
    let color = g.maker.as_deref().map_or(card::hue(&place), picture::maker_color);
    heading(ui.painter(), head, &name, color, list.len());
    if list.is_empty() {
        let (a, b) = why_empty(&place, searching);
        nothing(ui.painter(), view, a, b);
        return out;
    }
    let one = (view.width() * 0.52).clamp(84.0, 132.0);
    let columns = if view.width() < 190.0 || list.len() as f32 * (one + GAP) <= view.height() + GAP { 1 } else { 2 };
    let w = (view.width() - GAP * (columns - 1) as f32) / columns as f32;
    // A few cards stand as tall as their pictures want, with room to spare.
    let tall = ((view.height() - 118.0) / list.len() as f32 - GAP).min(w / 1.6).max(one);
    let size = Vec2::new(w, if columns == 1 { tall } else { w * 0.94 });
    let (cards, lines) = lay(room.all, &list, columns, size.y, false);
    // Room under the cards tells about the one last pointed at.
    let spare = view.height() - lines.total;
    let told = spare >= 104.0;
    let up = g.reel.turn(ui, view, &lines, room.motion, Id::new("rack-shelf-up"));
    let kinds = !matches!(place, Place::Built(_)) || searching;
    let deal_ =
        Deal { salt: "shelf", view, up, since: g.dealt, size, chosen: None, numbers: false, tips: !told, kinds };
    for d in deal(ui, room, &list, (&cards, &lines), &deal_) {
        match d {
            Done::Add(n, from) => out.push(got(&room.all[list[n]], from, true)),
            Done::Starred(n) => star(room, list[n]),
            Done::Over(n) | Done::Chosen(n) => g.seen = n,
            Done::Dragged => {}
        }
    }
    gauge(ui.painter(), Rect::from_min_max(view.min, Pos2::new(right.right(), view.bottom())), &lines, up, color);
    if told {
        let r = Rect::from_min_max(Pos2::new(view.left(), view.top() + lines.total + 14.0), view.max);
        if let Some(i) = list.get(g.seen) {
            about(ui.painter(), r, &room.all[*i]);
        }
    }
    if entered && searching {
        let from = Rect::from_min_size(view.min, size);
        out.extend(list.first().map(|i| got(&room.all[*i], from, true)));
    }
    out
}

/// What a card's effect is, in the room under the cards.
fn about(p: &egui::Painter, r: Rect, item: &Item) {
    let p = p.with_clip_rect(r.expand(4.0).intersect(p.clip_rect()));
    let line = [r.left_top(), r.right_top()];
    p.line_segment(line, Stroke::new(1.0, alpha(item.accent, 0.45)));
    let f = paint::font(p.ctx(), "label-bold", 14.0);
    let at = r.min + Vec2::new(0.0, 18.0);
    paint::truncated(&p, at, Align2::LEFT_CENTER, item.name, f, ink(1.0), r.width());
    let f = paint::font(p.ctx(), "label", 11.5);
    let by = format!("{}  \u{b7}  {}", item.kind, item.format());
    let tone = mix(item.accent, card::INK, 0.5);
    paint::truncated(&p, at + Vec2::new(0.0, 17.0), Align2::LEFT_CENTER, &by, f, tone, r.width());
    let f = paint::font(p.ctx(), "label", 12.5);
    let g = p.layout(item.about(), f, ink(0.8), r.width());
    let mut y = at.y + 31.0;
    p.galley(Pos2::new(r.left(), y), g.clone(), ink(0.8));
    y += g.size().y + 14.0;
    if y + 10.0 < r.bottom() {
        let f = paint::font(p.ctx(), "label", 11.0);
        let how = "Double-click to add it, or drag it into the rack";
        p.galley(Pos2::new(r.left(), y), p.layout(how.into(), f, ink(0.6), r.width()), ink(0.6));
    }
}

fn got(item: &Item, from: Rect, stay: bool) -> Got {
    Got { pick: item.pick(), key: item.key(), who: item.portrait(), from, stay }
}

fn star(room: &mut Room, i: usize) {
    let key = room.all[i].key();
    let on = room.lib.starred(&key);
    room.lib.star(&key, !on);
}

/// The makers of the plugins, two to a row.
fn maker_tiles(ui: &mut Ui, view: Rect, makers: &[(&str, usize)], room: &mut Room, g: &mut Gallery) -> Option<String> {
    let columns = if view.width() >= 190.0 { 2 } else { 1 };
    let (gap, h) = (7.0, 44.0);
    let w = (view.width() - gap * (columns - 1) as f32) / columns as f32;
    let rows = makers.len().div_ceil(columns);
    let lines = Lines {
        at: (0..rows).map(|i| (i as f32 * (h + gap), h)).collect(),
        total: rows as f32 * (h + gap) - gap,
        stops: (0..rows).collect(),
    };
    let up = g.reel.turn(ui, view, &lines, room.motion, Id::new("rack-makers-up"));
    let clip = view.expand2(Vec2::new(10.0, 0.0)).intersect(ui.clip_rect());
    let mut layer = ui.new_child(UiBuilder::new().id_salt("rack-makers").max_rect(view));
    layer.set_clip_rect(clip);
    let mut chosen = None;
    let mut b = Batch::new();
    let mut names = Vec::new();
    for (i, (maker, count)) in makers.iter().enumerate() {
        let at = Vec2::new((i % columns) as f32 * (w + gap), (i / columns) as f32 * (h + gap) - up);
        let r = Rect::from_min_size(view.min + at, Vec2::new(w, h));
        if !r.intersects(clip) {
            continue;
        }
        let resp = layer.interact(r.intersect(clip), Id::new(("rack-maker", i)), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Plugins by {maker}")));
        if resp.clicked() {
            chosen = Some(maker.to_string());
        }
        let (t, color) = (paint::touch(ui.ctx(), &resp), picture::maker_color(maker));
        b.shadow(r, 8.0, 6.0 + 8.0 * t.hover, Vec2::new(2.0, 4.0 + 4.0 * t.hover), 0.8);
        b.glow(r, 8.0, 14.0, color, 0.35 * t.hover);
        b.pane(r, 8.0, mix(color, Color32::BLACK, 0.86 - 0.12 * t.hover), 0.96, color, 0.28 + 0.8 * t.hover, t.hover);
        lit::light(ui.ctx(), r.center(), 24.0, color, 0.35 * t.hover, 130.0);
        names.push((r, *maker, *count, color, t.hover));
    }
    b.paint(layer.painter());
    let p = layer.painter();
    for (r, maker, count, color, hover) in names {
        let seal = paint::font(p.ctx(), "label-bold", 17.0);
        let c = Pos2::new(r.left() + 21.0, r.center().y);
        p.text(
            c,
            Align2::CENTER_CENTER,
            picture::monogram(maker),
            seal,
            mix(color, Color32::WHITE, 0.45 + 0.3 * hover),
        );
        let x = r.left() + 40.0;
        let f = paint::font(p.ctx(), "label-bold", 11.5);
        let room = r.right() - x - 5.0;
        paint::truncated(p, Pos2::new(x, r.center().y - 7.0), Align2::LEFT_CENTER, maker, f, ink(1.0), room);
        let f = paint::font(p.ctx(), "label", 10.5);
        let n = if count == 1 { "1 plugin".to_string() } else { format!("{count} plugins") };
        paint::truncated(p, Pos2::new(x, r.center().y + 8.0), Align2::LEFT_CENTER, &n, f, ink(0.66), room);
    }
    let side = Rect::from_min_max(view.min, Pos2::new(view.right() + 7.0, view.bottom()));
    gauge(p, side, &lines, up, card::hue(&Place::Plugins));
    chosen
}

#[derive(Clone, Copy)]
enum Glyph {
    Widen,
    Back,
    Close,
}

/// A small round key with a line drawing on it.
fn round_key(ui: &Ui, r: Rect, what: &str, glyph: Glyph, s: &GearSkin) -> Response {
    let resp = ui.interact(r, ui.id().with(("round", what)), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, what));
    let t = paint::touch(ui.ctx(), &resp);
    let p = ui.painter();
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        paint::glass_key(&mut b, r, r.height() / 2.0, s, t, None);
        b.paint(p);
    } else {
        p.rect_filled(r, CornerRadius::same(12), mix(s.p2, Color32::WHITE, 0.10 * t.hover));
    }
    let (c, d) = (r.center(), r.height() * 0.17);
    let line = Stroke::new(1.7, ink(0.8 + 0.2 * t.hover));
    let seg = |a: Vec2, b: Vec2| {
        p.line_segment([c + a, c + b], line);
    };
    match glyph {
        Glyph::Widen => {
            for k in [1.0, -1.0] {
                let tip = Vec2::new(d * 1.25, -d * 1.25) * k;
                seg(tip * 0.25, tip);
                seg(tip, tip - Vec2::new(d * k, 0.0));
                seg(tip, tip + Vec2::new(0.0, d * k));
            }
        }
        Glyph::Back => {
            seg(Vec2::new(d * 0.5, -d), Vec2::new(-d * 0.6, 0.0));
            seg(Vec2::new(-d * 0.6, 0.0), Vec2::new(d * 0.5, d));
        }
        Glyph::Close => {
            seg(Vec2::splat(-d), Vec2::splat(d));
            seg(Vec2::new(-d, d), Vec2::new(d, -d));
        }
    }
    resp
}

/// The wall's parts for a panel `r`.
struct Plan {
    hero: Rect,
    search: Rect,
    places: Rect,
    makers: Rect,
    pinned: Rect,
    grid: Rect,
    letters: Rect,
    foot: Rect,
}

fn plan(r: Rect, makers: bool) -> Plan {
    let pad = if r.width() < 900.0 { 10.0 } else { 18.0 };
    let inner = r.shrink(pad);
    let hero_w = (r.width() * 0.29).clamp(190.0, 400.0);
    let hero = Rect::from_min_size(inner.min, Vec2::new(hero_w, inner.height()));
    let right = Rect::from_min_max(Pos2::new(hero.right() + pad, inner.top()), inner.max);
    let row = |y: f32, h: f32| Rect::from_min_size(Pos2::new(right.left(), y), Vec2::new(right.width(), h));
    let tight = r.height() < 480.0;
    let gap = if tight { 5.0 } else { 9.0 };
    let search = row(right.top(), 28.0);
    let places = row(search.bottom() + gap, if tight { 27.0 } else { 32.0 });
    let makers = row(places.bottom() + if makers { gap } else { 0.0 }, if makers { 24.0 } else { 0.0 });
    let pinned = row(makers.bottom() + gap * 0.6, 24.0);
    let foot = row(right.bottom() - if tight { 0.0 } else { 16.0 }, if tight { 0.0 } else { 16.0 });
    let grid = Rect::from_min_max(
        pinned.left_bottom() + Vec2::new(0.0, 3.0),
        Pos2::new(right.right() - 24.0, foot.top() - 6.0),
    );
    let letters =
        Rect::from_min_max(Pos2::new(grid.right() + 6.0, grid.top()), Pos2::new(right.right(), grid.bottom()));
    Plan { hero, search, places, makers, pinned, grid, letters, foot }
}

/// The wall over the whole window, below `top`. `None` in return: it closed.
pub fn wall(ctx: &egui::Context, top: f32, room: &mut Room, g: &mut Gallery) -> Vec<Got> {
    let Some(mut w) = g.wall.take() else { return Vec::new() };
    let mut out = Vec::new();
    let screen = ctx.content_rect();
    let come = if room.motion.reduce { 1.0 } else { Curve::Enter.at(room.motion.since(w.opened, 0.26)) };
    let area = egui::Area::new(Id::new("rack-wall"))
        .kind(egui::UiKind::Modal)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .fade_in(false)
        .constrain(false);
    let dim = Color32::from_black_alpha((178.0 * come) as u8);
    let modal = egui::Modal::new(Id::new("rack-wall")).area(area).frame(egui::Frame::NONE).backdrop_color(dim);
    let mut close = false;
    let shown = modal.show(ctx, |ui| {
        let margin = if screen.width() < 900.0 { 6.0 } else { 20.0 };
        let r =
            Rect::from_min_max(Pos2::new(screen.left() + margin, top + margin * 0.5), screen.max - Vec2::splat(margin));
        ui.allocate_rect(r, Sense::hover());
        let mut ui = ui.new_child(UiBuilder::new().id_salt("wall").max_rect(r));
        ui.set_opacity(come);
        close = wall_body(&mut ui, r, room, &mut w, &mut g.sort, &mut g.found[1], &mut out);
    });
    let leave = out.iter().any(|o: &Got| !o.stay);
    if !(close || leave || shown.should_close()) {
        g.wall = Some(w);
    }
    out
}

/// Draws the wall in `r` and works its keys; true when it is to close.
fn wall_body(
    ui: &mut Ui,
    r: Rect,
    room: &mut Room,
    w: &mut Wall,
    sort: &mut Sort,
    found: &mut Found,
    out: &mut Vec<Got>,
) -> bool {
    let s = night(ui);
    let mut close = false;
    let makers = stock::makers(room.all);
    let with_makers = makers.len() > 1 && matches!(w.place, Place::All | Place::Plugins | Place::Built(_));
    let plan = plan(r, with_makers);
    let searching = !w.query.trim().is_empty();
    let asked = Asked {
        place: w.place.clone(),
        query: w.query.trim().to_lowercase(),
        maker: w.maker.clone().filter(|_| with_makers),
        sort: *sort,
        few: false,
    };
    let (list, new) = found.get(room.all, asked, &*room.lib);
    if new {
        w.at = 0;
        w.reel.top = 0;
    }
    w.at = w.at.min(list.len().saturating_sub(1));

    // The glass it all stands on, in the light of the card in hand.
    let accent = list.get(w.at).map_or(s.accent, |i| room.all[*i].accent);
    let p = ui.painter().clone();
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.shadow(r, 18.0, 40.0, Vec2::new(6.0, 18.0), 0.9);
        b.glow(r, 18.0, 30.0, accent, 0.18);
        b.pane(r, 18.0, Color32::from_rgb(0x0a, 0x0b, 0x12), 0.97, accent, 0.55, 0.0);
        b.recess(plan.grid.expand2(Vec2::new(6.0, 5.0)), 12.0, 5.0, Material::matte(Color32::from_rgb(9, 10, 14)));
        b.paint(&p);
    } else {
        p.rect_filled(r, CornerRadius::same(18), Color32::from_rgb(0x10, 0x11, 0x17));
        p.rect_stroke(r, CornerRadius::same(18), Stroke::new(1.0, alpha(accent, 0.6)), egui::StrokeKind::Inside);
    }

    // Search, order, and the way out.
    let mut top = ui.new_child(UiBuilder::new().max_rect(plan.search).layout(Layout::right_to_left(Align::Center)));
    top.spacing_mut().item_spacing.x = 8.0;
    let (x, _) = top.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
    close |= round_key(&top, x, "Close the gallery", Glyph::Close, &s).clicked();
    if room.lib.can_open() && paint::pill_labeled(&mut top, "Library\u{2026}", "Choose plugins", &s).clicked() {
        room.lib.open_library(top.ctx());
        close = true;
    }
    let by = paint::pill_labeled(&mut top, &format!("By {}", sort.label().to_lowercase()), "Order of the cards", &s);
    if by.on_hover_text("Order: shelves, most used, name, newest").clicked() {
        let at = Sort::ALL.iter().position(|x| x == sort).unwrap_or(0);
        *sort = Sort::ALL[(at + 1) % Sort::ALL.len()];
        w.dealt = room.motion.now();
    }
    let field_w = top.available_width() - 8.0;
    let field = field(&mut top, &mut w.query, "Name, maker, kind, or how it sounds", field_w);
    field.widget_info(|| {
        let mut i = WidgetInfo::text_edit(true, "", &w.query, "Name, maker, kind, or how it sounds");
        i.label = Some("Search the gallery".into());
        i
    });
    if std::mem::take(&mut w.seek) {
        field.request_focus();
    }

    // The parts of the gallery; the one shown says its name.
    let mut places = vec![Place::All];
    places.extend(Place::rail(room.builtins));
    places.extend(room.lib.shelves().into_iter().map(|(n, _)| Place::Own(n)));
    let mut x = plan.places.left();
    let h = plan.places.height();
    let pitch = ((plan.places.width() - 96.0) / places.len() as f32 - 5.0).clamp(20.0, h + 6.0);
    for (i, of) in places.iter().enumerate() {
        let on = w.place == *of;
        let id = ui.id().with(("place", i));
        let open = ui.ctx().animate_bool_with_time(id.with("open"), on, if room.motion.reduce { 0.0 } else { 0.18 });
        let f = paint::font(ui.ctx(), "label-bold", 12.0);
        let text = ui.painter().layout_no_wrap(of.title().to_string(), f, Color32::WHITE).size().x;
        let k = Rect::from_min_size(Pos2::new(x, plan.places.top()), Vec2::new(pitch + (text + 12.0) * open, h));
        x = k.right() + 5.0;
        let resp = sign_key(ui, k, id, of, (open > 0.05).then(|| of.title()), on, &s);
        if resp.clicked() {
            w.place = of.clone();
            w.maker = None;
            w.dealt = room.motion.now();
        }
        resp.on_hover_text(of.title());
    }
    if with_makers {
        maker_chips(ui, plan.makers, &makers, w, room.motion.now());
    }

    // The cards.
    let heads = *sort == Sort::Shelves && !searching && !matches!(w.place, Place::Recent | Place::Own(_));
    let want = if r.width() < 900.0 { 104.0 } else { 146.0 };
    let columns = (((plan.grid.width() + GAP) / (want + GAP)) as usize).max(1);
    let cw = (plan.grid.width() - GAP * (columns - 1) as f32) / columns as f32;
    let size = Vec2::new(cw, cw * if r.height() < 480.0 { 0.76 } else { 0.86 });
    let (cards, lines) = lay(room.all, &list, columns, size.y, heads);
    w.columns = columns;
    let step = keys(ui, room, w, &list, (&cards, &lines), plan.grid.height(), &field);
    if let Some(at) = step.reveal {
        let line = cards.iter().position(|l| matches!(l, Line::Cards(r) if r.contains(&at)));
        w.reel.reveal(line.unwrap_or(0), &lines, plan.grid.height());
    }
    let up = w.reel.turn(ui, plan.grid, &lines, room.motion, Id::new("rack-wall-up"));

    // The heading of what is at the top stays there.
    let seen = lines.stops.get(w.reel.top).copied().unwrap_or(0);
    let pinned = cards[..seen.min(cards.len())].iter().rev().find_map(|l| match l {
        Line::Head(t, c, n) => Some((t.clone(), *c, *n)),
        Line::Cards(_) => None,
    });
    let (t, c, n) = pinned.unwrap_or_else(|| {
        let title = if searching { "Found".to_string() } else { w.place.title().to_string() };
        (title, card::hue(&w.place), list.len())
    });
    heading(ui.painter(), plan.pinned, &t, c, n);

    let deal_ = Deal {
        salt: "wall",
        view: plan.grid,
        up,
        since: w.dealt,
        size,
        chosen: Some(w.at),
        numbers: true,
        tips: false,
        kinds: searching || *sort != Sort::Shelves,
    };
    if list.is_empty() {
        let (a, b) = why_empty(&w.place, searching);
        nothing(ui.painter(), plan.grid, a, b);
    }
    let shift = ui.input(|i| i.modifiers.shift);
    // Where a card stands, for one chosen by a key.
    let spot = |n: usize| {
        let i = cards.iter().position(|l| matches!(l, Line::Cards(r) if r.contains(&n))).unwrap_or(0);
        let col = match cards.get(i) {
            Some(Line::Cards(r)) => n - r.start,
            _ => 0,
        };
        let y = lines.at.get(i).map_or(0.0, |l| l.0) - up;
        Rect::from_min_size(plan.grid.min + Vec2::new(col as f32 * (size.x + GAP), y), size)
    };
    let mut add = step.add.map(|(n, stay)| (n, spot(n), stay));
    for d in deal(ui, room, &list, (&cards, &lines), &deal_) {
        match d {
            Done::Chosen(n) => w.at = n,
            Done::Add(n, from) => add = Some((n, from, shift)),
            Done::Starred(n) => star(room, list[n]),
            Done::Over(_) => {}
            // The rack is what it is dragged to.
            Done::Dragged => close = true,
        }
    }
    if step.star {
        if let Some(i) = list.get(w.at) {
            star(room, *i);
        }
    }
    letters(ui, plan.letters, room, &list, (&cards, &lines), w, *sort);
    gauge(
        ui.painter(),
        Rect::from_min_max(plan.grid.min, Pos2::new(plan.grid.right() + 7.0, plan.grid.bottom())),
        &lines,
        up,
        accent,
    );

    // The card in hand.
    if let Some(i) = list.get(w.at) {
        let item = &room.all[*i];
        match hero(ui, plan.hero, item, room, &w.goal, &s) {
            Some(true) => {
                add = Some((
                    w.at,
                    Rect::from_min_size(plan.hero.min, Vec2::new(plan.hero.width(), plan.hero.width() / 1.6)),
                    shift,
                ))
            }
            Some(false) => star(room, *i),
            None => {}
        }
    }
    if plan.foot.height() > 0.0 {
        let text = "Arrows move   \u{b7}   Enter adds   \u{b7}   Shift+Enter adds and stays   \u{b7}   1\u{2013}9 add the first nine   \u{b7}   F favourite   \u{b7}   / search   \u{b7}   Esc closes";
        let f = paint::font(ui.ctx(), "label", 11.0);
        paint::truncated(
            ui.painter(),
            plan.foot.left_center(),
            Align2::LEFT_CENTER,
            text,
            f,
            ink(0.62),
            plan.foot.width(),
        );
    }
    if let Some((why, at)) = &w.note {
        if room.motion.since(*at, 2.4) < 1.0 {
            let note = Rect::from_center_size(
                Pos2::new(plan.grid.center().x, plan.grid.bottom() - 26.0),
                Vec2::new(260.0, 32.0),
            );
            paint::floating(ui.painter(), note, &s, 9);
            let f = paint::font(ui.ctx(), "label-bold", 12.5);
            ui.painter().text(note.center(), Align2::CENTER_CENTER, why, f, ink(1.0));
        }
    }
    if let Some((n, from, stay)) = add.filter(|_| room.editable) {
        match room.full.filter(|_| matches!(w.goal, Goal::Add(_))) {
            Some(why) => w.note = Some((why.into(), room.motion.now())),
            None => out.push(got(&room.all[list[n]], from, stay)),
        }
    }
    close
}

/// What the keys asked of the wall.
#[derive(Default)]
struct Step {
    /// The card to add, and whether the wall stays.
    add: Option<(usize, bool)>,
    star: bool,
    /// Bring this card into view.
    reveal: Option<usize>,
}

fn keys(
    ui: &Ui,
    room: &Room,
    w: &mut Wall,
    list: &[usize],
    lines: (&[Line], &Lines),
    view: f32,
    field: &Response,
) -> Step {
    let mut step = Step::default();
    let ctx = ui.ctx();
    let focused = ctx.memory(|m| m.focused());
    let typing = field.has_focus() || field.lost_focus();
    let on_card =
        list.get(w.at).is_some_and(|i| focused == Some(Id::new(("gallery-card", "wall", &room.all[*i].key()))));
    if focused.is_some() && !typing && !on_card || egui::Popup::is_any_open(ctx) {
        return step;
    }
    let pressed = |k: Key| ui.input(|i| i.key_pressed(k));
    let mods = ui.input(|i| i.modifiers);
    if !typing && (pressed(Key::Slash) || (mods.command && pressed(Key::F))) {
        // The character itself comes with the same press.
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Text(t) if t == "/")));
        field.request_focus();
        return step;
    }
    if list.is_empty() {
        return step;
    }
    let row_of = |n: usize| lines.0.iter().position(|l| matches!(l, Line::Cards(r) if r.contains(&n)));
    let vertical = |w: &Wall, by: i32, rows: usize| -> usize {
        let Some(from) = row_of(w.at) else { return w.at };
        let col = match &lines.0[from] {
            Line::Cards(r) => w.at - r.start,
            Line::Head(..) => 0,
        };
        let stops = &lines.1.stops;
        let at = stops.iter().position(|s| *s == from).unwrap_or(0) as i32;
        let to = (at + by * rows as i32).clamp(0, stops.len() as i32 - 1) as usize;
        match &lines.0[stops[to]] {
            Line::Cards(r) => (r.start + col).min(r.end - 1),
            Line::Head(..) => w.at,
        }
    };
    let page = lines.1.stops.first().map_or(1, |s| ((view + GAP) / (lines.1.at[*s].1 + GAP)) as usize).max(1);
    let plain = !mods.command && !mods.alt;
    let mut to = w.at;
    if plain {
        to = if pressed(Key::ArrowDown) {
            vertical(w, 1, 1)
        } else if pressed(Key::ArrowUp) {
            vertical(w, -1, 1)
        } else if pressed(Key::PageDown) {
            vertical(w, 1, page)
        } else if pressed(Key::PageUp) {
            vertical(w, -1, page)
        } else {
            to
        };
        if !typing {
            to = if pressed(Key::ArrowRight) {
                (to + 1).min(list.len() - 1)
            } else if pressed(Key::ArrowLeft) {
                to.saturating_sub(1)
            } else if pressed(Key::Home) {
                0
            } else if pressed(Key::End) {
                list.len() - 1
            } else {
                to
            };
            step.star = pressed(Key::F);
        }
    }
    if to != w.at {
        w.at = to;
        step.reveal = Some(to);
        if on_card {
            ctx.memory_mut(|m| focused.map(|f| m.surrender_focus(f)));
        }
    }
    if pressed(Key::Enter) && !mods.command {
        step.add = Some((w.at, mods.shift));
        if typing && mods.shift {
            // A single line of text gives up the cursor on Enter.
            field.request_focus();
        }
    }
    const DIGITS: [Key; 9] =
        [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    // While a name is typed the digits are part of it: Alt makes them keys.
    if (!typing && !mods.command) || mods.matches_logically(Modifiers::ALT) {
        if let Some(n) = DIGITS.iter().position(|k| pressed(*k)).filter(|n| *n < list.len()) {
            step.add = Some((n, mods.shift));
        }
    }
    step
}

/// The makers in a row: a click shows one's plugins only.
fn maker_chips(ui: &mut Ui, r: Rect, makers: &[(&str, usize)], w: &mut Wall, now: f64) {
    let mut row = ui.new_child(UiBuilder::new().id_salt("wall-makers").max_rect(r));
    row.style_mut().always_scroll_the_only_direction = true;
    ScrollArea::horizontal()
        .id_salt("wall-makers")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(&mut row, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let every: usize = makers.iter().map(|m| m.1).sum();
                let all = std::iter::once((None, every)).chain(makers.iter().map(|(m, n)| (Some(*m), *n)));
                for (maker, count) in all {
                    let on = w.maker.as_deref() == maker;
                    let color = maker.map_or(card::hue(&Place::Plugins), picture::maker_color);
                    let name = maker.unwrap_or("Every maker");
                    let resp = chip(ui, name, count, color, on);
                    let what = if maker.is_some() { format!("Only {name}") } else { name.to_string() };
                    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, &what));
                    if resp.clicked() {
                        w.maker = maker.filter(|_| !on).map(str::to_string);
                        w.dealt = now;
                    }
                }
            });
        });
}

fn chip(ui: &mut Ui, text: &str, count: usize, color: Color32, on: bool) -> Response {
    let f = paint::font(ui.ctx(), "label-bold", 11.5);
    let g = ui.painter().layout_no_wrap(text.to_string(), f, Color32::PLACEHOLDER);
    let small = paint::font(ui.ctx(), "label", 10.5);
    let n = ui.painter().layout_no_wrap(count.to_string(), small, Color32::PLACEHOLDER);
    let w = g.size().x + n.size().x + 34.0;
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let t = paint::touch(ui.ctx(), &resp);
    let p = ui.painter();
    let k = if on { 1.0 } else { 0.35 * t.hover };
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        b.shadow(r, 11.0, 4.0, Vec2::new(1.0, 2.0), 0.6);
        b.glow(r, 11.0, 10.0, color, 0.35 * k);
        b.pane(r, 11.0, mix(color, Color32::BLACK, 0.88 - 0.30 * k), 0.97, color, 0.16 + 0.55 * k, t.hover);
        b.paint(p);
    } else {
        p.rect_filled(r, CornerRadius::same(11), mix(color, Color32::BLACK, 0.82 - 0.35 * k));
    }
    p.circle_filled(Pos2::new(r.left() + 11.0, r.center().y), 3.0, color);
    let at = Pos2::new(r.left() + 19.0, r.center().y);
    let width = g.size().x;
    p.galley(at - Vec2::new(0.0, g.size().y / 2.0), g, ink(0.95));
    let at = at + Vec2::new(width + 6.0, -n.size().y / 2.0 + 0.5);
    p.galley(at, n, ink(0.65));
    resp
}

/// A to Z at the side: the letters there are cards for.
fn letters(ui: &Ui, r: Rect, room: &Room, list: &[usize], lines: (&[Line], &Lines), w: &mut Wall, sort: Sort) {
    let by_maker = sort == Sort::Shelves;
    let plugins = list.iter().filter(|i| room.all[**i].is_plugin()).count();
    if !w.query.trim().is_empty() || !matches!(sort, Sort::Shelves | Sort::Name) || plugins < 12 {
        return;
    }
    let initial = |i: usize| {
        let item = &room.all[i];
        let of = if by_maker { item.by() } else { item.name };
        of.chars().next().map(|c| if c.is_alphabetic() { c.to_uppercase().next().unwrap_or(c) } else { '#' })
    };
    let mut marks: Vec<(char, usize)> = Vec::new();
    for (n, i) in list.iter().enumerate().filter(|(_, i)| !by_maker || room.all[**i].is_plugin()) {
        if let Some(c) = initial(*i).filter(|c| !marks.iter().any(|m| m.0 == *c)) {
            marks.push((c, n));
        }
    }
    let pitch = (r.height() / marks.len().max(1) as f32).min(19.0);
    let from = r.center().y - pitch * marks.len() as f32 / 2.0;
    let line_of = |n: usize| lines.0.iter().position(|l| matches!(l, Line::Cards(r) if r.contains(&n))).unwrap_or(0);
    let top = lines.1.stops.get(w.reel.top).copied().unwrap_or(0);
    let here = marks.iter().rposition(|(_, n)| line_of(*n) <= top);
    for (i, (c, n)) in marks.iter().enumerate() {
        let k = Rect::from_min_size(Pos2::new(r.left(), from + i as f32 * pitch), Vec2::new(r.width(), pitch));
        let resp = ui.interact(k, ui.id().with(("letter", *c)), Sense::click());
        let on = here == Some(i);
        resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, format!("Jump to {c}")));
        let held = ui.input(|i| i.pointer.primary_down()) && ui.rect_contains_pointer(k);
        if resp.clicked() || held {
            w.at = *n;
            let line = line_of(*n);
            w.reel.top = lines.1.stops.iter().position(|s| *s == line).unwrap_or(0);
        }
        let hover = paint::touch(ui.ctx(), &resp).hover;
        let color = picture::maker_color(room.all[list[*n]].maker);
        let size = (if on { 13.0f32 } else { 10.5 }).min(pitch + 1.0);
        let f = paint::font(ui.ctx(), "label-bold", size);
        if on || hover > 0.0 {
            let spot = Rect::from_center_size(k.center(), Vec2::splat(pitch.min(17.0)));
            ui.painter().rect_filled(spot, CornerRadius::same(5), alpha(color, if on { 0.35 } else { 0.2 * hover }));
        }
        ui.painter().text(k.center(), Align2::CENTER_CENTER, c, f, ink(if on { 1.0 } else { 0.62 + 0.38 * hover }));
    }
}

/// The card in hand, large: true to add it, false to star it.
fn hero(ui: &mut Ui, r: Rect, item: &Item, room: &mut Room, goal: &Goal, s: &GearSkin) -> Option<bool> {
    let key = item.key();
    let id = Id::new(("wall-hero", &key));
    let come = room.motion.tween_from(id, 0.0, 1.0, Curve::Enter, 0.30);
    let (who, accent) = (item.portrait(), item.accent);
    let tight = r.height() < 420.0;
    let h = (r.width() / 1.6).min(r.height() * if tight { 0.42 } else { 0.5 });
    let art = Rect::from_min_size(r.min, Vec2::new(r.width(), h));
    let p = ui.painter().clone();
    let mut b = Batch::new();
    b.shadow(art, 14.0, 20.0, Vec2::new(5.0, 12.0), 0.9);
    b.glow(art, 14.0, 44.0, accent, 0.34 * come);
    b.paint(&p);
    lit::light(ui.ctx(), art.center(), 90.0, accent, 0.30 * come, r.width() * 1.2);
    let resp = ui.interact(art, ui.id().with("hero-art"), Sense::hover());
    let near = ui.ctx().animate_bool_with_time(resp.id.with("near"), resp.hovered() && !room.motion.reduce, 0.2);
    let pointer = ui.ctx().pointer_hover_pos();
    let mut lean = Lean::toward(art, pointer, near * 0.7);
    lean.grow *= 0.94 + 0.06 * come;
    let light = Light { power: 1.05 + 0.15 * near, fade: come, foot: 0.0, zoom: 1.0, whole: true };
    picture::paint(&p, art, 14.0, &lean, &who, light);
    let mut b = Batch::new();
    b.fade(1.0 - near).pane(art, 14.0, mix(accent, Color32::BLACK, 0.8), 0.10, accent, 1.6, come);
    b.glass(art, 14.0, 1.0);
    b.paint(&p);
    picture::glint(&p, art, 14.0, &lean, pointer, near);
    picture::rim(
        &p,
        art.shrink(0.75),
        14.0,
        &lean,
        Stroke::new(1.6, alpha(mix(accent, Color32::WHITE, 0.25), 0.35 + 0.65 * near)),
    );

    // Its photo, if it has none; a newer one under the pointer.
    let photo = room.lib.photo(&key).filter(|_| room.editable);
    let over = ui.rect_contains_pointer(art);
    if let Some(photo) = photo.filter(|p| *p != Photo::Taken || over) {
        let at = Rect::from_center_size(Pos2::new(art.center().x, art.bottom() - 22.0), Vec2::new(120.0, 26.0));
        let pill = ui
            .scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    let text = match photo {
                        Photo::Missing(_) => "Take photo",
                        Photo::Coming => "Taking photos\u{2026}",
                        Photo::Taken => "New photo",
                    };
                    ui.add_enabled_ui(photo != Photo::Coming, |ui| {
                        paint::pill_labeled(ui, text, &format!("Take a photo of {}", item.name), s)
                    })
                    .inner
                })
                .inner
            })
            .inner;
        if pill.clicked() {
            room.lib.take_photo(&key);
        }
        let why = match photo {
            Photo::Missing(Some(why)) => format!("The last try failed: {why}."),
            _ => "The plugin is opened briefly, out of sight.".into(),
        };
        pill.on_hover_text(why);
    }

    // The keys at the foot.
    let foot = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - if tight { 32.0 } else { 42.0 }), r.max);
    let star_r = Rect::from_min_max(Pos2::new(foot.right() - foot.height(), foot.top()), foot.max);
    let add_r = Rect::from_min_max(foot.min, Pos2::new(star_r.left() - 8.0, foot.bottom()));
    let what = match (goal, &room.target) {
        (Goal::Replace { name, .. }, _) => format!("Replace {name}"),
        (_, Some(bus)) => format!("Add to {bus}"),
        _ => "Add".to_string(),
    };
    let mut act = None;
    let on = room.editable && room.target.is_some();
    let add = ui.add_enabled_ui(on, |ui| ui.interact(add_r, id.with("add"), Sense::click())).inner;
    add.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, &what));
    if add.clicked() {
        act = Some(true);
    }
    let starred = room.lib.starred(&key);
    let star = ui.interact(star_r, id.with("star"), Sense::click());
    star.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, starred, "Favourite"));
    if star.clicked() {
        act = Some(false);
    }
    let (ta, ts): (Touch, Touch) = (paint::touch(ui.ctx(), &add), paint::touch(ui.ctx(), &star));
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        paint::glass_key(&mut b, add_r, 10.0, s, ta, on.then_some(accent));
        paint::glass_key(&mut b, star_r, 10.0, s, ts, None);
        b.paint(&p);
        lit::light(ui.ctx(), add_r.center(), 26.0, accent, 0.15 + 0.3 * ta.hover, 170.0);
    } else {
        p.rect_filled(add_r, CornerRadius::same(10), if on { accent } else { s.p2 });
        p.rect_filled(star_r, CornerRadius::same(10), s.p2);
    }
    let f = paint::font(ui.ctx(), "label-bold", 14.0);
    let text = if on { skins::ink_on(mix(accent, Color32::BLACK, 0.12)) } else { ink(0.5) };
    paint::truncated(&p, add_r.center(), Align2::CENTER_CENTER, &what, f, text, add_r.width() - 14.0);
    card::star(&p, star_r.center(), star_r.height() * 0.24, if starred { card::GOLD } else { ink(0.7) }, starred);

    // What it is.
    let p =
        p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(r.right(), foot.top() - 6.0)).intersect(p.clip_rect()));
    let slide = (1.0 - come) * 14.0;
    let mut y = art.bottom() + if tight { 16.0 } else { 26.0 };
    let left = r.left() + 2.0 + slide;
    let size = if tight { 17.0 } else { (r.width() * 0.078).clamp(19.0, 27.0).round() };
    let f = paint::font(ui.ctx(), "label-bold", size);
    paint::truncated(&p, Pos2::new(left, y), Align2::LEFT_CENTER, item.name, f, ink(come), r.width() - 4.0);
    y += size * 0.5 + 11.0;
    let f = paint::font(ui.ctx(), "label", 12.5);
    let by = format!("{}  \u{b7}  {}", item.kind, item.by());
    let tone = alpha(mix(accent, card::INK, 0.45), come);
    paint::truncated(&p, Pos2::new(left, y), Align2::LEFT_CENTER, &by, f, tone, r.width() - 4.0);
    y += 14.0;
    let uses = room.lib.uses(&key);
    let mut facts = vec![item.format().to_string()];
    if let What::Builtin(e) = item.what {
        let frames = (e.latency)(48_000.0);
        facts.push(if frames == 0 { "No latency".into() } else { format!("{:.1} ms", frames as f64 / 48.0) });
        let n = e.params.iter().filter(|p| !p.read_only).count();
        facts.push(format!("{n} control{}", if n == 1 { "" } else { "s" }));
    }
    if uses > 0 {
        facts.push(if uses == 1 { "Used once".into() } else { format!("Used {uses} times") });
    }
    let mut x = left;
    let f = paint::font(ui.ctx(), "label-bold", 11.0);
    let mut b = Batch::new();
    let mut texts = Vec::new();
    for fact in facts {
        let g = p.layout_no_wrap(fact, f.clone(), ink(0.9 * come));
        let w = g.size().x + 16.0;
        if x + w > r.right() {
            x = left;
            y += 25.0;
        }
        let tag = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 20.0));
        b.fade(come).pane(tag, 6.0, mix(accent, Color32::BLACK, 0.80), 0.95, accent, 0.3, 0.0);
        texts.push((tag.center() - g.size() / 2.0, g));
        x += w + 6.0;
    }
    b.paint(&p);
    texts.into_iter().for_each(|(at, g)| {
        p.galley(at, g, ink(1.0));
    });
    y += 30.0;
    let f = paint::font(ui.ctx(), "label", if tight { 12.0 } else { 13.5 });
    let g = p.layout(item.about(), f, ink(0.80 * come), r.width() - 6.0);
    p.galley(Pos2::new(left, y), g, ink(0.8));
    act
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(rows: usize, h: f32) -> Lines {
        Lines { at: (0..rows).map(|i| (i as f32 * h, h)).collect(), total: rows as f32 * h, stops: (0..rows).collect() }
    }

    #[test]
    fn a_list_stops_where_the_rest_of_it_shows() {
        let l = lines(10, 50.0);
        assert_eq!((l.last(200.0), l.last(1_000.0), l.last(30.0)), (6, 0, 9));
        assert_eq!(Lines::default().last(100.0), 0);
    }

    #[test]
    fn a_line_is_brought_into_view_by_as_little_as_it_takes() {
        let l = lines(10, 50.0);
        let mut r = Reel::default();
        r.reveal(3, &l, 200.0);
        assert_eq!(r.top, 0, "it shows already");
        r.reveal(4, &l, 200.0);
        assert_eq!(r.top, 1);
        r.reveal(9, &l, 200.0);
        assert_eq!(r.top, 6);
        r.reveal(5, &l, 200.0);
        assert_eq!(r.top, 5);
    }

    #[test]
    fn the_walls_parts_keep_apart_at_every_size() {
        for (w, h) in [(700.0, 350.0), (1_160.0, 700.0), (1_560.0, 860.0), (2_500.0, 1_300.0)] {
            for makers in [false, true] {
                let r = Rect::from_min_size(Pos2::new(10.0, 60.0), Vec2::new(w, h));
                let p = plan(r, makers);
                let parts = [p.hero, p.search, p.places, p.pinned, p.grid, p.letters];
                for (i, a) in parts.iter().enumerate() {
                    assert!(r.contains_rect(*a) && a.is_positive(), "{w} x {h}: part {i} {a:?}");
                    for b in &parts[i + 1..] {
                        let both = a.intersect(*b);
                        assert!(both.width() <= 0.01 || both.height() <= 0.01, "{w} x {h}: {a:?} {b:?}");
                    }
                }
                assert!(p.grid.height() > 170.0, "{w} x {h}: room for two rows, {}", p.grid.height());
            }
        }
    }
}
