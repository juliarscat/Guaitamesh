//! Bústia persistent de GuaitaMesh (lògica pura sobre `record_store`).
//!
//! Hi ha una bústia per xarxa dins del mateix magatzem. Cada missatge porta la
//! xarxa i no es barregen mai. Tipus de registre:
//!
//! - `1` missatge: rebut o enviat, amb metadades de ràdio i de protecció;
//! - `2` canvi d'estat: llegit, preferit, eliminat o estat de lliurament;
//! - `3` buidatge: esborra tots els missatges anteriors d'una xarxa (opcionalment
//!   excepte els preferits). Els registres anteriors al buidatge que es
//!   reciclen més tard mai no es traslladen, i per tant no poden reaparèixer.
//!
//! Política de retenció: es conserven a l'índex els `limit` missatges més
//! recents de cada xarxa (1.000 per defecte). Els no llegits i els preferits no
//! s'expulsen mai: quan el magatzem recicla un sector, es traslladen amb l'estat
//! actualitzat. Si no hi cap res més sense perdre'ls, `record` retorna `Full`.
//!
//! **Confidencialitat:** els textos es desen sense xifrar. Sense Flash
//! Encryption de l'ESP32-S3 qualsevol clau desada al mateix xip també es pot
//! llegir.

use crate::record_store::{Error, Flash, Location, Store};

pub const KIND_MESSAGE: u8 = 1;
pub const KIND_STATUS: u8 = 2;
pub const KIND_PURGE: u8 = 3;
pub const MAX_TEXT: usize = 233;
pub const DEFAULT_LIMIT: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Network {
    MeshCore = 1,
    Meshtastic = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Direction {
    Received = 0,
    Sent = 1,
}

/// Estat de lliurament d'un missatge enviat. Un ACK de ràdio **no** és una
/// confirmació de lectura humana.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Delivery {
    None = 0,
    Pending = 1,
    Transmitted = 2,
    /// ACK de ràdio del destinatari o d'un node que l'ha retransmès.
    Acknowledged = 3,
    Failed = 4,
    /// Retingut pel límit del cicle de treball.
    DutyLimited = 5,
    /// Un veí l'ha retransmès (ACK implícit): ha sortit a la xarxa, però el
    /// destinatari encara no l'ha confirmat.
    Relayed = 6,
    /// Cancel·lat abans d'emetre's (per exemple, en canviar de xarxa).
    Cancelled = 7,
    /// Caducat: estava a la cua o esperant confirmació quan el dispositiu es
    /// va reiniciar. Les cues són a la RAM, així que ja no s'emetrà ni es
    /// podrà confirmar. No vol dir que no hagi arribat: només que no se sap.
    Expired = 8,
}

impl Delivery {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Pending,
            2 => Self::Transmitted,
            3 => Self::Acknowledged,
            4 => Self::Failed,
            5 => Self::DutyLimited,
            6 => Self::Relayed,
            7 => Self::Cancelled,
            8 => Self::Expired,
            _ => Self::None,
        }
    }
}

/// Protecció criptogràfica real del missatge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Protection {
    Unknown = 0,
    /// Canal amb clau pública coneguda (p. ex. LongFast per defecte, Public de MeshCore).
    PublicKey = 1,
    /// Canal amb clau pròpia compartida pels membres.
    ChannelKey = 2,
    /// Directe xifrat extrem a extrem amb claus del node (ECDH / PKI).
    EndToEnd = 3,
    /// Sense xifratge.
    Plain = 4,
}

impl Protection {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::PublicKey,
            2 => Self::ChannelKey,
            3 => Self::EndToEnd,
            4 => Self::Plain,
            _ => Self::Unknown,
        }
    }
}

pub const FLAG_READ: u8 = 1;
pub const FLAG_FAVOURITE: u8 = 2;
pub const FLAG_DELETED: u8 = 4;
/// Ja s'ha lliurat a l'app. No fixa el missatge: es pot reciclar com qualsevol altre.
pub const FLAG_APP: u8 = 8;

/// D'on ve l'hora del missatge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TimeSource {
    /// No hi havia cap hora fiable: `timestamp` és 0.
    None = 0,
    Gps = 1,
    App = 2,
    /// Hora que porta el missatge (l'ha posada el remitent).
    Sender = 3,
    /// Rellotge de bateria del dispositiu (PCF8563), posat en hora abans.
    Rtc = 4,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub network: Network,
    pub direction: Direction,
    pub flags: u8,
    pub protection: Protection,
    pub delivery: Delivery,
    /// Identificador del paquet (Meshtastic) o resum del missatge (MeshCore).
    pub id: u32,
    /// Remitent (rebuts) o destinatari (enviats). `0xffffffff` = difusió.
    pub peer: u32,
    pub channel: u8,
    pub hops: Option<u8>,
    pub rssi: Option<i16>,
    /// SNR en dB (enter, com el dona la ràdio).
    pub snr: Option<i8>,
    pub time_source: TimeSource,
    pub timestamp: u32,
    pub text: String,
}

impl Message {
    pub fn key(&self) -> (Network, Direction, u32, u32) {
        (self.network, self.direction, self.peer, self.id)
    }

    pub fn encode(&self) -> Vec<u8> {
        let text = truncate(&self.text, MAX_TEXT);
        let mut out = Vec::with_capacity(24 + text.len());
        out.extend_from_slice(&[self.network as u8, self.direction as u8, self.flags, self.protection as u8,
                                self.delivery as u8, self.channel, self.hops.unwrap_or(0xff), self.time_source as u8]);
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.peer.to_le_bytes());
        out.extend_from_slice(&self.timestamp.to_le_bytes());
        out.extend_from_slice(&self.rssi.unwrap_or(i16::MIN).to_le_bytes());
        out.push(self.snr.unwrap_or(i8::MIN) as u8);
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 24 {
            return None;
        }
        let network = match bytes[0] { 1 => Network::MeshCore, 2 => Network::Meshtastic, _ => return None };
        let direction = match bytes[1] { 0 => Direction::Received, 1 => Direction::Sent, _ => return None };
        let length = usize::from(bytes[23]);
        let text = std::str::from_utf8(bytes.get(24..24 + length)?).ok()?.to_string();
        let rssi = i16::from_le_bytes([bytes[20], bytes[21]]);
        let snr = bytes[22] as i8;
        Some(Self {
            network,
            direction,
            flags: bytes[2],
            protection: Protection::from_u8(bytes[3]),
            delivery: Delivery::from_u8(bytes[4]),
            channel: bytes[5],
            hops: (bytes[6] != 0xff).then_some(bytes[6]),
            time_source: match bytes[7] { 1 => TimeSource::Gps, 2 => TimeSource::App, 3 => TimeSource::Sender, 4 => TimeSource::Rtc, _ => TimeSource::None },
            id: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            peer: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            timestamp: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            rssi: (rssi != i16::MIN).then_some(rssi),
            snr: (snr != i8::MIN).then_some(snr),
            text,
        })
    }
}

/// Talla un text a `max` bytes sense trencar cap caràcter UTF-8.
pub fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn encode_status(key: (Network, Direction, u32, u32), flags: u8, delivery: Delivery) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0] = key.0 as u8;
    out[1] = key.1 as u8;
    out[2] = flags;
    out[3] = delivery as u8;
    out[4..8].copy_from_slice(&key.2.to_le_bytes());
    out[8..12].copy_from_slice(&key.3.to_le_bytes());
    out
}

fn decode_status(bytes: &[u8]) -> Option<((Network, Direction, u32, u32), u8, Delivery)> {
    if bytes.len() < 12 {
        return None;
    }
    let network = match bytes[0] { 1 => Network::MeshCore, 2 => Network::Meshtastic, _ => return None };
    let direction = match bytes[1] { 0 => Direction::Received, 1 => Direction::Sent, _ => return None };
    let key = (network, direction, u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
               u32::from_le_bytes(bytes[8..12].try_into().unwrap()));
    Some((key, bytes[2], Delivery::from_u8(bytes[3])))
}

/// Entrada de l'índex en memòria (sense el text, que es llegeix de la flash).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: (Network, Direction, u32, u32),
    pub flags: u8,
    pub delivery: Delivery,
    pub timestamp: u32,
    pub location: Location,
    /// Ordre d'arribada (creixent).
    pub serial: u32,
}

impl Entry {
    fn pinned(&self) -> bool {
        self.flags & FLAG_DELETED == 0
            && (self.flags & FLAG_FAVOURITE != 0 || (self.key.1 == Direction::Received && self.flags & FLAG_READ == 0))
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub total: usize,
    pub unread: usize,
    pub favourites: usize,
}

pub struct Mailbox<F: Flash> {
    store: Store<F>,
    entries: Vec<Entry>,
    limit: usize,
    serial: u32,
}

impl<F: Flash> Mailbox<F> {
    pub fn open(flash: F, limit: usize) -> Result<Self, Error> {
        let mut store = Store::mount(flash)?;
        let mut entries: Vec<Entry> = Vec::new();
        let mut serial = 0u32;
        store.for_each(|location, kind, payload| match kind {
            KIND_MESSAGE => {
                if let Some(message) = Message::decode(payload) {
                    let key = message.key();
                    // Un missatge traslladat substitueix l'entrada antiga.
                    entries.retain(|entry| entry.key != key);
                    serial += 1;
                    entries.push(Entry { key, flags: message.flags, delivery: message.delivery,
                                         timestamp: message.timestamp, location, serial });
                }
            }
            KIND_STATUS => {
                if let Some((key, flags, delivery)) = decode_status(payload) {
                    if let Some(entry) = entries.iter_mut().find(|entry| entry.key == key) {
                        entry.flags = flags;
                        if delivery != Delivery::None { entry.delivery = delivery; }
                    }
                }
            }
            KIND_PURGE => {
                if let [network @ (1 | 2), keep_favourites, ..] = *payload {
                    let network = if network == 1 { Network::MeshCore } else { Network::Meshtastic };
                    entries.retain(|entry| entry.key.0 != network
                        || (keep_favourites != 0 && entry.flags & FLAG_FAVOURITE != 0));
                }
            }
            _ => {}
        })?;
        let mut mailbox = Self { store, entries, limit: limit.max(1), serial };
        mailbox.apply_retention();
        Ok(mailbox)
    }

    pub fn into_flash(self) -> F {
        self.store.into_flash()
    }

    pub fn capacity_kb(&self) -> u32 {
        (self.store.sectors() * 4) as u32
    }

    pub fn store_usage(&self) -> (usize, usize) {
        self.store.usage()
    }

    fn apply_retention(&mut self) {
        for network in [Network::MeshCore, Network::Meshtastic] {
            let mut count = self.entries.iter().filter(|entry| entry.key.0 == network && entry.flags & FLAG_DELETED == 0).count();
            if count <= self.limit {
                continue;
            }
            // Fora de l'índex els més antics que no estan fixats.
            let mut index = 0;
            while count > self.limit && index < self.entries.len() {
                let entry = self.entries[index];
                if entry.key.0 == network && !entry.pinned() {
                    self.entries.remove(index);
                    count -= 1;
                } else {
                    index += 1;
                }
            }
        }
        self.entries.retain(|entry| entry.flags & FLAG_DELETED == 0);
    }

    fn append(&mut self, kind: u8, payload: &[u8]) -> Result<Location, Error> {
        let Self { store, entries, .. } = self;
        let snapshot: Vec<Entry> = entries.clone();
        let mut keep = |kind: u8, payload: &[u8]| -> Option<Vec<u8>> {
            if kind != KIND_MESSAGE { return None; }
            let mut message = Message::decode(payload)?;
            let entry = snapshot.iter().find(|entry| entry.key == message.key())?;
            if !entry.pinned() { return None; }
            // Es trasllada amb l'estat actual: els registres d'estat ja no calen.
            message.flags = entry.flags;
            message.delivery = entry.delivery;
            Some(message.encode())
        };
        let mut relocated: Vec<((Network, Direction, u32, u32), Location)> = Vec::new();
        let mut moved = |_: u8, payload: &[u8], location: Location| {
            if let Some(message) = Message::decode(payload) { relocated.push((message.key(), location)); }
        };
        let result = store.append(kind, payload, &mut keep, &mut moved);
        let recycled = store.recycled().to_vec();
        if !recycled.is_empty() {
            // Les entrades d'un sector reciclat que no s'han traslladat ja no existeixen.
            entries.retain(|entry| !recycled.contains(&entry.location.sector)
                || relocated.iter().any(|(key, _)| *key == entry.key));
        }
        for (key, location) in relocated {
            if let Some(entry) = entries.iter_mut().find(|entry| entry.key == key) {
                entry.location = location;
            }
        }
        result
    }

    /// Desa un missatge nou. Retorna `false` si és un duplicat.
    pub fn record(&mut self, message: &Message) -> Result<bool, Error> {
        let key = message.key();
        if self.entries.iter().any(|entry| entry.key == key) {
            return Ok(false);
        }
        let location = self.append(KIND_MESSAGE, &message.encode())?;
        self.serial += 1;
        self.entries.push(Entry { key, flags: message.flags, delivery: message.delivery,
                                  timestamp: message.timestamp, location, serial: self.serial });
        self.apply_retention();
        Ok(true)
    }

    fn set_state(&mut self, key: (Network, Direction, u32, u32), change: impl Fn(&mut Entry)) -> Result<bool, Error> {
        let Some(position) = self.entries.iter().position(|entry| entry.key == key) else { return Ok(false) };
        let mut entry = self.entries[position];
        let before = entry;
        change(&mut entry);
        if entry == before {
            return Ok(true);
        }
        self.append(KIND_STATUS, &encode_status(key, entry.flags, entry.delivery))?;
        if let Some(current) = self.entries.iter_mut().find(|candidate| candidate.key == key) {
            current.flags = entry.flags;
            current.delivery = entry.delivery;
        }
        if entry.flags & FLAG_DELETED != 0 {
            self.entries.retain(|candidate| candidate.key != key);
        }
        Ok(true)
    }

    pub fn set_delivery(&mut self, key: (Network, Direction, u32, u32), delivery: Delivery) -> Result<bool, Error> {
        self.set_state(key, |entry| entry.delivery = delivery)
    }

    pub fn set_flag(&mut self, key: (Network, Direction, u32, u32), flag: u8, on: bool) -> Result<bool, Error> {
        self.set_state(key, |entry| if on { entry.flags |= flag } else { entry.flags &= !flag })
    }

    /// Marca com a caducats els enviats que encara esperaven sortir o ser
    /// confirmats. Cal cridar-ho una vegada en arrencar, abans d'encuar res.
    ///
    /// Un text de canal de MeshCore no rep mai cap confirmació: un cop emès,
    /// «emès» ja és el seu estat final i no caduca.
    pub fn expire_unfinished(&mut self) -> Result<usize, Error> {
        let final_when_sent = |entry: &Entry| entry.key.0 == Network::MeshCore && entry.key.2 == u32::MAX;
        let stale: Vec<_> = self.entries.iter()
            .filter(|entry| entry.key.1 == Direction::Sent
                && match entry.delivery {
                    Delivery::Pending | Delivery::DutyLimited => true,
                    Delivery::Transmitted => !final_when_sent(entry),
                    _ => false,
                })
            .map(|entry| entry.key)
            .collect();
        for key in &stale {
            self.set_delivery(*key, Delivery::Expired)?;
        }
        Ok(stale.len())
    }

    /// Esborra l'historial d'una xarxa. Retorna quants missatges s'han esborrat.
    pub fn purge(&mut self, network: Network, keep_favourites: bool) -> Result<usize, Error> {
        let before = self.entries.len();
        let gone = |entry: &Entry| entry.key.0 == network && !(keep_favourites && entry.flags & FLAG_FAVOURITE != 0);
        if !self.entries.iter().any(gone) {
            return Ok(0);
        }
        // Primer es treuen de l'índex perquè un reciclatge no els traslladi.
        let removed: Vec<Entry> = self.entries.iter().copied().filter(gone).collect();
        self.entries.retain(|entry| !gone(entry));
        if let Err(error) = self.append(KIND_PURGE, &[network as u8, keep_favourites.into()]) {
            self.entries.extend(removed);
            self.entries.sort_by_key(|entry| entry.serial);
            return Err(error);
        }
        Ok(before - self.entries.len())
    }

    pub fn counts(&self, network: Network) -> Counts {
        let mut counts = Counts::default();
        for entry in self.entries.iter().filter(|entry| entry.key.0 == network) {
            counts.total += 1;
            if entry.key.1 == Direction::Received && entry.flags & FLAG_READ == 0 { counts.unread += 1; }
            if entry.flags & FLAG_FAVOURITE != 0 { counts.favourites += 1; }
        }
        counts
    }

    /// El missatge més antic que l'app encara no ha rebut.
    /// `skip` són claus ja reservades (a la cua, o pendents de desar la marca).
    pub fn next_for_app(&self, network: Network, direction: Option<Direction>,
                        skip: &[(Network, Direction, u32, u32)]) -> Option<&Entry> {
        self.entries.iter().find(|entry| {
            entry.key.0 == network
                && direction.is_none_or(|wanted| entry.key.1 == wanted)
                && entry.flags & (FLAG_APP | FLAG_DELETED) == 0
                && !skip.contains(&entry.key)
        })
    }

    pub fn flags_of(&self, key: (Network, Direction, u32, u32)) -> Option<u8> {
        self.entries.iter().find(|entry| entry.key == key).map(|entry| entry.flags)
    }

    /// Entrades d'una xarxa, de la més nova a la més antiga.
    pub fn list(&self, network: Network) -> impl Iterator<Item = &Entry> {
        self.entries.iter().rev().filter(move |entry| entry.key.0 == network)
    }

    /// Llegeix el missatge complet d'una entrada.
    pub fn load(&mut self, entry: &Entry) -> Option<Message> {
        let mut buffer = vec![0u8; crate::record_store::MAX_PAYLOAD];
        let (kind, length) = self.store.read(entry.location, &mut buffer).ok()?;
        if kind != KIND_MESSAGE { return None; }
        let mut message = Message::decode(&buffer[..length])?;
        if message.key() != entry.key { return None; }
        message.flags = entry.flags;
        message.delivery = entry.delivery;
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record_store::RamFlash;

    fn message(network: Network, id: u32, text: &str) -> Message {
        Message {
            network, direction: Direction::Received, flags: 0, protection: Protection::ChannelKey,
            delivery: Delivery::None, id, peer: 0x1234_5678, channel: 0, hops: Some(1), rssi: Some(-97),
            snr: Some(-22), time_source: TimeSource::None, timestamp: 0, text: text.into(),
        }
    }

    #[test]
    fn encode_roundtrip_keeps_catalan_text() {
        let original = message(Network::Meshtastic, 7, "Bon dia! Ça va? L·l, àèéíòóú");
        assert_eq!(Message::decode(&original.encode()), Some(original.clone()));
        let mut unknown = original;
        unknown.rssi = None;
        unknown.snr = None;
        unknown.hops = None;
        assert_eq!(Message::decode(&unknown.encode()), Some(unknown));
        assert_eq!(truncate("aç", 2), "a");
    }

    #[test]
    fn messages_survive_reopen_with_state_and_dedupe() {
        let mut mailbox = Mailbox::open(RamFlash::new(8), DEFAULT_LIMIT).unwrap();
        assert!(mailbox.record(&message(Network::Meshtastic, 1, "hola")).unwrap());
        assert!(!mailbox.record(&message(Network::Meshtastic, 1, "hola")).unwrap(), "duplicat");
        assert!(mailbox.record(&message(Network::MeshCore, 1, "altra xarxa")).unwrap());
        let mut sent = message(Network::Meshtastic, 2, "rebut");
        sent.direction = Direction::Sent;
        sent.delivery = Delivery::Pending;
        mailbox.record(&sent).unwrap();
        mailbox.set_delivery(sent.key(), Delivery::Acknowledged).unwrap();
        mailbox.set_flag(message(Network::Meshtastic, 1, "").key(), FLAG_READ, true).unwrap();
        mailbox.set_flag(message(Network::Meshtastic, 1, "").key(), FLAG_APP, true).unwrap();

        let mut mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        assert_eq!(mailbox.counts(Network::Meshtastic), Counts { total: 2, unread: 0, favourites: 0 });
        assert_eq!(mailbox.counts(Network::MeshCore).unread, 1);
        let newest = *mailbox.list(Network::Meshtastic).next().unwrap();
        let loaded = mailbox.load(&newest).unwrap();
        assert_eq!((loaded.text.as_str(), loaded.delivery), ("rebut", Delivery::Acknowledged));
        // El rebut ja s'havia lliurat a l'app: no es torna a oferir. L'enviat, sí.
        assert!(mailbox.next_for_app(Network::Meshtastic, Some(Direction::Received), &[]).is_none());
        let pending = mailbox.next_for_app(Network::Meshtastic, None, &[]).unwrap();
        assert_eq!(pending.key, sent.key());
        let received = mailbox.list(Network::Meshtastic).find(|entry| entry.key.1 == Direction::Received).unwrap().key;
        assert_eq!(mailbox.flags_of(received).unwrap() & FLAG_APP, FLAG_APP);
        // Encara és un duplicat després de reobrir.
        assert!(!mailbox.record(&message(Network::Meshtastic, 1, "hola")).unwrap());
    }

    #[test]
    fn unread_and_favourites_survive_ring_recycling() {
        let mut mailbox = Mailbox::open(RamFlash::new(4), 50).unwrap();
        let mut favourite = message(Network::Meshtastic, 1, "preferit");
        favourite.flags = FLAG_FAVOURITE | FLAG_READ;
        mailbox.record(&favourite).unwrap();
        mailbox.record(&message(Network::MeshCore, 1, "no llegit")).unwrap();
        for id in 2..600u32 {
            let mut filler = message(Network::Meshtastic, id, &"x".repeat(80));
            filler.flags = FLAG_READ;
            mailbox.record(&filler).unwrap();
        }
        let mut mailbox = Mailbox::open(mailbox.into_flash(), 50).unwrap();
        let texts: Vec<String> = mailbox.list(Network::Meshtastic).copied().collect::<Vec<_>>().iter()
            .filter_map(|entry| mailbox.load(entry)).map(|message| message.text).collect();
        assert!(texts.contains(&"preferit".to_string()));
        assert!(texts.len() <= 51);
        assert_eq!(mailbox.counts(Network::MeshCore).unread, 1);
        let entry = *mailbox.list(Network::MeshCore).next().unwrap();
        assert_eq!(mailbox.load(&entry).unwrap().text, "no llegit");
    }

    #[test]
    fn deleted_messages_disappear_and_are_not_moved() {
        let mut mailbox = Mailbox::open(RamFlash::new(4), DEFAULT_LIMIT).unwrap();
        let first = message(Network::Meshtastic, 1, "esborra'm");
        mailbox.record(&first).unwrap();
        mailbox.set_flag(first.key(), FLAG_DELETED, true).unwrap();
        assert_eq!(mailbox.counts(Network::Meshtastic).total, 0);
        let mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        assert_eq!(mailbox.counts(Network::Meshtastic).total, 0);
    }

    #[test]
    fn app_delivery_offers_oldest_first_and_does_not_pin() {
        let mut mailbox = Mailbox::open(RamFlash::new(4), 2).unwrap();
        mailbox.record(&message(Network::Meshtastic, 1, "antic")).unwrap();
        mailbox.record(&message(Network::Meshtastic, 2, "nou")).unwrap();
        let oldest = mailbox.next_for_app(Network::Meshtastic, None, &[]).unwrap().key;
        assert_eq!(oldest.3, 1);
        assert_eq!(mailbox.next_for_app(Network::Meshtastic, None, &[oldest]).unwrap().key.3, 2);
        mailbox.set_flag(oldest, FLAG_READ, true).unwrap();
        mailbox.set_flag(oldest, FLAG_APP, true).unwrap();
        assert_eq!(mailbox.next_for_app(Network::Meshtastic, None, &[]).unwrap().key.3, 2);
        for id in 3..40u32 {
            let mut filler = message(Network::Meshtastic, id, "x");
            filler.flags = FLAG_READ | FLAG_APP;
            mailbox.record(&filler).unwrap();
        }
        let kept: Vec<u32> = mailbox.list(Network::Meshtastic).map(|entry| entry.key.3).collect();
        assert!(!kept.contains(&1), "lliurat a l'app i llegit: es pot reciclar");
        assert!(kept.contains(&2));
        assert!(kept.len() <= 2);
    }

    #[test]
    fn unfinished_sends_expire_after_reboot() {
        let mut mailbox = Mailbox::open(RamFlash::new(8), DEFAULT_LIMIT).unwrap();
        let states = [Delivery::Pending, Delivery::Transmitted, Delivery::DutyLimited,
                      Delivery::Acknowledged, Delivery::Relayed, Delivery::Failed];
        for (id, delivery) in states.iter().enumerate() {
            let mut sent = message(Network::Meshtastic, id as u32, "enviat");
            sent.direction = Direction::Sent;
            sent.delivery = *delivery;
            mailbox.record(&sent).unwrap();
        }
        mailbox.record(&message(Network::Meshtastic, 99, "rebut")).unwrap();
        let mut mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        assert_eq!(mailbox.expire_unfinished().unwrap(), 3);
        assert_eq!(mailbox.expire_unfinished().unwrap(), 0, "idempotent");
        let mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        let mut found: Vec<(u32, Delivery)> = mailbox.list(Network::Meshtastic)
            .filter(|entry| entry.key.1 == Direction::Sent).map(|entry| (entry.key.3, entry.delivery)).collect();
        found.sort_by_key(|item| item.0);
        assert_eq!(found, vec![(0, Delivery::Expired), (1, Delivery::Expired), (2, Delivery::Expired),
                               (3, Delivery::Acknowledged), (4, Delivery::Relayed), (5, Delivery::Failed)]);
    }

    #[test]
    fn purge_clears_one_network_and_survives_recycling() {
        let mut mailbox = Mailbox::open(RamFlash::new(4), DEFAULT_LIMIT).unwrap();
        let mut favourite = message(Network::Meshtastic, 1, "preferit");
        favourite.flags = FLAG_FAVOURITE;
        mailbox.record(&favourite).unwrap();
        mailbox.record(&message(Network::Meshtastic, 2, "no llegit")).unwrap();
        mailbox.record(&message(Network::MeshCore, 3, "altra xarxa")).unwrap();
        assert_eq!(mailbox.purge(Network::Meshtastic, true).unwrap(), 1);
        assert_eq!(mailbox.counts(Network::Meshtastic), Counts { total: 1, unread: 1, favourites: 1 });
        assert_eq!(mailbox.purge(Network::Meshtastic, true).unwrap(), 0);
        // Molts missatges després: el ring recicla el sector del buidatge.
        for id in 10..600u32 {
            let mut filler = message(Network::MeshCore, id, &"x".repeat(80));
            filler.flags = FLAG_READ;
            mailbox.record(&filler).unwrap();
        }
        let mut mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        let ids: Vec<u32> = mailbox.list(Network::Meshtastic).map(|entry| entry.key.3).collect();
        assert_eq!(ids, vec![1], "el no llegit esborrat no torna");
        assert!(mailbox.list(Network::MeshCore).any(|entry| entry.key.3 == 3));
        assert_eq!(mailbox.purge(Network::Meshtastic, false).unwrap(), 1);
        let mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        assert_eq!(mailbox.counts(Network::Meshtastic).total, 0);
    }

    #[test]
    fn retention_keeps_limit_per_network() {
        let mut mailbox = Mailbox::open(RamFlash::new(16), 10).unwrap();
        for id in 0..30u32 {
            let mut item = message(Network::Meshtastic, id, "m");
            item.flags = FLAG_READ;
            mailbox.record(&item).unwrap();
        }
        assert_eq!(mailbox.counts(Network::Meshtastic).total, 10);
        assert_eq!(mailbox.list(Network::Meshtastic).next().unwrap().key.3, 29);
    }

    #[test]
    fn meshcore_channel_texts_stay_sent_after_reboot() {
        let mut mailbox = Mailbox::open(RamFlash::new(8), DEFAULT_LIMIT).unwrap();
        // Text de canal de MeshCore (sense ACK possible): emès i en cua.
        for (id, delivery) in [(1, Delivery::Transmitted), (2, Delivery::Pending)] {
            let mut sent = message(Network::MeshCore, id, "canal");
            sent.direction = Direction::Sent;
            sent.peer = u32::MAX;
            sent.delivery = delivery;
            mailbox.record(&sent).unwrap();
        }
        // Directe de MeshCore emès: esperava l'ACK del destinatari.
        let mut direct = message(Network::MeshCore, 3, "directe");
        direct.direction = Direction::Sent;
        direct.delivery = Delivery::Transmitted;
        mailbox.record(&direct).unwrap();
        let mut mailbox = Mailbox::open(mailbox.into_flash(), DEFAULT_LIMIT).unwrap();
        assert_eq!(mailbox.expire_unfinished().unwrap(), 2);
        let mut found: Vec<(u32, Delivery)> = mailbox.list(Network::MeshCore)
            .filter(|entry| entry.key.1 == Direction::Sent).map(|entry| (entry.key.3, entry.delivery)).collect();
        found.sort_by_key(|item| item.0);
        assert_eq!(found, vec![(1, Delivery::Transmitted), (2, Delivery::Expired), (3, Delivery::Expired)]);
    }
}
