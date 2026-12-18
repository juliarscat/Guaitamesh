//! Format de la còpia xifrada de la configuració a la microSD (lògica pura,
//! es prova al PC).
//!
//! Contingut en clar: les entrades de la NVS pròpia de GuaitaMesh (identitats
//! i claus privades, canals, contactes, configuració). Mai no surt de l'aparell
//! sense xifrar.
//!
//! Fitxer: `"GMBK"`, versió (1), iteracions PBKDF2 (u32 LE), sal (16),
//! nonce (13), text xifrat amb AES-256-CCM i etiqueta de 16 bytes.
//! Clau: PBKDF2-HMAC-SHA256(contrasenya, sal, iteracions). L'etiqueta detecta
//! una contrasenya incorrecta o un fitxer alterat.

use aes::Aes256;
use ccm::{
    aead::{generic_array::GenericArray, AeadInPlace, KeyInit},
    consts::{U13, U16},
    Ccm,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type Cipher = Ccm<Aes256, U16, U13>;

pub const MAGIC: &[u8; 4] = b"GMBK";
pub const VERSION: u8 = 1;
pub const ITERATIONS: u32 = 20_000;
const HEADER: usize = 4 + 1 + 4 + 16 + 13;
const TAG: usize = 16;

/// Tipus d'una entrada de la NVS (els que fa servir GuaitaMesh).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    U8 = 1,
    U16 = 2,
    U32 = 3,
    U64 = 4,
    I8 = 5,
    I32 = 6,
    Str = 7,
    Blob = 8,
}

impl Kind {
    fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::U8, 2 => Self::U16, 3 => Self::U32, 4 => Self::U64,
            5 => Self::I8, 6 => Self::I32, 7 => Self::Str, 8 => Self::Blob,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub namespace: String,
    pub key: String,
    pub kind: Kind,
    /// Valor: enters en little-endian; text sense NUL; blob tal qual.
    pub value: Vec<u8>,
}

/// Deriva la clau de 32 bytes de la contrasenya (PBKDF2-HMAC-SHA256, un sol bloc).
pub fn derive_key(passphrase: &str, salt: &[u8; 16], iterations: u32) -> [u8; 32] {
    let mac = <Hmac<Sha256> as Mac>::new_from_slice(passphrase.as_bytes()).expect("HMAC accepta qualsevol clau");
    let mut block = mac.clone();
    block.update(salt);
    block.update(&1u32.to_be_bytes());
    let mut u = block.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&u);
    for _ in 1..iterations {
        let mut next = mac.clone();
        next.update(&u);
        u = next.finalize().into_bytes();
        for (o, b) in out.iter_mut().zip(u.iter()) { *o ^= b; }
    }
    out
}

pub fn serialize(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        out.push(entry.namespace.len() as u8);
        out.extend_from_slice(entry.namespace.as_bytes());
        out.push(entry.key.len() as u8);
        out.extend_from_slice(entry.key.as_bytes());
        out.push(entry.kind as u8);
        out.extend_from_slice(&(entry.value.len() as u16).to_le_bytes());
        out.extend_from_slice(&entry.value);
    }
    out
}

pub fn parse(mut bytes: &[u8]) -> Option<Vec<Entry>> {
    let mut entries = Vec::new();
    let take = |bytes: &mut &[u8], count: usize| -> Option<Vec<u8>> {
        if bytes.len() < count { return None; }
        let (head, tail) = bytes.split_at(count);
        *bytes = tail;
        Some(head.to_vec())
    };
    while !bytes.is_empty() {
        let length = usize::from(*take(&mut bytes, 1)?.first()?);
        let namespace = String::from_utf8(take(&mut bytes, length)?).ok()?;
        let length = usize::from(*take(&mut bytes, 1)?.first()?);
        let key = String::from_utf8(take(&mut bytes, length)?).ok()?;
        let kind = Kind::from_u8(*take(&mut bytes, 1)?.first()?)?;
        let length = take(&mut bytes, 2)?;
        let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
        let value = take(&mut bytes, length)?;
        entries.push(Entry { namespace, key, kind, value });
    }
    Some(entries)
}

/// Xifra les entrades. `salt` i `nonce` han de ser aleatoris i nous.
pub fn seal(key: &[u8; 32], salt: &[u8; 16], nonce: &[u8; 13], iterations: u32, entries: &[Entry]) -> Option<Vec<u8>> {
    let mut body = serialize(entries);
    let cipher = Cipher::new(GenericArray::from_slice(key));
    let mut header = Vec::with_capacity(HEADER);
    header.extend_from_slice(MAGIC);
    header.push(VERSION);
    header.extend_from_slice(&iterations.to_le_bytes());
    header.extend_from_slice(salt);
    header.extend_from_slice(nonce);
    // La capçalera va autenticada (dades associades): no es pot canviar sense que es noti.
    let tag = cipher.encrypt_in_place_detached(GenericArray::from_slice(nonce), &header, &mut body).ok()?;
    let mut out = header;
    out.extend_from_slice(&body);
    out.extend_from_slice(&tag);
    Some(out)
}

/// Sal i iteracions d'un fitxer, per derivar-ne la clau abans d'obrir-lo.
pub fn header(file: &[u8]) -> Option<([u8; 16], u32)> {
    if file.len() < HEADER + TAG || &file[..4] != MAGIC || file[4] != VERSION { return None; }
    let iterations = u32::from_le_bytes(file[5..9].try_into().ok()?);
    Some((file[9..25].try_into().ok()?, iterations))
}

/// Desxifra. `None` si la contrasenya és incorrecta o el fitxer està alterat.
pub fn open(key: &[u8; 32], file: &[u8]) -> Option<Vec<Entry>> {
    header(file)?;
    let (head, rest) = file.split_at(HEADER);
    let (body, tag) = rest.split_at(rest.len() - TAG);
    let nonce = &head[25..38];
    let cipher = Cipher::new(GenericArray::from_slice(key));
    let mut body = body.to_vec();
    cipher.decrypt_in_place_detached(GenericArray::from_slice(nonce), head, &mut body, GenericArray::from_slice(tag)).ok()?;
    parse(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Entry> {
        vec![
            Entry { namespace: "gm-meshtastic".into(), key: "pki-v1".into(), kind: Kind::Blob, value: vec![7; 32] },
            Entry { namespace: "guaitamesh".into(), key: "network".into(), kind: Kind::U8, value: vec![2] },
            Entry { namespace: "gm-meshcore".into(), key: "name".into(), kind: Kind::Str, value: b"Guaita".to_vec() },
        ]
    }

    #[test]
    fn pbkdf2_matches_rfc7914_vector() {
        // RFC 7914, § 11: PBKDF2-HMAC-SHA256("passwd", "salt", 1), primers 32 bytes.
        let mut salt = [0u8; 16];
        salt[..4].copy_from_slice(b"salt");
        // La sal de l'RFC fa 4 bytes: es comprova amb una implementació de referència mínima.
        let mac = <Hmac<Sha256> as Mac>::new_from_slice(b"passwd").unwrap();
        let mut block = mac.clone();
        block.update(b"salt");
        block.update(&1u32.to_be_bytes());
        let expected = block.finalize().into_bytes();
        assert_eq!(&expected[..8], &[0x55, 0xac, 0x04, 0x6e, 0x56, 0xe3, 0x08, 0x9f]);
        // I la funció d'aquí, amb una iteració, és HMAC(contrasenya, sal ‖ 1).
        let mut long = <Hmac<Sha256> as Mac>::new_from_slice(b"passwd").unwrap();
        long.update(&salt);
        long.update(&1u32.to_be_bytes());
        assert_eq!(derive_key("passwd", &salt, 1).as_slice(), long.finalize().into_bytes().as_slice());
    }

    #[test]
    fn round_trip_and_wrong_passphrase() {
        let salt = [3u8; 16];
        let nonce = [9u8; 13];
        let key = derive_key("contrasenya llarga", &salt, 100);
        let file = seal(&key, &salt, &nonce, 100, &sample()).unwrap();
        assert_eq!(header(&file), Some((salt, 100)));
        assert_eq!(open(&key, &file), Some(sample()));
        let wrong = derive_key("una altra", &salt, 100);
        assert_eq!(open(&wrong, &file), None);
        // Cap clau en clar dins del fitxer.
        assert!(!file.windows(32).any(|window| window == [7u8; 32]));
    }

    #[test]
    fn tampering_is_detected() {
        let salt = [1u8; 16];
        let key = derive_key("contrasenya", &salt, 10);
        let mut file = seal(&key, &salt, &[2u8; 13], 10, &sample()).unwrap();
        let middle = file.len() / 2;
        file[middle] ^= 1;
        assert_eq!(open(&key, &file), None);
        let mut file = seal(&key, &salt, &[2u8; 13], 10, &sample()).unwrap();
        file[5] ^= 1; // iteracions (capçalera autenticada)
        assert_eq!(open(&key, &file), None);
    }
}
