//! The Pairing screen: this engine's own fingerprint (what the other machine
//! shows), the pairings waiting for a person, and the peers already paired.
//!
//! The lists change from the other machine, so the screen asks the engine
//! again once a second while it is open (see `ConfluenceApp::pairing_screen`).

use std::time::Instant;

use confluence_api::{Command, IdentityInfo, PairedInfo, PairingInfo, PairingState, Response};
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
    /// The engine's last refusal, until something succeeds.
    pub error: Option<String>,
}

impl ScreenState {
    /// Takes one reply from the engine.
    pub fn reply(&mut self, response: Response) {
        match response {
            Response::Identity(i) => self.identity = Some(i),
            Response::Pairings(p) => self.pairings = p,
            Response::Paired(p) => self.paired = p,
            Response::Error(e) => self.error = Some(e),
            Response::Ok => self.error = None,
            _ => {}
        }
    }
}

/// The first bytes of a key, as everything else on the desk shows them.
fn short(key: &[u8; 32]) -> String {
    key[..4].iter().map(|b| format!("{b:02x}")).collect()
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

pub fn show(ui: &mut egui::Ui, skin: &GearSkin, st: &mut ScreenState) -> Vec<Action> {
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
                        "reachable at {}   key {}",
                        id.net.as_deref().unwrap_or("network audio off"),
                        short(&id.public)
                    ))
                    .size(11.0)
                    .color(skin.ink),
                );
                ui.label(
                    RichText::new("compare this line with the same line on the other machine")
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

    if !st.pairings.is_empty() {
        ui.label(RichText::new("WAITING FOR APPROVAL").size(10.0).color(skin.ground_ink));
        for p in &st.pairings {
            card(&mut ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&p.address).size(12.0).color(skin.oled));
                        ui.label(RichText::new(&p.fingerprint).size(12.0).monospace().color(skin.ground_ink));
                        ui.label(RichText::new(state_word(p.state)).size(10.0).color(skin.ink));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Deny", "Deny pairing", skin).clicked() {
                            actions.push(Action::Send(Command::DenyPairing { address: p.address.clone() }));
                        }
                        if paint::pill_labeled(ui, "Approve", "Approve pairing", skin).clicked() {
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
                    ui.label(RichText::new(format!("{}  {}", short(&p.peer), p.address)).size(12.0).color(skin.oled));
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
