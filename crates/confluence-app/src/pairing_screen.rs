//! The Pairing screen: this engine's own fingerprint (what the other machine
//! shows), the pairings waiting for a person, and the peers already paired.
//!
//! The lists change from the other machine, so the screen asks the engine
//! again once a second while it is open (see `ConfluenceApp::pairing_screen`).

use std::time::{Duration, Instant};

use confluence_api::{Command, IdentityInfo, PairedInfo, PairingInfo, PairingState, Peer, Response};
use eframe::egui::{self, RichText, TextEdit, Vec2};

use crate::gear::paint;
use crate::gear::skins::{GearSkin, RED};

/// What the screen asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Send this to the engine.
    Send(Command),
}

/// What the engine has told us, kept between frames.
#[derive(Default)]
pub struct ScreenState {
    pub identity: Option<IdentityInfo>,
    pub pairings: Vec<PairingInfo>,
    pub paired: Vec<PairedInfo>,
    /// The peer address being typed.
    pub address: String,
    /// When to ask the engine again.
    pub next_refresh: Option<Instant>,
    /// Queries sent and not answered: no new poll while one is out.
    pub outstanding: usize,
    /// A peer whose approval was clicked, until the reply comes back.
    pub busy: Option<[u8; 32]>,
    /// Until when this window asked the engine to answer first contact.
    pub window_until: Option<Instant>,
    /// The engine's last refusal, until something succeeds.
    pub error: Option<String>,
}

impl ScreenState {
    /// Takes one reply from the engine.
    pub fn reply(&mut self, response: Response) {
        self.outstanding = self.outstanding.saturating_sub(1);
        self.busy = None;
        match response {
            Response::Identity(i) => {
                self.identity = Some(i);
                self.error = None;
            }
            Response::Pairings(p) => self.pairings = p,
            Response::Paired(p) => self.paired = p,
            Response::Error(e) => self.error = Some(e),
            Response::Ok => self.error = None,
            _ => {}
        }
    }
}

/// How an engine's bound address reads: a loopback engine can only be paired
/// with from this machine, and `0.0.0.0` is not an address to type.
pub fn net_label(net: &str) -> String {
    match net.parse::<std::net::SocketAddr>() {
        Ok(a) if a.ip().is_loopback() => format!("{a} (this machine only)"),
        Ok(a) if a.ip().is_unspecified() => {
            format!("port {} on every interface: use this machine's LAN address", a.port())
        }
        Ok(a) => a.to_string(),
        Err(_) => net.to_string(),
    }
}

/// The address to pair with, for a peer discovery found.
pub fn peer_address(p: &Peer) -> String {
    match p.address.parse::<std::net::IpAddr>() {
        Ok(ip) => std::net::SocketAddr::new(ip, p.port).to_string(),
        Err(_) => format!("{}:{}", p.address, p.port),
    }
}

fn state_word(s: PairingState) -> &'static str {
    match s {
        PairingState::Handshaking => "handshaking",
        PairingState::Asking => "waiting for you",
        PairingState::Seeding => "agreeing on keys",
    }
}

/// A recessed card on the screen's ground.
fn card<R>(ui: &mut egui::Ui, skin: &GearSkin, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(skin.bed)
        .stroke(egui::Stroke::new(1.0, skin.p3))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(ui, add)
        .inner
}

fn title(ui: &mut egui::Ui, skin: &GearSkin, text: &str) {
    ui.label(RichText::new(text).size(10.0).color(skin.ink));
}

pub fn show(ui: &mut egui::Ui, skin: &GearSkin, st: &mut ScreenState, peers: &[Peer]) -> Vec<Action> {
    let mut actions = Vec::new();
    let full = ui.max_rect();
    paint::ground(ui.painter(), full, skin);
    let inner = full.shrink2(Vec2::new(28.0, 22.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);

    ui.label(RichText::new("PAIRING").size(15.0).strong().color(skin.ground_ink));
    ui.add_space(2.0);

    card(&mut ui, skin, |ui| {
        title(ui, skin, "THIS ENGINE");
        match &st.identity {
            Some(id) => {
                ui.label(RichText::new(&id.fingerprint).size(18.0).monospace().color(skin.oled));
                ui.label(
                    RichText::new(format!(
                        "reachable at {}",
                        id.net.as_deref().map(net_label).unwrap_or_else(|| "network audio off".into())
                    ))
                    .size(11.0)
                    .color(skin.ink),
                );
                ui.label(
                    RichText::new("read this out to the other machine - it must appear there, unchanged")
                        .size(10.0)
                        .color(skin.ink),
                );
            }
            None => {
                ui.label(RichText::new("asking the engine\u{2026}").size(11.0).color(skin.ink));
            }
        }
    });

    card(&mut ui, skin, |ui| {
        title(ui, skin, "PAIR WITH AN ENGINE");
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut st.address).hint_text("192.168.1.20:6990").desired_width(220.0));
            let address = st.address.trim().to_string();
            let ok = address.parse::<std::net::SocketAddr>().is_ok();
            let pressed = ui.add_enabled_ui(ok, |ui| paint::pill_labeled(ui, "Pair", "Start pairing", skin)).inner;
            if pressed.clicked() {
                actions.push(Action::Send(Command::StartPairing { address }));
            }
        });
        ui.label(RichText::new("the other engine's address, as it shows it").size(10.0).color(skin.ink));
        if let Some(e) = &st.error {
            ui.label(RichText::new(e).size(11.0).color(RED));
        }
    });

    card(&mut ui, skin, |ui| {
        title(ui, skin, "RECEIVE A PAIRING");
        ui.horizontal(|ui| {
            if paint::pill_labeled(ui, "Open for 2 minutes", "Open pairing for two minutes", skin).clicked() {
                st.window_until = Some(Instant::now() + Duration::from_secs(120));
                actions.push(Action::Send(Command::OpenPairingWindow { seconds: 120 }));
            }
            let text = match st.window_until.filter(|t| *t > Instant::now()) {
                Some(t) => format!("open for {} s", (t - Instant::now()).as_secs()),
                None => "closed: other engines' requests are ignored".into(),
            };
            ui.label(RichText::new(text).size(10.0).color(skin.ink));
        });
        ui.label(
            RichText::new("a pairing is only started while you are here to approve it").size(10.0).color(skin.ink),
        );
    });

    if !peers.is_empty() {
        ui.label(RichText::new("FOUND ON THE NETWORK").size(10.0).color(skin.ground_ink));
        for p in peers {
            card(&mut ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&p.name).size(12.0).color(skin.oled));
                    ui.label(RichText::new(peer_address(p)).size(11.0).color(skin.ink));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Use", "Use this address", skin).clicked() {
                            st.address = peer_address(p);
                        }
                    });
                });
            });
        }
    }

    if !st.pairings.is_empty() {
        ui.label(RichText::new("WAITING FOR APPROVAL").size(10.0).color(skin.ground_ink));
        for p in &st.pairings {
            card(&mut ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&p.address).size(12.0).color(skin.oled));
                        ui.label(RichText::new(&p.fingerprint).size(12.0).monospace().color(skin.ground_ink));
                        ui.label(RichText::new(state_word(p.state)).size(10.0).color(skin.ink));
                        ui.label(
                            RichText::new("must match THIS ENGINE on the other machine").size(10.0).color(skin.ink),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Deny", "Deny pairing", skin).clicked() {
                            actions.push(Action::Send(Command::DenyPairing { address: p.address.clone() }));
                        }
                        // Only a key the handshake has proved can be approved,
                        // and only once until the engine answers.
                        if p.state == PairingState::Asking
                            && st.busy.is_none()
                            && paint::pill_labeled(ui, "Approve", "Approve pairing", skin).clicked()
                        {
                            st.busy = Some(p.peer);
                            actions.push(Action::Send(Command::ApprovePairing {
                                address: p.address.clone(),
                                peer: p.peer,
                            }));
                        }
                    });
                });
            });
        }
    }

    if !st.paired.is_empty() {
        ui.label(RichText::new("PAIRED").size(10.0).color(skin.ground_ink));
        for p in &st.paired {
            card(&mut ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&p.fingerprint).size(12.0).monospace().color(skin.oled));
                    ui.label(RichText::new(&p.address).size(10.0).color(skin.ink));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Unpair", "Unpair", skin).clicked() {
                            actions.push(Action::Send(Command::Unpair { peer: p.peer }));
                        }
                    });
                });
            });
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_engines_address_is_phrased_for_what_it_can_do() {
        assert_eq!(net_label("127.0.0.1:6990"), "127.0.0.1:6990 (this machine only)");
        assert!(net_label("0.0.0.0:6990").contains("LAN address"), "not an address to type");
        assert_eq!(net_label("192.168.1.20:6990"), "192.168.1.20:6990");
        assert_eq!(net_label("[::1]:6990"), "[::1]:6990 (this machine only)");
        assert_eq!(net_label("not an address"), "not an address");
    }

    #[test]
    fn a_discovered_peer_becomes_an_address_to_type() {
        let peer = |address: &str, port| Peer { name: "Lilith".into(), address: address.into(), port };
        assert_eq!(peer_address(&peer("192.168.1.20", 6990)), "192.168.1.20:6990");
        assert_eq!(peer_address(&peer("::1", 6990)), "[::1]:6990", "IPv6 keeps its brackets");
        assert_eq!(peer_address(&peer("lilith.local", 6990)), "lilith.local:6990");
    }

    #[test]
    fn replies_fill_the_lists_and_clear_the_engine_error() {
        let mut st = ScreenState { outstanding: 3, error: Some("network audio is off".into()), ..Default::default() };
        st.reply(Response::Pairings(Vec::new()));
        assert_eq!(st.outstanding, 2);
        assert!(st.error.is_some(), "only a good identity clears it");
        st.reply(Response::Identity(IdentityInfo { public: [1; 32], fingerprint: "aaaa bbbb".into(), net: None }));
        assert_eq!(st.outstanding, 1);
        assert_eq!(st.error, None);
        assert_eq!(st.identity.unwrap().fingerprint, "aaaa bbbb");
    }
}
