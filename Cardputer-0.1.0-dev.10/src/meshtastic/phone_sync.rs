//! Meshtastic PhoneAPI: sincronització de configuració, nodes i administració local.
//!
//! P8 amplia la instantània de P7 amb totes les seccions de Config i ModuleConfig,
//! perfils LoRa amb potència i salts, i les peticions d'administració que les
//! apps oficials fan en obrir o desar la configuració.

use super::phone_api::{empty_module_config, MAX_FROM_RADIO, MODULE_CONFIGS};
use super::protobuf::{ProtobufDecoder, ProtobufEncoder};
use core::fmt::Write;
use heapless::{String, Vec};

pub const MAX_FRAME: usize = MAX_FROM_RADIO;
type Encoder = ProtobufEncoder<MAX_FRAME>;

const MY_INFO: u32 = 3;
const NODE_INFO: u32 = 4;
const CONFIG: u32 = 5;
const CONFIG_COMPLETE: u32 = 7;
const CHANNEL: u32 = 10;
const METADATA: u32 = 13;
pub const CONFIG_ONLY_NONCE: u32 = 69_420; // PhoneAPI.h SPECIAL_NONCE_ONLY_CONFIG.
pub const NODES_ONLY_NONCE: u32 = 69_421; // PhoneAPI.h SPECIAL_NONCE_ONLY_NODES.
const THINKNODE_M5: u64 = 107;
const CLIENT_MUTE: u64 = 1;
pub const NODE_INFO_INTERVAL_SECS: u32 = 3 * 3600;

/// Versió que s'anuncia a les apps Meshtastic (`DeviceMetadata.firmware_version`).
/// Les apps n'extreuen el primer `x.y.z` per decidir quines funcions ofereixen
/// (`Capabilities.kt`): **2.6.0** és el nivell de l'API que GuaitaMesh
/// implementa de veritat (sense signatures 2.8, configuració LoRa en calent,
/// OTA, etc.). El sufix identifica el firmware real i la seva versió.
pub const FIRMWARE_VERSION: &str = concat!("2.6.0-guaitamesh-", env!("CARGO_PKG_VERSION"));

pub fn request_nonce(payload: &[u8]) -> Option<u32> {
    let mut decoder = ProtobufDecoder::new(payload);
    if decoder.read_tag()? != (3, 0) {
        return None;
    }
    let nonce = u32::try_from(decoder.read_varint()?).ok()?;
    (!decoder.has_more()).then_some(nonce)
}

// Snapshot layout for a full configuration request.
const FIRST_CHANNEL: u32 = 3;
const FIRST_CONFIG: u32 = FIRST_CHANNEL + CHANNEL_SLOTS as u32; // 11
const CONFIG_SECTIONS: u32 = 9; // device … sessionkey.
const FIRST_MODULE: u32 = FIRST_CONFIG + CONFIG_SECTIONS; // 20
const FIRST_NODE: u32 = FIRST_MODULE + MODULE_CONFIGS; // 33

pub fn snapshot_frame(node: u32, nonce: u32, index: u32) -> Option<Vec<u8, MAX_FRAME>> {
    snapshot_with_settings(node, nonce, index, &Owner::default(),
                           &core::array::from_fn(|i| PhoneChannel::default_at(i as u8)), &Local::default(), &[])
}

pub fn snapshot_with_settings(node: u32, nonce: u32, index: u32, owner: &Owner,
                              channels: &[PhoneChannel; CHANNEL_SLOTS], local: &Local, contacts: &[Contact]) -> Option<Vec<u8, MAX_FRAME>> {
    let nodes = contacts.len() as u32;
    let index = if nonce == NODES_ONLY_NONCE {
        match index {
            0 => 1,
            index if index <= nodes => FIRST_NODE + index - 1,
            index if index == nodes + 1 => u32::MAX,
            _ => return None,
        }
    } else if index >= FIRST_NODE {
        let with_nodes = if nonce == CONFIG_ONLY_NONCE { 0 } else { nodes };
        match index - FIRST_NODE {
            offset if offset < with_nodes => index,
            offset if offset == with_nodes => u32::MAX,
            _ => return None,
        }
    } else {
        index
    };
    let mut body = Encoder::new();
    let mut frame = Encoder::new();
    let field = match index {
        0 => {
            body.write_varint_field(1, node.into());
            body.write_varint_field(15, 1 + u64::from(nodes));
            MY_INFO
        }
        1 => {
            body.write_varint_field(1, node.into());
            body.write_bytes_field(2, &owner_fields(node, owner).finish());
            if let Some(position) = &local.own_position { body.write_bytes_field(3, position); }
            if let Some(metrics) = &local.device_metrics { body.write_bytes_field(6, metrics); }
            NODE_INFO
        }
        2 => {
            body.write_bytes_field(1, FIRMWARE_VERSION.as_bytes());
            body.write_bool_field(5, true);
            body.write_varint_field(7, CLIENT_MUTE);
            body.write_varint_field(9, THINKNODE_M5);
            body.write_bool_field(11, true); // hasPKC: missatges directes PKI.
            METADATA
        }
        FIRST_CHANNEL..FIRST_CONFIG => {
            frame.write_bytes_field(CHANNEL, &channels[(index - FIRST_CHANNEL) as usize].for_app(local.lora.profile).encode());
            return Some(frame.finish());
        }
        FIRST_CONFIG..FIRST_MODULE => {
            frame.write_bytes_field(CONFIG, &config_section(index - FIRST_CONFIG, local)?);
            return Some(frame.finish());
        }
        FIRST_MODULE..FIRST_NODE => return Some(empty_module_config(index - FIRST_MODULE + 1)),
        u32::MAX => {
            frame.write_tag(CONFIG_COMPLETE, 0);
            frame.write_varint(nonce.into());
            return Some(frame.finish());
        }
        index => return contacts.get((index - FIRST_NODE) as usize).map(Contact::radio_info),
    };
    frame.write_bytes_field(field, &body.finish()).then(|| frame.finish())
}

/// `Config` amb la secció `kind` (enum AdminMessage.ConfigType: DEVICE=0 … SESSIONKEY=8).
pub fn config_section(kind: u32, local: &Local) -> Option<Vec<u8, MAX_FRAME>> {
    if kind == 5 {
        return Some(local.lora.config());
    }
    if kind == 1 {
        return Some(local.position.config());
    }
    let mut section = Encoder::new();
    match kind {
        0 => {
            section.write_varint_field(1, CLIENT_MUTE);
            section.write_varint_field(7, NODE_INFO_INTERVAL_SECS.into());
        }
        6 => { section.write_bool_field(1, true); } // Bluetooth enabled, RANDOM_PIN.
        7 => {
            // SecurityConfig: només la clau pública. La privada no surt mai del dispositiu.
            if let Some(key) = &local.public_key { section.write_bytes_field(1, key); }
        }
        2..=4 | 8 => {}
        _ => return None,
    }
    let section = section.finish();
    let mut config = Encoder::new();
    config.write_tag(kind + 1, 2);
    config.write_varint(section.len() as u64);
    config.write_raw(&section);
    Some(config.finish())
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Owner {
    pub long: heapless::String<36>,
    pub short: heapless::String<4>,
    /// Clau pública X25519 (PKI) anunciada al camp `User.public_key`.
    pub public_key: Option<[u8; 32]>,
}

impl Owner {
    pub fn from_names(long: &str, short: &str) -> Option<Self> {
        fn valid(name: &str) -> bool {
            !name.trim().is_empty() && !name.chars().any(char::is_control)
        }
        if !valid(long) || !valid(short) {
            return None;
        }
        Some(Self { long: long.try_into().ok()?, short: short.try_into().ok()?, public_key: None })
    }
}

impl Default for Owner {
    fn default() -> Self {
        Self::from_names("GuaitaMesh", "GM5").expect("fixed names fit")
    }
}

pub const CHANNEL_SLOTS: usize = 8;
pub const CONTACT_SLOTS: usize = 16;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PhoneChannel {
    pub index: u8,
    pub role: u8,
    pub name: String<11>,
    pub psk: Vec<u8, 32>,
}

impl PhoneChannel {
    pub fn default_at(index: u8) -> Self {
        Self {
            index,
            role: u8::from(index == 0),
            name: String::new(),
            psk: if index == 0 { Vec::from_slice(&[1]).unwrap() } else { Vec::new() },
        }
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut reader = ProtobufDecoder::new(bytes);
        let mut channel = Self::default_at(0);
        channel.role = 0;
        channel.psk.clear();
        while reader.has_more() {
            match reader.read_tag()? {
                (1, 0) => channel.index = u8::try_from(reader.read_varint()?).ok()?,
                (3, 0) => channel.role = u8::try_from(reader.read_varint()?).ok()?,
                (2, 2) => {
                    let mut settings = ProtobufDecoder::new(reader.read_bytes()?);
                    while settings.has_more() {
                        match settings.read_tag()? {
                            (2, 2) => channel.psk = Vec::from_slice(settings.read_bytes()?).ok()?,
                            (3, 2) => channel.name = core::str::from_utf8(settings.read_bytes()?).ok()?.try_into().ok()?,
                            (8, 0) if settings.read_varint()? == 0 => {},
                            (8, 0) => return None,
                            (_, wire) if settings.skip_field(wire) => {},
                            _ => return None,
                        }
                    }
                }
                (_, wire) if reader.skip_field(wire) => {},
                _ => return None,
            }
        }
        let role_ok = if channel.index == 0 { channel.role == 1 } else { matches!(channel.role, 0 | 2) };
        let key_ok = matches!(channel.psk.len(), 0 | 1 | 16 | 32);
        (usize::from(channel.index) < CHANNEL_SLOTS && role_ok && key_ok &&
          !channel.name.chars().any(char::is_control) &&
          (channel.index == 0 || channel.role == 0 || !channel.name.is_empty())).then_some(channel)
    }

    pub fn for_app(&self, profile: Profile) -> Self {
        let mut channel = self.clone();
        if self.index == 0 && self.name.is_empty() && profile == Profile::SfNarrow {
            channel.name = profile.name().try_into().unwrap();
        }
        channel
    }

    pub fn encode(&self) -> Vec<u8, MAX_FRAME> {
        let mut body = Encoder::new();
        body.write_varint_field(1, self.index.into());
        if self.role != 0 {
            let mut settings = Encoder::new();
            settings.write_bytes_field(2, &self.psk);
            settings.write_bytes_field(3, self.name.as_bytes());
            let settings = settings.finish();
            if settings.is_empty() {
                body.write_tag(2, 2);
                body.write_varint(0);
            } else {
                body.write_bytes_field(2, &settings);
            }
            body.write_varint_field(3, self.role.into());
        }
        body.finish()
    }

    pub fn radio_channel(&self, preset: Profile) -> Option<super::channel::Channel> {
        use super::channel::{Channel, ChannelKey};
        if self.role == 0 { return None; }
        let mut channel = Channel::new(self.index);
        let name = if self.name.is_empty() { preset.name() } else { self.name.as_str() };
        channel.name = Vec::from_slice(name.as_bytes()).ok()?;
        channel.key = match self.psk.as_slice() {
            [] | [0] => ChannelKey::None,
            [alias] => {
                let ChannelKey::Aes128(mut raw) = ChannelKey::default_key() else { return None };
                raw[15] = raw[15].wrapping_add(alias.wrapping_sub(1));
                ChannelKey::Aes128(raw)
            }
            key => ChannelKey::from_bytes(key),
        };
        Some(channel)
    }
}

/// Presets EU_868 d'amplada 250 kHz i CR 4/5: comparteixen l'única ranura
/// de 869,525 MHz de la subbanda 869,4–869,65 MHz.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(u8)]
pub enum Profile {
    #[default]
    LongFast = 0,
    MediumSlow = 3,
    MediumFast = 4,
    ShortSlow = 5,
    ShortFast = 6,
    SfNarrow = 128,
}

impl Profile {
    pub fn from_code(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::LongFast),
            3 => Some(Self::MediumSlow),
            4 => Some(Self::MediumFast),
            5 => Some(Self::ShortSlow),
            6 => Some(Self::ShortFast),
            128 => Some(Self::SfNarrow),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::LongFast => "LongFast",
            Self::MediumSlow => "MediumSlow",
            Self::MediumFast => "MediumFast",
            Self::ShortSlow => "ShortSlow",
            Self::ShortFast => "ShortFast",
            Self::SfNarrow => "SFNarrow",
        }
    }

    pub fn spreading_factor(self) -> u8 {
        match self {
            Self::LongFast => 11,
            Self::MediumSlow => 10,
            Self::MediumFast => 9,
            Self::ShortSlow => 8,
            Self::ShortFast | Self::SfNarrow => 7,
        }
    }
}

/// Potència conduïda de GuaitaMesh quan l'app deixa `tx_power = 0`:
/// es manté el valor validat a P4TX–P7.
pub const DEFAULT_TX_DBM: i8 = 0;
pub const MAX_TX_DBM: i8 = 22;
pub const DEFAULT_HOP_LIMIT: u8 = 3;

/// Configuració LoRa que l'app pot editar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lora {
    pub profile: Profile,
    /// 0 = valor per defecte de GuaitaMesh; 1–22 dBm conduïts.
    pub tx_power: i8,
    pub hop_limit: u8,
    pub tx_enabled: bool,
}

impl Default for Lora {
    fn default() -> Self {
        Self { profile: Profile::LongFast, tx_power: 0, hop_limit: DEFAULT_HOP_LIMIT, tx_enabled: true }
    }
}

impl Lora {
    pub fn community() -> Self {
        Self { profile: Profile::SfNarrow, tx_power: 22, ..Self::default() }
    }

    pub fn effective_dbm(self) -> i8 {
        if self.tx_power <= 0 { DEFAULT_TX_DBM } else { self.tx_power.min(MAX_TX_DBM) }
    }

    /// Accepta un `Config{lora}` de l'app. Rebutja regions diferents d'EU_868,
    /// paràmetres manuals, desplaçaments de freqüència i la supressió del cicle de treball.
    pub fn from_config(bytes: &[u8]) -> Option<Self> {
        let mut outer = ProtobufDecoder::new(bytes);
        if outer.read_tag()? != (6, 2) { return None; }
        let mut lora = ProtobufDecoder::new(outer.read_bytes()?);
        if outer.has_more() { return None; }
        let mut result = Self { tx_enabled: false, hop_limit: DEFAULT_HOP_LIMIT, ..Self::default() };
        let (mut region, mut use_preset) = (0, false);
        let (mut bandwidth, mut sf, mut cr, mut frequency) = (0, 0, 0, 0);
        let mut preset = 0;
        while lora.has_more() {
            match lora.read_tag()? {
                (1, 0) => use_preset = lora.read_varint()? == 1,
                (2, 0) => preset = lora.read_varint()?,
                (3, 0) => bandwidth = lora.read_varint()?,
                (4, 0) => sf = lora.read_varint()?,
                (5, 0) => cr = lora.read_varint()?,
                (14, 5) => frequency = lora.read_fixed32()?,
                (7, 0) => region = lora.read_varint()?,
                (8, 0) => result.hop_limit = match lora.read_varint()? { 0 => DEFAULT_HOP_LIMIT, h @ 1..=7 => h as u8, _ => return None },
                (9, 0) => result.tx_enabled = lora.read_varint()? == 1,
                (10, 0) => result.tx_power = match lora.read_varint()? as i64 as i32 { p @ 0..=22 => p as i8, _ => return None },
                (11, 0) if lora.read_varint()? <= 1 => {}
                (11, 0) => return None,
                (6, 5) if lora.read_fixed32()? & 0x7fff_ffff == 0 => {},
                (6, 5) => return None,
                (12, 0) if lora.read_varint()? == 0 => {},
                (12, 0) => return None,
                (_, wire) if lora.skip_field(wire) => {},
                _ => return None,
            }
        }
        if region != 3 { return None; }
        if use_preset && frequency == 0 {
            result.profile = Profile::from_code(preset)?;
            return (result.profile != Profile::SfNarrow).then_some(result);
        }
        if !use_preset && (bandwidth, sf, cr, frequency) == (62, 7, 5, 869.618_f32.to_bits()) {
            result.profile = Profile::SfNarrow;
            return Some(result);
        }
        None
    }

    pub fn config(self) -> Vec<u8, MAX_FRAME> {
        let mut lora = Encoder::new();
        if self.profile == Profile::SfNarrow {
            lora.write_varint_field(3, 62);
            lora.write_varint_field(4, 7);
            lora.write_varint_field(5, 5);
            lora.write_fixed32_field(14, 869.618_f32.to_bits());
        } else {
            lora.write_bool_field(1, true);
            lora.write_varint_field(2, self.profile as u64);
        }
        lora.write_varint_field(7, 3);
        lora.write_varint_field(8, self.hop_limit.into());
        lora.write_bool_field(9, self.tx_enabled);
        lora.write_varint_field(10, self.tx_power.max(0) as u64);
        let mut config = Encoder::new();
        config.write_bytes_field(6, &lora.finish());
        config.finish()
    }

    pub fn to_bytes(self) -> [u8; 4] {
        [self.profile as u8, self.tx_power as u8, self.hop_limit, u8::from(self.tx_enabled)]
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let [profile, power, hops, enabled] = bytes.try_into().ok()?;
        let tx_power = power as i8;
        ((0..=MAX_TX_DBM).contains(&tx_power) && (1..=7).contains(&hops) && enabled <= 1).then_some(Self {
            profile: Profile::from_code(profile.into())?,
            tx_power,
            hop_limit: hops,
            tx_enabled: enabled == 1,
        })
    }
}

/// Secció Posició que l'app pot editar: GPS activat i interval de difusió.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PositionSettings {
    pub gps: bool,
    pub interval_secs: u32,
    /// `position_broadcast_smart_enabled` (camp 2): emetre en moure's.
    pub smart: bool,
    /// `broadcast_smart_minimum_distance` (camp 10). 0 = per defecte.
    pub smart_distance_m: u32,
    /// `broadcast_smart_minimum_interval_secs` (camp 11). 0 = per defecte.
    pub smart_interval_secs: u32,
    /// `gps_update_interval` (camp 5). 0 = per defecte (GPS continu).
    pub gps_update_secs: u32,
}

/// Valors per defecte del firmware oficial (`Default.h`, `PositionModule.cpp`, 1fb4262).
pub const DEFAULT_SMART_DISTANCE_M: u32 = 100;
pub const DEFAULT_SMART_INTERVAL_SECS: u32 = 5 * 60;
/// Mínim entre emissions per moviment, també si l'app en demana menys
/// (`min_default_broadcast_smart_minimum_interval_secs`): protegeix el cicle de treball.
pub const MIN_SMART_INTERVAL_SECS: u32 = 5 * 60;

pub const DEFAULT_POSITION_SECS: u32 = 900;
pub const MIN_POSITION_SECS: u32 = 60;

impl Default for PositionSettings {
    fn default() -> Self {
        // Com `NodeDB::installDefaultConfig`: posició intel·ligent activada.
        Self { gps: false, interval_secs: DEFAULT_POSITION_SECS, smart: true,
               smart_distance_m: 0, smart_interval_secs: 0, gps_update_secs: 0 }
    }
}

impl PositionSettings {
    pub fn smart_distance(&self) -> u32 {
        if self.smart_distance_m == 0 { DEFAULT_SMART_DISTANCE_M } else { self.smart_distance_m }
    }

    pub fn smart_interval(&self) -> u32 {
        let secs = if self.smart_interval_secs == 0 { DEFAULT_SMART_INTERVAL_SECS } else { self.smart_interval_secs };
        secs.max(MIN_SMART_INTERVAL_SECS)
    }

    /// Accepta `Config{position}`. `gps_mode` DISABLED (0) o NOT_PRESENT (2)
    /// apaguen el GPS; ENABLED (1) l'encén.
    pub fn from_config(bytes: &[u8], current: Self) -> Option<Self> {
        let mut outer = ProtobufDecoder::new(bytes);
        if outer.read_tag()? != (2, 2) { return None; }
        let mut position = ProtobufDecoder::new(outer.read_bytes()?);
        if outer.has_more() { return None; }
        // Els camps absents valen 0 (proto3): l'app envia la secció sencera.
        let mut result = Self { gps: false, smart: false, smart_distance_m: 0, smart_interval_secs: 0,
                                gps_update_secs: 0, ..current };
        while position.has_more() {
            match position.read_tag()? {
                (1, 0) => result.interval_secs = match position.read_varint()? {
                    0 => DEFAULT_POSITION_SECS,
                    secs => u32::try_from(secs).ok()?.max(MIN_POSITION_SECS),
                },
                (13, 0) => result.gps = position.read_varint()? == 1,
                (2, 0) => result.smart = position.read_varint()? != 0,
                (5, 0) => result.gps_update_secs = u32::try_from(position.read_varint()?).unwrap_or(u32::MAX),
                (10, 0) => result.smart_distance_m = u32::try_from(position.read_varint()?).unwrap_or(u32::MAX),
                (11, 0) => result.smart_interval_secs = u32::try_from(position.read_varint()?).unwrap_or(u32::MAX),
                (_, wire) if position.skip_field(wire) => {}
                _ => return None,
            }
        }
        Some(result)
    }

    pub fn config(self) -> Vec<u8, MAX_FRAME> {
        let mut position = Encoder::new();
        position.write_varint_field(1, self.interval_secs.into());
        if self.smart { position.write_varint_field(2, 1); }
        if self.gps_update_secs != 0 { position.write_varint_field(5, self.gps_update_secs.into()); }
        if self.smart_distance_m != 0 { position.write_varint_field(10, self.smart_distance_m.into()); }
        if self.smart_interval_secs != 0 { position.write_varint_field(11, self.smart_interval_secs.into()); }
        position.write_varint_field(13, u64::from(self.gps)); // GpsMode ENABLED = 1.
        let body = position.finish();
        let mut config = Encoder::new();
        config.write_tag(2, 2);
        config.write_varint(body.len() as u64);
        config.write_raw(&body);
        config.finish()
    }
}

/// Estat local que es publica a la sincronització: posició i GPS.
#[derive(Clone, Default)]
pub struct Local {
    pub lora: Lora,
    pub position: PositionSettings,
    /// `Position` propi (si el GPS té posició) per al NodeInfo local.
    pub own_position: Option<Vec<u8, 64>>,
    /// Clau pública PKI pròpia (SecurityConfig).
    pub public_key: Option<[u8; 32]>,
    /// `DeviceMetrics` mesurats (bateria, temps a l'aire, temps en marxa).
    pub device_metrics: Option<Vec<u8, 32>>,
}

/// Node remot conegut per ràdio.
#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
    pub node: u32,
    pub owner: Option<Owner>,
    pub favorite: bool,
    pub ignored: bool,
    pub last_heard: u32,
    pub snr: i8,
    pub hops: Option<u8>,
    pub channel: u8,
}

impl Contact {
    pub fn new(node: u32) -> Self {
        Self { node, owner: None, favorite: false, ignored: false, last_heard: 0, snr: 0, hops: None, channel: 0 }
    }

    pub fn radio_info(&self) -> Vec<u8, MAX_FRAME> {
        let mut body = Encoder::new();
        body.write_varint_field(1, self.node.into());
        if let Some(owner) = &self.owner {
            body.write_bytes_field(2, &owner_fields(self.node, owner).finish());
        }
        if self.snr != 0 {
            body.write_tag(4, 5);
            body.write_raw(&(self.snr as f32).to_le_bytes());
        }
        body.write_fixed32_field(5, self.last_heard);
        body.write_varint_field(7, self.channel.into());
        if let Some(hops) = self.hops {
            body.write_tag(9, 0);
            body.write_varint(hops.into());
        }
        body.write_bool_field(10, self.favorite);
        body.write_bool_field(11, self.ignored);
        let mut frame = Encoder::new();
        frame.write_bytes_field(NODE_INFO, &body.finish());
        frame.finish()
    }
}

pub enum ContactChange { Remove, Favorite(bool), Ignore(bool) }

pub enum OwnerAction {
    Get,
    Set(Owner),
    GetChannel(u8),
    SetChannel(PhoneChannel),
    GetConfig(u32),
    SetLora(Lora),
    SetPosition(PositionSettings),
    GetModuleConfig(u32),
    GetMetadata,
    /// Resposta buida (cadena o missatge) per a peticions informatives.
    EmptyResponse { field: u32 },
    Contact(u32, ContactChange),
    SetTime(u32),
    Transaction,
    Reboot(i32),
    NodeDbReset,
    InvalidEdit,
    Unsupported(u32),
}

impl OwnerAction {
    pub fn is_get(&self) -> bool {
        matches!(self, Self::Get | Self::GetChannel(_) | Self::GetConfig(_) | Self::GetModuleConfig(_) |
                       Self::GetMetadata | Self::EmptyResponse { .. })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Set(_) => "nom",
            Self::SetChannel(_) => "canal",
            Self::SetLora(_) => "LoRa",
            Self::SetPosition(_) => "posició i GPS",
            Self::Contact(..) => "node",
            Self::SetTime(_) => "rellotge",
            Self::Transaction => "transacció",
            Self::Reboot(_) => "reinici",
            Self::NodeDbReset => "llista de nodes",
            Self::Unsupported(_) => "no admès",
            _ => "no admissible",
        }
    }
}

pub fn owner_request(payload: &[u8], node: u32, position: PositionSettings) -> Option<(u32, OwnerAction, Option<[u8; 8]>)> {
    let mut outer = ProtobufDecoder::new(payload);
    if outer.read_tag()? != (1, 2) {
        return None;
    }
    let mut packet = ProtobufDecoder::new(outer.read_bytes()?);
    if outer.has_more() {
        return None;
    }
    let (mut from, mut to, mut id, mut data) = (0, 0, 0, None);
    while packet.has_more() {
        match packet.read_tag()? {
            (1, 5) => from = packet.read_fixed32()?,
            (2, 5) => to = packet.read_fixed32()?,
            (4, 2) if data.is_none() => data = Some(packet.read_bytes()?),
            (4 | 5, _) => return None,
            (6, 5) => id = packet.read_fixed32()?,
            (_, wire) if packet.skip_field(wire) => {}
            _ => return None,
        }
    }
    let data = super::phone_api::parse_data(data?)?;
    if (from != 0 && from != node) || (to != 0 && to != node) || id == 0 || data.port != super::phone_api::port::ADMIN {
        return None;
    }
    let mut admin = ProtobufDecoder::new(data.payload);
    let mut action = None;
    let mut key = None;
    while admin.has_more() {
        let field = admin.read_tag()?;
        if field == (101, 2) {
            key = admin.read_bytes()?.try_into().ok();
            continue;
        }
        if action.is_some() {
            return None;
        }
        action = Some(match field {
            (3, 0) => { admin.read_varint()?; OwnerAction::Get }
            (1, 0) => OwnerAction::GetChannel(u8::try_from(admin.read_varint()?.checked_sub(1)?).ok()?),
            (5, 0) => match admin.read_varint()? {
                kind @ 0..=8 => OwnerAction::GetConfig(kind as u32),
                kind => OwnerAction::Unsupported(kind as u32),
            },
            (7, 0) => match admin.read_varint()? {
                kind @ 0..=12 => OwnerAction::GetModuleConfig(kind as u32),
                kind => OwnerAction::Unsupported(kind as u32),
            },
            (12, 0) => { admin.read_varint()?; OwnerAction::GetMetadata }
            (10, 0) => { admin.read_varint()?; OwnerAction::EmptyResponse { field: 11 } }
            (14, 0) => { admin.read_varint()?; OwnerAction::EmptyResponse { field: 15 } }
            (16, 0) => { admin.read_varint()?; OwnerAction::EmptyResponse { field: 17 } }
            (44, 0) => { admin.read_varint()?; OwnerAction::EmptyResponse { field: 45 } }
            (33, 2) => PhoneChannel::parse(admin.read_bytes()?).map_or(OwnerAction::InvalidEdit, OwnerAction::SetChannel),
            (34, 2) => {
                let config = admin.read_bytes()?;
                match config.first() {
                    Some(0x32) => Lora::from_config(config).map_or(OwnerAction::InvalidEdit, OwnerAction::SetLora),
                    Some(0x12) => PositionSettings::from_config(config, position)
                        .map_or(OwnerAction::InvalidEdit, OwnerAction::SetPosition),
                    _ => OwnerAction::Unsupported(34),
                }
            }
            (field @ (38 | 39 | 40 | 47 | 48), 0) => {
                let node = u32::try_from(admin.read_varint()?).ok()?;
                OwnerAction::Contact(node, match field {
                    38 => ContactChange::Remove,
                    39 | 40 => ContactChange::Favorite(field == 39),
                    _ => ContactChange::Ignore(field == 47),
                })
            }
            (32, 2) => {
                let mut user = ProtobufDecoder::new(admin.read_bytes()?);
                let (mut long, mut short) = (None, None);
                while user.has_more() {
                    match user.read_tag()? {
                        (2, 2) => long = Some(core::str::from_utf8(user.read_bytes()?).ok()?),
                        (3, 2) => short = Some(core::str::from_utf8(user.read_bytes()?).ok()?),
                        (_, wire) if user.skip_field(wire) => {}
                        _ => return None,
                    }
                }
                match (long, short) {
                    (Some(long), Some(short)) => Owner::from_names(long, short).map_or(OwnerAction::InvalidEdit, OwnerAction::Set),
                    _ => OwnerAction::InvalidEdit,
                }
            }
            (43, 5) => OwnerAction::SetTime(admin.read_fixed32()?),
            (64 | 65, 0) => { admin.read_varint()?; OwnerAction::Transaction }
            (97, 0) => OwnerAction::Reboot(admin.read_varint()? as i64 as i32),
            (100, 0) => { admin.read_varint()?; OwnerAction::NodeDbReset }
            (field, wire) => {
                if !admin.skip_field(wire) { return None; }
                OwnerAction::Unsupported(field)
            }
        });
    }
    Some((id, action?, key))
}

fn owner_fields(node: u32, owner: &Owner) -> Encoder {
    let mut id = String::<9>::new();
    let _ = write!(&mut id, "!{node:08x}");
    let mut user = Encoder::new();
    user.write_bytes_field(1, id.as_bytes());
    user.write_bytes_field(2, owner.long.as_bytes());
    user.write_bytes_field(3, owner.short.as_bytes());
    user.write_varint_field(5, THINKNODE_M5);
    user.write_varint_field(7, CLIENT_MUTE);
    if let Some(key) = &owner.public_key {
        user.write_bytes_field(8, key);
    }
    user
}

/// `User` per difondre per ràdio dins d'un paquet NODEINFO_APP.
pub fn user_payload(node: u32, owner: &Owner) -> Vec<u8, MAX_FRAME> {
    owner_fields(node, owner).finish()
}

pub struct Answer<'a> {
    pub owner: &'a Owner,
    pub channel: Option<&'a PhoneChannel>,
    pub local: &'a Local,
}

pub fn settings_reply(node: u32, id: u32, request: u32, action: &OwnerAction, answer: &Answer<'_>,
                      key: &[u8; 8], error: u32) -> Vec<u8, MAX_FRAME> {
    let mut data = Encoder::new();
    if error != 0 || !action.is_get() {
        data.write_varint_field(1, 5); // ROUTING_APP.
        let mut routing = Encoder::new();
        routing.write_tag(3, 0);
        routing.write_varint(error.into());
        data.write_bytes_field(2, &routing.finish());
    } else {
        data.write_varint_field(1, 6); // ADMIN_APP.
        let mut admin = Encoder::new();
        match action {
            OwnerAction::Get => { admin.write_bytes_field(4, &owner_fields(node, answer.owner).finish()); }
            OwnerAction::GetChannel(_) => {
                if let Some(channel) = answer.channel { admin.write_bytes_field(2, &channel.encode()); }
            }
            OwnerAction::GetConfig(kind) => {
                if let Some(config) = config_section(*kind, answer.local) { admin.write_bytes_field(6, &config); }
            }
            OwnerAction::GetModuleConfig(kind) => {
                admin.write_tag(8, 2);
                admin.write_varint(2);
                admin.write_tag(kind + 1, 2);
                admin.write_varint(0);
            }
            OwnerAction::GetMetadata => {
                let mut metadata = Encoder::new();
                metadata.write_bytes_field(1, FIRMWARE_VERSION.as_bytes());
                metadata.write_bool_field(5, true);
                metadata.write_varint_field(7, CLIENT_MUTE);
                metadata.write_varint_field(9, THINKNODE_M5);
                metadata.write_bool_field(11, true); // hasPKC.
                admin.write_bytes_field(13, &metadata.finish());
            }
            OwnerAction::EmptyResponse { field } => {
                admin.write_tag(*field, 2);
                admin.write_varint(0);
            }
            _ => unreachable!(),
        }
        admin.write_bytes_field(101, key);
        data.write_bytes_field(2, &admin.finish());
    }
    data.write_fixed32_field(6, request);
    let mut packet = Encoder::new();
    packet.write_fixed32_field(1, node);
    packet.write_fixed32_field(2, node);
    packet.write_bytes_field(4, &data.finish());
    packet.write_fixed32_field(6, id);
    let mut frame = Encoder::new();
    frame.write_bytes_field(2, &packet.finish());
    frame.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin_packet(node: u32, admin: &[u8]) -> std::vec::Vec<u8> {
        let mut data = Encoder::new();
        data.write_varint_field(1, 6);
        data.write_bytes_field(2, admin);
        let mut packet = Encoder::new();
        packet.write_fixed32_field(2, node);
        packet.write_fixed32_field(6, 9);
        packet.write_bytes_field(4, &data.finish());
        let mut outer = Encoder::new();
        outer.write_bytes_field(1, &packet.finish());
        outer.finish().to_vec()
    }

    #[test]
    fn community_lora_round_trips_through_app_and_nvs() {
        let community = Lora::community();
        assert_eq!(Lora::from_config(&community.config()), Some(community));
        assert_eq!(Lora::from_bytes(&community.to_bytes()), Some(community));
        let legacy = Lora::default();
        assert_eq!(Lora::from_bytes(&[0, 0, 3, 1]), Some(legacy));
        assert_eq!(Lora::from_config(&legacy.config()), Some(legacy));
        let primary = PhoneChannel::default_at(0);
        assert_eq!(primary.radio_channel(Profile::SfNarrow).unwrap().name_str(), "SFNarrow");
        assert_eq!(primary.radio_channel(Profile::LongFast).unwrap().name_str(), "LongFast");
    }

    #[test]
    fn config_request_and_final_nonce_are_wire_compatible() {
        assert_eq!(request_nonce(&[0x18, 0xc3, 0x84, 0x04]), Some(66115));
        assert_eq!(request_nonce(&[0x18, 0x80]), None);
        assert_eq!(request_nonce(&[0x38, 0x00]), None);
        assert_eq!(snapshot_frame(42, 66115, FIRST_NODE).unwrap().as_slice(), [0x38, 0xc3, 0x84, 0x04]);
        assert_eq!(snapshot_frame(42, 0, FIRST_NODE).unwrap().as_slice(), [0x38, 0x00]);
        assert!(snapshot_frame(42, 0, FIRST_NODE + 1).is_none());
    }

    #[test]
    fn full_sync_sends_every_config_and_module_section() {
        let configs: std::vec::Vec<u8> = (FIRST_CONFIG..FIRST_MODULE)
            .map(|index| snapshot_frame(42, CONFIG_ONLY_NONCE, index).unwrap()[2] >> 3).collect();
        assert_eq!(configs, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        let modules: std::vec::Vec<u8> = (FIRST_MODULE..FIRST_NODE)
            .map(|index| snapshot_frame(42, CONFIG_ONLY_NONCE, index).unwrap()[2] >> 3).collect();
        assert_eq!(modules, (1..=13).collect::<std::vec::Vec<u8>>());
        assert_eq!(snapshot_frame(42, 1, FIRST_CONFIG + 5).unwrap().as_slice(),
                   [0x2a, 10, 0x32, 8, 8, 1, 0x38, 3, 0x40, 3, 0x48, 1]);
    }

    #[test]
    fn only_nodes_request_gets_contacts_and_matching_completion() {
        let mut remote = Contact::new(77);
        remote.owner = Owner::from_names("Remot", "RM");
        remote.hops = Some(0);
        remote.last_heard = 1_700_000_000;
        let contacts = [remote];
        let snap = |index| snapshot_with_settings(42, NODES_ONLY_NONCE, index, &Owner::default(),
            &core::array::from_fn(|i| PhoneChannel::default_at(i as u8)), &Local::default(), &contacts);
        assert_eq!(snap(0).unwrap()[0], 0x22);
        let node = snap(1).unwrap();
        assert_eq!(node[0], 0x22);
        assert!(node.windows(2).any(|w| w == [0x48, 0])); // hops_away present even when zero.
        assert_eq!(snap(2).unwrap().as_slice(), [0x38, 0xad, 0x9e, 0x04]);
        assert!(snap(3).is_none());
        // A legacy random nonce also lists the remote node; 69420 does not.
        let full = |nonce, index| snapshot_with_settings(42, nonce, index, &Owner::default(),
            &core::array::from_fn(|i| PhoneChannel::default_at(i as u8)), &Local::default(), &contacts);
        assert_eq!(full(5, FIRST_NODE).unwrap()[0], 0x22);
        assert_eq!(full(CONFIG_ONLY_NONCE, FIRST_NODE).unwrap()[0], 0x38);
    }

    #[test]
    fn owner_write_is_local_and_round_trips_maximal_owner() {
        let owner = Owner::from_names("123456789012345678901234567890123456", "GM5!").unwrap();
        let mut admin = Encoder::new();
        admin.write_bytes_field(32, &owner_fields(42, &owner).finish());
        admin.write_bytes_field(101, b"12345678");
        let encoded = admin_packet(42, &admin.finish());
        assert!(owner_request(&encoded, 43, PositionSettings::default()).is_none());
        let (id, action, key) = owner_request(&encoded, 42, PositionSettings::default()).unwrap();
        assert_eq!(id, 9);
        assert!(matches!(action, OwnerAction::Set(ref value) if value.long == owner.long));
        assert_eq!(key, Some(*b"12345678"));
        let local = Local::default();
        let answer = Answer { owner: &owner, channel: None, local: &local };
        let response = settings_reply(42, 19, id, &OwnerAction::Get, &answer, b"12345678", 0);
        assert!(response.len() > 96);
        assert_eq!(response[0], 0x12);
    }

    #[test]
    fn answers_every_request_the_apps_make_when_opening_settings() {
        let cases: [(&[u8], u32); 8] = [
            (&[0x28, 0x00], 0), // get_config_request DEVICE
            (&[0x28, 0x07], 0), // SECURITY
            (&[0x38, 0x05], 0), // get_module_config_request TELEMETRY
            (&[0x60, 0x01], 0), // get_device_metadata_request
            (&[0x80, 0x04, 0x01], 0), // begin_edit_settings
            (&[0x88, 0x04, 0x01], 0), // commit_edit_settings
            (&[0xb0, 0x01, 0x01], 0), // set_ham_mode-like unknown varint → BAD_REQUEST
            (&[0xdd, 0x02, 0x00, 0xf1, 0x53, 0x65], 0), // set_time_only
        ];
        let local = Local::default();
        for (admin, _) in cases {
            let encoded = admin_packet(42, admin);
            let (_, action, _) = owner_request(&encoded, 42, PositionSettings::default()).unwrap_or_else(|| panic!("{admin:?}"));
            let answer = Answer { owner: &Owner::default(), channel: None, local: &local };
            let reply = settings_reply(42, 3, 9, &action, &answer, &[1; 8], 0);
            assert_eq!(reply[0], 0x12);
        }
        let module = admin_packet(42, &[0x38, 0x05]);
        let (_, action, _) = owner_request(&module, 42, PositionSettings::default()).unwrap();
        let answer = Answer { owner: &Owner::default(), channel: None, local: &local };
        let reply = settings_reply(42, 3, 9, &action, &answer, &[1; 8], 0);
        assert!(reply.windows(4).any(|w| w == [0x42, 0x02, 0x32, 0x00]));
        let (_, time, _) = owner_request(&admin_packet(42, &[0xdd, 0x02, 0x00, 0xf1, 0x53, 0x65]), 42, PositionSettings::default()).unwrap();
        assert!(matches!(time, OwnerAction::SetTime(0x6553_f100)));
    }

    #[test]
    fn position_section_toggles_gps_and_interval() {
        let on = PositionSettings { gps: true, interval_secs: 300, ..PositionSettings::default() };
        assert_eq!(PositionSettings::from_config(&on.config(), PositionSettings::default()), Some(on));
        // The apps resend the whole section; NOT_PRESENT (2) switches the GPS off.
        let app = [0x12, 6, 0x08, 0x1e, 0x68, 0x02, 0x10, 0x01];
        assert_eq!(PositionSettings::from_config(&app, on),
                   Some(PositionSettings { gps: false, interval_secs: MIN_POSITION_SECS, ..PositionSettings::default() }));
        let local = Local { position: on, own_position: Some(Vec::from_slice(&[0x0d, 1, 2, 3, 4]).unwrap()), ..Local::default() };
        assert_eq!(config_section(1, &local).unwrap().as_slice(), [0x12, 7, 0x08, 0xac, 0x02, 0x10, 0x01, 0x68, 0x01]);
        let node = snapshot_with_settings(42, 1, 1, &Owner::default(),
            &core::array::from_fn(|i| PhoneChannel::default_at(i as u8)), &local, &[]).unwrap();
        assert!(node.windows(7).any(|w| w == [0x1a, 5, 0x0d, 1, 2, 3, 4]));
        let encoded = admin_packet(42, &[0x92, 0x02, 4, 0x12, 2, 0x68, 1]);
        let (_, action, _) = owner_request(&encoded, 42, PositionSettings::default()).unwrap();
        assert!(matches!(action, OwnerAction::SetPosition(PositionSettings { gps: true, interval_secs: 900, smart: false, .. })));
    }

    #[test]
    fn smart_position_fields_round_trip_with_official_defaults() {
        let custom = PositionSettings { gps: true, interval_secs: 1800, smart: true, smart_distance_m: 250,
                                        smart_interval_secs: 60, gps_update_secs: 600 };
        assert_eq!(PositionSettings::from_config(&custom.config(), PositionSettings::default()), Some(custom));
        // 60 s demanats: es respecta el mínim de 5 min de l'oficial.
        assert_eq!(custom.smart_interval(), MIN_SMART_INTERVAL_SECS);
        assert_eq!(custom.smart_distance(), 250);
        let defaults = PositionSettings::default();
        assert!(defaults.smart);
        assert_eq!((defaults.smart_distance(), defaults.smart_interval()), (100, 300));
    }

    #[test]
    fn round_trips_configured_channels_and_lora_settings() {
        let bytes = [8, 2, 0x12, 9, 0x12, 1, 1, 0x1a, 4, b'T', b'e', b's', b't', 0x18, 2];
        let channel = PhoneChannel::parse(&bytes).unwrap();
        assert_eq!(channel.encode().as_slice(), &bytes);
        assert_eq!(channel.radio_channel(Profile::LongFast).unwrap().name_str(), "Test");
        let short = Lora { profile: Profile::ShortFast, tx_power: 17, hop_limit: 4, tx_enabled: true };
        assert_eq!(Lora::from_config(&short.config()), Some(short));
        assert_eq!(Lora::from_bytes(&short.to_bytes()), Some(short));
        assert_eq!(short.effective_dbm(), 17);
        assert_eq!(Lora::default().effective_dbm(), DEFAULT_TX_DBM);
        // The Android channel editor resends the whole LoRa section, including
        // tx_power, rx boosted gain and MQTT flags.
        let android = [0x32, 15, 8, 1, 0x38, 3, 0x40, 3, 0x48, 1, 0x50, 0x16, 0x68, 1, 0xc8, 0x06, 1];
        assert_eq!(Lora::from_config(&android).map(|l| l.tx_power), Some(22));
        assert!(Lora::from_config(&[0x32, 6, 8, 1, 0x38, 1, 0x48, 1]).is_none()); // US.
        assert!(Lora::from_config(&[0x32, 6, 8, 1, 0x38, 3, 0x60, 1]).is_none()); // Duty-cycle override.
        assert!(Lora::from_config(&[0x32, 6, 8, 1, 0x10, 1, 0x38, 3]).is_none()); // LongSlow (BW 125 kHz).
        assert!(Lora::from_config(&[0x32, 4, 0x10, 0, 0x38, 3]).is_none()); // Manual parameters.
    }

    #[test]
    fn security_config_and_user_carry_only_public_key() {
        let local = Local { public_key: Some([5u8; 32]), ..Local::default() };
        let section = config_section(7, &local).unwrap();
        // Config.security (8) → SecurityConfig.public_key (1). Cap camp 2 (privada).
        assert_eq!(&section[..4], &[0x42, 34, 0x0a, 32]);
        assert_eq!(section.len(), 36);
        let mut owner = Owner::from_names("Node", "N").unwrap();
        assert!(!user_payload(1, &owner).windows(2).any(|w| w == [0x42, 32]));
        owner.public_key = Some([6u8; 32]);
        assert!(user_payload(1, &owner).windows(2).any(|w| w == [0x42, 32]));
    }
}
