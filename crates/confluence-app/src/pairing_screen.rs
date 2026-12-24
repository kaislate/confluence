//! The Pairing screen: this engine's own fingerprint (what the other machine
//! shows), the pairings waiting for a person, and the peers already paired.
//!
//! The lists change from the other machine, so the screen asks the engine
//! again once a second while it is open (see `ConfluenceApp::pairing_screen`).

use std::time::{Duration, Instant};

use confluence_api::{Command, FoundPeer, IdentityInfo, PairedInfo, PairingInfo, PairingState, Peer, Response};
use eframe::egui::{self, Align2, Color32, RichText, Sense, Vec2, WidgetInfo, WidgetType};

use crate::gear::desk;
use crate::gear::skins::{GearSkin, GREEN};
use crate::gear::{lit, motion, paint};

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
    /// Engines found on the LAN, with the fingerprints they announce.
    pub found: Vec<FoundPeer>,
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
            Response::FoundPeers(p) => self.found = p,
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

/// The most a column takes: its cards are all this wide, so it reads as a
/// strip of modules rather than ragged boxes.
pub const COLUMN_W: f32 = 680.0;
/// How wide the screen is before the other engines get a column of their own.
const TWO_COLUMNS: f32 = 940.0;
/// Body and caption sizes. Captions are the smallest text on the screen.
const BODY: f32 = 13.0;
const CAPTION: f32 = 11.5;

/// A raised card on the screen's ground, the column's full width.
fn card<R>(ui: &mut egui::Ui, skin: &GearSkin, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let under = ui.painter().add(egui::Shape::Noop);
    let id = ui.next_auto_id().with("card");
    // The plate goes under what is on it: it has the size of the last frame.
    let at = ui.cursor().min;
    let size = ui.ctx().data(|d| d.get_temp::<Vec2>(id));
    if let (Some(size), true) = (size, lit::on(ui.ctx())) {
        let r = egui::Rect::from_min_size(at, size);
        paint::panel_lifted(ui.painter(), r, skin, None, 0.2, 12);
    }
    let inner = egui::Frame::NONE.inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui)
    });
    let r = inner.response.rect;
    if size != Some(r.size()) {
        ui.ctx().data_mut(|d| d.insert_temp(id, r.size()));
        ui.ctx().request_repaint();
    }
    if !lit::on(ui.ctx()) {
        let edge = egui::Stroke::new(1.0, Color32::from_black_alpha(if skin.light() { 40 } else { 110 }));
        let plate = egui::epaint::RectShape::new(r, 14.0, skin.bed, edge, egui::StrokeKind::Inside);
        ui.painter().set(under, plate);
    }
    inner.inner
}

/// Primary text on a card.
fn body(skin: &GearSkin, text: impl Into<String>) -> RichText {
    RichText::new(text).size(BODY).color(skin.ground_ink)
}

/// Secondary text on a card: quieter, never under the contrast floor.
fn caption(skin: &GearSkin, text: impl Into<String>) -> RichText {
    RichText::new(text).size(CAPTION).color(skin.text(skin.ground_ink, 0.62))
}

/// A fingerprint on an OLED, the one thing on this screen that is read
/// aloud. Announced as the fingerprint itself.
fn fingerprint(ui: &mut egui::Ui, skin: &GearSkin, text: &str, size: f32) {
    let w = ui.available_width().min(text.chars().count() as f32 * size * 0.42 + 28.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, size + 14.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    paint::oled_line(ui.painter(), r.shrink(3.0), skin, text, size, skin.oled);
}

/// A heading between groups of cards.
fn group(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    desk::section(ui, title);
}

pub fn show(ui: &mut egui::Ui, skin: &GearSkin, st: &mut ScreenState, peers: &[Peer]) -> Vec<Action> {
    let mut actions = Vec::new();
    let full = ui.max_rect();
    paint::ground(ui.painter(), full, skin);
    let inner = full.shrink2(Vec2::new(28.0, 20.0));
    // With room for two columns, the other engines have the second.
    let two = inner.width() >= TWO_COLUMNS;
    let column_w = if two { (inner.width() - 24.0) / 2.0 } else { inner.width() }.min(COLUMN_W);
    let column = egui::Rect::from_min_size(inner.min, Vec2::new(column_w, inner.height()));
    let beside = two.then(|| column.translate(Vec2::new(column_w + 24.0, 0.0)));
    let nobody = peers.is_empty() && st.pairings.is_empty() && st.paired.is_empty();
    let mut beside = beside.map(|r| {
        let b = egui::UiBuilder::new().id_salt("pairing-others").max_rect(r);
        ui.new_child(b.layout(egui::Layout::top_down(egui::Align::Min)))
    });
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(column).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt("pairing-scroll").auto_shrink([false, false]).show(&mut ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
        ui.set_width(ui.available_width());
        let (title, heading) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
        heading.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, "Pairing"));
        paint::etched_text(
            ui.painter(),
            title.left_center(),
            Align2::LEFT_CENTER,
            "PAIRING",
            skin,
            skin.ground_ink,
            13.0,
            true,
            0.22,
            0.9,
        );

        card(ui, skin, |ui| {
            desk::section(ui, "This engine");
            match &st.identity {
                Some(id) => {
                    fingerprint(ui, skin, &id.fingerprint, paint::OLED_L);
                    ui.label(body(
                        skin,
                        format!(
                            "Reachable at {}",
                            id.net.as_deref().map(net_label).unwrap_or_else(|| "network audio off".into())
                        ),
                    ));
                    ui.label(caption(skin, "Read this out to the other machine: it must appear there, unchanged."));
                }
                None => {
                    ui.label(caption(skin, "Asking the engine\u{2026}"));
                }
            }
        });

        card(ui, skin, |ui| {
            desk::section(ui, "Pair with an engine");
            ui.horizontal(|ui| {
                desk::field(ui, &mut st.address, "192.168.1.20:6990", 240.0);
                let address = st.address.trim().to_string();
                let ok = address.parse::<std::net::SocketAddr>().is_ok();
                let pressed = ui.add_enabled_ui(ok, |ui| paint::pill_labeled(ui, "Pair", "Start pairing", skin)).inner;
                if pressed.clicked() {
                    actions.push(Action::Send(Command::StartPairing { address }));
                }
            });
            ui.label(caption(skin, "The other engine's address, as it shows it."));
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).size(CAPTION).color(ui.visuals().error_fg_color));
            }
        });

        card(ui, skin, |ui| {
            desk::section(ui, "Receive a pairing");
            ui.horizontal(|ui| {
                if paint::pill_labeled(ui, "Open for 2 minutes", "Open pairing for two minutes", skin).clicked() {
                    st.window_until = Some(Instant::now() + Duration::from_secs(120));
                    actions.push(Action::Send(Command::OpenPairingWindow { seconds: 120 }));
                }
                match st.window_until.filter(|t| *t > Instant::now()) {
                    Some(t) => {
                        let (led, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint::led(ui.painter(), led.center(), skin, GREEN, true);
                        ui.label(body(skin, format!("Open for {} s", (t - Instant::now()).as_secs())));
                    }
                    None => {
                        ui.label(caption(skin, "Closed: other engines' requests are ignored."));
                    }
                }
            });
            ui.label(caption(skin, "A pairing is only started while you are here to approve it."));
        });

        if !two {
            others(ui, skin, st, peers, &mut actions);
        }
    });
    if let Some(ui) = &mut beside {
        egui::ScrollArea::vertical().id_salt("pairing-others-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
            ui.set_opacity(motion::opening(ui.ctx(), egui::Id::new("pairing-others"), 0.5));
            network(ui, skin, st, peers, nobody);
            others(ui, skin, st, peers, &mut actions);
        });
    }
    actions
}

/// The network as a scene, and how many engines are on it.
fn network(ui: &mut egui::Ui, skin: &GearSkin, st: &ScreenState, peers: &[Peer], nobody: bool) {
    card(ui, skin, |ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 172.0), Sense::hover());
        let colour = crate::bays::Bay::Network.color();
        crate::picture::window(ui.painter(), r, 10.0, "device-net", colour, if nobody { 0.35 } else { 1.0 });
        ui.add_space(2.0);
        let text = if nobody {
            "No other engine yet: those on this network with network audio on appear here.".to_string()
        } else {
            let n = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
            let found = n(peers.len(), "engine found", "engines found");
            format!("{found} \u{b7} {} waiting \u{b7} {} paired", st.pairings.len(), st.paired.len())
        };
        ui.label(caption(skin, text));
    });
}

/// The engines found, those waiting for approval and those paired.
fn others(ui: &mut egui::Ui, skin: &GearSkin, st: &mut ScreenState, peers: &[Peer], actions: &mut Vec<Action>) {
    if !peers.is_empty() {
        group(ui, "Found on the network");
        for p in peers {
            let announced = st.found.iter().find(|f| (&f.peer.address, f.peer.port) == (&p.address, p.port));
            let announced = announced.map(|f| f.fingerprint.clone());
            card(ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 90.0);
                        ui.horizontal(|ui| {
                            ui.label(body(skin, &p.name).strong());
                            ui.label(caption(skin, peer_address(p)));
                        });
                        if let Some(f) = &announced {
                            ui.label(caption(skin, format!("Says its fingerprint is {f}: check it when you pair")));
                        }
                    });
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
        group(ui, "Waiting for approval");
        for p in &st.pairings {
            card(ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 170.0);
                        ui.label(body(skin, &p.address).strong());
                        fingerprint(ui, skin, &p.fingerprint, paint::OLED_S);
                        ui.label(caption(
                            skin,
                            format!("{} \u{b7} must match THIS ENGINE on the other machine", state_word(p.state)),
                        ));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Deny", "Deny pairing", skin).clicked() {
                            actions.push(Action::Send(Command::DenyPairing { address: p.address.clone() }));
                        }
                        // Only a key the handshake has proved can be approved,
                        // and only once until the engine answers.
                        if p.state == PairingState::Asking
                            && st.busy.is_none()
                            && paint::pill_lit(ui, "Approve", "Approve pairing", true, skin).clicked()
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
        group(ui, "Paired");
        for p in &st.paired {
            card(ui, skin, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 90.0);
                        fingerprint(ui, skin, &p.fingerprint, paint::OLED_S);
                        ui.label(caption(skin, &p.address));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if paint::pill_labeled(ui, "Unpair", "Unpair", skin).clicked() {
                            actions.push(Action::Send(Command::Unpair { peer: p.peer }));
                        }
                    });
                });
            });
        }
    }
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

    #[test]
    fn a_found_engine_shows_the_fingerprint_it_announces() {
        use egui_kittest::kittest::Queryable;
        let skin = GearSkin::preset(crate::gear::skins::Finish::Graphite);
        let peer = Peer { name: "Lilith".into(), address: "192.168.1.20".into(), port: 6990 };
        let mut st = ScreenState::default();
        st.reply(Response::FoundPeers(vec![FoundPeer { peer: peer.clone(), fingerprint: "1111 2222".into() }]));
        let mut h = egui_kittest::Harness::builder().with_size([900.0, 900.0]).build_ui_state(
            |ui, st: &mut ScreenState| {
                show(ui, &skin, st, std::slice::from_ref(&peer));
            },
            st,
        );
        h.run();
        assert!(h.query_by_label_contains("1111 2222").is_some());
        h.get_by_label("Use this address").click();
        h.run();
        assert_eq!(h.state().address, "192.168.1.20:6990");
    }

    fn screen_actions(st: ScreenState, setup: impl Fn(&mut egui_kittest::Harness<'_, ScreenState>)) -> Vec<Action> {
        use std::cell::RefCell;
        let skin = GearSkin::preset(crate::gear::skins::Finish::Graphite);
        let out = RefCell::new(Vec::new());
        {
            let mut h = egui_kittest::Harness::builder().with_size([900.0, 900.0]).build_ui_state(
                |ui, st: &mut ScreenState| {
                    out.borrow_mut().extend(show(ui, &skin, st, &[]));
                },
                st,
            );
            h.run();
            setup(&mut h);
            h.run();
        }
        out.into_inner()
    }

    fn sample() -> ScreenState {
        ScreenState {
            identity: Some(IdentityInfo { public: [1; 32], fingerprint: "aaaa bbbb cccc dddd".into(), net: None }),
            pairings: vec![PairingInfo {
                address: "192.168.1.20:6990".into(),
                peer: [2; 32],
                fingerprint: "1111 2222 3333 4444".into(),
                state: PairingState::Asking,
            }],
            paired: vec![PairedInfo {
                peer: [3; 32],
                fingerprint: "5555 6666 7777 8888".into(),
                address: "10.0.0.2:6990".into(),
            }],
            ..Default::default()
        }
    }

    /// Every fingerprint is on the page under its own text, the cards share
    /// one column, and the approval is the one lit control.
    #[test]
    fn fingerprints_are_announced_and_the_cards_share_a_column() {
        use egui_kittest::kittest::Queryable;
        let actions = screen_actions(sample(), |h| {
            for fp in ["aaaa bbbb cccc dddd", "1111 2222 3333 4444", "5555 6666 7777 8888"] {
                assert!(h.query_by_label(fp).is_some(), "{fp}");
            }
            for title in ["Pairing", "This engine", "Pair with an engine", "Receive a pairing", "Paired"] {
                assert!(h.query_by_label(title).is_some(), "{title}");
            }
            let own = h.get_by_label("This engine").rect();
            for card in ["Pair with an engine", "Receive a pairing"] {
                let other = h.get_by_label(card).rect();
                assert_eq!((own.left(), own.right()), (other.left(), other.right()), "{card}");
            }
            let group = h.get_by_label("Paired").rect();
            assert!(group.left() < own.left() && group.right() > own.right(), "{group:?} holds {own:?}");
            assert!(h.get_by_label("Unpair").rect().right() <= 28.0 + COLUMN_W + 0.5, "inside the column");
            h.get_by_label("Approve pairing").click();
        });
        assert_eq!(
            actions,
            [Action::Send(Command::ApprovePairing { address: "192.168.1.20:6990".into(), peer: [2; 32] })]
        );
    }

    #[test]
    fn a_handshake_not_yet_proved_cannot_be_approved() {
        use egui_kittest::kittest::Queryable;
        let mut st = sample();
        st.pairings[0].state = PairingState::Handshaking;
        screen_actions(st, |h| {
            assert!(h.query_by_label("Approve pairing").is_none());
            assert!(h.query_by_label("Deny pairing").is_some());
        });
    }
}
