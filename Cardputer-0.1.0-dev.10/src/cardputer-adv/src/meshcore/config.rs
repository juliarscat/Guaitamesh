// Al Cardputer ADV, la NVS per defecte és compartida amb el Launcher i les altres
// aplicacions: GuaitaMesh hi desa les seves dades en una partició NVS pròpia.
#[cfg(not(feature = "cardputer-adv"))]
use esp_idf_svc::nvs::EspDefaultNvs;
#[cfg(feature = "cardputer-adv")]
use esp_idf_svc::nvs::EspCustomNvs as EspDefaultNvs;
use guaitamesh_meshcore_wire::{channel::PUBLIC_CHANNEL, companion::*, direct::OUT_PATH_UNKNOWN};

pub type Contact = [u8; CONTACT_FRAME];
pub const CATALUNYA: u32 = 869_618_000;
pub const DEFAULT_FREQUENCY: u32 = if cfg!(feature = "thinknode-m5-v2") { CATALUNYA } else { FREQUENCY_KHZ * 1000 };

pub fn modulation(frequency: u32) -> (u8, u8) {
    if frequency == CATALUNYA { (7, 6) } else { (8, 8) }
}

// Contact record = RESP_CODE_CONTACT frame (MyMesh::writeContactRespFrame).
pub const KEY: core::ops::Range<usize> = 1..33;
pub const TYPE: usize = 33;
pub const OUT_PATH_LEN: usize = 35;
pub const OUT_PATH: core::ops::Range<usize> = 36..100;
pub const NAME: core::ops::Range<usize> = 100..132;
pub const LAST_ADVERT: core::ops::Range<usize> = 132..136;
pub const LAT_LON: core::ops::Range<usize> = 136..144;
pub const LASTMOD: core::ops::Range<usize> = 144..148;

pub struct Config {
    pub channels: [[u8; 48]; CHANNELS],
    pub contacts: heapless::Vec<Contact, CONTACTS>,
    pub frequency: u32,
    pub tx_dbm: u8,
}

impl Config {
    pub fn load(nvs: &mut EspDefaultNvs, existing_identity: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let mut channels = [[0; 48]; CHANNELS];
        channels[0][..6].copy_from_slice(b"Public");
        channels[0][32..].copy_from_slice(&PUBLIC_CHANNEL);
        for (index, channel) in channels.iter_mut().enumerate() {
            if nvs.get_blob(&format!("ch{index}-v1"), channel)?.is_some_and(|x| x.len() != 48) {
                return Err("canal MeshCore desat amb mida invàlida".into());
            }
        }
        let mut contacts = heapless::Vec::new();
        let mut blob = [0; CONTACT_FRAME * CONTACTS];
        if let Some(bytes) = nvs.get_blob("contacts-v1", &mut blob)? {
            if bytes.len() % CONTACT_FRAME != 0 { return Err("llista MeshCore desada invàlida".into()); }
            for record in bytes.chunks_exact(CONTACT_FRAME) {
                let _ = contacts.push(record.try_into().unwrap());
            }
        }
        let stored_frequency = nvs.get_u32("profile-v1")?.filter(|freq| allowed(*freq));
        let frequency = stored_frequency.unwrap_or(if existing_identity { FREQUENCY_KHZ * 1000 } else { DEFAULT_FREQUENCY });
        let tx_dbm = nvs.get_u8("power-v1")?.filter(|dbm| *dbm <= MAX_TX_DBM)
            .unwrap_or(if frequency == CATALUNYA { 22 } else { 0 });
        if nvs.get_u8("power-v1")? != Some(tx_dbm) {
            nvs.set_u8("power-v1", tx_dbm)?;
        }
        if stored_frequency.is_none() {
            nvs.set_u32("profile-v1", frequency)?;
        }
        Ok(Self { channels, contacts, frequency, tx_dbm })
    }

    pub fn channel(&self, index: u8) -> Option<&[u8; 48]> {
        self.channels.get(index as usize).filter(|entry| entry[0] != 0)
    }

    pub fn set_channel(&mut self, nvs: &mut EspDefaultNvs, index: u8, data: &[u8]) -> Result<(), u8> {
        let slot = self.channels.get_mut(index as usize).ok_or(6u8)?;
        let data: [u8; 48] = data.try_into().map_err(|_| 6u8)?;
        let name = &data[..32];
        let end = name.iter().position(|byte| *byte == 0).unwrap_or(32);
        // Valida com l'oficial: nom UTF-8 sense caràcters de control. Un nom buit
        // escombra la ranura — així és com l'app elimina un canal, fins i tot el Public.
        if std::str::from_utf8(&name[..end]).ok()
            .is_none_or(|name| name.chars().any(char::is_control))
        {
            return Err(6);
        }
        if *slot != data {
            nvs.set_blob(&format!("ch{index}-v1"), &data).map_err(|_| 5u8)?;
            *slot = data;
        }
        Ok(())
    }

    pub fn set_contact(&mut self, nvs: &mut EspDefaultNvs, data: &[u8], now: u32) -> Result<(), u8> {
        if !(136..=CONTACT_FRAME).contains(&data.len()) || (data.len() != 136 && data.len() != 144 && data.len() != CONTACT_FRAME)
            || data[KEY].iter().all(|byte| *byte == 0)
        {
            return Err(6);
        }
        let mut contact = [0; CONTACT_FRAME];
        contact[..data.len()].copy_from_slice(data);
        contact[0] = 3;
        contact[NAME.end - 1] = 0;
        contact[LASTMOD].copy_from_slice(&now.to_le_bytes());
        let mut contacts = self.contacts.clone();
        if let Some(existing) = contacts.iter_mut().find(|old| old[KEY] == contact[KEY]) {
            *existing = contact;
        } else {
            contacts.push(contact).map_err(|_| 3u8)?;
        }
        self.persist_contacts(nvs, contacts)
    }

    /// Afegeix o actualitza un contacte a partir d'un anunci signat rebut.
    /// Retorna `Some(nou)` si el registre ha canviat. Quan la llista és plena,
    /// substitueix el contacte modificat fa més temps.
    pub fn observe_advert(&mut self, nvs: &mut EspDefaultNvs, key: &[u8; 32], role: u8, name: &str,
                          timestamp: u32, location: Option<[u8; 8]>, now: u32) -> Option<(bool, Option<[u8; 32]>)> {
        let mut contacts = self.contacts.clone();
        let mut evicted = None;
        let (index, is_new) = match contacts.iter().position(|old| old[KEY] == key[..]) {
            Some(index) => {
                let previous = u32::from_le_bytes(contacts[index][LAST_ADVERT].try_into().unwrap());
                if timestamp <= previous { return None; } // Replayed or older advert.
                (index, false)
            }
            None => {
                let mut contact = [0; CONTACT_FRAME];
                contact[0] = 3;
                contact[KEY].copy_from_slice(key);
                contact[OUT_PATH_LEN] = OUT_PATH_UNKNOWN;
                if contacts.is_full() {
                    let oldest = contacts.iter().enumerate()
                        .min_by_key(|(_, record)| u32::from_le_bytes(record[LASTMOD].try_into().unwrap()))?.0;
                    // L'app ho ha de saber (PUSH_CODE_CONTACT_DELETED), no s'esborra en silenci.
                    evicted = Some(contacts[oldest][KEY].try_into().unwrap());
                    contacts.remove(oldest);
                }
                contacts.push(contact).ok()?;
                (contacts.len() - 1, true)
            }
        };
        let record = &mut contacts[index];
        let mut stored_name = [0u8; 32];
        let len = name.len().min(31);
        stored_name[..len].copy_from_slice(&name.as_bytes()[..len]);
        let changed = is_new || record[TYPE] != role || record[NAME] != stored_name[..];
        record[TYPE] = role;
        record[NAME].copy_from_slice(&stored_name);
        record[LAST_ADVERT].copy_from_slice(&timestamp.to_le_bytes());
        if let Some(location) = location { record[LAT_LON].copy_from_slice(&location); }
        record[LASTMOD].copy_from_slice(&now.to_le_bytes());
        if changed {
            self.persist_contacts(nvs, contacts).ok()?;
        } else {
            self.contacts = contacts;
        }
        Some((is_new, evicted))
    }

    /// Desa el camí de sortida rebut en un PATH (byte de longitud codificat).
    pub fn set_path(&mut self, nvs: &mut EspDefaultNvs, index: usize, path_len: u8, path: &[u8], now: u32) -> Result<(), u8> {
        let mut contacts = self.contacts.clone();
        let record = contacts.get_mut(index).ok_or(2u8)?;
        if path.len() > OUT_PATH.len() { return Err(6); }
        let unchanged = record[OUT_PATH_LEN] == path_len && record[OUT_PATH][..path.len()] == *path;
        record[OUT_PATH_LEN] = path_len;
        record[OUT_PATH].fill(0);
        record[OUT_PATH.start..OUT_PATH.start + path.len()].copy_from_slice(path);
        record[LASTMOD].copy_from_slice(&now.to_le_bytes());
        if unchanged {
            self.contacts = contacts;
            Ok(())
        } else {
            self.persist_contacts(nvs, contacts)
        }
    }

    pub fn reset_path(&mut self, nvs: &mut EspDefaultNvs, key: &[u8]) -> Result<(), u8> {
        let index = self.contacts.iter().position(|old| &old[KEY] == key).ok_or(2u8)?;
        let mut contacts = self.contacts.clone();
        contacts[index][OUT_PATH_LEN] = OUT_PATH_UNKNOWN;
        contacts[index][OUT_PATH].fill(0);
        self.persist_contacts(nvs, contacts)
    }

    pub fn remove(&mut self, nvs: &mut EspDefaultNvs, key: &[u8]) -> Result<(), u8> {
        let mut contacts = self.contacts.clone();
        let index = contacts.iter().position(|old| &old[KEY] == key).ok_or(2u8)?;
        contacts.remove(index);
        self.persist_contacts(nvs, contacts)
    }

    fn persist_contacts(&mut self, nvs: &mut EspDefaultNvs, contacts: heapless::Vec<Contact, CONTACTS>) -> Result<(), u8> {
        nvs.set_blob("contacts-v1", contacts.as_slice().as_flattened()).map_err(|_| 5u8)?;
        self.contacts = contacts;
        Ok(())
    }

    pub fn set_profile(&mut self, nvs: &mut EspDefaultNvs, data: &[u8]) -> Result<(), u8> {
        let [11, a, b, c, d, 0x24, 0xf4, 0, 0, sf, cr, tail @ ..] = data else { return Err(6) };
        if !matches!(tail, [] | [0]) { return Err(6); }
        let frequency = u32::from_le_bytes([*a, *b, *c, *d]).checked_mul(1000).ok_or(6u8)?;
        if !allowed(frequency) || modulation(frequency) != (*sf, *cr) { return Err(6); }
        if frequency != self.frequency {
            nvs.set_u32("profile-v1", frequency).map_err(|_| 5u8)?;
            self.frequency = frequency;
        }
        Ok(())
    }

    pub fn set_tx_power(&mut self, nvs: &mut EspDefaultNvs, dbm: u8) -> Result<(), u8> {
        if dbm > MAX_TX_DBM { return Err(6); }
        if dbm != self.tx_dbm {
            nvs.set_u8("power-v1", dbm).map_err(|_| 5u8)?;
            self.tx_dbm = dbm;
        }
        Ok(())
    }
}

fn allowed(frequency: u32) -> bool {
    matches!(frequency, 869_525_000 | 869_575_000 | CATALUNYA)
}
