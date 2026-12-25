//! The command palette (Ctrl+K): type what you want. "mic to stream" makes
//! the route; screens, scenes and tools are found by name.

use confluence_api::{Command, PointState, SlotState, State};
use eframe::egui::{self, Align2, Color32, Id, Key, Pos2, Rect, Sense, Vec2, WidgetInfo, WidgetType};

use crate::app::Screen;
use crate::commands::Edit;
use crate::gear::icons::{self, Icon};
use crate::gear::skins::{Finish, GearSkin, OLED_CYAN};
use crate::gear::{desk, lit, motion, paint};
use crate::matrix::Selection;
use crate::names;
use crate::theme::clamp_gain;

/// Rows shown at once.
const SHOWN: usize = 9;
const ROW_H: f32 = 32.0;
const WIDTH: f32 = 560.0;

/// Windows the palette opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Soundboard,
    Actions,
    Scripts,
    Scriptlets,
    PluginLibrary,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Go(Screen),
    Open(Tool),
    Inspector,
    Fit,
    /// Dress the window in a finish.
    Finish(Finish),
    /// Show buses in series on the matrix by their ends only, or in full.
    ChainEnds(bool),
    /// Leave out of the matrix what is hidden on the Flow screen, or show it.
    LeaveOutHidden(bool),
    Send(Edit),
    /// Route edits made together, then what they touched is selected.
    Routes {
        label: String,
        edits: Vec<Edit>,
        select: Selection,
    },
    Select(Selection),
    /// Put a built-in effect at the end of a bus.
    AddEffect {
        bus: u32,
        name: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub title: String,
    /// What it is, or what it will do, at the row's end.
    pub note: String,
    pub act: Act,
}

fn item(title: impl Into<String>, note: impl Into<String>, act: Act) -> Item {
    Item { title: title.into(), note: note.into(), act }
}

#[derive(Default)]
pub struct Palette {
    query: String,
    at: usize,
    fresh: bool,
}

impl Palette {
    pub fn new() -> Self {
        Palette { fresh: true, ..Default::default() }
    }
}

/// How well `query`'s words match `name`'s (`None`: one has no match).
/// A whole word beats a word's start, which beats its middle; letters in
/// order after a word's first ("strm") come last. Numbers match whole.
pub fn score(query: &str, name: &str) -> Option<i32> {
    let name = name.to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let query = query.to_lowercase();
    let mut total = 0;
    let mut asked = 0;
    for q in query.split_whitespace() {
        asked += 1;
        let number = q.chars().all(|c| c.is_ascii_digit());
        let best = words
            .iter()
            .filter_map(|w| {
                if *w == q {
                    Some(12)
                } else if number {
                    None
                } else if w.starts_with(q) {
                    Some(8)
                } else if q.len() > 1 && w.contains(q) {
                    Some(4)
                } else if q.len() > 1 && w.chars().next() == q.chars().next() && in_order(q, w) {
                    Some(2)
                } else {
                    None
                }
            })
            .max()?;
        total += best;
    }
    // Among equals, the shorter name is the closer one.
    (asked > 0).then(|| total * 4 - words.len() as i32)
}

fn in_order(q: &str, w: &str) -> bool {
    let mut letters = w.chars();
    q.chars().all(|c| letters.any(|x| x == c))
}

/// One end of a route: a device's channels, or one channel.
#[derive(Clone, Debug, PartialEq)]
struct End {
    name: String,
    channels: Vec<u32>,
}

fn ends(slots: &[SlotState], input: bool, query: &str) -> Vec<(i32, End)> {
    let mut found: Vec<(i32, End)> = Vec::new();
    for s in slots {
        let (first, n) = if input { (s.first_input, s.inputs) } else { (s.first_output, s.outputs) };
        if n == 0 {
            continue;
        }
        let device = names::device(s, &s.name, true);
        // A device renamed by the user is still found by its own name.
        if let Some(k) = score(query, &device).max(score(query, &s.name).map(|k| k - 1)) {
            found.push((k + 1, End { name: device.clone(), channels: (first..first + n).collect() }));
        }
        for i in 0..n {
            let ch = names::channel(s, input, i as usize);
            let full = format!("{device} {ch}");
            let k = score(query, &full).max(score(query, &format!("{device} {}", i + 1)));
            if let Some(k) = k {
                found.push((k, End { name: full, channels: vec![first + i] }));
            }
        }
    }
    found.sort_by_key(|(k, _)| std::cmp::Reverse(*k));
    found.truncate(4);
    found
}

/// The crosspoints between two ends: channel by channel, a single channel to
/// both of a device's first two, and a device's first two into one.
fn between(a: &End, b: &End) -> Vec<(u32, u32)> {
    match (a.channels.as_slice(), b.channels.as_slice()) {
        ([i], outs) => outs.iter().take(2).map(|o| (*i, *o)).collect(),
        (ins, [o]) => ins.iter().take(2).map(|i| (*i, *o)).collect(),
        (ins, outs) => ins.iter().copied().zip(outs.iter().copied()).collect(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Make,
    Remove,
    Mute(bool),
}

/// A route as typed: "[remove|mute|unmute] SOURCE to DESTINATION [-6 [dB]]".
struct Asked {
    verb: Verb,
    from: String,
    to: String,
    gain: Option<f32>,
}

fn parse(query: &str) -> Option<Asked> {
    let q = query.trim().to_lowercase().replace("->", " to ").replace(['>', '\u{2192}'], " to ");
    let mut words: Vec<&str> = q.split_whitespace().collect();
    let verb = match *words.first()? {
        "remove" | "unroute" | "disconnect" => Verb::Remove,
        "mute" => Verb::Mute(true),
        "unmute" => Verb::Mute(false),
        "route" | "send" | "connect" => {
            words.remove(0);
            Verb::Make
        }
        _ => Verb::Make,
    };
    if verb != Verb::Make {
        words.remove(0);
    }
    if words.last() == Some(&"db") {
        words.pop();
    }
    // Only a signed number is a gain: a plain one is a channel.
    let gain = words.last().and_then(|w| {
        let w = w.strip_suffix("db").unwrap_or(w).replace('\u{2212}', "-");
        (w.starts_with('-') || w.starts_with('+')).then(|| w.parse::<f32>().ok())?.filter(|g| g.is_finite())
    });
    if gain.is_some() {
        words.pop();
        if words.last() == Some(&"at") {
            words.pop();
        }
    }
    let split = words.iter().position(|w| *w == "to")?;
    let (from, to) = (words[..split].join(" "), words[split + 1..].join(" "));
    (!from.is_empty() && !to.is_empty()).then(|| Asked { verb, from, to, gain: gain.map(clamp_gain) })
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 route".into()
    } else {
        format!("{n} routes")
    }
}

/// The routes a query describes, best first.
fn routes(query: &str, state: &State) -> Vec<Item> {
    let Some(asked) = parse(query) else { return Vec::new() };
    let (sources, dests) = (ends(&state.slots, true, &asked.from), ends(&state.slots, false, &asked.to));
    let mut found: Vec<(i32, Item)> = Vec::new();
    for (ka, a) in &sources {
        for (kb, b) in &dests {
            let cells = between(a, b);
            let (Some(first), Some(last)) = (cells.first().copied(), cells.last().copied()) else { continue };
            let select = if first == last {
                Selection::Cell { input: first.0, output: first.1 }
            } else {
                Selection::Zone { from: first, to: last }
            };
            let old = |c: &(u32, u32)| state.points.iter().find(|p| (p.input, p.output) == *c);
            let set = |c: &(u32, u32), gain_db: f32, mute: bool, invert: bool| Edit::SetPoint {
                input: c.0,
                output: c.1,
                gain_db,
                mute,
                invert,
            };
            let there: Vec<&PointState> = cells.iter().filter_map(old).collect();
            let ends = format!("{} to {}", a.name, b.name);
            let (title, edits, note) = match asked.verb {
                Verb::Make => {
                    let edits: Vec<Edit> = cells
                        .iter()
                        .filter_map(|c| match (old(c), asked.gain) {
                            (None, g) => Some(set(c, g.unwrap_or(0.0), false, false)),
                            (Some(p), Some(g)) if p.gain_db != g => Some(set(c, g, p.mute, p.invert)),
                            _ => None,
                        })
                        .collect();
                    let note = format!("{} at {:+.1} dB", count(edits.len()), asked.gain.unwrap_or(0.0));
                    (format!("Route {ends}"), edits, note.replace("+0.0", "0"))
                }
                Verb::Remove => {
                    let edits: Vec<Edit> =
                        there.iter().map(|p| Edit::RemovePoint { input: p.input, output: p.output }).collect();
                    let note = count(edits.len());
                    (format!("Remove {ends}"), edits, note)
                }
                Verb::Mute(mute) => {
                    let edits: Vec<Edit> = there
                        .iter()
                        .filter(|p| p.mute != mute)
                        .map(|p| set(&(p.input, p.output), p.gain_db, mute, p.invert))
                        .collect();
                    let note = count(edits.len());
                    (format!("{} {ends}", if mute { "Mute" } else { "Unmute" }), edits, note)
                }
            };
            let it = if !edits.is_empty() {
                item(title.clone(), note, Act::Routes { label: title, edits, select })
            } else if !there.is_empty() {
                // Nothing to change: show it instead.
                item(ends, "Already so: show it", Act::Select(select))
            } else {
                continue;
            };
            found.push((ka + kb, it));
        }
    }
    found.sort_by_key(|(k, _)| std::cmp::Reverse(*k));
    found.into_iter().map(|(_, i)| i).take(6).collect()
}

/// Everything found by name.
fn commands(state: Option<&State>, tools: &[Tool], history: bool, rack: Option<u32>) -> Vec<Item> {
    let mut all = Vec::new();
    for (n, (screen, name)) in crate::shell::TABS.iter().enumerate() {
        all.push(item(*name, format!("Screen \u{b7} Ctrl+{}", n + 1), Act::Go(*screen)));
    }
    if let Some(state) = state {
        if history {
            if let Some(what) = &state.undo {
                all.push(item(format!("Undo {what}"), "Ctrl+Z", Act::Send(Edit::Undo)));
            }
            if let Some(what) = &state.redo {
                all.push(item(format!("Redo {what}"), "Ctrl+Y", Act::Send(Edit::Redo)));
            }
        }
        all.push(item(crate::hotkeys::PANIC, "Panic", Act::Send(Edit::Fx(Command::Panic))));
        for s in &state.scenes {
            all.push(item(
                format!("Recall {}", s.name),
                "Scene",
                Act::Send(Edit::RecallScene { name: s.name.clone() }),
            ));
        }
        for p in &state.soundboard.pads {
            all.push(item(format!("Play {}", p.name), "Soundboard", Act::Send(Edit::PlaySoundClip { id: p.id })));
        }
        if let Some(bus) = state.slots.iter().find(|s| Some(s.id) == rack) {
            for e in confluence_builtin::effects() {
                let act = Act::AddEffect { bus: bus.id, name: e.name };
                all.push(item(
                    format!("Add {}", e.display),
                    format!("Effect on {}", names::device(bus, &bus.name, true)),
                    act,
                ));
            }
        }
        for s in &state.slots {
            all.push(item(names::device(s, &s.name, true), "Show device", Act::Select(Selection::Slot(s.id))));
        }
    }
    for t in tools {
        let name = match t {
            Tool::Soundboard => "Soundboard",
            Tool::Actions => "Actions",
            Tool::Scripts => "Scripts",
            Tool::Scriptlets => "Scriptlets",
            Tool::PluginLibrary => "Plugin library",
        };
        all.push(item(name, "Open", Act::Open(*t)));
    }
    all.push(item("Inspector", "Show or hide", Act::Inspector));
    all.push(item("Fit the matrix", "Ctrl+0", Act::Fit));
    for (name, act) in [
        ("Chains: Full", Act::ChainEnds(false)),
        ("Chains: Ends only", Act::ChainEnds(true)),
        (crate::grid_view::LEAVE_OUT, Act::LeaveOutHidden(true)),
        ("Show devices hidden on Flow", Act::LeaveOutHidden(false)),
    ] {
        all.push(item(name, "Matrix", act));
    }
    for f in Finish::all() {
        all.push(item(format!("{} finish", f.name()), "The look of the app", Act::Finish(f)));
    }
    all
}

/// What `query` finds, best first; everything when it is empty.
pub fn find(query: &str, state: Option<&State>, tools: &[Tool], history: bool, rack: Option<u32>) -> Vec<Item> {
    let all = commands(state, tools, history, rack);
    if query.trim().is_empty() {
        return all;
    }
    let mut found = state.map(|s| routes(query, s)).unwrap_or_default();
    let mut named: Vec<(i32, Item)> = all.into_iter().filter_map(|i| Some((score(query, &i.title)?, i))).collect();
    named.sort_by_key(|(k, _)| std::cmp::Reverse(*k));
    found.extend(named.into_iter().map(|(_, i)| i));
    found
}

/// The pictogram of what a row does.
fn icon_of(act: &Act) -> Icon {
    match act {
        Act::Go(screen) => crate::shell::tab_icon(*screen),
        Act::Open(Tool::Soundboard) => Icon::Pads,
        Act::Open(_) => Icon::Tools,
        Act::Inspector => Icon::Inspector,
        Act::Fit | Act::ChainEnds(_) | Act::LeaveOutHidden(_) => Icon::Matrix,
        Act::Finish(_) => Icon::Palette,
        Act::Routes { .. } => Icon::Flow,
        Act::AddEffect { .. } => Icon::Chip,
        Act::Select(_) => Icon::Devices,
        Act::Send(Edit::Undo) => Icon::Undo,
        Act::Send(Edit::Redo) => Icon::Swap,
        Act::Send(_) => Icon::Play,
    }
}

/// Draws the palette over the window. `Some(None)` closes it, `Some(Some(act))`
/// does something and closes it.
pub fn show(
    ctx: &egui::Context,
    p: &mut Palette,
    skin: &GearSkin,
    state: Option<&State>,
    tools: &[Tool],
    history: bool,
    rack: Option<u32>,
) -> Option<Option<Act>> {
    let screen = ctx.content_rect();
    let mut done = None;
    // Taken before the text box sees them: they move in the list, not the text.
    let (up, down, enter, esc) = ctx.input_mut(|i| {
        let mut key = |k| i.consume_key(egui::Modifiers::NONE, k);
        (key(Key::ArrowUp), key(Key::ArrowDown), key(Key::Enter), key(Key::Escape))
    });
    // The desk behind dims, and a click on it closes the palette.
    let shade = egui::Area::new(Id::new("palette-shade")).order(egui::Order::Foreground).fixed_pos(screen.min);
    let away = shade.show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(120));
        resp.clicked()
    });
    if away.inner || esc {
        done = Some(None);
    }
    let w = WIDTH.min(screen.width() - 32.0);
    let top = Pos2::new(screen.center().x - w / 2.0, screen.top() + (screen.height() * 0.14).min(120.0));
    let area = egui::Area::new(Id::new("palette")).order(egui::Order::Tooltip).fixed_pos(top);
    area.show(ctx, |ui| {
        let before = p.query.clone();
        let found = find(&p.query, state, tools, history, rack);
        let rows = found.len().min(SHOWN);
        let h = 74.0 + rows.max(1) as f32 * ROW_H + 12.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
        paint::floating(ui.painter(), r, skin, 14);
        // The search glass lights the plate under it.
        lit::light(ctx, Pos2::new(r.left() + 40.0, r.top() + 70.0), 110.0, OLED_CYAN, 0.40, w * 0.7);
        let well = Rect::from_min_size(r.min + Vec2::splat(14.0), Vec2::new(w - 28.0, 44.0));
        paint::oled_well(ui.painter(), well, skin);
        let glass = Rect::from_center_size(Pos2::new(well.left() + 21.0, well.center().y), Vec2::splat(17.0));
        icons::draw(ui.painter(), glass, Icon::Search, paint::alpha(OLED_CYAN, 0.8));
        let room = Rect::from_min_max(well.min + Vec2::new(38.0, 8.0), well.max - Vec2::new(12.0, 8.0));
        let mut field = ui.new_child(egui::UiBuilder::new().max_rect(room));
        let font = paint::font(ctx, "oled", 24.0);
        let text = field.add(
            egui::TextEdit::singleline(&mut p.query)
                .id(Id::new("palette-query"))
                .frame(egui::Frame::NONE)
                .font(font.clone())
                .text_color(OLED_CYAN)
                .hint_text(egui::RichText::new("mic to stream").font(font).color(paint::alpha(OLED_CYAN, 0.35)))
                .desired_width(f32::INFINITY),
        );
        text.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, "Find or route"));
        if p.fresh || !text.has_focus() {
            text.request_focus();
            p.fresh = false;
        }
        if p.query != before {
            p.at = 0;
            ctx.request_repaint(); // the list is this frame's old query's
            return;
        }
        let last = found.len().saturating_sub(1);
        p.at = p.at.min(last);
        if down {
            p.at = if p.at == last { 0 } else { p.at + 1 };
        }
        if up {
            p.at = if p.at == 0 { last } else { p.at - 1 };
        }
        let list = Pos2::new(r.left() + 14.0, well.bottom() + 12.0);
        if found.is_empty() {
            let at = Pos2::new(list.x + 12.0, list.y + ROW_H / 2.0);
            let f = paint::font(ctx, "label-bold", 13.0);
            ui.painter().text(at, Align2::LEFT_CENTER, "Nothing by that name", f, paint::alpha(skin.ink, 0.6));
        }
        // The list scrolls to keep the chosen row in it.
        let first = (p.at + 1).saturating_sub(SHOWN);
        for (k, it) in found.iter().enumerate().skip(first).take(SHOWN) {
            let row = Rect::from_min_size(
                list + Vec2::new(0.0, (k - first) as f32 * ROW_H),
                Vec2::new(w - 28.0, ROW_H - 2.0),
            );
            let resp = ui.interact(row, Id::new(("palette-row", k)), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &it.title));
            let on = k == p.at;
            let t = paint::touch(ui.ctx(), &resp);
            let chosen = motion::spring(ctx, resp.id.with("chosen"), if on { 1.0 } else { 0.0 }, motion::SETTLE);
            desk::glow_row(ui.painter(), row, skin, 0.7 * t.hover, chosen.clamp(0.0, 1.0));
            let row = row.translate(Vec2::new(4.0 * t.hover.max(chosen), t.press));
            let note = ui.painter().text(
                row.right_center() - Vec2::new(12.0, 0.0),
                Align2::RIGHT_CENTER,
                &it.note,
                paint::font(ctx, "label", 11.5),
                paint::alpha(skin.ink, 0.62),
            );
            let room =
                ui.painter().with_clip_rect(Rect::from_min_max(row.min, Pos2::new(note.left() - 10.0, row.max.y)));
            let f = paint::font(ctx, "label-bold", 13.5);
            let mark = Rect::from_center_size(Pos2::new(row.left() + 25.0, row.center().y), Vec2::splat(14.0));
            icons::draw(ui.painter(), mark, icon_of(&it.act), skin.text(skin.ink, if on { 1.0 } else { 0.7 }));
            room.text(row.left_center() + Vec2::new(42.0, 0.0), Align2::LEFT_CENTER, &it.title, f, skin.ink);
            if resp.clicked() || (on && enter) {
                done = Some(Some(it.act.clone()));
            }
        }
    });
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(id: u32, name: &str, ins: (u32, u32), outs: (u32, u32), labels: &[&str]) -> SlotState {
        SlotState {
            id,
            name: name.into(),
            device: format!("asio:{name}"),
            role: confluence_api::ClockRole::Soft,
            online: true,
            first_input: ins.0,
            inputs: ins.1,
            first_output: outs.0,
            outputs: outs.1,
            color: None,
            input_names: vec![],
            output_names: vec![],
            label: None,
            input_labels: labels.iter().map(|l| Some(l.to_string())).collect(),
            output_labels: vec![],
        }
    }

    fn desk() -> State {
        crate::flow::tests::state(
            vec![
                slot(1, "GoXLR", (0, 3), (0, 2), &["Mic", "Game", "Music"]),
                slot(2, "Stream", (3, 0), (2, 2), &[]),
                slot(3, "Speakers", (3, 0), (4, 8), &[]),
            ],
            vec![],
            vec![],
        )
    }

    fn top(state: &State, q: &str) -> (String, Vec<(u32, u32, f32)>) {
        let it = find(q, Some(state), &[], true, None).remove(0);
        let cells = match &it.act {
            Act::Routes { edits, .. } => edits
                .iter()
                .map(|e| match e {
                    Edit::SetPoint { input, output, gain_db, .. } => (*input, *output, *gain_db),
                    Edit::RemovePoint { input, output } => (*input, *output, f32::NEG_INFINITY),
                    other => panic!("{other:?}"),
                })
                .collect(),
            _ => vec![],
        };
        (it.title, cells)
    }

    #[test]
    fn an_effect_is_added_to_the_racks_bus() {
        let slots = vec![slot(4, "FX", (0, 2), (0, 2), &[])];
        let mut s = crate::flow::tests::state(slots, Vec::new(), Vec::new());
        let bus = s.slots[0].id;
        s.slots[0].device = confluence_api::BUS_DEVICE.into();
        let act = Act::AddEffect { bus, name: "compressor" };
        assert_eq!(find("add compressor", Some(&s), &[], true, Some(bus)).remove(0).act, act);
        assert!(find("add compressor", Some(&s), &[], true, None).iter().all(|i| i.act != act));
    }

    #[test]
    fn a_route_is_made_by_naming_its_ends() {
        let s = desk();
        assert_eq!(
            top(&s, "mic to str"),
            ("Route GoXLR Mic to Stream".into(), vec![(0, 2, 0.0), (0, 3, 0.0)]),
            "one channel goes to both sides"
        );
        assert_eq!(top(&s, "mic > spk 3 -6 dB").1, vec![(0, 6, -6.0)], "a number is a channel, a signed one a gain");
        assert_eq!(top(&s, "goxlr to speakers").1, vec![(0, 4, 0.0), (1, 5, 0.0), (2, 6, 0.0)], "device to device");
        assert_eq!(top(&s, "music -> stream 1 at +3").1, vec![(2, 2, 3.0)]);
    }

    #[test]
    fn existing_routes_are_changed_only_as_asked() {
        let mut s = desk();
        s.points = vec![PointState { input: 0, output: 2, gain_db: -4.0, mute: false, invert: true }];
        assert_eq!(top(&s, "mic to stream").1, vec![(0, 3, 0.0)], "only what is missing");
        assert_eq!(top(&s, "remove mic to stream").1, vec![(0, 2, f32::NEG_INFINITY)]);
        assert_eq!(top(&s, "mute mic to stream"), ("Mute GoXLR Mic to Stream".into(), vec![(0, 2, -4.0)]));
        let shown = find("unmute mic to stream", Some(&s), &[], true, None).remove(0);
        assert!(matches!(shown.act, Act::Select(_)), "nothing to do: {shown:?}");
    }

    #[test]
    fn screens_tools_and_devices_are_found_by_name() {
        let s = desk();
        let first = |q: &str| find(q, Some(&s), &[Tool::Scripts, Tool::Scriptlets], true, None).remove(0).act;
        assert_eq!(first("set"), Act::Go(Screen::Settings));
        assert_eq!(first("scripts"), Act::Open(Tool::Scripts));
        assert_eq!(first("speak"), Act::Select(Selection::Slot(3)));
        assert!(find("zzz", Some(&s), &[], true, None).is_empty());
        assert!(find("", None, &[], false, None).len() >= 5, "works without an engine");
    }

    #[test]
    fn half_typed_queries_are_harmless() {
        let s = desk();
        for q in ["to", " to ", "mic to", "to str", "mute", "remove", "-", "> >", "-6 db", "db", "mic to str -"] {
            let _ = find(q, Some(&s), &[], true, None);
        }
    }
}
