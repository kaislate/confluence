//! The actions window: action lists (triggered by a scene recall, a setlist
//! part change or a marker) and the setlist they can follow.

use confluence_api::{
    Action, ActionList, MidiTrigger, MidiTriggerOn, Setlist, Song, State, Trigger, MAX_ACTION_WAIT_MS,
};
use eframe::egui::{self, ComboBox, RichText, TextEdit, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::gear::desk;
use crate::gear::paint;
use crate::gear::skins::GearSkin;

/// What a list starts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TriggerKind {
    #[default]
    Scene,
    SongPart,
    Marker,
    Midi,
}

/// What an added action is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionKind {
    #[default]
    RecallScene,
    Midi,
    SetParam,
    RouteGain,
    Wait,
}

impl ActionKind {
    fn name(self) -> &'static str {
        match self {
            ActionKind::RecallScene => "Recall scene",
            ActionKind::Midi => "Send MIDI",
            ActionKind::SetParam => "Set parameter",
            ActionKind::RouteGain => "Set route gain",
            ActionKind::Wait => "Wait",
        }
    }
}

fn trigger_kind(t: &Trigger) -> TriggerKind {
    match t {
        Trigger::Scene(_) => TriggerKind::Scene,
        Trigger::SongPart { .. } => TriggerKind::SongPart,
        Trigger::Marker(_) => TriggerKind::Marker,
        Trigger::Midi(_) => TriggerKind::Midi,
    }
}

/// The window's own state: the list being edited (or a new one), the action
/// form and the setlist form.
#[derive(Default)]
pub struct ActionsUi {
    /// The saved list being edited (`None`: a new one).
    pub opened: Option<String>,
    pub name: String,
    pub trigger: TriggerKind,
    pub scene: String,
    pub song: String,
    pub part: String,
    pub marker: String,
    /// The MIDI message the opened list starts on, kept as it is.
    pub midi: Option<MidiTrigger>,
    pub actions: Vec<Action>,
    pub new_kind: ActionKind,
    pub action_scene: String,
    pub midi_device: String,
    /// Hex bytes, e.g. `B0 07 64`.
    pub midi_bytes: String,
    pub bus_at: String,
    pub param: String,
    pub param_value: String,
    pub route_in: String,
    pub route_out: String,
    pub route_db: String,
    pub wait_ms: String,
    /// A new setlist song: its name and comma-separated parts.
    pub song_name: String,
    pub song_parts: String,
    /// The marker to fire.
    pub fire: String,
}

impl ActionsUi {
    fn open(&mut self, list: &ActionList) {
        self.opened = Some(list.name.clone());
        self.name = list.name.clone();
        self.trigger = trigger_kind(&list.trigger);
        self.scene.clear();
        self.song.clear();
        self.part.clear();
        self.marker.clear();
        self.midi = None;
        match &list.trigger {
            Trigger::Scene(s) => self.scene = s.clone(),
            Trigger::SongPart { song, part } => {
                self.song = song.clone();
                self.part = part.clone();
            }
            Trigger::Marker(m) => self.marker = m.clone(),
            Trigger::Midi(m) => self.midi = Some(m.clone()),
        }
        self.actions = list.actions.clone();
    }

    fn trigger(&self) -> Trigger {
        match self.trigger {
            TriggerKind::Scene => Trigger::Scene(self.scene.trim().to_string()),
            TriggerKind::SongPart => {
                Trigger::SongPart { song: self.song.trim().to_string(), part: self.part.trim().to_string() }
            }
            TriggerKind::Marker => Trigger::Marker(self.marker.trim().to_string()),
            TriggerKind::Midi => match &self.midi {
                Some(m) => Trigger::Midi(m.clone()),
                None => Trigger::Marker(String::new()),
            },
        }
    }

    /// The action the form describes, if its fields are complete.
    pub fn added_action(&self) -> Option<Action> {
        match self.new_kind {
            ActionKind::RecallScene => {
                let name = self.action_scene.trim();
                (!name.is_empty()).then(|| Action::RecallScene { name: name.to_string() })
            }
            ActionKind::Midi => {
                let bytes: Option<Vec<u8>> = self
                    .midi_bytes
                    .split_whitespace()
                    .map(|b| u8::from_str_radix(b.trim_start_matches("0x"), 16).ok())
                    .collect();
                let bytes = bytes?;
                let device = self.midi_device.trim();
                (!device.is_empty() && (1..=3).contains(&bytes.len()))
                    .then(|| Action::Midi { device: device.to_string(), bytes })
            }
            ActionKind::SetParam => {
                let bus_at = self.bus_at.trim().parse().ok()?;
                let param = self.param.trim().parse().ok()?;
                let value: f64 = self.param_value.trim().parse().ok()?;
                // "NaN" and "inf" parse, but would poison the plugin's value.
                value.is_finite().then_some(Action::SetParam { bus_at, param, value })
            }
            ActionKind::RouteGain => {
                let input = self.route_in.trim().parse().ok()?;
                let output = self.route_out.trim().parse().ok()?;
                let gain_db: f32 = self.route_db.trim().parse().ok()?;
                gain_db.is_finite().then_some(Action::RouteGain { input, output, gain_db })
            }
            ActionKind::Wait => {
                let ms: u32 = self.wait_ms.trim().parse().ok()?;
                (ms <= MAX_ACTION_WAIT_MS).then_some(Action::Wait { ms })
            }
        }
    }
}

/// How an action reads in the list.
pub fn summary(a: &Action) -> String {
    match a {
        Action::RecallScene { name } => format!("Recall scene {name}"),
        Action::Midi { device, bytes } => {
            format!("MIDI to {device}: {}", bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "))
        }
        Action::SetParam { bus_at, param, value } => format!("Set parameter {param} of bus at {bus_at} to {value:.2}"),
        Action::RouteGain { input, output, gain_db } => {
            format!("Set gain of in {input} \u{2192} out {output} to {gain_db:+.1} dB")
        }
        Action::Wait { ms } => format!("Wait {ms} ms"),
    }
}

fn number(ui: &mut egui::Ui, text: &mut String, hint: &str, width: f32) -> egui::Response {
    desk::text(ui, TextEdit::singleline(text).margin(desk::FIELD).hint_text(hint).desired_width(width))
}

/// What a MIDI trigger waits for, in a few words.
pub fn midi_words(m: &MidiTrigger) -> String {
    let mut out = match m.on {
        MidiTriggerOn::Note(n) => format!("Key {}", crate::flow::note_name(n)),
        MidiTriggerOn::Control(n) => format!("Control {n}"),
        MidiTriggerOn::Program(n) => format!("Program {}", u16::from(n) + 1),
    };
    if let Some(d) = &m.device {
        out += &format!(" of {d}");
    }
    out
}

fn trigger_form(ui: &mut egui::Ui, w: &mut ActionsUi) {
    ui.horizontal(|ui| {
        ui.label("When");
        desk::combo(ui, |ui| {
            ComboBox::from_id_salt("trigger-kind")
                .selected_text(match w.trigger {
                    TriggerKind::Scene => "a scene is recalled",
                    TriggerKind::SongPart => "a song part changes",
                    TriggerKind::Marker => "a marker fires",
                    TriggerKind::Midi => "a MIDI message arrives",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut w.trigger, TriggerKind::Scene, "a scene is recalled");
                    ui.selectable_value(&mut w.trigger, TriggerKind::SongPart, "a song part changes");
                    ui.selectable_value(&mut w.trigger, TriggerKind::Marker, "a marker fires");
                })
                .response
        });
        match w.trigger {
            TriggerKind::Scene => {
                number(ui, &mut w.scene, "Scene", 120.0);
            }
            TriggerKind::SongPart => {
                number(ui, &mut w.song, "Song", 90.0);
                number(ui, &mut w.part, "Part", 90.0);
            }
            TriggerKind::Marker => {
                number(ui, &mut w.marker, "Marker", 120.0);
            }
            TriggerKind::Midi => {}
        }
    });
}

fn action_form(ui: &mut egui::Ui, w: &mut ActionsUi) {
    ui.horizontal_wrapped(|ui| {
        desk::combo(ui, |ui| {
            ComboBox::from_id_salt("action-kind")
                .selected_text(w.new_kind.name())
                .show_ui(ui, |ui| {
                    for k in [
                        ActionKind::RecallScene,
                        ActionKind::Midi,
                        ActionKind::SetParam,
                        ActionKind::RouteGain,
                        ActionKind::Wait,
                    ] {
                        ui.selectable_value(&mut w.new_kind, k, k.name());
                    }
                })
                .response
        });
        match w.new_kind {
            ActionKind::RecallScene => {
                number(ui, &mut w.action_scene, "Scene", 120.0);
            }
            ActionKind::Midi => {
                number(ui, &mut w.midi_device, "Device", 100.0);
                number(ui, &mut w.midi_bytes, "B0 07 64", 90.0);
            }
            ActionKind::SetParam => {
                number(ui, &mut w.bus_at, "Bus at", 55.0);
                number(ui, &mut w.param, "Param", 55.0);
                number(ui, &mut w.param_value, "Value", 70.0);
            }
            ActionKind::RouteGain => {
                number(ui, &mut w.route_in, "In", 40.0);
                number(ui, &mut w.route_out, "Out", 40.0);
                number(ui, &mut w.route_db, "dB", 55.0);
            }
            ActionKind::Wait => {
                number(ui, &mut w.wait_ms, "ms", 65.0);
            }
        }
        let add = ui.add_enabled(w.added_action().is_some(), desk::key("Add"));
        add.widget_info(|| WidgetInfo::labeled(WidgetType::Button, w.added_action().is_some(), "Add action"));
        if add.clicked() {
            if let Some(a) = w.added_action() {
                w.actions.push(a);
            }
        }
    });
}

fn setlist_section(ui: &mut egui::Ui, state: &State, w: &mut ActionsUi, edits: &mut Vec<Edit>) {
    desk::section(ui, "Setlist");
    let now = state.setlist.clone();
    for song in &now.songs {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&song.name).strong());
            for part in &song.parts {
                let current =
                    now.song.as_deref() == Some(song.name.as_str()) && now.part.as_deref() == Some(part.as_str());
                let label = format!("Go {} {}", song.name, part);
                let r = desk::choice(ui, current, part);
                r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, current, &label));
                if r.clicked() {
                    edits.push(Edit::SetSongPart { song: song.name.clone(), part: part.clone() });
                }
            }
            if ui.add(desk::small("Remove song")).clicked() {
                let mut setlist = now.clone();
                setlist.songs.retain(|s| s.name != song.name);
                edits.push(Edit::PutSetlist { setlist: Setlist { songs: setlist.songs } });
            }
        });
    }
    if state.setlist.songs.is_empty() {
        ui.label(RichText::new("No songs yet: add one below.").weak());
    }
    ui.horizontal(|ui| {
        number(ui, &mut w.song_name, "Song", 110.0);
        number(ui, &mut w.song_parts, "Verse, Chorus", 150.0);
        let add = ui.add(desk::key("Add song"));
        add.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Add song"));
        if add.clicked() {
            let name = w.song_name.trim().to_string();
            let parts: Vec<String> =
                w.song_parts.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
            if !name.is_empty() && !parts.is_empty() && !now.songs.iter().any(|s| s.name == name) {
                let mut songs = now.songs.clone();
                songs.push(Song { name, parts });
                edits.push(Edit::PutSetlist { setlist: Setlist { songs } });
                w.song_name.clear();
                w.song_parts.clear();
            }
        }
    });
    ui.horizontal(|ui| {
        number(ui, &mut w.fire, "Marker", 120.0);
        let fire = ui.add(desk::key("Fire marker"));
        fire.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Fire marker"));
        if fire.clicked() && !w.fire.trim().is_empty() {
            edits.push(Edit::FireMarker { name: w.fire.trim().to_string() });
        }
    });
}

/// Draws the window; returns what the user asked for.
pub fn show(ui: &mut egui::Ui, state: &State, w: &mut ActionsUi, skin: &GearSkin, editable: bool) -> Vec<Edit> {
    let mut edits = Vec::new();
    ui.add_enabled_ui(editable, |ui| {
        desk::section(ui, "Action lists");
        for list in &state.action_lists {
            ui.horizontal(|ui| {
                let open = w.opened.as_deref() == Some(list.name.as_str());
                let r = desk::choice(ui, open, &list.name);
                r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, open, format!("Open {}", list.name)));
                if r.clicked() {
                    w.open(list);
                }
                ui.label(RichText::new(format!("{} actions", list.actions.len())).weak());
                if ui.add(desk::small("Delete")).clicked() {
                    edits.push(Edit::DeleteActionList { name: list.name.clone() });
                }
            });
        }
        if paint::pill_labeled(ui, "+ Action list", "+ Action list", skin).clicked() {
            *w = ActionsUi { name: "Action list".into(), ..ActionsUi::default() };
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Name");
            number(ui, &mut w.name, "Name", 150.0);
        });
        trigger_form(ui, w);
        desk::section(ui, "Actions");
        let mut remove = None;
        for (i, a) in w.actions.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{}. {}", i + 1, summary(a)));
                let r = ui.add(desk::small("Remove"));
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Remove action {}", i + 1)));
                if r.clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            w.actions.remove(i);
        }
        action_form(ui, w);
        let list = ActionList { name: w.name.trim().to_string(), trigger: w.trigger(), actions: w.actions.clone() };
        let trigger_ok = match &list.trigger {
            Trigger::Scene(s) | Trigger::Marker(s) => !s.is_empty(),
            Trigger::SongPart { song, part } => !song.is_empty() && !part.is_empty(),
            Trigger::Midi(_) => true,
        };
        let ok = !list.name.is_empty() && trigger_ok;
        ui.horizontal(|ui| {
            let save = ui.add_enabled(ok, desk::key("Save list"));
            save.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ok, "Save list"));
            if save.clicked() && ok {
                edits.push(Edit::PutActionList { list: list.clone() });
                if let Some(old) = w.opened.as_ref().filter(|old| **old != list.name) {
                    edits.push(Edit::DeleteActionList { name: old.clone() });
                }
                w.opened = Some(list.name);
            }
        });
        ui.separator();
        setlist_section(ui, state, w, &mut edits);
    });
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{EngineStatus, SetlistState};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    fn state() -> State {
        State {
            version: 1,
            status: EngineStatus {
                master: "internal".into(),
                sample_rate: 48_000.0,
                block: 256,
                blocks: 0,
                dsp_load: 0.0,
                xruns: 0,
            },
            slots: Vec::new(),
            points: Vec::new(),
            devices: Vec::new(),
            notices: Vec::new(),
            plugins: Vec::new(),
            bad_plugins: Vec::new(),
            bus_plugins: Vec::new(),
            scenes: Vec::new(),
            current_scene: None,
            morphing: false,
            midi_inputs: Vec::new(),
            midi_bindings: Vec::new(),
            midi_learning: None,
            scripts: Vec::new(),
            peers: Vec::new(),
            positions: Vec::new(),
            midi_curves: Vec::new(),
            widget_groups: Vec::new(),
            action_lists: Vec::new(),
            setlist: SetlistState {
                songs: vec![Song { name: "One".into(), parts: vec!["Verse".into(), "Chorus".into()] }],
                song: None,
                part: None,
            },
            midi_monitor: Vec::new(),
            rigs: Vec::new(),
            current_rig: None,
            scriptlets: Vec::new(),
            scriptlet_chain: Vec::new(),
            tail: Default::default(),
            soundboard: Default::default(),
            scene_routes: Default::default(),
            recall_safe: Default::default(),
            undo: Default::default(),
            redo: Default::default(),
            bus_chains: Vec::new(),
            bus_controls: Vec::new(),
            control_bindings: Vec::new(),
            control_learning: None,
            library: Default::default(),
            playing: Default::default(),
        }
    }

    fn harness(st: State) -> Harness<'static, (ActionsUi, Vec<Edit>)> {
        let skin = GearSkin::preset(crate::gear::skins::Finish::Graphite);
        Harness::new_ui_state(
            move |ui, (w, edits): &mut (ActionsUi, Vec<Edit>)| edits.extend(show(ui, &st, w, &skin, true)),
            (ActionsUi::default(), Vec::new()),
        )
    }

    #[test]
    fn a_list_is_built_from_a_trigger_and_actions_and_saved() {
        let mut h = harness(state());
        h.run();
        h.get_by_label("+ Action list").click();
        h.run();
        h.state_mut().0.scene = "Verse".into();
        h.state_mut().0.action_scene = "Quiet".into();
        h.run();
        h.get_by_label("Add action").click();
        h.run();
        h.get_by_label("Save list").click();
        h.run();
        assert_eq!(
            h.state().1,
            vec![Edit::PutActionList {
                list: ActionList {
                    name: "Action list".into(),
                    trigger: Trigger::Scene("Verse".into()),
                    actions: vec![Action::RecallScene { name: "Quiet".into() }],
                }
            }]
        );
    }

    #[test]
    fn a_saved_list_opens_and_its_actions_are_removed() {
        let mut st = state();
        st.action_lists = vec![ActionList {
            name: "Intro".into(),
            trigger: Trigger::Marker("Start".into()),
            actions: vec![Action::Wait { ms: 10 }, Action::Wait { ms: 20 }],
        }];
        let mut h = harness(st);
        h.run();
        h.get_by_label("Open Intro").click();
        h.run();
        assert_eq!(h.state().0.actions.len(), 2);
        h.get_by_label("Remove action 1").click();
        h.run();
        assert_eq!(h.state().0.actions, [Action::Wait { ms: 20 }]);
    }

    #[test]
    fn a_song_part_is_chosen_from_the_setlist() {
        let mut h = harness(state());
        h.run();
        h.get_by_label("Go One Chorus").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::SetSongPart { song: "One".into(), part: "Chorus".into() }]);
    }

    #[test]
    fn a_marker_is_fired() {
        let mut h = harness(state());
        h.run();
        h.state_mut().0.fire = "End".into();
        h.run();
        h.get_by_label("Fire marker").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::FireMarker { name: "End".into() }]);
    }
}
