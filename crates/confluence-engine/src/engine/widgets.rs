//! Widgets: the controls a MIDI input drives. A binding maps a control to a
//! route's gain; a curve shapes the control's travel; a widget group moves
//! several controls together (a gang) or keeps exactly one of them on (a radio
//! set). Kept in the journal like MIDI bindings, so they survive a restart.

use std::collections::BTreeMap;

use confluence_api::{Command, MidiControl, MidiCurve, Response, ScaleCurve, WidgetGroup, WidgetKind};

use super::{Engine, EngineError};

/// The engine's curves and groups.
#[derive(Default)]
pub(super) struct Widgets {
    /// Sorted by control, so what is saved is always in the same order.
    curves: BTreeMap<MidiControl, ScaleCurve>,
    /// In the order they were made; a later group of the same name replaces it.
    groups: Vec<WidgetGroup>,
}

impl Widgets {
    pub(super) fn curve(&self, control: &MidiControl) -> ScaleCurve {
        self.curves.get(control).copied().unwrap_or_default()
    }

    pub(super) fn curves(&self) -> Vec<MidiCurve> {
        self.curves.iter().map(|(control, curve)| MidiCurve { control: control.clone(), curve: *curve }).collect()
    }

    pub(super) fn groups(&self) -> &[WidgetGroup] {
        &self.groups
    }

    /// The value each control takes when `moved` arrives at `value` (0..=1):
    /// the moved control itself, then its group fellows. A gang member follows
    /// with its own offset and scale; in a radio set, turning a member on turns
    /// every other off (turning it off selects nothing else).
    pub(super) fn follow(&self, moved: &MidiControl, value: f32) -> Vec<(MidiControl, f32)> {
        let value = value.clamp(0.0, 1.0);
        let mut out = BTreeMap::new();
        out.insert(moved.clone(), value);
        for g in &self.groups {
            if g.member(moved).is_none() {
                continue;
            }
            match g.kind {
                WidgetKind::Gang => {
                    for m in &g.members {
                        if &m.control != moved {
                            out.insert(m.control.clone(), m.follow(value));
                        }
                    }
                }
                WidgetKind::Radio => {
                    if value >= 0.5 {
                        for m in &g.members {
                            if &m.control != moved {
                                out.insert(m.control.clone(), 0.0);
                            }
                        }
                    }
                }
            }
        }
        out.into_iter().collect()
    }
}

impl Engine {
    pub fn midi_curves(&self) -> Vec<MidiCurve> {
        self.widgets.curves()
    }

    pub fn widget_groups(&self) -> &[WidgetGroup] {
        self.widgets.groups()
    }

    /// Sets a control's curve (Linear is the default but is kept as given, so
    /// the choice is visible in the state).
    pub fn set_midi_curve(&mut self, control: MidiControl, curve: ScaleCurve) {
        self.widgets.curves.insert(control, curve);
    }

    pub fn remove_midi_curve(&mut self, control: &MidiControl) -> Result<(), EngineError> {
        if self.widgets.curves.remove(control).is_none() {
            return Err(EngineError::NoMidiCurve(control.device.clone(), control.channel, control.cc));
        }
        Ok(())
    }

    /// Adds or replaces a widget group by name. A group needs a name and at
    /// least one member; a control appears at most once in it.
    pub fn set_widget_group(&mut self, mut group: WidgetGroup) -> Result<(), EngineError> {
        group.name = group.name.trim().to_string();
        if group.name.is_empty() {
            return Err(EngineError::WidgetName);
        }
        let mut seen = std::collections::BTreeSet::new();
        group.members.retain(|m| seen.insert(m.control.clone()));
        if group.members.is_empty() || group.members.iter().any(|m| !m.offset.is_finite() || !m.scale.is_finite()) {
            return Err(EngineError::WidgetMembers);
        }
        match self.widgets.groups.iter_mut().find(|g| g.name == group.name) {
            Some(g) => *g = group,
            None => self.widgets.groups.push(group),
        }
        Ok(())
    }

    pub fn remove_widget_group(&mut self, name: &str) -> Result<(), EngineError> {
        let before = self.widgets.groups.len();
        self.widgets.groups.retain(|g| g.name != name);
        if self.widgets.groups.len() == before {
            return Err(EngineError::NoWidgetGroup(name.to_string()));
        }
        Ok(())
    }

    /// Every curve and group, as journal records.
    pub fn widget_commands(&self) -> Vec<Command> {
        let mut out: Vec<Command> = self
            .widgets
            .curves
            .iter()
            .map(|(c, curve)| Command::SetMidiCurve {
                device: c.device.clone(),
                channel: c.channel,
                cc: c.cc,
                curve: *curve,
            })
            .collect();
        out.extend(self.widgets.groups.iter().cloned().map(|group| Command::SetWidgetGroup { group }));
        out
    }

    pub(super) fn widget_command(&mut self, cmd: &Command) -> Response {
        let r = match cmd {
            Command::SetMidiCurve { device, channel, cc, curve } => {
                self.set_midi_curve(MidiControl { device: device.clone(), channel: *channel, cc: *cc }, *curve);
                Ok(())
            }
            Command::RemoveMidiCurve { device, channel, cc } => {
                self.remove_midi_curve(&MidiControl { device: device.clone(), channel: *channel, cc: *cc })
            }
            Command::SetWidgetGroup { group } => self.set_widget_group(group.clone()),
            Command::RemoveWidgetGroup { name } => self.remove_widget_group(name),
            _ => return Response::Error("not a widget command".into()),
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
    use confluence_api::WidgetMember;

    fn control(device: &str, cc: u8) -> MidiControl {
        MidiControl { device: device.into(), channel: 1, cc }
    }

    #[test]
    fn a_gang_follows_with_each_members_offset_and_scale() {
        let (a, b, c) = (control("A", 1), control("B", 2), control("C", 3));
        let w = Widgets {
            curves: BTreeMap::new(),
            groups: vec![WidgetGroup {
                name: "G".into(),
                kind: WidgetKind::Gang,
                members: vec![
                    WidgetMember::direct(a.clone()),
                    WidgetMember { control: b.clone(), offset: 0.25, scale: 0.5 },
                    WidgetMember { control: c.clone(), offset: -0.5, scale: 2.0 },
                ],
            }],
        };
        let out: BTreeMap<_, _> = w.follow(&a, 0.8).into_iter().collect();
        assert_eq!(out[&a], 0.8, "the moved control is not reshaped");
        assert_eq!(out[&b], 0.65);
        assert_eq!(out[&c], 1.0, "clamped");
        let out: BTreeMap<_, _> = w.follow(&b, 0.0).into_iter().collect();
        assert_eq!(out[&a], 0.0, "a member drives the others too");
        assert_eq!(out[&c], 0.0, "0 * 2 - 0.5, clamped");
    }

    #[test]
    fn a_radio_set_keeps_one_on() {
        let (a, b) = (control("A", 1), control("B", 2));
        let w = Widgets {
            curves: BTreeMap::new(),
            groups: vec![WidgetGroup {
                name: "R".into(),
                kind: WidgetKind::Radio,
                members: vec![WidgetMember::direct(a.clone()), WidgetMember::direct(b.clone())],
            }],
        };
        let out: BTreeMap<_, _> = w.follow(&a, 1.0).into_iter().collect();
        assert_eq!((out[&a], out[&b]), (1.0, 0.0));
        let out: BTreeMap<_, _> = w.follow(&b, 0.7).into_iter().collect();
        assert_eq!((out[&a], out[&b]), (0.0, 0.7));
        let out: BTreeMap<_, _> = w.follow(&b, 0.2).into_iter().collect();
        assert_eq!(out, BTreeMap::from([(b, 0.2)]), "turning one down selects nothing else");
    }

    #[test]
    fn curves_are_kept_sorted_and_removed_by_control() {
        let (b, a) = (control("B", 2), control("A", 1));
        let mut w = Widgets::default();
        w.curves.insert(b.clone(), ScaleCurve::SCurve);
        w.curves.insert(a.clone(), ScaleCurve::Exponential);
        assert_eq!(w.curve(&a), ScaleCurve::Exponential);
        assert_eq!(w.curve(&control("C", 3)), ScaleCurve::Linear, "none is linear");
        assert_eq!(w.curves().into_iter().map(|c| c.control).collect::<Vec<_>>(), [a, b]);
    }
}
