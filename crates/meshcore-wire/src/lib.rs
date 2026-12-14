#![no_std]

pub mod channel;
pub mod companion;
pub mod direct;

use ed25519_dalek::{Signature, VerifyingKey};

const MAX_PATH: usize = 64;
const MAX_PAYLOAD: usize = 184;
const MAX_ADVERT_DATA: usize = 32;
const ADVERT: u8 = 4;
const SIGNATURE_OFFSET: usize = 36;
const ADVERT_DATA_OFFSET: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    Truncated,
    UnsupportedVersion,
    UnsupportedKind,
    InvalidPath,
    InvalidPayload,
    InvalidSignature,
    InvalidAdvertData,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame<'a> {
    pub route: u8,
    pub kind: u8,
    pub transport_codes: Option<[u16; 2]>,
    pub path_hash_width: usize,
    pub path: &'a [u8],
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedAdvert<'a> {
    pub public_key: [u8; 32],
    pub timestamp: u32,
    pub role: Option<u8>,
    pub name: Option<&'a str>,
}

impl<'a> Frame<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, FrameError> {
        let (&header, mut bytes) = bytes.split_first().ok_or(FrameError::Truncated)?;
        if header >> 6 != 0 {
            return Err(FrameError::UnsupportedVersion);
        }
        let route = header & 3;
        let kind = (header >> 2) & 15;
        if !matches!(kind, 0..=11 | 15) {
            return Err(FrameError::UnsupportedKind);
        }
        let transport_codes = if matches!(route, 0 | 3) {
            let [a, b, c, d, rest @ ..] = bytes else {
                return Err(FrameError::Truncated);
            };
            bytes = rest;
            Some([u16::from_le_bytes([*a, *b]), u16::from_le_bytes([*c, *d])])
        } else {
            None
        };
        let (&path_info, bytes) = bytes.split_first().ok_or(FrameError::Truncated)?;
        let path_hash_width = usize::from(path_info >> 6) + 1;
        let path_bytes = path_hash_width * usize::from(path_info & 63);
        if path_hash_width > 3 || path_bytes > MAX_PATH {
            return Err(FrameError::InvalidPath);
        }
        let (path, payload) = bytes.split_at_checked(path_bytes).ok_or(FrameError::Truncated)?;
        if payload.is_empty() || payload.len() > MAX_PAYLOAD {
            return Err(FrameError::InvalidPayload);
        }
        Ok(Self { route, kind, transport_codes, path_hash_width, path, payload })
    }

    pub fn verify_advert(self) -> Result<Option<VerifiedAdvert<'a>>, FrameError> {
        if self.kind != ADVERT {
            return Ok(None);
        }
        if !(ADVERT_DATA_OFFSET..=ADVERT_DATA_OFFSET + MAX_ADVERT_DATA).contains(&self.payload.len()) {
            return Err(FrameError::InvalidPayload);
        }
        let public_key = self.payload[..32].try_into().unwrap();
        let timestamp = u32::from_le_bytes(self.payload[32..36].try_into().unwrap());
        let signature = Signature::from_slice(&self.payload[SIGNATURE_OFFSET..ADVERT_DATA_OFFSET])
            .map_err(|_| FrameError::InvalidSignature)?;
        let key = VerifyingKey::from_bytes(&public_key).map_err(|_| FrameError::InvalidSignature)?;
        let app_data = &self.payload[ADVERT_DATA_OFFSET..];
        let mut message = [0; SIGNATURE_OFFSET + MAX_ADVERT_DATA];
        message[..SIGNATURE_OFFSET].copy_from_slice(&self.payload[..SIGNATURE_OFFSET]);
        let len = SIGNATURE_OFFSET + app_data.len();
        message[SIGNATURE_OFFSET..len].copy_from_slice(app_data);
        key.verify_strict(&message[..len], &signature).map_err(|_| FrameError::InvalidSignature)?;
        let (role, name) = advert_fields(app_data)?;
        Ok(Some(VerifiedAdvert { public_key, timestamp, role, name }))
    }
}

fn advert_fields(data: &[u8]) -> Result<(Option<u8>, Option<&str>), FrameError> {
    let Some((&flags, fields)) = data.split_first() else {
        return Ok((None, None));
    };
    let optional_bytes = (if flags & 0x10 != 0 { 8 } else { 0 })
        + (if flags & 0x20 != 0 { 2 } else { 0 })
        + (if flags & 0x40 != 0 { 2 } else { 0 });
    let remainder = fields.get(optional_bytes..).ok_or(FrameError::InvalidAdvertData)?;
    let name = if flags & 0x80 != 0 {
        let name = core::str::from_utf8(remainder).map_err(|_| FrameError::InvalidAdvertData)?;
        Some(name)
    } else {
        None
    };
    Ok((Some(flags & 15), name))
}

pub const MAX_ADVERT_FRAME: usize = 2 + ADVERT_DATA_OFFSET + MAX_ADVERT_DATA;

/// Encodes a direct, zero-hop announcement matching MeshCore V1.
pub fn sign_direct_advert(
    seed: &[u8; 32],
    timestamp: u32,
    name: &str,
    out: &mut [u8; MAX_ADVERT_FRAME],
) -> Result<usize, FrameError> {
    sign_advert(seed, timestamp, name, false, None, out)
}

/// Encodes a signed chat-node announcement, zero-hop (`flood = false`) or
/// flooded, with an optional location in millionths of a degree
/// (`AdvertDataBuilder::encodeTo`: the name is cut to the space left).
pub fn sign_advert(
    seed: &[u8; 32],
    timestamp: u32,
    name: &str,
    flood: bool,
    location: Option<(i32, i32)>,
    out: &mut [u8; MAX_ADVERT_FRAME],
) -> Result<usize, FrameError> {
    use ed25519_dalek::{Signer, SigningKey};

    if name.is_empty() || name.len() >= MAX_ADVERT_DATA || name.chars().any(char::is_control) {
        return Err(FrameError::InvalidAdvertData);
    }
    if location.is_some_and(|(lat, lon)| !(-90_000_000..=90_000_000).contains(&lat) || !(-180_000_000..=180_000_000).contains(&lon)) {
        return Err(FrameError::InvalidAdvertData);
    }
    let key = SigningKey::from_bytes(seed);
    let public = key.verifying_key().to_bytes();
    let mut message = [0; SIGNATURE_OFFSET + MAX_ADVERT_DATA];
    message[..32].copy_from_slice(&public);
    message[32..36].copy_from_slice(&timestamp.to_le_bytes());
    let mut len = SIGNATURE_OFFSET + 1;
    message[SIGNATURE_OFFSET] = 0x81; // Chat node with name.
    if let Some((lat, lon)) = location {
        message[SIGNATURE_OFFSET] |= 0x10;
        message[len..len + 4].copy_from_slice(&lat.to_le_bytes());
        message[len + 4..len + 8].copy_from_slice(&lon.to_le_bytes());
        len += 8;
    }
    let room = SIGNATURE_OFFSET + MAX_ADVERT_DATA - len;
    let mut cut = name.len().min(room);
    while !name.is_char_boundary(cut) { cut -= 1; }
    message[len..len + cut].copy_from_slice(&name.as_bytes()[..cut]);
    len += cut;
    let signature = key.sign(&message[..len]).to_bytes();
    out[0] = (ADVERT << 2) | if flood { 1 } else { 2 }; // Flood, or direct with zero hops.
    out[1] = 0;
    out[2..38].copy_from_slice(&message[..36]);
    out[38..102].copy_from_slice(&signature);
    let end = 102 + len - 36;
    out[102..end].copy_from_slice(&message[36..len]);
    Ok(end)
}

/// Public, synthetic test vector signed using OpenSSL's Ed25519 implementation.
pub const TEST_ADVERT: &[u8] = include_bytes!("../fixtures/advert-v1.bin");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_zero_hop_advert_and_rejects_oversized_names() {
        let mut bytes = [0; MAX_ADVERT_FRAME];
        let size = sign_direct_advert(&[7; 32], 1234, "GuaitaMesh prova", &mut bytes).unwrap();
        let frame = Frame::parse(&bytes[..size]).unwrap();
        assert_eq!(frame.route, 2);
        assert!(frame.path.is_empty());
        let advert = frame.verify_advert().unwrap().unwrap();
        assert_eq!(advert.timestamp, 1234);
        assert_eq!(advert.name, Some("GuaitaMesh prova"));
        assert_eq!(sign_direct_advert(&[7; 32], 1234, "01234567890123456789012345678901", &mut bytes),
                   Err(FrameError::InvalidAdvertData));
        let size = sign_advert(&[7; 32], 99, "GuaitaMesh amb nom força llarg", true, Some((41_414_938, 2_170_241)), &mut bytes).unwrap();
        let frame = Frame::parse(&bytes[..size]).unwrap();
        assert_eq!(frame.route, 1);
        let advert = frame.verify_advert().unwrap().unwrap();
        assert_eq!(advert.name, Some("GuaitaMesh amb nom for")); // 23 bytes left; "ç" would not fit whole.
        assert_eq!(&frame.payload[101..109], &[0x1a, 0xf1, 0x77, 0x02, 0x81, 0x1d, 0x21, 0x00]);
        assert!(sign_advert(&[7; 32], 99, "M5", false, Some((91_000_000, 0)), &mut bytes).is_err());
    }

    #[test]
    fn verifies_independently_signed_advert() {
        let frame = Frame::parse(TEST_ADVERT).unwrap();
        assert_eq!((frame.route, frame.kind), (1, 4));
        let advert = frame.verify_advert().unwrap().unwrap();
        assert_eq!(advert.timestamp, 1_700_000_000);
        assert_eq!(advert.role, Some(1));
        assert_eq!(advert.name, Some("Node de prova · M5"));
    }

    #[test]
    fn rejects_tampered_signature_timestamp_and_name() {
        for offset in [2 + 32, 2 + SIGNATURE_OFFSET, TEST_ADVERT.len() - 1] {
            let mut mutated = [0; TEST_ADVERT.len()];
            mutated.copy_from_slice(TEST_ADVERT);
            mutated[offset] ^= 1;
            assert_eq!(Frame::parse(&mutated).unwrap().verify_advert(), Err(FrameError::InvalidSignature));
        }
    }

    #[test]
    fn checks_transport_and_multi_byte_path() {
        let wire = [0x17, 0x34, 0x12, 0x78, 0x56, 0x42, 0xab, 0xcd, 0xef, 0x01, 0x02];
        let frame = Frame::parse(&wire).unwrap();
        assert_eq!(frame.transport_codes, Some([0x1234, 0x5678]));
        assert_eq!(frame.path_hash_width, 2);
        assert_eq!(frame.path, &[0xab, 0xcd, 0xef, 0x01]);
        assert_eq!(frame.payload, &[0x02]);
        assert_eq!(frame.verify_advert(), Ok(None));
        for length in 0..wire.len() {
            assert!(Frame::parse(&wire[..length]).is_err());
        }
    }

    #[test]
    fn rejects_unsupported_and_out_of_bounds_encodings() {
        assert_eq!(Frame::parse(&[0x41, 0, 0]), Err(FrameError::UnsupportedVersion));
        assert_eq!(Frame::parse(&[0x31, 0, 0]), Err(FrameError::UnsupportedKind));
        assert_eq!(Frame::parse(&[1, 0xc0, 0]), Err(FrameError::InvalidPath));
        assert_eq!(Frame::parse(&[1, 0x7f, 0]), Err(FrameError::InvalidPath));
        assert_eq!(Frame::parse(&[1, 0]), Err(FrameError::InvalidPayload));
        let mut oversized = [0; MAX_PAYLOAD + 3];
        oversized[0] = 1;
        assert_eq!(Frame::parse(&oversized), Err(FrameError::InvalidPayload));
    }

    #[test]
    fn checks_fields_and_utf8_without_indexing_past_data() {
        assert_eq!(advert_fields(&[0xf1, 0]), Err(FrameError::InvalidAdvertData));
        assert_eq!(advert_fields(&[0x81, 0xff]), Err(FrameError::InvalidAdvertData));
        assert_eq!(advert_fields(&[0x11, 0, 0, 0, 0, 0, 0, 0, 0]), Ok((Some(1), None)));
    }
}
