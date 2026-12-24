//! The Flow screen: the whole desk as modules on a bench, joined by cables
//! that can be patched, moved and cut.
//!
//! - `model`: the graph, the issues and the ranked outputs, from the state.
//! - `patch`: cables, and the edits that connect, move and reroute them.
//! - `panel`: the shape of a module; `layout`: where the modules stand.
//! - `face`, `parts`, `pen`, `art`: drawing a module and its controls.
//! - `cables`, `bench`, `tag`: the cables, the bench and its map, a cable's tag.
//! - `fx`: what moves for a moment: arrivals, sparks, a cut cable.
//! - `picker`, `drawer`, `keys`: the quick add, the health drawer, the keys.
//! - `canvas`: puts them together and turns what is done into actions.

mod art;
mod bench;
pub mod cables;
mod canvas;
mod drawer;
mod face;
mod fx;
pub mod keys;
pub mod layout;
pub mod model;
pub mod panel;
mod parts;
pub mod patch;
mod pen;
pub mod picker;
mod tag;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap};

use confluence_api::{EffectLevel, MeterFrame, PointState, SlotHealth, State};
use eframe::egui::{Color32, Key};

pub use canvas::{show, ScreenState};
pub use model::*;

use crate::commands::Edit;
use crate::matrix::Selection;

/// What the screen reads from the store, gathered once per frame.
pub struct Views<'a> {
    pub state: &'a State,
    /// The routes, with the edits still on their way.
    pub points: &'a [PointState],
    pub health: &'a [SlotHealth],
    pub meters: Option<&'a MeterFrame>,
    /// The levels between the effects of a chain.
    pub effect_levels: &'a [EffectLevel],
    /// Parameter edits the engine has not answered yet: by bus and parameter,
    /// and by bus, effect and parameter.
    pub pending: &'a HashMap<(u32, u32), f64>,
    pub fx_pending: &'a HashMap<(u32, u32, u32), f64>,
    pub palette: &'a [Color32],
    pub selection: Selection,
    /// There is an engine to send edits to.
    pub editable: bool,
    /// It can put a bus in between and take one out in one step.
    pub patching: bool,
    pub builtins: bool,
    /// Where the modules stood last time, by a key that outlives the engine.
    pub places: &'a BTreeMap<String, [f32; 2]>,
    /// Keys that belong to something else now (soundboard pads).
    pub taken: &'a [Key],
    /// Something else has all the keys.
    pub silent: bool,
}

/// What the screen asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum FlowAction {
    Edit(Edit),
    /// Several edits as one step.
    Together {
        label: String,
        edits: Vec<Edit>,
    },
    Select(Selection),
    /// Show this bus on the Rack screen.
    Rack(u32),
    Devices,
    /// Keep where the modules stand.
    Places(BTreeMap<String, [f32; 2]>),
}
