//! The MIDI monitor: a filterable view of the engine's bounded log of
//! received MIDI, shown beside the MIDI controls in the inspector.

use std::collections::BTreeSet;

use confluence_api::{MidiKind, MidiMonitorEntry, State};
use eframe::egui::{self, ComboBox, RichText, WidgetInfo, WidgetType};

use crate::commands::Edit;
use crate::gear::desk;

/// What the monitor shows: filters, and the entries kept while paused.
#[derive(Default)]
pub struct MonitorUi {
    pub device: Option<String>,
    pub channel: Option<u8>,
    pub kind: Option<MidiKind>,
    pub paused: bool,
    /// The entries as they were when paused.
    frozen: Vec<MidiMonitorEntry>,
}

const KINDS: [MidiKind; 8] = [
    MidiKind::NoteOff,
    MidiKind::NoteOn,
    MidiKind::PolyPressure,
    MidiKind::ControlChange,
    MidiKind::ProgramChange,
    MidiKind::ChannelPressure,
    MidiKind::PitchBend,
    MidiKind::System,
];

/// The entries `f` lets through, oldest first.
pub fn visible<'a>(
    entries: &'a [MidiMonitorEntry],
    f: &'a MonitorUi,
) -> impl Iterator<Item = &'a MidiMonitorEntry> + 'a {
    entries.iter().filter(move |e| {
        f.device.as_ref().is_none_or(|d| &e.device == d)
            && f.channel.is_none_or(|c| e.channel == c)
            && f.kind.is_none_or(|k| e.kind == k)
    })
}

/// One log line: time, device, channel, type and values.
pub fn line(e: &MidiMonitorEntry) -> String {
    let ch = if e.channel == 0 { String::new() } else { format!(" ch{}", e.channel) };
    let values = match e.kind {
        MidiKind::ProgramChange | MidiKind::ChannelPressure => format!(" {}", e.number),
        MidiKind::System => String::new(),
        _ => format!(" {} = {}", e.number, e.value),
    };
    format!("{:>7} ms  {}{}  {}{}", e.at_ms, e.device, ch, e.kind.name(), values)
}

/// Draws the monitor; returns the edits asked for (clearing the log).
pub fn show(ui: &mut egui::Ui, state: &State, f: &mut MonitorUi, editable: bool) -> Vec<Edit> {
    let mut edits = Vec::new();
    let entries: &[MidiMonitorEntry] = if f.paused { &f.frozen } else { &state.midi_monitor };
    let devices: BTreeSet<String> = entries.iter().map(|e| e.device.clone()).collect();
    let channels: BTreeSet<u8> = entries.iter().map(|e| e.channel).filter(|c| *c > 0).collect();
    let mut toggle_pause = false;
    // The device on a row of its own (its name is long), channel and type
    // sharing the next. A combo box neither wraps nor gives way, so each is
    // given its width and shortens its text to it.
    let full = ui.available_width().max(80.0);
    let half = ((full - ui.spacing().item_spacing.x) / 2.0).max(40.0);
    let height = ui.spacing().interact_size.y;
    let filter = |ui: &mut egui::Ui, width: f32, id: &str, text: String, choices: &mut dyn FnMut(&mut egui::Ui)| {
        ui.allocate_ui(egui::vec2(width, height), |ui| {
            ui.spacing_mut().combo_width = 0.0;
            desk::combo(ui, |ui| {
                ComboBox::from_id_salt(id).width(width).truncate().selected_text(text).show_ui(ui, choices).response
            });
        });
    };
    let all = "All devices";
    let text = f.device.clone().unwrap_or_else(|| all.into());
    filter(ui, full, "monitor-device", text, &mut |ui| {
        ui.selectable_value(&mut f.device, None, all);
        for d in &devices {
            ui.selectable_value(&mut f.device, Some(d.clone()), d);
        }
    });
    ui.horizontal(|ui| {
        let ch = f.channel.map_or("All channels".to_string(), |c| format!("Channel {c}"));
        filter(ui, half, "monitor-channel", ch, &mut |ui| {
            ui.selectable_value(&mut f.channel, None, "All channels");
            for c in &channels {
                ui.selectable_value(&mut f.channel, Some(*c), format!("Channel {c}"));
            }
        });
        let kind = f.kind.map_or("All types".to_string(), |k| k.name().to_string());
        filter(ui, half, "monitor-kind", kind, &mut |ui| {
            ui.selectable_value(&mut f.kind, None, "All types");
            for k in KINDS {
                ui.selectable_value(&mut f.kind, Some(k), k.name());
            }
        });
    });
    ui.horizontal(|ui| {
        let pause = ui.selectable_label(f.paused, "Pause");
        pause.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, f.paused, "Pause the MIDI monitor"));
        if pause.clicked() {
            toggle_pause = true;
        }
        let clear = ui.add_enabled(editable, desk::key("Clear"));
        clear.widget_info(|| WidgetInfo::labeled(WidgetType::Button, editable, "Clear the MIDI monitor"));
        if clear.clicked() {
            edits.push(Edit::ClearMidiMonitor);
        }
    });
    if toggle_pause {
        f.paused = !f.paused;
        if f.paused {
            f.frozen = state.midi_monitor.clone();
        } else {
            f.frozen.clear();
        }
    }
    let entries: &[MidiMonitorEntry] = if f.paused { &f.frozen } else { &state.midi_monitor };
    let shown: Vec<&MidiMonitorEntry> = visible(entries, f).collect();
    ui.label(RichText::new(format!("{} messages", shown.len())).weak());
    egui::ScrollArea::vertical().id_salt("midi-monitor-log").max_height(150.0).show(ui, |ui| {
        for e in shown.iter().rev() {
            ui.label(RichText::new(line(e)).monospace());
        }
    });
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{EngineStatus, MIDI_MONITOR_CAPACITY};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    fn entry(device: &str, channel: u8, kind: MidiKind, number: u8, value: u8, at_ms: u64) -> MidiMonitorEntry {
        MidiMonitorEntry { at_ms, device: device.into(), channel, kind, number, value }
    }

    fn state(entries: Vec<MidiMonitorEntry>) -> State {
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
            setlist: confluence_api::SetlistState::default(),
            midi_monitor: entries,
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

    fn harness(st: State) -> Harness<'static, (MonitorUi, Vec<Edit>)> {
        Harness::new_ui_state(
            move |ui, (f, edits): &mut (MonitorUi, Vec<Edit>)| edits.extend(show(ui, &st, f, true)),
            (MonitorUi::default(), Vec::new()),
        )
    }

    #[test]
    fn entries_are_filtered_by_device_channel_and_type() {
        let entries = vec![
            entry("Pad", 1, MidiKind::NoteOn, 36, 100, 1),
            entry("Pad", 2, MidiKind::ControlChange, 7, 64, 2),
            entry("Keys", 1, MidiKind::ControlChange, 1, 0, 3),
        ];
        let mut f = MonitorUi::default();
        assert_eq!(visible(&entries, &f).count(), 3);
        f.device = Some("Pad".into());
        assert_eq!(visible(&entries, &f).count(), 2);
        f.channel = Some(2);
        assert_eq!(visible(&entries, &f).count(), 1);
        f.kind = Some(MidiKind::ControlChange);
        assert_eq!(visible(&entries, &f).map(|e| e.at_ms).collect::<Vec<_>>(), [2]);
        f.channel = None;
        f.device = None;
        f.kind = None;
        assert_eq!(visible(&entries, &f).count(), 3);
    }

    #[test]
    fn a_line_names_the_device_channel_type_and_values() {
        assert_eq!(line(&entry("Pad", 2, MidiKind::ControlChange, 7, 64, 1234)), "   1234 ms  Pad ch2  CC 7 = 64");
        assert_eq!(line(&entry("Keys", 0, MidiKind::System, 0, 0, 5)), "      5 ms  Keys  system");
        assert_eq!(line(&entry("Keys", 3, MidiKind::ProgramChange, 12, 0, 6)), "      6 ms  Keys ch3  program 12");
    }

    #[test]
    fn clearing_the_log_is_asked_of_the_engine() {
        let mut h = harness(state(vec![entry("Pad", 1, MidiKind::NoteOn, 36, 100, 1)]));
        h.run();
        assert!(h.query_by_label_contains("1 messages").is_some());
        h.get_by_label("Clear the MIDI monitor").click();
        h.run();
        assert_eq!(h.state().1, vec![Edit::ClearMidiMonitor]);
    }

    #[test]
    fn pausing_freezes_what_is_shown() {
        let mut h = harness(state(vec![entry("Pad", 1, MidiKind::NoteOn, 36, 100, 1)]));
        h.run();
        h.get_by_label("Pause the MIDI monitor").click();
        h.run();
        assert!(h.state().0.paused);
        assert_eq!(h.state().0.frozen.len(), 1);
        h.get_by_label("Pause the MIDI monitor").click();
        h.run();
        assert!(!h.state().0.paused && h.state().0.frozen.is_empty());
    }

    /// A full ring is shown whole: the panel drops nothing itself.
    #[test]
    fn a_full_ring_is_shown_whole() {
        let entries: Vec<_> =
            (0..MIDI_MONITOR_CAPACITY as u64).map(|i| entry("Pad", 1, MidiKind::NoteOn, 36, 100, i)).collect();
        assert_eq!(visible(&entries, &MonitorUi::default()).count(), MIDI_MONITOR_CAPACITY);
    }
}
