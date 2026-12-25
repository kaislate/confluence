//! The Flow screen: the whole desk as modules on a bench, joined by cables
//! that can be patched, moved and cut.
//!
//! - `model`: the graph, the issues and the ranked outputs, from the state.
//! - `patch`: cables, and the edits that connect, move and reroute them.
//! - `panel`: the shape of a module; `layout`: where the modules stand.
//! - `face`, `parts`, `pen`, `art`: drawing a module and its controls.
//! - `cables`, `stubs`, `bench`, `tag`: the cables, those to hidden devices, the
//!   bench and its map, a cable's tag.
//! - `fx`: what moves for a moment: arrivals, sparks, a cut cable.
//! - `plays`: what plays a bus's instruments.
//! - `picker`, `hidden`, `drawer`, `keys`: the quick add, the devices taken off
//!   the bench, the health drawer, the keys.
//! - `canvas`: puts them together and turns what is done into actions.

mod art;
mod bench;
pub mod cables;
mod canvas;
mod drawer;
mod face;
mod fx;
pub mod hidden;
pub mod keys;
pub mod layout;
pub mod model;
pub mod panel;
mod parts;
pub mod patch;
mod pen;
pub mod picker;
mod plays;
pub use plays::note_name;
mod stubs;
mod tag;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use confluence_api::{EffectLevel, EffectLoad, HeldNotes, MeterFrame, PointState, PosId, SlotHealth, State};
use eframe::egui::{Color32, Key};

pub use canvas::{show, ScreenState};
pub use model::*;

use crate::commands::Edit;
use crate::matrix::Selection;
use crate::rack_screen::stock::Library;

/// What the screen reads from the store, gathered once per frame.
pub struct Views<'a> {
    pub state: &'a State,
    /// The routes, with the edits still on their way.
    pub points: &'a [PointState],
    pub health: &'a [SlotHealth],
    pub meters: Option<&'a MeterFrame>,
    /// The levels between the effects of a chain.
    pub effect_levels: &'a [EffectLevel],
    /// What each effect costs.
    pub loads: &'a [EffectLoad],
    /// The notes of every bus that was given any.
    pub notes: &'a [HeldNotes],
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
    /// It can take an effect out of its chain, as it is.
    pub taking: bool,
    pub builtins: bool,
    /// Where the modules stood last time, by a key that outlives the engine.
    pub places: &'a BTreeMap<String, [f32; 2]>,
    /// The devices taken off the bench, by band key.
    pub hidden: &'a BTreeSet<String>,
    /// The list of things to add stays open beside the bench.
    pub shelf: bool,
    /// What is known of the effects and plugins there are to add.
    pub library: &'a dyn Library,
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
    /// The devices that are off the bench now.
    Hidden(BTreeSet<String>),
    /// Take the device at this position away altogether.
    TakeAway(PosId),
    /// Keep the list of things to add open, or not.
    Shelf(bool),
    /// This effect was added, by its key in the library.
    Used(String),
}
