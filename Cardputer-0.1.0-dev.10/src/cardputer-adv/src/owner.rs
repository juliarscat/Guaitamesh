use crate::meshtastic::{
    channel::Channel,
    phone_sync::{self, Answer, Contact, ContactChange, Local, Lora, Owner, OwnerAction, PhoneChannel, PositionSettings,
                 Profile, CHANNEL_SLOTS, CONTACT_SLOTS},
    rx::{RxChannel, RxChannelTable},
};
// Al Cardputer ADV, la NVS per defecte és compartida amb el Launcher i les altres
// aplicacions: GuaitaMesh hi desa les seves dades en una partició NVS pròpia.
#[cfg(not(feature = "cardputer-adv"))]
use esp_idf_svc::nvs::EspDefaultNvs;
#[cfg(feature = "cardputer-adv")]
use esp_idf_svc::nvs::EspCustomNvs as EspDefaultNvs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CONTACT_BYTES: usize = 46;
type Contacts = heapless::Vec<Contact, CONTACT_SLOTS>;
pub type Encoded = heapless::Vec<u8, { phone_sync::MAX_FRAME }>;

struct Settings {
    nvs: EspDefaultNvs,
    owner: Owner,
    channels: [PhoneChannel; CHANNEL_SLOTS],
    lora: Lora,
    position_secs: u32,
    /// Posició intel·ligent: (activada, distància mínima, interval mínim), valors en brut.
    smart: (bool, u32, u32),
    revision: u32,
    contacts: Contacts,
    passkey: Option<(u32, [u8; 8], Instant)>,
    pki: Pki,
}

const PKI_KEYS: usize = 32;

/// Identitat PKI pròpia i claus públiques apreses (TOFU: la primera clau que
/// anuncia un node és la que val; una clau diferent no la substitueix).
struct Pki {
    private: Option<[u8; 32]>,
    /// Clau pública calculada una sola vegada: X25519 és car en temps i en pila,
    /// i la sincronització amb l'app la demana moltes vegades des del fil BLE.
    public: Option<[u8; 32]>,
    keys: heapless::Vec<(u32, [u8; 32]), PKI_KEYS>,
    conflicts: heapless::Vec<u32, 8>,
}

impl Pki {
    fn public(&self) -> Option<[u8; 32]> {
        self.public
    }

    fn key(&self, node: u32) -> Option<[u8; 32]> {
        self.keys.iter().find(|(owner, _)| *owner == node).map(|(_, key)| *key)
    }
}

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);
static CLOCK: Mutex<Option<(u32, Instant)>> = Mutex::new(None);
static REBOOT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn init(nvs: EspDefaultNvs) -> Result<(), Box<dyn std::error::Error>> {
    let mut stored = [0; 41];
    let owner = match nvs.get_blob("owner-v1", &mut stored)? {
        // Nom per defecte del Cardputer (el del M5 és «GuaitaMesh» / «GM5»).
        None => Owner::from_names("GuaitaMesh Cardputer", "GMCP").unwrap_or_default(),
        Some(bytes) => {
            let (&len, names) = bytes.split_first().ok_or("nom Meshtastic desat invàlid")?;
            let (long, short) = names.split_at_checked(len as usize).ok_or("nom Meshtastic desat invàlid")?;
            Owner::from_names(std::str::from_utf8(long)?, std::str::from_utf8(short)?)
                .ok_or("nom Meshtastic desat invàlid")?
        }
    };
    let mut channels = std::array::from_fn(|i| PhoneChannel::default_at(i as u8));
    let mut bytes = [0; phone_sync::MAX_FRAME];
    for (index, slot) in channels.iter_mut().enumerate() {
        if let Some(record) = nvs.get_blob(&format!("ch{index}-v1"), &mut bytes)? {
            *slot = PhoneChannel::parse(record).filter(|channel| usize::from(channel.index) == index)
                .ok_or("canal Meshtastic desat invàlid")?;
        }
    }
    let mut lora_bytes = [0; 4];
    let lora = match nvs.get_blob("lora-v1", &mut lora_bytes)? {
        Some(bytes) => Lora::from_bytes(bytes).ok_or("configuració LoRa desada invàlida")?,
        // P7 only stored the preset.
        None => match nvs.get_u8("profile-v1")?.and_then(|code| Profile::from_code(code.into())) {
            Some(profile) => Lora { profile, ..Lora::default() },
            None if cfg!(feature = "thinknode-m5-v2") && nvs.get_blob("pki-v1", &mut [0; 32])?.is_none()
                && nvs.get_blob("owner-v1", &mut stored)?.is_none() => Lora::community(),
            None => Lora::default(),
        },
    };
    // Materialitza els valors implícits abans de crear la identitat.
    let mut nvs = nvs;
    if nvs.get_blob("lora-v1", &mut lora_bytes)?.is_none() {
        nvs.set_blob("lora-v1", &lora.to_bytes())?;
    }
    let position_secs = nvs.get_u32("possecs-v1")?.filter(|secs| *secs >= phone_sync::MIN_POSITION_SECS)
        .unwrap_or(phone_sync::DEFAULT_POSITION_SECS);
    let mut smart_bytes = [0u8; 9];
    let smart = match nvs.get_blob("possmart-v1", &mut smart_bytes)? {
        Some(bytes) if bytes.len() == 9 => (bytes[0] != 0, u32::from_le_bytes(bytes[1..5].try_into().unwrap()),
                                             u32::from_le_bytes(bytes[5..9].try_into().unwrap())),
        _ => (true, 0, 0),
    };
    let mut private = [0u8; 32];
    let private = nvs.get_blob("pki-v1", &mut private)?.filter(|bytes| bytes.len() == 32)
        .map(|bytes| <[u8; 32]>::try_from(bytes).unwrap());
    let mut keys = heapless::Vec::new();
    let mut stored_keys = [0u8; 36 * PKI_KEYS];
    if let Some(bytes) = nvs.get_blob("pkikeys-v1", &mut stored_keys)? {
        for item in bytes.chunks_exact(36) {
            let _ = keys.push((u32::from_le_bytes(item[..4].try_into().unwrap()), item[4..].try_into().unwrap()));
        }
    }
    let public = private.as_ref().map(guaitamesh_meshtastic_pki::public_key);
    let pki = Pki { private, public, keys, conflicts: heapless::Vec::new() };
    let mut owner = owner;
    owner.public_key = pki.public();
    let mut contacts = Contacts::new();
    let mut saved = [0; CONTACT_BYTES * CONTACT_SLOTS];
    if let Some(bytes) = nvs.get_blob("contacts-v1", &mut saved)? {
        if bytes.len() % CONTACT_BYTES != 0 { return Err("llista Meshtastic desada invàlida".into()); }
        for item in bytes.chunks_exact(CONTACT_BYTES) {
            let mut contact = Contact::new(u32::from_le_bytes(item[..4].try_into().unwrap()));
            contact.owner = read_contact_names(item).map(|mut owner| {
                owner.public_key = pki.key(contact.node);
                owner
            });
            contact.favorite = item[4] & 1 != 0;
            contact.ignored = item[4] & 2 != 0;
            let _ = contacts.push(contact);
        }
    }
    *SETTINGS.lock().map_err(|_| "configuració Meshtastic inaccessible")? =
        Some(Settings { nvs, owner, channels, lora, position_secs, smart, revision: 0, contacts, passkey: None, pki });
    Ok(())
}

fn read_contact_names(record: &[u8]) -> Option<Owner> {
    let long_end = record[6..42].iter().position(|byte| *byte == 0).unwrap_or(36);
    let short_end = record[42..46].iter().position(|byte| *byte == 0).unwrap_or(4);
    Owner::from_names(std::str::from_utf8(&record[6..6 + long_end]).ok()?,
                      std::str::from_utf8(&record[42..42 + short_end]).ok()?)
}

/// Hora UNIX rebuda de l'app (0 mentre no se n'ha rebut cap).
pub fn epoch() -> u32 {
    CLOCK.lock().ok().and_then(|clock| *clock)
        .map_or(0, |(base, since)| base.saturating_add(since.elapsed().as_secs() as u32))
}

static CLOCK_SOURCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

/// Font de l'hora actual (per marcar els missatges desats).
pub fn clock_source() -> crate::mailbox::TimeSource {
    match CLOCK_SOURCE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => crate::mailbox::TimeSource::Gps,
        3 => crate::mailbox::TimeSource::Rtc,
        _ => crate::mailbox::TimeSource::App,
    }
}

/// Hora del rellotge de bateria en arrencar (fins que el GPS o una app la refresquin).
pub fn set_epoch_rtc(epoch: u32) {
    set_epoch(epoch);
    if epoch > 1_600_000_000 {
        CLOCK_SOURCE.store(3, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Hora del GPS: té prioritat informativa sobre la de les apps.
pub fn set_epoch_gps(epoch: u32) {
    set_epoch(epoch);
    if epoch > 1_600_000_000 {
        CLOCK_SOURCE.store(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub fn set_epoch(epoch: u32) {
    if epoch > 1_600_000_000 {
        CLOCK_SOURCE.store(2, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut clock) = CLOCK.lock() {
            *clock = Some((epoch, Instant::now()));
        }
    }
}

pub fn reboot_due() -> bool {
    REBOOT.lock().ok().and_then(|at| *at).is_some_and(|at| Instant::now() >= at)
}

fn with<T>(f: impl FnOnce(&mut Settings) -> T) -> Option<T> {
    let mut state = SETTINGS.lock().ok()?;
    state.as_mut().map(f)
}

impl Settings {
    fn position_settings(&self) -> PositionSettings {
        PositionSettings {
            gps: crate::thinknode_m5_gps::enabled(),
            interval_secs: self.position_secs,
            smart: self.smart.0,
            smart_distance_m: self.smart.1,
            smart_interval_secs: self.smart.2,
            gps_update_secs: crate::thinknode_m5_gps::update_secs(),
        }
    }

    fn local(&self) -> Local {
        let own_position = crate::thinknode_m5_gps::fix().map(|fix| {
            crate::meshtastic::phone_api::position_payload(fix.lat_e7, fix.lon_e7, fix.altitude_m, epoch(), fix.satellites, 32)
        });
        Local {
            lora: self.lora,
            position: self.position_settings(),
            own_position,
            public_key: self.pki.public(),
            device_metrics: Some(device_metrics()),
        }
    }

    fn persist_keys(&mut self) {
        let mut bytes = std::vec::Vec::with_capacity(36 * self.pki.keys.len());
        for (node, key) in &self.pki.keys {
            bytes.extend_from_slice(&node.to_le_bytes());
            bytes.extend_from_slice(key);
        }
        if let Err(error) = self.nvs.set_blob("pkikeys-v1", &bytes) {
            log!("GuaitaMesh 2.1 | PKI: no s'han pogut desar les claus ({error})");
        }
    }

    fn forget_keys(&mut self, keep: impl Fn(u32) -> bool) {
        let before = self.pki.keys.len();
        self.pki.keys.retain(|(node, _)| keep(*node));
        self.pki.conflicts.retain(|node| keep(*node));
        if self.pki.keys.len() != before { self.persist_keys(); }
    }
}

/// `DeviceMetrics` propis a partir de les mesures reals.
pub fn device_metrics() -> heapless::Vec<u8, 32> {
    let battery = crate::thinknode_m5_power::battery();
    crate::meshtastic::phone_api::device_metrics(battery.meshtastic_level(), battery.millivolts(),
        crate::thinknode_m5_power::air_util_tx_percent(), crate::thinknode_m5_power::uptime_secs())
}

/// Crea la identitat PKI si encara no n'hi ha. Cal cridar-la amb el Bluetooth o
/// la ràdio en marxa: llavors `esp_fill_random` és un generador de maquinari.
pub fn ensure_identity() {
    let _ = with(|state| {
        if state.pki.private.is_some() {
            let public = state.pki.public().unwrap();
            let print = guaitamesh_meshtastic_pki::fingerprint(&public);
            log!("GuaitaMesh 2.1 | PKI Meshtastic | empremta {:02x}{:02x}{:02x}{:02x} | {} claus conegudes",
                     print[0], print[1], print[2], print[3], state.pki.keys.len());
            return;
        }
        let mut private = [0u8; 32];
        // SAFETY: buffer vàlid de 32 bytes.
        unsafe { esp_idf_sys::esp_fill_random(private.as_mut_ptr().cast(), private.len()) };
        guaitamesh_meshtastic_pki::clamp(&mut private);
        if state.nvs.set_blob("pki-v1", &private).is_ok() {
            state.pki.private = Some(private);
            state.pki.public = Some(guaitamesh_meshtastic_pki::public_key(&private));
            state.owner.public_key = state.pki.public();
            state.revision = state.revision.wrapping_add(1);
            log!("GuaitaMesh 2.1 | PKI Meshtastic | identitat nova creada");
        } else {
            log!("GuaitaMesh 2.1 | PKI Meshtastic | no s'ha pogut desar la identitat");
        }
        private.fill(0);
    });
}

/// Resultat d'aprendre la clau pública que anuncia un node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyLearn {
    New,
    Same,
    /// El node anuncia una clau diferent de la coneguda: es manté la coneguda.
    Conflict,
    Full,
}

pub fn learn_key(node: u32, key: [u8; 32]) -> KeyLearn {
    with(|state| {
        if key == [0u8; 32] { return KeyLearn::Full; }
        match state.pki.key(node) {
            Some(known) if known == key => KeyLearn::Same,
            Some(_) => {
                if !state.pki.conflicts.contains(&node) {
                    if state.pki.conflicts.is_full() { state.pki.conflicts.remove(0); }
                    let _ = state.pki.conflicts.push(node);
                    log!("GuaitaMesh 2.1 | PKI: !{node:08x} anuncia una clau DIFERENT de la coneguda; es manté la coneguda");
                }
                KeyLearn::Conflict
            }
            None => {
                if state.pki.keys.is_full() {
                    // Es descarta la clau d'un node que ja no és a la llista ni és preferit.
                    let contacts = &state.contacts;
                    let Some(index) = state.pki.keys.iter()
                        .position(|(owner, _)| !contacts.iter().any(|contact| contact.node == *owner))
                    else { return KeyLearn::Full };
                    state.pki.keys.remove(index);
                }
                let _ = state.pki.keys.push((node, key));
                state.persist_keys();
                KeyLearn::New
            }
        }
    }).unwrap_or(KeyLearn::Full)
}

/// Canals actius (índex, nom) per triar-los des de l'E-Ink.
pub fn channel_names() -> std::vec::Vec<(u8, String)> {
    with(|state| {
        let preset = state.lora.profile.name();
        state.channels.iter().filter(|channel| channel.role != 0).map(|channel| {
            let name = if channel.name.is_empty() { preset.to_string() } else { channel.name.to_string() };
            (channel.index, name)
        }).collect()
    }).unwrap_or_default()
}

/// Crea o edita un canal secundari de Meshtastic des de la UI del dispositiu.
/// La ranura 0 és la primària (la governa el perfil) i no s'hi pot tocar. La
/// clau fa les longituds que accepta l'app: 0, 1 (àlies), 16 o 32 bytes.
#[cfg(feature = "thinknode-m5-v2")]
pub fn set_channel(index: u8, name: &str, psk: &[u8]) -> bool {
    if index == 0 || usize::from(index) >= CHANNEL_SLOTS { return false; }
    // El secundari sense nom no passa la validació del protobuf en rellegir.
    if name.is_empty() { return false; }
    if !matches!(psk.len(), 0 | 1 | 16 | 32) { return false; }
    let Ok(name) = name.try_into() else { return false };
    let Some(psk) = heapless::Vec::from_slice(psk).ok() else { return false };
    let Ok(mut state) = SETTINGS.lock() else { return false };
    let Some(state) = state.as_mut() else { return false };
    let mut next = state.channels.clone();
    next[usize::from(index)] = PhoneChannel { index, role: 2, name, psk };
    if state.check_hashes(&next, state.lora.profile).is_err()
        || state.nvs.set_blob(&format!("ch{index}-v1"), &next[usize::from(index)].encode()).is_err() {
        return false;
    }
    state.channels = next;
    state.revision = state.revision.wrapping_add(1);
    true
}

/// Node conegut, per a la pantalla.
pub struct NodeView {
    pub node: u32,
    pub long: String,
    pub short: String,
    pub last_heard: u32,
    pub snr: i8,
    pub hops: Option<u8>,
    pub favorite: bool,
    pub key_known: bool,
    pub key_conflict: bool,
}

/// Nodes coneguts, preferits primer i després per activitat.
pub fn nodes() -> std::vec::Vec<NodeView> {
    let mut list: std::vec::Vec<NodeView> = with(|state| state.contacts.iter().map(|contact| NodeView {
        node: contact.node,
        long: contact.owner.as_ref().map_or(String::new(), |owner| owner.long.to_string()),
        short: contact.owner.as_ref().map_or(String::new(), |owner| owner.short.to_string()),
        last_heard: contact.last_heard,
        snr: contact.snr,
        hops: contact.hops,
        favorite: contact.favorite,
        key_known: state.pki.key(contact.node).is_some(),
        key_conflict: state.pki.conflicts.contains(&contact.node),
    }).collect()).unwrap_or_default();
    list.sort_by_key(|node| (!node.favorite, std::cmp::Reverse(node.last_heard)));
    list
}

pub fn node_count() -> usize {
    with(|state| state.contacts.len()).unwrap_or(0)
}

/// Empremta curta de la clau pública pròpia.
pub fn pki_fingerprint() -> Option<[u8; 4]> {
    with(|state| state.pki.public().map(|public| guaitamesh_meshtastic_pki::fingerprint(&public))).flatten()
}

pub fn peer_key(node: u32) -> Option<[u8; 32]> {
    with(|state| state.pki.key(node)).flatten()
}

#[allow(dead_code)]
pub fn key_conflict(node: u32) -> bool {
    with(|state| state.pki.conflicts.contains(&node)).unwrap_or(false)
}

/// Signatura XEdDSA (Meshtastic 2.8) amb la identitat pròpia. `Z` aleatori del maquinari.
pub fn xeddsa_sign(message: &[u8]) -> Option<[u8; 64]> {
    with(|state| {
        let private = state.pki.private?;
        let mut z = [0u8; 64];
        // SAFETY: buffer vàlid de 64 bytes.
        unsafe { esp_idf_sys::esp_fill_random(z.as_mut_ptr().cast(), z.len()) };
        Some(guaitamesh_meshtastic_pki::xeddsa::sign(&private, message, &z))
    }).flatten()
}

/// Desxifra un directe PKI amb la clau coneguda del remitent.
pub fn pki_decrypt(from: u32, id: u32, data: &[u8]) -> Option<(std::vec::Vec<u8>, [u8; 32])> {
    with(|state| {
        let private = state.pki.private?;
        let key = state.pki.key(from)?;
        guaitamesh_meshtastic_pki::decrypt(&private, &key, from, id, data).ok().map(|clear| (clear, key))
    }).flatten()
}

/// Xifra un directe PKI cap a `to`. Error de routing si no és possible.
pub fn pki_encrypt(to: u32, from: u32, id: u32, data: &[u8], expected: Option<[u8; 32]>) -> Result<std::vec::Vec<u8>, u32> {
    with(|state| {
        let private = state.pki.private.ok_or(34u32)?; // PKI_FAILED.
        let key = state.pki.key(to).ok_or(39u32)?; // PKI_SEND_FAIL_PUBLIC_KEY.
        if expected.is_some_and(|expected| expected != [0u8; 32] && expected != key) {
            return Err(34); // L'app espera una altra clau: no s'envia.
        }
        let mut extra = [0u8; 4];
        // SAFETY: buffer vàlid de 4 bytes. Nonce extra aleatori per paquet.
        unsafe { esp_idf_sys::esp_fill_random(extra.as_mut_ptr().cast(), extra.len()) };
        guaitamesh_meshtastic_pki::encrypt(&private, &key, from, id, u32::from_le_bytes(extra), data).map_err(|_| 34)
    }).unwrap_or(Err(34))
}

pub fn snapshot(node: u32, nonce: u32, index: u32) -> Option<Encoded> {
    with(|state| {
        let local = state.local();
        phone_sync::snapshot_with_settings(node, nonce, index, &state.owner, &state.channels, &local, &state.contacts)
    })?
}

/// Configuració de posició vigent (per a la posició intel·ligent).
pub fn position_settings() -> PositionSettings {
    with(|state| state.position_settings()).unwrap_or_default()
}

pub fn position_interval() -> u32 {
    with(|state| state.position_secs).unwrap_or(phone_sync::DEFAULT_POSITION_SECS)
}

/// Bits de precisió de la posició al canal primari: 13 (uns 2,9 km) si fa servir
/// la clau pública per defecte, com el firmware oficial; completa si no.
pub fn primary_position_precision() -> u32 {
    with(|state| if state.channels[0].psk.as_slice() == [1] { 13 } else { 32 }).unwrap_or(13)
}

pub fn lora() -> Lora {
    with(|state| state.lora).unwrap_or_default()
}

#[cfg(feature = "thinknode-m5-v2")]
pub fn use_profile(profile: Profile) -> bool {
    let Ok(mut state) = SETTINGS.lock() else { return false };
    let Some(state) = state.as_mut() else { return false };
    let lora = if profile == Profile::SfNarrow { Lora::community() } else { Lora::default() };
    if state.check_hashes(&state.channels, profile).is_err()
        || state.nvs.set_blob("lora-v1", &lora.to_bytes()).is_err() {
        return false;
    }
    state.lora = lora;
    state.revision = state.revision.wrapping_add(1);
    true
}

#[cfg(feature = "thinknode-m5-v2")]
pub fn add_community_channel(option: usize) -> bool {
    let (name, alias) = [("Barcelona", 1), ("Test", 2), ("Bots", 2)][option];
    let Ok(mut state) = SETTINGS.lock() else { return false };
    let Some(state) = state.as_mut() else { return false };
    if state.lora.profile != Profile::SfNarrow { return false; }
    if let Some(channel) = state.channels.iter().find(|channel| channel.role != 0 && channel.name.as_str() == name) {
        return channel.psk.as_slice() == [alias];
    }
    let Some(index) = (1..CHANNEL_SLOTS).find(|index| state.channels[*index].role == 0) else { return false };
    let mut next = state.channels.clone();
    next[index] = PhoneChannel {
        index: index as u8,
        role: 2,
        name: name.try_into().unwrap(),
        psk: heapless::Vec::from_slice(&[alias]).unwrap(),
    };
    if state.check_hashes(&next, state.lora.profile).is_err()
        || state.nvs.set_blob(&format!("ch{index}-v1"), &next[index].encode()).is_err() {
        return false;
    }
    state.channels = next;
    state.revision = state.revision.wrapping_add(1);
    true
}

pub fn profile() -> Profile {
    lora().profile
}

pub fn owner() -> Owner {
    with(|state| {
        let mut owner = state.owner.clone();
        owner.public_key = state.pki.public();
        owner
    }).unwrap_or_default()
}

pub fn revision() -> u32 {
    with(|state| state.revision).unwrap_or_default()
}

/// Clau per defecte de Meshtastic (`AQ==` expandida), pública a tothom.
const DEFAULT_PSK: [u8; 16] = [0xd4, 0xf1, 0xbb, 0x3a, 0x20, 0x29, 0x07, 0x59,
                               0xf0, 0xbc, 0xff, 0xab, 0xcf, 0x4e, 0x69, 0x01];

/// Protecció real d'un canal segons la seva clau.
pub fn channel_protection(index: u8) -> crate::mailbox::Protection {
    use crate::mailbox::Protection;
    with(|state| {
        let psk = state.channels.get(usize::from(index))?.psk.as_slice();
        Some(match psk.len() {
            0 => Protection::Plain,
            // Índex de clau: 1–10 són variants de la clau per defecte, publicada.
            1 => if psk[0] == 0 { Protection::Plain } else { Protection::PublicKey },
            _ if psk == &DEFAULT_PSK[..] => Protection::PublicKey,
            _ => Protection::ChannelKey,
        })
    }).flatten().unwrap_or(Protection::Unknown)
}

pub fn radio_channel(index: u8) -> Option<Channel> {
    with(|state| state.channels.get(index as usize)?.radio_channel(state.lora.profile))?
}

pub fn radio_channels() -> (RxChannelTable, [Option<u8>; CHANNEL_SLOTS]) {
    let mut table = RxChannelTable::new();
    let mut hashes = [None; CHANNEL_SLOTS];
    with(|state| {
        for (index, stored) in state.channels.iter().enumerate() {
            if let Some(channel) = stored.radio_channel(state.lora.profile) {
                hashes[index] = Some(channel.hash());
                table.add(RxChannel::new(channel.name_str(), channel.key.clone()));
            }
        }
    });
    (table, hashes)
}

/// Registra un paquet rebut d'un node remot (darrera escolta, SNR i salts).
/// Retorna el NodeInfo per a l'app només quan el node és nou o ha canviat de nom. Els nodes nous substitueixen el
/// node no preferit escoltat fa més temps quan la llista és plena.
pub fn observe(node: u32, owner: Option<Owner>, snr: i8, hops: Option<u8>, channel: u8) -> Option<Encoded> {
    let now = epoch();
    with(|state| {
        let position = state.contacts.iter().position(|contact| contact.node == node);
        let (index, mut persist) = match position {
            Some(index) => (index, false),
            None => {
                if state.contacts.is_full() {
                    let oldest = state.contacts.iter().enumerate()
                        .filter(|(_, contact)| !contact.favorite)
                        .min_by_key(|(_, contact)| contact.last_heard)?.0;
                    state.contacts.remove(oldest);
                }
                state.contacts.push(Contact::new(node)).ok()?;
                (state.contacts.len() - 1, true)
            }
        };
        let trusted = state.pki.key(node);
        let contact = &mut state.contacts[index];
        if let Some(mut owner) = owner {
            // Només es mostra a l'app la clau acceptada, mai la que s'acaba d'anunciar.
            owner.public_key = trusted;
            if contact.owner.as_ref() != Some(&owner) {
                contact.owner = Some(owner);
                persist = true;
            }
        }
        contact.last_heard = now;
        contact.snr = snr;
        contact.hops = hops;
        contact.channel = channel;
        let info = contact.radio_info();
        if persist {
            let contacts = state.contacts.clone();
            let _ = state.persist_contacts(contacts);
        }
        persist.then_some(info)
    })?
}

pub fn is_ignored(node: u32) -> bool {
    with(|state| state.contacts.iter().any(|entry| entry.node == node && entry.ignored)).unwrap_or(false)
}

pub fn cancel_session() {
    with(|state| state.passkey = None);
}

impl Settings {
    fn persist_contacts(&mut self, contacts: Contacts) -> Result<(), ()> {
        let mut bytes = heapless::Vec::<u8, { CONTACT_BYTES * CONTACT_SLOTS }>::new();
        for entry in &contacts {
            let mut item = [0; CONTACT_BYTES];
            item[..4].copy_from_slice(&entry.node.to_le_bytes());
            item[4] = u8::from(entry.favorite) | (u8::from(entry.ignored) << 1);
            if let Some(owner) = &entry.owner {
                item[6..6 + owner.long.len()].copy_from_slice(owner.long.as_bytes());
                item[42..42 + owner.short.len()].copy_from_slice(owner.short.as_bytes());
            }
            bytes.extend_from_slice(&item).map_err(|_| ())?;
        }
        self.nvs.set_blob("contacts-v1", &bytes).map_err(|_| ())?;
        self.contacts = contacts;
        Ok(())
    }

    fn check_hashes(&self, channels: &[PhoneChannel; CHANNEL_SLOTS], profile: Profile) -> Result<(), ()> {
        let mut seen = [false; 256];
        for channel in channels.iter().filter_map(|channel| channel.radio_channel(profile)) {
            let entry = &mut seen[channel.hash() as usize];
            if *entry { return Err(()); }
            *entry = true;
        }
        Ok(())
    }

    fn set(&mut self, action: &OwnerAction, local: u32) -> Result<(), ()> {
        match action {
            OwnerAction::Set(owner) => {
                let mut owner = owner.clone();
                owner.public_key = self.pki.public(); // L'app no pot canviar la clau amb el nom.
                let owner = &owner;
                if self.owner != *owner {
                    let mut blob = heapless::Vec::<u8, 41>::new();
                    blob.push(owner.long.len() as u8).map_err(|_| ())?;
                    blob.extend_from_slice(owner.long.as_bytes()).map_err(|_| ())?;
                    blob.extend_from_slice(owner.short.as_bytes()).map_err(|_| ())?;
                    self.nvs.set_blob("owner-v1", &blob).map_err(|_| ())?;
                    self.owner = owner.clone();
                    self.revision = self.revision.wrapping_add(1);
                }
            }
            OwnerAction::SetChannel(channel) => {
                let index = channel.index as usize;
                if self.channels[index] != *channel {
                    let mut next = self.channels.clone();
                    next[index] = channel.clone();
                    self.check_hashes(&next, self.lora.profile)?;
                    self.nvs.set_blob(&format!("ch{index}-v1"), &channel.encode()).map_err(|_| ())?;
                    self.channels = next;
                    self.revision = self.revision.wrapping_add(1);
                }
            }
            OwnerAction::SetLora(lora) => {
                self.check_hashes(&self.channels, lora.profile)?;
                if self.lora != *lora {
                    self.nvs.set_blob("lora-v1", &lora.to_bytes()).map_err(|_| ())?;
                    self.lora = *lora;
                    self.revision = self.revision.wrapping_add(1);
                }
            }
            OwnerAction::Contact(node, change) if *node != local => {
                let mut contacts = self.contacts.clone();
                let index = contacts.iter().position(|entry| entry.node == *node).ok_or(())?;
                match change {
                    ContactChange::Remove => {
                        let node = contacts[index].node;
                        contacts.remove(index);
                        // Eliminar el node permet acceptar-ne una clau nova deliberadament.
                        self.forget_keys(|owner| owner != node);
                    }
                    ContactChange::Favorite(value) => contacts[index].favorite = *value,
                    ContactChange::Ignore(value) => contacts[index].ignored = *value,
                }
                self.persist_contacts(contacts)?;
            }
            OwnerAction::SetPosition(position) => {
                if position.interval_secs != self.position_secs {
                    self.nvs.set_u32("possecs-v1", position.interval_secs).map_err(|_| ())?;
                    self.position_secs = position.interval_secs;
                }
                let smart = (position.smart, position.smart_distance_m, position.smart_interval_secs);
                if smart != self.smart {
                    let mut blob = [0u8; 9];
                    blob[0] = u8::from(smart.0);
                    blob[1..5].copy_from_slice(&smart.1.to_le_bytes());
                    blob[5..9].copy_from_slice(&smart.2.to_le_bytes());
                    self.nvs.set_blob("possmart-v1", &blob).map_err(|_| ())?;
                    self.smart = smart;
                }
                crate::thinknode_m5_gps::set_update_secs(position.gps_update_secs);
                crate::thinknode_m5_gps::set_enabled(position.gps);
            }
            OwnerAction::SetTime(epoch) => set_epoch(*epoch),
            OwnerAction::Transaction => {}
            OwnerAction::Reboot(seconds) => {
                let delay = Duration::from_secs((*seconds).clamp(1, 60) as u64);
                *REBOOT.lock().map_err(|_| ())? = Some(Instant::now() + delay);
            }
            OwnerAction::NodeDbReset => {
                let kept: Contacts = self.contacts.iter().filter(|contact| contact.favorite).cloned().collect();
                let nodes: std::vec::Vec<u32> = kept.iter().map(|contact| contact.node).collect();
                self.forget_keys(|owner| nodes.contains(&owner));
                self.persist_contacts(kept)?;
            }
            _ => return Err(()),
        }
        Ok(())
    }
}

/// Atén una ordre d'administració local de l'app aparellada. Com el firmware
/// oficial (AdminModule, `mp.from == 0`), l'autenticació és el vincle BLE amb
/// PIN; la clau de sessió es lliura a les respostes perquè l'app la reutilitzi.
pub fn handle(payload: &[u8], node: u32, session: u32) -> Option<(Encoded, Encoded)> {
    let position = with(|state| state.position_settings())?;
    let (request, action, _provided) = phone_sync::owner_request(payload, node, position)?;
    let mut state = SETTINGS.lock().ok()?;
    let state = state.as_mut()?;
    let valid_key = state.passkey
        .filter(|(origin, _, created)| *origin == session && created.elapsed() < Duration::from_secs(300))
        .map(|(_, key, _)| key);
    let key = valid_key.unwrap_or_else(|| {
        let mut key = [0; 8];
        unsafe { esp_idf_sys::esp_fill_random(key.as_mut_ptr().cast(), key.len()) };
        state.passkey = Some((session, key, Instant::now()));
        key
    });
    let mut error = 0;
    if !action.is_get() {
        if matches!(action, OwnerAction::Unsupported(_) | OwnerAction::InvalidEdit) || state.set(&action, node).is_err() {
            error = 32; // BAD_REQUEST.
        }
        if !matches!(action, OwnerAction::Transaction) {
            log!("GuaitaMesh P8 | edició local Meshtastic | {} | estat={error}", action.label());
        }
    }
    let channel = match &action {
        OwnerAction::GetChannel(index) => {
            let found = state.channels.get(*index as usize);
            if found.is_none() { error = 32; }
            found.map(|channel| channel.for_app(state.lora.profile))
        }
        _ => None,
    };
    let id = unsafe { esp_idf_sys::esp_random() }.max(1);
    let local = state.local();
    let answer = Answer { owner: &state.owner, channel: channel.as_ref(), local: &local };
    Some((
        crate::meshtastic::phone_api::queue_status(request, 0, 8, 8),
        phone_sync::settings_reply(node, id, request, &action, &answer, &key, error),
    ))
}
