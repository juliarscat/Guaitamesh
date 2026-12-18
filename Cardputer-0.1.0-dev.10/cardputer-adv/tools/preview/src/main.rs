//! Genera fitxers PBM (240×135, 1 bit) de les pantalles del GuaitaMesh del
//! Cardputer ADV amb el mateix codi de dibuix del firmware i dades d'exemple.
//! Ús: cargo run -- DIRECTORI_DE_SORTIDA

mod thinknode_m5_panel {
    pub const WIDTH: usize = 240;
    pub const HEIGHT: usize = 135;
}
#[path = "../../../../src/bin/thinknode_m5_graphics/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_graphics;
#[path = "../../../../src/battery.rs"]
#[allow(dead_code)]
mod battery;
#[path = "../../../../src/record_store.rs"]
#[allow(dead_code)]
mod record_store;
#[path = "../../../../src/mailbox.rs"]
#[allow(dead_code)]
mod mailbox;
#[path = "../../../../src/clock.rs"]
#[allow(dead_code)]
mod clock;
#[path = "../../../src/ui.rs"]
#[allow(dead_code)]
mod ui;

use battery::Battery;
use mailbox::{Delivery, Direction, Message, Network, Protection, TimeSource};
use thinknode_m5_graphics::GpsView;

fn message(direction: Direction, delivery: Delivery, protection: Protection, flags: u8, peer: u32, channel: u8,
           minutes_ago: u32, text: &str) -> Message {
    Message {
        network: Network::Meshtastic, direction, flags, protection, delivery, id: minutes_ago, peer, channel,
        hops: (direction == Direction::Received).then_some(2), rssi: (direction == Direction::Received).then_some(-104),
        snr: (direction == Direction::Received).then_some(-6), time_source: TimeSource::Gps,
        timestamp: 1_797_197_400 - minutes_ago * 60, text: text.into(),
    }
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let status = ui::Status {
        network: Network::Meshtastic, ble: ui::Ble::Connected, pin: 0,
        battery: Battery::Discharging { mv: 4_144, percent: 95 },
        gps: ui::GpsInfo { enabled: true, view: Some(GpsView::Fix), position: Some((414_149_383, 21_702_417, 12, 7)),
                           update_secs: 600, smart_m: Some(100) },
        time: Some((1_797_197_400, TimeSource::Gps)), unread: 2, messages: 5, peers: 6,
        radio: "869,618 MHz · SF7 · 62.5 kHz · CR4/5".into(), tx_dbm: 14, duty_used_ms: 4_200, duty_budget_ms: 360_000,
        channels: vec![(0, "SFNarrow".into()), (1, "Barcelona".into())], version: env!("GUAITAMESH_VERSION"), uptime_s: 3_725,
        boots: 9, heap_internal: 137_000, psram: 0, storage_kb: (8, 1_984), rx_frames: 31,
        fingerprint: Some([0x6c, 0xe0, 0x6f, 0xab]), buzzer: true, mode: ui::Mode::Normal, usb: None, light: ui::Light::Temporary,
    };
    let peers = vec![
        ui::Peer { id: 0xa1b2_c3d4, name: "Refugi Renclusa".into(), short: "RENC".into(), last_heard: Some(1_797_197_220),
                   hops: Some(2), snr: Some(-7), favourite: true, kind: "Meshtastic".into(), can_direct: true,
                   security: "clau PKI coneguda".into() },
        ui::Peer { id: 0x0bad_cafe, name: "Collserola".into(), short: "COLL".into(), last_heard: Some(1_797_190_000),
                   hops: Some(3), snr: Some(-12), favourite: false, kind: "Meshtastic".into(), can_direct: true,
                   security: "clau PKI coneguda".into() },
        ui::Peer { id: 0x1234_5678, name: "!12345678".into(), short: "Node".into(), last_heard: None, hops: None,
                   snr: None, favourite: false, kind: "Meshtastic".into(), can_direct: false,
                   security: "sense clau PKI".into() },
    ];
    let inbox = vec![
        message(Direction::Received, Delivery::None, Protection::EndToEnd, 0, 0xa1b2_c3d4, 0xff, 3,
                "Ja som al refugi de la Renclusa. Demà a les 7 sortim cap a l'Aneto; la previsió diu que farà bo. Tot bé per aquí!"),
        message(Direction::Received, Delivery::None, Protection::PublicKey, 0, 0x0bad_cafe, 0, 18, "Algú escolta a Collserola?"),
        message(Direction::Sent, Delivery::Relayed, Protection::PublicKey, mailbox::FLAG_READ, u32::MAX, 0, 20, "Escrit des del Cardputer!"),
        message(Direction::Sent, Delivery::Acknowledged, Protection::EndToEnd, mailbox::FLAG_READ, 0xa1b2_c3d4, 0xff, 25, "Estic de camí."),
        message(Direction::Received, Delivery::None, Protection::ChannelKey, mailbox::FLAG_READ, 0x1234_5678, 1, 70, "Sopar a les 9 a cal avi."),
        message(Direction::Sent, Delivery::Transmitted, Protection::PublicKey, mailbox::FLAG_READ, u32::MAX, 0, 95, "Bon dia!"),
        message(Direction::Sent, Delivery::Expired, Protection::EndToEnd, mailbox::FLAG_READ, 0x0bad_cafe, 0xff, 120,
                "Arribo tard, no m'espereu."),
    ];
    for (name, frame) in ui::catalog(&status, inbox, peers) {
        // PBM: 1 = negre. El firmware fa servir 0 = negre (com el panell).
        let mut pbm = format!("P4\n{} {}\n", thinknode_m5_panel::WIDTH, thinknode_m5_panel::HEIGHT).into_bytes();
        pbm.extend(frame.iter().map(|byte| !byte));
        std::fs::write(format!("{out}/{name}.pbm"), pbm).unwrap();
        println!("{name}");
    }
}
