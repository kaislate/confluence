//! Runs of insert buses patched one after another, and the matrix that shows
//! only a run's two ends. Pure, so it can be tested without a window.

use std::collections::{BTreeMap, HashMap, HashSet};

use confluence_api::{PointState, SlotState};

/// Buses in series: each one's returns go to the next one's sends, channel for
/// channel, and nowhere else, and nothing else feeds those sends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    /// Their slots, in the order the sound takes. Two at least.
    pub slots: Vec<u32>,
    /// What the routes between them do beside pass everything on, in words
    /// ("Verb to Echo: -6.0 dB"). Showing only the ends must not hide it.
    pub inside: Vec<String>,
}

/// The plain series in `points`. A bus with any route besides, a pair patched
/// on one side only or crossed, a muted route and a closed loop make none:
/// what such a route does has to be seen.
pub fn runs(slots: &[SlotState], points: &[PointState]) -> Vec<Run> {
    let mut buses: Vec<&SlotState> = slots.iter().filter(|s| s.is_bus() && s.online).collect();
    buses.sort_by_key(|s| s.id);
    // Whose each channel is, and the routes at each bus.
    let mut returns: HashMap<u32, usize> = HashMap::new();
    let mut sends: HashMap<u32, usize> = HashMap::new();
    for (n, b) in buses.iter().enumerate() {
        returns.extend((b.first_input..b.first_input + b.inputs).map(|ch| (ch, n)));
        sends.extend((b.first_output..b.first_output + b.outputs).map(|ch| (ch, n)));
    }
    let mut out: BTreeMap<usize, Vec<&PointState>> = BTreeMap::new();
    let mut fed: HashMap<usize, usize> = HashMap::new();
    for p in points {
        if let Some(n) = returns.get(&p.input) {
            out.entry(*n).or_default().push(p);
        }
        if let Some(n) = sends.get(&p.output) {
            *fed.entry(*n).or_default() += 1;
        }
    }
    // The one bus that `a` runs into, if it is a plain link.
    let next = |a: usize| -> Option<usize> {
        let (from, routes) = (buses[a], out.get(&a)?);
        let b = *sends.get(&routes.first()?.output)?;
        let to = buses[b];
        let n = from.inputs as usize;
        let plain = a != b
            && from.inputs == to.outputs
            && routes.len() == n
            && fed.get(&b) == Some(&n)
            && routes.iter().all(|p| {
                !p.mute
                    && p.output.checked_sub(to.first_output) == Some(p.input - from.first_input)
                    && p.output < to.first_output + to.outputs
            });
        plain.then_some(b)
    };
    let links: BTreeMap<usize, usize> = (0..buses.len()).filter_map(|a| Some((a, next(a)?))).collect();
    let entered: HashSet<usize> = links.values().copied().collect();
    // From each bus no link enters: a closed loop has none, so it is left as it is.
    links
        .keys()
        .filter(|a| !entered.contains(a))
        .map(|first| {
            let mut run = Run { slots: vec![buses[*first].id], inside: Vec::new() };
            let mut at = *first;
            while let Some(b) = links.get(&at) {
                run.slots.push(buses[*b].id);
                run.inside
                    .extend(does(&out[&at]).map(|what| format!("{} to {}: {what}", name(buses[at]), name(buses[*b]))));
                at = *b;
            }
            run
        })
        .collect()
}

/// What the routes of a link do beside passing everything on, if anything.
fn does(routes: &[&PointState]) -> Option<String> {
    let first = routes.first()?;
    if routes.iter().any(|p| p.gain_db != first.gain_db || p.invert != first.invert) {
        return Some("a different gain or phase on each channel".into());
    }
    match (first.gain_db != 0.0, first.invert) {
        (false, false) => None,
        (true, false) => Some(format!("{:+.1} dB", first.gain_db)),
        (false, true) => Some("inverted".into()),
        (true, true) => Some(format!("{:+.1} dB, inverted", first.gain_db)),
    }
}

/// What a bus is called on the grid.
pub fn name(s: &SlotState) -> &str {
    s.label.as_deref().unwrap_or(&s.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_api::{ClockRole, BUS_DEVICE};

    /// A bus of two channels: its sends and its returns both start at `2 * id`.
    fn bus(id: u32, name: &str) -> SlotState {
        SlotState {
            id,
            name: name.into(),
            device: BUS_DEVICE.into(),
            role: ClockRole::Soft,
            online: true,
            first_input: id * 2,
            inputs: 2,
            first_output: id * 2,
            outputs: 2,
            color: None,
            label: None,
            input_labels: Vec::new(),
            output_labels: Vec::new(),
            input_names: Vec::new(),
            output_names: Vec::new(),
        }
    }

    fn at(input: u32, output: u32) -> PointState {
        PointState { input, output, gain_db: 0.0, mute: false, invert: false }
    }

    /// Both channels of bus `a` into bus `b`.
    fn pair(a: u32, b: u32) -> Vec<PointState> {
        vec![at(a * 2, b * 2), at(a * 2 + 1, b * 2 + 1)]
    }

    /// A microphone (slot 0), buses A, B, C (1, 2, 3) and speakers (slot 9).
    fn desk() -> Vec<SlotState> {
        let device = |id| SlotState { device: "asio".into(), ..bus(id, "Device") };
        vec![device(0), bus(1, "A"), bus(2, "B"), bus(3, "C"), device(9)]
    }

    fn found(points: &[Vec<PointState>]) -> Vec<Vec<u32>> {
        runs(&desk(), &points.concat()).into_iter().map(|r| r.slots).collect()
    }

    #[test]
    fn stereo_buses_in_a_row_are_one_run() {
        assert_eq!(found(&[pair(0, 1), pair(1, 2), pair(2, 3), pair(3, 9)]), [[1, 2, 3]]);
        assert_eq!(found(&[pair(2, 1)]), [[2, 1]], "in the order the sound takes, not of their ids");
        assert_eq!(found(&[]), Vec::<Vec<u32>>::new());
    }

    #[test]
    fn what_enters_the_first_and_leaves_the_last_does_not_matter() {
        let points = [pair(0, 1), pair(9, 1), pair(1, 2), pair(2, 9), pair(2, 0)];
        assert_eq!(found(&points), [[1, 2]]);
    }

    #[test]
    fn a_broken_or_crossed_pair_is_no_run() {
        assert!(found(&[vec![at(2, 4)]]).is_empty(), "the left side only");
        assert!(found(&[vec![at(2, 5), at(3, 4)]]).is_empty(), "left to right and right to left");
        assert!(found(&[vec![at(2, 4), at(3, 4)]]).is_empty(), "both to the left");
        assert!(found(&[pair(1, 2), vec![at(2, 5)]]).is_empty(), "a third route inside the pair");
    }

    #[test]
    fn a_branch_is_never_hidden() {
        assert!(found(&[pair(1, 2), pair(1, 9)]).is_empty(), "A also goes to the speakers");
        assert!(found(&[pair(1, 2), pair(0, 2)]).is_empty(), "B also hears the microphone");
        assert!(found(&[pair(1, 2), pair(1, 3)]).is_empty(), "A goes two ways");
        // The rest of a longer series still is one.
        assert_eq!(found(&[pair(1, 2), pair(1, 9), pair(2, 3)]), [[2, 3]]);
        assert_eq!(found(&[pair(1, 2), pair(2, 3), vec![at(0, 7)]]), [[1, 2]]);
    }

    #[test]
    fn a_muted_link_shows_that_it_is_silent() {
        let mut points = pair(1, 2);
        points[1].mute = true;
        assert!(found(&[points]).is_empty());
    }

    #[test]
    fn a_loop_has_no_ends_to_show() {
        assert!(found(&[pair(1, 2), pair(2, 1)]).is_empty());
        assert!(found(&[pair(1, 2), pair(2, 3), pair(3, 1)]).is_empty());
        assert!(found(&[pair(1, 1)]).is_empty(), "a bus into itself");
        // Something else feeds the first: the way back is a route on the grid.
        assert_eq!(found(&[pair(0, 1), pair(1, 2), pair(2, 1)]), [[1, 2]]);
    }

    #[test]
    fn buses_of_different_widths_and_devices_are_no_run() {
        let mut slots = desk();
        slots[2].outputs = 1;
        assert!(runs(&slots, &[at(2, 4)]).is_empty());
        assert!(runs(&desk(), &pair(0, 9)).is_empty(), "two devices are no buses");
        slots = desk();
        slots[2].online = false;
        assert!(runs(&slots, &pair(1, 2)).is_empty(), "one that is away is shown to be");
    }

    #[test]
    fn a_gain_inside_a_run_is_told() {
        let mut points = pair(1, 2);
        assert!(runs(&desk(), &points)[0].inside.is_empty());
        points.iter_mut().for_each(|p| p.gain_db = -6.0);
        assert_eq!(runs(&desk(), &points)[0].inside, ["A to B: -6.0 dB"]);
        points[0].invert = true;
        assert_eq!(runs(&desk(), &points)[0].inside, ["A to B: a different gain or phase on each channel"]);
    }
}
