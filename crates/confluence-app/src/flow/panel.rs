//! The shape of a module at zoom 1: what stands where on its panel, and where
//! its jacks are. Pure geometry; `face` draws it.

use std::collections::{BTreeSet, HashSet};

use confluence_api::State;
use eframe::egui::{Pos2, Rect, Vec2};

use super::model::{Flow, Node, Side};
use super::patch::{pair_of, Jack};
use crate::rack_screen::units;

pub const DEVICE_W: f32 = 300.0;
pub const BUS_W: f32 = 452.0;
/// The title bar, and the line under it with the picture and the display.
pub const HEAD: f32 = 32.0;
pub const SCREEN: f32 = 58.0;
/// Where the lines of jacks start.
const TOP: f32 = HEAD + 8.0 + SCREEN + 6.0;
pub const ROW: f32 = 46.0;
pub const FOOT: f32 = 62.0;
pub const TILE: f32 = 108.0;
pub const GAP: f32 = 8.0;
pub const PAD: f32 = 12.0;
/// The slot under the tiles that takes another effect.
pub const ADD: f32 = 34.0;
/// The strip that says what plays a bus's instruments.
pub const KEYS: f32 = 34.0;
/// The line that opens all channels of a big device.
pub const MORE: f32 = 26.0;
/// A pair's jack stands this far outside the panel, on its ear; the two mono
/// jacks this far inside.
pub const OUT: f32 = 5.0;
pub const IN: f32 = 25.0;
/// The mono jacks of a pair stand this far above and below its middle.
pub const SPREAD: f32 = 11.5;
/// Devices with more channels than this show only the pairs in use.
const ROOMY: usize = 4;

/// A pair of channels (or a single one) on one side of a panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub jack: Jack,
    /// What its channels are called.
    pub labels: Vec<String>,
}

/// One line of jacks and meters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// Sound goes in here.
    pub left: Option<Strip>,
    /// Sound comes out here.
    pub right: Option<Strip>,
}

/// Which module: a slot, and which side of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub slot: u32,
    pub side: SideKey,
}

/// [`Side`] with an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SideKey {
    Input,
    Bus,
    Output,
}

impl From<Side> for SideKey {
    fn from(s: Side) -> SideKey {
        match s {
            Side::Input => SideKey::Input,
            Side::Bus => SideKey::Bus,
            Side::Output => SideKey::Output,
        }
    }
}

/// A module as it stands on the bench.
#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    pub key: Key,
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<Row>,
    /// How many pairs are not shown, and whether all are because they were
    /// asked for.
    pub hidden: usize,
    pub opened: bool,
    /// The effects on a bus, by key.
    pub tiles: Vec<u32>,
    /// One of them is an instrument.
    pub plays: bool,
    pub size: Vec2,
}

fn strips(n: &Node, source: bool) -> Vec<Strip> {
    let ports: Vec<_> = n.ports.iter().filter(|p| p.input_side == source).collect();
    let Some(first) = ports.first().map(|p| p.channel) else { return Vec::new() };
    let mut out: Vec<Strip> = Vec::new();
    for p in &ports {
        let (at, wide) = pair_of(first, ports.len() as u32, p.channel);
        match out.last_mut().filter(|s| s.jack.first == at) {
            Some(s) => s.labels.push(p.label.clone()),
            None => out.push(Strip { jack: Jack { source, first: at, wide }, labels: vec![p.label.clone()] }),
        }
    }
    out
}

/// The modules of `flow`. `used` holds the channels with a cable, `opened` the
/// devices whose every channel was asked for.
pub fn panels(state: &State, flow: &Flow, used: &HashSet<(bool, u32)>, opened: &BTreeSet<Key>) -> Vec<Panel> {
    let all = flow.inputs.iter().chain(&flow.buses).chain(&flow.outputs);
    all.map(|n| {
        let key = Key { slot: n.slot, side: n.side.into() };
        let (mut ins, mut outs) = (strips(n, false), strips(n, true));
        let count = ins.len().max(outs.len());
        let open = opened.contains(&key);
        let mut hidden = 0;
        if count > ROOMY && !open {
            let wired = |s: &Strip| s.jack.channels().any(|c| used.contains(&(s.jack.source, c)));
            let mut keep: BTreeSet<usize> = ins
                .iter()
                .enumerate()
                .chain(outs.iter().enumerate())
                .filter(|(_, s)| wired(s))
                .map(|(i, _)| i)
                .collect();
            // Always a couple free to patch into.
            for i in 0..count {
                if keep.len() >= 2 {
                    break;
                }
                keep.insert(i);
            }
            hidden = count - keep.len();
            let kept = |v: Vec<Strip>| v.into_iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|(_, s)| s);
            (ins, outs) = (kept(ins).collect(), kept(outs).collect());
        }
        let lines = ins.len().max(outs.len());
        let (mut l, mut r) = (ins.into_iter(), outs.into_iter());
        let rows: Vec<Row> = (0..lines).map(|_| Row { left: l.next(), right: r.next() }).collect();
        let bus = n.side == Side::Bus;
        let tiles: Vec<u32> =
            if bus { units(state, n.slot).iter().map(|h| h.key.unwrap_or(0)).collect() } else { Vec::new() };
        let more = if hidden > 0 || (open && count > ROOMY) { MORE } else { 0.0 };
        let plays = bus && state.playing.plays(n.slot);
        let body = rows.len() as f32 * ROW + more + if plays { KEYS + GAP } else { 0.0 };
        let size = if bus {
            Vec2::new(BUS_W, TOP + body + tiles.len() as f32 * (TILE + GAP) + ADD + PAD)
        } else {
            Vec2::new(DEVICE_W, TOP + body + FOOT)
        };
        Panel {
            key,
            title: n.title.clone(),
            subtitle: n.subtitle.clone(),
            rows,
            hidden,
            opened: open && count > ROOMY,
            tiles,
            plays,
            size,
        }
    })
    .collect()
}

/// A jack's place on its panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Socket {
    pub jack: Jack,
    /// From the panel's top left.
    pub at: Vec2,
    /// It is the big one of a stereo pair.
    pub pair: bool,
}

impl Panel {
    pub fn is_bus(&self) -> bool {
        self.key.side == SideKey::Bus
    }

    /// Where the lines of jacks start.
    pub fn rows_top(&self) -> f32 {
        TOP
    }

    pub fn row_middle(&self, i: usize) -> f32 {
        self.rows_top() + (i as f32 + 0.5) * ROW
    }

    /// The line that opens every channel.
    pub fn more(&self) -> Option<Rect> {
        let y = self.rows_top() + self.rows.len() as f32 * ROW;
        let r = Rect::from_min_size(Pos2::new(PAD, y), Vec2::new(self.size.x - 2.0 * PAD, MORE));
        (self.hidden > 0 || self.opened).then_some(r)
    }

    fn rows_end(&self) -> f32 {
        self.more().map_or(self.rows_top() + self.rows.len() as f32 * ROW, |r| r.bottom())
    }

    /// The strip that says what plays the instruments.
    pub fn keys(&self) -> Option<Rect> {
        let size = Vec2::new(self.size.x - 2.0 * PAD, KEYS);
        self.plays.then(|| Rect::from_min_size(Pos2::new(PAD, self.rows_end()), size))
    }

    fn tiles_top(&self) -> f32 {
        self.keys().map_or(self.rows_end(), |r| r.bottom() + GAP)
    }

    /// The effect at `i` in the chain.
    pub fn tile(&self, i: usize) -> Rect {
        let y = self.tiles_top() + i as f32 * (TILE + GAP);
        Rect::from_min_size(Pos2::new(PAD, y), Vec2::new(self.size.x - 2.0 * PAD, TILE))
    }

    /// The slot that takes another effect.
    pub fn add(&self) -> Rect {
        let y = self.tiles_top() + self.tiles.len() as f32 * (TILE + GAP);
        Rect::from_min_size(Pos2::new(PAD, y), Vec2::new(self.size.x - 2.0 * PAD, ADD))
    }

    /// The panel's bottom part with the trim knob (devices).
    pub fn foot(&self) -> Rect {
        Rect::from_min_max(Pos2::new(PAD, self.size.y - FOOT), Pos2::new(self.size.x - PAD, self.size.y - 6.0))
    }

    /// How many effects stay above something let go at height `y`.
    pub fn landing(&self, y: f32) -> usize {
        (0..self.tiles.len()).filter(|i| self.tile(*i).center().y < y).count()
    }

    pub fn sockets(&self) -> Vec<Socket> {
        let mut out = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let y = self.row_middle(i);
            for (strip, right) in [(&row.left, false), (&row.right, true)] {
                let Some(s) = strip else { continue };
                let x = |off: f32| if right { self.size.x + off } else { -off };
                if s.jack.wide == 1 {
                    out.push(Socket { jack: s.jack, at: Vec2::new(x(OUT), y), pair: false });
                    continue;
                }
                out.push(Socket { jack: s.jack, at: Vec2::new(x(OUT), y), pair: true });
                for k in 0..2 {
                    let jack = Jack { first: s.jack.first + k, wide: 1, ..s.jack };
                    let dy = if k == 0 { -SPREAD } else { SPREAD };
                    out.push(Socket { jack, at: Vec2::new(x(-IN), y + dy), pair: false });
                }
            }
        }
        out
    }
}
