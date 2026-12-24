//! The deck: the plugins no one has decided on, one large card at a time.

use std::collections::HashSet;

use confluence_api::{Keep, Library, LibraryPlugin};
use eframe::egui::{
    self, epaint::TextShape, Align2, Color32, Id, Key, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2, WidgetInfo,
    WidgetType,
};

use super::model::{ago, kind_of, size_text, MakerColors};
use super::parts::{self, ink, Stand};
use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Motion, POP, SETTLE};
use crate::gear::paint::{self, alpha, mix};
use crate::gear::skins::GearSkin;

const FLIGHT: f32 = 0.42;
/// A card dragged this far is decided.
const FAR: f32 = 120.0;
const KEEP: Color32 = Color32::from_rgb(0x18, 0xe0, 0x82);
const REST: Color32 = Color32::from_rgb(0xff, 0x4a, 0x55);

/// A card that was decided, on its way off the table.
struct Flown {
    name: String,
    color: Color32,
    to: Keep,
    from: Rect,
    start: f64,
}

#[derive(Default)]
pub struct Deck {
    /// Put back under the deck, by path, the last one last.
    skipped: Vec<String>,
    /// The next decision is for all of this maker's that wait.
    maker: bool,
    drag: f32,
    flown: Vec<Flown>,
    kept: u32,
    rested: u32,
    /// Cards dealt, so each new top card slides in.
    dealt: u64,
}

pub enum Move {
    /// These become `keep`.
    Decide(Vec<usize>, Keep),
    /// This one is to be photographed.
    Photo(usize),
    Leave,
}

/// What waits for a decision, in the order it is dealt: the new ones, then
/// those kept only because they were there; the most used first.
pub fn waiting(lib: &Library) -> Vec<usize> {
    let mut out: Vec<usize> = (0..lib.plugins.len()).filter(|i| open(&lib.plugins[*i])).collect();
    out.sort_by_key(|i| {
        let p = &lib.plugins[*i];
        (p.keep != Keep::Undecided, std::cmp::Reverse(p.projects), p.maker.to_lowercase(), *i)
    });
    out
}

/// Where the picture of `one` is on its card `q`.
fn window(ctx: &egui::Context, q: Rect, one: &LibraryPlugin) -> Rect {
    let tight = q.height() < 230.0;
    let u = (q.height() / 330.0).max(1.0);
    let pad = if tight { 18.0 } else { 26.0 * u };
    let high = q.height() - 2.0 * pad - if tight { 70.0 } else { 106.0 * u };
    let photo = crate::photos::has(ctx, crate::photos::key_of(one));
    let wide = (high * if photo { 1.55 } else { 1.15 }).min(q.width() * 0.52);
    Rect::from_min_size(Pos2::new(q.right() - pad - wide, q.top() + pad), Vec2::new(wide, high))
}

fn open(p: &LibraryPlugin) -> bool {
    p.keep == Keep::Undecided || !p.decided
}

impl Deck {
    fn queue(&self, lib: &Library) -> Vec<usize> {
        let mut out = waiting(lib);
        let skipped: HashSet<&str> = self.skipped.iter().map(String::as_str).collect();
        out.retain(|i| !skipped.contains(lib.plugins[*i].path.as_str()));
        // Skipped ones come round again, the first skipped first.
        out.extend(self.skipped.iter().filter_map(|s| lib.plugins.iter().position(|p| p.path == *s && open(p))));
        out
    }

    pub fn moving(&self) -> bool {
        !self.flown.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        lib: &Library,
        colors: &MakerColors,
        now_secs: u64,
        keys: bool,
        s: &GearSkin,
        motion: &mut Motion,
    ) -> Option<Move> {
        let ctx = ui.ctx().clone();
        let p = ui.painter().with_clip_rect(r);
        let queue = self.queue(lib);
        let small = r.height() < 420.0;
        let now = motion.now();
        self.flown.retain(|f| ((now - f.start) as f32) < FLIGHT);
        let foot = 54.0;
        let table = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - foot));
        self.piles(&ctx, &p, table, s, small);
        let mut out = None;
        let Some(&top) = queue.first() else {
            let c = table.center();
            self.flying(&p, motion);
            let bold = paint::font(&ctx, "label-bold", 24.0);
            p.text(c - Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, "All decided", bold, ink(1.0));
            let text = "What you install from now on is dealt here.";
            p.text(c + Vec2::new(0.0, 14.0), Align2::CENTER_CENTER, text, paint::font(&ctx, "label", 14.0), ink(0.7));
            let at = Rect::from_center_size(c + Vec2::new(0.0, 54.0), Vec2::new(150.0, 30.0));
            let back = ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                paint::pill_lit(ui, "Back to the wall", "All decided: back to the wall", true, s)
            });
            let leave = back.inner.clicked() || (keys && ui.input(|i| i.key_pressed(Key::Escape)));
            return leave.then_some(Move::Leave);
        };
        let one = &lib.plugins[top];
        let same: Vec<usize> =
            queue.iter().copied().filter(|i| !one.maker.is_empty() && lib.plugins[*i].maker == one.maker).collect();
        self.maker &= same.len() > 1;

        // The cards under it.
        let size = Vec2::new(
            (r.width() * 0.62).clamp(280.0, 470.0),
            (table.height() - if small { 30.0 } else { 76.0 }).clamp(170.0, 330.0),
        );
        // A large window has a larger card.
        let size = size * (table.height() / 700.0).min(r.width() / 1250.0).clamp(1.0, 1.7);
        let home = Rect::from_center_size(table.center() + Vec2::new(0.0, if small { 4.0 } else { 10.0 }), size);
        for (k, i) in queue.iter().enumerate().skip(1).take(3).collect::<Vec<_>>().into_iter().rev() {
            let k = motion.spring(Id::new(("deck-under", i)), k as f32, SETTLE);
            let q = home.scale_from_center(1.0 - 0.055 * k).translate(Vec2::new(0.0, -(size.y * 0.062) * k));
            let color = mix(colors.of(&lib.plugins[*i].maker), Color32::BLACK, (0.22 * k).min(0.7));
            self.pane(&p, q, color, &Stand { on: 0.8, dim: (0.25 * k).min(1.0), ..Stand::default() }, s);
        }

        // The card itself: it follows the pointer sideways.
        let color = colors.of(&one.maker);
        let id = Id::new("deck-card");
        let hold = ui.interact(home.translate(Vec2::new(self.drag, 0.0)), id, Sense::click_and_drag());
        let label = format!("{}, card on top", super::spoken(one));
        hold.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, &label));
        let slide = Id::new("deck-slide");
        if hold.dragged() {
            self.drag += hold.drag_delta().x;
            motion.snap(slide, self.drag, POP);
        } else if !hold.drag_stopped() {
            self.drag = motion.spring(slide, 0.0, POP);
        }
        let warm = motion.spring(id.with("warm"), f32::from(u8::from(hold.hovered())), SETTLE);
        let press = motion.spring(id.with("press"), f32::from(u8::from(hold.is_pointer_button_down_on())), SETTLE);
        let deal = motion.spring_from(id.with(self.dealt), if self.dealt == 0 { 1.0 } else { 0.0 }, 1.0, POP);
        let lean = (self.drag / FAR).clamp(-1.3, 1.3);
        let q = home
            .translate(Vec2::new(self.drag, lean.abs() * 10.0 - (1.0 - deal) * size.y * 0.06))
            .scale_from_center(0.945 + 0.055 * deal);
        let st =
            Stand { on: 1.0, hover: warm, press: press * 0.4, rise: lean.abs().min(1.0) * 0.5, ..Stand::default() };
        let q = st.rect(q);
        if let Some(way) = (lean.abs() > 0.05).then_some(if lean > 0.0 { KEEP } else { REST }) {
            lit::light(&ctx, q.center_bottom() + Vec2::new(0.0, 44.0), 60.0, way, 1.1 * lean.abs().min(1.0), 420.0);
        }
        lit::light(&ctx, q.center_bottom() + Vec2::new(0.0, 40.0), 60.0, color, 0.8 + 0.4 * warm, 460.0);
        self.pane(&p, q, color, &st, s);
        self.card(&p, q, lib, color, top, &same, now_secs, lean, warm);
        self.flying(&p, motion);
        let art = window(&ctx, q, one);
        let bare = one.without_photo().next().is_some();
        if super::can_photograph(one) && self.drag == 0.0 && (bare || ui.rect_contains_pointer(art)) {
            let at = Rect::from_center_size(Pos2::new(art.center().x, art.bottom() - 20.0), Vec2::new(94.0, 26.0));
            let text = if bare { "Take photo" } else { "New photo" };
            let pill = ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                paint::pill_labeled(ui, text, &format!("Take a photo of {}", one.name), s)
            });
            if pill.inner.clicked() || (keys && ui.input(|i| i.modifiers.is_none() && i.key_pressed(Key::P))) {
                out = Some(Move::Photo(top));
            }
        }

        // Keys, the drag, and the row of buttons.
        let mut act = None;
        if hold.drag_stopped() && self.drag.abs() > FAR {
            act = Some(if self.drag > 0.0 { "keep" } else { "rest" });
        }
        if keys {
            let hit = |k: &[Key]| ui.input(|i| i.modifiers.is_none() && k.iter().any(|k| i.key_pressed(*k)));
            for (keys, what) in [
                (&[Key::ArrowRight, Key::K][..], "keep"),
                (&[Key::ArrowLeft, Key::R][..], "rest"),
                (&[Key::ArrowUp][..], "skip"),
                (&[Key::ArrowDown, Key::M][..], "maker"),
                (&[Key::Escape][..], "leave"),
            ] {
                if hit(keys) {
                    act = Some(what);
                }
            }
        }
        let row = Rect::from_center_size(
            Pos2::new(r.center().x, r.bottom() - foot / 2.0),
            Vec2::new((r.width() - 16.0).min(620.0), 36.0),
        );
        let many =
            if self.maker { format!("Only {}", one.name) } else { format!("All {} of {}", same.len(), one.maker) };
        let buttons = [
            ("Rest", "\u{2190} R", "rest", Some(REST)),
            (many.as_str(), "\u{2193} M", "maker", None),
            ("Skip", "\u{2191}", "skip", None),
            ("Keep", "\u{2192} K", "keep", Some(KEEP)),
        ];
        let shares = [0.2, 0.42, 0.18, 0.2];
        let mut x = row.left();
        for ((name, key, what, color), share) in buttons.into_iter().zip(shares) {
            let b = Rect::from_min_size(Pos2::new(x, row.top()), Vec2::new(row.width() * share - 8.0, row.height()));
            x += row.width() * share;
            let can = what != "maker" || same.len() > 1;
            if self.button(ui, b, if can { name } else { "The only one of its maker" }, key, color, can, s, motion) {
                act = Some(what);
            }
        }
        match act {
            Some("keep" | "rest") => {
                let keep = if act == Some("keep") { Keep::Kept } else { Keep::Resting };
                let these = if self.maker { same } else { vec![top] };
                if !motion.reduce {
                    for (n, i) in these.iter().take(8).enumerate() {
                        let (name, color) = (lib.plugins[*i].name.clone(), colors.of(&lib.plugins[*i].maker));
                        let from = if n == 0 { q } else { home };
                        self.flown.push(Flown { name, color, to: keep, from, start: now + 0.045 * n as f64 });
                    }
                }
                *if keep == Keep::Kept { &mut self.kept } else { &mut self.rested } += these.len() as u32;
                self.next(motion);
                out = Some(Move::Decide(these, keep));
            }
            Some("skip") => {
                self.skipped.retain(|s| *s != one.path);
                self.skipped.push(one.path.clone());
                self.next(motion);
            }
            Some("maker") if same.len() > 1 => {
                self.maker = !self.maker;
                motion.wake();
            }
            Some("leave") if self.maker => {
                self.maker = false;
                motion.wake();
            }
            Some("leave") => out = Some(Move::Leave),
            _ => {}
        }
        out
    }

    fn next(&mut self, motion: &mut Motion) {
        self.maker = false;
        self.drag = 0.0;
        motion.snap(Id::new("deck-slide"), 0.0, POP);
        self.dealt += 1;
        motion.wake();
    }

    fn pane(&self, p: &Painter, r: Rect, color: Color32, st: &Stand, s: &GearSkin) {
        let mut b = Batch::new();
        parts::pane(&mut b, r, 20.0, color, st, s);
        b.paint(p);
    }

    /// All that is known about plugin `i`.
    #[allow(clippy::too_many_arguments)]
    fn card(
        &self,
        p: &Painter,
        q: Rect,
        lib: &Library,
        color: Color32,
        i: usize,
        same: &[usize],
        now: u64,
        lean: f32,
        warm: f32,
    ) {
        let one = &lib.plugins[i];
        let ctx = p.ctx();
        let bright = mix(color, Color32::WHITE, 0.30);
        let tight = q.height() < 230.0;
        let u = (q.height() / 330.0).max(1.0);
        let pad = if tight { 18.0 } else { 26.0 * u };
        let kind = kind_of(one);
        let from = q.bottom() - pad - if tight { 62.0 } else { 88.0 * u };
        let art = window(ctx, q, one);
        parts::picture(p, art, 10.0 * u, one, color, 1.0, warm, true);
        let x = q.left() + pad;
        let room = art.left() - x - 12.0;
        let maker = if one.maker.is_empty() { "Maker not said" } else { &one.maker };
        let top = q.top() + pad;
        let head = |y: f32, text: &str, size: f32, bold: bool, c: Color32| {
            let f = paint::font(ctx, if bold { "label-bold" } else { "label" }, size);
            paint::truncated(p, Pos2::new(x, y), Align2::LEFT_TOP, text, f, c, room);
        };
        let what = if self.maker { format!("All {} that wait", same.len()) } else { one.name.clone() };
        head(top, maker, if tight { 12.0 } else { 14.0 * u }, true, bright);
        head(top + if tight { 16.0 } else { 20.0 * u }, &what, if tight { 21.0 } else { 28.0 * u }, true, ink(1.0));
        let state = match (one.keep, one.added) {
            (Keep::Undecided, 1..) => format!("New, {}", ago(one.added, now)),
            (Keep::Undecided, 0) => "Not decided".into(),
            _ => "Kept so far: nobody asked you".into(),
        };
        let state = if self.maker {
            let names: Vec<&str> = same.iter().take(6).map(|i| lib.plugins[*i].name.as_str()).collect();
            names.join(", ")
        } else {
            state
        };
        let f = paint::font(ctx, "label", if tight { 11.5 } else { 13.0 * u });
        let mut job = egui::text::LayoutJob::simple(state, f, ink(0.75), room);
        job.wrap.max_rows = if tight { 2 } else { 4 };
        p.galley(Pos2::new(x, top + if tight { 43.0 } else { 58.0 * u }), p.layout_job(job), ink(0.75));
        // The facts, in two rows.
        let learnt = lib.learned.at > 0;
        let used = match one.projects {
            0 if !learnt => "Not read yet".into(),
            0 => "None of yours".into(),
            1 => "1 project".into(),
            n => format!("{n} projects"),
        };
        let facts = [
            ("Kind", kind.label().to_string()),
            ("Used in", used),
            ("Last used", if one.last_used > 0 { ago(one.last_used, now) } else { "\u{2013}".into() }),
            ("Format", format!("{} {}", one.format.label(), one.version)),
            ("Size", size_text(one.bytes)),
            ("In the mix", if one.in_use.is_empty() { "No".into() } else { one.in_use.join(", ") }),
        ];
        let (cw, rh) = ((q.width() - 2.0 * pad) / 3.0, if tight { 34.0 } else { 46.0 * u });
        for (n, (k, v)) in facts.iter().enumerate() {
            let at = Pos2::new(x + cw * (n % 3) as f32, from + rh * (n / 3) as f32);
            p.text(at, Align2::LEFT_TOP, *k, paint::font(ctx, "label", 11.0 * u), alpha(bright, 0.9));
            let f = paint::font(ctx, "label-bold", if tight { 12.5 } else { 14.5 * u });
            paint::truncated(p, at + Vec2::new(0.0, 13.0 * u), Align2::LEFT_TOP, v, f, ink(0.96), cw - 8.0);
        }
        // Where it is being pushed to.
        if lean.abs() > 0.08 {
            let (text, c) = if lean > 0.0 { ("KEEP", KEEP) } else { ("REST", REST) };
            let at = if lean > 0.0 {
                q.left_center() + Vec2::new(70.0, 0.0)
            } else {
                q.right_center() - Vec2::new(70.0, 0.0)
            };
            let k = (lean.abs() * 1.2).min(1.0);
            let stamp = Rect::from_center_size(at, Vec2::new(104.0, 40.0));
            p.rect_filled(stamp, 8.0, alpha(Color32::BLACK, 0.55 * k));
            p.rect_stroke(stamp, 8.0, Stroke::new(2.5, alpha(c, k)), egui::StrokeKind::Inside);
            p.text(at, Align2::CENTER_CENTER, text, paint::font(ctx, "label-bold", 22.0), alpha(c, k));
        }
    }

    /// Cards on their way to a pile, turning.
    fn flying(&self, p: &Painter, motion: &mut Motion) {
        for f in &self.flown {
            let t = motion.since(f.start, FLIGHT);
            let way = if f.to == Keep::Kept { 1.0 } else { -1.0 };
            let go = t * t * (1.6 - 0.6 * t);
            let c = f.from.center() + Vec2::new(way * go * 900.0, -70.0 * (t * 2.6).sin() + 240.0 * go);
            let r = Rect::from_center_size(c, f.from.size() * (1.0 - 0.42 * go));
            let k = 1.0 - (t - 0.55).max(0.0) / 0.45;
            let angle = way * go * 0.75;
            parts::turned(p, r, 18.0, angle, f.color, k);
            let g =
                p.layout_no_wrap(f.name.clone(), paint::font(p.ctx(), "label-bold", 24.0 * (1.0 - 0.4 * go)), ink(k));
            let rot = egui::emath::Rot2::from_angle(angle);
            let at = c + rot * (-g.size() / 2.0);
            p.add(TextShape::new(at, g, ink(k)).with_angle(angle));
            lit::light(
                p.ctx(),
                Pos2::new(c.x, r.bottom() + 20.0),
                40.0,
                if way > 0.0 { KEEP } else { REST },
                0.9 * k,
                300.0,
            );
        }
    }

    fn piles(&self, ctx: &egui::Context, p: &Painter, r: Rect, s: &GearSkin, small: bool) {
        if r.width() < 640.0 {
            return;
        }
        for (n, text, c, x) in [
            (self.rested, "Resting", REST, r.left() + r.width() * 0.09),
            (self.kept, "Kept", KEEP, r.right() - r.width() * 0.09),
        ] {
            let size = Vec2::new(86.0, 62.0) * if small { 0.8 } else { 1.0 };
            let at = Pos2::new(x, r.center().y + 10.0);
            for k in 0..n.min(5) {
                let q = Rect::from_center_size(at - Vec2::new(0.0, 5.0 * k as f32), size);
                let color = mix(c, Color32::BLACK, 0.45 - 0.05 * k as f32);
                let st = Stand { on: 1.0, dim: 0.5, ..Stand::default() };
                let mut b = Batch::new();
                parts::pane(&mut b, q, 9.0, color, &st, s);
                b.paint(p);
            }
            if n == 0 {
                p.rect_stroke(
                    Rect::from_center_size(at, size),
                    9.0,
                    Stroke::new(1.5, alpha(c, 0.35)),
                    egui::StrokeKind::Inside,
                );
            }
            let up = 5.0 * n.min(5).saturating_sub(1) as f32;
            p.text(
                at - Vec2::new(0.0, up),
                Align2::CENTER_CENTER,
                n.to_string(),
                paint::font(ctx, "label-bold", 24.0),
                ink(if n > 0 { 1.0 } else { 0.4 }),
            );
            p.text(
                at + Vec2::new(0.0, size.y / 2.0 + 14.0),
                Align2::CENTER_CENTER,
                text,
                paint::font(ctx, "label-bold", 13.0),
                alpha(mix(c, Color32::WHITE, 0.3), 0.95),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        ui: &mut Ui,
        r: Rect,
        name: &str,
        key: &str,
        color: Option<Color32>,
        can: bool,
        s: &GearSkin,
        motion: &mut Motion,
    ) -> bool {
        let id = Id::new(("deck-button", key));
        let resp = ui.interact(r, id, if can { Sense::click() } else { Sense::hover() });
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, can, name));
        let warm = motion.spring(id.with("warm"), f32::from(u8::from(can && resp.hovered())), SETTLE);
        let press = motion.spring(id.with("press"), f32::from(u8::from(resp.is_pointer_button_down_on())), POP);
        let tint = color.unwrap_or(Color32::from_rgb(0x4a, 0x6c, 0xff));
        let st = Stand { on: if can { 1.0 } else { 0.0 }, hover: warm, press, ..Stand::default() };
        let q = st.rect(r);
        let p = ui.painter();
        let mut b = Batch::new();
        b.recess(r.expand(2.0), 12.0, 3.0, Material::plastic(parts::dark(s)));
        parts::pane(&mut b, q, 10.0, tint, &st, s);
        b.paint(p);
        let k = if can { 1.0 } else { 0.45 };
        let keyed = p.text(
            Pos2::new(q.right() - 10.0, q.center().y),
            Align2::RIGHT_CENTER,
            key,
            paint::font(ui.ctx(), "label", 11.0),
            ink(0.75 * k),
        );
        let room = keyed.left() - q.left() - 16.0;
        paint::truncated(
            p,
            Pos2::new(q.left() + 11.0, q.center().y),
            Align2::LEFT_CENTER,
            name,
            paint::font(ui.ctx(), "label-bold", 13.5),
            ink(k),
            room,
        );
        can && resp.clicked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ones_are_dealt_first_and_skipped_ones_come_round() {
        let p = |name: &str, keep, decided, projects| LibraryPlugin {
            path: name.into(),
            name: name.into(),
            keep,
            decided,
            projects,
            ..Default::default()
        };
        let lib = Library {
            plugins: vec![
                p("old", Keep::Kept, false, 9),
                p("mine", Keep::Kept, true, 9),
                p("new", Keep::Undecided, false, 0),
                p("new-used", Keep::Undecided, false, 2),
                p("gone", Keep::Resting, true, 0),
            ],
            ..Default::default()
        };
        assert_eq!(waiting(&lib), [3, 2, 0]);
        let deck = Deck { skipped: vec!["new-used".into(), "mine".into()], ..Default::default() };
        assert_eq!(deck.queue(&lib), [2, 0, 3]);
    }
}
