//! The fixed position table (spec §2): virtual positions' on/off and shape,
//! and the master flag. Hardware positions are recorded with their bindings
//! in the device manager.
use std::collections::BTreeMap;

use confluence_api::{PosGroup, PosId};
use serde::{Deserialize, Serialize};

/// Quick picks the UI offers; any shape in the driver's range is accepted.
pub const SHAPES: [u32; 5] = [2, 4, 8, 16, 32];

/// The channel range one VASIO side may carry (the driver's own limits,
/// `confluence-provider-vasio` MIN_CHANNELS..=MAX_CHANNELS).
pub const MIN_VASIO_CHANNELS: u32 = 2;
pub const MAX_VASIO_CHANNELS: u32 = 128;

/// Whether a VASIO shape is one the driver can serve.
pub fn valid_vasio_shape(s: (u32, u32)) -> bool {
    (MIN_VASIO_CHANNELS..=MAX_VASIO_CHANNELS).contains(&s.0) && (MIN_VASIO_CHANNELS..=MAX_VASIO_CHANNELS).contains(&s.1)
}

/// Set to `1` to offer VAIO in a development build.
pub const VAIO_VAR: &str = "CONFLUENCE_VAIO";

/// Whether the VAIO endpoint is offered at all. Its kernel driver is not
/// signed yet, so it is hidden unless a developer asks for it.
pub fn vaio_enabled() -> bool {
    std::env::var(VAIO_VAR).is_ok_and(|v| v == "1")
}

/// VAIO's shape unless asked otherwise: stereo from apps, stereo to them.
const VAIO_SHAPE: (u32, u32) = (2, 2);

/// The channel counts either VAIO endpoint may have (its driver's formats).
pub const VAIO_CHANNELS: [u32; 4] = [2, 4, 6, 8];

/// Whether a VAIO shape (playback, recording channels) is one the driver has.
pub fn valid_vaio_shape(s: (u32, u32)) -> bool {
    VAIO_CHANNELS.contains(&s.0) && VAIO_CHANNELS.contains(&s.1)
}

pub fn vaio_shape_error(s: (u32, u32)) -> String {
    format!("a VAIO shape is 2, 4, 6 or 8 channels each way, not {}×{}", s.0, s.1)
}

/// VAIO's device name for an engine-side shape. Plain stereo keeps the name it
/// always had.
pub fn vaio_device_name(shape: (u32, u32)) -> String {
    if shape == VAIO_SHAPE {
        "1".to_string()
    } else {
        format!("1:{}x{}", shape.0, shape.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualState {
    pub on: bool,
    pub shape: (u32, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionTable {
    virtuals: BTreeMap<PosId, VirtualState>,
    master: Option<PosId>,
}

impl PositionTable {
    pub fn new_default() -> PositionTable {
        let mut virtuals = BTreeMap::new();
        for i in 0..PosGroup::Vasio.capacity() {
            virtuals.insert(PosId { group: PosGroup::Vasio, index: i }, VirtualState { on: i == 0, shape: (8, 8) });
        }
        if vaio_enabled() {
            virtuals.insert(PosId { group: PosGroup::Vaio, index: 0 }, VirtualState { on: false, shape: VAIO_SHAPE });
        }
        PositionTable { virtuals, master: None }
    }
    pub fn virtual_state(&self, pos: PosId) -> Option<VirtualState> {
        self.virtuals.get(&pos).copied()
    }
    pub fn virtuals(&self) -> impl Iterator<Item = (PosId, VirtualState)> + '_ {
        self.virtuals.iter().map(|(p, v)| (*p, *v))
    }
    pub fn set_virtual(&mut self, pos: PosId, on: bool, shape: Option<(u32, u32)>) -> Result<VirtualState, String> {
        let cur =
            self.virtuals.get(&pos).copied().ok_or_else(|| format!("{} is not a virtual position", pos.label()))?;
        let shape = match pos.group {
            PosGroup::Vaio => {
                let s = match shape.unwrap_or(cur.shape) {
                    // Saved before VAIO had a recording side.
                    (p, 0) => (p, VAIO_SHAPE.1),
                    s => s,
                };
                if !valid_vaio_shape(s) {
                    return Err(vaio_shape_error(s));
                }
                s
            }
            _ => {
                let s = shape.unwrap_or(cur.shape);
                if !valid_vasio_shape(s) {
                    return Err(format!(
                        "a VASIO shape is {MIN_VASIO_CHANNELS} to {MAX_VASIO_CHANNELS} channels each way, not {}×{}",
                        s.0, s.1
                    ));
                }
                s
            }
        };
        let v = VirtualState { on, shape };
        self.virtuals.insert(pos, v);
        Ok(v)
    }
    pub fn master(&self) -> Option<PosId> {
        self.master
    }
    pub fn set_master(&mut self, pos: Option<PosId>) -> Result<(), String> {
        if let Some(p) = pos {
            if p.group != PosGroup::Asio {
                return Err(format!("{} cannot be the master (ASIO only)", p.label()));
            }
        }
        self.master = pos;
        Ok(())
    }
}

pub fn next_free(group: PosGroup, taken: &[PosId]) -> Option<PosId> {
    (0..group.capacity()).map(|index| PosId { group, index }).find(|p| !taken.contains(p))
}

/// Today's VASIO device name for a position and engine-side shape.
pub fn vasio_device_name(pos: PosId, shape: (u32, u32)) -> String {
    format!("{}:{}x{}", pos.index + 1, shape.1, shape.0)
}

/// `Some(instance index)` for our own VASIO drivers, by old or new name.
pub fn is_own_vasio_driver(name: &str) -> Option<u8> {
    let rest = name.strip_prefix("Confluence VASIO ")?.trim();
    match rest.as_bytes() {
        [d @ b'1'..=b'8'] => Some(d - b'1'),
        [l @ b'A'..=b'H'] => Some(l - b'A'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &str) -> PosId {
        s.parse().unwrap()
    }

    #[test]
    fn a_fresh_table_has_vasio_a_on_and_the_rest_off() {
        let t = PositionTable::new_default();
        assert_eq!(t.virtual_state(p("vasio:A")), Some(VirtualState { on: true, shape: (8, 8) }));
        for l in ["B", "C", "D", "E", "F", "G", "H"] {
            assert!(!t.virtual_state(p(&format!("vasio:{l}"))).unwrap().on);
        }
        // VAIO is hidden until its kernel driver can be signed.
        assert_eq!(t.virtual_state(p("vaio:A")), vaio_enabled().then_some(VirtualState { on: false, shape: (2, 2) }));
        assert_eq!(t.virtual_state(p("asio:1")), None);
    }

    #[test]
    fn virtual_shapes_and_the_master_are_checked() {
        let mut t = PositionTable::new_default();
        assert_eq!(
            t.set_virtual(p("vasio:B"), true, Some((16, 4))).unwrap(),
            VirtualState { on: true, shape: (16, 4) }
        );
        // Any 2..=128 shape the driver serves, not a fixed list.
        assert_eq!(t.set_virtual(p("vasio:B"), true, Some((12, 6))).unwrap().shape, (12, 6));
        assert_eq!(t.set_virtual(p("vasio:B"), true, Some((128, 128))).unwrap().shape, (128, 128));
        assert!(t.set_virtual(p("vasio:B"), true, Some((1, 8))).is_err(), "1 channel is below the driver's floor");
        assert!(t.set_virtual(p("vasio:B"), true, Some((8, 129))).is_err(), "129 is above its ceiling");
        assert!(t.set_virtual(p("asio:1"), true, None).is_err(), "not virtual");
        if vaio_enabled() {
            assert_eq!(t.set_virtual(p("vaio:A"), true, Some((8, 2))).unwrap().shape, (8, 2));
            assert_eq!(t.set_virtual(p("vaio:A"), true, None).unwrap().shape, (8, 2), "kept");
            assert!(t.set_virtual(p("vaio:A"), true, Some((3, 2))).is_err(), "not one of the driver's formats");
            assert_eq!(t.set_virtual(p("vaio:A"), true, Some((2, 0))).unwrap().shape, (2, 2), "an older file");
        } else {
            assert!(t.set_virtual(p("vaio:A"), true, None).is_err(), "VAIO is off until its driver is signed");
        }
        assert!(t.set_master(Some(p("win-out:1"))).is_err());
        t.set_master(Some(p("asio:2"))).unwrap();
        assert_eq!(t.master(), Some(p("asio:2")));
    }

    #[test]
    fn names_free_positions_and_our_own_drivers() {
        assert_eq!(next_free(PosGroup::Asio, &[p("asio:1"), p("asio:3")]), Some(p("asio:2")));
        let all_app: Vec<PosId> = (0..4).map(|i| PosId { group: PosGroup::App, index: i }).collect();
        assert_eq!(next_free(PosGroup::App, &all_app), None);
        assert_eq!(vasio_device_name(p("vasio:C"), (8, 2)), "3:2x8");
        assert_eq!((vaio_device_name((2, 2)), vaio_device_name((8, 2))), ("1".to_string(), "1:8x2".to_string()));
        assert_eq!(is_own_vasio_driver("Confluence VASIO 1"), Some(0));
        assert_eq!(is_own_vasio_driver("Confluence VASIO H"), Some(7));
        assert_eq!(is_own_vasio_driver("Confluence VASIO 9"), None);
        assert_eq!(is_own_vasio_driver("GoXLR ASIO Driver"), None);
    }
}
