//! Còpia xifrada de la configuració de GuaitaMesh a la microSD.
//!
//! - La configuració viva és a la NVS pròpia (`gm_nvs`) de la flash interna.
//! - Cada vegada que canvia, se'n desa una còpia xifrada a
//!   `GUAITAMS/CONFIG.GMX` (vegeu `backup_format`).
//! - Després de gravar el firmware amb el Launcher, si la NVS pròpia és buida
//!   i hi ha còpia, es demana la contrasenya i es recupera tot: identitats,
//!   claus, canals, contactes i configuració.
//!
//! La clau derivada de la contrasenya es guarda a la NVS pròpia (espai
//! `gm-card`), que ja conté les claus en clar: així les còpies següents no
//! demanen la contrasenya. Aquest espai no entra mai a la còpia.

use crate::backup_format::{self, Entry, Kind};
use std::ffi::{CStr, CString};

pub const PARTITION: &str = "gm_nvs";
pub const DIR: &str = "/sd/GUAITAMS";
pub const FILE: &str = "/sd/GUAITAMS/CONFIG.GMX";
const TEMP: &str = "/sd/GUAITAMS/CONFIG.TMP";
const OLD: &str = "/sd/GUAITAMS/CONFIG.OLD";
const OWN: &str = "gm-card";

fn partition() -> CString {
    CString::new(PARTITION).unwrap()
}

/// Espais de noms de GuaitaMesh (per migrar-los des de la NVS compartida).
pub const OURS: [&str; 4] = ["guaitamesh", "gm-meshtastic", "gm-meshcore", "gm-gps"];

/// Entrades de la NVS pròpia, sense l'espai de la clau de la còpia.
pub fn snapshot() -> Vec<Entry> {
    snapshot_of(&partition(), |namespace| namespace != OWN)
}

/// Entrades d'una partició NVS que passen el filtre d'espai de noms.
pub fn snapshot_of(part: &CString, keep: impl Fn(&str) -> bool) -> Vec<Entry> {
    let part = part.clone();
    let mut entries = Vec::new();
    let mut iterator: esp_idf_sys::nvs_iterator_t = std::ptr::null_mut();
    // SAFETY: cadenes amb NUL vàlides durant la crida; l'iterador s'allibera al final.
    let mut status = unsafe {
        esp_idf_sys::nvs_entry_find(part.as_ptr(), std::ptr::null(), esp_idf_sys::nvs_type_t_NVS_TYPE_ANY, &mut iterator)
    };
    while status == 0 && !iterator.is_null() {
        let mut info: esp_idf_sys::nvs_entry_info_t = Default::default();
        // SAFETY: iterador vàlid retornat per `nvs_entry_find`/`nvs_entry_next`.
        if unsafe { esp_idf_sys::nvs_entry_info(iterator, &mut info) } == 0 {
            // SAFETY: ESP-IDF acaba els noms amb NUL dins dels 16 bytes.
            let namespace = unsafe { CStr::from_ptr(info.namespace_name.as_ptr()) }.to_string_lossy().into_owned();
            let key = unsafe { CStr::from_ptr(info.key.as_ptr()) }.to_string_lossy().into_owned();
            if keep(&namespace) {
                if let Some(entry) = read(&part, &namespace, &key, info.type_) {
                    entries.push(entry);
                }
            }
        }
        // SAFETY: com a dalt; en acabar, `nvs_entry_next` posa l'iterador a NULL.
        status = unsafe { esp_idf_sys::nvs_entry_next(&mut iterator) };
    }
    // SAFETY: alliberar NULL és vàlid.
    unsafe { esp_idf_sys::nvs_release_iterator(iterator) };
    entries
}

fn read(part: &CString, namespace: &str, key: &str, kind: esp_idf_sys::nvs_type_t) -> Option<Entry> {
    let ns = CString::new(namespace).ok()?;
    let k = CString::new(key).ok()?;
    let mut handle: esp_idf_sys::nvs_handle_t = 0;
    // SAFETY: cadenes vàlides; el handle es tanca abans de sortir.
    if unsafe { esp_idf_sys::nvs_open_from_partition(part.as_ptr(), ns.as_ptr(), esp_idf_sys::nvs_open_mode_t_NVS_READONLY, &mut handle) } != 0 {
        return None;
    }
    // SAFETY: handle obert; punters de sortida vàlids amb la mida que s'indica.
    let result = unsafe {
        match kind {
            esp_idf_sys::nvs_type_t_NVS_TYPE_U8 => { let mut v = 0u8; (esp_idf_sys::nvs_get_u8(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::U8, vec![v])) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_I8 => { let mut v = 0i8; (esp_idf_sys::nvs_get_i8(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::I8, vec![v as u8])) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_U16 => { let mut v = 0u16; (esp_idf_sys::nvs_get_u16(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::U16, v.to_le_bytes().to_vec())) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_U32 => { let mut v = 0u32; (esp_idf_sys::nvs_get_u32(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::U32, v.to_le_bytes().to_vec())) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_I32 => { let mut v = 0i32; (esp_idf_sys::nvs_get_i32(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::I32, v.to_le_bytes().to_vec())) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_U64 => { let mut v = 0u64; (esp_idf_sys::nvs_get_u64(handle, k.as_ptr(), &mut v) == 0).then(|| (Kind::U64, v.to_le_bytes().to_vec())) }
            esp_idf_sys::nvs_type_t_NVS_TYPE_STR => {
                let mut length = 0usize;
                if esp_idf_sys::nvs_get_str(handle, k.as_ptr(), std::ptr::null_mut(), &mut length) != 0 { None } else {
                    let mut buffer = vec![0u8; length];
                    (esp_idf_sys::nvs_get_str(handle, k.as_ptr(), buffer.as_mut_ptr().cast(), &mut length) == 0).then(|| {
                        buffer.truncate(length.saturating_sub(1));
                        (Kind::Str, buffer)
                    })
                }
            }
            esp_idf_sys::nvs_type_t_NVS_TYPE_BLOB => {
                let mut length = 0usize;
                if esp_idf_sys::nvs_get_blob(handle, k.as_ptr(), std::ptr::null_mut(), &mut length) != 0 { None } else {
                    let mut buffer = vec![0u8; length];
                    (esp_idf_sys::nvs_get_blob(handle, k.as_ptr(), buffer.as_mut_ptr().cast(), &mut length) == 0).then(|| {
                        buffer.truncate(length);
                        (Kind::Blob, buffer)
                    })
                }
            }
            _ => None,
        }
    };
    // SAFETY: handle obert.
    unsafe { esp_idf_sys::nvs_close(handle) };
    result.map(|(kind, value)| Entry { namespace: namespace.into(), key: key.into(), kind, value })
}

fn write_entries(entries: &[Entry]) -> usize {
    write_entries_to(&partition(), entries)
}

fn write_entries_to(part: &CString, entries: &[Entry]) -> usize {
    let mut written = 0;
    for entry in entries {
        let (Ok(ns), Ok(k)) = (CString::new(entry.namespace.as_str()), CString::new(entry.key.as_str())) else { continue };
        let mut handle: esp_idf_sys::nvs_handle_t = 0;
        // SAFETY: cadenes vàlides; el handle es tanca dins del bloc.
        unsafe {
            if esp_idf_sys::nvs_open_from_partition(part.as_ptr(), ns.as_ptr(), esp_idf_sys::nvs_open_mode_t_NVS_READWRITE, &mut handle) != 0 {
                continue;
            }
            let v = &entry.value;
            let status = match entry.kind {
                Kind::U8 if v.len() == 1 => esp_idf_sys::nvs_set_u8(handle, k.as_ptr(), v[0]),
                Kind::I8 if v.len() == 1 => esp_idf_sys::nvs_set_i8(handle, k.as_ptr(), v[0] as i8),
                Kind::U16 if v.len() == 2 => esp_idf_sys::nvs_set_u16(handle, k.as_ptr(), u16::from_le_bytes([v[0], v[1]])),
                Kind::U32 if v.len() == 4 => esp_idf_sys::nvs_set_u32(handle, k.as_ptr(), u32::from_le_bytes(v[..4].try_into().unwrap())),
                Kind::I32 if v.len() == 4 => esp_idf_sys::nvs_set_i32(handle, k.as_ptr(), i32::from_le_bytes(v[..4].try_into().unwrap())),
                Kind::U64 if v.len() == 8 => esp_idf_sys::nvs_set_u64(handle, k.as_ptr(), u64::from_le_bytes(v[..8].try_into().unwrap())),
                Kind::Str => match CString::new(v.clone()) {
                    Ok(text) => esp_idf_sys::nvs_set_str(handle, k.as_ptr(), text.as_ptr()),
                    Err(_) => -1,
                },
                Kind::Blob => esp_idf_sys::nvs_set_blob(handle, k.as_ptr(), v.as_ptr().cast(), v.len()),
                _ => -1,
            };
            if status == 0 && esp_idf_sys::nvs_commit(handle) == 0 { written += 1; }
            esp_idf_sys::nvs_close(handle);
        }
    }
    written
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    // SAFETY: buffer vàlid de N bytes. Amb el Bluetooth actiu és el generador de maquinari.
    unsafe { esp_idf_sys::esp_fill_random(bytes.as_mut_ptr().cast(), N) };
    bytes
}

pub fn exists() -> bool {
    std::fs::metadata(FILE).is_ok()
}

/// Clau desada a la NVS pròpia: (clau, sal, iteracions).
pub struct CardKey {
    pub key: [u8; 32],
    pub salt: [u8; 16],
    pub iterations: u32,
}

/// Crea una clau nova a partir d'una contrasenya (primera còpia).
pub fn new_key(passphrase: &str) -> CardKey {
    let salt = random::<16>();
    CardKey { key: backup_format::derive_key(passphrase, &salt, backup_format::ITERATIONS), salt, iterations: backup_format::ITERATIONS }
}

/// Escriu la còpia xifrada. Primer a un fitxer temporal i després es canvia
/// de nom: una apagada a mig escriure no fa malbé la còpia anterior.
pub fn save(card: &CardKey, entries: &[Entry]) -> Result<(), String> {
    std::fs::create_dir_all(DIR).map_err(|error| format!("carpeta: {error}"))?;
    let sealed = backup_format::seal(&card.key, &card.salt, &random::<13>(), card.iterations, entries)
        .ok_or("no s'ha pogut xifrar")?;
    std::fs::write(TEMP, &sealed).map_err(|error| format!("escriptura: {error}"))?;
    let _ = std::fs::remove_file(OLD);
    if exists() { let _ = std::fs::rename(FILE, OLD); }
    std::fs::rename(TEMP, FILE).map_err(|error| format!("canvi de nom: {error}"))?;
    Ok(())
}

/// Recupera la còpia amb la contrasenya. Retorna la clau (per a les còpies
/// següents) i quantes entrades s'han escrit a la NVS pròpia.
pub fn restore(passphrase: &str) -> Result<(CardKey, usize), &'static str> {
    let file = std::fs::read(FILE).map_err(|_| "no es pot llegir la còpia")?;
    let (salt, iterations) = backup_format::header(&file).ok_or("còpia no vàlida")?;
    let key = backup_format::derive_key(passphrase, &salt, iterations);
    let entries = backup_format::open(&key, &file).ok_or("contrasenya incorrecta o còpia alterada")?;
    let written = write_entries(&entries);
    Ok((CardKey { key, salt, iterations }, written))
}

/// Comprova una contrasenya contra la còpia existent, sense escriure res.
pub fn check(passphrase: &str) -> Option<CardKey> {
    let file = std::fs::read(FILE).ok()?;
    let (salt, iterations) = backup_format::header(&file)?;
    let key = backup_format::derive_key(passphrase, &salt, iterations);
    backup_format::open(&key, &file).map(|_| CardKey { key, salt, iterations })
}

/// Desa la clau de la còpia a la NVS pròpia (espai `gm-card`, fora de la còpia).
pub fn remember(card: &CardKey) {
    let mut blob = Vec::with_capacity(52);
    blob.extend_from_slice(&card.key);
    blob.extend_from_slice(&card.salt);
    blob.extend_from_slice(&card.iterations.to_le_bytes());
    write_entries(&[Entry { namespace: OWN.into(), key: "bk-key".into(), kind: Kind::Blob, value: blob }]);
}

pub fn remembered() -> Option<CardKey> {
    let entry = read(&partition(), OWN, "bk-key", esp_idf_sys::nvs_type_t_NVS_TYPE_BLOB)?;
    let value = entry.value;
    if value.len() != 52 { return None; }
    Some(CardKey {
        key: value[..32].try_into().ok()?,
        salt: value[32..48].try_into().ok()?,
        iterations: u32::from_le_bytes(value[48..52].try_into().ok()?),
    })
}

/// Registra la NVS pròpia a l'espai lliure del final de la flash, si el
/// Launcher no l'ha creada. Retorna si existeix (ja hi era o s'ha registrat).
///
/// Si després el Launcher fa servir aquest espai per a una altra aplicació, la
/// configuració es perd de la flash, però la còpia xifrada de la microSD la recupera.
pub fn register_own_partition() -> bool {
    let label = partition();
    // SAFETY: consultes de la taula de particions (estàtica) i de la mida de la flash.
    unsafe {
        let found = esp_idf_sys::esp_partition_find_first(
            esp_idf_sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
            esp_idf_sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY, label.as_ptr());
        if !found.is_null() { return true; }
        let mut end = 0usize;
        let mut iterator = esp_idf_sys::esp_partition_find(
            esp_idf_sys::esp_partition_type_t_ESP_PARTITION_TYPE_ANY,
            esp_idf_sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY, std::ptr::null());
        while !iterator.is_null() {
            let partition = esp_idf_sys::esp_partition_get(iterator);
            end = end.max((*partition).address as usize + (*partition).size as usize);
            iterator = esp_idf_sys::esp_partition_next(iterator);
        }
        esp_idf_sys::esp_partition_iterator_release(iterator);
        let mut flash_size = 0u32;
        if esp_idf_sys::esp_flash_get_size(esp_idf_sys::esp_flash_default_chip, &mut flash_size) != 0 { return false; }
        // Els últims 64 KB de la flash: lluny de les restes d'aplicacions antigues
        // i de l'espai que el Launcher fa servir primer.
        let size = 0x10000usize;
        let start = (flash_size as usize).saturating_sub(size);
        if start < ((end + 0xfff) & !0xfff) {
            log!("GuaitaMesh Cardputer | sense espai lliure per a «{PARTITION}» (final 0x{end:x}, flash {} KB)", flash_size / 1024);
            return false;
        }
        let mut out: *const esp_idf_sys::esp_partition_t = std::ptr::null();
        let status = esp_idf_sys::esp_partition_register_external(
            esp_idf_sys::esp_flash_default_chip, start, size, label.as_ptr(),
            esp_idf_sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
            esp_idf_sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_DATA_NVS, &mut out);
        log!("GuaitaMesh Cardputer | «{PARTITION}» a l'espai lliure 0x{start:x}–0x{:x} ({} KB): {}",
             start + size, size / 1024, if status == 0 { "registrada" } else { "error" });
        status == 0
    }
}

/// Trasllada la configuració de GuaitaMesh de la NVS compartida a la pròpia
/// (primera arrencada amb partició pròpia). Retorna quantes entrades.
pub fn migrate_from_shared() -> usize {
    let shared = CString::new("nvs").unwrap();
    let entries = snapshot_of(&shared, |namespace| OURS.contains(&namespace));
    if !entries.iter().any(|entry| entry.key == "pki-v1") { return 0; }
    let written = write_entries(&entries);
    if written == entries.len() {
        // Només s'esborren de la compartida si s'han copiat totes.
        for namespace in OURS {
            let Ok(ns) = CString::new(namespace) else { continue };
            let mut handle: esp_idf_sys::nvs_handle_t = 0;
            // SAFETY: cadenes vàlides; el handle es tanca dins del bloc.
            unsafe {
                if esp_idf_sys::nvs_open_from_partition(shared.as_ptr(), ns.as_ptr(), esp_idf_sys::nvs_open_mode_t_NVS_READWRITE, &mut handle) == 0 {
                    esp_idf_sys::nvs_erase_all(handle);
                    esp_idf_sys::nvs_commit(handle);
                    esp_idf_sys::nvs_close(handle);
                }
            }
        }
    }
    written
}
