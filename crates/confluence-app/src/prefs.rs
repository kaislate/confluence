//! How the user likes things shown: meter style, names, the meter bridge.
//! View preferences kept by the app (eframe storage, one JSON entry), not
//! engine state.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::gear::oled_meter::{MeterLook, MeterStyle};

/// Where the preferences are stored.
pub const PREFS_KEY: &str = "view_prefs";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    pub meter: MeterLook,
    /// Show only custom names; device names are hidden (a device without
    /// one still shows its device name).
    pub only_custom_names: bool,
    pub bridge: BridgePrefs,
    /// "Enable advanced options" (Settings): power-user choices such as
    /// capturing an app by process name or PID.
    pub advanced: bool,
    /// One-word bay titles ("HARDWARE") instead of descriptive ones.
    pub short_bay_titles: bool,
    /// How the devices are arranged on the matrix and the Devices screen.
    pub layout: LayoutPrefs,
    /// Closing the window hides it; its tray icon brings it back.
    pub close_to_tray: bool,
    /// Opening the window starts the engine if none is running.
    pub start_engine: bool,
    /// Global hotkeys, each chord once.
    #[serde(deserialize_with = "crate::hotkeys::lenient")]
    pub hotkeys: Vec<crate::hotkeys::Binding>,
    /// The rack gallery's favourites and what was used.
    pub rack: crate::rack_screen::stock::LocalLibrary,
    /// Surfaces are lit on the GPU ("Full"), or plain ("Simple").
    pub lighting: bool,
    /// Sections of the inspector folded or unfolded by hand, by title.
    pub sections: BTreeMap<String, bool>,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        ViewPrefs {
            meter: MeterLook { style: MeterStyle::Segments, double_peak: false, clip_red: true },
            only_custom_names: false,
            bridge: BridgePrefs::default(),
            advanced: false,
            short_bay_titles: false,
            layout: LayoutPrefs::default(),
            close_to_tray: false,
            start_engine: true,
            hotkeys: Vec::new(),
            rack: Default::default(),
            lighting: true,
            sections: BTreeMap::new(),
        }
    }
}

/// The meter bridge: shown or collapsed, its height, what it hides, and its
/// pop-out window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgePrefs {
    pub shown: bool,
    /// Its height as a fraction of the screen.
    pub height_frac: f32,
    /// Devices left off the bridge, by colour key (`pos:asio:1`).
    pub hidden_devices: BTreeSet<String>,
    /// Channels left off, by `key/in/n` or `key/out/n` (1-based).
    pub hidden_channels: BTreeSet<String>,
    /// In its own window.
    pub popped: bool,
    /// That window stays on top.
    pub pinned: bool,
    /// That window's last position and size: x, y, width, height.
    pub window: Option<[f32; 4]>,
}

impl Default for BridgePrefs {
    fn default() -> Self {
        BridgePrefs {
            shown: true,
            height_frac: 0.22,
            hidden_devices: BTreeSet::new(),
            hidden_channels: BTreeSet::new(),
            popped: false,
            pinned: false,
            window: None,
        }
    }
}

/// The order and folding of devices, each screen its own. Matrix bands are
/// keyed by `matrix::band_keys` (`pos:asio:1`), cards by position (`asio:1`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutPrefs {
    /// Input bands, top to bottom.
    pub matrix_inputs: Vec<String>,
    /// Output bands, left to right.
    pub matrix_outputs: Vec<String>,
    pub folded_inputs: BTreeSet<String>,
    pub folded_outputs: BTreeSet<String>,
    /// Each position group's trays on the Devices screen (by group: `win-out`), in order.
    pub cards: BTreeMap<String, Vec<String>>,
    /// Each Devices section's size (by its title: `Windows`).
    pub section_sizes: BTreeMap<String, crate::rack::SectionSize>,
    /// Devices sections not shown (by title), from Settings.
    pub hidden_sections: BTreeSet<String>,
    /// Where the Flow screen's modules stand (by band key and side: `win-in:3/in`).
    pub flow: BTreeMap<String, [f32; 2]>,
    /// The Flow screen's list of things to add stays open beside the bench.
    pub flow_shelf: bool,
    /// Devices taken off the Flow screen, by band key.
    pub hidden: BTreeSet<String>,
    /// The matrix leaves those out too.
    pub leave_out_hidden: bool,
    /// Buses patched in series take one band on the matrix: the first one's
    /// sends and the last one's returns.
    pub chain_ends: bool,
    /// The band keys of the buses in series that are shown in full all the same.
    pub open_chains: BTreeSet<String>,
}

impl ViewPrefs {
    pub fn to_storage(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The saved preferences; defaults where none were saved or they don't read.
    pub fn from_storage(text: Option<&str>) -> ViewPrefs {
        text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_options_are_saved_and_default_off() {
        assert!(!ViewPrefs::default().advanced);
        let p = ViewPrefs { advanced: true, ..ViewPrefs::default() };
        let back = ViewPrefs::from_storage(Some(&p.to_storage()));
        assert!(back.advanced);
        assert!(!ViewPrefs::from_storage(Some("{}")).advanced, "older saves have it off");
    }
    use crate::gear::oled_meter::MeterStyle;

    #[test]
    fn prefs_round_trip_through_storage_and_bad_text_gives_defaults() {
        let mut p = ViewPrefs::default();
        assert_eq!(p.meter.style, MeterStyle::Segments);
        assert!(p.bridge.shown && !p.bridge.popped && !p.only_custom_names);
        assert!((p.bridge.height_frac - 0.22).abs() < 1e-6);
        p.meter.style = MeterStyle::DotMatrix;
        p.meter.double_peak = true;
        p.meter.clip_red = false;
        p.only_custom_names = true;
        p.bridge.hidden_devices.insert("pos:asio:1".into());
        p.bridge.pinned = true;
        p.rack.favourites.insert("tuner".into());
        p.rack.recents.push("limiter".into());
        let text = p.to_storage();
        assert_eq!(ViewPrefs::from_storage(Some(&text)), p);
        assert_eq!(ViewPrefs::from_storage(None), ViewPrefs::default());
        assert_eq!(ViewPrefs::from_storage(Some("not json")), ViewPrefs::default());
        // Older or partial text keeps the defaults for what it lacks.
        let partial = ViewPrefs::from_storage(Some(r#"{"only_custom_names":true}"#));
        assert!(partial.only_custom_names);
        assert!(partial.bridge.shown);
    }

    #[test]
    fn hotkeys_are_saved_and_a_bad_one_costs_nothing_else() {
        use crate::hotkeys::{Action, Binding, Chord};
        let hotkey = Binding { chord: Chord::parse("Ctrl+Alt+F1").unwrap(), action: Action::Scene("Verse".into()) };
        let p = ViewPrefs { close_to_tray: true, hotkeys: vec![hotkey.clone()], ..ViewPrefs::default() };
        assert_eq!(ViewPrefs::from_storage(Some(&p.to_storage())), p);
        let old = ViewPrefs::from_storage(Some(r#"{"advanced":true}"#));
        assert!(
            old.start_engine && old.advanced && !old.close_to_tray && old.hotkeys.is_empty(),
            "older saves close as before"
        );
        let odd = p.to_storage().replace("[{\"chord\"", "[{\"chord\":\"Hyper+Q\",\"action\":\"dance\"},{\"chord\"");
        let read = ViewPrefs::from_storage(Some(&odd));
        assert!(read.close_to_tray, "the rest still reads");
        assert_eq!(read.hotkeys, [hotkey]);
    }

    #[test]
    fn the_layout_round_trips_and_older_saves_have_none() {
        let mut p = ViewPrefs::default();
        p.layout.matrix_inputs = vec!["pos:vasio:B".into(), "pos:vasio:A".into()];
        p.layout.folded_outputs.insert("pos:asio:1".into());
        p.layout.cards.insert("Windows".into(), vec!["win-out:2".into(), "win-out:1".into()]);
        p.layout.section_sizes.insert("Apps".into(), crate::rack::SectionSize::Collapsed);
        p.layout.chain_ends = true;
        p.layout.open_chains.insert("bus:6".into());
        p.layout.hidden.insert("pos:asio:1".into());
        p.layout.leave_out_hidden = true;
        assert_eq!(ViewPrefs::from_storage(Some(&p.to_storage())), p);
        let old = ViewPrefs::from_storage(Some(r#"{"only_custom_names":true}"#));
        assert_eq!(old.layout, LayoutPrefs::default(), "older saves arrange nothing");
        let l = LayoutPrefs::default();
        assert!(!l.chain_ends && !l.leave_out_hidden, "every bus and every device is shown at first");
        let round7 =
            ViewPrefs::from_storage(Some(r#"{"layout":{"folded_cards":["app:1"],"cards":{"Windows":["win-out:2"]}}}"#));
        assert_eq!(round7.layout.cards.get("Windows").map(Vec::len), Some(1), "round 7 saves still read");
    }
}
