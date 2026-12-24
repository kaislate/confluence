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
    /// the moved control itself, then its group fellows.
    ///
    /// A gang has one value behind it, and each member shows it through its own
    /// offset and scale. The moved member's transform is inverted to recover
    /// that value, so moving any member leaves the others where they were
    /// (bar clamping). A member with scale 0 shows a constant and carries no
    /// group value: moving it moves only itself.
    ///
    /// In a radio set, a value past halfway turns every other member off. A
    /// value below it just dims that member: turning it down selects nothing.
    pub(super) fn follow(&self, moved: &MidiControl, value: f32) -> Vec<(MidiControl, f32)> {
        let value = value.clamp(0.0, 1.0);
        let mut out = BTreeMap::new();
        out.insert(moved.clone(), value);
        for g in &self.groups {
            let Some(m) = g.member(moved) else { continue };
            match g.kind {
                WidgetKind::Gang => {
                    if m.scale.abs() <= f32::EPSILON {
                        continue;
                    }
                    let group = (value - m.offset) / m.scale;
                    for x in &g.members {
                        out.insert(x.control.clone(), x.follow(group));
                    }
                }
                WidgetKind::Radio => {
                    if value >= 0.5 {
                        for x in &g.members {
                            if &x.control != moved {
                                out.insert(x.control.clone(), 0.0);
                            }
                        }
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// Whether a control moves others along.
    pub(super) fn leads(&self, control: &MidiControl) -> bool {
        self.groups.iter().any(|g| g.member(control).is_some())
    }

    /// Replaces every curve and group (a rig recall).
    pub(super) fn replace(&mut self, curves: Vec<MidiCurve>, groups: Vec<WidgetGroup>) {
        self.curves = curves.into_iter().map(|c| (c.control, c.curve)).collect();
        self.groups = groups;
    }
}

/// The rules a widget group must meet, whether it is set directly or stored in
/// a rig: a name, at least one member, two for a radio, each control once, and
/// finite offsets and scales (a gang computes gains from them).
pub(super) fn check_group(group: &WidgetGroup) -> Result<(), EngineError> {
    if group.name.is_empty() {
        return Err(EngineError::WidgetName);
    }
    if group.members.is_empty() {
        return Err(EngineError::WidgetMembers);
    }
    if group.kind == WidgetKind::Radio && group.members.len() < 2 {
        return Err(EngineError::WidgetRadioMembers);
    }
    if group.members.iter().any(|m| !m.offset.is_finite() || !m.scale.is_finite()) {
        return Err(EngineError::WidgetNotFinite);
    }
    let mut seen = std::collections::BTreeSet::new();
    for m in &group.members {
        if !seen.insert(m.control.clone()) {
            return Err(EngineError::WidgetDuplicate(m.control.device.clone(), m.control.channel, m.control.cc));
        }
    }
    Ok(())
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
        self.rigs.changed();
    }

    pub fn remove_midi_curve(&mut self, control: &MidiControl) -> Result<(), EngineError> {
        if self.widgets.curves.remove(control).is_none() {
            return Err(EngineError::NoMidiCurve(control.device.clone(), control.channel, control.cc));
        }
        self.rigs.changed();
        Ok(())
    }

    /// Adds or replaces a widget group by name. A group needs a name and at
    /// least one member; a radio set needs two (it keeps exactly one on); a
    /// control appears at most once; offsets and scales are finite.
    pub fn set_widget_group(&mut self, mut group: WidgetGroup) -> Result<(), EngineError> {
        group.name = group.name.trim().to_string();
        check_group(&group)?;
        match self.widgets.groups.iter_mut().find(|g| g.name == group.name) {
            Some(g) => *g = group,
            None => self.widgets.groups.push(group),
        }
        self.rigs.changed();
        // A set made (or grown) around controls already on settles at once.
        self.settle_radios();
        Ok(())
    }

    /// Makes each radio set hold at most one member on (past halfway): when
    /// several are, the one highest up stays and the rest are turned off. A
    /// set with none on stays all off: turning the selected member down
    /// selects nothing. Returns the route changes made.
    ///
    /// Run after anything that can turn several on at once: making or growing
    /// a set, recalling a scene, and restoring the journal.
    pub fn settle_radios(&mut self) -> Vec<Command> {
        let mut out = Vec::new();
        for i in 0..self.widgets.groups.len() {
            if self.widgets.groups[i].kind != WidgetKind::Radio {
                continue;
            }
            let members = self.widgets.groups[i].members.clone();
            let values: Vec<f32> = members.iter().map(|m| self.control_value(&m.control)).collect();
            let mut winner: Option<usize> = None;
            for (j, v) in values.iter().enumerate() {
                if *v < 0.5 {
                    continue;
                }
                if winner.is_none_or(|w| *v > values[w]) {
                    winner = Some(j);
                }
            }
            let Some(winner) = winner else { continue };
            for (j, m) in members.iter().enumerate() {
                if j != winner && values[j] >= 0.5 {
                    self.set_control(&m.control, 0.0, &mut out);
                }
            }
        }
        out
    }

    pub fn remove_widget_group(&mut self, name: &str) -> Result<(), EngineError> {
        let before = self.widgets.groups.len();
        self.widgets.groups.retain(|g| g.name != name);
        if self.widgets.groups.len() == before {
            return Err(EngineError::NoWidgetGroup(name.to_string()));
        }
        self.rigs.changed();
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
    fn a_gang_round_trips_through_any_member() {
        let (a, b, c) = (control("A", 1), control("B", 2), control("C", 3));
        let w = Widgets {
            curves: BTreeMap::new(),
            groups: vec![WidgetGroup {
                name: "G".into(),
                kind: WidgetKind::Gang,
                members: vec![
                    WidgetMember::direct(a.clone()),
                    WidgetMember { control: b.clone(), offset: 0.25, scale: 0.5 },
                    WidgetMember { control: c.clone(), offset: 0.3, scale: 0.0 },
                ],
            }],
        };
        let there: BTreeMap<_, _> = w.follow(&a, 0.8).into_iter().collect();
        assert_eq!((there[&a], there[&b]), (0.8, 0.65));
        // B shows 0.65: moving it back there returns the group to where it
        // was instead of jumping A to B's shaped value.
        let back: BTreeMap<_, _> = w.follow(&b, there[&b]).into_iter().collect();
        assert_eq!(back.len(), there.len());
        for (control, value) in &there {
            assert!((back[control] - value).abs() < 1e-6, "{control:?}: {} != {value}", back[control]);
        }
        // A member with scale 0 shows a constant and carries no group value.
        let alone: BTreeMap<_, _> = w.follow(&c, 0.9).into_iter().collect();
        assert_eq!(alone, BTreeMap::from([(c, 0.9)]), "it moves only itself");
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
