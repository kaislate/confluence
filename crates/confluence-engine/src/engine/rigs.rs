//! Rigs: named MIDI setups (controller bindings, curves and widget groups)
//! saved whole and switched in whole, like a controller's own bank of
//! assignments. A binding names its device, so a rig survives a device being
//! unplugged: it stays in the rig, bound but offline, and works when it
//! returns. Kept in the journal like the bindings themselves.

use confluence_api::{Command, Response, Rig, RigInfo};

use super::{Engine, EngineError};

/// The engine's saved rigs and the one in force.
#[derive(Default)]
pub(super) struct Rigs {
    /// In the order they were made; a later rig of the same name replaces it.
    list: Vec<Rig>,
    /// The rig last recalled, while nothing else has changed the setup.
    current: Option<String>,
}

impl Rigs {
    /// The MIDI setup changed by other means: the recalled rig no longer
    /// describes it.
    pub(super) fn changed(&mut self) {
        self.current = None;
    }

    /// A slot moved: every stored rig's bindings follow it, as the live ones
    /// do. The rig in force stays only if none of them moved.
    pub(super) fn remap(&mut self, mv: &super::ChannelMove) {
        let mut moved = false;
        for rig in &mut self.list {
            for b in &mut rig.bindings {
                let (input, output) = (mv.input(b.input), mv.output(b.output));
                moved |= input != b.input || output != b.output;
                (b.input, b.output) = (input, output);
            }
        }
        if moved {
            self.current = None;
        }
    }
}

fn check(name: &str) -> Result<String, EngineError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EngineError::RigName);
    }
    Ok(name.to_string())
}

impl Engine {
    /// The saved rigs, in the order they were made.
    pub fn rigs(&self) -> &[Rig] {
        &self.rigs.list
    }

    pub fn rig_infos(&self) -> Vec<RigInfo> {
        self.rigs
            .list
            .iter()
            .map(|r| RigInfo {
                name: r.name.clone(),
                bindings: r.bindings.len() as u32,
                curves: r.curves.len() as u32,
                groups: r.groups.len() as u32,
            })
            .collect()
    }

    /// The rig last recalled, while the setup still matches it.
    pub fn current_rig(&self) -> Option<&str> {
        self.rigs.current.as_deref()
    }

    pub fn rig(&self, name: &str) -> Option<&Rig> {
        self.rigs.list.iter().find(|r| r.name == name)
    }

    /// Captures the current MIDI setup as rig `name` (replacing one of that
    /// name) and makes it the one in force.
    pub fn save_rig(&mut self, name: &str) -> Result<(), EngineError> {
        let name = check(name)?;
        let rig = Rig {
            name: name.clone(),
            bindings: self.midi_bindings().to_vec(),
            curves: self.midi_curves(),
            groups: self.widget_groups().to_vec(),
        };
        self.put_rig(rig)?;
        // What was saved is the setup now in force, whatever `put_rig` made
        // of an older rig of that name.
        self.rigs.current = Some(name);
        Ok(())
    }

    /// Stores a rig as given (replacing one of its name). A rig holds widget
    /// groups, so they are held to the same rules as one set directly.
    pub fn put_rig(&mut self, mut rig: Rig) -> Result<(), EngineError> {
        rig.name = check(&rig.name)?;
        for group in &mut rig.groups {
            group.name = group.name.trim().to_string();
            super::widgets::check_group(group)?;
        }
        match self.rigs.list.iter().position(|r| r.name == rig.name) {
            Some(i) => {
                // Overwriting the rig in force with other content: it no
                // longer describes the setup. `save_rig` puts it back.
                if self.rigs.current.as_deref() == Some(rig.name.as_str()) && self.rigs.list[i] != rig {
                    self.rigs.current = None;
                }
                self.rigs.list[i] = rig;
            }
            None => self.rigs.list.push(rig),
        }
        Ok(())
    }

    pub fn delete_rig(&mut self, name: &str) -> Result<(), EngineError> {
        let name = name.trim();
        let before = self.rigs.list.len();
        self.rigs.list.retain(|r| r.name != name);
        if self.rigs.list.len() == before {
            return Err(EngineError::NoRig(name.to_string()));
        }
        if self.rigs.current.as_deref() == Some(name) {
            self.rigs.current = None;
        }
        Ok(())
    }

    /// Applies rig `name`: its bindings, curves and groups replace the
    /// current ones. A binding whose device is not connected stays bound (and
    /// in the rig); it works again when the device returns.
    pub fn recall_rig(&mut self, name: &str) -> Result<(), EngineError> {
        let name = name.trim();
        let rig = self.rig(name).cloned().ok_or_else(|| EngineError::NoRig(name.to_string()))?;
        self.midi.replace_bindings(rig.bindings);
        self.widgets.replace(rig.curves, rig.groups);
        self.rigs.current = Some(rig.name);
        // A rig can bring in a radio set with several members on: what
        // settling turns off is a real change, so it is journaled too.
        let settled = self.settle_radios();
        self.journal_commands(settled);
        Ok(())
    }

    /// Every saved rig, as journal records.
    pub fn rig_commands(&self) -> Vec<Command> {
        self.rigs.list.iter().cloned().map(|rig| Command::PutRig { rig }).collect()
    }

    pub(super) fn rig_command(&mut self, cmd: &Command) -> Response {
        let r = match cmd {
            Command::ListRigs => return Response::Rigs(self.rig_infos()),
            Command::SaveRig { name } => self.save_rig(name),
            Command::PutRig { rig } => self.put_rig(rig.clone()),
            Command::RecallRig { name } => self.recall_rig(name),
            Command::DeleteRig { name } => self.delete_rig(name),
            _ => return Response::Error("not a rig command".into()),
        };
        match r {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{MidiBinding, MidiControl, MidiCurve, ScaleCurve, WidgetGroup, WidgetKind, WidgetMember};

    fn small() -> (Engine, crate::AudioEngine) {
        let mut cfg = crate::EngineConfig::new(48_000.0, 64);
        cfg.max_inputs = 16;
        cfg.max_outputs = 16;
        Engine::new(cfg)
    }

    fn binding(device: &str, cc: u8, input: u32, output: u32) -> MidiBinding {
        MidiBinding { device: device.into(), channel: 1, cc, input, output }
    }

    #[test]
    fn a_rig_is_saved_recalled_and_deleted() {
        let (mut e, _a) = small();
        e.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
        e.set_midi_binding(binding("Pad", 7, 0, 1));
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        e.set_midi_curve(control.clone(), ScaleCurve::SCurve);
        e.set_widget_group(WidgetGroup::new("G", WidgetKind::Gang, WidgetMember::direct(control.clone()))).unwrap();
        assert_eq!(e.handle(&Command::SaveRig { name: " Main ".into() }), Response::Ok, "trimmed");
        assert_eq!(
            e.rig_infos(),
            [RigInfo { name: "Main".into(), bindings: 1, curves: 1, groups: 1 }],
            "the whole setup"
        );
        assert_eq!(e.handle(&Command::ListRigs), Response::Rigs(e.rig_infos()));

        // Something else: a different binding, curve and group.
        e.set_midi_binding(binding("Keys", 9, 0, 1));
        e.set_midi_curve(control.clone(), ScaleCurve::Exponential);
        e.set_widget_group(WidgetGroup::new("Other", WidgetKind::Gang, WidgetMember::direct(control.clone()))).unwrap();
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.midi_bindings(), [binding("Pad", 7, 0, 1)], "the rig's bindings replaced the rest");
        assert_eq!(e.midi_curves(), [MidiCurve { control: control.clone(), curve: ScaleCurve::SCurve }]);
        assert_eq!(e.widget_groups().iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["G"]);
        assert_eq!(e.current_rig(), Some("Main"));

        // A change by other means: no rig describes the setup any more.
        e.set_midi_binding(binding("Keys", 9, 0, 1));
        assert_eq!(e.current_rig(), None);

        assert_eq!(e.handle(&Command::DeleteRig { name: "Main".into() }), Response::Ok);
        assert!(e.rigs().is_empty());
        assert_eq!(e.handle(&Command::DeleteRig { name: "Main".into() }), Response::Error("no rig named Main".into()));
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Error("no rig named Main".into()));
        assert_eq!(e.handle(&Command::SaveRig { name: "  ".into() }), Response::Error("a rig needs a name".into()));
    }

    #[test]
    fn a_rig_follows_a_slot_move() {
        let (mut e, _a) = small();
        e.set_midi_binding(binding("Pad", 7, 5, 21));
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        let mv = |inputs, outputs| crate::engine::ChannelMove { inputs, outputs };
        e.remap_channels(&mv(Some((4, 40, 2)), Some((20, 60, 2))));
        let rig = e.rig("Main").unwrap();
        assert_eq!((rig.bindings[0].input, rig.bindings[0].output), (41, 61), "the stored rig moved too");
        // Recalling it binds the routes' new channels.
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.midi_bindings(), [binding("Pad", 7, 41, 61)]);
        // A move elsewhere leaves the rig in force.
        e.remap_channels(&mv(Some((0, 8, 1)), None));
        assert_eq!(e.current_rig(), Some("Main"));
        // Its own channels moved again: what was recalled no longer matches.
        e.remap_channels(&mv(Some((40, 4, 2)), Some((60, 20, 2))));
        assert_eq!(e.current_rig(), None);
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.midi_bindings(), [binding("Pad", 7, 5, 21)]);
    }

    #[test]
    fn a_rig_with_an_invalid_group_is_refused() {
        let (mut e, _a) = small();
        e.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
        let control = MidiControl { device: "Pad".into(), channel: 1, cc: 7 };
        let rig = |group| Rig {
            name: "Bad".into(),
            bindings: vec![binding("Pad", 7, 0, 1)],
            curves: Vec::new(),
            groups: vec![group],
        };
        let group = |kind, members| WidgetGroup { name: "G".into(), kind, members };
        // A NaN offset would compute a NaN gain when the gang moves.
        let nan = WidgetMember { control: control.clone(), offset: f32::NAN, scale: 1.0 };
        assert_eq!(
            e.handle(&Command::PutRig { rig: rig(group(WidgetKind::Gang, vec![nan])) }),
            Response::Error("a widget member's offset and scale must be finite numbers".into())
        );
        let twice = vec![WidgetMember::direct(control.clone()), WidgetMember::direct(control.clone())];
        assert_eq!(
            e.handle(&Command::PutRig { rig: rig(group(WidgetKind::Gang, twice)) }),
            Response::Error("a widget group has a control only once: CC 7 on channel 1 of Pad".into())
        );
        let one = vec![WidgetMember::direct(control.clone())];
        assert_eq!(
            e.handle(&Command::PutRig { rig: rig(group(WidgetKind::Radio, one)) }),
            Response::Error("a radio group needs at least two members: it keeps exactly one on".into())
        );
        assert!(e.rigs().is_empty(), "nothing invalid was stored");
        assert!(e.matrix.point(0, 1).unwrap().gain_db.is_finite(), "and nothing reached the matrix");
    }

    #[test]
    fn a_recall_journals_what_settling_turns_off() {
        let (mut e, _a) = small();
        for (output, gain_db) in [(1, 6.0), (2, 0.0)] {
            e.handle(&Command::SetPoint { input: 0, output, gain_db, mute: false, invert: false });
        }
        e.set_midi_binding(binding("Pad", 7, 0, 1));
        e.set_midi_binding(binding("Keys", 9, 0, 2));
        let members = vec![
            WidgetMember::direct(MidiControl { device: "Pad".into(), channel: 1, cc: 7 }),
            WidgetMember::direct(MidiControl { device: "Keys".into(), channel: 1, cc: 9 }),
        ];
        e.set_widget_group(WidgetGroup { name: "R".into(), kind: WidgetKind::Radio, members }).unwrap();
        // Both on again, as a rig could bring them back.
        e.handle(&Command::SetPoint { input: 0, output: 2, gain_db: 0.0, mute: false, invert: false });
        e.take_action_commands();
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        let settled = e.take_action_commands();
        assert_eq!(settled.len(), 1, "the one turned off");
        let Command::SetPoint { input: 0, output: 2, gain_db, .. } = settled[0] else { panic!() };
        assert_eq!(gain_db, confluence_api::taper::SILENT_DB);
    }

    #[test]
    fn deleting_the_current_rig_clears_it() {
        let (mut e, _a) = small();
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.handle(&Command::RecallRig { name: " Main ".into() }), Response::Ok, "trimmed");
        assert_eq!(e.current_rig(), Some("Main"));
        assert_eq!(e.handle(&Command::DeleteRig { name: " Main ".into() }), Response::Ok, "trimmed");
        assert_eq!(e.current_rig(), None);
        assert!(e.rigs().is_empty());
    }

    #[test]
    fn saving_over_a_rig_replaces_it() {
        let (mut e, _a) = small();
        e.set_midi_binding(binding("Pad", 7, 0, 1));
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.current_rig(), Some("Main"), "what was saved is in force");
        e.set_midi_binding(binding("Keys", 9, 0, 1));
        assert_eq!(e.current_rig(), None, "the setup changed");
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.rigs().len(), 1, "replaced, not added");
        assert_eq!(e.rig("Main").unwrap().bindings, [binding("Pad", 7, 0, 1), binding("Keys", 9, 0, 1)]);
        assert_eq!(e.current_rig(), Some("Main"));
        // Storing other content under the name in force clears it.
        let other = Rig {
            name: "Main".into(),
            bindings: vec![binding("Pad", 7, 0, 1)],
            curves: Vec::new(),
            groups: Vec::new(),
        };
        assert_eq!(e.handle(&Command::PutRig { rig: other }), Response::Ok);
        assert_eq!(e.current_rig(), None);
    }

    #[test]
    fn a_rig_whose_device_is_gone_stays_whole_and_comes_back() {
        let (mut e, _a) = small();
        e.handle(&Command::SetPoint { input: 0, output: 1, gain_db: 0.0, mute: false, invert: false });
        e.set_midi_binding(binding("Pad", 7, 0, 1));
        assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
        // The controller is unplugged: the rig still recalls, keeps its
        // binding, and has nowhere to send feedback.
        e.set_midi_inputs(vec!["Keys".into()]);
        assert_eq!(e.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        assert_eq!(e.midi_bindings(), [binding("Pad", 7, 0, 1)]);
        assert_eq!(e.rig("Main").unwrap().bindings.len(), 1, "the rig is not changed by a recall");
        assert!(e.midi_feedback().is_empty(), "the device is offline: nothing to send");
        // Back: feedback resumes and the control drives its route.
        e.set_midi_inputs(vec!["Keys".into(), "Pad".into()]);
        assert_eq!(e.midi_feedback().len(), 1);
        e.midi_event(&crate::midi::MidiEvent { device: "Pad".into(), bytes: vec![0xB0, 7, 127] });
        assert_eq!(e.matrix.point(0, 1).unwrap().gain_db, 12.0);
    }

    #[test]
    fn rigs_are_journaled_and_replay() {
        use crate::journal::Journal;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.bin");
        {
            let (mut e, _a) = small();
            e.set_midi_binding(binding("Pad", 7, 0, 1));
            assert_eq!(e.handle(&Command::SaveRig { name: "Main".into() }), Response::Ok);
            let (mut j, _) = Journal::open(&path).unwrap();
            for c in e.rig_commands() {
                j.append(&c).unwrap();
            }
            for c in e.midi_commands() {
                j.append(&c).unwrap();
            }
        }
        // A new engine restores from the journal: the rig is there, and a
        // recall brings its setup back.
        let (_, replay) = Journal::open(&path).unwrap();
        let (mut back, _b) = small();
        for c in &replay {
            back.handle(c);
        }
        assert_eq!(back.rig_infos(), [RigInfo { name: "Main".into(), bindings: 1, curves: 0, groups: 0 }]);
        back.remove_midi_binding("Pad", 1, 7).unwrap();
        assert_eq!(back.handle(&Command::RecallRig { name: "Main".into() }), Response::Ok);
        assert_eq!(back.midi_bindings(), [binding("Pad", 7, 0, 1)], "recalled after the replay");
    }
}
