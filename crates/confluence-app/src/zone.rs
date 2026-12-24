//! A rectangle of crosspoints: copying, pasting, patching and trimming many
//! routes as one edit.

use confluence_api::PointState;
use eframe::egui;

use crate::commands::Edit;
use crate::gear::desk;
use crate::matrix::{GridLayout, Selection};
use crate::theme::clamp_gain;

/// The channels of a rectangle of lines, in the order the grid shows them.
/// Folded lines are left out: they are several channels each.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Zone {
    pub inputs: Vec<u32>,
    pub outputs: Vec<u32>,
}

/// One copied route, by its place in the zone.
#[derive(Clone, Debug, PartialEq)]
struct Copied {
    row: usize,
    col: usize,
    gain_db: f32,
    mute: bool,
    invert: bool,
}

/// What was last copied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    rows: usize,
    cols: usize,
    routes: Vec<Copied>,
}

impl Clip {
    /// The routes as text, one a line: row, column and gain in the zone.
    pub fn text(&self) -> String {
        let mut t = format!("{} \u{d7} {}: {}", self.rows, self.cols, routes_word(self.routes.len()));
        for x in &self.routes {
            let (mute, invert) = (if x.mute { ", muted" } else { "" }, if x.invert { ", inverted" } else { "" });
            t.push_str(&format!("\n{} to {}: {:+.1} dB{mute}{invert}", x.row + 1, x.col + 1, x.gain_db));
        }
        t
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Copy,
    Cut,
    Paste,
    /// Remove every route in the zone.
    Clear,
    /// First to first, second to second.
    OneToOne,
    /// Odd inputs to odd outputs, even to even.
    Pairs,
    /// Every input to every output.
    All,
    /// Mute every route, or unmute them when all are muted.
    Mute,
    Invert,
    /// Change every route's gain by this many dB.
    Nudge(f32),
}

fn set(input: u32, output: u32, gain_db: f32, mute: bool, invert: bool) -> Edit {
    Edit::SetPoint { input, output, gain_db, mute, invert }
}

fn routes_word(n: usize) -> String {
    if n == 1 {
        "1 route".into()
    } else {
        format!("{n} routes")
    }
}

impl Zone {
    /// The zone a selection covers: a cell is a zone of one.
    pub fn of(l: &GridLayout, s: &Selection) -> Option<Zone> {
        let (from, to) = match *s {
            Selection::Cell { input, output } => ((input, output), (input, output)),
            Selection::Zone { from, to } => (from, to),
            _ => return None,
        };
        let ((r0, c0), (r1, c1)) = (l.cell_of(from.0, from.1)?, l.cell_of(to.0, to.1)?);
        let z = Zone {
            inputs: (r0.min(r1)..=r0.max(r1)).filter_map(|r| l.rows.global(r)).collect(),
            outputs: (c0.min(c1)..=c0.max(c1)).filter_map(|c| l.cols.global(c)).collect(),
        };
        (!z.inputs.is_empty() && !z.outputs.is_empty()).then_some(z)
    }

    /// The selection that covers this zone.
    fn selection(&self) -> Selection {
        match (self.inputs.as_slice(), self.outputs.as_slice()) {
            ([], _) | (_, []) => Selection::None,
            ([i], [o]) => Selection::Cell { input: *i, output: *o },
            (ins, outs) => Selection::Zone { from: (ins[0], outs[0]), to: (ins[ins.len() - 1], outs[outs.len() - 1]) },
        }
    }

    pub fn cells(&self) -> usize {
        self.inputs.len() * self.outputs.len()
    }

    /// The zone's routes as (row, column, route).
    pub fn routes(&self, at: &dyn Fn(u32, u32) -> Option<PointState>) -> Vec<(usize, usize, PointState)> {
        let mut found = Vec::new();
        for (r, i) in self.inputs.iter().enumerate() {
            for (c, o) in self.outputs.iter().enumerate() {
                if let Some(p) = at(*i, *o) {
                    found.push((r, c, p));
                }
            }
        }
        found
    }

    /// Where `clip` lands when pasted here: from the zone's first cell, over
    /// the lines the grid shows, as far as they go. A single copied cell
    /// fills the whole zone.
    fn target(&self, l: &GridLayout, clip: &Clip) -> Zone {
        if (clip.rows, clip.cols) == (1, 1) {
            return self.clone();
        }
        let from = |axis: &crate::matrix::Axis, first: Option<&u32>, n: usize| -> Vec<u32> {
            let Some(start) = first.and_then(|c| axis.index_of(*c)) else { return Vec::new() };
            (start..axis.len).filter_map(|k| axis.global(k)).take(n).collect()
        };
        Zone {
            inputs: from(&l.rows, self.inputs.first(), clip.rows),
            outputs: from(&l.cols, self.outputs.first(), clip.cols),
        }
    }
}

/// What an operation comes to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The undo step's name.
    pub label: String,
    pub edits: Vec<Edit>,
    /// The new clipboard, if something was copied.
    pub clip: Option<Clip>,
    /// What to select afterwards.
    pub select: Option<Selection>,
}

/// Works out `op` on `zone`; `at` gives a crosspoint's route as shown.
pub fn apply(
    op: Op,
    zone: &Zone,
    l: &GridLayout,
    clip: Option<&Clip>,
    at: &dyn Fn(u32, u32) -> Option<PointState>,
) -> Outcome {
    let routes = zone.routes(at);
    let n = routes.len();
    let remove = |p: &PointState| Edit::RemovePoint { input: p.input, output: p.output };
    let copied = || Clip {
        rows: zone.inputs.len(),
        cols: zone.outputs.len(),
        routes: routes
            .iter()
            .map(|(row, col, p)| Copied { row: *row, col: *col, gain_db: p.gain_db, mute: p.mute, invert: p.invert })
            .collect(),
    };
    // A pattern leaves exactly its routes: one already there keeps its gain.
    let pattern = |label: &str, wanted: &dyn Fn(usize, usize) -> bool| {
        let mut edits = Vec::new();
        for (r, i) in zone.inputs.iter().enumerate() {
            for (c, o) in zone.outputs.iter().enumerate() {
                match (wanted(r, c), at(*i, *o)) {
                    (true, None) => edits.push(set(*i, *o, 0.0, false, false)),
                    (false, Some(p)) => edits.push(remove(&p)),
                    _ => {}
                }
            }
        }
        Outcome { label: label.into(), edits, ..Default::default() }
    };
    match op {
        Op::Copy => Outcome { clip: Some(copied()), ..Default::default() },
        Op::Cut => Outcome {
            label: format!("Cut {}", routes_word(n)),
            edits: routes.iter().map(|(_, _, p)| remove(p)).collect(),
            clip: Some(copied()),
            select: None,
        },
        Op::Clear => Outcome {
            label: format!("Remove {}", routes_word(n)),
            edits: routes.iter().map(|(_, _, p)| remove(p)).collect(),
            ..Default::default()
        },
        Op::Paste => {
            let Some(clip) = clip else { return Outcome::default() };
            let to = zone.target(l, clip);
            let fill = (clip.rows, clip.cols) == (1, 1);
            let mut edits = Vec::new();
            let mut pasted = 0;
            for (r, i) in to.inputs.iter().enumerate() {
                for (c, o) in to.outputs.iter().enumerate() {
                    let from = if fill { (0, 0) } else { (r, c) };
                    let new = clip.routes.iter().find(|x| (x.row, x.col) == from);
                    pasted += usize::from(new.is_some());
                    match (new, at(*i, *o)) {
                        (Some(x), old) => {
                            let same =
                                old.is_some_and(|p| (p.gain_db, p.mute, p.invert) == (x.gain_db, x.mute, x.invert));
                            if !same {
                                edits.push(set(*i, *o, x.gain_db, x.mute, x.invert));
                            }
                        }
                        (None, Some(p)) => edits.push(remove(&p)),
                        (None, None) => {}
                    }
                }
            }
            Outcome { label: format!("Paste {}", routes_word(pasted)), edits, clip: None, select: Some(to.selection()) }
        }
        Op::OneToOne => pattern("Patch one to one", &|r, c| r == c),
        Op::Pairs => pattern("Patch in pairs", &|r, c| r % 2 == c % 2),
        Op::All => pattern("Patch all to all", &|_, _| true),
        Op::Mute => {
            let mute = routes.iter().any(|(_, _, p)| !p.mute);
            Outcome {
                label: format!("{} {}", if mute { "Mute" } else { "Unmute" }, routes_word(n)),
                edits: routes
                    .iter()
                    .filter(|(_, _, p)| p.mute != mute)
                    .map(|(_, _, p)| set(p.input, p.output, p.gain_db, mute, p.invert))
                    .collect(),
                ..Default::default()
            }
        }
        Op::Invert => Outcome {
            label: format!("Invert {}", routes_word(n)),
            edits: routes.iter().map(|(_, _, p)| set(p.input, p.output, p.gain_db, p.mute, !p.invert)).collect(),
            ..Default::default()
        },
        Op::Nudge(db) => Outcome {
            label: format!("Trim {}", routes_word(n)),
            edits: routes
                .iter()
                .filter_map(|(_, _, p)| {
                    let gain = clamp_gain(p.gain_db + db);
                    (gain != p.gain_db).then(|| set(p.input, p.output, gain, p.mute, p.invert))
                })
                .collect(),
            ..Default::default()
        },
    }
}

/// The zone as the inspector's OLED says it.
pub fn header(zone: &Zone, routes: usize) -> (String, String) {
    let first = format!("ZONE {} \u{d7} {}", zone.inputs.len(), zone.outputs.len());
    (first, routes_word(routes).to_uppercase())
}

/// The zone's menu, for the pointer.
pub fn menu(ui: &mut egui::Ui, can_paste: bool, any: bool) -> Option<Op> {
    let mut op = None;
    let mut item = |ui: &mut egui::Ui, on: bool, text: &str, keys: &str, what: Op| {
        if ui.add_enabled(on, egui::Button::new(text).shortcut_text(keys)).clicked() {
            op = Some(what);
            ui.close();
        }
    };
    item(ui, any, "Copy", "Ctrl+C", Op::Copy);
    item(ui, any, "Cut", "Ctrl+X", Op::Cut);
    item(ui, can_paste, "Paste", "Ctrl+V", Op::Paste);
    ui.separator();
    item(ui, true, "Patch one to one", "", Op::OneToOne);
    item(ui, true, "Patch in pairs", "", Op::Pairs);
    item(ui, true, "Patch all to all", "", Op::All);
    ui.separator();
    item(ui, any, "Mute or unmute", "M", Op::Mute);
    item(ui, any, "Invert", "I", Op::Invert);
    item(ui, any, "Remove routes", "Del", Op::Clear);
    op
}

/// The zone's panel in the inspector.
pub fn panel(ui: &mut egui::Ui, any: bool, can_paste: bool) -> Option<Op> {
    let mut op = None;
    let mut row = |ui: &mut egui::Ui, items: &[(&str, &str, bool, Op)]| {
        ui.horizontal_wrapped(|ui| {
            for (text, hint, on, what) in items {
                if ui.add_enabled(*on, egui::Button::new(*text)).on_hover_text(*hint).clicked() {
                    op = Some(*what);
                }
            }
        });
    };
    desk::section(ui, "Patch");
    row(
        ui,
        &[
            (
                "One to one",
                "The first input to the first output, the second to the second, and so on",
                true,
                Op::OneToOne,
            ),
            ("In pairs", "Odd inputs to odd outputs, even to even: folds stereo pairs together", true, Op::Pairs),
            ("All to all", "Every input to every output", true, Op::All),
        ],
    );
    desk::section(ui, "Gain");
    row(
        ui,
        &[
            ("\u{2212}6 dB", "Turn every route here down", any, Op::Nudge(-6.0)),
            ("\u{2212}1 dB", "Turn every route here down", any, Op::Nudge(-1.0)),
            ("+1 dB", "Turn every route here up", any, Op::Nudge(1.0)),
            ("+6 dB", "Turn every route here up", any, Op::Nudge(6.0)),
        ],
    );
    row(
        ui,
        &[
            ("Mute", "Mute every route here, or unmute them if all are muted", any, Op::Mute),
            ("Invert", "Invert the phase of every route here", any, Op::Invert),
        ],
    );
    desk::section(ui, "Zone");
    row(
        ui,
        &[
            ("Copy", "Ctrl+C", any, Op::Copy),
            ("Cut", "Ctrl+X", any, Op::Cut),
            ("Paste", "Ctrl+V", can_paste, Op::Paste),
            ("Remove routes", "Delete", any, Op::Clear),
        ],
    );
    op
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn slot(id: u32, first: u32, n: u32) -> confluence_api::SlotState {
        confluence_api::SlotState {
            id,
            name: format!("D{id}"),
            device: format!("asio:D{id}"),
            role: confluence_api::ClockRole::Soft,
            online: true,
            first_input: first,
            inputs: n,
            first_output: first,
            outputs: n,
            color: None,
            input_names: vec![],
            output_names: vec![],
            label: None,
            input_labels: vec![],
            output_labels: vec![],
        }
    }

    type Points = HashMap<(u32, u32), PointState>;

    fn run(points: &mut Points, op: Op, sel: Selection, l: &GridLayout, clip: Option<&Clip>) -> Outcome {
        let zone = Zone::of(l, &sel).unwrap();
        let before = points.clone();
        let out = apply(op, &zone, l, clip, &|i, o| before.get(&(i, o)).cloned());
        for e in &out.edits {
            match *e {
                Edit::SetPoint { input, output, gain_db, mute, invert } => {
                    points.insert((input, output), PointState { input, output, gain_db, mute, invert });
                }
                Edit::RemovePoint { input, output } => {
                    points.remove(&(input, output)).unwrap();
                }
                ref other => panic!("{other:?}"),
            }
        }
        out
    }

    fn keys(points: &Points) -> Vec<(u32, u32)> {
        let mut k: Vec<_> = points.keys().copied().collect();
        k.sort_unstable();
        k
    }

    fn layout() -> GridLayout {
        GridLayout::new(&[slot(1, 0, 4), slot(2, 4, 4)], 20.0)
    }

    fn zone(from: (u32, u32), to: (u32, u32)) -> Selection {
        Selection::Zone { from, to }
    }

    #[test]
    fn a_zone_reads_the_same_from_any_corner() {
        let l = layout();
        let a = Zone::of(&l, &zone((1, 2), (3, 5))).unwrap();
        assert_eq!((a.inputs.clone(), a.outputs.clone()), (vec![1, 2, 3], vec![2, 3, 4, 5]));
        for (f, t) in [((3, 5), (1, 2)), ((1, 5), (3, 2)), ((3, 2), (1, 5))] {
            assert_eq!(Zone::of(&l, &zone(f, t)).unwrap(), a);
        }
    }

    #[test]
    fn patterns_leave_exactly_their_routes_and_keep_gains() {
        let (l, mut p) = (layout(), Points::new());
        p.insert((0, 0), PointState { input: 0, output: 0, gain_db: -7.0, mute: false, invert: false });
        p.insert((0, 1), PointState { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
        p.insert((7, 7), PointState { input: 7, output: 7, gain_db: 0.0, mute: false, invert: false });
        run(&mut p, Op::OneToOne, zone((0, 0), (2, 3)), &l, None);
        assert_eq!(keys(&p), [(0, 0), (1, 1), (2, 2), (7, 7)], "outside the zone nothing changes");
        assert_eq!(p[&(0, 0)].gain_db, -7.0);
        run(&mut p, Op::Pairs, zone((0, 0), (3, 1)), &l, None);
        assert_eq!(keys(&p), [(0, 0), (1, 1), (2, 0), (2, 2), (3, 1), (7, 7)]);
        run(&mut p, Op::All, zone((0, 0), (0, 3)), &l, None);
        assert_eq!(p.keys().filter(|k| k.0 == 0).count(), 4);
    }

    #[test]
    fn a_pasted_zone_replaces_what_was_there_and_stops_at_the_edge() {
        let (l, mut p) = (layout(), Points::new());
        run(&mut p, Op::OneToOne, zone((0, 0), (1, 1)), &l, None);
        let clip = run(&mut p, Op::Copy, zone((1, 1), (0, 0)), &l, None).clip.unwrap();
        p.insert((4, 5), PointState { input: 4, output: 5, gain_db: 0.0, mute: false, invert: false });
        let out = run(&mut p, Op::Paste, Selection::Cell { input: 4, output: 4 }, &l, Some(&clip));
        assert_eq!(keys(&p), [(0, 0), (1, 1), (4, 4), (5, 5)]);
        assert_eq!(out.select, Some(zone((4, 4), (5, 5))));
        assert_eq!(out.label, "Paste 2 routes");
        run(&mut p, Op::Paste, Selection::Cell { input: 7, output: 7 }, &l, Some(&clip));
        assert!(p.contains_key(&(7, 7)) && p.len() == 5, "only what fits");
    }

    #[test]
    fn one_copied_cell_fills_a_zone() {
        let (l, mut p) = (layout(), Points::new());
        p.insert((0, 0), PointState { input: 0, output: 0, gain_db: -3.0, mute: false, invert: true });
        let clip = run(&mut p, Op::Copy, Selection::Cell { input: 0, output: 0 }, &l, None).clip.unwrap();
        run(&mut p, Op::Paste, zone((2, 2), (3, 3)), &l, Some(&clip));
        assert_eq!(p.len(), 5);
        assert!(p.values().all(|x| x.gain_db == -3.0 && x.invert));
    }

    #[test]
    fn cut_mute_and_trim_touch_every_route() {
        let (l, mut p) = (layout(), Points::new());
        let z = zone((0, 0), (1, 1));
        run(&mut p, Op::All, z, &l, None);
        run(&mut p, Op::Nudge(-6.0), z, &l, None);
        assert!(p.values().all(|x| x.gain_db == -6.0));
        p.get_mut(&(0, 0)).unwrap().mute = true;
        assert_eq!(run(&mut p, Op::Mute, z, &l, None).edits.len(), 3, "the rest join the muted one");
        run(&mut p, Op::Mute, z, &l, None);
        assert!(p.values().all(|x| !x.mute));
        let cut = run(&mut p, Op::Cut, z, &l, None);
        assert!(p.is_empty() && cut.clip.is_some());
        assert_eq!(cut.label, "Cut 4 routes");
    }

    #[test]
    fn folded_lines_are_no_part_of_a_zone() {
        let slots = [slot(1, 0, 2), slot(2, 2, 2), slot(3, 4, 2)];
        let mut lp = crate::prefs::LayoutPrefs::default();
        lp.folded_inputs.insert(slots[1].color_key());
        let l = GridLayout::arranged(&slots, &[], 20.0, &lp);
        let z = Zone::of(&l, &zone((0, 0), (5, 0))).unwrap();
        assert_eq!(z.inputs, [0, 1, 4, 5]);
    }
}
