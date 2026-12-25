//! The canvas: the bench with everything on it, the hands on it and what they
//! ask of the engine.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use confluence_api::{BusRef, Command, State};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragAndDrop, Id, Key as Press, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType,
};

use super::cables::{self, Current, Strand};
use super::face::{Kept, Look, Stage, Touch};
use super::fx::Moments;
use super::keys::{self, Cmd};
use super::layout::{self, Camera, Places, Sizes};
use super::model::{self, issues, Issue, IssueFix, Severity};
use super::panel::{self, Key, Panel, SideKey};
use super::patch::{self, Cable, CableId, Deed, Jack, Link};
use super::pen::{self, Mood, Pen};
use super::picker::{self, Choice, For, Held, Picker};
use super::tag::{self, Tag};
use super::{art, bench, drawer, hidden, stubs, FlowAction, Views};
use crate::commands::Edit;
use crate::faces::{Carried, Grip};
use crate::gear::lit::{self, Batch};
use crate::gear::motion::{Curve, Motion, ENTER, SETTLE};
use crate::gear::paint;
use crate::gear::skins::{self, GearSkin, AMBER, GREEN, RED};
use crate::matrix::Selection;
use crate::rack_screen::stock::source_key;
use crate::rack_screen::{units, Pick};

/// Something that can be selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Item {
    Module(Key),
    Cable(CableId),
    /// An effect, by bus and key.
    Effect(u32, u32),
}

/// A cable in the hand.
#[derive(Clone, Debug, PartialEq)]
struct Wire {
    /// The end that stays.
    fixed: Jack,
    /// The cable whose other end was pulled out; `None`: a new one.
    moving: Option<CableId>,
    /// It stays in the hand after connecting (Alt).
    more: bool,
}

/// What the hand has hold of.
#[derive(Clone, Debug, Default, PartialEq)]
enum Grab {
    #[default]
    Nothing,
    /// Modules, each with where it stood, from this point of the bench.
    Modules(Vec<(Key, Pos2)>, Pos2),
    /// A box, from this point of the bench.
    Box(Pos2),
    Wire(Wire),
}

/// Something on its way that is connected as soon as it is there.
struct Follow {
    jack: Jack,
    /// The slots there were when it was asked for.
    known: BTreeSet<u32>,
    until: f64,
}

/// An effect that goes once the one for its place has come.
struct Swap {
    bus: u32,
    old: u32,
    /// The effects there were.
    had: Vec<Option<u32>>,
    until: f64,
}

/// What the screen remembers between frames.
#[derive(Default)]
pub struct ScreenState {
    /// Where every module ever seen stands, by its lasting key.
    places: BTreeMap<String, [f32; 2]>,
    /// The user has arranged them: nothing moves by itself any more.
    arranged: bool,
    /// The modules there last frame, and how big they were.
    seen: Sizes,
    /// Where the next new bus goes; a device too, when it was one that was
    /// put there.
    spawn: Option<(Pos2, f64)>,
    spawn_device: bool,
    /// The device that is brought into view as soon as it is there.
    reveal: Option<(u32, f64)>,
    swap: Option<Swap>,
    /// Buses that were not there before something was added, until then: one
    /// with an instrument is connected to where the rest is heard.
    unheard: Option<(BTreeSet<u32>, f64)>,
    follow: Option<Follow>,
    opened: BTreeSet<Key>,
    /// Where the view is going, and where it is.
    cam: Camera,
    shown: Option<Camera>,
    /// The user has moved the view: it no longer fits itself.
    looked: bool,
    picked: BTreeSet<Item>,
    /// The window's selection as this screen last knew it.
    told: Option<Selection>,
    grab: Grab,
    /// The modules, last touched on top.
    order: Vec<Key>,
    current: Current,
    moments: Moments,
    /// The module the pointer is on, and how lit each cable is by it.
    under: Option<Key>,
    heat: HashMap<CableId, f32>,
    kept: Kept,
    tag: Option<Tag>,
    picker: Option<Picker>,
    /// The list that stays open beside the bench.
    shelf: Option<Picker>,
    /// The tray of hidden devices is open.
    tray: bool,
    health: bool,
    sheet: bool,
    /// The parts of the screen its bars covered last frame.
    covered: Vec<Rect>,
    note: Option<(String, f64)>,
    at: f64,
}

impl ScreenState {
    /// Opens the list of what is wrong.
    pub fn show_health(&mut self) {
        (self.health, self.tray) = (true, false);
    }

    /// True while light travels on the screen (for tests).
    pub fn flowing(&self) -> bool {
        !self.current.phases.is_empty()
    }

    /// What is selected (for tests).
    pub fn picked(&self) -> &BTreeSet<Item> {
        &self.picked
    }

    /// True while the view or a module is still on its way (for tests).
    pub fn settled(&self) -> bool {
        self.shown == Some(self.cam)
    }
}

fn slot_color(v: &Views, slot: u32) -> Color32 {
    if let Some(p) = model::position_of(v.state, slot) {
        return crate::devices_screen::device_color(p, v.palette);
    }
    let own = v.state.slots.iter().find(|s| s.id == slot).and_then(|s| s.color);
    own.map_or_else(|| skins::palette_color(v.palette, slot), |c| Color32::from_rgb(c[0], c[1], c[2]))
}

/// The lasting key of every module.
fn lasting(state: &State, panels: &[Panel]) -> HashMap<Key, String> {
    let bands = crate::matrix::band_keys(&state.slots, &state.positions);
    let word = |k: SideKey| match k {
        SideKey::Input => "in",
        SideKey::Bus => "bus",
        SideKey::Output => "out",
    };
    let name = |k: Key| format!("{}/{}", bands.get(&k.slot).cloned().unwrap_or_default(), word(k.side));
    panels.iter().map(|p| (p.key, name(p.key))).collect()
}

impl ScreenState {
    /// Gives every module a place: a new one where it was asked for, else
    /// where it stood last time, else where it fits.
    fn arrange(&mut self, v: &Views, panels: &[Panel], links: &[(Key, Key)], now: f64) -> (Places, bool) {
        let sizes: Sizes = panels.iter().map(|p| (p.key, p.size)).collect();
        let names = lasting(v.state, panels);
        if self.places.is_empty() && !v.places.is_empty() {
            self.places = v.places.clone();
            self.arranged = true;
        }
        let first = self.seen.is_empty();
        let mut changed = false;
        if !self.arranged {
            // Until the user moves something, the arrangement follows what is there.
            let same = self.seen.len() == sizes.len() && sizes.keys().all(|k| self.seen.contains_key(k));
            if self.spawn.is_some() && !first && !same {
                self.arranged = true;
            } else if !same {
                for (k, p) in layout::tidy(&sizes, links) {
                    self.places.insert(names[&k].clone(), [p.x, p.y]);
                }
            }
        }
        let at = |st: &Self, k: &Key| st.places.get(&names[k]).map(|p| Pos2::new(p[0], p[1]));
        let mut places: Places = sizes.keys().filter_map(|k| Some((*k, at(self, k)?))).collect();
        let fresh: Vec<Key> = sizes.keys().copied().filter(|k| !self.seen.contains_key(k)).collect();
        for k in fresh {
            let may = k.side == SideKey::Bus || self.follow.is_some() || self.spawn_device;
            let spawn = self.spawn.filter(|_| may && !first);
            if let Some((mid, _)) = spawn {
                self.spawn = None;
                places.insert(k, layout::snap(mid - sizes[&k] / 2.0));
                layout::make_room(&mut places, &sizes, k);
                changed = true;
            } else if !places.contains_key(&k) {
                let auto = layout::tidy(&sizes, links);
                let place = layout::free(&places, &sizes, auto[&k], sizes[&k]);
                places.insert(k, place);
                changed = true;
            }
        }
        // One that grew pushes what is under it down.
        for (k, s) in &sizes {
            if self.seen.get(k).is_some_and(|was| s.y > was.y + 1.0) {
                let before = places.clone();
                layout::push_down(&mut places, &sizes, *k);
                changed |= before != places;
            }
        }
        for (k, p) in &places {
            self.places.insert(names[k].clone(), [p.x, p.y]);
        }
        self.seen = sizes;
        self.spawn = self.spawn.filter(|s| now < s.1);
        (places, changed && self.arranged)
    }

    fn put(&mut self, v: &Views, panels: &[Panel], places: &Places) {
        let names = lasting(v.state, panels);
        for (k, p) in places {
            self.places.insert(names[k].clone(), [p.x, p.y]);
        }
        self.arranged = true;
    }

    /// Puts the next new bus, or `device`, at `place`.
    fn put_next(&mut self, place: Option<Pos2>, device: bool, now: f64) {
        self.spawn = place.map(|p| (p, now + 30.0));
        self.spawn_device = device;
    }

    fn say(&mut self, text: impl Into<String>, now: f64) {
        self.note = Some((text.into(), now + 3.0));
    }

    fn pick(&mut self, item: Item, join: bool) {
        if !join {
            self.picked.clear();
            self.picked.insert(item);
        } else if !self.picked.remove(&item) {
            self.picked.insert(item);
        }
    }
}

/// One or more edits as an action.
fn act(deed: Deed) -> Option<FlowAction> {
    let Deed { label, mut edits } = deed;
    match edits.len() {
        0 => None,
        1 => edits.pop().map(FlowAction::Edit),
        _ => Some(FlowAction::Together { label, edits }),
    }
}

/// Everything on the bench this frame.
struct Scene<'a> {
    panels: &'a [Panel],
    cables: &'a [Cable],
    /// Where each module is on screen.
    rects: HashMap<Key, Rect>,
    /// How big each is drawn: the zoom, less while it arrives.
    scales: HashMap<Key, f32>,
    /// Where each jack is on screen, and its module.
    jacks: HashMap<Jack, (Pos2, Key)>,
    /// Each cable's place in `cables`, and those that are a module's own.
    by_id: HashMap<CableId, usize>,
    own: HashMap<Key, Vec<usize>>,
}

impl Scene<'_> {
    fn cable(&self, id: CableId) -> Option<&Cable> {
        self.cables.get(*self.by_id.get(&id)?)
    }

    fn panel(&self, k: Key) -> Option<&Panel> {
        self.panels.iter().find(|p| p.key == k)
    }

    /// The cables a module's mute is about: what leaves a source or a bus,
    /// what arrives at a destination.
    fn own<'b>(&'b self, k: Key) -> impl Iterator<Item = &'b Cable> + 'b {
        self.own.get(&k).into_iter().flatten().map(|i| &self.cables[*i])
    }

    /// A jack of `k` that a cable from `fixed` can sensibly end on: the first
    /// free one of the same width, else the first.
    fn sensible(&self, k: Key, fixed: Jack, pair: bool) -> Option<Jack> {
        let wide = if pair { 2 } else { fixed.wide };
        let all: Vec<Jack> =
            self.panel(k)?.sockets().into_iter().map(|s| s.jack).filter(|j| j.source != fixed.source).collect();
        let used = |j: &Jack| {
            self.cables.iter().any(|c| {
                let end = if j.source { c.from } else { c.to };
                end.channels().any(|x| j.channels().contains(&x))
            })
        };
        let fit = || all.iter().filter(|j| j.wide == wide);
        fit().find(|j| !used(j)).or_else(|| fit().next()).or_else(|| all.first()).copied()
    }
}

/// Shows the Flow screen and returns what it asked for.
pub fn show(ui: &mut Ui, v: &Views, skin: &GearSkin, st: &mut ScreenState, motion: &mut Motion) -> Vec<FlowAction> {
    let whole = ui.max_rect();
    // The list of things to add has its own place beside the bench.
    let docked = v.shelf && whole.width() > picker::SHELF + 420.0;
    let (side, view) = whole.split_left_right_at_x(whole.left() + if docked { picker::SHELF } else { 0.0 });
    let mut side = docked.then(|| ui.new_child(UiBuilder::new().max_rect(side).id_salt("flow-side")));
    let ui = &mut ui.new_child(UiBuilder::new().max_rect(view).id_salt("flow"));
    ui.set_clip_rect(view.intersect(ui.clip_rect()));
    let mut actions = Vec::new();
    let now = motion.now();
    let dt = ((now - st.at) as f32).clamp(0.0, 0.05);
    st.at = now;
    let reveal = motion.tween_from(Id::new("flow-reveal"), 0.0, 1.0, Curve::Enter, ENTER * 0.7);
    ui.set_opacity(reveal);

    // What there is.
    let mut graph = model::flow(v.state);
    let away = hidden::slots(v.state, v.hidden);
    if let Some(kept) = hidden::pruned(v.state, v.hidden) {
        actions.push(FlowAction::Hidden(kept));
    }
    graph.inputs.retain(|n| !away.contains(&n.slot));
    graph.outputs.retain(|n| !away.contains(&n.slot));
    let cables = patch::cables(&v.state.slots, v.points);
    let used: HashSet<(bool, u32)> =
        cables.iter().flat_map(|c| [c.from, c.to]).flat_map(|j| j.channels().map(move |c| (j.source, c))).collect();
    let panels = panel::panels(v.state, &graph, &used, &st.opened);
    let owners = patch::Owners::new(&v.state.slots);
    let buses: HashSet<u32> = v.state.slots.iter().filter(|s| s.is_bus()).map(|s| s.id).collect();
    let module_of = |j: Jack| {
        let slot = owners.of(j.source, j.first)?.2;
        let side = match (buses.contains(&slot), j.source) {
            (true, _) => SideKey::Bus,
            (_, true) => SideKey::Input,
            _ => SideKey::Output,
        };
        Some(Key { slot, side })
    };
    // Cables with an end at a hidden device are not on the bench: a stub at
    // the other end stands for them.
    let ends = |c: &Cable| Some((module_of(c.from)?, module_of(c.to)?));
    let whole = |c: &Cable| ends(c).filter(|(a, b)| !away.contains(&a.slot) && !away.contains(&b.slot));
    let links: Vec<(Key, Key)> = cables.iter().filter_map(whole).collect();
    let on_bench: Vec<&Cable> = cables.iter().filter(|c| whole(c).is_some()).collect();
    let (mut places, moved) = st.arrange(v, &panels, &links, now);
    if moved {
        actions.push(FlowAction::Places(st.places.clone()));
    }
    sync(v, st, &on_bench, &panels);

    // The view.
    let sizes = st.seen.clone();
    if !st.looked {
        if let Some(b) = layout::bounds(&places, &sizes) {
            st.cam = Camera::fit(view, b);
        }
    }
    let cam = ease_camera(st, dt, motion);
    let z = cam.zoom;

    let over = if st.sheet {
        0.0
    } else if st.picker.is_some() {
        0.12
    } else if st.health {
        0.45
    } else {
        1.0
    };
    pen::set_house(ui.ctx(), motion.tween(Id::new("flow-house"), over, Curve::Enter, 0.2));

    // The modules held follow the hand.
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let hover = ui.input(|i| i.pointer.hover_pos()).filter(|p| view.contains(*p));
    let shift = ui.input(|i| i.modifiers.shift);
    let mut lines = (None, None);
    let mut carried = false;
    if let (Grab::Modules(held, from), Some(p)) = (&st.grab, pointer) {
        let by = cam.to_bench(view, p) - *from;
        carried = by.length() * z > 4.0;
        if carried {
            let lead =
                held.first().map(|(k, at)| Rect::from_min_size(*at + by, sizes.get(k).copied().unwrap_or_default()));
            let others: Vec<Rect> = places
                .keys()
                .filter(|k| !held.iter().any(|h| h.0 == **k))
                .filter_map(|k| layout::rect(&places, &sizes, *k))
                .collect();
            let free = ui.input(|i| i.modifiers.alt);
            let (nudge, x, y) = match lead {
                Some(r) if !free => layout::guides(r, &others, 7.0 / z),
                _ => (Vec2::ZERO, None, None),
            };
            lines = (x, y);
            for (k, at) in held {
                if let Some(place) = places.get_mut(k) {
                    *place = *at + by + nudge;
                }
            }
        }
    }
    let moving: Vec<Key> = match &st.grab {
        Grab::Modules(h, _) if carried => h.iter().map(|x| x.0).collect(),
        _ => Vec::new(),
    };
    let held = |k: &Key| moving.contains(k);
    let mut rects = HashMap::new();
    for p in &panels {
        let at = places.get(&p.key).copied().unwrap_or_default();
        let id = Id::new(("flow-place", p.key));
        let (x, y) = if held(&p.key) {
            motion.snap(id.with("x"), at.x, SETTLE);
            motion.snap(id.with("y"), at.y, SETTLE);
            (at.x, at.y)
        } else {
            (motion.spring(id.with("x"), at.x, SETTLE), motion.spring(id.with("y"), at.y, SETTLE))
        };
        rects.insert(p.key, Rect::from_min_size(Pos2::new(x, y), p.size));
    }
    // They arrive one after the other, and rise toward the pointer.
    let there: Vec<(Key, Rect, Color32)> =
        panels.iter().map(|p| (p.key, rects[&p.key], slot_color(v, p.key.slot))).collect();
    st.moments.modules(&there, now, motion.reduce);
    let mut scales = HashMap::new();
    let mut hovers = HashMap::new();
    for (k, r) in rects.iter_mut() {
        let (big, _) = st.moments.arrival(*k, now);
        let up = motion.spring(Id::new(("flow-up", *k)), if st.under == Some(*k) { 1.0 } else { 0.0 }, SETTLE);
        hovers.insert(*k, up.clamp(0.0, 1.0));
        let on = cam.rect(view, *r);
        *r = Rect::from_center_size(on.center() - Vec2::new(0.0, 3.0 * up * z), on.size() * big);
        scales.insert(*k, z * big);
    }
    let mut jacks = HashMap::new();
    for p in &panels {
        let r = rects[&p.key];
        jacks.extend(p.sockets().into_iter().map(|s| (s.jack, (r.min + s.at * scales[&p.key], p.key))));
    }
    let by_id = cables.iter().enumerate().map(|(i, c)| (c.id(), i)).collect();
    let mut own: HashMap<Key, Vec<usize>> = HashMap::new();
    for (i, c) in cables.iter().enumerate() {
        let of = |j: Jack| jacks.get(&j).map(|j| j.1);
        let from = of(c.from).filter(|k| k.side != SideKey::Output);
        let to = of(c.to).filter(|k| k.side == SideKey::Output);
        for k in from.into_iter().chain(to) {
            own.entry(k).or_default().push(i);
        }
    }
    let scene = Scene { panels: &panels, cables: &cables, rects, scales, jacks, by_id, own };

    // The bench is under everything and takes what nothing else does.
    let back = ui.interact(view, Id::new("flow-bench"), Sense::click_and_drag());
    back.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Patch bench"));
    bench::mat(ui.painter(), view, &cam, skin);

    // The cables, and the one under the pointer.
    let busy = st.grab != Grab::Nothing || DragAndDrop::has_any_payload(ui.ctx());
    let over = hover.filter(|p| {
        !busy
            && st.picker.is_none()
            && !st.sheet
            && !st.covered.iter().any(|r| r.contains(*p))
            && !scene.rects.values().any(|r| r.contains(*p))
    });
    st.current.step(&cables, v.meters, now, motion.reduce, z);
    let mut strands = strands(v, st, &scene, z);
    let pulled = match &st.grab {
        Grab::Wire(w) => w.moving,
        _ => None,
    };
    strands.retain(|s| Some(s.id) != pulled);
    if let Some(id) = pulled {
        // In the hand it is not gone.
        st.moments.forget(id);
    }
    st.moments.cables(&mut strands, &cam, view, now, motion.reduce);
    // What is selected or beside it stands on its own, unless that is most of them.
    let mut open: HashMap<(Key, Key), bool> = HashMap::new();
    for s in &strands {
        *open.entry(s.ends).or_default() |= s.gold > 0.0 || s.near;
    }
    let mut open: HashSet<(Key, Key)> = open.into_iter().filter(|o| o.1).map(|o| o.0).collect();
    if strands.iter().filter(|s| open.contains(&s.ends)).count() > 260 {
        open.clear();
    }
    let harness = cables::bind(&mut strands, &open, z);
    if cables::binds(strands.len()) {
        // Only now is it known which need a course of their own.
        let most = if open.len() > 4 { 12 } else { 20 };
        for s in strands.iter_mut() {
            if let (Some(a), Some(b)) = (s.course.bends.first(), s.course.bends.last()) {
                s.course = cables::hang(a.at, b.at, z, most);
            }
        }
    }
    let looms = &harness.looms;
    let hot = over.and_then(|p| cables::hit(&strands, p, z));
    let mut heat = std::mem::take(&mut st.heat);
    if let Some(i) = hot {
        heat.entry(strands[i].id).or_insert(0.0);
    }
    heat.retain(|id, k| {
        let on = hot.is_some_and(|i| strands[i].id == *id);
        let to = if on { 1.0 } else { 0.0 };
        *k = if motion.reduce { to } else { *k + (to - *k) * (1.0 - (-dt / 0.06).exp()) };
        if (*k - to).abs() < 0.01 {
            *k = to;
        } else {
            motion.wake();
        }
        *k > 0.0
    });
    for s in strands.iter_mut() {
        s.hot = heat.get(&s.id).copied().unwrap_or(0.0);
    }
    st.heat = heat;
    let hot_ends = hot.map(|i| strands[i].ends);
    let loom = over.filter(|_| hot.is_none()).and_then(|p| {
        let near = |l: &&cables::Loom| l.course.distance(p) < 16.0 * z.max(0.5);
        looms.iter().find(near)
    });
    // A bus held with Shift, or an effect out of the picker, over a cable.
    let effect = DragAndDrop::has_payload_of_type::<Pick>(ui.ctx())
        || (v.taking && DragAndDrop::has_payload_of_type::<Grip>(ui.ctx()));
    let falls = pointer.filter(|p| view.contains(*p)).and_then(|p| {
        let bus = match &st.grab {
            Grab::Modules(h, _) if carried && shift && h.len() == 1 => {
                h.first().filter(|h| h.0.side == SideKey::Bus)?.0
            }
            _ => {
                if !effect {
                    return None;
                }
                let on = scene.rects.values().any(|r| r.contains(p));
                return (!on).then(|| cables::hit(&strands, p, z.max(1.0))).flatten();
            }
        };
        let r = scene.rects.get(&bus)?;
        let own = |s: &Strand| s.ends.0 == bus || s.ends.1 == bus;
        let near =
            strands.iter().enumerate().filter(|(_, s)| !own(s) && s.course.bends.iter().any(|b| r.contains(b.at)));
        near.min_by(|a, b| a.1.course.distance(r.center()).total_cmp(&b.1.course.distance(r.center()))).map(|(i, _)| i)
    });
    if let Some(i) = falls {
        strands[i].hot = 1.0;
        strands[i].gold = 1.0;
    }
    cable_widgets(ui, v, st, &scene, &strands, hot, over);
    let top = |s: &Strand| s.gold > 0.0 || s.hot > 0.0;
    cables::draw(ui.painter(), &strands, &harness, z, skin, |s| !top(s));
    for s in strands.iter().filter(|s| s.level > 0.05 && !s.course.bends.is_empty()).take(60) {
        for t in [0.25, 0.75] {
            if let Some(c) = cables::at(&s.course, t) {
                pen::light(ui.ctx(), c, 26.0 * z, s.colour, 0.42 * s.level, 120.0 * z);
            }
        }
    }

    let ghosts = stubs::gather(v.state, &cables, &scene.jacks, &st.current, &away);
    if let Some(slots) = stubs::show(ui, &ghosts, &|s| slot_color(v, s), z, skin, busy) {
        bring_back(v, st, &slots, now, &mut actions);
    }

    // What a cable in the hand would do here.
    let aim = match (&st.grab, pointer) {
        (Grab::Wire(w), Some(p)) => Some(aim(v, &scene, w, p, z, shift)),
        _ => None,
    };

    // The modules, last touched on top.
    st.order.retain(|k| scene.rects.contains_key(k));
    for p in &panels {
        if !st.order.contains(&p.key) {
            st.order.push(p.key);
        }
    }
    let wrong = issues(v);
    let badge = badges(v, &wrong);
    let dragged_effect = effect || DragAndDrop::has_payload_of_type::<Grip>(ui.ctx());
    let mut drop_at: Option<(u32, usize)> = None;
    let order = st.order.clone();
    let picked_fx = st.picked.iter().find_map(|i| match i {
        Item::Effect(b, k) => Some((*b, *k)),
        _ => None,
    });
    let mut stage = Stage { v, s: skin, z, motion, kept: &mut st.kept, out: Vec::new() };
    for k in &order {
        let (Some(p), r) = (scene.panel(*k), scene.rects[k]) else { continue };
        if !view.expand(60.0 * z).intersects(r) {
            continue;
        }
        let wire = match &st.grab {
            Grab::Wire(w) => Some(w),
            _ => None,
        };
        let target = aim.as_ref().and_then(|a| a.link.as_ref().ok());
        let mood = |j: Jack| {
            let Some(w) = wire else { return Mood::Idle };
            let ends = target.is_some_and(|l| {
                let end = if j.source { l.from } else { l.to };
                j == end || (end.wide == 2 && j.wide == 1 && end.channels().contains(&j.first))
            });
            if ends {
                Mood::Chosen
            } else if j == w.fixed {
                Mood::Ready
            } else if j.source == w.fixed.source
                || w.fixed.source && k.side == SideKey::Bus && module_of(w.fixed) == Some(*k)
            {
                Mood::Refused
            } else {
                Mood::Ready
            }
        };
        let dim = wire.is_some_and(|w| {
            let own = module_of(w.fixed) == Some(*k);
            !own && !p.rows.iter().any(|r| if w.fixed.source { r.left.is_some() } else { r.right.is_some() })
        });
        let own: Vec<&Cable> = scene.own(*k).collect();
        let main = own.iter().find(|c| st.picked.contains(&Item::Cable(c.id()))).or_else(|| {
            own.iter().max_by(|a, b| {
                (!a.mute(), a.gain()).partial_cmp(&(!b.mute(), b.gain())).unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        let trim = main.map(|c| {
            let far = if k.side == SideKey::Output { c.from } else { c.to };
            (*c, jack_name(v.state, &owners, far))
        });
        let gap = pointer.filter(|p| dragged_effect && p_in(r, *p) && k.side == SideKey::Bus && v.editable).map(|at| {
            let n = p.landing((at.y - r.top()) / z);
            drop_at = Some((k.slot, n));
            n
        });
        let wired = |j: Jack| j.channels().any(|c| used.contains(&(j.source, c)));
        let look = Look {
            picked: st.picked.contains(&Item::Module(*k)),
            fx: picked_fx.filter(|f| f.0 == k.slot && k.side == SideKey::Bus).map(|f| f.1),
            lift: if held(k) { 1.0 } else { 0.0 },
            hover: hovers[k].max(if hot_ends.is_some_and(|e| e.0 == *k || e.1 == *k) { 0.45 } else { 0.0 }),
            gleam: {
                // A glint when it is picked, and when the pointer comes to it.
                let on = st.picked.contains(&Item::Module(*k));
                let id = Id::new(("flow-gleam", *k));
                let g = stage.motion.tween(id, if on { 1.0 } else { 0.0 }, Curve::Linear, 0.45);
                if g > 0.0 && g < 1.0 {
                    g
                } else {
                    hovers[k]
                }
            },
            mood: &mood,
            trim,
            muted: !own.is_empty() && own.iter().all(|c| c.mute()),
            issue: badge.get(k).copied(),
            wired: &wired,
            gap,
        };
        let colour = slot_color(v, k.slot);
        let solid = st.moments.arrival(*k, now).1;
        ui.scope_builder(UiBuilder::new().max_rect(view).id_salt(("flow-module-ui", *k)), |ui| {
            ui.set_clip_rect(view.intersect(ui.clip_rect()));
            // What cannot be patched to now steps back.
            ui.multiply_opacity(if dim { 0.32 * solid } else { solid });
            stage.z = scene.scales[k];
            stage.module(ui, p, r, colour, &look);
        });
        // The cables' ends run over the panel into its jacks.
        let mine: Vec<&Strand> = strands.iter().filter(|s| s.ends.0 == *k || s.ends.1 == *k).collect();
        plugs(ui, &scene, &mine, *k, z, skin, used_jacks(looms, &strands, *k));
    }
    let touches = std::mem::take(&mut stage.out);
    let trims: Vec<(Key, Cable)> = touches
        .iter()
        .filter_map(|t| match t {
            Touch::Trim(k, _) => {
                let own: Vec<&Cable> = scene.own(*k).collect();
                let picked = own.iter().find(|c| st.picked.contains(&Item::Cable(c.id())));
                let main = picked.or_else(|| {
                    own.iter().max_by(|a, b| {
                        (!a.mute(), a.gain()).partial_cmp(&(!b.mute(), b.gain())).unwrap_or(std::cmp::Ordering::Equal)
                    })
                })?;
                Some((*k, (*main).clone()))
            }
            _ => None,
        })
        .collect();

    // Selected and pointed at: over the modules, whole.
    cables::draw(ui.painter(), &strands, &cables::Harness::default(), z, skin, top);
    let mut b = Batch::new();
    for s in strands.iter().filter(|s| top(s) && !s.course.bends.is_empty()) {
        both_plugs(&mut b, s, &scene, z);
        if let Some(c) = cables::at(&s.course, 0.5) {
            pen::light(ui.ctx(), c, 30.0 * z, if s.gold > 0.0 { skin.accent } else { s.colour }, 0.35, 160.0 * z);
        }
    }
    b.paint(ui.painter());
    plug_widgets(ui, v, st, &scene, &strands, z);
    st.moments.draw(ui.painter(), &cam, view, now);
    if st.moments.busy(now) {
        motion.wake();
    }
    st.under = hover.filter(|p| !busy && !st.covered.iter().any(|r| r.contains(*p))).and_then(|p| {
        let on = |k: &&Key| scene.rects.get(k).is_some_and(|r| r.expand(14.0 * z).contains(p));
        st.order.iter().rev().find(on).copied()
    });

    for t in touches {
        touched(t, ui, v, st, &scene, &cam, view, &trims, now, &mut actions);
    }

    if let Some(a) = &aim {
        preview(ui, v, st, &scene, a, z, skin, view);
    }
    release(ui, v, st, &scene, aim, &cam, view, &places, carried, falls.map(|i| strands[i].id), now, &mut actions);
    drops(ui, v, st, drop_at, falls.map(|i| strands[i].id), &scene, &cam, view, now, &mut actions);

    // The guides a dragged module stands at.
    let ink = Stroke::new(1.0, paint::alpha(skin.accent, 0.8));
    if let Some(x) = lines.0 {
        ui.painter().vline(cam.to_screen(view, Pos2::new(x, 0.0)).x, view.y_range(), ink);
    }
    if let Some(y) = lines.1 {
        ui.painter().hline(view.x_range(), cam.to_screen(view, Pos2::new(0.0, y)).y, ink);
    }

    // The bench's own clicks and drags.
    if let Some(l) = loom {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        let text = format!("{} cables: click to select them", l.strands.len());
        chip(ui, over.unwrap_or(view.center()), &text, skin.ink, skin, view);
    }
    if back.double_clicked() && hot.is_none() && v.editable {
        if let Some(p) = pointer {
            st.picker = Some(Picker::new(For::Bench(cam.to_bench(view, p)), p));
        }
    } else if back.clicked() {
        let join = joins(ui);
        if let Some(l) = loom {
            if !join {
                st.picked.clear();
            }
            st.picked.extend(l.strands.iter().map(|i| Item::Cable(strands[*i].id)));
        } else if hot.is_none() && !join {
            st.picked.clear();
        }
    }
    if back.drag_started_by(PointerButton::Primary) && st.grab == Grab::Nothing {
        if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
            st.grab = Grab::Box(cam.to_bench(view, p));
        }
    }
    if let (Grab::Box(from), Some(p)) = (&st.grab, pointer) {
        let r = Rect::from_two_pos(cam.to_screen(view, *from), p);
        ui.painter().rect_filled(r, 3.0, paint::alpha(skin.accent, 0.10));
        ui.painter().rect_stroke(r, 3.0, Stroke::new(1.2, skin.accent), StrokeKind::Inside);
        if ui.input(|i| i.pointer.any_released()) {
            if !joins(ui) {
                st.picked.clear();
            }
            let modules = scene.rects.iter().filter(|(_, m)| r.intersects(**m)).map(|(k, _)| Item::Module(*k));
            st.picked.extend(modules);
            let through = |s: &&Strand| s.course.bends.iter().filter(|b| r.contains(b.at)).count() > 2;
            st.picked.extend(strands.iter().filter(through).map(|s| Item::Cable(s.id)));
            st.grab = Grab::Nothing;
        }
    }
    move_view(ui, st, &cam, view, hover);

    // Over the bench: bars, the map, the tag, the picker, the drawer, the sheet.
    if panels.is_empty() {
        empty(ui, view, skin, &mut actions);
    }
    let mut covered = Vec::new();
    if st.picker.is_none() && !st.sheet && !busy {
        cable_tag(ui, v, st, &scene, &strands, hot, over, view, skin, motion, now, &mut covered, &mut actions);
    }
    overlays(
        ui,
        v,
        st,
        &scene,
        &cables,
        &wrong,
        &places,
        &panels,
        &links,
        &cam,
        view,
        skin,
        motion,
        now,
        &mut covered,
        &mut actions,
    );
    st.covered = covered;
    if let Some(side) = &mut side {
        shelf(side, v, st, &scene, &cam, view, skin, now, &mut actions);
    }
    keys_pressed(ui, v, st, &scene, &cam, view, hover, now, &panels, &links, &mut actions);

    carried_chip(ui, skin);
    if st.flowing() {
        motion.follow_signal();
    }
    // The window's selection follows, for the matrix and the inspector.
    let chosen = told(st, &scene);
    if let Some(sel) = chosen.filter(|s| Some(*s) != st.told) {
        st.told = Some(sel);
        actions.push(FlowAction::Select(sel));
    }
    follow(v, st, &scene, now, &mut actions);
    swap(v, st, now, &mut actions);
    hear(v, st, now, &mut actions);
    into_view(st, &scene, &cam, view, now);
    if !v.editable {
        let still = |a: &FlowAction| !matches!(a, FlowAction::Edit(_) | FlowAction::Together { .. });
        actions.retain(still);
    }
    actions
}

fn p_in(r: Rect, p: Pos2) -> bool {
    r.contains(p)
}

/// Whether a click adds to the selection.
fn joins(ui: &Ui) -> bool {
    ui.input(|i| i.modifiers.shift || i.modifiers.command)
}

/// Takes the window's selection over when something else changed it, and
/// forgets what is gone.
fn sync(v: &Views, st: &mut ScreenState, cables: &[&Cable], panels: &[Panel]) {
    if st.told != Some(v.selection) {
        st.told = Some(v.selection);
        st.picked.clear();
        match v.selection {
            Selection::Slot(id) => {
                st.picked.extend(panels.iter().find(|p| p.key.slot == id).map(|p| Item::Module(p.key)));
            }
            Selection::Cell { input, output } => {
                let on = cables.iter().find(|c| c.ends().contains(&(input, output)));
                st.picked.extend(on.map(|c| Item::Cable(c.id())));
            }
            _ => {
                let on = |c: &&&Cable| c.ends().iter().any(|(i, o)| model::edge_on_path(v.state, &v.selection, *i, *o));
                st.picked.extend(cables.iter().filter(on).map(|c| Item::Cable(c.id())));
            }
        }
    }
    if st.picked.is_empty() {
        return;
    }
    let ids: HashSet<CableId> = cables.iter().map(|c| c.id()).collect();
    // The two halves of a pair become one cable, and the other way round.
    let gone: Vec<CableId> = st
        .picked
        .iter()
        .filter_map(|i| match i {
            Item::Cable(c) if !ids.contains(c) => Some(*c),
            _ => None,
        })
        .collect();
    for g in gone {
        st.picked.remove(&Item::Cable(g));
        let now = CableId { stereo: !g.stereo, ..g };
        if ids.contains(&now) {
            st.picked.insert(Item::Cable(now));
        }
    }
    let has = |b: u32, k: u32| panels.iter().any(|p| p.key.slot == b && p.is_bus() && p.tiles.contains(&k));
    st.picked.retain(|i| match i {
        Item::Module(k) => panels.iter().any(|p| p.key == *k),
        Item::Cable(_) => true,
        Item::Effect(b, k) => has(*b, *k),
    });
}

/// What the window should have selected.
fn told(st: &ScreenState, scene: &Scene) -> Option<Selection> {
    let one = |i: &Item| match i {
        Item::Module(k) => Some(Selection::Slot(k.slot)),
        Item::Effect(b, _) => Some(Selection::Slot(*b)),
        Item::Cable(c) => {
            scene.cable(*c).map(|c| Selection::Cell { input: c.routes[0].input, output: c.routes[0].output })
        }
    };
    let mut all = st.picked.iter();
    match (all.next(), all.next()) {
        (None, _) => matches!(st.told, Some(Selection::Slot(_) | Selection::Cell { .. })).then_some(Selection::None),
        (Some(i), None) => one(i),
        // Several: the window has no word for them; it keeps what it had.
        _ => st.told,
    }
}

fn ease_camera(st: &mut ScreenState, dt: f32, motion: &mut Motion) -> Camera {
    let to = st.cam;
    let Some(mut c) = st.shown.filter(|_| !motion.reduce) else {
        st.shown = Some(to);
        return to;
    };
    if c == to {
        return to;
    }
    let k = 1.0 - (-dt / 0.055).exp();
    c.zoom *= (to.zoom / c.zoom).powf(k);
    c.at += (to.at - c.at) * k;
    let near = (c.zoom / to.zoom - 1.0).abs() < 0.0015 && (c.at - to.at).length() * to.zoom < 0.3;
    let c = if near { to } else { c };
    st.shown = Some(c);
    motion.wake();
    c
}

fn strands(v: &Views, st: &ScreenState, scene: &Scene, z: f32) -> Vec<Strand> {
    let many = cables::binds(scene.cables.len());
    let mut colours: HashMap<u32, Color32> = HashMap::new();
    let picked = |k: Key| st.picked.contains(&Item::Module(k));
    let strand = |c: &Cable| {
        let ((a, from), (b, to)) = (*scene.jacks.get(&c.from)?, *scene.jacks.get(&c.to)?);
        let id = c.id();
        let colour = *colours.entry(from.slot).or_insert_with(|| slot_color(v, from.slot));
        Some(Strand {
            id,
            ends: (from, to),
            colour,
            level: st.current.levels.get(&id).copied().unwrap_or(0.0),
            phase: st.current.phases.get(&id).copied(),
            mute: c.mute(),
            invert: c.invert(),
            course: if many { crate::river::Course::new(a, b, 1) } else { cables::hang(a, b, z, 34) },
            gold: if st.picked.contains(&Item::Cable(id)) { 1.0 } else { 0.0 },
            hot: 0.0,
            near: picked(from) || picked(to),
        })
    };
    scene.cables.iter().filter_map(strand).collect()
}

/// The name of a jack's module and its channels: "Echoes 1/2".
fn jack_name(state: &State, owners: &patch::Owners, j: Jack) -> String {
    let Some((first, _, slot)) = owners.of(j.source, j.first) else { return String::new() };
    format!("{} {}", model::slot_name(state, slot), patch::numbers(j, first))
}

fn cable_name(v: &Views, c: &Cable) -> String {
    let own = patch::Owners::new(&v.state.slots);
    format!("{} \u{2192} {}", jack_name(v.state, &own, c.from), jack_name(v.state, &own, c.to))
}

/// Every cable is a button: at its middle, and wherever the pointer is on it.
#[allow(clippy::too_many_arguments)]
fn cable_widgets(
    ui: &mut Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    strands: &[Strand],
    hot: Option<usize>,
    over: Option<Pos2>,
) {
    let labels = std::cell::OnceCell::new();
    let mut clicked = None;
    for (i, s) in strands.iter().enumerate() {
        let Some(c) = scene.cable_at(i, s.id) else { continue };
        let at = match (hot == Some(i), over) {
            (true, Some(p)) => Rect::from_center_size(p, Vec2::splat(14.0)),
            _ => {
                let mid = cables::at(&s.course, 0.5);
                let ends = || Some(scene.jacks.get(&c.from)?.0.lerp(scene.jacks.get(&c.to)?.0, 0.5));
                let Some(mid) = mid.or_else(ends) else { continue };
                Rect::from_center_size(mid, Vec2::new(22.0, 12.0))
            }
        };
        let e = &c.routes[0];
        let resp = ui.interact(at, Id::new(("flow-edge", e.input, e.output)), Sense::click());
        resp.widget_info(|| {
            let grid =
                labels.get_or_init(|| crate::matrix::GridLayout::new(&v.state.slots, crate::matrix::CELL_DEFAULT));
            let point = grid.cell_of(e.input, e.output).and_then(|(r, c)| grid.label(r, c)).unwrap_or_default();
            let what = format!(
                "{point} {} \u{b7} {:.1} dB{}{}",
                if c.stereo() { "stereo route" } else { "route" },
                e.gain_db,
                if e.mute { " \u{b7} muted" } else { "" },
                if e.invert { " \u{b7} inverted" } else { "" }
            );
            WidgetInfo::selected(WidgetType::Button, true, s.gold > 0.0, what)
        });
        if hot == Some(i) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        // Behind a module only what a keyboard asks for counts.
        if resp.clicked() && (hot == Some(i) || resp.has_focus() || over.is_none()) {
            clicked = Some((s.id, resp.double_clicked()));
        }
        let id = s.id;
        if hot == Some(i) || resp.has_focus() || resp.context_menu_opened() || !cables::binds(strands.len()) {
            resp.context_menu(|ui| cable_menu(ui, v, st, scene, id));
        }
    }
    if let Some((id, twice)) = clicked {
        st.pick(Item::Cable(id), joins(ui));
        if twice && v.patching && v.editable {
            between(ui, st, scene, id);
        }
    }
}

impl Scene<'_> {
    /// The cable `id`; it is usually at `i`.
    fn cable_at(&self, i: usize, id: CableId) -> Option<&Cable> {
        self.cables.get(i).filter(|c| c.id() == id).or_else(|| self.cable(id))
    }

    fn middle(&self, c: &Cable) -> Option<Pos2> {
        Some(self.jacks.get(&c.from)?.0.lerp(self.jacks.get(&c.to)?.0, 0.5))
    }
}

fn cable_menu(ui: &mut Ui, v: &Views, st: &mut ScreenState, scene: &Scene, id: CableId) {
    let Some(c) = scene.cable(id) else { return };
    let item = |ui: &mut Ui, on: bool, text: &str| {
        let hit = ui.add_enabled(on && v.editable, egui::Button::new(text)).clicked();
        if hit {
            ui.close();
        }
        hit
    };
    let mut deed = None;
    if item(ui, v.patching, "Put an effect in between\u{2026}    Enter") {
        between(ui, st, scene, id);
    }
    if item(ui, true, if c.mute() { "Unmute    M" } else { "Mute    M" }) {
        let on = !c.mute();
        deed = Some(Deed::new("cable mute", c.with(|p| p.mute = on)));
    }
    if item(ui, true, if c.invert() { "Normal polarity    I" } else { "Invert    I" }) {
        let on = !c.invert();
        deed = Some(Deed::new("cable polarity", c.with(|p| p.invert = on)));
    }
    if item(ui, c.gain() != 0.0, "Set to 0 dB") {
        deed = Some(Deed::new("cable gain", c.with(|p| p.gain_db = 0.0)));
    }
    ui.separator();
    if item(ui, true, "Delete    Del") {
        deed = Some(Deed::new("deleting a cable", c.cut()));
    }
    if let Some(d) = deed {
        // Menus run inside the cable's own drawing: handed on at the frame's end.
        ui.ctx().data_mut(|m| m.insert_temp(Id::new("flow-menu-deed"), d));
    }
}

/// Opens the picker for something in between.
fn between(ui: &Ui, st: &mut ScreenState, scene: &Scene, id: CableId) {
    let Some(c) = scene.cable(id) else { return };
    let at = ui.input(|i| i.pointer.interact_pos()).filter(|p| ui.clip_rect().contains(*p));
    let Some(mid) = scene.middle(c) else { return };
    let cam = st.shown.unwrap_or(st.cam);
    let place = cam.to_bench(ui.max_rect(), mid);
    st.picker = Some(Picker::new(For::Cable(c.ends(), place), at.unwrap_or(mid)));
    st.tag = None;
}

/// The jacks of `k` that hold cables which are bound together: they keep a plug.
fn used_jacks<'a>(looms: &[cables::Loom], strands: &'a [Strand], k: Key) -> Vec<(&'a Strand, bool)> {
    let on = looms.iter().filter(|l| l.ends.0 == k || l.ends.1 == k);
    on.flat_map(|l| l.strands.iter().map(move |i| (&strands[*i], l.ends.0 == k))).collect()
}

/// The ends of the cables that run into module `k`, and their plugs.
fn plugs(ui: &Ui, scene: &Scene, mine: &[&Strand], k: Key, z: f32, skin: &GearSkin, bound: Vec<(&Strand, bool)>) {
    if !lit::on(ui.ctx()) {
        return;
    }
    let (Some(r), mut ends, mut b) = (scene.rects.get(&k), Batch::new(), Batch::new()) else { return };
    let mut done: HashSet<(bool, u32)> = HashSet::new();
    for s in mine.iter().filter(|s| !s.course.bends.is_empty()) {
        let here = |x: Key| if x == k { *r } else { Rect::NOTHING };
        cables::ends(&mut ends, s, here(s.ends.0), here(s.ends.1), z, skin.light());
        let Some(c) = scene.cable(s.id) else { continue };
        for (j, end, out) in [(c.from, s.ends.0, 1.0), (c.to, s.ends.1, -1.0)] {
            if end == k && done.insert((j.source, j.first * 4 + j.wide)) {
                if let Some((at, _)) = scene.jacks.get(&j) {
                    // It slides out a little under the pointer.
                    let hand = ui.ctx().read_response(plug_id(j)).map_or(0.0, |r| paint::touch(ui.ctx(), &r).hover);
                    let at = *at + Vec2::new(out * 3.0 * hand * z, 0.0);
                    pen::plug(&mut b, at, out, z, s.colour, j.wide == 2, s.level.max(0.8 * hand));
                }
            }
        }
    }
    if z > 0.3 {
        for (s, source) in bound {
            let Some(c) = scene.cable(s.id) else { continue };
            let j = if source { c.from } else { c.to };
            if done.insert((j.source, j.first * 4 + j.wide)) {
                if let Some((at, _)) = scene.jacks.get(&j) {
                    pen::plug(&mut b, *at, if source { 1.0 } else { -1.0 }, z, s.colour, j.wide == 2, s.level);
                }
            }
        }
    }
    ends.paint(ui.painter());
    b.paint(ui.painter());
}

fn both_plugs(b: &mut Batch, s: &Strand, scene: &Scene, z: f32) {
    let Some(c) = scene.cable(s.id) else { return };
    for (j, out) in [(c.from, 1.0), (c.to, -1.0)] {
        if let Some((at, _)) = scene.jacks.get(&j) {
            pen::plug(b, *at, out, z, s.colour, j.wide == 2, s.level.max(0.3));
        }
    }
}

fn plug_id(j: Jack) -> Id {
    Id::new(("flow-plug", j.source, j.first, j.wide))
}

/// A plug can be pulled out of its jack.
fn plug_widgets(ui: &mut Ui, v: &Views, st: &mut ScreenState, scene: &Scene, strands: &[Strand], z: f32) {
    if !v.editable || z < 0.3 || st.grab != Grab::Nothing {
        return;
    }
    // Of several in one jack the selected one is on top.
    let mut tops: HashMap<Jack, (bool, CableId)> = HashMap::new();
    for s in strands.iter().filter(|s| !s.course.bends.is_empty()) {
        let Some(c) = scene.cable(s.id) else { continue };
        for j in [c.from, c.to] {
            let gold = s.gold > 0.0;
            let e = tops.entry(j).or_insert((gold, s.id));
            if gold && !e.0 {
                *e = (true, s.id);
            }
        }
    }
    let mut all: Vec<_> = tops.into_iter().collect();
    all.sort_unstable();
    for (j, (_, id)) in all {
        let Some((at, k)) = scene.jacks.get(&j) else { continue };
        let out = if j.source { 1.0 } else { -1.0 };
        let (from, long, half) = if j.wide == 2 { (13.5, 32.0, 10.0) } else { (12.5, 26.0, 8.0) };
        let hit = Rect::from_two_pos(*at + Vec2::new(out * from, -half) * z, *at + Vec2::new(out * long, half) * z);
        let resp = ui.interact(hit, plug_id(j), Sense::click_and_drag());
        resp.widget_info(|| {
            let name = scene.panel(*k).map_or("", |p| &p.title);
            let c = if j.wide == 2 { "pair" } else { "channel" };
            let first = j.first + 1;
            WidgetInfo::labeled(
                WidgetType::Button,
                true,
                format!("Cable {} {name}, {c} {first}", if j.source { "out of" } else { "into" }),
            )
        });
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if resp.clicked() {
            st.pick(Item::Cable(id), joins(ui));
        }
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(c) = scene.cable(id) {
                let fixed = if j.source { c.to } else { c.from };
                st.grab = Grab::Wire(Wire { fixed, moving: Some(id), more: false });
                st.tag = None;
            }
        }
    }
}

/// What letting the cable in the hand go would do.
struct Aim {
    at: Pos2,
    /// Where it would end.
    end: Option<Jack>,
    link: Result<Link, String>,
    /// Over nothing at all.
    nowhere: bool,
}

fn aim(v: &Views, scene: &Scene, w: &Wire, p: Pos2, z: f32, shift: bool) -> Aim {
    let reach = 30.0 * z.clamp(0.5, 1.4);
    let on = scene.rects.iter().find(|(_, r)| r.expand(18.0 * z).contains(p)).map(|(k, _)| *k);
    let wide = shift || w.fixed.wide == 2;
    // The nearest jack that could take it, a pair's for a pair.
    let near = scene
        .jacks
        .iter()
        .filter(|(j, _)| j.source != w.fixed.source)
        .filter(|(j, _)| j.wide == 2 || !wide || lone(scene, j));
    let near =
        near.map(|(j, (at, _))| (*j, at.distance(p))).filter(|(_, d)| *d <= if wide { reach * 1.3 } else { reach });
    let near = near.min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0))).map(|(j, _)| j);
    let end = near.or_else(|| on.and_then(|k| scene.sensible(k, w.fixed, wide)));
    let at = |j: Jack| scene.jacks.get(&j).map(|x| x.0);
    let Some(end) = end else {
        let nowhere = on.is_none();
        let why = match (nowhere, w.moving.is_some()) {
            (true, true) => "Let go to delete the cable",
            (true, false) => "Let go to add something here",
            _ if w.fixed.source => "Nothing goes in here",
            _ => "Nothing comes out here",
        };
        return Aim { at: p, end: None, link: Err(why.into()), nowhere };
    };
    let link = match w.moving.and_then(|id| scene.cable(id)) {
        Some(c) => patch::move_end(v.state, v.points, c, end, shift),
        None => patch::connect(v.state, v.points, w.fixed, end, shift),
    };
    let place = match &link {
        Ok(l) => at(if w.fixed.source { l.to } else { l.from }),
        Err(_) => at(end),
    };
    Aim { at: place.unwrap_or(p), end: Some(end), link: link.map_err(str::to_string), nowhere: false }
}

/// A jack that belongs to no pair.
fn lone(scene: &Scene, j: &Jack) -> bool {
    let first = scene.jacks.keys().any(|p| p.wide == 2 && p.source == j.source && p.channels().contains(&j.first));
    !first
}

#[allow(clippy::too_many_arguments)]
fn preview(ui: &mut Ui, v: &Views, st: &ScreenState, scene: &Scene, a: &Aim, z: f32, skin: &GearSkin, view: Rect) {
    let Grab::Wire(w) = &st.grab else { return };
    // Shift widens the end that stays too.
    let fixed = match &a.link {
        Ok(l) if w.fixed.source => l.from,
        Ok(l) => l.to,
        _ => w.fixed,
    };
    let Some((from, k)) = scene.jacks.get(&fixed).or_else(|| scene.jacks.get(&w.fixed)) else { return };
    let cuts = matches!(&a.link, Ok(l) if l.cuts);
    let colour = match &a.link {
        _ if cuts => RED,
        Ok(_) => slot_color(v, k.slot),
        Err(_) if a.nowhere && w.moving.is_some() => RED,
        Err(_) if a.nowhere => skin.accent,
        Err(_) => Color32::from_gray(120),
    };
    let stereo = matches!(&a.link, Ok(l) if l.from.wide.max(l.to.wide) == 2) || (a.end.is_none() && w.fixed.wide == 2);
    let (p, q) = if w.fixed.source { (*from, a.at) } else { (a.at, *from) };
    let s = Strand {
        id: CableId { input: 0, output: 0, stereo },
        ends: (*k, *k),
        colour,
        level: 0.55,
        phase: None,
        mute: false,
        invert: false,
        course: cables::hang(p, q, z, 34),
        gold: 0.0,
        hot: 0.6,
        near: false,
    };
    cables::draw(ui.painter(), std::slice::from_ref(&s), &cables::Harness::default(), z, skin, |_| true);
    if lit::on(ui.ctx()) {
        let mut b = Batch::new();
        pen::plug(&mut b, p, 1.0, z, colour, stereo, 1.0);
        pen::plug(&mut b, q, -1.0, z, colour, stereo, 1.0);
        b.glow(Rect::from_center_size(a.at, Vec2::splat(10.0)), 5.0, 26.0, colour, 0.5);
        b.paint(ui.painter());
        pen::light(ui.ctx(), a.at, 24.0, colour, 0.9, 170.0);
    }
    let words = match &a.link {
        Ok(l) => {
            let own = patch::Owners::new(&v.state.slots);
            let what = match (l.cuts, l.deed.edits.len() > 1) {
                (true, _) => "Disconnect",
                (_, true) if stereo => "Connect stereo",
                _ => "Connect",
            };
            let far = if w.fixed.source { l.to } else { l.from };
            format!("{what} \u{b7} {}", jack_name(v.state, &own, far))
        }
        Err(e) => e.clone(),
    };
    let ink = match &a.link {
        Ok(_) if !cuts => GREEN,
        Ok(_) => RED,
        Err(_) if a.nowhere => skin.accent,
        Err(_) => AMBER,
    };
    let at = ui.input(|i| i.pointer.interact_pos()).unwrap_or(a.at);
    chip(ui, at, &words, ink, skin, view);
    motionless(ui);
}

fn motionless(ui: &Ui) {
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
}

/// A few words by the pointer.
fn chip(ui: &Ui, at: Pos2, text: &str, mark: Color32, s: &GearSkin, view: Rect) {
    let p = ui.painter();
    let f = paint::font(ui.ctx(), "label-bold", 12.5);
    let w = p.layout_no_wrap(text.to_string(), f.clone(), s.ink).size().x + 34.0;
    let at = (at + Vec2::new(18.0, 20.0)).min(view.max - Vec2::new(w + 8.0, 38.0));
    let r = Rect::from_min_size(at, Vec2::new(w, 30.0));
    paint::floating(p, r, s, 8);
    p.circle_filled(Pos2::new(r.left() + 14.0, r.center().y), 4.0, crate::faces::controls::on_plate(mark, s));
    p.text(Pos2::new(r.left() + 25.0, r.center().y), Align2::LEFT_CENTER, text, f, s.ink);
}

/// What is carried out of the picker or a chain, under the pointer.
fn carried_chip(ui: &Ui, s: &GearSkin) {
    let ctx = ui.ctx();
    let carries = DragAndDrop::has_payload_of_type::<Pick>(ctx)
        || DragAndDrop::has_payload_of_type::<Grip>(ctx)
        || DragAndDrop::has_payload_of_type::<Held>(ctx);
    if !carries {
        return;
    }
    if let (Some(held), Some(at)) = (Carried::get(ui.ctx()), ui.ctx().pointer_interact_pos()) {
        chip(ui, at, &held.name, held.who.accent, s, ui.max_rect());
    }
}

/// The button came up: a cable is connected or cut, modules are put down.
#[allow(clippy::too_many_arguments)]
fn release(
    ui: &Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    aim: Option<Aim>,
    cam: &Camera,
    view: Rect,
    places: &Places,
    carried: bool,
    falls: Option<CableId>,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    if !ui.input(|i| i.pointer.primary_released()) {
        return;
    }
    let shift = ui.input(|i| i.modifiers.shift);
    match std::mem::take(&mut st.grab) {
        Grab::Wire(w) => {
            let Some(a) = aim else { return };
            let more = ui.input(|i| i.modifiers.alt);
            match (a.link, w.moving) {
                (Ok(l), _) => {
                    let id =
                        CableId { input: l.from.first, output: l.to.first, stereo: l.from.wide == 2 && l.to.wide == 2 };
                    let cuts = l.cuts;
                    actions.extend(act(l.deed));
                    if !cuts {
                        st.moments.plug(id, now);
                    }
                    if !cuts && !more {
                        st.picked = BTreeSet::from([Item::Cable(id)]);
                    }
                    if more && w.moving.is_none() {
                        st.grab = Grab::Wire(Wire { more: true, ..w });
                    }
                }
                (Err(_), Some(id)) if a.nowhere => {
                    if let Some(c) = scene.cable(id) {
                        actions.extend(act(Deed::new("deleting a cable", c.cut())));
                    }
                }
                (Err(_), None) if a.nowhere && !w.more => {
                    let place = cam.to_bench(view, a.at);
                    st.picker = Some(Picker::new(For::Jack(w.fixed, place), a.at));
                }
                (Err(e), _) => {
                    if !a.nowhere && e != "Back where it was" {
                        st.say(e, now);
                    }
                }
            }
        }
        Grab::Modules(held, _) if carried => {
            let mut to = places.clone();
            let bus = held.first().filter(|_| held.len() == 1 && shift).map(|h| h.0);
            if let (Some(k), Some(c)) = (bus, falls.and_then(|id| scene.cable(id))) {
                let slot = v.state.slots.iter().find(|s| s.id == k.slot);
                match slot.ok_or("The bus is gone").and_then(|s| patch::through(v.points, &c.routes, s)) {
                    Ok(d) => {
                        actions.extend(act(d));
                        layout::make_room(&mut to, &st.seen, k);
                    }
                    Err(e) => st.say(e, now),
                }
            }
            for (k, _) in &held {
                if let Some(p) = to.get_mut(k) {
                    *p = Pos2::new(p.x.round(), p.y.round());
                }
            }
            st.put(v, scene.panels, &to);
            actions.push(FlowAction::Places(st.places.clone()));
        }
        Grab::Box(b) => st.grab = Grab::Box(b),
        _ => {}
    }
}

/// An effect let go: into a chain, into a cable, or on the bench.
#[allow(clippy::too_many_arguments)]
fn drops(
    ui: &Ui,
    v: &Views,
    st: &mut ScreenState,
    chain: Option<(u32, usize)>,
    cable: Option<CableId>,
    scene: &Scene,
    cam: &Camera,
    view: Rect,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    let Some(p) = ui.input(|i| i.pointer.interact_pos()).filter(|p| view.contains(*p)) else { return };
    if !ui.input(|i| i.pointer.any_released()) {
        return;
    }
    if let Some(g) = DragAndDrop::payload::<Grip>(ui.ctx()) {
        DragAndDrop::clear_payload(ui.ctx());
        let effect = BusRef::IdFx(g.0, g.1);
        let copies = ui.input(|i| i.modifiers.command);
        let Some((bus, at)) = chain else {
            // Out of its chain: into a cable, or onto a bus of its own.
            if !v.taking {
                return st.say("This engine is too old for that", now);
            }
            let name = units(v.state, g.0).iter().find(|h| h.key == Some(g.1)).map(|h| h.plugin.info.name.clone());
            let routes = cable.and_then(|id| scene.cable(id)).map(Cable::ends).unwrap_or_default();
            let c = Command::ExtractEffect {
                effect,
                routes,
                from: Vec::new(),
                to: Vec::new(),
                name: name.unwrap_or_else(|| "Effect".into()),
            };
            actions.push(FlowAction::Edit(Edit::Fx(c)));
            return st.put_next(Some(cam.to_bench(view, p)), false, now);
        };
        if copies || bus != g.0 && !v.taking {
            let c = Command::CopyEffect { from: effect, to: BusRef::Id(bus), position: at as u32 };
            actions.push(FlowAction::Edit(Edit::Fx(c)));
            return st.say(if bus == g.0 { "A second one" } else { "Copied to the other bus" }, now);
        }
        if bus != g.0 {
            let c = Command::MoveEffectTo { effect, to: BusRef::Id(bus), position: at as u32 };
            return actions.push(FlowAction::Edit(Edit::Fx(c)));
        }
        let was =
            scene.panel(Key { slot: bus, side: SideKey::Bus }).and_then(|p| p.tiles.iter().position(|k| *k == g.1));
        let Some(was) = was else { return };
        let to = if at > was { at - 1 } else { at };
        if to != was {
            actions.push(FlowAction::Edit(Edit::Fx(Command::MoveEffect { bus: effect, position: to as u32 })));
        }
        return;
    }
    if let Some(held) = DragAndDrop::payload::<Held>(ui.ctx()) {
        DragAndDrop::clear_payload(ui.ctx());
        let what = For::Bench(cam.to_bench(view, p));
        return chosen(v, st, scene, what, held.0.clone(), now, actions);
    }
    let Some(pick) = DragAndDrop::payload::<Pick>(ui.ctx()) else { return };
    let name = Carried::get(ui.ctx()).map_or("Effect".into(), |c| c.name);
    DragAndDrop::clear_payload(ui.ctx());
    if let Some((bus, at)) = chain {
        let what = For::Chain { bus, at };
        return chosen(v, st, scene, what, Choice::Effect((*pick).clone(), name), now, actions);
    }
    let what = match cable.and_then(|id| scene.cable(id)) {
        Some(c) => For::Cable(c.ends(), cam.to_bench(view, p)),
        None => For::Bench(cam.to_bench(view, p)),
    };
    chosen(v, st, scene, what, Choice::Effect((*pick).clone(), name), now, actions);
}

/// Does what was chosen in the picker.
fn chosen(
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    what: For,
    choice: Choice,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    let place = match &what {
        For::Bench(p) | For::Jack(_, p) | For::Cable(_, p) => Some(*p),
        For::Chain { .. } | For::Replace { .. } => None,
    };
    let known = || v.state.slots.iter().map(|s| s.id).collect::<BTreeSet<u32>>();
    if let Choice::Effect(pick, _) = &choice {
        actions.push(FlowAction::Used(source_key(&pick.source())));
    }
    let jack = match &what {
        For::Jack(j, _) => Some(*j),
        _ => None,
    };
    match (choice, &what) {
        (Choice::Effect(pick, _), For::Chain { bus, at }) => {
            actions.push(FlowAction::Edit(pick.insert(*bus, *at)));
        }
        (Choice::Effect(pick, _), For::Replace { bus, key, at }) => {
            let had = units(v.state, *bus).iter().map(|h| h.key).collect();
            st.swap = Some(Swap { bus: *bus, old: *key, had, until: now + 20.0 });
            actions.push(FlowAction::Edit(pick.insert(*bus, *at)));
        }
        (Choice::Effect(pick, name), _) if v.patching => {
            let routes = if let For::Cable(r, _) = &what { r.clone() } else { Vec::new() };
            let ends =
                |source: bool| jack.filter(|j| j.source == source).map(|j| j.channels().collect()).unwrap_or_default();
            let c = Command::SpliceEffect { routes, from: ends(true), to: ends(false), source: pick.source(), name };
            actions.push(FlowAction::Edit(Edit::Fx(c)));
            st.put_next(place, false, now);
            if matches!(what, For::Bench(_)) {
                st.unheard = Some((known(), now + 30.0));
            }
        }
        (Choice::Effect(..), _) => st.say("This engine is too old for that: make a bus first", now),
        (Choice::NewBus, _) => {
            let n = v.state.slots.iter().filter(|s| s.is_bus()).count() + 1;
            let channels = jack.map_or(2, |j| j.wide);
            actions.push(FlowAction::Edit(Edit::AddBus { name: format!("Bus {n}"), channels }));
            st.put_next(place, false, now);
            st.follow = jack.map(|jack| Follow { jack, known: known(), until: now + 30.0 });
        }
        (Choice::Slot(id), For::Cable(routes, _)) => {
            let Some(bus) = v.state.slots.iter().find(|s| s.id == id) else { return };
            let own: Vec<_> = v.points.iter().filter(|p| routes.contains(&(p.input, p.output))).cloned().collect();
            match patch::through(v.points, &own, bus) {
                Ok(d) => actions.extend(act(d)),
                Err(e) => st.say(e, now),
            }
        }
        (Choice::Slot(id), _) => {
            if let Some(j) = jack {
                connect_to(v, st, scene, j, id, now, actions);
            }
        }
        (Choice::Hidden(id), _) => {
            bring_back(v, st, &[id], now, actions);
            st.put_next(place, true, now);
            let mut known = known();
            known.remove(&id);
            st.follow = jack.map(|jack| Follow { jack, known, until: now + 30.0 });
        }
        (Choice::Device { pos, kind, name }, _) => {
            actions.push(FlowAction::Edit(Edit::FillPosition { pos, kind, name }));
            st.put_next(place, true, now);
            st.follow = jack.map(|jack| Follow { jack, known: known(), until: now + 30.0 });
        }
    }
}

/// Puts hidden devices back on the bench, and the first of them into view.
fn bring_back(v: &Views, st: &mut ScreenState, slots: &[u32], now: f64, actions: &mut Vec<FlowAction>) {
    actions.push(FlowAction::Hidden(hidden::with(v.state, v.hidden, slots, false)));
    st.reveal = slots.first().filter(|_| slots.len() == 1).map(|s| (*s, now + 2.0));
}

/// Takes devices off the bench. They go on working.
fn put_away(v: &Views, st: &mut ScreenState, slots: &[u32], now: f64, actions: &mut Vec<FlowAction>) {
    let Some(first) = slots.first() else { return };
    actions.push(FlowAction::Hidden(hidden::with(v.state, v.hidden, slots, true)));
    st.say(
        match slots.len() {
            1 => format!("{} is hidden and goes on working: it is under Hidden", model::slot_name(v.state, *first)),
            n => format!("{n} devices are hidden and go on working: they are under Hidden"),
        },
        now,
    );
}

/// What came back is selected, and in view.
fn into_view(st: &mut ScreenState, scene: &Scene, cam: &Camera, view: Rect, now: f64) {
    let Some((slot, until)) = st.reveal else { return };
    let on = scene.rects.iter().filter(|(k, _)| k.slot == slot).min_by_key(|(k, _)| **k);
    let Some((k, r)) = on else {
        st.reveal = st.reveal.filter(|_| now < until);
        return;
    };
    st.reveal = None;
    st.pick(Item::Module(*k), false);
    if !view.shrink(20.0).contains_rect(*r) && st.looked {
        st.cam.at = cam.to_bench(view, r.center());
    }
}

/// Takes the old effect out once the one that replaces it runs.
fn swap(v: &Views, st: &mut ScreenState, now: f64, actions: &mut Vec<FlowAction>) {
    let Some(s) = &st.swap else { return };
    let held = units(v.state, s.bus);
    let gone = !held.iter().any(|h| h.key == Some(s.old));
    if held.iter().any(|h| !s.had.contains(&h.key)) && !gone {
        actions.push(FlowAction::Edit(Edit::Fx(Command::UnloadPlugin { bus: BusRef::IdFx(s.bus, s.old) })));
        st.swap = None;
    } else if gone || now > s.until {
        st.swap = None;
    }
}

/// An instrument on a new bus of its own is connected to the output most is
/// heard on: nothing would be, else.
fn hear(v: &Views, st: &mut ScreenState, now: f64, actions: &mut Vec<FlowAction>) {
    let Some((known, until)) = &st.unheard else { return };
    let bus = v.state.slots.iter().find(|s| s.is_bus() && !known.contains(&s.id) && v.state.playing.plays(s.id));
    let Some(bus) = bus else {
        if now > *until {
            st.unheard = None;
        }
        return;
    };
    st.unheard = None;
    let back = bus.first_input..bus.first_input + bus.inputs;
    if v.points.iter().any(|p| back.contains(&p.input)) {
        return;
    }
    let Some(to) = model::heard_on(v).and_then(|id| v.state.slots.iter().find(|s| s.id == id)) else { return };
    let jack = |source, first, n: u32| Jack { source, first, wide: n.min(2) };
    let (a, b) = (jack(true, bus.first_input, bus.inputs), jack(false, to.first_output, to.outputs));
    if let Ok(l) = patch::connect(v.state, v.points, a, b, false) {
        actions.extend(act(l.deed));
        st.say(format!("Connected to {}", model::slot_name(v.state, to.id)), now);
    }
}

/// Where a click in the docked list puts something: into the cable or the
/// chain that is selected, else on the bench. And that in words.
fn target(v: &Views, st: &ScreenState, scene: &Scene, cam: &Camera, view: Rect) -> (For, String) {
    let bench = || (For::Bench(cam.to_bench(view, view.center())), "Click: onto the bench. Or drag it out.".into());
    let end = |bus: u32| units(v.state, bus).len();
    let into = |bus: u32, at: usize| {
        (For::Chain { bus, at }, format!("Click: onto {}. Or drag it out.", model::slot_name(v.state, bus)))
    };
    match st.picked.iter().collect::<Vec<_>>()[..] {
        [Item::Cable(id)] if v.patching => match scene.cable(*id).and_then(|c| Some((c, scene.middle(c)?))) {
            Some((c, mid)) => {
                let to = For::Cable(c.ends(), cam.to_bench(view, mid));
                (to, "Click: into the selected cable. Or drag it out.".into())
            }
            None => bench(),
        },
        [Item::Module(k)] if k.side == SideKey::Bus => into(k.slot, end(k.slot)),
        [Item::Effect(bus, key)] => {
            let at = units(v.state, *bus).iter().position(|h| h.key == Some(*key));
            into(*bus, at.map_or(end(*bus), |i| i + 1))
        }
        _ => bench(),
    }
}

/// The list of things to add, beside the bench.
#[allow(clippy::too_many_arguments)]
fn shelf(
    ui: &mut Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    cam: &Camera,
    view: Rect,
    skin: &GearSkin,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    let (what, words) = target(v, st, scene, cam, view);
    let mut pk = st.shelf.take().unwrap_or_else(|| Picker::new(what.clone(), view.center()));
    pk.what = what;
    let area = ui.max_rect();
    match picker::shelf(ui, area, v, skin, &mut pk, &words) {
        picker::Outcome::Dock(on) => actions.push(FlowAction::Shelf(on)),
        picker::Outcome::Chosen(c) if v.editable => {
            // What is no effect goes on the bench, whatever is selected.
            let what = match (&c, &pk.what) {
                (Choice::Effect(..), what) => what.clone(),
                _ => For::Bench(cam.to_bench(view, view.center())),
            };
            chosen(v, st, scene, what, c, now, actions);
        }
        _ => {}
    }
    st.shelf = Some(pk);
}

/// Connects a jack to the first sensible one of a slot.
fn connect_to(
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    j: Jack,
    slot: u32,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    let on = |k: &Key| k.slot == slot && (k.side == SideKey::Bus || (k.side == SideKey::Output) == j.source);
    let Some(k) = scene.rects.keys().copied().find(on) else { return };
    let Some(end) = scene.sensible(k, j, false) else { return };
    match patch::connect(v.state, v.points, j, end, false) {
        Ok(l) => actions.extend(act(l.deed)),
        Err(e) => st.say(e, now),
    }
}

fn follow(v: &Views, st: &mut ScreenState, scene: &Scene, now: f64, actions: &mut Vec<FlowAction>) {
    let Some(f) = &st.follow else { return };
    if now > f.until {
        st.follow = None;
        return;
    }
    let fits = |k: &Key| k.side == SideKey::Bus || (k.side == SideKey::Output) == f.jack.source;
    if let Some(k) = scene.rects.keys().copied().find(|k| !f.known.contains(&k.slot) && fits(k)) {
        let j = f.jack;
        st.follow = None;
        connect_to(v, st, scene, j, k.slot, now, actions);
    }
}

/// The issue each module shows: the worst that is about it.
fn badges<'a>(v: &Views, all: &'a [Issue]) -> HashMap<Key, &'a Issue> {
    let mut out: HashMap<Key, &Issue> = HashMap::new();
    let bus = |id: u32| v.state.slots.iter().any(|s| s.id == id && s.is_bus());
    for i in all {
        let mut parts = i.id.split(':');
        let kind = parts.next().unwrap_or_default();
        let n: Vec<u32> = parts.filter_map(|p| p.parse().ok()).collect();
        let mut keys: Vec<Key> = Vec::new();
        match (kind, n.first()) {
            ("route", Some(input)) => {
                for (source, ch) in [(true, *input), (false, n.get(1).copied().unwrap_or(u32::MAX))] {
                    let Some(s) = model::channel_slot(v.state, source, ch) else { continue };
                    if model::unavailable(v.state, s).is_some() {
                        let side = match (s.is_bus(), source) {
                            (true, _) => SideKey::Bus,
                            (_, true) => SideKey::Input,
                            _ => SideKey::Output,
                        };
                        keys.push(Key { slot: s.id, side });
                    }
                }
            }
            ("notice", _) | (_, None) => {}
            (_, Some(id)) if bus(*id) => keys.push(Key { slot: *id, side: SideKey::Bus }),
            (_, Some(id)) => keys.extend([SideKey::Input, SideKey::Output].map(|side| Key { slot: *id, side })),
        }
        for k in keys {
            let e = out.entry(k).or_insert(i);
            if i.severity < e.severity {
                *e = i;
            }
        }
    }
    out
}

/// Does what was done on a module.
#[allow(clippy::too_many_arguments)]
fn touched(
    t: Touch,
    ui: &Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    cam: &Camera,
    view: Rect,
    trims: &[(Key, Cable)],
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    let raise = |st: &mut ScreenState, k: Key| {
        st.order.retain(|o| *o != k);
        st.order.push(k);
    };
    match t {
        Touch::Select(k) => {
            st.pick(Item::Module(k), joins(ui));
            raise(st, k);
        }
        Touch::Open(k) if k.side == SideKey::Bus => actions.push(FlowAction::Rack(k.slot)),
        Touch::Open(k) => {
            st.pick(Item::Module(k), false);
            actions.push(FlowAction::Devices);
        }
        Touch::Grab(k) => {
            if st.grab != Grab::Nothing {
                return;
            }
            if !st.picked.contains(&Item::Module(k)) {
                st.pick(Item::Module(k), ui.input(|i| i.modifiers.command));
            }
            raise(st, k);
            let mut keys = vec![k];
            keys.extend(st.picked.iter().filter_map(|i| match i {
                Item::Module(o) if *o != k => Some(*o),
                _ => None,
            }));
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
            let at = |k: &Key| scene.rects.get(k).map(|r| (*k, cam.to_bench(view, r.min)));
            st.grab = Grab::Modules(keys.iter().filter_map(at).collect(), cam.to_bench(view, origin));
            st.tag = None;
        }
        Touch::GrabJack(j) => {
            let more = ui.input(|i| i.modifiers.alt);
            st.grab = Grab::Wire(Wire { fixed: j, moving: None, more });
            st.tag = None;
        }
        Touch::ClickJack(j) => {
            // A held cable (Alt) ends here; else its cables are selected.
            let on = scene.cables.iter().filter(|c| {
                let end = if j.source { c.from } else { c.to };
                end.channels().any(|x| j.channels().contains(&x))
            });
            let on: Vec<Item> = on.map(|c| Item::Cable(c.id())).collect();
            if !joins(ui) {
                st.picked.clear();
            }
            st.picked.extend(on);
        }
        Touch::Expand(k) => {
            if !st.opened.remove(&k) {
                st.opened.insert(k);
            }
        }
        Touch::AddEffect { bus, at } => {
            let p = ui.input(|i| i.pointer.interact_pos());
            let k = Key { slot: bus, side: SideKey::Bus };
            let p = p.or_else(|| scene.rects.get(&k).map(|r| r.center_bottom())).unwrap_or(view.center());
            if v.editable {
                st.picker = Some(Picker::new(For::Chain { bus, at }, p));
            }
        }
        Touch::SelectEffect { bus, key } => st.pick(Item::Effect(bus, key), joins(ui)),
        Touch::OpenEffect(bus) => actions.push(FlowAction::Rack(bus)),
        Touch::Mute(k) => actions.extend(mute(scene.own(k).collect())),
        Touch::Bypass(k) => bypass(v.state, k.slot, actions),
        Touch::Remove(k) => remove_bus(v, k.slot, actions),
        Touch::Hide(k) => put_away(v, st, &[k.slot], now, actions),
        Touch::TakeAway(k) => {
            actions.extend(model::position_of(v.state, k.slot).map(|p| FlowAction::TakeAway(p.pos)));
        }
        Touch::Replace { bus, key } => {
            let at = units(v.state, bus).iter().position(|h| h.key == Some(key));
            let k = Key { slot: bus, side: SideKey::Bus };
            let p = ui.input(|i| i.pointer.interact_pos());
            let p = p.or_else(|| scene.rects.get(&k).map(|r| r.center())).unwrap_or(view.center());
            if let Some(at) = at.filter(|_| v.editable) {
                st.picker = Some(Picker::new(For::Replace { bus, key, at }, p));
            }
        }
        Touch::Duplicate(k) => duplicate(v, st, scene, k, cam, view, now, actions),
        Touch::Extract { bus, key } => {
            actions.push(FlowAction::Edit(Edit::Fx(Command::UnloadPlugin { bus: BusRef::IdFx(bus, key) })));
        }
        Touch::Trim(k, db) => {
            if let Some((_, c)) = trims.iter().find(|t| t.0 == k) {
                actions.extend(act(Deed::new("cable gain", c.with(|p| p.gain_db = db))));
            }
        }
        Touch::Fix(IssueFix::Edit(e)) | Touch::Edit(e) => actions.push(FlowAction::Edit(e)),
        Touch::Fix(IssueFix::Focus(id)) => actions.push(FlowAction::Select(Selection::Slot(id))),
        Touch::Play(a) => actions.push(a),
        Touch::Issues => st.health = true,
    }
}

/// Mutes cables, or unmutes them when all are muted.
fn mute(cables: Vec<&Cable>) -> Option<FlowAction> {
    let on = !cables.iter().all(|c| c.mute());
    act(Deed::new("mute", cables.iter().flat_map(|c| c.with(|p| p.mute = on)).collect()))
}

fn bypass(state: &State, bus: u32, actions: &mut Vec<FlowAction>) {
    let held = units(state, bus);
    let on = !held.iter().all(|h| h.bypassed);
    let each = held.iter().filter(|h| h.bypassed != on).filter_map(|h| h.key);
    let edits = each.map(|k| Edit::Fx(Command::SetEffectBypass { bus: BusRef::IdFx(bus, k), bypass: on }));
    actions.extend(act(Deed::new(if on { "bypass" } else { "switching on" }, edits.collect())));
}

fn remove_bus(v: &Views, bus: u32, actions: &mut Vec<FlowAction>) {
    actions.push(FlowAction::Edit(if v.patching {
        Edit::Fx(Command::HealBus { bus: BusRef::Id(bus) })
    } else {
        Edit::RemoveSlot { id: bus }
    }));
}

#[allow(clippy::too_many_arguments)]
fn duplicate(
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    k: Key,
    cam: &Camera,
    view: Rect,
    now: f64,
    actions: &mut Vec<FlowAction>,
) {
    if !v.patching || k.side != SideKey::Bus {
        return st.say("Only a bus can be duplicated", now);
    }
    let name = format!("{} copy", model::slot_name(v.state, k.slot));
    actions.push(FlowAction::Edit(Edit::Fx(Command::CloneBus { bus: BusRef::Id(k.slot), name })));
    if let Some(r) = scene.rects.get(&k) {
        let below = cam.to_bench(view, r.center_bottom()) + Vec2::new(0.0, 60.0 + r.height() / cam.zoom / 2.0);
        st.spawn = Some((below, now + 30.0));
    }
}

/// The wheel, the middle button and Space move the view.
fn move_view(ui: &mut Ui, st: &mut ScreenState, cam: &Camera, view: Rect, hover: Option<Pos2>) {
    let free = hover.filter(|p| !st.covered.iter().any(|r| r.contains(*p)) && st.picker.is_none() && !st.sheet);
    let typing = ui.ctx().text_edit_focused();
    let space = !typing && ui.input(|i| i.key_down(Press::Space));
    if space && free.is_some() {
        // Over everything, so that a drag moves the view and nothing on it.
        let r = ui.interact(view, Id::new("flow-hand"), Sense::click_and_drag());
        ui.ctx().set_cursor_icon(if r.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
    }
    let (zoom, scroll, middle, primary, delta) = ui.input(|i| {
        let p = &i.pointer;
        (i.zoom_delta(), i.smooth_scroll_delta, p.middle_down(), p.primary_down(), p.delta())
    });
    if middle || (space && primary && st.grab == Grab::Nothing) {
        if hover.is_some() && delta != Vec2::ZERO {
            st.cam = Camera { at: st.cam.at - delta / cam.zoom, ..st.cam };
            // Under the hand the view does not lag.
            st.shown = Some(Camera { at: cam.at - delta / cam.zoom, ..*cam });
            st.looked = true;
        }
        return;
    }
    let Some(p) = free else { return };
    if zoom != 1.0 {
        st.cam = st.cam.zoomed(view, p, zoom);
        st.looked = true;
    } else if scroll != Vec2::ZERO {
        st.cam.at -= scroll / st.cam.zoom;
        st.looked = true;
    }
}

/// The tag on the cable under the pointer, or on the one selected.
#[allow(clippy::too_many_arguments)]
fn cable_tag(
    ui: &mut Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    strands: &[Strand],
    hot: Option<usize>,
    over: Option<Pos2>,
    view: Rect,
    skin: &GearSkin,
    motion: &mut Motion,
    now: f64,
    covered: &mut Vec<Rect>,
    actions: &mut Vec<FlowAction>,
) {
    let one = match st.picked.iter().collect::<Vec<_>>()[..] {
        [Item::Cable(id)] => Some(*id),
        _ => None,
    };
    if let (Some(i), Some(p)) = (hot, over) {
        let s = &strands[i];
        match &mut st.tag {
            Some(t) if t.id == s.id => t.touched = now,
            _ => {
                let bends = &s.course.bends;
                let near = |b: &(usize, &crate::river::Bend)| (b.1.at.distance(p) * 10.0) as i64;
                let at = bends.iter().enumerate().min_by_key(near).map_or(0, |b| b.0);
                let along = at as f32 / (bends.len().max(2) - 1) as f32;
                st.tag = Some(Tag { id: s.id, along, since: now, touched: now });
            }
        }
    }
    if st.tag.is_some_and(|t| Some(t.id) != one && now - t.touched > tag::LINGER) {
        st.tag = None;
    }
    if st.tag.is_none() {
        st.tag = one.map(|id| Tag { id, along: 0.5, since: now - 1.0, touched: now });
    }
    let Some(t) = st.tag else { return };
    let known = strands.iter().find(|s| s.id == t.id && !s.course.bends.is_empty()).zip(scene.cable(t.id));
    let Some((s, c)) = known else {
        st.tag = None;
        return;
    };
    if Some(t.id) != one {
        motion.wake();
    }
    let k = ((now - t.since - tag::WAIT) / 0.10).clamp(0.0, 1.0) as f32;
    let k = if motion.reduce {
        if k > 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        k
    };
    if k <= 0.0 {
        return;
    }
    let Some(at) = cables::at(&s.course, t.along).filter(|p| view.contains(*p)) else { return };
    let r = tag::place(view.shrink2(Vec2::new(0.0, 44.0)), at);
    covered.push(r.expand(3.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(view).id_salt("flow-tag-ui"));
    child.multiply_opacity(k);
    let heard = c.routes.iter().filter_map(|p| Some(model::peak_db(v.meters, true, p.input)? + p.gain_db));
    let level = if c.mute() { -90.0 } else { heard.fold(-90.0, f32::max) };
    let name = cable_name(v, c);
    let (done, on) = tag::show(&mut child, r, c, &name, level, skin, motion, v.editable, v.patching, s.colour, k);
    if on {
        if let Some(t) = &mut st.tag {
            t.touched = now;
        }
    }
    let deed = match done {
        Some(tag::Done::Gain(db)) => Deed::new("cable gain", c.with(|p| p.gain_db = db)),
        Some(tag::Done::Mute) => Deed::new("cable mute", c.with(|p| p.mute = !c.mute())),
        Some(tag::Done::Invert) => Deed::new("cable polarity", c.with(|p| p.invert = !c.invert())),
        Some(tag::Done::Delete) => Deed::new("deleting a cable", c.cut()),
        Some(tag::Done::Between) => return between(ui, st, scene, t.id),
        None => return,
    };
    actions.extend(act(deed));
}

/// The bars at the top, the map, the hints, and what slides over them.
#[allow(clippy::too_many_arguments)]
fn overlays(
    ui: &mut Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    cables: &[Cable],
    wrong: &[Issue],
    places: &Places,
    panels: &[Panel],
    links: &[(Key, Key)],
    cam: &Camera,
    view: Rect,
    skin: &GearSkin,
    motion: &mut Motion,
    now: f64,
    covered: &mut Vec<Rect>,
    actions: &mut Vec<FlowAction>,
) {
    // The bar.
    let count = wrong.iter().filter(|i| i.severity != Severity::Info).count();
    let health = if count == 0 { "Health".to_string() } else { format!("Health  {count}") };
    let size: Vec2 = ui.data(|d| d.get_temp(Id::new("flow-bar-size"))).unwrap_or(Vec2::new(520.0, 24.0));
    let bar =
        Rect::from_min_size(Pos2::new(view.right() - size.x - 30.0, view.top() + 12.0), size + Vec2::new(18.0, 14.0));
    paint::floating(ui.painter(), bar, skin, 12);
    let _ = ui.interact(bar, Id::new("flow-bar"), Sense::click_and_drag());
    covered.push(bar);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(bar.min + Vec2::new(9.0, 7.0), Vec2::new(900.0, 24.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center))
            .id_salt("flow-bar-row"),
    );
    row.spacing_mut().item_spacing.x = 6.0;
    let mut cmds = Vec::new();
    row.add_enabled_ui(v.editable, |ui| {
        if paint::pill_lit(ui, "+  Add", "Add to the bench", true, skin).clicked() {
            cmds.push(Cmd::Add);
        }
    });
    if paint::pill_latched(&mut row, "List", "List of things to add", v.shelf, skin).clicked() {
        actions.push(FlowAction::Shelf(!v.shelf));
    }
    if paint::pill_labeled(&mut row, "Tidy", "Tidy up", skin).clicked() {
        cmds.push(Cmd::Tidy);
    }
    if paint::pill_labeled(&mut row, "Fit", "Fit all", skin).clicked() {
        cmds.push(Cmd::Fit);
    }
    if paint::pill_labeled(&mut row, "\u{2212}", "Zoom out", skin).clicked() {
        cmds.push(Cmd::Zoom(1.0 / 1.25));
    }
    let (z, resp) = row.allocate_exact_size(Vec2::new(44.0, 24.0), Sense::hover());
    let zoom = format!("{:.0} %", cam.zoom * 100.0);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("Zoom {zoom}")));
    let f = paint::font(ui.ctx(), "label-bold", 12.0);
    row.painter().text(z.center(), Align2::CENTER_CENTER, zoom, f, skin.ink);
    if paint::pill_labeled(&mut row, "+", "Zoom in", skin).clicked() {
        cmds.push(Cmd::Zoom(1.25));
    }
    let gone = hidden::list(v).len();
    let label = if gone == 0 { "Hidden".to_string() } else { format!("Hidden  {gone}") };
    if paint::pill_latched(&mut row, &label, "Hidden devices", st.tray, skin).clicked() {
        st.tray = !st.tray;
        st.health = false;
    }
    let open = st.health;
    let says = format!("Health \u{b7} {count} issue{}", if count == 1 { "" } else { "s" });
    let faults = wrong.iter().any(|i| i.severity == Severity::Fault);
    let key = if count > 0 && !open {
        paint::pill_tinted(&mut row, &health, &says, if faults { RED } else { AMBER }, skin)
    } else {
        paint::pill_latched(&mut row, &health, &says, open, skin)
    };
    if key.clicked() {
        cmds.push(Cmd::Health);
    }
    if paint::pill_labeled(&mut row, "?", "Shortcuts", skin).clicked() {
        cmds.push(Cmd::Help);
    }
    ui.data_mut(|d| d.insert_temp(Id::new("flow-bar-size"), Vec2::new(row.min_rect().width(), 24.0)));
    for c in cmds {
        command(c, ui, v, st, scene, cam, view, None, now, panels, links, actions);
    }

    // The map, where there is room and something to find.
    if view.width() > 700.0 && view.height() > 420.0 && panels.len() > 1 {
        let r = Rect::from_min_size(view.max - bench::MAP - Vec2::splat(14.0), bench::MAP);
        let at: Vec<(Key, Rect, Color32)> = panels
            .iter()
            .filter_map(|p| Some((p.key, layout::rect(places, &st.seen, p.key)?, slot_color(v, p.key.slot))))
            .collect();
        let find = |k: Key| at.iter().find(|a| a.0 == k);
        let mut lines: HashMap<(Key, Key), bool> = HashMap::new();
        for c in cables {
            if let (Some(a), Some(b)) = (scene.jacks.get(&c.from), scene.jacks.get(&c.to)) {
                *lines.entry((a.1, b.1)).or_default() |= st.current.levels.contains_key(&c.id());
            }
        }
        let lines: Vec<_> =
            lines.into_iter().filter_map(|((a, b), on)| Some((find(a)?.1, find(b)?.1, find(a)?.2, on))).collect();
        if let Some(p) = bench::map(ui, r, view, cam, &at, &lines, skin) {
            st.cam.at = p;
            st.looked = true;
        }
        covered.push(r);
    }
    hints(ui, st, view, skin, now, motion);

    let slide = motion.tween(Id::new("flow-health-slide"), if st.health { 1.0 } else { 0.0 }, Curve::Enter, ENTER);
    if slide > 0.0 {
        let w = drawer::W.min(view.width() - 40.0);
        let r = Rect::from_min_size(
            Pos2::new(view.right() - (w + 14.0) * slide, view.top() + 62.0),
            Vec2::new(w, view.height() - 76.0),
        );
        covered.push(r);
        if drawer::show(ui, r, v, skin, actions) {
            st.health = false;
        }
    }
    let slide = motion.tween(Id::new("flow-tray-slide"), if st.tray { 1.0 } else { 0.0 }, Curve::Enter, ENTER);
    if slide > 0.0 {
        let w = hidden::W.min(view.width() - 40.0);
        let tall = hidden::height(v).min(view.height() - 76.0);
        let at = Pos2::new(view.right() - (w + 14.0) * slide, view.top() + 62.0);
        let r = Rect::from_min_size(at, Vec2::new(w, tall));
        covered.push(r);
        match hidden::show(ui, r, v, &|s| slot_color(v, s), skin) {
            Some(hidden::Asked::Show(ids)) => bring_back(v, st, &ids, now, actions),
            Some(hidden::Asked::HideIdle) => put_away(v, st, &hidden::idle(v), now, actions),
            Some(hidden::Asked::Close) => st.tray = false,
            None => {}
        }
    }
    if let Some(mut pk) = st.picker.take() {
        match picker::show(ui, view, v, skin, &mut pk) {
            picker::Outcome::Open => st.picker = Some(pk),
            picker::Outcome::Closed | picker::Outcome::Dragged => {}
            picker::Outcome::Chosen(c) => chosen(v, st, scene, pk.what, c, now, actions),
            picker::Outcome::Dock(on) => actions.push(FlowAction::Shelf(on)),
        }
    }
    let k = motion.tween(Id::new("flow-sheet-k"), if st.sheet { 1.0 } else { 0.0 }, Curve::Enter, 0.16);
    if k > 0.0 && keys::sheet(ui, view, skin, k) {
        st.sheet = false;
    }
}

/// What the hand can do next, along the bottom.
fn hints(ui: &Ui, st: &ScreenState, view: Rect, skin: &GearSkin, now: f64, motion: &mut Motion) {
    let p = ui.painter();
    let pen = Pen { p, z: 1.0, s: skin };
    let y = view.bottom() - 32.0;
    if let Some((text, _)) = st.note.as_ref().filter(|n| now < n.1) {
        motion.wake();
        return chip(ui, Pos2::new(view.left(), y - 26.0), text, AMBER, skin, view);
    }
    let cable = st.picked.iter().any(|i| matches!(i, Item::Cable(_)));
    let module = st.picked.iter().any(|i| matches!(i, Item::Module(_)));
    let list: &[(&str, &str)] = match &st.grab {
        Grab::Wire(w) if w.moving.is_some() => &[("Drop", "on a jack: move it"), ("Esc", "put it back")],
        Grab::Wire(_) => &[("Shift", "stereo pair"), ("Alt", "keep going"), ("Esc", "cancel")],
        _ if DragAndDrop::has_payload_of_type::<Grip>(ui.ctx()) => {
            &[("Drop", "on the bench: its own bus"), ("Drop", "on a cable: in between"), ("Ctrl", "copy to a bus")]
        }
        Grab::Modules(..) => &[("Shift", "drop a bus into a cable"), ("Alt", "no snapping")],
        _ if cable => &[
            ("\u{2191} \u{2193}", "gain"),
            ("M", "mute"),
            ("I", "invert"),
            ("A", "effect in between"),
            ("Del", "delete"),
        ],
        _ if module => &[("Enter", "open"), ("M", "mute"), ("B", "bypass"), ("Del", "remove a bus, hide a device")],
        _ => &[("Drag", "jack to jack"), ("Shift", "stereo pair"), ("A", "add"), ("F", "fit"), ("?", "all shortcuts")],
    };
    let mut x = view.left() + 16.0;
    for (cap, what) in list {
        let f = paint::font(ui.ctx(), "label", 11.5);
        let ink = skin.text(skin.ground_ink, 0.8);
        let w = p.layout_no_wrap(what.to_string(), f.clone(), ink).size().x;
        if x + w + 80.0 > view.right() - bench::MAP.x - 20.0 {
            break;
        }
        x += keys::cap(&pen, Pos2::new(x, y), cap) + 7.0;
        p.text(Pos2::new(x, y + 10.0), Align2::LEFT_CENTER, what, f, ink);
        x += w + 18.0;
    }
}

/// A bench with nothing on it.
fn empty(ui: &mut Ui, view: Rect, skin: &GearSkin, actions: &mut Vec<FlowAction>) {
    let p = ui.painter().clone();
    let r = Rect::from_center_size(view.center(), Vec2::new(460.0, 250.0));
    paint::floating(&p, r, skin, 16);
    let pen = Pen { p: &p, z: 1.0, s: skin };
    for (i, (key, c)) in [("device-mic", 3), ("bus", 5), ("device-speakers", 0)].into_iter().enumerate() {
        let c = skins::DEVICE_PALETTE[c];
        let pic = Rect::from_min_size(r.min + Vec2::new(35.0 + 138.0 * i as f32, 28.0), Vec2::new(114.0, 71.0));
        art::show(&pen, pic, key, c);
        if i < 2 {
            let y = pic.center().y;
            p.line_segment([Pos2::new(pic.right() + 4.0, y), Pos2::new(pic.right() + 20.0, y)], Stroke::new(3.0, c));
        }
    }
    let mid = r.center().x;
    pen.text(
        Pos2::new(mid, r.top() + 130.0),
        Align2::CENTER_CENTER,
        "Nothing to patch yet",
        19.0,
        true,
        skin.ink,
        420.0,
    );
    let line = "Add a microphone, an app or an interface, then drag cables between them.";
    pen.text(
        Pos2::new(mid, r.top() + 156.0),
        Align2::CENTER_CENTER,
        line,
        12.0,
        false,
        skin.text(skin.ink, 0.8),
        430.0,
    );
    let at = Rect::from_center_size(Pos2::new(mid, r.top() + 202.0), Vec2::new(220.0, 30.0));
    let mut row = ui.new_child(UiBuilder::new().max_rect(at).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 10.0;
    if paint::pill_lit(&mut row, "Choose devices", "Choose devices", true, skin).clicked() {
        actions.push(FlowAction::Devices);
    }
    pen.text(
        at.right_center() + Vec2::new(-72.0, 0.0),
        Align2::LEFT_CENTER,
        "or press A",
        12.0,
        false,
        skin.text(skin.ink, 0.8),
        90.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn keys_pressed(
    ui: &mut Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    cam: &Camera,
    view: Rect,
    hover: Option<Pos2>,
    now: f64,
    panels: &[Panel],
    links: &[(Key, Key)],
    actions: &mut Vec<FlowAction>,
) {
    let deed = Id::new("flow-menu-deed");
    if let Some(d) = ui.data_mut(|m| m.remove_temp::<Deed>(deed)) {
        actions.extend(act(d));
    }
    let ctx = ui.ctx().clone();
    let elsewhere = v.silent
        || st.picker.is_some()
        || ctx.text_edit_focused()
        || egui::Popup::is_any_open(&ctx)
        || ctx.memory(|m| m.top_modal_layer().is_some());
    if elsewhere {
        return;
    }
    let focused = ctx.memory(|m| m.focused());
    let cable = st.picked.iter().any(|i| matches!(i, Item::Cable(_)));
    let pressed = ui.input(|i| keys::pressed(i, cable, hover.is_some() && focused.is_none(), v.taken));
    for c in pressed {
        // A widget with the keyboard's focus has the arrows and Enter.
        if focused.is_some() && matches!(c, Cmd::Gain(_) | Cmd::Walk(_) | Cmd::Open) {
            continue;
        }
        command(c, ui, v, st, scene, cam, view, hover, now, panels, links, actions);
    }
}

#[allow(clippy::too_many_arguments)]
fn command(
    c: Cmd,
    ui: &Ui,
    v: &Views,
    st: &mut ScreenState,
    scene: &Scene,
    cam: &Camera,
    view: Rect,
    hover: Option<Pos2>,
    now: f64,
    panels: &[Panel],
    links: &[(Key, Key)],
    actions: &mut Vec<FlowAction>,
) {
    if st.sheet {
        if matches!(c, Cmd::Cancel | Cmd::Help) {
            st.sheet = false;
        }
        return;
    }
    let cables: Vec<&Cable> = scene.cables.iter().filter(|c| st.picked.contains(&Item::Cable(c.id()))).collect();
    let modules: Vec<Key> = st
        .picked
        .iter()
        .filter_map(|i| match i {
            Item::Module(k) => Some(*k),
            _ => None,
        })
        .collect();
    let effects: Vec<(u32, u32)> = st
        .picked
        .iter()
        .filter_map(|i| match i {
            Item::Effect(b, k) => Some((*b, *k)),
            _ => None,
        })
        .collect();
    match c {
        Cmd::Cancel => {
            if st.grab != Grab::Nothing {
                st.grab = Grab::Nothing;
            } else if st.health {
                st.health = false;
            } else if st.tray {
                st.tray = false;
            } else {
                st.picked.clear();
                st.tag = None;
            }
        }
        Cmd::Delete => {
            let label = if cables.len() == 1 { "deleting a cable" } else { "deleting cables" };
            actions.extend(act(Deed::new(label, cables.iter().flat_map(|c| c.cut()).collect())));
            for (bus, key) in effects {
                let bus = BusRef::IdFx(bus, key);
                actions.push(FlowAction::Edit(Edit::Fx(Command::UnloadPlugin { bus })));
            }
            for k in modules.iter().filter(|k| k.side == SideKey::Bus) {
                remove_bus(v, k.slot, actions);
            }
            // A device only leaves the bench.
            let devices: Vec<u32> = modules.iter().filter(|k| k.side != SideKey::Bus).map(|k| k.slot).collect();
            put_away(v, st, &devices, now, actions);
        }
        Cmd::Mute => {
            let mut all = cables;
            for k in modules {
                all.extend(scene.own(k));
            }
            actions.extend(mute(all));
        }
        Cmd::Invert => {
            let on = !cables.iter().all(|c| c.invert());
            actions.extend(act(Deed::new("polarity", cables.iter().flat_map(|c| c.with(|p| p.invert = on)).collect())));
        }
        Cmd::Bypass => {
            let mut edits = Vec::new();
            for (bus, key) in effects {
                let held = units(v.state, bus);
                if let Some(h) = held.iter().find(|h| h.key == Some(key)) {
                    let bus = BusRef::IdFx(bus, key);
                    edits.push(Edit::Fx(Command::SetEffectBypass { bus, bypass: !h.bypassed }));
                }
            }
            actions.extend(act(Deed::new("bypass", edits)));
            for k in modules.iter().filter(|k| k.side == SideKey::Bus) {
                bypass(v.state, k.slot, actions);
            }
        }
        Cmd::Gain(by) => {
            let to = |db: f32| ((db + by) * 10.0).round() / 10.0;
            let edits = cables.iter().flat_map(|c| c.with(|p| p.gain_db = to(p.gain_db).clamp(-60.0, 24.0)));
            actions.extend(act(Deed::new("cable gain", edits.collect())));
        }
        Cmd::Walk(way) => {
            let rects: Vec<(Key, Rect)> = scene.rects.iter().map(|(k, r)| (*k, *r)).collect();
            if let Some(k) = layout::step_to(&rects, modules.first().copied(), way) {
                st.pick(Item::Module(k), false);
                // Into view, if it is not.
                let r = scene.rects[&k];
                if !view.shrink(20.0).contains(r.center()) {
                    st.cam.at = cam.to_bench(view, r.center());
                    st.looked = true;
                }
            }
        }
        Cmd::Open => {
            if let Some(c) = cables.first().filter(|_| v.patching && v.editable) {
                between(ui, st, scene, c.id());
            } else if let Some((bus, _)) = effects.first() {
                actions.push(FlowAction::Rack(*bus));
            } else if let Some(k) = modules.first() {
                actions.push(if k.side == SideKey::Bus { FlowAction::Rack(k.slot) } else { FlowAction::Devices });
            }
        }
        Cmd::All => {
            st.picked = scene.rects.keys().map(|k| Item::Module(*k)).collect();
            let whole = scene.cables.iter().filter(|c| scene.middle(c).is_some());
            st.picked.extend(whole.map(|c| Item::Cable(c.id())));
        }
        Cmd::Duplicate => {
            for k in modules {
                duplicate(v, st, scene, k, cam, view, now, actions);
            }
        }
        Cmd::Add if v.editable && v.patching && cables.len() == 1 && modules.is_empty() => {
            between(ui, st, scene, cables[0].id());
        }
        Cmd::Add if v.editable => {
            let at = hover.unwrap_or(view.center());
            st.picker = Some(Picker::new(For::Bench(cam.to_bench(view, at)), at));
        }
        Cmd::Add => {}
        Cmd::Fit => st.looked = false,
        Cmd::FitPicked => {
            let on = modules.iter().filter_map(|k| scene.rects.get(k)).copied().reduce(|a, b| a.union(b));
            if let Some(r) = on {
                let r = Rect::from_min_max(cam.to_bench(view, r.min), cam.to_bench(view, r.max));
                st.cam = Camera::fit(view, r);
                st.looked = true;
            }
        }
        Cmd::Tidy => {
            let to = layout::tidy(&st.seen, links);
            st.put(v, panels, &to);
            st.looked = false;
            actions.push(FlowAction::Places(st.places.clone()));
        }
        Cmd::Help => st.sheet = true,
        Cmd::Health => {
            st.health = !st.health;
            st.tray = false;
        }
        Cmd::List => actions.push(FlowAction::Shelf(!v.shelf)),
        Cmd::Zoom(by) => {
            st.cam = st.cam.zoomed(view, hover.unwrap_or(view.center()), by);
            st.looked = true;
        }
    }
}
