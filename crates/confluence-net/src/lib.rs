//! Confluence network audio: unicast PCM streams between engines over RTP/UDP,
//! VBAN streams to and from other equipment, and finding engines on the LAN.

pub mod discovery;
pub mod host;
pub mod identity;
pub mod noise;
pub mod packet;
pub mod receiver;
pub mod secure;
pub mod vban;
pub mod vban_host;

/// The UDP port engines listen on unless told otherwise.
pub const DEFAULT_PORT: u16 = 6990;
