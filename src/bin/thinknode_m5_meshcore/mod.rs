mod config;

use config::{KEY, NAME, OUT_PATH, OUT_PATH_LEN, LASTMOD};
use esp_idf_svc::nvs::EspDefaultNvs;
use guaitamesh_meshcore_wire::{
    channel, companion,
    direct::{self, Datagram, ACK_LEN, OUT_PATH_UNKNOWN, ROUTE_DIRECT, ROUTE_FLOOD},
    sign_advert, Frame, MAX_ADVERT_FRAME,
};
use crate::thinknode_m5_store as store;
use std::sync::Mutex;
use std::time::Instant;

pub type RadioFrame = heapless::Vec<u8, 256>;
type Push = heapless::Vec<u8, 40>;
const TX_SLOTS: usize = 6;

enum Waiting {
    Channel { index: u8, timestamp: u32, snr: i8, path: u8, text: heapless::String<160>, id: u32 },
    Direct { prefix: [u8; 6], path_len: u8, txt_type: u8, timestamp: u32, snr: i8, text: heapless::String<160>, id: u32, peer: u32 },
}

impl Waiting {
    fn app_key(&self) -> (store::Network, store::Direction, u32, u32) {
        match self {
            Waiting::Channel { id, .. } => (store::Network::MeshCore, store::Direction::Received, u32::MAX, *id),
            Waiting::Direct { id, peer, .. } => (store::Network::MeshCore, store::Direction::Received, *peer, *id),
        }
    }
}

pub struct Companion {
    seed: [u8; 32],
    public: [u8; 32],
    nvs: EspDefaultNvs,
    config: config::Config,
    contact_sync: Option<(usize, u32)>,
    name: heapless::String<31>,
    clock: (u32, Instant),
    version: u8,
    started: bool,
    waiting: heapless::Deque<Waiting, 8>,
    recent: heapless::Deque<(u32, u32), 16>,
    tx: heapless::Deque<RadioFrame, TX_SLOTS>,
    expected_acks: heapless::Deque<([u8; 4], Instant), 8>,
    /// ACK esperat → destinatari (prefix de clau), per actualitzar la bústia.
    sent_texts: heapless::Deque<([u8; 4], u32), 8>,
    pushes: heapless::Deque<Push, 8>,
    reboot: bool,
    loc_policy: u8,
    manual_location: Option<(i32, i32)>,
    /// Cal avisar l'app que queden missatges, quan la reserva de la bústia era plena.
    nudge: bool,
}

static ENGINE: Mutex<Option<Companion>> = Mutex::new(None);

pub fn init(mut nvs: EspDefaultNvs) -> Result<(), Box<dyn std::error::Error>> {
    let mut seed = [0; 32];
    let existing_identity = nvs.get_blob("seed-v1", &mut seed)?.is_some();
    let config = config::Config::load(&mut nvs, existing_identity)?;
    match nvs.get_blob("seed-v1", &mut seed)? {
        Some(stored) if stored.len() == 32 => {}
        Some(_) => return Err("identitat MeshCore desada amb longitud invàlida".into()),
        None => {
            // The BLE controller is running before this call, providing RF entropy.
            unsafe { esp_idf_sys::esp_fill_random(seed.as_mut_ptr().cast(), seed.len()) };
            nvs.set_blob("seed-v1", &seed)?;
        }
    }
    let mut name_buf = [0; 32];
    let name = nvs.get_str("label", &mut name_buf)?
        .and_then(valid_name)
        .unwrap_or_else(|| heapless::String::try_from(companion::DEVICE_NAME).unwrap());
    let epoch = env!("GUAITAMESH_TEST_EPOCH").parse()?;
    let loc_policy = nvs.get_u8("locpol-v1")?.filter(|policy| *policy <= 1).unwrap_or(0);
    let mut location = [0u8; 8];
    let manual_location = nvs.get_blob("latlon-v1", &mut location)?.filter(|bytes| bytes.len() == 8)
        .map(|bytes| (i32::from_le_bytes(bytes[..4].try_into().unwrap()), i32::from_le_bytes(bytes[4..].try_into().unwrap())));
    *ENGINE.lock().map_err(|_| "estat MeshCore inaccessible")? = Some(Companion {
        public: companion::public_identity(&seed),
        config,
        contact_sync: None,
        nvs,
        name,
        seed,
        clock: (epoch, Instant::now()),
        version: 0,
        started: false,
        waiting: heapless::Deque::new(),
        recent: heapless::Deque::new(),
        tx: heapless::Deque::new(),
        expected_acks: heapless::Deque::new(),
        sent_texts: heapless::Deque::new(),
        pushes: heapless::Deque::new(),
        reboot: false,
        loc_policy,
        manual_location,
        nudge: false,
    });
    Ok(())
}

fn valid_name(name: &str) -> Option<heapless::String<31>> {
    if name.trim().is_empty() || name.contains(':') || name.chars().any(char::is_control) {
        return None;
    }
    heapless::String::try_from(name).ok()
}

fn airtime(len: usize) -> u32 {
    crate::thinknode_m5_airtime::airtime_ms(8, 62_500, 4, 16, len)
}

impl Companion {
    /// Anunci signat rebut per ràdio o importat per l'app (CMD_IMPORT_CONTACT).
    /// Retorna `None` si la signatura no és vàlida o és el nostre.
    fn ingest_advert(&mut self, frame: &Frame<'_>) -> Option<()> {
        let advert = frame.verify_advert().ok()??;
        if advert.public_key == self.public { return None; }
        let app_data = frame.payload.get(100..).unwrap_or(&[]);
        let location = app_data.first().filter(|flags| *flags & 0x10 != 0)
            .and_then(|_| app_data.get(1..9)).map(|bytes| bytes.try_into().unwrap());
        let name = advert.name.unwrap_or("");
        let now = self.now();
        let role = advert.role.unwrap_or(1);
        if let Some((is_new, evicted)) = self.config.observe_advert(&mut self.nvs, &advert.public_key, role, name,
                                                                     advert.timestamp, location, now) {
            if let Some(key) = evicted {
                let mut push = [0u8; 33];
                push[0] = 0x8f; // PUSH_CODE_CONTACT_DELETED: llista plena, s'ha esborrat el més antic.
                push[1..].copy_from_slice(&key);
                self.push(&push);
                log!("GuaitaMesh 2.1 | MeshCore: llista de contactes plena, s'esborra el més antic");
            }
            let mut push = [0u8; 33];
            push[0] = 0x80; // PUSH_CODE_ADVERT: the app refreshes the contact list.
            push[1..].copy_from_slice(&advert.public_key);
            self.push(&push);
            log!("GuaitaMesh 2.1 | MeshCore anunci {} | {name}", if is_new { "nou contacte" } else { "contacte actualitzat" });
        }
        Some(())
    }

    /// El canal Public de MeshCore té una clau publicada: no és privat.
    fn channel_protection(&self, index: u8) -> store::Protection {
        match self.config.channel(index) {
            Some(record) if record[32..48] == channel::PUBLIC_CHANNEL => store::Protection::PublicKey,
            Some(_) => store::Protection::ChannelKey,
            None => store::Protection::Unknown,
        }
    }

    /// Posició del GPS (milionèsimes de grau) o, si no n'hi ha, la desada des de l'app.
    fn location(&self) -> Option<(i32, i32)> {
        crate::thinknode_m5_gps::fix().map(|fix| (fix.lat_e7 / 10, fix.lon_e7 / 10)).or(self.manual_location)
    }

    fn now(&self) -> u32 {
        self.clock.0.saturating_add(self.clock.1.elapsed().as_secs().min(u32::MAX as u64) as u32)
    }

    fn push(&mut self, bytes: &[u8]) {
        if !self.started { return; }
        if self.pushes.is_full() { self.pushes.pop_front(); }
        if let Ok(frame) = Push::from_slice(bytes) {
            let _ = self.pushes.push_back(frame);
        }
    }

    fn queue_tx(&mut self, frame: &[u8]) -> bool {
        match RadioFrame::from_slice(frame) {
            Ok(frame) => self.tx.push_back(frame).is_ok(),
            Err(_) => false,
        }
    }

    fn command(&mut self, command: &[u8], out: &mut [u8]) -> usize {
        let reply: &[u8] = match command {
            [22, version, ..] => {
                self.version = *version;
                return companion::device_info(env!("CARGO_PKG_VERSION"), out);
            }
            [1, _, _, _, _, _, _, _, ..] => {
                self.started = true;
                let len = companion::self_info(&self.public, &self.name, self.config.frequency / 1000, self.config.tx_dbm,
                                            self.location(), self.loc_policy, out);
                if len > 0 {
                    let (sf, cr) = config::modulation(self.config.frequency);
                    out[56..58].copy_from_slice(&[sf, cr]);
                }
                // L'app, en veure 0x83, demana missatges fins que rep «no n'hi ha més».
                if self.backlog() { self.push(&[0x83]); }
                return len;
            }
            _ if !self.started => &[1, 4], // BAD_STATE.
            [4, since @ ..] if out.len() >= 5 => {
                let since = since.get(..4).map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
                let count = self.config.contacts.iter().filter(|record| newer(record, since)).count();
                self.contact_sync = Some((0, since));
                out[0] = 2;
                out[1..5].copy_from_slice(&(count as u32).to_le_bytes());
                return 5;
            }
            [5] if out.len() >= 5 => {
                out[0] = 9;
                out[1..5].copy_from_slice(&self.now().to_le_bytes());
                return 5;
            }
            [20, ..] => {
                // RESP_CODE_BATT_AND_STORAGE: mV mesurats (0 si no n'hi ha) i ús de la bústia.
                let mv = crate::thinknode_m5_power::battery().millivolts().unwrap_or(0);
                let (used, total) = store::storage_kb();
                let mut reply = [0u8; 11];
                reply[0] = 12;
                reply[1..3].copy_from_slice(&mv.to_le_bytes());
                reply[3..7].copy_from_slice(&used.to_le_bytes());
                reply[7..11].copy_from_slice(&total.to_le_bytes());
                return reply_into(&reply, out);
            }
            [6, a, b, c, d] => {
                self.clock = (u32::from_le_bytes([*a, *b, *c, *d]), Instant::now());
                // Hora comuna (bústia, Meshtastic) des de l'app MeshCore.
                crate::thinknode_m5_owner::set_epoch(self.clock.0);
                &[0]
            }
            [8, name @ ..] => {
                if let Some(name) = std::str::from_utf8(name).ok().and_then(valid_name) {
                    if name == self.name || self.nvs.set_str("label", &name).is_ok() {
                        self.name = name;
                        &[0]
                    } else {
                        &[1, 5]
                    }
                } else {
                    &[1, 6]
                }
            }
            [10] => {
                // 10 = RESP_CODE_NO_MORE_MSGS: l'app deixa de demanar.
                // Primer els de la bústia que no són a la cua de memòria (els més antics).
                if store::oldest_for_app(store::Network::MeshCore, Some(store::Direction::Received)).is_some() {
                    return self.serve_stored(out);
                }
                if let Some(message) = self.waiting.front() {
                    let len = match message {
                        Waiting::Channel { index, timestamp, snr, path, text, .. } =>
                            companion::incoming_text(self.version, *index, *timestamp, *snr, *path, text, out),
                        Waiting::Direct { prefix, path_len, txt_type, timestamp, snr, text, .. } =>
                            companion::incoming_direct(self.version, prefix, *path_len, *txt_type, *timestamp, *snr, text, out),
                    };
                    if len != 0 {
                        if let Some(item) = self.waiting.pop_front() {
                            let _ = store::commit_app(item.app_key());
                        }
                        self.note_more();
                        return len;
                    }
                }
                return self.serve_stored(out);
            }
            [12, dbm, ..] => return command_status(self.config.set_tx_power(&mut self.nvs, *dbm), out),
            [13, key @ ..] if key.len() == 32 => return command_status(self.config.reset_path(&mut self.nvs, key), out),
            [19, rest @ ..] if rest == b"reboot" => {
                self.reboot = true;
                &[0]
            }
            [31, index] => match self.config.channel(*index) {
                Some(channel) => return companion::channel_info(*index, channel, out),
                // Com l'oficial (BaseChatMesh::getChannel): una ranura dins de rang sense
                // canal respon CHANNEL_INFO de zeros; NOT_FOUND només fora de rang. Les apps
                // miren ranures amb nom buit per trobar-on crear un canal nou.
                None if (*index as usize) < companion::CHANNELS => {
                    return companion::channel_info(*index, &[0u8; 48], out);
                }
                None => &[1, 2],
            },
            [32, index, data @ ..] => {
                log!("GuaitaMesh P8 | MC SET_CHANNEL idx={} len={}", *index, data.len());
                return command_status(self.config.set_channel(&mut self.nvs, *index, data), out);
            }
            [9, ..] => {
                let now = self.now();
                return command_status(self.config.set_contact(&mut self.nvs, command, now), out);
            }
            [15, key @ ..] if key.len() == 32 => return command_status(self.config.remove(&mut self.nvs, key), out),
            [30, key @ ..] if key.len() == 32 => {
                if let Some(record) = self.config.contacts.iter().find(|record| &record[KEY] == key) {
                    if out.len() >= record.len() {
                        out[..record.len()].copy_from_slice(record);
                        return record.len();
                    }
                }
                &[1, 2]
            }
            [11, ..] => {
                let result = self.config.set_profile(&mut self.nvs, command);
                if result.is_ok() { self.tx.clear(); }
                return command_status(result, out);
            }
            [2, ..] => return self.send_direct(command, out),
            [3, ..] => {
                let mut bytes = [0; channel::MAX_GROUP_FRAME];
                let frame = companion::outgoing_text(command).and_then(|(index, timestamp, text)| {
                    let key = self.config.channel(index)?[32..].try_into().ok()?;
                    let length = channel::encode_text(key, timestamp, &self.name, text, &mut bytes).ok()?;
                    Some(length)
                });
                if let Some((index, timestamp, text)) = companion::outgoing_text(command) {
                    if frame.is_some() {
                        store::record(store::Message {
                            network: store::Network::MeshCore, direction: store::Direction::Sent,
                            flags: crate::mailbox::FLAG_READ, protection: self.channel_protection(index),
                            // Sense ACK als canals de MeshCore: només se sap que s'ha encuat.
                            delivery: store::Delivery::Pending, id: timestamp, peer: u32::MAX,
                            channel: index, hops: None, rssi: None, snr: None,
                            time_source: store::TimeSource::Sender, timestamp, text: text.into(),
                        });
                    }
                }
                match frame {
                    Some(length) if self.queue_tx(&bytes[..length]) => &[0],
                    Some(_) => &[1, 3], // TABLE_FULL: TX queue.
                    None => &[1, 6],
                }
            }
            [7, rest @ ..] => {
                let mut advert = [0; MAX_ADVERT_FRAME];
                let flood = rest.first() == Some(&1);
                let location = if self.loc_policy == 1 { self.location() } else { None };
                match sign_advert(&self.seed, self.now(), &self.name, flood, location, &mut advert) {
                    Ok(length) if self.queue_tx(&advert[..length]) => &[0],
                    Ok(_) => &[1, 3],
                    Err(_) => &[1, 6],
                }
            }
            [14, a, b, c, d, e, f, g, h, ..] => {
                let (lat, lon) = (i32::from_le_bytes([*a, *b, *c, *d]), i32::from_le_bytes([*e, *f, *g, *h]));
                if !(-90_000_000..=90_000_000).contains(&lat) || !(-180_000_000..=180_000_000).contains(&lon) {
                    &[1, 6]
                } else {
                    let mut blob = [0u8; 8];
                    blob[..4].copy_from_slice(&lat.to_le_bytes());
                    blob[4..].copy_from_slice(&lon.to_le_bytes());
                    if self.nvs.set_blob("latlon-v1", &blob).is_ok() {
                        self.manual_location = Some((lat, lon));
                        &[0]
                    } else {
                        &[1, 5]
                    }
                }
            }
            [38, rest @ ..] => {
                // manual_add_contacts, telemetry modes, advert_loc_policy, multi_acks.
                if let Some(policy) = rest.get(2).copied().filter(|policy| *policy <= 1) {
                    if policy != self.loc_policy && self.nvs.set_u8("locpol-v1", policy).is_err() {
                        return reply_into(&[1, 5], out);
                    }
                    self.loc_policy = policy;
                }
                &[0]
            }
            [40, ..] => {
                let value: &[u8] = if crate::thinknode_m5_gps::enabled() { b"\x15gps:1" } else { b"\x15gps:0" };
                return reply_into(value, out); // RESP_CODE_CUSTOM_VARS.
            }
            [41, var @ ..] => match var {
                b"gps:1" => { crate::thinknode_m5_gps::set_enabled(true); &[0] }
                b"gps:0" => { crate::thinknode_m5_gps::set_enabled(false); &[0] }
                // Com l'oficial: interval de lectura del GPS en segons (0–86400).
                // És el mateix GPS que fa servir Meshtastic.
                _ if var.starts_with(b"gps_interval:") => {
                    match core::str::from_utf8(&var[13..]).ok().and_then(|text| text.trim().parse::<u32>().ok()) {
                        Some(secs) => { crate::thinknode_m5_gps::set_update_secs(secs.min(86_400)); &[0] }
                        None => &[1, 6],
                    }
                }
                _ => &[1, 6],
            },
            [17, rest @ ..] if rest.len() < 32 => {
                // CMD_EXPORT_CONTACT sense clau: el nostre anunci signat (mode flood).
                let mut advert = [0; MAX_ADVERT_FRAME];
                let location = if self.loc_policy == 1 { self.location() } else { None };
                return match sign_advert(&self.seed, self.now(), &self.name, true, location, &mut advert) {
                    Ok(length) if out.len() > length => {
                        out[0] = 11; // RESP_CODE_EXPORT_CONTACT.
                        out[1..=length].copy_from_slice(&advert[..length]);
                        length + 1
                    }
                    _ => reply_into(&[1, 3], out),
                };
            }
            // Contacte concret: GuaitaMesh no desa l'anunci original de cada contacte.
            [17, ..] => &[1, 2],
            [18, packet @ ..] if packet.len() > 2 + 32 + 64 => {
                // CMD_IMPORT_CONTACT: l'anunci s'accepta només si la signatura Ed25519 és vàlida.
                match Frame::parse(packet).ok().filter(|frame| frame.kind == 4) {
                    Some(frame) if self.ingest_advert(&frame).is_some() => &[0],
                    _ => &[1, 6],
                }
            }
            // Clau privada: desactivat, com l'oficial sense ENABLE_PRIVATE_KEY_EXPORT/IMPORT.
            [23, ..] | [24, ..] => &[15],
            // Sense sessions amb sales ni repetidors.
            [28, ..] => &[1, 2],
            [29, ..] => &[0],
            // No es desa el camí de cada anunci.
            [42, ..] => &[1, 2],
            [56, 0, ..] => {
                // STATS_TYPE_CORE: mV, temps en marxa, errors, cua d'emissió.
                let mut reply = [0u8; 11];
                reply[0] = 24;
                reply[1] = 0;
                let mv = crate::thinknode_m5_power::battery().millivolts().unwrap_or(0);
                reply[2..4].copy_from_slice(&mv.to_le_bytes());
                reply[4..8].copy_from_slice(&crate::thinknode_m5_power::uptime_secs().to_le_bytes());
                reply[8..10].copy_from_slice(&0u16.to_le_bytes());
                reply[10] = self.tx.len() as u8;
                return reply_into(&reply, out);
            }
            // Ràdio (soroll de fons) i paquets: no es mesuren; error en lloc de valors inventats.
            [56, ..] => &[1, 6],
            _ => &[1, 1], // UNSUPPORTED_CMD.
        };
        reply_into(reply, out)
    }

    fn send_direct(&mut self, command: &[u8], out: &mut [u8]) -> usize {
        let Some((txt_type, attempt, timestamp, prefix, text)) = companion::outgoing_direct(command) else {
            return reply_into(&[1, 6], out);
        };
        if txt_type != 0 { return reply_into(&[1, 1], out); }
        let Some(record) = self.config.contacts.iter().find(|record| record[KEY.start..KEY.start + 6] == prefix) else {
            return reply_into(&[1, 2], out); // NOT_FOUND.
        };
        let key: [u8; 32] = record[KEY].try_into().unwrap();
        let path_len = record[OUT_PATH_LEN];
        let (route, path_len, path) = match direct::path_bytes(path_len) {
            Some(bytes) if path_len != OUT_PATH_UNKNOWN => (ROUTE_DIRECT, path_len, &record[OUT_PATH.start..OUT_PATH.start + bytes]),
            _ => (ROUTE_FLOOD, 0, &[][..]),
        };
        let hops = usize::from(path_len & 63) as u32;
        let mut frame = [0u8; direct::MAX_FRAME];
        let Ok(sent) = direct::encode_text(&self.seed, &key, timestamp, attempt, text, route, path_len, path, &mut frame) else {
            return reply_into(&[1, 6], out);
        };
        if !self.queue_tx(&frame[..sent.len]) {
            return reply_into(&[1, 3], out);
        }
        if self.expected_acks.is_full() { self.expected_acks.pop_front(); }
        let _ = self.expected_acks.push_back((sent.expected_ack, Instant::now()));
        let peer = u32::from_le_bytes(key[..4].try_into().unwrap());
        if self.sent_texts.is_full() { self.sent_texts.pop_front(); }
        let _ = self.sent_texts.push_back((sent.expected_ack, peer));
        if attempt == 0 {
            store::record(store::Message {
                network: store::Network::MeshCore, direction: store::Direction::Sent,
                flags: crate::mailbox::FLAG_READ, protection: store::Protection::EndToEnd,
                delivery: store::Delivery::Pending, id: u32::from_le_bytes(sent.expected_ack), peer,
                channel: 0xff, hops: None, rssi: None, snr: None,
                time_source: store::TimeSource::Sender, timestamp, text: text.into(),
            });
        }
        let air = airtime(sent.len);
        let timeout = if route == ROUTE_FLOOD { 500 + 16 * air } else { 500 + (air * 6 + 250) * (hops + 1) };
        log!("GuaitaMesh P8 | MeshCore directe a la cua | {}", if route == ROUTE_FLOOD { "inundació" } else { "camí desat" });
        companion::sent(route == ROUTE_FLOOD, &sent.expected_ack, timeout, out)
    }

    fn confirm_ack(&mut self, ack: &[u8]) -> bool {
        let Some(ack) = ack.get(..4) else { return false };
        let Some(index) = self.expected_acks.iter().position(|(expected, _)| expected[..] == *ack) else { return false };
        let mut kept = heapless::Deque::<([u8; 4], Instant), 8>::new();
        let mut confirmed = None;
        for (position, entry) in self.expected_acks.iter().enumerate() {
            if position == index { confirmed = Some(*entry); } else { let _ = kept.push_back(*entry); }
        }
        self.expected_acks = kept;
        let Some((ack, sent)) = confirmed else { return false };
        if let Some((_, peer)) = self.sent_texts.iter().find(|(expected, _)| *expected == ack) {
            store::delivery((store::Network::MeshCore, store::Direction::Sent, *peer, u32::from_le_bytes(ack)),
                            store::Delivery::Acknowledged);
        }
        let mut frame = [0u8; 9];
        frame[0] = 0x82; // PUSH_CODE_SEND_CONFIRMED.
        frame[1..5].copy_from_slice(&ack);
        frame[5..9].copy_from_slice(&(sent.elapsed().as_millis() as u32).to_le_bytes());
        self.push(&frame);
        log!("GuaitaMesh P8 | MeshCore ACK rebut");
        true
    }

    /// Datagrama adreçat a aquest node: prova el secret de cada contacte amb
    /// el mateix hash d'origen fins que el MAC és vàlid.
    fn receive_datagram(&mut self, frame: &Frame<'_>, snr: i8) -> Option<bool> {
        let (dest, src) = direct::addresses(frame)?;
        if dest != self.public[0] { return None; }
        let candidates: heapless::Vec<usize, { companion::CONTACTS }> = self.config.contacts.iter().enumerate()
            .filter(|(_, record)| record[KEY.start] == src).map(|(index, _)| index).collect();
        for index in candidates {
            let key: [u8; 32] = self.config.contacts[index][KEY].try_into().unwrap();
            let Ok(secret) = direct::shared_secret(&self.seed, &key) else { continue };
            let mut clear = [0u8; direct::MAX_PAYLOAD];
            let Ok(datagram) = direct::decode(frame, &secret, &mut clear) else { continue };
            return Some(self.handle_datagram(index, &key, &secret, frame, datagram, snr));
        }
        None
    }

    fn handle_datagram(&mut self, index: usize, key: &[u8; 32], secret: &[u8; 32], frame: &Frame<'_>,
                       datagram: Datagram<'_>, snr: i8) -> bool {
        let now = self.now();
        match datagram {
            Datagram::Text { timestamp, flags, text, ack_tail } if flags >> 2 == 0 => {
                let mut prefix = [0u8; 5 + direct::MAX_TEXT];
                prefix[..4].copy_from_slice(&timestamp.to_le_bytes());
                prefix[4] = flags;
                prefix[5..5 + text.len()].copy_from_slice(text.as_bytes());
                let hash = direct::ack_hash(&prefix[..5 + text.len()], key);
                let mut ack = [0u8; ACK_LEN];
                ack[..4].copy_from_slice(&hash);
                ack[4] = ack_tail;
                ack[5] = unsafe { esp_idf_sys::esp_random() } as u8;
                let mut reply = [0u8; direct::MAX_FRAME];
                let record = self.config.contacts[index];
                let sent = if frame.route == ROUTE_FLOOD || frame.route == 0 {
                    let path_len = ((frame.path_hash_width as u8 - 1) << 6) | (frame.path.len() / frame.path_hash_width) as u8;
                    direct::encode_path_return(secret, key[0], self.public[0], path_len, frame.path, &ack, &mut reply)
                } else if let Some(bytes) = direct::path_bytes(record[OUT_PATH_LEN]).filter(|_| record[OUT_PATH_LEN] != OUT_PATH_UNKNOWN) {
                    direct::encode_ack(&ack, ROUTE_DIRECT, record[OUT_PATH_LEN], &record[OUT_PATH.start..OUT_PATH.start + bytes], &mut reply)
                } else {
                    direct::encode_ack(&ack, ROUTE_FLOOD, 0, &[], &mut reply)
                };
                if let Ok(len) = sent { self.queue_tx(&reply[..len]); }
                let duplicate = self.recent.iter().any(|entry| *entry == (timestamp, u32::from_le_bytes(hash)));
                if duplicate { return false; } // Retry of a message already delivered: only re-ACK.
                if self.recent.is_full() { self.recent.pop_front(); }
                let _ = self.recent.push_back((timestamp, u32::from_le_bytes(hash)));
                let Ok(text) = heapless::String::<160>::try_from(text) else { return false };
                let path_len = if frame.route == ROUTE_DIRECT { 0xff } else { frame.path.len() as u8 };
                let prefix: [u8; 6] = key[..6].try_into().unwrap();
                let id = u32::from_le_bytes(hash);
                let peer = u32::from_le_bytes(key[..4].try_into().unwrap());
                store::record(store::Message {
                    network: store::Network::MeshCore, direction: store::Direction::Received, flags: 0,
                    protection: store::Protection::EndToEnd, delivery: store::Delivery::None,
                    id, peer,
                    channel: 0xff, hops: (path_len != 0xff).then_some(path_len), rssi: None, snr: Some(snr),
                    time_source: store::TimeSource::Sender, timestamp, text: text.as_str().into(),
                });
                self.enqueue_waiting(Waiting::Direct { prefix, path_len, txt_type: 0, timestamp, snr, text, id, peer });
                self.push(&[0x83]);
                log!("GuaitaMesh P8 | MeshCore directe rebut");
                true
            }
            Datagram::Path { path_len, path, extra_type, extra } => {
                if self.config.set_path(&mut self.nvs, index, path_len, path, now).is_ok() {
                    let mut push = [0u8; 33];
                    push[0] = 0x81; // PUSH_CODE_PATH_UPDATED.
                    push[1..].copy_from_slice(key);
                    self.push(&push);
                    log!("GuaitaMesh P8 | MeshCore camí desat | salts={}", path_len & 63);
                }
                if extra_type == direct::ACK { self.confirm_ack(extra); }
                false
            }
            _ => false,
        }
    }
}

impl Companion {
    fn enqueue_waiting(&mut self, item: Waiting) {
        if self.waiting.is_full() {
            if let Some(old) = self.waiting.pop_front() {
                store::release_queued(old.app_key());
            }
        }
        let _ = store::queue_for_app(item.app_key());
        let _ = self.waiting.push_back(item);
    }

    fn backlog(&self) -> bool {
        !self.waiting.is_empty()
            || store::oldest_for_app(store::Network::MeshCore, Some(store::Direction::Received)).is_some()
    }

    /// Si encara en queden, un altre 0x83. L'app en torna a demanar un.
    fn note_more(&mut self) {
        if self.backlog() { self.push(&[0x83]); }
    }

    fn contact_prefix(&self, peer: u32) -> Option<[u8; 6]> {
        let bytes = peer.to_le_bytes();
        self.config.contacts.iter()
            .find(|record| record[KEY.start..KEY.start + 4] == bytes)
            .map(|record| record[KEY.start..KEY.start + 6].try_into().unwrap())
    }

    fn write_stored(&self, message: &store::Message, out: &mut [u8]) -> usize {
        let text = crate::mailbox::truncate(&message.text, companion::MAX_TEXT);
        let snr = message.snr.unwrap_or(0);
        let path = message.hops.unwrap_or(0xff);
        if message.channel == 0xff {
            let prefix = self.contact_prefix(message.peer).unwrap_or_else(|| {
                let bytes = message.peer.to_le_bytes();
                [bytes[0], bytes[1], bytes[2], bytes[3], 0, 0]
            });
            companion::incoming_direct(self.version, &prefix, path, 0, message.timestamp, snr, text, out)
        } else {
            companion::incoming_text(self.version, message.channel, message.timestamp, snr, path, text, out)
        }
    }

    fn serve_stored(&mut self, out: &mut [u8]) -> usize {
        let Some(message) = store::oldest_for_app(store::Network::MeshCore, Some(store::Direction::Received)) else {
            return reply_into(&[10], out);
        };
        if !store::queue_for_app(message.key()) {
            self.nudge = true;
            return reply_into(&[10], out);
        }
        let len = self.write_stored(&message, out);
        if len == 0 {
            let _ = store::commit_app(message.key());
            log!("GuaitaMesh 2.1 | bústia: text MeshCore no cap a la resposta de l'app");
            return reply_into(&[10], out);
        }
        let _ = store::commit_app(message.key());
        self.note_more();
        len
    }
}

fn command_status(result: Result<(), u8>, out: &mut [u8]) -> usize {
    match result {
        Ok(()) => reply_into(&[0], out),
        Err(code) => reply_into(&[1, code], out),
    }
}

fn newer(record: &config::Contact, since: u32) -> bool {
    since == 0 || u32::from_le_bytes(record[LASTMOD].try_into().unwrap()) > since
}

fn reply_into(reply: &[u8], out: &mut [u8]) -> usize {
    if let Some(target) = out.get_mut(..reply.len()) {
        target.copy_from_slice(reply);
        reply.len()
    } else {
        0
    }
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mc_command(input: *const u8, len: usize, output: *mut u8, capacity: usize) -> usize {
    let input = unsafe { std::slice::from_raw_parts(input, len) };
    let output = unsafe { std::slice::from_raw_parts_mut(output, capacity) };
    let Ok(mut state) = ENGINE.lock() else { return 0 };
    let Some(engine) = state.as_mut() else { return 0 };
    let before = engine.pushes.len();
    let length = engine.command(input, output);
    let announce = engine.pushes.len() > before;
    drop(state);
    if announce {
        // SAFETY: encua l'avís al fil de NimBLE; no s'envia des d'aquest callback.
        unsafe { guaitamesh_ble_meshcore_event(8) };
    }
    length
}

extern "C" {
    fn guaitamesh_ble_meshcore_event(flags: u32);
}

/// Si abans no s'ha pogut avisar (reserva plena), ho torna a provar.
pub fn announce_backlog() {
    let announce = ENGINE.lock().ok().and_then(|mut state| {
        let engine = state.as_mut()?;
        if !engine.started || !engine.nudge {
            return None;
        }
        engine.nudge = false;
        engine.backlog().then(|| engine.push(&[0x83]))
    }).is_some();
    if announce {
        unsafe { guaitamesh_ble_meshcore_event(8) };
    }
}

/// Ordre rebuda per l'API sèrie (USB). L'accés físic al cable fa d'autenticació,
/// com al companion USB oficial de MeshCore.
pub fn serial_command(command: &[u8]) -> Vec<u8> {
    let mut output = [0u8; 176];
    // SAFETY: punters i capacitats de dos buffers vàlids.
    let length = unsafe { guaitamesh_mc_command(command.as_ptr(), command.len(), output.as_mut_ptr(), output.len()) };
    output[..length].to_vec()
}

pub fn serial_contact_next() -> Option<Vec<u8>> {
    let mut output = [0u8; 176];
    // SAFETY: buffer vàlid de la capacitat indicada.
    let length = unsafe { guaitamesh_mc_contact_next(output.as_mut_ptr(), output.len()) };
    (length > 0).then(|| output[..length].to_vec())
}

pub fn serial_push_next() -> Option<Vec<u8>> {
    let mut output = [0u8; 176];
    // SAFETY: buffer vàlid de la capacitat indicada.
    let length = unsafe { guaitamesh_mc_push_next(output.as_mut_ptr(), output.len()) };
    (length > 0).then(|| output[..length].to_vec())
}

pub fn serial_disconnect() {
    guaitamesh_mc_disconnect();
}

#[no_mangle]
extern "C" fn guaitamesh_mc_disconnect() {
    if let Ok(mut state) = ENGINE.lock() {
        if let Some(engine) = state.as_mut() {
            // Received messages stay queued in RAM for the next connection.
            engine.pushes.clear();
            engine.started = false;
            engine.contact_sync = None;
            engine.version = 0;
        }
    }
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mc_push_next(output: *mut u8, capacity: usize) -> usize {
    let output = unsafe { std::slice::from_raw_parts_mut(output, capacity) };
    let Ok(mut state) = ENGINE.lock() else { return 0 };
    let Some(engine) = state.as_mut() else { return 0 };
    let Some(frame) = engine.pushes.pop_front() else { return 0 };
    reply_into(&frame, output)
}

/// Hora del GPS: també posa en hora el companion MeshCore.
pub fn set_clock(epoch: u32) {
    if let Ok(mut state) = ENGINE.lock() {
        if let Some(engine) = state.as_mut() {
            engine.clock = (epoch, Instant::now());
        }
    }
}

pub fn take_tx() -> Option<RadioFrame> {
    ENGINE.lock().ok()?.as_mut()?.tx.pop_front()
}

pub fn tx_done(ok: bool) {
    if !ok {
        log!("GuaitaMesh P8 | MeshCore trama no emesa");
    }
}

pub fn clear_tx() {
    if let Ok(mut state) = ENGINE.lock() {
        if let Some(engine) = state.as_mut() { engine.tx.clear(); }
    }
}

pub fn tx_power() -> i8 {
    ENGINE.lock().ok().and_then(|state| state.as_ref().map(|engine| engine.config.tx_dbm as i8)).unwrap_or(0)
}

pub fn reboot_due() -> bool {
    ENGINE.lock().ok().and_then(|state| state.as_ref().map(|engine| engine.reboot)).unwrap_or(false)
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mc_contact_next(output: *mut u8, capacity: usize) -> usize {
    let output = unsafe { std::slice::from_raw_parts_mut(output, capacity) };
    let Ok(mut state) = ENGINE.lock() else { return 0 };
    let Some(engine) = state.as_mut() else { return 0 };
    let Some((mut index, since)) = engine.contact_sync else { return 0 };
    while let Some(contact) = engine.config.contacts.get(index) {
        if !newer(contact, since) {
            index += 1;
            continue;
        }
        if output.len() < contact.len() { engine.contact_sync = None; return 0; }
        output[..contact.len()].copy_from_slice(contact);
        engine.contact_sync = Some((index + 1, since));
        return contact.len();
    }
    engine.contact_sync = None;
    if output.len() < 5 { return 0; }
    let newest = engine.config.contacts.iter()
        .map(|record| u32::from_le_bytes(record[LASTMOD].try_into().unwrap())).max().unwrap_or(0);
    output[0] = 4;
    output[1..5].copy_from_slice(&newest.to_le_bytes());
    5
}

pub fn use_community_profile() -> bool {
    let Ok(mut state) = ENGINE.lock() else { return false };
    let Some(engine) = state.as_mut() else { return false };
    let mut command = [11, 0, 0, 0, 0, 0x24, 0xf4, 0, 0, 7, 6];
    command[1..5].copy_from_slice(&(config::CATALUNYA / 1000).to_le_bytes());
    engine.config.set_profile(&mut engine.nvs, &command).is_ok()
        && engine.config.set_tx_power(&mut engine.nvs, 22).is_ok()
}

pub fn send_local_advert() -> bool {
    let Ok(mut state) = ENGINE.lock() else { return false };
    let Some(engine) = state.as_mut() else { return false };
    let mut frame = [0; MAX_ADVERT_FRAME];
    sign_advert(&engine.seed, engine.now(), &engine.name, false, None, &mut frame)
        .is_ok_and(|length| engine.queue_tx(&frame[..length]))
}

pub fn modulation(frequency: u32) -> (u8, u8) { config::modulation(frequency) }

pub fn frequency() -> u32 {
    ENGINE.lock().ok()
        .and_then(|state| state.as_ref().map(|engine| engine.config.frequency))
        .unwrap_or(config::DEFAULT_FREQUENCY)
}

/// Envia un text de canal des del dispositiu (missatges ràpids).
pub fn send_channel_text(index: u8, text: &str) -> bool {
    let Ok(mut state) = ENGINE.lock() else { return false };
    let Some(engine) = state.as_mut() else { return false };
    let Some(key) = engine.config.channel(index).and_then(|record| <[u8; 16]>::try_from(&record[32..48]).ok()) else { return false };
    let timestamp = engine.now();
    let mut bytes = [0; channel::MAX_GROUP_FRAME];
    let Ok(length) = channel::encode_text(&key, timestamp, &engine.name, text, &mut bytes) else { return false };
    if !engine.queue_tx(&bytes[..length]) { return false; }
    store::record(store::Message {
        network: store::Network::MeshCore, direction: store::Direction::Sent, flags: crate::mailbox::FLAG_READ,
        protection: engine.channel_protection(index), delivery: store::Delivery::Pending, id: timestamp, peer: u32::MAX,
        channel: index, hops: None, rssi: None, snr: None, time_source: store::TimeSource::Sender, timestamp,
        text: text.into(),
    });
    true
}

/// Crea o edita un canal MeshCore des de la UI del dispositiu: nom (fins a
/// 31 bytes) i clau de 16 bytes. Es desa a la NVS com qualsevol altre.
pub fn set_channel(index: u8, name: &str, key: &[u8; 16]) -> bool {
    let Ok(mut state) = ENGINE.lock() else { log::warn!("MC canal: l'ENGINE no es pot bloquejar"); return false };
    let Some(engine) = state.as_mut() else { log::warn!("MC canal: cap engine inicialitzat"); return false };
    if index >= companion::CHANNELS as u8 || name.len() > 32 {
        log::warn!("MC canal: idx={index} o nom de {} B fora de lloc", name.len());
        return false;
    }
    let mut data = [0u8; 48];
    data[..name.len()].copy_from_slice(name.as_bytes());
    data[32..].copy_from_slice(key);
    match engine.config.set_channel(&mut engine.nvs, index, &data) {
        Ok(()) => true,
        Err(code) => { log::warn!("MC canal: la config ha dit Err({code}) (idx={index}, «{name}»)"); false }
    }
}

/// Canals configurats (índex, nom).
pub fn channel_names() -> Vec<(u8, String)> {
    let Ok(state) = ENGINE.lock() else { return Vec::new() };
    let Some(engine) = state.as_ref() else { return Vec::new() };
    (0..companion::CHANNELS as u8).filter_map(|index| {
        let record = engine.config.channel(index)?;
        let end = record[..32].iter().position(|byte| *byte == 0).unwrap_or(32);
        Some((index, String::from_utf8_lossy(&record[..end]).into_owned()))
    }).collect()
}

/// Contacte, per a la pantalla.
pub struct ContactView {
    pub prefix: u32,
    pub name: String,
    pub kind: u8,
    pub last_advert: u32,
    /// Salts del camí directe après (`None` si encara va per inundació).
    pub hops: Option<u8>,
}

pub fn contacts() -> Vec<ContactView> {
    let Ok(state) = ENGINE.lock() else { return Vec::new() };
    let Some(engine) = state.as_ref() else { return Vec::new() };
    let mut list: Vec<ContactView> = engine.config.contacts.iter().map(|record| ContactView {
        prefix: u32::from_le_bytes(record[KEY.start..KEY.start + 4].try_into().unwrap()),
        name: contact_name(record).to_string(),
        kind: record[config::TYPE],
        last_advert: u32::from_le_bytes(record[config::LAST_ADVERT].try_into().unwrap()),
        hops: (record[OUT_PATH_LEN] != OUT_PATH_UNKNOWN).then_some(record[OUT_PATH_LEN] & 63),
    }).collect();
    list.sort_by_key(|contact| std::cmp::Reverse(contact.last_advert));
    list
}

/// Directe a un contacte des del dispositiu: el mateix camí que l'ordre 2 de l'app
/// (xifrat ECDH, ACK esperat, camí après o inundació) i es desa a la bústia.
pub fn send_direct_text(prefix: u32, text: &str) -> bool {
    let Ok(mut state) = ENGINE.lock() else { return false };
    let Some(engine) = state.as_mut() else { return false };
    let Some(record) = engine.config.contacts.iter()
        .find(|record| record[KEY.start..KEY.start + 4] == prefix.to_le_bytes()) else { return false };
    let mut command = std::vec::Vec::with_capacity(13 + text.len());
    command.extend_from_slice(&[2, 0, 0]);
    command.extend_from_slice(&engine.now().to_le_bytes());
    command.extend_from_slice(&record[KEY.start..KEY.start + 6]);
    command.extend_from_slice(text.as_bytes());
    let mut reply = [0u8; 16];
    let length = engine.send_direct(&command, &mut reply);
    length > 0 && reply[0] == 6 // RESP_CODE_SENT.
}

pub fn queue_len() -> usize {
    ENGINE.lock().ok().and_then(|state| state.as_ref().map(|engine| engine.tx.len())).unwrap_or(0)
}

pub fn contact_count() -> usize {
    ENGINE.lock().ok().and_then(|state| state.as_ref().map(|engine| engine.config.contacts.len())).unwrap_or(0)
}

pub struct Received {
    /// Clau per al brunzidor quan arriba un text nou.
    pub audible: Option<(u32, u32)>,
    /// Hi ha avisos pendents per a l'app.
    pub push: bool,
}

/// Tracta una trama MeshCore rebuda: text de canal, anunci, datagrama o ACK.
pub fn receive(frame: Frame<'_>, snr: i8, path: u8) -> Option<Received> {
    let mut state = ENGINE.lock().ok()?;
    let engine = state.as_mut()?;
    let mut result = Received { audible: None, push: false };
    match frame.kind {
        4 => {
            engine.ingest_advert(&frame)?;
        }
        direct::ACK => {
            engine.confirm_ack(frame.payload);
        }
        5 => {
            let mut plaintext = [0; channel::MAX_CIPHERTEXT];
            let (index, timestamp, text) = (0..companion::CHANNELS as u8).find_map(|index| {
                let key = engine.config.channel(index)?[32..].try_into().ok()?;
                let (timestamp, text) = channel::decode_text(frame, key, &mut plaintext).ok()?;
                Some((index, timestamp, heapless::String::<160>::try_from(text).ok()?))
            })?;
            let hash = text.bytes().fold(2_166_136_261u32 ^ u32::from(index), |hash, byte| {
                (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
            });
            if !engine.recent.iter().any(|entry| *entry == (timestamp, hash)) {
                if engine.recent.is_full() { engine.recent.pop_front(); }
                let _ = engine.recent.push_back((timestamp, hash));
                store::record(store::Message {
                    network: store::Network::MeshCore, direction: store::Direction::Received, flags: 0,
                    protection: engine.channel_protection(index), delivery: store::Delivery::None,
                    id: hash, peer: u32::MAX, channel: index, hops: (path != 0xff).then_some(path),
                    rssi: None, snr: Some(snr), time_source: store::TimeSource::Sender, timestamp,
                    text: text.as_str().into(),
                });
                engine.enqueue_waiting(Waiting::Channel { index, timestamp, snr, path, text, id: hash });
                engine.push(&[0x83]);
                log!("GuaitaMesh P8 | text MeshCore de canal a la cua");
            }
            result.audible = Some((hash.max(1), timestamp));
        }
        _ => {
            if engine.receive_datagram(&frame, snr) == Some(true) {
                result.audible = Some((u32::from(frame.payload[1]), engine.now()));
            }
        }
    }
    result.push = !engine.pushes.is_empty();
    Some(result)
}

#[allow(dead_code)]
fn contact_name(record: &config::Contact) -> &str {
    let name = &record[NAME];
    let end = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
    std::str::from_utf8(&name[..end]).unwrap_or("")
}
