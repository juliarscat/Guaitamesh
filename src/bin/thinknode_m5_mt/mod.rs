//! Missatgeria Meshtastic de P8: cua d'emissió amb ACK i reintents, recepció
//! de qualsevol port cap a l'app, llista de nodes i difusió del NodeInfo propi.
//!
//! Comportament contrastat amb Meshtastic `1fb4262`: `ReliableRouter.cpp`
//! (3 intents per a `want_ack`, ACK implícit en sentir la pròpia retransmissió,
//! NAK MAX_RETRANSMIT a l'app) i `NodeInfoModule.cpp` (difusió cada 3 h).
//! GuaitaMesh actua com a CLIENT_MUTE: no retransmet paquets d'altres nodes.

use crate::meshtastic::{
    packet::{build_lora_packet, parse_lora_packet, PacketCache},
    phone_api::{self as api, port, routing_error, RxMeta, BROADCAST},
    phone_sync::{self, Owner, NODE_INFO_INTERVAL_SECS},
    rx::decrypt_lora_frame,
};
use crate::thinknode_m5_store as store;
use crate::thinknode_m5_owner as owner;
use heapless::{Deque, Vec};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type AirFrame = Vec<u8, 256>;
const PHONE_SLOTS: usize = 8;
const TX_SLOTS: usize = 8;
/// Paquets amb `want_ack` esperant ACK. Abans eren 4 i el cinquè es perdia en silenci.
const WAITING_SLOTS: usize = 16;
const ATTEMPTS: u8 = 3;

extern "C" {
    fn guaitamesh_ble_meshtastic_session() -> u32;
    fn guaitamesh_ble_notify_tx_status();
}

/// Sessió de l'API sèrie (USB). Mentre és activa té prioritat sobre la de
/// Bluetooth: un sol client rep els paquets en directe.
pub const SERIAL_SESSION: u32 = 0x5E51_A1A0;
static SERIAL_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn session() -> u32 {
    if SERIAL_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
        return SERIAL_SESSION;
    }
    // SAFETY: lectura atòmica de l'estat del C de NimBLE.
    unsafe { guaitamesh_ble_meshtastic_session() }
}

/// Activa o desactiva la sessió sèrie de la PhoneAPI.
pub fn set_serial(active: bool) {
    if SERIAL_ACTIVE.swap(active, std::sync::atomic::Ordering::Relaxed) != active && !active {
        guaitamesh_mt_cancel();
    }
}

/// `ToRadio` rebut per l'USB.
pub fn serial_to_radio(bytes: &[u8], node: u32) -> bool {
    to_radio(bytes, node, SERIAL_SESSION)
}

/// Següent `FromRadio` per a l'USB.
pub fn serial_from_radio() -> Option<std::vec::Vec<u8>> {
    let mut output = [0u8; phone_sync::MAX_FRAME];
    // SAFETY: buffer vàlid de la capacitat indicada.
    let length = unsafe { guaitamesh_mt_from_radio(SERIAL_SESSION, output.as_mut_ptr(), output.len()) };
    (length > 0).then(|| output[..length].to_vec())
}

type AppKey = (store::Network, store::Direction, u32, u32);

struct PhoneItem {
    session: u32,
    frame: api::Frame,
    /// Clau de bústia, si aquest paquet és un text que cal no repetir.
    key: Option<AppKey>,
}

struct Phone {
    queue: Deque<PhoneItem, PHONE_SLOTS>,
}

static PHONE: Mutex<Phone> = Mutex::new(Phone { queue: Deque::new() });

pub struct Outgoing {
    pub frame: AirFrame,
    pub id: u32,
    want_ack: bool,
    attempts: u8,
    due: Instant,
    from_phone: bool,
    channel: u8,
    revision: u32,
    /// Destinatari, si és un text de l'app que es desa a la bústia.
    text_to: Option<u32>,
}

struct Radio {
    local: u32,
    relay: u8,
    queue: Deque<Outgoing, TX_SLOTS>,
    waiting: Vec<Outgoing, WAITING_SLOTS>,
    seen: PacketCache,
    started: Instant,
    next_nodeinfo: Instant,
    next_telemetry: Instant,
    last_nodeinfo_reply: Option<Instant>,
    next_position: Option<Instant>,
    /// Darrera posició emesa (coordenades completes) i quan, per a la posició intel·ligent.
    last_position: Option<((i32, i32), Instant)>,
}

static RADIO: Mutex<Option<Radio>> = Mutex::new(None);

pub fn init(local: u32, relay: u8) {
    let now = Instant::now();
    if let Ok(mut radio) = RADIO.lock() {
        *radio = Some(Radio {
            local,
            relay,
            queue: Deque::new(),
            waiting: Vec::new(),
            seen: PacketCache::new(),
            started: now,
            // First announcement shortly after boot, as NodeInfoModule does.
            next_nodeinfo: now + Duration::from_secs(30),
            next_telemetry: now + Duration::from_secs(20),
            last_nodeinfo_reply: None,
            next_position: None,
            last_position: None,
        });
    }
}

fn notify() {
    unsafe { guaitamesh_ble_notify_tx_status() };
}

/// Encua una trama per a l'app de la sessió indicada.
fn push_phone(session: u32, frame: api::Frame) -> bool {
    push_phone_keyed(session, frame, None)
}

/// Com `push_phone`, i reserva el text perquè la bústia no l'enviï un altre cop
/// mentre és a la cua. Si la cua és plena es descarta el més antic.
fn push_phone_keyed(session: u32, frame: api::Frame, key: Option<AppKey>) -> bool {
    if session == 0 {
        return false;
    }
    if let Some(key) = key {
        if !store::queue_for_app(key) {
            return false;
        }
    }
    let queued = PHONE.lock().ok().and_then(|mut phone| {
        let mut evicted = None;
        if phone.queue.is_full() {
            evicted = phone.queue.pop_front().and_then(|item| item.key);
        }
        let ok = phone.queue.push_back(PhoneItem { session, frame, key }).is_ok();
        Some((ok, evicted))
    });
    let Some((ok, evicted)) = queued else {
        if let Some(key) = key { store::release_queued(key); }
        return false;
    };
    if let Some(evicted) = evicted {
        store::release_queued(evicted);
    }
    if !ok {
        if let Some(key) = key { store::release_queued(key); }
    }
    ok
}

fn phone_full() -> bool {
    PHONE.lock().is_ok_and(|phone| phone.queue.is_full())
}

/// Passa a l'app els textos de la bústia que encara no hi han arribat.
/// El bucle principal ja ha fet `store::flush`. Se n'encuen pocs cada volta:
/// la cua cap a l'app només té 8 forats.
pub fn deliver_mailbox() {
    store::prune_app_holds();
    let session = session();
    if session == 0 || phone_full() {
        return;
    }
    let Some(local) = RADIO.lock().ok().and_then(|radio| radio.as_ref().map(|radio| radio.local)) else { return };
    let mut sent = 0u32;
    while !phone_full() {
        let Some(message) = store::oldest_for_app(store::Network::Meshtastic, None) else { break };
        let key = message.key();
        let Some(frame) = mailbox_frame(&message, local) else {
            let _ = store::commit_app(key);
            log!("GuaitaMesh 2.1 | bústia: text massa llarg per a l'app, id={:08x}", message.id);
            continue;
        };
        if !push_phone_keyed(session, frame, Some(key)) {
            break;
        }
        sent += 1;
    }
    if sent != 0 {
        log!("GuaitaMesh 2.1 | bústia → app | {sent} missatges Meshtastic");
        notify();
    }
}

fn mailbox_frame(message: &store::Message, local: u32) -> Option<api::Frame> {
    let received = message.direction == store::Direction::Received;
    let other = message.peer;
    let (from, to) = if received {
        let to = if message.channel == 0xff { local } else { BROADCAST };
        (other, to)
    } else {
        (local, other)
    };
    let channel = if message.channel == 0xff { 0 } else { message.channel };
    let text = crate::mailbox::truncate(&message.text, 180);
    let data = api::data_bytes(port::TEXT, text.as_bytes(), false, 0)?;
    let meta = RxMeta {
        from, to, id: message.id, channel,
        hop_start: message.hops.unwrap_or(0),
        rx_time: message.timestamp,
        snr: message.snr.unwrap_or(0),
        rssi: message.rssi.unwrap_or(0),
        pki_key: (message.protection == store::Protection::EndToEnd).then(|| owner::peer_key(other)).flatten(),
        ..RxMeta::default()
    };
    api::packet_to_phone(&meta, &data)
}

fn free_slots() -> u32 {
    RADIO.lock().ok().and_then(|radio| radio.as_ref().map(|r| (TX_SLOTS - r.queue.len()) as u32)).unwrap_or(0)
}

fn random_id() -> u32 {
    unsafe { esp_idf_sys::esp_random() }.max(1)
}

fn seconds(radio: &Radio) -> u32 {
    radio.started.elapsed().as_secs() as u32
}

/// Xifra i encua un Data cap a l'aire. Retorna l'error de routing si no és possible.
fn enqueue(radio: &mut Radio, to: u32, channel: u8, id: u32, hop_limit: u8, want_ack: bool,
           data: &[u8], from_phone: bool) -> Result<(), u32> {
    let lora = owner::lora();
    if !lora.tx_enabled {
        return Err(4); // NO_INTERFACE: TX disabled from the app.
    }
    let radio_channel = owner::radio_channel(channel).ok_or(routing_error::NO_CHANNEL)?;
    // XEdDSA (Router::perhapsEncode, 2.8.3): es signen les difusions i els NodeInfo i
    // Position, mai els traceroute. Si signat no hi cap, va sense signar (signedDataFits).
    let port_number = api::parse_data(data).map_or(0, |view| view.port);
    let signable = (to == BROADCAST || port_number == port::NODEINFO || port_number == port::POSITION)
        && port_number != port::TRACEROUTE;
    let signed = if signable { api::resign_data(data, radio.local, id, to, owner::xeddsa_sign) } else { None };
    let data: &[u8] = signed.as_deref().unwrap_or(data);
    let encrypted = radio_channel.encrypt(id, radio.local, data).ok_or(routing_error::TOO_LARGE)?;
    let hops = hop_limit.min(7);
    let mut frame = build_lora_packet(radio.local, to, id, radio_channel.hash(), hops, hops, want_ack, &encrypted)
        .ok_or(routing_error::TOO_LARGE)?;
    frame[15] = radio.relay; // relay_node: last byte of our node number, as Router::send.
    let outgoing = Outgoing {
        frame,
        id,
        want_ack,
        attempts: if want_ack { ATTEMPTS } else { 1 },
        due: Instant::now(),
        from_phone,
        channel,
        revision: owner::revision(),
        text_to: None,
    };
    radio.queue.push_back(outgoing).map_err(|_| 1u32)
}

/// Encua un directe ja xifrat amb PKI: byte de canal 0, com el firmware oficial.
fn enqueue_pki(radio: &mut Radio, to: u32, id: u32, hop_limit: u8, want_ack: bool,
               encrypted: &[u8], from_phone: bool) -> Result<(), u32> {
    if !owner::lora().tx_enabled {
        return Err(4);
    }
    let hops = hop_limit.min(7);
    let mut frame = build_lora_packet(radio.local, to, id, 0, hops, hops, want_ack, encrypted)
        .ok_or(routing_error::TOO_LARGE)?;
    frame[15] = radio.relay;
    let outgoing = Outgoing {
        frame, id, want_ack,
        attempts: if want_ack { ATTEMPTS } else { 1 },
        due: Instant::now(), from_phone, channel: 0, revision: owner::revision(), text_to: None,
    };
    radio.queue.push_back(outgoing).map_err(|_| 1u32)
}

/// Directe PKI adreçat a aquest node: capçalera amb canal 0 i prou llarg.
fn decode_pki(data: &[u8], local: u32) -> Option<(crate::meshtastic::MeshPacket, std::vec::Vec<u8>, [u8; 32])> {
    let packet = parse_lora_packet(data)?;
    if packet.channel != 0 || packet.to != local || packet.from == local
        || data.len() <= crate::meshtastic::LORA_HEADER_SIZE + guaitamesh_meshtastic_pki::OVERHEAD {
        return None;
    }
    let (clear, key) = owner::pki_decrypt(packet.from, packet.id, &data[crate::meshtastic::LORA_HEADER_SIZE..])?;
    // Com el firmware: només és vàlid si el contingut és un Data amb port conegut.
    api::parse_data(&clear).filter(|view| view.port != 0)?;
    Some((packet, clear, key))
}

fn local_routing(session: u32, local: u32, request_id: u32, channel: u8, error: u32) {
    let data = api::routing_data(request_id, error);
    let meta = RxMeta { from: local, to: local, id: random_id(), channel, rx_time: owner::epoch(), ..RxMeta::default() };
    if let Some(frame) = api::packet_to_phone(&meta, &data) {
        push_phone(session, frame);
    }
}

fn nodeinfo_data(radio: &Radio, want_response: bool, request_id: u32) -> Option<Vec<u8, { api::MAX_DATA }>> {
    let user = phone_sync::user_payload(radio.local, &owner::owner());
    api::data_bytes(port::NODEINFO, &user, want_response, request_id)
}

/// Escriptura de l'app al característic ToRadio (fil de NimBLE).
fn to_radio(bytes: &[u8], node: u32, session: u32) -> bool {
    let Some(message) = api::parse_to_radio(bytes) else { return false };
    match message {
        api::ToRadio::Heartbeat { nonce } => {
            if nonce == 1 {
                if let Ok(mut radio) = RADIO.lock() {
                    if let Some(radio) = radio.as_mut() { radio.next_nodeinfo = Instant::now(); }
                }
            }
            push_phone(session, api::queue_status(0, 0, free_slots(), TX_SLOTS as u32))
        }
        api::ToRadio::Packet(packet) if packet.to == node || packet.to == 0 => {
            let Some(view) = packet.view() else { return false };
            if view.port == port::ADMIN {
                let Some((status, reply)) = owner::handle(bytes, node, session) else { return false };
                return push_phone(session, status) & push_phone(session, reply);
            }
            if view.port == port::POSITION {
                if let Some(time) = api::position_time(view.payload) { owner::set_epoch(time); }
            }
            // Other self-addressed packets are handled locally and never reach the air.
            let queued = push_phone(session, api::queue_status(packet.id, 0, free_slots(), TX_SLOTS as u32));
            if packet.want_ack {
                local_routing(session, node, packet.id, packet.channel, routing_error::NONE);
            }
            queued
        }
        api::ToRadio::Packet(packet) => {
            let result = (|| {
                let data = api::with_bitfield(packet.data).ok_or(routing_error::TOO_LARGE)?;
                let mut radio = RADIO.lock().map_err(|_| 1u32)?;
                let radio = radio.as_mut().ok_or(1u32)?;
                let hops = packet.hop_limit.unwrap_or(owner::lora().hop_limit);
                let id = if packet.id == 0 { random_id() } else { packet.id };
                let port_number = api::parse_data(packet.data).map_or(0, |view| view.port);
                let have_key = owner::peer_key(packet.to).is_some();
                let use_pki = packet.to != BROADCAST && !api::pki_excluded(port_number)
                    && !(port_number == port::KEY_VERIFICATION && !have_key);
                if use_pki {
                    // Com el firmware oficial: sense la clau del destinatari no s'envia
                    // un directe sense PKI (mai es degrada en silenci).
                    let sealed = owner::pki_encrypt(packet.to, radio.local, id, &data, packet.public_key)?;
                    enqueue_pki(radio, packet.to, id, hops, packet.want_ack, &sealed, true)?;
                    log!("GuaitaMesh 2.1 | Meshtastic directe PKI a la cua | !{:08x}", packet.to);
                } else if packet.pki_encrypted {
                    return Err(routing_error::PKI_FAILED);
                } else {
                    enqueue(radio, packet.to, packet.channel, id, hops, packet.want_ack, &data, true)?;
                }
                if let Some(view) = api::parse_data(packet.data).filter(|view| view.port == port::TEXT) {
                    if let Some(item) = radio.queue.back_mut() { item.text_to = Some(packet.to); }
                    let (time_source, timestamp) = store::now();
                    store::record(store::Message {
                        network: store::Network::Meshtastic, direction: store::Direction::Sent,
                        flags: crate::mailbox::FLAG_READ | crate::mailbox::FLAG_APP,
                        protection: if packet.to != BROADCAST { store::Protection::EndToEnd } else { owner::channel_protection(packet.channel) },
                        delivery: store::Delivery::Pending, id, peer: packet.to, channel: packet.channel,
                        hops: None, rssi: None, snr: None, time_source, timestamp,
                        text: String::from_utf8_lossy(view.payload).into_owned(),
                    });
                }
                Ok(id)
            })();
            match result {
                Ok(id) => {
                    log!("GuaitaMesh P8 | Meshtastic app → cua LoRa | id={id:08x} | bytes={}", packet.data.len());
                    push_phone(session, api::queue_status(id, 0, free_slots(), TX_SLOTS as u32))
                }
                Err(error) => {
                    log!("GuaitaMesh P8 | Meshtastic app → rebutjat | error={error}");
                    push_phone(session, api::queue_status(packet.id, error, free_slots(), TX_SLOTS as u32));
                    local_routing(session, node, packet.id, packet.channel, error);
                    true
                }
            }
        }
        api::ToRadio::WantConfig(_) | api::ToRadio::Disconnect | api::ToRadio::Unsupported => false,
    }
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mt_to_radio(bytes: *const u8, len: usize, node: u32, session: u32) -> bool {
    if session == 0 { return false; }
    to_radio(unsafe { std::slice::from_raw_parts(bytes, len) }, node, session)
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mt_from_radio(session: u32, output: *mut u8, capacity: usize) -> usize {
    let Ok(mut phone) = PHONE.lock() else { return 0 };
    let mut released = heapless::Vec::<AppKey, PHONE_SLOTS>::new();
    while phone.queue.front().is_some_and(|item| item.session != session) {
        if let Some(key) = phone.queue.pop_front().and_then(|item| item.key) {
            let _ = released.push(key);
        }
    }
    let Some(item) = phone.queue.front() else {
        drop(phone);
        for key in released { store::release_queued(key); }
        return 0;
    };
    if item.frame.len() > capacity {
        let key = phone.queue.pop_front().and_then(|item| item.key);
        drop(phone);
        for key in released { store::release_queued(key); }
        if let Some(key) = key { store::release_queued(key); }
        return 0;
    }
    let len = item.frame.len();
    unsafe { std::ptr::copy_nonoverlapping(item.frame.as_ptr(), output, len) };
    let key = phone.queue.pop_front().and_then(|item| item.key);
    drop(phone);
    for key in released { store::release_queued(key); }
    if let Some(key) = key { let _ = store::commit_app(key); }
    len
}

#[no_mangle]
extern "C" fn guaitamesh_mt_cancel() {
    if let Ok(mut phone) = PHONE.lock() {
        phone.queue.clear();
    }
    // El que era a la cua no s'ha lliurat. El que l'app ja havia llegit es queda marcat.
    store::release_queued_network(store::Network::Meshtastic);
    owner::cancel_session();
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mt_config_request(bytes: *const u8, length: usize, nonce: *mut u32) -> bool {
    let payload = unsafe { std::slice::from_raw_parts(bytes, length) };
    if let Some(value) = phone_sync::request_nonce(payload) {
        unsafe { nonce.write(value) };
        true
    } else {
        false
    }
}

#[no_mangle]
unsafe extern "C" fn guaitamesh_mt_config_frame(node: u32, nonce: u32, index: u32, output: *mut u8, capacity: usize) -> usize {
    let Some(frame) = owner::snapshot(node, nonce, index) else { return 0 };
    if frame.len() > capacity {
        return 0;
    }
    unsafe { std::ptr::copy_nonoverlapping(frame.as_ptr(), output, frame.len()) };
    frame.len()
}

/// Treu la propera trama a emetre (bucle principal), si n'hi ha cap de deguda.
/// Paquets a la cua d'emissió i esperant ACK (diagnòstic).
pub fn queue_stats() -> (usize, usize) {
    RADIO.lock().ok().and_then(|radio| radio.as_ref().map(|radio| (radio.queue.len(), radio.waiting.len()))).unwrap_or((0, 0))
}

/// Finestra d'espera d'ACK després d'una emissió, amb la fórmula oficial
/// (`RadioInterface::getRetransmissionMsec`, Meshtastic 2.8.3):
/// 2 × temps a l'aire + (2^CWmin + 2·CWmax + 2^((CWmin+CWmax)/2)) · ranura + 4.500 ms,
/// amb CWmin = 3, CWmax = 8 i ranura = 2,5 símbols + 7,6 ms (CAD del SX126x).
pub fn retransmission_ms(frame_len: usize) -> u64 {
    let profile = owner::profile();
    let sf = profile.spreading_factor();
    let bandwidth_hz: u32 = if profile == phone_sync::Profile::SfNarrow { 62_500 } else { 250_000 };
    let airtime = u64::from(crate::thinknode_m5_airtime::airtime_ms(sf, bandwidth_hz, 1, 16, frame_len));
    let symbol_ms = f64::from(1u32 << sf) * 1000.0 / f64::from(bandwidth_hz);
    let slot_ms = 2.5 * symbol_ms + 7.6;
    let slots = 8.0 + 16.0 + 32.0;
    2 * airtime + (slots * slot_ms) as u64 + 4_500
}

pub fn take_tx() -> Option<Outgoing> {
    let mut radio = RADIO.lock().ok()?;
    let radio = radio.as_mut()?;
    let now = Instant::now();
    // Finestres esgotades del darrer intent: ara sí que el lliurament ha fallat.
    let phone = session();
    let mut changed = false;
    while let Some(index) = radio.waiting.iter().position(|item| item.due <= now && item.attempts == 0) {
        let item = radio.waiting.swap_remove(index);
        log!("GuaitaMesh 2.1 | Meshtastic sense ACK després de {ATTEMPTS} intents | id={:08x}", item.id);
        if let Some(to) = item.text_to {
            store::delivery((store::Network::Meshtastic, store::Direction::Sent, to, item.id), store::Delivery::Failed);
        }
        if item.from_phone {
            local_routing(phone, radio.local, item.id, item.channel, routing_error::MAX_RETRANSMIT);
            changed = true;
        }
    }
    if changed { notify(); }
    if let Some(index) = radio.waiting.iter().position(|item| item.due <= now) {
        return Some(radio.waiting.swap_remove(index));
    }
    if now >= radio.next_nodeinfo {
        radio.next_nodeinfo = now + Duration::from_secs(NODE_INFO_INTERVAL_SECS.into());
        if let Some(data) = nodeinfo_data(radio, false, 0) {
            let hops = owner::lora().hop_limit;
            if enqueue(radio, BROADCAST, 0, random_id(), hops, false, &data, false).is_ok() {
                log!("GuaitaMesh P8 | NodeInfo propi a la cua");
            }
        }
    }
    if now >= radio.next_telemetry {
        // Telemetria del dispositiu només cap a l'app (no s'emet per ràdio).
        radio.next_telemetry = now + Duration::from_secs(60);
        let session = session();
        if session != 0 {
            let metrics = owner::device_metrics();
            let time = owner::epoch();
            if let Some(data) = api::data_bytes(port::TELEMETRY, &api::telemetry_payload(time, &metrics), false, 0) {
                let meta = RxMeta { from: radio.local, to: BROADCAST, id: random_id(), rx_time: time, ..RxMeta::default() };
                if let Some(frame) = api::packet_to_phone(&meta, &data) {
                    if push_phone(session, frame) { notify(); }
                }
            }
        }
    }
    if let Some(fix) = crate::thinknode_m5_gps::fix() {
        let due = *radio.next_position.get_or_insert(now + Duration::from_secs(60));
        let precision = owner::primary_position_precision();
        // Posició intel·ligent (PositionModule::trySmartBroadcast): abans d'hora si
        // s'ha mogut prou, mesurat amb la precisió que s'emet, i respectant l'interval mínim.
        let settings = owner::position_settings();
        let moved = settings.smart && radio.last_position.is_some_and(|(last, at)| {
            let from = api::imprecise(last.0, last.1, precision);
            let to = api::imprecise(fix.lat_e7, fix.lon_e7, precision);
            let distance = api::distance_m(from, to);
            let allowed = now.duration_since(at) >= Duration::from_secs(settings.smart_interval().into());
            if distance >= f64::from(settings.smart_distance()) && allowed {
                log!("GuaitaMesh 2.1 | posició intel·ligent: {distance:.0} m des de l'última (mínim {} m)", settings.smart_distance());
                true
            } else {
                false
            }
        });
        if now >= due || moved {
            radio.next_position = Some(now + Duration::from_secs(owner::position_interval().into()));
            radio.last_position = Some(((fix.lat_e7, fix.lon_e7), now));
            let time = owner::epoch();
            let air = api::position_payload(fix.lat_e7, fix.lon_e7, fix.altitude_m, time, fix.satellites, precision);
            let id = random_id();
            if let Some(data) = api::data_bytes(port::POSITION, &air, false, 0) {
                let hops = owner::lora().hop_limit;
                if enqueue(radio, BROADCAST, 0, id, hops, false, &data, false).is_ok() {
                    log!("GuaitaMesh 1.0 | posició GPS a la cua | precisió={precision} bits");
                    // The app shows our own position at full precision.
                    let exact = api::position_payload(fix.lat_e7, fix.lon_e7, fix.altitude_m, time, fix.satellites, 32);
                    if let Some(local) = api::data_bytes(port::POSITION, &exact, false, 0) {
                        let meta = RxMeta { from: radio.local, to: BROADCAST, id, rx_time: time, ..RxMeta::default() };
                        if let Some(frame) = api::packet_to_phone(&meta, &local) {
                            if push_phone(session(), frame) { notify(); }
                        }
                    }
                }
            }
        }
    }
    radio.queue.pop_front()
}

/// Resultat d'una emissió. `error` és 0 si la ràdio ha acabat la trama.
pub fn tx_done(mut item: Outgoing, error: u32) {
    let session = session();
    let Ok(mut radio) = RADIO.lock() else { return };
    let Some(radio) = radio.as_mut() else { return };
    let local = radio.local;
    item.attempts = item.attempts.saturating_sub(1);
    let stale = item.revision != owner::revision();
    if let Some(to) = item.text_to {
        let key = (store::Network::Meshtastic, store::Direction::Sent, to, item.id);
        let state = match error {
            9 => store::Delivery::DutyLimited,
            0 if stale => store::Delivery::Failed,
            0 => store::Delivery::Transmitted,
            _ => store::Delivery::Failed,
        };
        store::delivery(key, state);
    }
    if error != 0 || stale {
        if item.from_phone {
            local_routing(session, local, item.id, item.channel, if error != 0 { error } else { routing_error::NO_CHANNEL });
            notify();
        }
        return;
    }
    if !item.want_ack {
        return;
    }
    // Com NextHopRouter::doRetransmissions: després de CADA intent (també el darrer)
    // s'espera una finestra sencera; l'ACK o la retransmissió d'un veí pot arribar-hi.
    // Si s'esgota amb `attempts == 0`, `take_tx` informa MAX_RETRANSMIT.
    item.due = Instant::now() + Duration::from_millis(retransmission_ms(item.frame.len()));
    if let Err(item) = radio.waiting.push(item) {
        // Sense lloc per seguir-lo: error explícit, mai silenci.
        log!("GuaitaMesh 2.1 | Meshtastic: cua d'espera plena | id={:08x}", item.id);
        if let Some(to) = item.text_to {
            store::delivery((store::Network::Meshtastic, store::Direction::Sent, to, item.id), store::Delivery::Failed);
        }
        if item.from_phone {
            local_routing(session, local, item.id, item.channel, routing_error::MAX_RETRANSMIT);
            notify();
        }
    }
}

pub struct RxOutcome {
    pub recognized: bool,
    pub audible: Option<(u32, u32)>,
}

/// Tracta una trama rebuda amb el perfil Meshtastic actiu.
pub fn on_rx(data: &[u8], rssi: i16, snr: i8) -> RxOutcome {
    let mut outcome = RxOutcome { recognized: false, audible: None };
    let local_node = RADIO.lock().ok().and_then(|radio| radio.as_ref().map(|radio| radio.local)).unwrap_or(0);
    let (packet, plaintext, channel, pki_key) = match decode_pki(data, local_node) {
        // Les respostes (ACK) d'un directe PKI van pel canal primari, com el firmware.
        Some((packet, clear, key)) => {
            let Ok(clear) = heapless::Vec::<u8, { crate::meshtastic::MAX_LORA_PAYLOAD }>::from_slice(&clear) else { return outcome };
            (packet, clear, 0u8, Some(key))
        }
        None => {
            let (table, hashes) = owner::radio_channels();
            let Ok((packet, plaintext)) = decrypt_lora_frame(data, &table) else {
                pki_unknown_key(data, local_node);
                return outcome;
            };
            let Some(channel) = hashes.iter().position(|hash| *hash == Some(packet.channel)) else { return outcome };
            (packet, plaintext, channel as u8, None)
        }
    };
    let Some(view) = api::parse_data(&plaintext) else { return outcome };
    outcome.recognized = true;
    let session = session();
    let mut changed = false;

    let Ok(mut guard) = RADIO.lock() else { return outcome };
    let Some(radio) = guard.as_mut() else { return outcome };
    let local = radio.local;

    if packet.from == local {
        // Another node rebroadcast our packet: implicit ACK (ReliableRouter::sniffReceived).
        // Com ReliableRouter::perhapsGenerateImplicitAckForOwnOverheard: un veí ha
        // retransmès el nostre paquet (difusió o directe). Es comunica a l'app amb
        // un Routing NONE; per a un directe, l'ACK del destinatari pot arribar després.
        if let Some(index) = radio.waiting.iter().position(|item| item.id == packet.id) {
            let item = radio.waiting.swap_remove(index);
            log!("GuaitaMesh 2.1 | Meshtastic ACK implícit (retransmès per {:02x}) | id={:08x}", packet.relay_node, item.id);
            if item.from_phone {
                local_routing(session, local, item.id, item.channel, routing_error::NONE);
                changed = true;
            }
            if let Some(to) = item.text_to {
                store::delivery((store::Network::Meshtastic, store::Direction::Sent, to, item.id), store::Delivery::Relayed);
            }
        }
        drop(guard);
        if changed { notify(); }
        return outcome;
    }
    let now = seconds(radio);
    radio.seen.clear_old(now, 600);
    if radio.seen.check_and_add(packet.from, packet.id, now) {
        return outcome;
    }

    // XEdDSA: es verifica amb la clau coneguda o, si encara no en tenim, amb la que
    // anuncia el mateix NodeInfo (demostra que el remitent la posseeix). Una signatura
    // malformada o falsa descarta el paquet, com el firmware oficial.
    let announced = (view.port == port::NODEINFO).then(|| api::user_public_key(view.payload)).flatten();
    let known = owner::peer_key(packet.from);
    match api::verify_signature(&view, packet.from, packet.id, packet.to, known.as_ref().or(announced.as_ref())) {
        api::SignatureState::Invalid | api::SignatureState::Malformed => {
            log!("GuaitaMesh 2.1 | XEdDSA: signatura no vàlida de !{:08x}, paquet descartat", packet.from);
            drop(guard);
            if changed { notify(); }
            return outcome;
        }
        api::SignatureState::Valid => log!("GuaitaMesh 2.1 | XEdDSA: signatura vàlida de !{:08x}", packet.from),
        _ => {}
    }
    if view.port == port::NODEINFO {
        if let Some(key) = api::user_public_key(view.payload) {
            if owner::learn_key(packet.from, key) == owner::KeyLearn::New {
                log!("GuaitaMesh 2.1 | PKI: clau nova de !{:08x}", packet.from);
            }
        }
    }
    let names = (view.port == port::NODEINFO).then(|| api::user_names(view.payload))
        .flatten().and_then(|(long, short)| Owner::from_names(long, short));
    let hops = (packet.hop_start >= packet.hop_limit && packet.hop_start > 0).then(|| packet.hop_start - packet.hop_limit);
    if let Some(info) = owner::observe(packet.from, names, snr, hops, channel) {
        changed |= push_phone(session, info);
    }
    if owner::is_ignored(packet.from) {
        drop(guard);
        if changed { notify(); }
        return outcome;
    }
    let for_us = packet.to == local;
    if !for_us && packet.to != BROADCAST {
        drop(guard);
        if changed { notify(); }
        return outcome;
    }

    let meta = RxMeta {
        from: packet.from, to: packet.to, id: packet.id, channel,
        hop_limit: packet.hop_limit, hop_start: packet.hop_start, want_ack: packet.want_ack,
        rx_time: owner::epoch(), snr, rssi, relay_node: packet.relay_node, pki_key,
    };
    // Traceroute adreçat a nosaltres (TraceRouteModule::updateRoute): s'hi afegeix
    // el nostre SNR (i els salts desconeguts). Sense això, l'app mostra l'SNR de
    // l'últim salt de tornada com a desconegut. A una petició, a més, es respon.
    let mut traced = None;
    if for_us && view.port == port::TRACEROUTE {
        if let Some(mut route) = api::RouteDiscovery::decode(view.payload) {
            let towards = view.request_id == 0;
            route.update(hops, snr, towards, true, local);
            let encoded = route.encode();
            if towards && view.want_response {
                if let Some(reply) = api::data_bytes(port::TRACEROUTE, &encoded, false, packet.id) {
                    let hop_limit = owner::lora().hop_limit;
                    if enqueue(radio, packet.from, channel, random_id(), hop_limit, false, &reply, false).is_ok() {
                        log!("GuaitaMesh 2.1 | traceroute de !{:08x}: resposta a la cua", packet.from);
                    }
                }
            }
            traced = api::data_with_payload(&view, &encoded);
        }
    }
    let to_phone: &[u8] = traced.as_deref().unwrap_or(&plaintext);
    let app_key = (view.port == port::TEXT).then_some((
        store::Network::Meshtastic, store::Direction::Received, packet.from, packet.id,
    ));
    if let Some(frame) = api::packet_to_phone(&meta, to_phone) {
        if push_phone_keyed(session, frame, app_key) {
            changed = true;
            log!("GuaitaMesh P8 | Meshtastic rebut → app | port={} | {}", view.port,
                     if for_us { "directe" } else { "difusió" });
        }
    }
    if for_us && view.port == port::ROUTING {
        if let Some(item) = radio.waiting.iter().find(|item| item.id == view.request_id) {
            if let Some(to) = item.text_to {
                let state = if routing_succeeded(view.payload) { store::Delivery::Acknowledged } else { store::Delivery::Failed };
                store::delivery((store::Network::Meshtastic, store::Direction::Sent, to, item.id), state);
            }
        }
        radio.waiting.retain(|item| item.id != view.request_id);
    }
    if for_us && packet.want_ack && view.port != port::ROUTING {
        let ack = api::routing_data(packet.id, routing_error::NONE);
        let hops = owner::lora().hop_limit;
        let _ = enqueue(radio, packet.from, channel, random_id(), hops, false, &ack, false);
    }
    if view.port == port::NODEINFO && view.want_response {
        let allowed = radio.last_nodeinfo_reply.is_none_or(|at| at.elapsed() >= Duration::from_secs(60));
        if allowed {
            radio.last_nodeinfo_reply = Some(Instant::now());
            if let Some(data) = nodeinfo_data(radio, false, packet.id) {
                let hops = owner::lora().hop_limit;
                let _ = enqueue(radio, packet.from, channel, random_id(), hops, false, &data, false);
            }
        }
    }
    if view.port == port::TEXT {
        outcome.audible = Some((packet.from, packet.id));
        let (time_source, timestamp) = store::now();
        store::record(store::Message {
            network: store::Network::Meshtastic, direction: store::Direction::Received, flags: 0,
            // Sense PKI, un directe Meshtastic va xifrat amb la clau del canal.
            protection: if pki_key.is_some() { store::Protection::EndToEnd } else { owner::channel_protection(channel) },
            delivery: store::Delivery::None, id: packet.id, peer: packet.from,
            channel: if for_us { 0xff } else { channel },
            hops, rssi: Some(rssi), snr: Some(snr), time_source, timestamp,
            text: String::from_utf8_lossy(view.payload).into_owned(),
        });
    }
    drop(guard);
    if changed { notify(); }
    outcome
}

/// Directe amb canal 0 d'un node de qui no sabem la clau: el firmware oficial
/// respon PKI_UNKNOWN_PUBKEY perquè el remitent ho sàpiga i ens enviï el NodeInfo.
fn pki_unknown_key(data: &[u8], local: u32) {
    let Some(packet) = parse_lora_packet(data) else { return };
    if packet.channel != 0 || packet.to != local || packet.from == local || !packet.want_ack
        || data.len() <= crate::meshtastic::LORA_HEADER_SIZE + guaitamesh_meshtastic_pki::OVERHEAD
        || owner::peer_key(packet.from).is_some() {
        return;
    }
    let Ok(mut radio) = RADIO.lock() else { return };
    let Some(radio) = radio.as_mut() else { return };
    let now = seconds(radio);
    if radio.seen.check_and_add(packet.from, packet.id, now) { return; }
    log!("GuaitaMesh 2.1 | PKI: directe de !{:08x} sense clau coneguda → PKI_UNKNOWN_PUBKEY", packet.from);
    let reply = api::routing_data(packet.id, routing_error::PKI_UNKNOWN_PUBKEY);
    let hops = owner::lora().hop_limit;
    let _ = enqueue(radio, packet.from, 0, random_id(), hops, false, &reply, false);
    // Demana el NodeInfo (amb la clau) al remitent, com fa el firmware amb un node desconegut.
    if let Some(request) = nodeinfo_data(radio, true, 0) {
        let _ = enqueue(radio, packet.from, 0, random_id(), hops, false, &request, false);
    }
}

/// Un Routing sense `error_reason` (camp 3) o amb error 0 és un ACK.
fn routing_succeeded(payload: &[u8]) -> bool {
    match payload.iter().position(|byte| *byte == 0x18) {
        Some(index) => payload.get(index + 1) == Some(&0),
        None => true,
    }
}

/// Envia un text de difusió per un canal des del dispositiu (missatges ràpids).
/// També arriba a l'app, com un missatge enviat des d'aquest node.
pub fn send_channel_text(channel: u8, text: &str) -> Result<u32, u32> {
    let data = api::data_bytes(port::TEXT, text.as_bytes(), false, 0).ok_or(routing_error::TOO_LARGE)?;
    let mut guard = RADIO.lock().map_err(|_| 1u32)?;
    let radio = guard.as_mut().ok_or(1u32)?;
    let id = random_id();
    let hops = owner::lora().hop_limit;
    enqueue(radio, BROADCAST, channel, id, hops, false, &data, false)?;
    if let Some(item) = radio.queue.back_mut() { item.text_to = Some(BROADCAST); }
    let (time_source, timestamp) = store::now();
    store::record(store::Message {
        network: store::Network::Meshtastic, direction: store::Direction::Sent, flags: crate::mailbox::FLAG_READ,
        protection: owner::channel_protection(channel), delivery: store::Delivery::Pending, id, peer: BROADCAST,
        channel, hops: None, rssi: None, snr: None, time_source, timestamp, text: text.into(),
    });
    let meta = RxMeta { from: radio.local, to: BROADCAST, id, channel, rx_time: owner::epoch(), ..RxMeta::default() };
    let session = session();
    let key = (store::Network::Meshtastic, store::Direction::Sent, BROADCAST, id);
    let pushed = api::packet_to_phone(&meta, &data).is_some_and(|frame| push_phone_keyed(session, frame, Some(key)));
    drop(guard);
    if pushed { notify(); }
    Ok(id)
}

/// Directe PKI des del dispositiu (missatges ràpids). Sense la clau del
/// destinatari no s'envia (com el firmware oficial).
pub fn send_direct_text(to: u32, text: &str) -> Result<u32, u32> {
    let data = api::data_bytes(port::TEXT, text.as_bytes(), false, 0).ok_or(routing_error::TOO_LARGE)?;
    let mut guard = RADIO.lock().map_err(|_| 1u32)?;
    let radio = guard.as_mut().ok_or(1u32)?;
    let id = random_id();
    let hops = owner::lora().hop_limit;
    let sealed = owner::pki_encrypt(to, radio.local, id, &data, None)?;
    enqueue_pki(radio, to, id, hops, true, &sealed, false)?;
    if let Some(item) = radio.queue.back_mut() { item.text_to = Some(to); }
    let (time_source, timestamp) = store::now();
    store::record(store::Message {
        network: store::Network::Meshtastic, direction: store::Direction::Sent, flags: crate::mailbox::FLAG_READ,
        protection: store::Protection::EndToEnd, delivery: store::Delivery::Pending, id, peer: to,
        channel: 0xff, hops: None, rssi: None, snr: None, time_source, timestamp, text: text.into(),
    });
    let meta = RxMeta { from: radio.local, to, id, rx_time: owner::epoch(), pki_key: owner::peer_key(to), ..RxMeta::default() };
    let session = session();
    let key = (store::Network::Meshtastic, store::Direction::Sent, to, id);
    let pushed = api::packet_to_phone(&meta, &data).is_some_and(|frame| push_phone_keyed(session, frame, Some(key)));
    drop(guard);
    if pushed { notify(); }
    log!("GuaitaMesh 2.1 | directe PKI des del dispositiu a la cua | !{to:08x}");
    Ok(id)
}

/// Programa un NodeInfo nou (per exemple després de canviar el nom).
pub fn announce_soon() {
    if let Ok(mut radio) = RADIO.lock() {
        if let Some(radio) = radio.as_mut() {
            radio.next_nodeinfo = radio.next_nodeinfo.min(Instant::now() + Duration::from_secs(5));
        }
    }
}

/// Buida la cua d'emissió en canviar de xarxa.
pub fn clear_tx() {
    if let Ok(mut radio) = RADIO.lock() {
        if let Some(radio) = radio.as_mut() {
            // Els textos que no s'han pogut emetre queden marcats com a fallits a la bústia.
            for item in radio.queue.iter().chain(radio.waiting.iter()) {
                if let Some(to) = item.text_to {
                    store::delivery((store::Network::Meshtastic, store::Direction::Sent, to, item.id), store::Delivery::Cancelled);
                }
            }
            radio.queue.clear();
            radio.waiting.clear();
        }
    }
}
