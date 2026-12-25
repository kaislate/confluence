//! The Stage screen: the show, read from two metres away and driven by one
//! key. The song and part being played, what comes next, the setlist, the time
//! since the part began and the levels going out.
//!
//! The engine holds the setlist and the position; this screen shows them and
//! asks for moves. It does not know when a part began before the window saw it
//! begin, so it says so instead of guessing.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use confluence_api::{byte_db, Action, MeterFrame, SetlistState, Song, State, Trigger};
use eframe::egui::{self, Align, Align2, Color32, Id, Key, Layout, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use crate::gear::lit::{self, Batch, Material};
use crate::gear::motion::{Curve, Motion, ENTER, SETTLE};
use crate::gear::oled_meter;
use crate::gear::paint;
use crate::gear::skins::{ink_on, shift, GearSkin, DEVICE_PALETTE};

/// A place in the setlist: (song, part), both from 0.
pub type Pos = (usize, usize);

/// A move through the setlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Next,
    Previous,
    /// This part (from 0) of the current song.
    Part(usize),
}

/// What the screen asks of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageAction {
    Go(Pos),
    OpenActions,
    FullScreen(bool),
}

/// Where the show is, if a part was chosen and still exists.
pub fn position(s: &SetlistState) -> Option<Pos> {
    find(&s.songs, s.song.as_deref()?, s.part.as_deref()?)
}

fn find(songs: &[Song], song: &str, part: &str) -> Option<Pos> {
    let i = songs.iter().position(|x| x.name == song)?;
    Some((i, songs[i].parts.iter().position(|p| p == part)?))
}

/// The names at `at`.
pub fn names(songs: &[Song], at: Pos) -> Option<(&str, &str)> {
    let song = songs.get(at.0)?;
    Some((&song.name, song.parts.get(at.1)?))
}

/// Where `go` leads from `at`: parts follow one another across songs, the
/// first part follows no position, and the ends are ends (`None`).
pub fn target(songs: &[Song], at: Option<Pos>, go: Move) -> Option<Pos> {
    let first_from = |i: usize| (i..songs.len()).find(|i| !songs[*i].parts.is_empty()).map(|i| (i, 0));
    match (go, at) {
        (Move::Next, None) => first_from(0),
        (Move::Next, Some((s, p))) if p + 1 < songs.get(s)?.parts.len() => Some((s, p + 1)),
        (Move::Next, Some((s, _))) => first_from(s + 1),
        (Move::Previous, None) => None,
        (Move::Previous, Some((s, p))) if p > 0 => Some((s, p - 1)),
        (Move::Previous, Some((s, _))) => {
            (0..s.min(songs.len())).rev().find(|i| !songs[*i].parts.is_empty()).map(|i| (i, songs[i].parts.len() - 1))
        }
        // Before the show starts, the first song is the one on screen.
        (Move::Part(p), at) => {
            let s = at.map_or(0, |a| a.0);
            (p < songs.get(s)?.parts.len()).then_some((s, p))
        }
    }
}

/// The move a key makes. Pedals that send arrows or page keys work too.
pub fn key_move(key: Key) -> Option<Move> {
    const DIGITS: [Key; 9] =
        [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    match key {
        Key::Space | Key::ArrowRight | Key::PageDown => Some(Move::Next),
        Key::ArrowLeft | Key::PageUp => Some(Move::Previous),
        _ => DIGITS.iter().position(|d| *d == key).map(Move::Part),
    }
}

/// The time since the current part began, as this window saw it.
#[derive(Default)]
pub struct Clock {
    at: Option<(String, String)>,
    since: Option<Instant>,
    /// A position (or none) has been seen: a change from it is a beginning.
    seen: bool,
}

impl Clock {
    /// Follows the engine's position. The first one seen began at an unknown time.
    pub fn follow(&mut self, at: Option<(&str, &str)>, now: Instant) {
        let same = self.at.as_ref().map(|(s, p)| (s.as_str(), p.as_str())) == at;
        if self.seen && same {
            return;
        }
        self.at = at.map(|(s, p)| (s.to_string(), p.to_string()));
        self.since = (self.seen && at.is_some()).then_some(now);
        self.seen = true;
    }

    /// The current part was started again (its position did not change).
    pub fn restart(&mut self, song: &str, part: &str, now: Instant) {
        if self.at.as_ref().is_some_and(|(s, p)| s == song && p == part) {
            self.since = Some(now);
        }
    }

    pub fn elapsed(&self, now: Instant) -> Option<Duration> {
        self.since.map(|t| now.saturating_duration_since(t))
    }
}

/// "0:07", "12:34", "1:02:03"; dashes when unknown.
pub fn elapsed_text(d: Option<Duration>) -> String {
    let Some(s) = d.map(|d| d.as_secs()) else { return "-:--".into() };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A move asked for counts as made for this long, so a second press goes on
/// from it and not from where the engine still was.
const ASKED_FOR: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct ScreenState {
    pub clock: Clock,
    asked: Option<(String, String, Instant)>,
    /// The song the setlist last scrolled to.
    scrolled_to: Option<usize>,
}

impl ScreenState {
    /// Follows the engine's setlist; call every frame, whatever is on screen.
    pub fn follow(&mut self, s: &SetlistState, now: Instant) {
        let at = position(s).and_then(|p| names(&s.songs, p));
        self.clock.follow(at, now);
        let over = |(song, part, t): &(String, String, Instant)| {
            at == Some((song.as_str(), part.as_str())) || now.saturating_duration_since(*t) >= ASKED_FOR
        };
        if self.asked.as_ref().is_some_and(over) {
            self.asked = None;
        }
    }

    /// A move was sent to the engine.
    pub fn ask(&mut self, song: &str, part: &str, now: Instant) {
        self.asked = Some((song.to_string(), part.to_string(), now));
    }

    /// The engine refused a move.
    pub fn refused(&mut self) {
        self.asked = None;
    }

    /// Where the next move starts from: the last one asked for, else the engine's.
    pub fn from(&self, s: &SetlistState) -> Option<Pos> {
        let asked = self.asked.as_ref().and_then(|(song, part, _)| find(&s.songs, song, part));
        asked.or_else(|| position(s))
    }
}

/// What the engine will do on reaching a part: the scene its action lists
/// recall, with the morph, and how many other actions run.
pub fn effects(state: &State, song: &str, part: &str) -> Option<String> {
    let here = |t: &Trigger| matches!(t, Trigger::SongPart { song: s, part: p } if s == song && p == part);
    let mut said = Vec::new();
    let mut others = 0;
    for a in state.action_lists.iter().filter(|l| here(&l.trigger)).flat_map(|l| &l.actions) {
        match a {
            Action::RecallScene { name } => {
                let morph = state.scenes.iter().find(|s| s.name == *name).map_or(0, |s| s.morph_ms);
                said.push(match morph {
                    0 => format!("Scene {name}"),
                    ms => format!("Scene {name} over {} s", ms as f32 / 1000.0),
                });
            }
            Action::Wait { .. } => {}
            _ => others += 1,
        }
    }
    if others > 0 {
        said.push(format!("{others} action{}", if others == 1 { "" } else { "s" }));
    }
    (!said.is_empty()).then(|| said.join(" \u{b7} "))
}

/// A part's colour: the same name has the same one in every song, so a chorus
/// is known by its colour before it is read.
pub fn part_color(songs: &[Song], part: &str) -> Color32 {
    let mut seen: Vec<&str> = Vec::new();
    for p in songs.iter().flat_map(|s| &s.parts) {
        if p == part {
            break;
        }
        if !seen.contains(&p.as_str()) {
            seen.push(p);
        }
    }
    DEVICE_PALETTE[seen.len() % DEVICE_PALETTE.len()]
}

/// Where everything goes, and the scale its type and gaps take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Places {
    pub now: Rect,
    pub parts: Rect,
    pub previous: Rect,
    pub next: Rect,
    pub list: Rect,
    pub unit: f32,
    pub gap: f32,
}

/// Lays the screen out in `r`: 1 `unit` is a point in the window the app opens with.
pub fn places(r: Rect) -> Places {
    let unit = (r.width() / 1100.0).min(r.height() / 610.0).clamp(0.6, 4.0);
    let gap = 12.0 * unit;
    let inner = r.shrink(gap);
    let foot = (inner.height() * 0.22).max(56.0);
    let row = (inner.height() * 0.15).max(34.0);
    let side = (inner.width() * 0.26).max(170.0);
    let foot_top = inner.bottom() - foot;
    let split = inner.right() - side - gap;
    let row_top = foot_top - gap - row;
    let turn = inner.left() + (inner.width() - gap) * 0.3;
    Places {
        now: Rect::from_min_max(inner.min, Pos2::new(split, row_top - gap)),
        parts: Rect::from_min_max(Pos2::new(inner.left(), row_top), Pos2::new(split, foot_top - gap)),
        previous: Rect::from_min_max(Pos2::new(inner.left(), foot_top), Pos2::new(turn, inner.bottom())),
        next: Rect::from_min_max(Pos2::new(turn + gap, foot_top), inner.max),
        list: Rect::from_min_max(Pos2::new(split + gap, inner.top()), Pos2::new(inner.right(), foot_top - gap)),
        unit,
        gap,
    }
}

/// `n` pads filling `r`: one row while they stay `least` wide, else the
/// fewest rows that keep it, as long as a row is `least / 3` tall.
pub fn pads(r: Rect, n: usize, least: f32, gap: f32) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let width = |cols: usize| (r.width() - gap * (cols - 1) as f32) / cols as f32;
    let height = |rows: usize| (r.height() - gap * (rows - 1) as f32) / rows as f32;
    let mut rows = 1;
    while width(n.div_ceil(rows)) < least && rows < n && height(rows + 1) >= least / 3.0 {
        rows += 1;
    }
    let cols = n.div_ceil(rows);
    let size = Vec2::new(width(cols), height(rows));
    (0..n)
        .map(|i| {
            let at = Vec2::new((i % cols) as f32 * (size.x + gap), (i / cols) as f32 * (size.y + gap));
            Rect::from_min_size(r.min + at, size)
        })
        .collect()
}

/// The size for text `width` wide at `max` so it fits `room`: whole points
/// (each size is rasterized once), and not under half of `max`, where the
/// text is cut instead.
pub fn fit_size(width: f32, room: f32, max: f32) -> f32 {
    if width <= room {
        return max.floor().max(1.0);
    }
    (max * room / width).max(max * 0.5).floor().max(1.0)
}

/// One device's outputs that something is routed to: (channel, peak dB, clipped).
#[derive(Clone, Debug, PartialEq)]
pub struct OutMeter {
    pub name: String,
    pub channels: Vec<(u32, f32, bool)>,
}

/// The outputs to meter: devices, not effect sends, and only what is in use.
pub fn out_meters(state: &State, frame: Option<&MeterFrame>) -> Vec<OutMeter> {
    let used: HashSet<u32> = state.points.iter().filter(|p| !p.mute).map(|p| p.output).collect();
    let level = |c: u32| {
        let f = frame?;
        let m = f.outputs.get(c.checked_sub(f.first_output)? as usize)?;
        Some((byte_db(m[0]), f.clipped_out.contains(&c)))
    };
    let devices = state.slots.iter().filter(|s| !s.is_bus() && s.online);
    devices
        .filter_map(|s| {
            let channels: Vec<_> = (s.first_output..s.first_output + s.outputs)
                .filter(|c| used.contains(c))
                .map(|c| {
                    let (db, clip) = level(c).unwrap_or((f32::NEG_INFINITY, false));
                    (c, db, clip)
                })
                .collect();
            (!channels.is_empty()).then(|| OutMeter { name: crate::names::device(s, &s.name, true), channels })
        })
        .collect()
}

/// How the meters fit: the bar's width, whether every channel has a bar (else
/// one per device, its loudest), and how many devices are shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarFit {
    pub bar: f32,
    pub every_channel: bool,
    pub shown: usize,
}

/// Room a device's name needs, and the gap between devices, per unit.
const NAME_W: f32 = 76.0;
const DEVICE_GAP: f32 = 18.0;
/// The gap between a device's bars, as a part of a bar.
const BAR_GAP: f32 = 0.22;

/// How wide a device with `n` bars is.
fn device_width(n: usize, bar: f32, unit: f32) -> f32 {
    (bar * (n as f32 + BAR_GAP * n.saturating_sub(1) as f32)).max(NAME_W * unit)
}

pub fn fit_bars(channels: &[usize], width: f32, unit: f32) -> BarFit {
    let total = |bar: f32| {
        channels.iter().map(|n| device_width(*n, bar, unit)).sum::<f32>()
            + DEVICE_GAP * unit * channels.len().saturating_sub(1) as f32
    };
    let most = 52.0 * unit;
    let mut bar = most;
    while bar >= 5.0 {
        if total(bar) <= width {
            return BarFit { bar, every_channel: true, shown: channels.len() };
        }
        bar *= 0.9;
    }
    let each = (NAME_W + DEVICE_GAP) * unit;
    let shown = (((width + DEVICE_GAP * unit) / each).floor() as usize).clamp(1, channels.len().max(1));
    BarFit { bar: most, every_channel: false, shown: shown.min(channels.len()) }
}

/// Text in one line at up to `max` points, smaller to fit `room`, cut last.
#[allow(clippy::too_many_arguments)]
fn fitted(p: &egui::Painter, at: Pos2, align: Align2, text: &str, family: &str, max: f32, color: Color32, room: f32) {
    let f = paint::font(p.ctx(), family, max.floor().max(1.0));
    let natural = p.layout_no_wrap(text.to_string(), f, Color32::PLACEHOLDER).size().x;
    let f = paint::font(p.ctx(), family, fit_size(natural, room, max));
    paint::truncated(p, at, align, text, f, color, room);
}

/// The finish for raised keys here: candy moulds devices in their colour, and
/// these are not devices.
fn neutral(s: &GearSkin) -> GearSkin {
    if s.mould {
        GearSkin { ink: s.ground_ink, p3: shift(s.bed, -0.1), ..GearSkin::moulded(s.bed) }
    } else {
        *s
    }
}

/// How a key is drawn.
#[derive(Clone, Copy, PartialEq)]
enum Face {
    Raised,
    /// Filled with a colour: the current part, or Next.
    Lit(Color32),
    /// Sunk: it leads nowhere.
    Off,
}

/// A key's body over `r`; returns where to letter it (it sinks when pressed)
/// and the ink that reads on it.
#[allow(clippy::too_many_arguments)]
fn key(
    ui: &egui::Ui,
    resp: &egui::Response,
    r: Rect,
    s: &GearSkin,
    face: Face,
    radius: f32,
    motion: &mut Motion,
) -> (Rect, Color32) {
    let p = ui.painter();
    let sense = if face == Face::Off || !resp.sense.senses_click() { 0.0 } else { 1.0 };
    let lift = motion.spring(resp.id.with("lift"), sense * if resp.hovered() { 1.0 } else { 0.0 }, SETTLE);
    let press = if resp.is_pointer_button_down_on() { sense } else { 0.0 };
    let press = motion.spring(resp.id.with("press"), press, SETTLE);
    let r = r.translate(Vec2::new(0.0, 2.0 * press));
    let body = neutral(s);
    let ink = match face {
        Face::Raised => {
            paint::panel_lifted(p, r, &body, None, lift - press, radius as u8);
            body.text(body.ink, 1.0)
        }
        Face::Lit(c) => {
            paint::panel_lifted(p, r, &body, None, lift - press, radius as u8);
            if lit::on(p.ctx()) {
                let mut b = Batch::new();
                b.glow(r, radius, 30.0, c, 0.34);
                let m = Material { rough: 0.4, ..Material::plastic(shift(c, -0.06 * press)) };
                b.lamp(r, radius, 7.0, 5.0 - 3.0 * press, m, c, 0.12, 1.0);
                b.paint(p);
                lit::light(p.ctx(), r.center_bottom(), 150.0, c, 0.2, (r.width() * 1.1).clamp(160.0, 620.0));
            } else {
                // Lit from above, no further from `c` than its ink still reads on.
                paint::rounded_shade(p, r, radius, |q, _, _| {
                    let t = (q.y - r.top()) / r.height().max(1.0);
                    shift(c, 0.12 - 0.12 * t - 0.06 * press)
                });
            }
            ink_on(c)
        }
        Face::Off => {
            paint::recess(p, r, s, radius as u8);
            s.text(s.ground_ink, 0.6)
        }
    };
    if resp.has_focus() {
        paint::selection_ring(p, r.shrink(2.0), s, ink);
    }
    (r, ink)
}

fn sense(editable: bool) -> Sense {
    if editable {
        Sense::click()
    } else {
        Sense::hover()
    }
}

/// Draws the screen; `editable` is false while the engine is away, and `full`
/// true in full screen.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    state: &State,
    meters: Option<&MeterFrame>,
    st: &mut ScreenState,
    s: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    full: bool,
) -> Vec<StageAction> {
    let r = ui.max_rect();
    paint::ground(ui.painter(), r, s);
    let songs = &state.setlist.songs;
    if target(songs, None, Move::Next).is_none() {
        return empty(ui, r, s);
    }
    let l = places(r);
    let at = position(&state.setlist);
    let mut out = Vec::new();
    now_playing(ui, &l, state, meters, st, at, s, motion);
    part_row(ui, &l, songs, at, s, motion, editable, &mut out);
    setlist(ui, &l, songs, at, st, s, motion, editable, full, &mut out);
    let from = st.from(&state.setlist);
    turn(ui, &l, state, from, false, s, motion, editable, &mut out);
    turn(ui, &l, state, from, true, s, motion, editable, &mut out);
    out
}

/// No songs: what a setlist is and where to make one.
fn empty(ui: &mut egui::Ui, r: Rect, s: &GearSkin) -> Vec<StageAction> {
    let c = r.center() - Vec2::new(0.0, 30.0);
    let say = |ui: &mut egui::Ui, y: f32, text: &str, size: f32, bold: bool, k: f32| {
        let at = Rect::from_center_size(c + Vec2::new(0.0, y), Vec2::new(r.width() - 24.0, size * 1.4));
        let label = ui.interact(at, Id::new(("stage-empty", text)), Sense::hover());
        label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
        let family = if bold { "label-bold" } else { "label" };
        let ink = s.text(s.ground_ink, k);
        fitted(ui.painter(), at.center(), Align2::CENTER_CENTER, text, family, size, ink, at.width());
    };
    say(ui, -30.0, "No setlist yet", 34.0, true, 1.0);
    say(ui, 14.0, "A setlist is your songs in order, each with its parts: Verse, Chorus, Bridge.", 15.0, false, 0.85);
    say(ui, 38.0, "Add songs under Setlist in the Actions window, then play the show from here.", 15.0, false, 0.85);
    let row = Rect::from_center_size(c + Vec2::new(0.0, 80.0), Vec2::new(160.0, paint::PILL_H));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(Layout::top_down(Align::Center)));
    if paint::pill(&mut child, "Open Actions", s).clicked() {
        vec![StageAction::OpenActions]
    } else {
        Vec::new()
    }
}

/// The display: the song, the part, how long it has run, and the levels.
#[allow(clippy::too_many_arguments)]
fn now_playing(
    ui: &mut egui::Ui,
    l: &Places,
    state: &State,
    meters: Option<&MeterFrame>,
    st: &ScreenState,
    at: Option<Pos>,
    s: &GearSkin,
    motion: &mut Motion,
) {
    let songs = &state.setlist.songs;
    let now = Instant::now();
    let elapsed = at.and_then(|_| st.clock.elapsed(now));
    let playing = at.and_then(|a| names(songs, a));
    let (u, r) = (l.unit, l.now);
    paint::oled_well(ui.painter(), r, s);
    let glass = ui.interact(r, Id::new("stage-now"), Sense::hover());
    let said = match playing {
        Some((song, part)) => format!("Now: {song}, {part}"),
        None => "Ready to start".to_string(),
    };
    glass.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &said));

    let p = ui.painter_at(r.shrink(4.0));
    // A new part comes in from the side of what is to come.
    let k = motion.tween_from(Id::new(("stage-now", at)), 0.0, 1.0, Curve::Enter, ENTER);
    if let Some((_, part)) = playing {
        let c = part_color(songs, part);
        let wash = Rect::from_min_max(r.min, Pos2::new(r.left() + r.width() * 0.7, r.bottom())).shrink(4.0);
        paint::fade(&p, wash, paint::alpha(c, 0.26 + 0.3 * (1.0 - k)), Color32::TRANSPARENT, false);
        let bar = Rect::from_min_size(r.min + Vec2::splat(4.0), Vec2::new(8.0 * u, r.height() - 8.0));
        let mut b = Batch::new();
        b.glow(bar, 3.0, 46.0 * u, c, 0.35 + 0.65 * (1.0 - k));
        b.lamp(bar, 3.0, 2.0, 2.0, Material::plastic(c), c, 0.7 + 0.8 * (1.0 - k), 1.0);
        b.paint(&p);
        if !lit::on(ui.ctx()) {
            p.rect_filled(bar, egui::CornerRadius::same(3), c);
        }
        let reach = r.height() * (0.9 + 1.2 * (1.0 - k));
        lit::light(ui.ctx(), Pos2::new(r.left() + r.width() * 0.8 * (1.0 - k), r.center().y), 80.0, c, 0.8, reach);
        // The change itself: a band of its light goes across.
        if k < 1.0 {
            let x = r.left() + r.width() * 1.2 * k;
            let w = r.width() * 0.22;
            let band = paint::alpha(c, 0.55 * (1.0 - k));
            let (a, m, z) = (Pos2::new(x - w, r.top()), Pos2::new(x, r.bottom()), Pos2::new(x + 0.2 * w, r.bottom()));
            paint::fade(&p, Rect::from_min_max(a, m), Color32::TRANSPARENT, band, false);
            paint::fade(&p, Rect::from_min_max(Pos2::new(x, r.top()), z), band, Color32::TRANSPARENT, false);
        }
    }
    let inner = Rect::from_min_max(r.min + Vec2::new(28.0, 14.0) * u, r.max - Vec2::new(20.0, 12.0) * u);
    let (w, h) = (inner.width(), inner.height());
    let white = Color32::from_rgb(0xf4, 0xf4, 0xf6);
    let dim = Color32::from_rgb(0xb4, 0xb6, 0xbe);
    let time_w = w * 0.27;

    let (count, song, part) = match (at, playing) {
        (Some(a), Some((song, part))) => (format!("Song {} of {}", a.0 + 1, songs.len()), song, part),
        _ => (
            format!("{} song{}", songs.len(), if songs.len() == 1 { "" } else { "s" }),
            "Press Space to start",
            "Ready",
        ),
    };
    let small = (15.0 * u).max(12.0);
    fitted(&p, inner.left_top(), Align2::LEFT_TOP, &count, "label-bold", small, dim, w - time_w);
    let left = |y: f32| Pos2::new(inner.left(), inner.top() + y);
    let song_y = small * 1.3 + h * 0.07;
    fitted(&p, left(song_y), Align2::LEFT_CENTER, song, "label-bold", h * 0.13, dim, w - time_w - l.gap);
    let part_at = left(h * 0.46) + Vec2::new((1.0 - k) * 48.0 * u, 0.0);
    fitted(&p, part_at, Align2::LEFT_CENTER, part, "label-bold", h * 0.38, paint::alpha(white, k), w);

    // How long the part has run.
    let text = elapsed_text(elapsed);
    let time = Rect::from_min_size(Pos2::new(inner.right() - time_w, inner.top()), Vec2::new(time_w, h * 0.22));
    if playing.is_some() {
        let ink = if elapsed.is_some() { s.oled } else { dim };
        fitted(&p, time.right_center(), Align2::RIGHT_CENTER, &text, "oled", h * 0.28, ink, time_w);
        let label = ui.interact(time, Id::new("stage-time"), Sense::hover());
        let said = match elapsed {
            Some(_) => format!("In this part for {text}"),
            None => "This part began before the window opened".to_string(),
        };
        label.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &said));
        label.on_hover_text(&said);
    }
    if let Some(e) = elapsed {
        // The next second.
        ui.ctx().request_repaint_after(Duration::from_millis(1005 - u64::from(e.subsec_millis())));
    }
    let levels = Rect::from_min_max(left(h * 0.68), inner.max);
    level_bars(ui, &p, levels, &out_meters(state, meters), u, dim, motion);
}

/// Segmented level bars, a run per device with its name under it.
fn level_bars(ui: &egui::Ui, p: &egui::Painter, r: Rect, outs: &[OutMeter], u: f32, ink: Color32, motion: &mut Motion) {
    let resp = ui.interact(r, Id::new("stage-levels"), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Output levels"));
    let size = (13.0 * u).max(11.0);
    let label = paint::font(p.ctx(), "label-bold", size.floor());
    if outs.is_empty() {
        let text = "Nothing is routed to an output";
        paint::truncated(p, r.left_bottom(), Align2::LEFT_BOTTOM, text, label, ink, r.width());
        return;
    }
    let counts: Vec<usize> = outs.iter().map(|o| o.channels.len()).collect();
    let more = |n: usize| format!("+{n}");
    let mut fit = fit_bars(&counts, r.width(), u);
    if fit.shown < outs.len() {
        fit = fit_bars(&counts, r.width() - 40.0 * u, u);
    }
    let bars = Rect::from_min_max(r.min, Pos2::new(r.right(), r.bottom() - size * 1.4));
    let rows = ((bars.height() / (7.0 * u)) as usize).clamp(5, 24);
    let mut mesh = egui::epaint::Mesh::default();
    let mut x = r.left();
    for o in &outs[..fit.shown] {
        let loudest = |a: (u32, f32, bool), b: &(u32, f32, bool)| (a.0, a.1.max(b.1), a.2 || b.2);
        let one = [o.channels[1..].iter().fold(o.channels[0], loudest)];
        let channels: &[(u32, f32, bool)] = if fit.every_channel { &o.channels } else { &one };
        for (i, (c, db, clip)) in channels.iter().enumerate() {
            let (level, hold) = motion.ppm(Id::new(("stage-level", *c)), *db);
            let (level, hold) = (paint::meter_frac(level), paint::meter_frac(hold));
            let left = x + i as f32 * fit.bar * (1.0 + BAR_GAP);
            let bar = Rect::from_min_max(Pos2::new(left, bars.top()), Pos2::new(left + fit.bar, bars.bottom()));
            oled_meter::led_run(&mut mesh, bar, rows, level, hold, *clip, true);
            if level > 0.05 {
                let top = Pos2::new(bar.center().x, bar.bottom() - bar.height() * level);
                lit::light(p.ctx(), top, 70.0 * u, oled_meter::led_color(level), 0.3 * level, 200.0 * u);
            }
        }
        let width = device_width(channels.len(), fit.bar, u);
        let at = Pos2::new(x, r.bottom());
        paint::truncated(p, at, Align2::LEFT_BOTTOM, &o.name, label.clone(), ink, width);
        x += width + DEVICE_GAP * u;
    }
    p.add(oled_meter::finished(p.ctx(), mesh));
    if fit.shown < outs.len() {
        p.text(Pos2::new(x, r.bottom()), Align2::LEFT_BOTTOM, more(outs.len() - fit.shown), label, ink);
    }
}

/// The current song's parts, each a key.
#[allow(clippy::too_many_arguments)]
fn part_row(
    ui: &mut egui::Ui,
    l: &Places,
    songs: &[Song],
    at: Option<Pos>,
    s: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    out: &mut Vec<StageAction>,
) {
    let song = at.map_or(0, |a| a.0);
    let Some(parts) = songs.get(song).map(|s| &s.parts) else { return };
    let u = l.unit;
    for (i, (r, part)) in pads(l.parts, parts.len(), 96.0 * u, 8.0 * u).into_iter().zip(parts).enumerate() {
        let current = at == Some((song, i));
        let resp = ui.interact(r, Id::new(("stage-part", i)), sense(editable));
        let label = format!("Part {}: {part}", i + 1);
        resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, editable, current, &label));
        if resp.clicked() {
            out.push(StageAction::Go((song, i)));
        }
        let c = part_color(songs, part);
        let radius = (10.0 * u).min(r.height() / 3.0);
        let (r, ink) = key(ui, &resp, r, s, if current { Face::Lit(c) } else { Face::Raised }, radius, motion);
        let p = ui.painter();
        // The part's colour, along the foot of the keys that are not lit in it.
        if !current {
            let foot = Rect::from_min_max(
                Pos2::new(r.left() + radius, r.bottom() - 8.0 * u),
                Pos2::new(r.right() - radius, r.bottom() - 4.0 * u),
            );
            if lit::on(ui.ctx()) {
                let mut b = Batch::new();
                b.glow(foot, 2.0, 10.0 * u, c, 0.4);
                b.lamp(foot, 2.0, 1.4, 1.2, Material::plastic(c), c, 0.6, 1.0);
                b.paint(p);
            } else {
                p.rect_filled(foot, egui::CornerRadius::same(2), c);
            }
        }
        let mut left = r.left() + 12.0 * u;
        let y = r.center().y - 2.0 * u;
        // Its number key, while there is one and there is room to say it.
        if i < 9 && r.width() > 80.0 {
            let f = paint::font(ui.ctx(), "label-bold", (13.0 * u).max(11.0).floor());
            p.text(Pos2::new(left, y), Align2::LEFT_CENTER, format!("{}", i + 1), f, ink);
            left += (18.0 * u).max(14.0);
        }
        let room = r.right() - 8.0 * u - left;
        let size = (26.0 * u).min(r.height() * 0.5).max(13.0);
        fitted(p, Pos2::new(left, y), Align2::LEFT_CENTER, part, "label-bold", size, ink, room);
    }
}

/// The songs in order: the one being played raised, the ones before it dimmed.
#[allow(clippy::too_many_arguments)]
fn setlist(
    ui: &mut egui::Ui,
    l: &Places,
    songs: &[Song],
    at: Option<Pos>,
    st: &mut ScreenState,
    s: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    full: bool,
    out: &mut Vec<StageAction>,
) {
    let (u, r) = (l.unit, l.list);
    paint::recess(ui.painter(), r, s, (14.0 * u) as u8);
    let head_h = (34.0 * u).max(paint::PILL_H + 6.0);
    let head = Rect::from_min_size(r.min, Vec2::new(r.width(), head_h)).shrink2(Vec2::new(12.0, 3.0));
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(head).layout(Layout::right_to_left(Align::Center)));
    let (word, says) = if full { ("Exit", "Exit full screen") } else { ("Full screen", "Full screen") };
    let keys = if full { "Exit full screen (Esc or F11)" } else { "Full screen (F11)" };
    if paint::pill_labeled(&mut row, word, says, &neutral(s)).on_hover_text(keys).clicked() {
        out.push(StageAction::FullScreen(!full));
    }
    let room = row.min_rect().left() - 8.0 - head.left();
    let f = paint::font(ui.ctx(), "label-bold", (14.0 * u).max(12.0).floor());
    let ink = s.text(s.ground_ink, 0.85);
    paint::truncated(ui.painter(), head.left_center(), Align2::LEFT_CENTER, "Setlist", f, ink, room);

    let body = Rect::from_min_max(Pos2::new(r.left() + 6.0, r.top() + head_h), r.max - Vec2::new(6.0, 8.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
    child.set_clip_rect(body.intersect(ui.clip_rect()));
    let height = (40.0 * u).max(28.0);
    let current = at.map(|a| a.0);
    egui::ScrollArea::vertical().id_salt("stage-setlist").auto_shrink([false, false]).show(&mut child, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0 * u;
        for (i, song) in songs.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), sense(editable));
            let on = current == Some(i);
            let label = format!("Song {}: {}", i + 1, song.name);
            resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, editable, on, &label));
            if resp.clicked() && !song.parts.is_empty() {
                out.push(StageAction::Go((i, 0)));
            }
            if on && st.scrolled_to != current {
                let glide =
                    if motion.reduce { egui::style::ScrollAnimation::none() } else { ui.style().scroll_animation };
                ui.scroll_to_rect_animation(r, Some(Align::Center), glide);
            }
            if !ui.is_rect_visible(r) {
                continue;
            }
            let r = r.shrink2(Vec2::new(4.0, 1.0));
            let ink = if on {
                // Flat, lit from above: a cast shadow would be cut by the list's edge.
                let body = neutral(s);
                if lit::on(ui.ctx()) {
                    let mut b = Batch::new();
                    b.slab(r, 8.0 * u, 4.0, 3.0, Material::coat(paint::mix(body.p1, body.p2, 0.5)));
                    b.paint(ui.painter());
                    lit::light(ui.ctx(), r.left_center(), 20.0, s.accent, 0.5, 160.0);
                } else {
                    paint::rounded_shade(ui.painter(), r, 8.0 * u, |q, _, _| {
                        paint::mix(body.p1, body.p2, (q.y - r.top()) / r.height().max(1.0))
                    });
                }
                let bar = Rect::from_center_size(
                    Pos2::new(r.left() + 7.0, r.center().y),
                    Vec2::new((3.0 * u).max(3.0), r.height() * 0.6),
                );
                ui.painter().rect_filled(bar, egui::CornerRadius::same(2), s.accent);
                body.text(body.ink, 1.0)
            } else {
                if resp.hovered() || resp.has_focus() {
                    let round = egui::CornerRadius::same((8.0 * u) as u8);
                    ui.painter().rect_filled(r, round, paint::alpha(s.ground_ink, 0.10));
                }
                s.text(s.ground_ink, if current.is_some_and(|c| i < c) { 0.6 } else { 0.95 })
            };
            if resp.has_focus() {
                paint::selection_ring(ui.painter(), r, s, s.ground_ink);
            }
            let p = ui.painter();
            let size = (17.0 * u).max(13.0).floor();
            let f = |bold: bool| paint::font(p.ctx(), if bold { "label-bold" } else { "label" }, size);
            let number_w = size * 1.9;
            let at = r.left_center() + Vec2::new(10.0, 0.0);
            p.text(at + Vec2::new(size * 1.2, 0.0), Align2::RIGHT_CENTER, format!("{}", i + 1), f(false), ink);
            let room = r.width() - number_w - 18.0;
            paint::truncated(p, at + Vec2::new(number_w, 0.0), Align2::LEFT_CENTER, &song.name, f(on), ink, room);
        }
    });
    st.scrolled_to = current;
}

/// Previous or Next: a key that says where it leads.
#[allow(clippy::too_many_arguments)]
fn turn(
    ui: &mut egui::Ui,
    l: &Places,
    state: &State,
    from: Option<Pos>,
    forward: bool,
    s: &GearSkin,
    motion: &mut Motion,
    editable: bool,
    out: &mut Vec<StageAction>,
) {
    let songs = &state.setlist.songs;
    let (r, go, word) = if forward { (l.next, Move::Next, "Next") } else { (l.previous, Move::Previous, "Previous") };
    let to = target(songs, from, go);
    let named = to.and_then(|t| Some((t, names(songs, t)?)));
    let on = editable && named.is_some();
    let resp = ui.interact(r, Id::new(("stage-turn", forward)), sense(on));
    // Another song is named with its part.
    let new_song = |t: Pos| from.is_none_or(|f| f.0 != t.0);
    let label = match named {
        Some((t, (song, part))) if new_song(t) => format!("{word}: {song}, {part}"),
        Some((_, (_, part))) => format!("{word}: {part}"),
        None => word.to_string(),
    };
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, &label));
    if let (true, Some(t)) = (resp.clicked(), to) {
        out.push(StageAction::Go(t));
    }
    let u = l.unit;
    let face = match (named, forward) {
        (None, _) => Face::Off,
        (_, true) => Face::Lit(s.accent),
        (_, false) => Face::Raised,
    };
    let (r, ink) = key(ui, &resp, r, s, face, 14.0 * u, motion);
    let p = ui.painter();
    let h = r.height();
    // An arrow on the side it leads to.
    let wing = h * 0.17;
    let (tip, dir) = if forward { (r.right() - 22.0 * u, 1.0) } else { (r.left() + 18.0 * u, -1.0) };
    let y = r.center().y;
    let arrow = vec![
        Pos2::new(tip, y),
        Pos2::new(tip - dir * wing * 1.3, y - wing),
        Pos2::new(tip - dir * wing * 1.3, y + wing),
    ];
    p.add(egui::Shape::convex_polygon(arrow, ink, egui::Stroke::NONE));
    let side = wing * 1.3 + 18.0 * u;
    let (left, right) = if forward { (r.left() + 22.0 * u, tip - side) } else { (tip + side, r.right() - 14.0 * u) };
    let Some((t, (song, part))) = named else {
        let end = if forward { "End of the setlist" } else { "Start of the setlist" };
        fitted(p, Pos2::new(left, y), Align2::LEFT_CENTER, end, "label-bold", (h * 0.2).max(13.0), ink, right - left);
        return;
    };
    let caption = if new_song(t) { format!("{word} \u{b7} {song}") } else { word.to_string() };
    let does = if forward { effects(state, song, part) } else { None };
    let small = (h * 0.15).clamp(12.0, 48.0);
    let line = |y: f32| Pos2::new(left, r.top() + y * h);
    let (word_y, part_y) = if does.is_some() { (0.18, 0.49) } else { (0.24, 0.61) };
    fitted(p, line(word_y), Align2::LEFT_CENTER, &caption, "label-bold", small, ink, right - left);
    let big = h * if forward { 0.44 } else { 0.32 };
    fitted(p, line(part_y), Align2::LEFT_CENTER, part, "label-bold", big, ink, right - left);
    if let Some(does) = does {
        fitted(p, line(0.82), Align2::LEFT_CENTER, &does, "label", small, ink, right - left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::skins::{contrast, Finish, TEXT_FLOOR};

    fn songs() -> Vec<Song> {
        let song = |name: &str, parts: &[&str]| Song {
            name: name.into(),
            parts: parts.iter().map(|p| p.to_string()).collect(),
        };
        vec![song("One", &["Verse", "Chorus"]), song("Empty", &[]), song("Two", &["Intro", "Chorus", "Outro"])]
    }

    fn set(at: Option<(&str, &str)>) -> SetlistState {
        SetlistState { songs: songs(), song: at.map(|a| a.0.into()), part: at.map(|a| a.1.into()) }
    }

    #[test]
    fn next_and_previous_walk_the_whole_set_and_stop_at_its_ends() {
        let s = songs();
        let mut at = None;
        let mut walked = Vec::new();
        while let Some(to) = target(&s, at, Move::Next) {
            walked.push(to);
            at = Some(to);
        }
        assert_eq!(walked, [(0, 0), (0, 1), (2, 0), (2, 1), (2, 2)], "a song without parts is passed over");
        let mut back = vec![(2, 2)];
        while let Some(to) = target(&s, at, Move::Previous) {
            back.push(to);
            at = Some(to);
        }
        back.reverse();
        assert_eq!(back, walked, "the same way back");
        assert_eq!(target(&s, None, Move::Previous), None);
        assert_eq!(target(&[], None, Move::Next), None);
        assert_eq!(target(&s, Some((9, 9)), Move::Next), None, "a song that went away");
    }

    #[test]
    fn number_keys_jump_within_the_current_song() {
        let s = songs();
        assert_eq!(target(&s, Some((2, 0)), Move::Part(2)), Some((2, 2)));
        assert_eq!(target(&s, Some((0, 0)), Move::Part(2)), None, "no third part");
        assert_eq!(target(&s, None, Move::Part(1)), Some((0, 1)), "the first song's, before the start");
        assert_eq!(key_move(Key::Num1), Some(Move::Part(0)));
        assert_eq!(key_move(Key::Num9), Some(Move::Part(8)));
        assert_eq!(key_move(Key::Num0), None);
        for k in [Key::Space, Key::ArrowRight, Key::PageDown] {
            assert_eq!(key_move(k), Some(Move::Next));
        }
        for k in [Key::ArrowLeft, Key::PageUp] {
            assert_eq!(key_move(k), Some(Move::Previous));
        }
    }

    #[test]
    fn a_second_press_goes_on_from_the_first_before_the_engine_answers() {
        let t0 = Instant::now();
        let mut st = ScreenState::default();
        let engine = set(Some(("One", "Verse")));
        st.follow(&engine, t0);
        assert_eq!(st.from(&engine), Some((0, 0)));
        st.ask("One", "Chorus", t0);
        assert_eq!(target(&engine.songs, st.from(&engine), Move::Next), Some((2, 0)));
        // The engine answers: its position is what counts again.
        let engine = set(Some(("One", "Chorus")));
        st.follow(&engine, t0);
        assert!(st.asked.is_none());
        // A refused move, and one never answered, are forgotten.
        st.ask("Two", "Intro", t0);
        st.refused();
        assert_eq!(st.from(&engine), Some((0, 1)));
        st.ask("Two", "Intro", t0);
        st.follow(&engine, t0 + ASKED_FOR);
        assert_eq!(st.from(&engine), Some((0, 1)));
    }

    #[test]
    fn the_clock_starts_with_a_part_and_does_not_guess() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut c = Clock::default();
        c.follow(Some(("One", "Verse")), at(0));
        assert_eq!(c.elapsed(at(5)), None, "it began before the window looked");
        c.follow(Some(("One", "Chorus")), at(10));
        c.follow(Some(("One", "Chorus")), at(12));
        assert_eq!(c.elapsed(at(17)), Some(Duration::from_secs(7)));
        c.restart("One", "Verse", at(20));
        assert_eq!(c.elapsed(at(20)), Some(Duration::from_secs(10)), "not the part it is in");
        c.restart("One", "Chorus", at(20));
        assert_eq!(c.elapsed(at(21)), Some(Duration::from_secs(1)));
        c.follow(None, at(30));
        assert_eq!(c.elapsed(at(31)), None);
        let mut fresh = Clock::default();
        fresh.follow(None, at(0));
        fresh.follow(Some(("One", "Verse")), at(1));
        assert_eq!(fresh.elapsed(at(3)), Some(Duration::from_secs(2)), "the first part of the show");
    }

    #[test]
    fn elapsed_time_reads_as_a_clock() {
        let text = |s| elapsed_text(Some(Duration::from_secs(s)));
        assert_eq!([text(0), text(7), text(754), text(3723)], ["0:00", "0:07", "12:34", "1:02:03"]);
        assert_eq!(elapsed_text(None), "-:--");
    }

    #[test]
    fn a_part_keeps_its_colour_from_song_to_song() {
        let s = songs();
        assert_eq!(part_color(&s, "Verse"), DEVICE_PALETTE[0]);
        assert_eq!(part_color(&s, "Chorus"), DEVICE_PALETTE[1]);
        assert_eq!(part_color(&s, "Intro"), DEVICE_PALETTE[2]);
        assert_eq!(part_color(&s, "Outro"), DEVICE_PALETTE[3], "the second chorus takes no colour");
    }

    #[test]
    fn everything_has_its_own_place_from_the_smallest_window_to_a_wall() {
        for (w, h) in [(720.0, 330.0), (1100.0, 612.0), (1920.0, 1080.0), (3840.0, 2160.0), (720.0, 1200.0)] {
            let r = Rect::from_min_size(Pos2::new(3.0, 48.0), Vec2::new(w, h));
            let l = places(r);
            let all = [l.now, l.parts, l.previous, l.next, l.list];
            for (i, a) in all.iter().enumerate() {
                assert!(r.contains_rect(*a) && a.width() > 100.0 && a.height() >= 34.0, "{w}x{h}: {i} is {a:?}");
                for b in &all[i + 1..] {
                    assert!(!a.intersects(*b), "{w}x{h}: {a:?} over {b:?}");
                }
            }
            assert!(l.now.height() > h * 0.35, "{w}x{h}: what is playing has the most room");
            assert!(l.next.width() > l.previous.width() * 1.8);
        }
    }

    #[test]
    fn pads_fill_their_row_and_wrap_when_they_would_be_too_narrow() {
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 90.0));
        let tops = |v: &[Rect]| v.iter().map(|r| r.top() as i32).collect::<HashSet<_>>().len();
        for n in [1, 4, 7, 12, 40] {
            let v = pads(r, n, 96.0, 8.0);
            assert_eq!(v.len(), n);
            assert!(v.iter().all(|p| r.expand(0.1).contains_rect(*p) && p.width() > 20.0), "{n}: {v:?}");
        }
        assert_eq!(tops(&pads(r, 7, 96.0, 8.0)), 1);
        assert_eq!(tops(&pads(r, 12, 96.0, 8.0)), 2);
        assert!(pads(r, 0, 96.0, 8.0).is_empty());
    }

    #[test]
    fn text_shrinks_to_its_room_but_not_past_half() {
        assert_eq!(fit_size(100.0, 200.0, 120.4), 120.0);
        assert_eq!(fit_size(400.0, 300.0, 120.0), 90.0);
        assert_eq!(fit_size(4000.0, 300.0, 120.0), 60.0, "then it is cut");
    }

    #[test]
    fn meters_narrow_then_stand_for_a_device_then_drop_the_last() {
        let used = |n: &[usize], f: BarFit| {
            let n = n.iter().map(|n| device_width(if f.every_channel { *n } else { 1 }, f.bar, 1.0));
            n.take(f.shown).sum::<f32>() + DEVICE_GAP * (f.shown - 1) as f32
        };
        let two = fit_bars(&[2], 700.0, 1.0);
        assert_eq!((two.bar, two.every_channel, two.shown), (52.0, true, 1));
        let many = fit_bars(&[8, 8, 2], 700.0, 1.0);
        assert!(many.every_channel && many.bar < 52.0 && used(&[8, 8, 2], many) <= 700.0, "{many:?}");
        let wide = fit_bars(&[64, 64], 700.0, 1.0);
        assert!(!wide.every_channel && wide.shown == 2, "{wide:?}");
        let crowd = fit_bars(&[2; 20], 700.0, 1.0);
        assert!(crowd.shown < 20 && used(&[2; 20], crowd) <= 700.0, "{crowd:?}");
    }

    /// The parts and Next are filled with colours: their ink reads on every one,
    /// at the lightest and darkest the shading and a press take them.
    #[test]
    fn lit_keys_keep_their_text_readable_on_every_finish() {
        let mut fills = DEVICE_PALETTE.to_vec();
        fills.extend(Finish::all().map(|f| GearSkin::preset(f).accent));
        for c in fills {
            for k in [0.12, 0.0, -0.06] {
                let got = contrast(ink_on(c), shift(c, k));
                assert!(got >= TEXT_FLOOR, "{c:?} at {k}: {got}");
            }
        }
        for f in Finish::all() {
            let n = neutral(&GearSkin::preset(f));
            for face in [n.p1, n.p2, n.p3] {
                assert!(contrast(n.ink, face) >= TEXT_FLOOR, "{f:?}: {}", contrast(n.ink, face));
            }
        }
    }
}
