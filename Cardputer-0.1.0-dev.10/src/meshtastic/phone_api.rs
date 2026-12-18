//! PhoneAPI de Meshtastic per a GuaitaMesh P8: ToRadio genèric, paquets cap a
//! l'app, ACK de routing i configuració completa.
//!
//! Etiquetes contrastades amb Meshtastic `1fb4262`:
//! `src/mesh/generated/meshtastic/{mesh,config,module_config,admin}.pb.h`,
//! `src/mesh/PhoneAPI.cpp` i `src/mesh/ReliableRouter.cpp`.

use super::protobuf::{ProtobufDecoder, ProtobufEncoder};
use heapless::Vec;

/// Mida màxima d'un FromRadio servit per BLE (MeshPacket de 255 bytes a l'aire
/// més metadades). Les lectures llargues usen Read Blob.
pub const MAX_FROM_RADIO: usize = 384;
pub type Frame = Vec<u8, MAX_FROM_RADIO>;
type Encoder = ProtobufEncoder<MAX_FROM_RADIO>;

pub const BROADCAST: u32 = u32::MAX;
pub const MAX_DATA: usize = super::MAX_LORA_PAYLOAD;

pub mod port {
    pub const TEXT: u32 = 1;
    pub const POSITION: u32 = 3;
    pub const NODEINFO: u32 = 4;
    pub const ROUTING: u32 = 5;
    pub const ADMIN: u32 = 6;
    pub const TRACEROUTE: u32 = 70;
    pub const KEY_VERIFICATION: u32 = 12;
    pub const TELEMETRY: u32 = 67;
}

pub mod routing_error {
    pub const NONE: u32 = 0;
    pub const NO_CHANNEL: u32 = 6;
    pub const TOO_LARGE: u32 = 7;
    pub const DUTY_CYCLE_LIMIT: u32 = 9;
    pub const MAX_RETRANSMIT: u32 = 5;
    pub const BAD_REQUEST: u32 = 32;
    pub const PKI_FAILED: u32 = 34;
    pub const PKI_UNKNOWN_PUBKEY: u32 = 35;
    pub const PKI_SEND_FAIL_PUBLIC_KEY: u32 = 39;
}

/// Ports que el firmware oficial no xifra mai amb PKI (`wouldEncryptWithPKC`).
pub fn pki_excluded(port_number: u32) -> bool {
    matches!(port_number, port::TRACEROUTE | port::NODEINFO | port::ROUTING | port::POSITION)
}

/// Camps del Data protobuf que el firmware necessita (la resta passa intacta).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DataView<'a> {
    pub port: u32,
    pub payload: &'a [u8],
    pub want_response: bool,
    pub dest: u32,
    pub source: u32,
    pub request_id: u32,
    pub reply_id: u32,
    pub has_bitfield: bool,
    pub emoji: u32,
    pub bitfield: Option<u32>,
    /// `Data.xeddsa_signature` (camp 10), si n'hi ha.
    pub signature: Option<&'a [u8]>,
}

pub fn parse_data(bytes: &[u8]) -> Option<DataView<'_>> {
    let mut reader = ProtobufDecoder::new(bytes);
    let mut data = DataView::default();
    while reader.has_more() {
        match reader.read_tag()? {
            (1, 0) => data.port = u32::try_from(reader.read_varint()?).ok()?,
            (2, 2) => data.payload = reader.read_bytes()?,
            (3, 0) => data.want_response = reader.read_varint()? != 0,
            (4, 5) => data.dest = reader.read_fixed32()?,
            (5, 5) => data.source = reader.read_fixed32()?,
            (6, 5) => data.request_id = reader.read_fixed32()?,
            (7, 5) => data.reply_id = reader.read_fixed32()?,
            (8, 5) => data.emoji = reader.read_fixed32()?,
            (9, 0) => { data.bitfield = Some(reader.read_varint()? as u32); data.has_bitfield = true; }
            (10, 2) => data.signature = Some(reader.read_bytes()?),
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    Some(data)
}

/// Estat de la signatura XEdDSA d'un `Data` rebut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureState {
    Absent,
    Valid,
    /// Signatura de 64 bytes que no verifica: el paquet s'ha de descartar.
    Invalid,
    /// Mida diferent de 0 o 64: malformada (el firmware oficial la descarta).
    Malformed,
    /// Signada, però no tenim la clau del remitent.
    Unverifiable,
}

fn signed_fields<'a>(view: &DataView<'a>, from: u32, id: u32, to: u32) -> guaitamesh_meshtastic_pki::xeddsa::Signed<'a> {
    guaitamesh_meshtastic_pki::xeddsa::Signed {
        from, id, to, portnum: view.port, request_id: view.request_id, reply_id: view.reply_id, emoji: view.emoji,
        bitfield: view.bitfield, want_response: view.want_response, payload: view.payload,
    }
}

/// Comprova la signatura XEdDSA d'un `Data` rebut (`Router.cpp`, 2.8.3).
pub fn verify_signature(view: &DataView<'_>, from: u32, id: u32, to: u32, key: Option<&[u8; 32]>) -> SignatureState {
    let Some(signature) = view.signature else { return SignatureState::Absent };
    if signature.is_empty() { return SignatureState::Absent; }
    if signature.len() != guaitamesh_meshtastic_pki::xeddsa::SIGNATURE_SIZE { return SignatureState::Malformed; }
    let Some(key) = key else { return SignatureState::Unverifiable };
    let mut buffer = [0u8; 34 + MAX_DATA];
    let Some(length) = guaitamesh_meshtastic_pki::xeddsa::signing_buffer(&signed_fields(view, from, id, to), &mut buffer) else {
        return SignatureState::Malformed;
    };
    if guaitamesh_meshtastic_pki::xeddsa::verify(key, &buffer[..length], signature) { SignatureState::Valid } else { SignatureState::Invalid }
}

/// Treu qualsevol `xeddsa_signature` del `Data` i, si `sign` en dona una, l'hi
/// afegeix (camp 10). Retorna `None` si signat no cabria (com `signedDataFits`).
pub fn resign_data(data: &[u8], from: u32, id: u32, to: u32,
                   sign: impl FnOnce(&[u8]) -> Option<[u8; 64]>) -> Option<Vec<u8, MAX_DATA>> {
    // Còpia sense el camp 10 (el firmware oficial descarta la signatura que posi un client).
    let mut clean: Vec<u8, MAX_DATA> = Vec::new();
    let mut reader = ProtobufDecoder::new(data);
    while reader.has_more() {
        let start = reader.position();
        let (field, wire) = reader.read_tag()?;
        if !reader.skip_field(wire) { return None; }
        if field != 10 {
            clean.extend_from_slice(&data[start..reader.position()]).ok()?;
        }
    }
    let view = parse_data(&clean)?;
    let mut buffer = [0u8; 34 + MAX_DATA];
    let length = guaitamesh_meshtastic_pki::xeddsa::signing_buffer(&signed_fields(&view, from, id, to), &mut buffer)?;
    let signature = sign(&buffer[..length])?;
    let mut out = clean.clone();
    out.extend_from_slice(&[0x52, 64]).ok()?;
    out.extend_from_slice(&signature).ok()?;
    Some(out)
}

/// MeshPacket escrit per l'app al característic ToRadio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhonePacket<'a> {
    pub from: u32,
    pub to: u32,
    pub channel: u8,
    pub id: u32,
    pub hop_limit: Option<u8>,
    pub want_ack: bool,
    pub data: &'a [u8],
    /// L'app demana xifratge PKI (`MeshPacket.pki_encrypted`).
    pub pki_encrypted: bool,
    /// Clau pública del destinatari que l'app espera (`MeshPacket.public_key`).
    pub public_key: Option<[u8; 32]>,
}

impl PhonePacket<'_> {
    pub fn view(&self) -> Option<DataView<'_>> {
        parse_data(self.data)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToRadio<'a> {
    WantConfig(u32),
    Packet(PhonePacket<'a>),
    Heartbeat { nonce: u32 },
    Disconnect,
    Unsupported,
}

pub fn parse_to_radio(bytes: &[u8]) -> Option<ToRadio<'_>> {
    let mut reader = ProtobufDecoder::new(bytes);
    let mut result = None;
    while reader.has_more() {
        let item = match reader.read_tag()? {
            (1, 2) => match parse_packet(reader.read_bytes()?) {
                Some(packet) => ToRadio::Packet(packet),
                None => ToRadio::Unsupported,
            },
            (3, 0) => ToRadio::WantConfig(u32::try_from(reader.read_varint()?).ok()?),
            (4, 0) => { reader.read_varint()?; ToRadio::Disconnect }
            (7, 2) => {
                let mut heartbeat = ProtobufDecoder::new(reader.read_bytes()?);
                let mut nonce = 0;
                while heartbeat.has_more() {
                    match heartbeat.read_tag()? {
                        (1, 0) => nonce = heartbeat.read_varint()? as u32,
                        (_, wire) if heartbeat.skip_field(wire) => {}
                        _ => return None,
                    }
                }
                ToRadio::Heartbeat { nonce }
            }
            (_, wire) if reader.skip_field(wire) => ToRadio::Unsupported,
            _ => return None,
        };
        result = Some(item);
    }
    result
}

fn parse_packet(bytes: &[u8]) -> Option<PhonePacket<'_>> {
    let mut reader = ProtobufDecoder::new(bytes);
    let mut packet = PhonePacket { from: 0, to: 0, channel: 0, id: 0, hop_limit: None, want_ack: false, data: &[],
                                   pki_encrypted: false, public_key: None };
    let mut decoded = false;
    while reader.has_more() {
        match reader.read_tag()? {
            (1, 5) => packet.from = reader.read_fixed32()?,
            (2, 5) => packet.to = reader.read_fixed32()?,
            (3, 0) => packet.channel = u8::try_from(reader.read_varint()?).ok()?,
            (4, 2) if !decoded => { packet.data = reader.read_bytes()?; decoded = true; }
            (4 | 5, _) => return None, // Duplicate or already encrypted payload.
            (6, 5) => packet.id = reader.read_fixed32()?,
            (9, 0) => packet.hop_limit = Some(u8::try_from(reader.read_varint()?).ok()?.min(7)),
            (10, 0) => packet.want_ack = reader.read_varint()? != 0,
            (16, 2) => {
                let key = reader.read_bytes()?;
                packet.public_key = (key.len() == 32).then(|| key.try_into().unwrap());
            }
            (17, 0) => packet.pki_encrypted = reader.read_varint()? != 0,
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    decoded.then_some(packet)
}

/// Data de routing (ROUTING_APP) que respon a `request_id`. nanopb escriu la
/// variant oneof encara que l'error sigui NONE: `[0x18, 0x00]`.
pub fn routing_data(request_id: u32, error: u32) -> Vec<u8, 24> {
    let mut data = ProtobufEncoder::<24>::new();
    data.write_varint_field(1, port::ROUTING as u64);
    let mut routing = ProtobufEncoder::<8>::new();
    routing.write_tag(3, 0);
    routing.write_varint(error.into());
    data.write_bytes_field(2, &routing.finish());
    data.write_fixed32_field(6, request_id);
    data.finish()
}

/// Data protobuf generat pel node (NodeInfo, ACK…), amb `bitfield = 0`.
pub fn data_bytes(port_number: u32, payload: &[u8], want_response: bool, request_id: u32) -> Option<Vec<u8, MAX_DATA>> {
    let mut data = ProtobufEncoder::<MAX_DATA>::new();
    let ok = data.write_varint_field(1, port_number.into())
        && data.write_bytes_field(2, payload)
        && data.write_bool_field(3, want_response)
        && data.write_fixed32_field(6, request_id)
        && data.write_tag(9, 0) && data.write_varint(0);
    ok.then(|| data.finish())
}

/// Coordenades reduïdes a `precision_bits`, al centre de la cel·la, com
/// `computeImpreciseLatLon` de `PositionModule.cpp` (1fb4262).
pub fn imprecise(lat_e7: i32, lon_e7: i32, precision_bits: u32) -> (i32, i32) {
    if !(1..32).contains(&precision_bits) {
        return (lat_e7, lon_e7);
    }
    let mask = u32::MAX << (32 - precision_bits);
    let center = 1u32 << (31 - precision_bits);
    let reduce = |value: i32| ((value as u32 & mask).wrapping_add(center)) as i32;
    (reduce(lat_e7), reduce(lon_e7))
}

/// Distància en metres entre dues posicions (en 1e-7 graus): aproximació
/// equirectangular amb radi de 6.366 km, la de `GeoCoord::latLongToMeter`
/// de l'oficial. Per a les distàncies de la posició intel·ligent (centenars de
/// metres) l'error és negligible.
pub fn distance_m(a: (i32, i32), b: (i32, i32)) -> f64 {
    if a == b {
        return 0.0;
    }
    let radians = |value: i32| f64::from(value) * 1e-7 * core::f64::consts::PI / 180.0;
    let (a1, a2, b1, b2) = (radians(a.0), radians(a.1), radians(b.0), radians(b.1));
    let mut longitude = b2 - a2;
    if longitude > core::f64::consts::PI { longitude -= 2.0 * core::f64::consts::PI; }
    if longitude < -core::f64::consts::PI { longitude += 2.0 * core::f64::consts::PI; }
    let x = longitude * ((a1 + b1) / 2.0).cos();
    let y = b1 - a1;
    6_366_000.0 * (x * x + y * y).sqrt()
}

/// `Position` del GNSS propi (LOC_INTERNAL). Amb `precision_bits < 32` les
/// coordenades es redueixen com fa el firmware oficial (PositionModule):
/// es retallen els bits baixos i es desplacen al centre de la cel·la.
pub fn position_payload(lat_e7: i32, lon_e7: i32, altitude_m: i32, time: u32, satellites: u8,
                        precision_bits: u32) -> Vec<u8, 64> {
    let reduce = |value: i32| -> i32 {
        if precision_bits == 0 || precision_bits >= 32 { return value; }
        let mask = u32::MAX << (32 - precision_bits);
        ((value as u32 & mask).wrapping_add(1 << (31 - precision_bits))) as i32
    };
    let mut position = ProtobufEncoder::<64>::new();
    position.write_tag(1, 5);
    position.write_raw(&reduce(lat_e7).to_le_bytes());
    position.write_tag(2, 5);
    position.write_raw(&reduce(lon_e7).to_le_bytes());
    position.write_tag(3, 0);
    position.write_varint(i64::from(altitude_m) as u64);
    position.write_fixed32_field(4, time);
    position.write_varint_field(5, 2); // LOC_INTERNAL.
    position.write_varint_field(19, satellites.into());
    position.write_varint_field(23, precision_bits.min(32).into());
    position.finish()
}

/// Noms llarg i curt d'un `User` rebut per ràdio.
pub fn user_names(payload: &[u8]) -> Option<(&str, &str)> {
    let mut reader = ProtobufDecoder::new(payload);
    let (mut long, mut short) = (None, None);
    while reader.has_more() {
        match reader.read_tag()? {
            (2, 2) => long = Some(core::str::from_utf8(reader.read_bytes()?).ok()?),
            (3, 2) => short = Some(core::str::from_utf8(reader.read_bytes()?).ok()?),
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    Some((long?, short?))
}

/// `RouteDiscovery` del port TRACEROUTE_APP (fins a 8 salts per sentit, `ROUTE_SIZE`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RouteDiscovery {
    pub route: Vec<u32, 8>,
    pub snr_towards: Vec<i8, 8>,
    pub route_back: Vec<u32, 8>,
    pub snr_back: Vec<i8, 8>,
}

/// Torna a codificar un `Data` amb un `payload` nou i la resta de camps iguals.
pub fn data_with_payload(view: &DataView<'_>, payload: &[u8]) -> Option<Vec<u8, MAX_DATA>> {
    let mut data = ProtobufEncoder::<MAX_DATA>::new();
    let ok = data.write_varint_field(1, view.port.into())
        && data.write_bytes_field(2, payload)
        && data.write_bool_field(3, view.want_response)
        && (view.dest == 0 || data.write_fixed32_field(4, view.dest))
        && (view.source == 0 || data.write_fixed32_field(5, view.source))
        && (view.request_id == 0 || data.write_fixed32_field(6, view.request_id))
        && (view.reply_id == 0 || data.write_fixed32_field(7, view.reply_id))
        && (!view.has_bitfield || (data.write_tag(9, 0) && data.write_varint(0)));
    ok.then(|| data.finish())
}

/// SNR desconegut (`INT8_MIN`), com al firmware oficial.
pub const SNR_UNKNOWN: i8 = i8::MIN;

impl RouteDiscovery {
    /// Accepta camps repetits empaquetats o no.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        fn varints(reader: &mut ProtobufDecoder<'_>, wire: u8, mut each: impl FnMut(u64) -> bool) -> Option<()> {
            if wire == 2 {
                let mut inner = ProtobufDecoder::new(reader.read_bytes()?);
                while inner.has_more() { if !each(inner.read_varint()?) { return None; } }
            } else {
                if !each(reader.read_varint()?) { return None; }
            }
            Some(())
        }
        fn fixed(reader: &mut ProtobufDecoder<'_>, wire: u8, list: &mut Vec<u32, 8>) -> Option<()> {
            if wire == 2 {
                let mut inner = ProtobufDecoder::new(reader.read_bytes()?);
                while inner.has_more() { list.push(inner.read_fixed32()?).ok()?; }
            } else {
                list.push(reader.read_fixed32()?).ok()?;
            }
            Some(())
        }
        let mut reader = ProtobufDecoder::new(bytes);
        let mut out = Self::default();
        while reader.has_more() {
            match reader.read_tag()? {
                (1, wire @ (2 | 5)) => fixed(&mut reader, wire, &mut out.route)?,
                (3, wire @ (2 | 5)) => fixed(&mut reader, wire, &mut out.route_back)?,
                (2, wire @ (0 | 2)) => varints(&mut reader, wire, |v| out.snr_towards.push(v as i64 as i32 as i8).is_ok())?,
                (4, wire @ (0 | 2)) => varints(&mut reader, wire, |v| out.snr_back.push(v as i64 as i32 as i8).is_ok())?,
                (_, wire) if reader.skip_field(wire) => {}
                _ => return None,
            }
        }
        Some(out)
    }

    pub fn encode(&self) -> Vec<u8, 160> {
        let mut out = ProtobufEncoder::<160>::new();
        let fixed = |out: &mut ProtobufEncoder<160>, field: u32, list: &[u32]| {
            if list.is_empty() { return; }
            out.write_tag(field, 2);
            out.write_varint((list.len() * 4) as u64);
            for value in list { out.write_raw(&value.to_le_bytes()); }
        };
        fixed(&mut out, 1, &self.route);
        let snr = |out: &mut ProtobufEncoder<160>, field: u32, list: &[i8]| {
            if list.is_empty() { return; }
            let mut inner = ProtobufEncoder::<96>::new();
            for value in list { inner.write_varint(i64::from(*value) as u64); }
            let inner = inner.finish();
            out.write_tag(field, 2);
            out.write_varint(inner.len() as u64);
            out.write_raw(&inner);
        };
        snr(&mut out, 2, &self.snr_towards);
        fixed(&mut out, 3, &self.route_back);
        snr(&mut out, 4, &self.snr_back);
        out.finish()
    }

    /// `TraceRouteModule::insertUnknownHops` + `appendMyIDandSNR` (Meshtastic 2.8.3).
    /// `towards`: és una petició (cap al destí); si no, és una resposta (tornada).
    /// `to_us`: el paquet ens va adreçat, i només s'hi afegeix l'SNR (no el nostre id).
    pub fn update(&mut self, hops_taken: Option<u8>, snr_db: i8, towards: bool, to_us: bool, local: u32) {
        let (route, snr) = if towards { (&mut self.route, &mut self.snr_towards) } else { (&mut self.route_back, &mut self.snr_back) };
        if let Some(hops) = hops_taken {
            while route.len() < usize::from(hops) && route.push(BROADCAST).is_ok() {}
            while snr.len() < route.len() && snr.push(SNR_UNKNOWN).is_ok() {}
        }
        // SNR en quarts de dB; -128 queda reservat per a «desconegut».
        let q4 = (i32::from(snr_db) * 4).clamp(-127, 127) as i8;
        let _ = snr.push(q4);
        if !to_us {
            let _ = route.push(local);
        }
    }
}

/// `DeviceMetrics`: només s'hi posen els camps que s'han mesurat realment.
/// `battery_level` 101 indica alimentació externa, com al firmware oficial.
pub fn device_metrics(battery_level: Option<u32>, voltage_mv: Option<u16>, air_util_tx: f32,
                      uptime_secs: u32) -> Vec<u8, 32> {
    let mut metrics = ProtobufEncoder::<32>::new();
    if let Some(level) = battery_level { metrics.write_varint_field(1, level.into()); }
    if let Some(mv) = voltage_mv.filter(|mv| *mv > 0) {
        metrics.write_tag(2, 5);
        metrics.write_raw(&(f32::from(mv) / 1000.0).to_le_bytes());
    }
    metrics.write_tag(4, 5);
    metrics.write_raw(&air_util_tx.to_le_bytes());
    metrics.write_varint_field(5, uptime_secs.into());
    metrics.finish()
}

/// `Telemetry{time, device_metrics}` per al port TELEMETRY_APP.
pub fn telemetry_payload(time: u32, metrics: &[u8]) -> Vec<u8, 48> {
    let mut telemetry = ProtobufEncoder::<48>::new();
    if time != 0 { telemetry.write_fixed32_field(1, time); }
    telemetry.write_bytes_field(2, metrics);
    telemetry.finish()
}

/// Camp `public_key` (8) d'un `User` de NODEINFO_APP, si té 32 bytes.
pub fn user_public_key(payload: &[u8]) -> Option<[u8; 32]> {
    let mut reader = ProtobufDecoder::new(payload);
    let mut key = None;
    while reader.has_more() {
        match reader.read_tag()? {
            (8, 2) => {
                let bytes = reader.read_bytes()?;
                key = (bytes.len() == 32).then(|| bytes.try_into().unwrap());
            }
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    key
}

/// Camp `time` (fixed32) d'una `Position` enviada per l'app.
pub fn position_time(payload: &[u8]) -> Option<u32> {
    let mut reader = ProtobufDecoder::new(payload);
    let mut time = None;
    while reader.has_more() {
        match reader.read_tag()? {
            (4, 5) => time = Some(reader.read_fixed32()?),
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    time
}

/// Error d'un Data de routing, si en porta.
pub fn routing_error(payload: &[u8]) -> Option<u32> {
    let mut reader = ProtobufDecoder::new(payload);
    let mut error = None;
    while reader.has_more() {
        match reader.read_tag()? {
            (3, 0) => error = Some(reader.read_varint()? as u32),
            (_, wire) if reader.skip_field(wire) => {}
            _ => return None,
        }
    }
    error
}

/// Afegeix `Data.bitfield = 0` si no hi és: el firmware oficial l'usa per
/// distingir el format modern i no altera el contingut de l'app.
pub fn with_bitfield(data: &[u8]) -> Option<Vec<u8, MAX_DATA>> {
    let view = parse_data(data)?;
    let mut out = Vec::from_slice(data).ok()?;
    if !view.has_bitfield {
        out.extend_from_slice(&[0x48, 0x00]).ok()?;
    }
    Some(out)
}

/// Metadades d'un paquet rebut per ràdio que es lliura a l'app.
#[derive(Debug, Clone, Copy, Default)]
pub struct RxMeta {
    pub from: u32,
    pub to: u32,
    pub id: u32,
    pub channel: u8,
    pub hop_limit: u8,
    pub hop_start: u8,
    pub want_ack: bool,
    pub rx_time: u32,
    pub snr: i8,
    pub rssi: i16,
    pub relay_node: u8,
    /// Clau pública del remitent si el paquet s'ha desxifrat amb PKI.
    pub pki_key: Option<[u8; 32]>,
}

pub fn packet_to_phone(meta: &RxMeta, data: &[u8]) -> Option<Frame> {
    let mut packet = Encoder::new();
    let ok = packet.write_fixed32_field(1, meta.from)
        && packet.write_fixed32_field(2, meta.to)
        && packet.write_varint_field(3, meta.channel.into())
        && packet.write_bytes_field(4, data)
        && packet.write_fixed32_field(6, meta.id)
        && packet.write_fixed32_field(7, meta.rx_time)
        && (meta.snr == 0 || (packet.write_tag(8, 5) && write_raw(&mut packet, &(meta.snr as f32).to_le_bytes())))
        && packet.write_varint_field(9, meta.hop_limit.into())
        && packet.write_bool_field(10, meta.want_ack)
        && (meta.rssi == 0 || (packet.write_tag(12, 0) && packet.write_varint(i64::from(meta.rssi) as u64)))
        && packet.write_varint_field(15, meta.hop_start.into())
        && packet.write_varint_field(19, meta.relay_node.into())
        && meta.pki_key.is_none_or(|key| packet.write_bytes_field(16, &key) && packet.write_bool_field(17, true));
    if !ok { return None; }
    let mut frame = Encoder::new();
    frame.write_bytes_field(2, &packet.finish()).then(|| frame.finish())
}

fn write_raw(encoder: &mut Encoder, bytes: &[u8]) -> bool {
    encoder.write_raw(bytes)
}

/// QueueStatus: resultat de l'encuament d'un paquet de l'app.
pub fn queue_status(id: u32, result: u32, free: u32, capacity: u32) -> Frame {
    let mut queue = Encoder::new();
    queue.write_varint_field(1, result.into());
    queue.write_varint_field(2, free.into());
    queue.write_varint_field(3, capacity.into());
    queue.write_varint_field(4, id.into());
    let mut frame = Encoder::new();
    let body = queue.finish();
    frame.write_tag(11, 2);
    frame.write_varint(body.len() as u64);
    write_raw(&mut frame, &body);
    frame.finish()
}

/// `FromRadio.moduleConfig` amb la variant `tag` buida (mòdul desactivat).
pub fn empty_module_config(tag: u32) -> Frame {
    let mut module = Encoder::new();
    module.write_tag(tag, 2);
    module.write_varint(0);
    let mut frame = Encoder::new();
    frame.write_bytes_field(9, &module.finish());
    frame.finish()
}

/// Nombre de variants de ModuleConfig que l'app espera a la sincronització
/// (mqtt=1 … paxcounter=13).
pub const MODULE_CONFIGS: u32 = 13;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phone_text_with_ack_and_hop_limit() {
        // ToRadio{packet{to=!0000002a, channel=1, decoded{TEXT, "hola"}, id=7, hop_limit=3, want_ack}}
        let data = [0x08, 0x01, 0x12, 0x04, b'h', b'o', b'l', b'a'];
        let mut packet = std::vec![0x15, 42, 0, 0, 0, 0x18, 1, 0x22, data.len() as u8];
        packet.extend_from_slice(&data);
        packet.extend_from_slice(&[0x35, 7, 0, 0, 0, 0x48, 3, 0x50, 1]);
        let mut to_radio = std::vec![0x0a, packet.len() as u8];
        to_radio.extend_from_slice(&packet);
        let Some(ToRadio::Packet(parsed)) = parse_to_radio(&to_radio) else { panic!() };
        assert_eq!((parsed.to, parsed.channel, parsed.id, parsed.hop_limit, parsed.want_ack), (42, 1, 7, Some(3), true));
        let view = parsed.view().unwrap();
        assert_eq!((view.port, view.payload), (port::TEXT, &b"hola"[..]));
        assert_eq!(with_bitfield(parsed.data).unwrap().as_slice()[data.len()..], [0x48, 0]);
    }

    #[test]
    fn parses_config_heartbeat_and_rejects_encrypted_payloads() {
        assert_eq!(parse_to_radio(&[0x18, 0xac, 0x9e, 0x04]), Some(ToRadio::WantConfig(69420)));
        assert_eq!(parse_to_radio(&[0x3a, 0x00]), Some(ToRadio::Heartbeat { nonce: 0 }));
        assert_eq!(parse_to_radio(&[0x3a, 0x02, 0x08, 0x01]), Some(ToRadio::Heartbeat { nonce: 1 }));
        assert_eq!(parse_to_radio(&[0x20, 0x01]), Some(ToRadio::Disconnect));
        assert_eq!(parse_to_radio(&[0x0a, 0x03, 0x2a, 0x01, 0x00]), Some(ToRadio::Unsupported));
    }

    #[test]
    fn routing_ack_round_trips_request_id() {
        let ack = routing_data(0x1234_5678, routing_error::NONE);
        let view = parse_data(&ack).unwrap();
        assert_eq!(view.port, port::ROUTING);
        assert_eq!(view.request_id, 0x1234_5678);
        assert_eq!(view.payload, &[0x18, 0x00]);
        assert_eq!(routing_error(view.payload), Some(0));
        assert_eq!(routing_error(parse_data(&routing_data(1, 5)).unwrap().payload), Some(5));
    }

    #[test]
    fn phone_packet_carries_signal_and_negative_rssi() {
        let meta = RxMeta { from: 5, to: BROADCAST, id: 9, channel: 2, hop_limit: 2, hop_start: 3,
                            rx_time: 1_700_000_000, snr: -7, rssi: -110, relay_node: 0x55, ..RxMeta::default() };
        let frame = packet_to_phone(&meta, &[0x08, 0x01, 0x12, 0x01, b'x']).unwrap();
        let mut outer = ProtobufDecoder::new(&frame);
        assert_eq!(outer.read_tag(), Some((2, 2)));
        let mut packet = ProtobufDecoder::new(outer.read_bytes().unwrap());
        let mut seen = std::vec::Vec::new();
        while packet.has_more() {
            let (field, wire) = packet.read_tag().unwrap();
            match (field, wire) {
                (8, 5) => assert_eq!(f32::from_le_bytes(packet.read_fixed32().unwrap().to_le_bytes()), -7.0),
                (12, 0) => assert_eq!(packet.read_varint().unwrap() as i64 as i32, -110),
                (3, 0) => assert_eq!(packet.read_varint(), Some(2)),
                (_, wire) => assert!(packet.skip_field(wire)),
            }
            seen.push(field);
        }
        assert_eq!(seen, [1, 2, 3, 4, 6, 7, 8, 9, 12, 15, 19]);
    }

    #[test]
    fn node_generated_data_and_user_names() {
        let data = data_bytes(port::NODEINFO, &[0x12, 2, b'G', b'M', 0x1a, 1, b'G'], true, 77).unwrap();
        let view = parse_data(&data).unwrap();
        assert_eq!((view.port, view.want_response, view.request_id, view.has_bitfield), (port::NODEINFO, true, 77, true));
        assert_eq!(user_names(view.payload), Some(("GM", "G")));
        assert_eq!(position_time(&[0x0d, 1, 0, 0, 0, 0x25, 0x00, 0xf1, 0x53, 0x65]), Some(0x6553_f100));
    }

    #[test]
    fn own_position_reduces_precision_like_the_official_firmware() {
        let full = position_payload(414_149_383, 21_702_417, 12, 7, 6, 32);
        let mut reader = ProtobufDecoder::new(&full);
        assert_eq!(reader.read_tag(), Some((1, 5)));
        assert_eq!(reader.read_fixed32(), Some(414_149_383));
        let coarse = position_payload(414_149_383, 21_702_417, 12, 7, 6, 13);
        let mut reader = ProtobufDecoder::new(&coarse);
        reader.read_tag();
        let lat = reader.read_fixed32().unwrap() as i32;
        assert_eq!(lat, (414_149_383u32 & 0xfff8_0000) as i32 + (1 << 18));
        assert!((lat - 414_149_383).abs() < 1 << 19);
        let negative = position_payload(-338_666_667, -65_056_200, -3, 0, 0, 13);
        let mut reader = ProtobufDecoder::new(&negative);
        reader.read_tag();
        assert!((reader.read_fixed32().unwrap() as i32 + 338_666_667).abs() < 1 << 19);
    }

    #[test]
    fn empty_module_configs_and_queue_status_are_wire_compatible() {
        assert_eq!(empty_module_config(1).as_slice(), [0x4a, 2, 0x0a, 0]);
        assert_eq!(empty_module_config(13).as_slice(), [0x4a, 2, 0x6a, 0]);
        assert_eq!(queue_status(0, 0, 8, 8).as_slice(), [0x5a, 4, 0x10, 8, 0x18, 8]);
    }

    #[test]
    fn pki_fields_in_phone_packets() {
        // ToRadio{packet{to=!0000002a, decoded{TEXT,"hi"}, id=7, public_key=[9;32], pki_encrypted=true}}
        let data = [0x08, 0x01, 0x12, 0x02, b'h', b'i'];
        let mut packet = std::vec![0x15, 42, 0, 0, 0, 0x22, data.len() as u8];
        packet.extend_from_slice(&data);
        packet.extend_from_slice(&[0x35, 7, 0, 0, 0]);
        packet.extend_from_slice(&[0x82, 0x01, 32]);
        packet.extend_from_slice(&[9u8; 32]);
        packet.extend_from_slice(&[0x88, 0x01, 1]);
        let mut to_radio = std::vec![0x0a, packet.len() as u8];
        to_radio.extend_from_slice(&packet);
        let Some(ToRadio::Packet(parsed)) = parse_to_radio(&to_radio) else { panic!("paquet") };
        assert!(parsed.pki_encrypted);
        assert_eq!(parsed.public_key, Some([9u8; 32]));

        // FromRadio amb public_key (16) i pki_encrypted (17).
        let meta = RxMeta { from: 5, to: 6, id: 1, pki_key: Some([3u8; 32]), ..RxMeta::default() };
        let frame = packet_to_phone(&meta, &data).unwrap();
        assert!(frame.windows(3).any(|w| w == [0x82, 0x01, 32]));
        assert!(frame.windows(3).any(|w| w == [0x88, 0x01, 1]));
        let plain = packet_to_phone(&RxMeta { from: 5, to: 6, id: 1, ..RxMeta::default() }, &data).unwrap();
        assert!(!plain.windows(2).any(|w| w == [0x88, 0x01]));
    }

    #[test]
    fn user_public_key_and_pki_exclusions() {
        let mut user = std::vec![0x12, 1, b'A', 0x1a, 1, b'B', 0x42, 32];
        user.extend_from_slice(&[7u8; 32]);
        assert_eq!(user_public_key(&user), Some([7u8; 32]));
        assert_eq!(user_public_key(&[0x12, 1, b'A']), None);
        assert_eq!(user_public_key(&[0x42, 2, 1, 2]), None, "clau de mida incorrecta");
        assert!(pki_excluded(port::NODEINFO) && pki_excluded(port::ROUTING) && pki_excluded(port::POSITION)
                && pki_excluded(port::TRACEROUTE));
        assert!(!pki_excluded(port::TEXT) && !pki_excluded(port::ADMIN));
    }

    #[test]
    fn device_metrics_only_measured_fields() {
        let full = device_metrics(Some(63), Some(3900), 1.5, 120);
        assert_eq!(&full[..2], &[0x08, 63]);
        assert_eq!(&full[2..7], &[0x15, 0x9a, 0x99, 0x79, 0x40]); // 3,9 V
        assert_eq!(full[7], 0x25);
        assert_eq!(&full[12..], &[0x28, 120]);
        // Sense lectura de bateria: cap camp 1 ni 2 inventat.
        let unknown = device_metrics(None, None, 0.0, 5);
        assert_eq!(unknown[0], 0x25);
        let payload = telemetry_payload(0, &unknown);
        assert_eq!(payload[0], 0x12);
    }

    #[test]
    fn traceroute_response_gets_our_return_snr_and_unknown_hops() {
        // Resposta d'un traceroute: 1 salt d'anada conegut; a la tornada un relé desconegut.
        let mut route = RouteDiscovery::default();
        route.route.push(0x1111_1111).unwrap();
        route.snr_towards.push(-20).unwrap();
        route.snr_towards.push(12).unwrap();
        let decoded = RouteDiscovery::decode(&route.encode()).unwrap();
        assert_eq!(decoded, route);
        let mut back = decoded.clone();
        // Ha fet 2 salts fins a nosaltres, cap relé s'hi ha afegit: s'insereixen 2 desconeguts.
        back.update(Some(2), -7, false, true, 0xabcd);
        assert_eq!(back.route_back.as_slice(), &[BROADCAST, BROADCAST]);
        assert_eq!(back.snr_back.as_slice(), &[SNR_UNKNOWN, SNR_UNKNOWN, -28]);
        // La nostra pròpia SNR mai no és «desconeguda» encara que sigui molt baixa.
        let mut low = RouteDiscovery::default();
        low.update(None, -32, false, true, 1);
        assert_eq!(low.snr_back.as_slice(), &[-127]);
        // Petició adreçada a nosaltres: SNR cap al destí, sense el nostre id.
        let mut request = RouteDiscovery::default();
        request.update(Some(0), 5, true, true, 0x42);
        assert_eq!((request.route.len(), request.snr_towards.as_slice()), (0, &[20][..]));
    }

    #[test]
    fn route_discovery_accepts_unpacked_fields() {
        // route (fixed32 sense empaquetar) i snr_towards com a varint negatiu de 10 bytes.
        let mut bytes = std::vec![0x0d, 1, 0, 0, 0, 0x10];
        bytes.extend_from_slice(&[0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]);
        let decoded = RouteDiscovery::decode(&bytes).unwrap();
        assert_eq!(decoded.route.as_slice(), &[1]);
        assert_eq!(decoded.snr_towards.as_slice(), &[-20]);
        assert!(RouteDiscovery::decode(&[0x0a, 0x05, 1, 2]).is_none(), "malformat");
    }

    #[test]
    fn xeddsa_resign_and_verify_roundtrip() {
        let mut private = [0x33u8; 32];
        guaitamesh_meshtastic_pki::clamp(&mut private);
        let public = guaitamesh_meshtastic_pki::public_key(&private);
        // Data{TEXT, "hola", bitfield 0, xeddsa_signature brossa de 3 bytes}.
        let data = [0x08, 0x01, 0x12, 0x04, b'h', b'o', b'l', b'a', 0x48, 0x00, 0x52, 0x03, 9, 9, 9];
        let signed = resign_data(&data, 7, 8, BROADCAST, |message| {
            Some(guaitamesh_meshtastic_pki::xeddsa::sign(&private, message, &[1; 64]))
        }).unwrap();
        let view = parse_data(&signed).unwrap();
        assert_eq!(view.signature.map(<[u8]>::len), Some(64), "la brossa s'ha tret i s'ha signat");
        assert_eq!(verify_signature(&view, 7, 8, BROADCAST, Some(&public)), SignatureState::Valid);
        assert_eq!(verify_signature(&view, 7, 9, BROADCAST, Some(&public)), SignatureState::Invalid, "id lligat");
        assert_eq!(verify_signature(&view, 7, 8, BROADCAST, None), SignatureState::Unverifiable);
        let malformed = parse_data(&data).unwrap();
        assert_eq!(verify_signature(&malformed, 7, 8, BROADCAST, Some(&public)), SignatureState::Malformed);
        assert_eq!(verify_signature(&parse_data(&data[..10]).unwrap(), 7, 8, BROADCAST, Some(&public)), SignatureState::Absent);
    }

    #[test]
    fn smart_position_distance_matches_official_approximation() {
        // Barcelona (plaça de Catalunya) i 0,001° de latitud al nord: uns 111 m.
        let a = (413_870_000, 21_700_000);
        let b = (413_880_000, 21_700_000);
        let d = distance_m(a, b);
        assert!((d - 111.1).abs() < 0.5, "{d}");
        assert_eq!(distance_m(a, a), 0.0);
        // Antimeridià: 179,9 i −179,9 són a 0,2°, no a 359,8°.
        let d = distance_m((0, 1_799_000_000), (0, -1_799_000_000));
        assert!((d - 22_221.0).abs() < 50.0, "{d}");
        // Amb 13 bits (canal públic), moure's 100 m no canvia de cel·la.
        assert_eq!(imprecise(a.0, a.1, 13), imprecise(b.0, b.1, 13));
        assert_eq!(imprecise(a.0, a.1, 32), a);
    }
}
