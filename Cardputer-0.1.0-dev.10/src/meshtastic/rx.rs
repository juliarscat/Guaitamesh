//! Recepció LoRa Meshtastic per a GuaitaMesh (P5).
//!
//! Camí de descodificació d'una trama a l'aire completa:
//!   PacketHeader (16 B, LE) → empremta de canal → desxifrat AES-CTR → Data protobuf.
//!
//! Referències contrastades (firmware oficial, commit 1fb4262 del checkout local i
//! docs/overview/mesh-algo):
//!   - capçalera: to/from/id u32 LE, flags (hop_limit bits 0-2, want_ack bit 3,
//!     via_mqtt bit 4, hop_start bits 5-7), hash de canal, next_hop, relay_node;
//!   - xifrat de canal clàssic: AES-CTR amb nonce [id LE][0000][from LE][contador],
//!     sense cap tag al final (el MIC de 4 bytes i el CCM antic eren supòsits nostres);
//!   - empremta de canal: xorHash(nom) ^ xorHash(clau expandida); LongFast per defecte = 0x08;
//!   - AEAD (use_aead, firmware >= 2.8): tag CCM de 12 bytes i hash ^ 0xAE. La P5
//!     l'identifica però encara no el descifra (no hi ha AES-CCM a crypto/).

use heapless::Vec;

use super::channel::{xor_hash, ChannelKey, AEAD_HASH_MARK};
use super::packet::parse_lora_packet;
use super::protobuf::decode_data;
use super::{MeshPacket, PortNum, MAX_LORA_PAYLOAD};
use crate::crypto::aes::{Aes128, Aes256};
use crate::crypto::hkdf::meshtastic as mesh_kdf;


pub const MAX_RX_CHANNELS: usize = 8;
pub const MAX_RX_CHANNEL_NAME: usize = 12;


/// Un canal conegut pel receptor: nom lògic, clau i empremta a l'aire.
#[derive(Clone)]
pub struct RxChannel {

    pub name: Vec<u8, MAX_RX_CHANNEL_NAME>,

    /// Empremta CTR: xorHash(nom) ^ xorHash(clau).
    pub hash: u8,

    /// Empremta de la variant AEAD del mateix canal (hash ^ 0xAE); reconeguda, pendent de CCM.
    pub aead_hash: u8,

    pub key: ChannelKey,
}


impl RxChannel {

    pub fn new(name: &str, key: ChannelKey) -> Self {
        let mut name_buf = Vec::new();
        let len = core::cmp::min(name.len(), MAX_RX_CHANNEL_NAME);
        name_buf.extend_from_slice(&name.as_bytes()[..len]).ok();
        let hash = xor_hash(&name_buf[..]) ^ xor_hash(key.as_bytes());
        Self {
            name: name_buf,
            hash,
            aead_hash: hash ^ AEAD_HASH_MARK,
            key,
        }
    }

    /// El canal de fàbrica: preset LongFast amb la clau pública defaultpsk (AES-128).
    pub fn default_longfast() -> Self {
        Self::new("LongFast", ChannelKey::default_key())
    }

    pub fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("")
    }
}


/// Taula de canals que el receptor accepta. El byte de canal de la trama és una
/// pista, mai un índex: es compara amb l'empremta de cada canal.
#[derive(Clone)]
pub struct RxChannelTable {

    channels: Vec<RxChannel, MAX_RX_CHANNELS>,
}


impl RxChannelTable {

    pub fn new() -> Self {
        Self { channels: Vec::new() }
    }

    pub fn with_default_longfast() -> Self {
        let mut table = Self {
            channels: Vec::new(),
        };
        table.add(RxChannel::default_longfast());
        table
    }

    pub fn add(&mut self, channel: RxChannel) -> bool {
        self.channels.len() < MAX_RX_CHANNELS && self.channels.push(channel).is_ok()
    }

    pub fn iter(&self) -> impl Iterator<Item = &RxChannel> {
        self.channels.iter()
    }

    /// Canal CTR amb aquesta empremta.
    pub fn find(&self, hash: u8) -> Option<&RxChannel> {
        self.channels.iter().find(|ch| ch.hash == hash)
    }

    /// True si l'empremta correspon a la variant AEAD d'un canal conegut.
    pub fn is_aead_marked(&self, hash: u8) -> bool {
        self.channels.iter().any(|ch| ch.aead_hash == hash)
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxError {

    /// Menys de 16 bytes: capçalera PacketHeader incompleta.
    TooShort,

    /// from == 0: el firmware oficial descarta les trames sense emissor.
    NoSender,

    /// Cap canal conegut amb aquesta empremta.
    UnknownChannelHash(u8),

    /// Empremta AEAD coneguda (hash ^ 0xAE): caldria AES-CCM, pendent a la P5.
    AeadChannel(u8),

    /// Cos xifrat buit.
    EmptyPayload,

    /// El Data protobuf no s'ha pogut descodificar.
    ProtobufFailed,
}


impl core::fmt::Display for RxError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RxError::TooShort => write!(f, "trama curta"),
            RxError::NoSender => write!(f, "sense emissor"),
            RxError::UnknownChannelHash(h) => write!(f, "canal 0x{h:02X} desconegut"),
            RxError::AeadChannel(h) => write!(f, "canal AEAD 0x{h:02X}"),
            RxError::EmptyPayload => write!(f, "cos buit"),
            RxError::ProtobufFailed => write!(f, "protobuf il·legible"),
        }
    }
}

impl std::error::Error for RxError {}


/// Trama descodificada: capçalera, portnum i cos del Data ja desxifrat.
#[derive(Debug)]
pub struct DecodedFrame {

    pub packet: MeshPacket,

    pub portnum: PortNum,

    /// Cos del missatge (Data.payload), en clar.
    pub data: Vec<u8, MAX_LORA_PAYLOAD>,
}


impl DecodedFrame {

    /// Text UTF-8 si el portnum és TEXT_MESSAGE_APP (1) i els bytes són vàlids.
    pub fn text(&self) -> Option<&str> {
        if self.portnum == PortNum::TextMessage {
            core::str::from_utf8(&self.data[..]).ok()
        } else {
            None
        }
    }

    /// NodeNum curt de 8 dígits com el mostra l'app (!a1554701).
    pub fn short_id(&self) -> heapless::String<9> {
        let mut s = heapless::String::new();
        let _ = write!(s, "!{:08x}", self.packet.from);
        s
    }
}

use core::fmt::Write;


/// Desxifra una trama LoRa i retorna la capçalera i el Data protobuf en clar,
/// sense reinterpretar-ne els camps (P8 el lliura sencer a l'app).
pub fn decrypt_lora_frame(frame: &[u8], table: &RxChannelTable) -> Result<(MeshPacket, Vec<u8, MAX_LORA_PAYLOAD>), RxError> {
    let packet = match parse_lora_packet(frame) {
        Some(packet) => packet,
        None if frame.len() < super::LORA_HEADER_SIZE => return Err(RxError::TooShort),
        None => return Err(RxError::NoSender),
    };

    let encrypted = match &packet.payload {
        super::PacketPayload::Encrypted(data) if !data.is_empty() => data,
        _ => return Err(RxError::EmptyPayload),
    };

    let channel = match table.find(packet.channel) {
        Some(channel) => channel,
        None if table.is_aead_marked(packet.channel) => {
            return Err(RxError::AeadChannel(packet.channel));
        }
        None => return Err(RxError::UnknownChannelHash(packet.channel)),
    };

    // AES-CTR amb el nonce del firmware: [id LE][0000][from LE][contador BE].
    let nonce = mesh_kdf::derive_nonce(packet.id, packet.from);
    let mut plaintext: Vec<u8, MAX_LORA_PAYLOAD> =
        Vec::from_slice(encrypted.as_slice()).map_err(|_| RxError::ProtobufFailed)?;
    match &channel.key {
        ChannelKey::Aes128(key) => Aes128::new(key).decrypt_ctr(&nonce, &mut plaintext),
        ChannelKey::Aes256(key) => Aes256::new(key).decrypt_ctr(&nonce, &mut plaintext),
        ChannelKey::None => {}
    }

    Ok((packet, plaintext))
}


/// Descodifica una trama LoRa completa amb la taula de canals donada.
pub fn decode_lora_frame(frame: &[u8], table: &RxChannelTable) -> Result<DecodedFrame, RxError> {
    let (packet, plaintext) = decrypt_lora_frame(frame, table)?;
    let data = decode_data(&plaintext).ok_or(RxError::ProtobufFailed)?;

    Ok(DecodedFrame {
        packet,
        portnum: data.port,
        data: data.payload,
    })
}


/// Vectors de referència independents. Generats amb Python + pycryptodome
/// (AES-CTR manual, comptador BE darrers 4 bytes) seguint el layout del firmware;
/// el V1 reprodueix exactament el vector publicat de MeshStar §7.3
/// (FFFFFFFF3D2C1B0A… → ct 7d577f02bcb31462), cosa que valida el generador.
/// El binari P5 els verifica en arrencar i les proves d'amfitrió els reutilitzen:
/// una sola font de veritat per als dos costats.
pub mod vectors {

    /// MeshStar 7.3 reproduït: Data{portnum=1, "Hi", bitfield=0}, ct publicat.
    pub const V1_PUBLISHED: &str = "FFFFFFFF3D2C1B0A785634126308003D7D577F02BCB31462";

    /// Marcador de la prova P5: broadcast, text «GuaitaMesh P5 prova».
    pub const V2_MARKER: &str = "FFFFFFFF01A155470100355063080001290323176D890429B1B578E66F7CF6B50F334AC309A948B426";

    /// Text llarg (103 B de trama) que creua diversos blocs AES.
    pub const V3_LONG: &str = "FFFFFFFF02A15547020035506308000292428B35C722AB09A45AAF165C1DE0A6E3688DD7183EEA028718F39AE9074DE29BC4BB87655FF8E37569400DFB1591FFC79D3F4D6DD033B6BB4CB3A796003F46F08A8B97BD5CF6C85F8035B8C405BF92DCC55C5CB5F258";

    /// Trama màxima de 255 bytes (Data pb de 239).
    pub const V4_MAX255: &str = "FFFFFFFF03A155470300355063080003B9B9FAA1B82C72632A5AAA58FC7255DADE8F475B2EF4FE2611757833D400AE11C0CEF2FFE6A9F9743DAC76DCE03BF5345DE693442BC9B8D1DE7D458FA3F6C5D55152DC9408CD743C7C5861075232D05B498FAFE87894DEF3365EF0E6FEF9149D02793CACD9E96AC1EB6FC6591BC12412A4C6F1AB5E102BA1291CD805C6F21FB12313FE77E00270032BA5DCA2E8392EE9A7F8094BCE535DC01E0EE7F3810043416914949AC812A2D8EF606086BD0B8096C5A32457ED50F260FC0DD254328B0F587F8D8D15057561709826949404198C8A30223DB2FD3894C205D834C007CCD4CB792360C4C02D08BBA48DB10939B32C";

    /// Unicast a un node concret (to != broadcast), mateix canal CTR.
    pub const V5_UNICAST: &str = "EFBEADDE04A155470400355063080004F18D97686B5094BD99DDBF2F2B022FBE9299D9593C2DE80070";

    /// Capçalera truncada a 15 bytes: ha de rebutjar-se amb TooShort.
    pub const V6_TRUNCATED: &str = "FFFFFFFF01A1554701003550630800";

    /// from == 0: ha de rebutjar-se amb NoSender.
    pub const V7_FROM_ZERO: &str = "FFFFFFFF00000000070035506308000052FCC88B315BFAA84A21E613C2421D66B52B6F82ECF4CEA5A5";

    /// Hash 0xA6 = LongFast ^ 0xAE: variant AEAD, coneguda i reportada, no descifrada.
    pub const V8_AEAD_HASH: &str = "FFFFFFFF05A155470500355063A60005002DF0945720F6B2290E732EAD5E3BC9541E04F1F41A33F2D1";

    /// Text esperat dels vectors amb text.
    pub const MARKER_TEXT: &str = "GuaitaMesh P5 prova";

    /// Text llarg esperat del V3.
    pub const LONG_TEXT: &str = "GuaitaMesh P5 prova · vector llarg per creuar blocs AES de 16 bytes completament";
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::vectors::*;

    fn unhex(s: &str) -> Vec<u8, 256> {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            let hi = (b[i] as char).to_digit(16).unwrap() as u8;
            let lo = (b[i + 1] as char).to_digit(16).unwrap() as u8;
            out.push(hi << 4 | lo).ok();
            i += 2;
        }
        out
    }

    #[test]
    fn test_vector_v1_published_reproduction() {
        // El ciphertext d'aquest vector és el publicat per MeshStar §7.3:
        // valida que el generador Python coincideix amb una referència externa.
        let frame = unhex(V1_PUBLISHED);
        assert_eq!(&frame[16..], &[0x7d, 0x57, 0x7f, 0x02, 0xbc, 0xb3, 0x14, 0x62]);
        let table = RxChannelTable::with_default_longfast();
        let decoded = decode_lora_frame(&frame, &table).expect("V1");
        assert_eq!(decoded.packet.from, 0x0A1B2C3D);
        assert_eq!(decoded.text(), Some("Hi"));
    }

    #[test]
    fn test_vector_v2_marker() {
        let frame = unhex(V2_MARKER);
        let table = RxChannelTable::with_default_longfast();
        let decoded = decode_lora_frame(&frame, &table).expect("V2");
        assert_eq!(decoded.packet.from, 0x4755A101);
        assert_eq!(decoded.packet.to, 0xFFFFFFFF);
        assert_eq!(decoded.packet.channel, 0x08);
        assert_eq!(decoded.packet.hop_limit, 3);
        assert_eq!(decoded.packet.hop_start, 3);
        assert_eq!(decoded.portnum, PortNum::TextMessage);
        assert_eq!(decoded.text(), Some(MARKER_TEXT));
    }

    #[test]
    fn test_vector_v3_long_multiblock() {
        let frame = unhex(V3_LONG);
        let table = RxChannelTable::with_default_longfast();
        let decoded = decode_lora_frame(&frame, &table).expect("V3");
        assert_eq!(decoded.text(), Some(LONG_TEXT));
    }

    #[test]
    fn test_vector_v4_max_frame() {
        let frame = unhex(V4_MAX255);
        assert_eq!(frame.len(), 255);
        let table = RxChannelTable::with_default_longfast();
        let decoded = decode_lora_frame(&frame, &table).expect("V4");
        assert_eq!(decoded.data.len(), 232);
        assert!(decoded.data.iter().all(|&b| b == b'B'));
    }

    #[test]
    fn test_vector_v5_unicast() {
        let frame = unhex(V5_UNICAST);
        let table = RxChannelTable::with_default_longfast();
        let decoded = decode_lora_frame(&frame, &table).expect("V5");
        assert_eq!(decoded.packet.to, 0xDEADBEEF);
        assert_eq!(decoded.text(), Some(MARKER_TEXT));
    }

    #[test]
    fn test_vector_v6_truncated() {
        let frame = unhex(V6_TRUNCATED);
        let table = RxChannelTable::with_default_longfast();
        assert!(matches!(decode_lora_frame(&frame, &table), Err(RxError::TooShort)));
    }

    #[test]
    fn test_vector_v7_from_zero() {
        let frame = unhex(V7_FROM_ZERO);
        let table = RxChannelTable::with_default_longfast();
        assert!(matches!(decode_lora_frame(&frame, &table), Err(RxError::NoSender)));
    }

    #[test]
    fn test_vector_v8_aead_hash_recognised() {
        let frame = unhex(V8_AEAD_HASH);
        let table = RxChannelTable::with_default_longfast();
        assert!(matches!(decode_lora_frame(&frame, &table), Err(RxError::AeadChannel(0xA6))));
    }

    #[test]
    fn test_unknown_channel_hash() {
        let mut frame = unhex(V2_MARKER);
        frame[13] = 0x77; // hash desconegut
        let table = RxChannelTable::with_default_longfast();
        assert!(matches!(decode_lora_frame(&frame, &table), Err(RxError::UnknownChannelHash(0x77))));
    }

    #[test]
    fn test_wrong_nonce_does_not_crash() {
        // Un id diferent dèu donar un altre plaintext (potser protobuf invàlid).
        let mut frame = unhex(V2_MARKER);
        frame[8] ^= 0xFF;
        let table = RxChannelTable::with_default_longfast();
        let result = decode_lora_frame(&frame, &table);
        // O bé ProtobufFailed o un text diferent del marcador; mai el marcador.
        if let Ok(decoded) = &result {
            assert_ne!(decoded.text(), Some(MARKER_TEXT));
        }
    }
}