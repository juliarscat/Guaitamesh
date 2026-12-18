//! Datagrames MeshCore entre contactes: missatge de text, retorn de camí i ACK.
//!
//! Contrastat amb MeshCore `b407b58`: `src/Mesh.cpp` (createDatagram,
//! createPathReturn, createAck, onRecvPacket), `src/Utils.cpp`
//! (encryptThenMAC/MACThenDecrypt), `src/helpers/BaseChatMesh.cpp`
//! (composeMsgPacket, onPeerDataRecv, onContactPathRecv) i
//! `lib/ed25519/key_exchange.c`.

use aes::{
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128,
};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::Frame;

pub const TXT_MSG: u8 = 2;
pub const ACK: u8 = 3;
pub const PATH: u8 = 8;
pub const ROUTE_FLOOD: u8 = 1;
pub const ROUTE_DIRECT: u8 = 2;
pub const MAX_PATH: usize = 64;
pub const MAX_PAYLOAD: usize = 184;
pub const MAX_TEXT: usize = 160;
pub const MAX_FRAME: usize = 2 + MAX_PATH + MAX_PAYLOAD;
pub const ACK_LEN: usize = 6;
pub const OUT_PATH_UNKNOWN: u8 = 0xff;
const BLOCK: usize = 16;
const MAC: usize = 2;

#[derive(Debug, Eq, PartialEq)]
pub enum DirectError {
    Length,
    Encoding,
    Key,
    Integrity,
    NotForUs,
    Path,
}

/// Secret compartit de MeshCore: X25519 entre l'escalar Ed25519 local
/// (SHA-512 de la llavor, retallat) i la clau pública Ed25519 remota
/// convertida a Montgomery, com `ed25519_key_exchange`.
pub fn shared_secret(seed: &[u8; 32], their_public: &[u8; 32]) -> Result<[u8; 32], DirectError> {
    let ours = ed25519_dalek::SigningKey::from_bytes(seed);
    let theirs = ed25519_dalek::VerifyingKey::from_bytes(their_public).map_err(|_| DirectError::Key)?;
    let secret = theirs.to_montgomery().mul_clamped(ours.to_scalar_bytes()).to_bytes();
    if secret.iter().all(|byte| *byte == 0) {
        return Err(DirectError::Key);
    }
    Ok(secret)
}

fn mac(secret: &[u8; 32], ciphertext: &[u8]) -> [u8; MAC] {
    let mut tag = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("fixed HMAC key size");
    tag.update(ciphertext);
    let tag = tag.finalize().into_bytes();
    [tag[0], tag[1]]
}

/// `Utils::encryptThenMAC`: AES-128-ECB amb farciment de zeros i HMAC-SHA256
/// truncat a 2 bytes. Escriu `MAC ‖ xifrat` i en retorna la mida.
pub fn encrypt_then_mac(secret: &[u8; 32], plain: &[u8], out: &mut [u8]) -> Result<usize, DirectError> {
    let encrypted = plain.len().div_ceil(BLOCK) * BLOCK;
    let target = out.get_mut(..MAC + encrypted).ok_or(DirectError::Length)?;
    target.fill(0);
    target[MAC..MAC + plain.len()].copy_from_slice(plain);
    let aes = Aes128::new(secret[..16].into());
    for block in target[MAC..].chunks_exact_mut(BLOCK) {
        aes.encrypt_block(block.into());
    }
    let tag = mac(secret, &target[MAC..]);
    target[..MAC].copy_from_slice(&tag);
    Ok(MAC + encrypted)
}

/// `Utils::MACThenDecrypt`.
pub fn mac_then_decrypt<'a>(secret: &[u8; 32], src: &[u8], out: &'a mut [u8]) -> Result<&'a [u8], DirectError> {
    let (tag, ciphertext) = src.split_at_checked(MAC).ok_or(DirectError::Length)?;
    if ciphertext.is_empty() || ciphertext.len() % BLOCK != 0 || ciphertext.len() > out.len() {
        return Err(DirectError::Length);
    }
    if !bool::from(tag.ct_eq(&mac(secret, ciphertext))) {
        return Err(DirectError::Integrity);
    }
    let clear = &mut out[..ciphertext.len()];
    clear.copy_from_slice(ciphertext);
    let aes = Aes128::new(secret[..16].into());
    for block in clear.chunks_exact_mut(BLOCK) {
        aes.decrypt_block(block.into());
    }
    Ok(clear)
}

/// Capçalera i camí d'una trama. `path` buit i `ROUTE_FLOOD` per a inundació;
/// `ROUTE_DIRECT` amb el camí desat del contacte (byte de longitud codificat).
fn header(kind: u8, route: u8, path_len: u8, path: &[u8], out: &mut [u8]) -> Result<usize, DirectError> {
    let bytes = path_bytes(path_len).ok_or(DirectError::Path)?;
    if bytes != path.len() || out.len() < 2 + bytes {
        return Err(DirectError::Path);
    }
    out[0] = (kind << 2) | route;
    out[1] = path_len;
    out[2..2 + bytes].copy_from_slice(path);
    Ok(2 + bytes)
}

/// Bytes de camí d'un byte `path_len` vàlid (`Packet::isValidPathLen`).
pub fn path_bytes(path_len: u8) -> Option<usize> {
    let width = usize::from(path_len >> 6) + 1;
    let bytes = width * usize::from(path_len & 63);
    (width <= 3 && bytes <= MAX_PATH).then_some(bytes)
}

fn datagram(kind: u8, route: u8, path_len: u8, path: &[u8], secret: &[u8; 32], dest: u8, src: u8,
            plain: &[u8], out: &mut [u8]) -> Result<usize, DirectError> {
    if plain.len() + MAC + BLOCK - 1 > MAX_PAYLOAD {
        return Err(DirectError::Length);
    }
    let start = header(kind, route, path_len, path, out)?;
    let body = out.get_mut(start..).ok_or(DirectError::Length)?;
    if body.len() < 2 { return Err(DirectError::Length); }
    body[0] = dest;
    body[1] = src;
    Ok(start + 2 + encrypt_then_mac(secret, plain, &mut body[2..])?)
}

/// Hash d'ACK: SHA-256(timestamp ‖ flags ‖ text ‖ clau pública de l'emissor)[..4].
pub fn ack_hash(plain_prefix: &[u8], sender_public: &[u8; 32]) -> [u8; 4] {
    let digest = Sha256::new().chain_update(plain_prefix).chain_update(sender_public).finalize();
    [digest[0], digest[1], digest[2], digest[3]]
}

pub struct Outgoing {
    pub len: usize,
    pub expected_ack: [u8; 4],
}

/// `BaseChatMesh::composeMsgPacket` amb TXT_TYPE_PLAIN.
#[allow(clippy::too_many_arguments)]
pub fn encode_text(seed: &[u8; 32], their_public: &[u8; 32], timestamp: u32, attempt: u8, text: &str,
                   route: u8, path_len: u8, path: &[u8], out: &mut [u8]) -> Result<Outgoing, DirectError> {
    if text.is_empty() || text.len() > MAX_TEXT || text.chars().any(char::is_control) {
        return Err(DirectError::Encoding);
    }
    let ours = ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes();
    let secret = shared_secret(seed, their_public)?;
    let mut plain = [0u8; 5 + MAX_TEXT + 2];
    plain[..4].copy_from_slice(&timestamp.to_le_bytes());
    plain[4] = attempt & 3;
    plain[5..5 + text.len()].copy_from_slice(text.as_bytes());
    let mut len = 5 + text.len();
    let expected_ack = ack_hash(&plain[..len], &ours);
    if attempt > 3 {
        plain[len] = 0;
        plain[len + 1] = attempt;
        len += 2;
    }
    let len = datagram(TXT_MSG, route, path_len, path, &secret, their_public[0], ours[0], &plain[..len], out)?;
    Ok(Outgoing { len, expected_ack })
}

/// `Mesh::createPathReturn` enviat per inundació, amb un ACK adjunt.
pub fn encode_path_return(secret: &[u8; 32], dest: u8, src: u8, path_len: u8, path: &[u8],
                          ack: &[u8; ACK_LEN], out: &mut [u8]) -> Result<usize, DirectError> {
    let bytes = path_bytes(path_len).ok_or(DirectError::Path)?;
    if bytes != path.len() { return Err(DirectError::Path); }
    let mut plain = [0u8; 1 + MAX_PATH + 1 + ACK_LEN];
    plain[0] = path_len;
    plain[1..1 + bytes].copy_from_slice(path);
    plain[1 + bytes] = ACK;
    plain[2 + bytes..2 + bytes + ACK_LEN].copy_from_slice(ack);
    datagram(PATH, ROUTE_FLOOD, 0, &[], secret, dest, src, &plain[..2 + bytes + ACK_LEN], out)
}

/// `Mesh::createAck`: per inundació o directe pel camí desat.
pub fn encode_ack(ack: &[u8; ACK_LEN], route: u8, path_len: u8, path: &[u8], out: &mut [u8]) -> Result<usize, DirectError> {
    let start = header(ACK, route, path_len, path, out)?;
    out.get_mut(start..start + ACK_LEN).ok_or(DirectError::Length)?.copy_from_slice(ack);
    Ok(start + ACK_LEN)
}

/// Contingut desxifrat d'un datagrama adreçat a aquest node.
#[derive(Debug, Eq, PartialEq)]
pub enum Datagram<'a> {
    /// `flags` = txt_type << 2 | intent (0–3); forma part del hash d'ACK.
    Text { timestamp: u32, flags: u8, text: &'a str, ack_tail: u8 },
    Path { path_len: u8, path: &'a [u8], extra_type: u8, extra: &'a [u8] },
    Other,
}

/// Hashos de destinació i origen d'un datagrama (TXT_MSG, PATH, REQ, RESPONSE).
pub fn addresses(frame: &Frame<'_>) -> Option<(u8, u8)> {
    match (frame.kind, frame.payload) {
        (0 | 1 | TXT_MSG | PATH, [dest, src, _, _, _, ..]) => Some((*dest, *src)),
        _ => None,
    }
}

/// Desxifra amb el secret d'un contacte candidat (MAC vàlid = remitent correcte).
pub fn decode<'a>(frame: &Frame<'_>, secret: &[u8; 32], clear: &'a mut [u8; MAX_PAYLOAD]) -> Result<Datagram<'a>, DirectError> {
    let data = mac_then_decrypt(secret, frame.payload.get(2..).ok_or(DirectError::Length)?, clear)?;
    match frame.kind {
        TXT_MSG => {
            let [a, b, c, d, flags, text @ ..] = data else { return Err(DirectError::Length) };
            let end = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
            let text_str = core::str::from_utf8(&text[..end]).map_err(|_| DirectError::Encoding)?;
            if end == 0 || text_str.chars().any(char::is_control) {
                return Err(DirectError::Encoding);
            }
            Ok(Datagram::Text {
                timestamp: u32::from_le_bytes([*a, *b, *c, *d]),
                flags: *flags,
                text: text_str,
                ack_tail: text.get(end + 1).copied().unwrap_or(0),
            })
        }
        PATH => {
            let (&path_len, rest) = data.split_first().ok_or(DirectError::Length)?;
            let bytes = path_bytes(path_len).ok_or(DirectError::Path)?;
            let (path, rest) = rest.split_at_checked(bytes).ok_or(DirectError::Length)?;
            let (&extra_type, extra) = rest.split_first().ok_or(DirectError::Length)?;
            Ok(Datagram::Path { path_len, path, extra_type: extra_type & 0x0f, extra })
        }
        _ => Ok(Datagram::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: [u8; 32] = [0x11; 32];
    const BOB: [u8; 32] = [0x22; 32];

    fn public(seed: &[u8; 32]) -> [u8; 32] {
        ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    #[test]
    fn shared_secret_matches_meshcore_reference() {
        // Generated with MeshCore b407b58 lib/ed25519 (create_keypair + key_exchange),
        // see tests/reference_direct.c.
        let expected = include_bytes!("../fixtures/shared-secret-v1.bin");
        assert_eq!(&shared_secret(&ALICE, &public(&BOB)).unwrap(), expected);
        assert_eq!(&shared_secret(&BOB, &public(&ALICE)).unwrap(), expected);
    }

    #[test]
    fn text_round_trip_ack_and_path_return() {
        let (alice, bob) = (public(&ALICE), public(&BOB));
        let mut frame = [0u8; MAX_FRAME];
        let sent = encode_text(&ALICE, &bob, 1_700_000_000, 0, "Hola Bob · M5", ROUTE_FLOOD, 0, &[], &mut frame).unwrap();
        let parsed = Frame::parse(&frame[..sent.len]).unwrap();
        assert_eq!((parsed.route, parsed.kind), (ROUTE_FLOOD, TXT_MSG));
        assert_eq!(addresses(&parsed), Some((bob[0], alice[0])));
        let secret = shared_secret(&BOB, &alice).unwrap();
        let mut clear = [0u8; MAX_PAYLOAD];
        let Datagram::Text { timestamp, flags, text, ack_tail } = decode(&parsed, &secret, &mut clear).unwrap() else { panic!() };
        assert_eq!((timestamp, flags, text, ack_tail), (1_700_000_000, 0, "Hola Bob · M5", 0));
        // Bob computes the same ACK hash with Alice's public key.
        let mut prefix = [0u8; 5 + MAX_TEXT];
        prefix[..4].copy_from_slice(&timestamp.to_le_bytes());
        prefix[5..5 + text.len()].copy_from_slice(text.as_bytes());
        let ack4 = ack_hash(&prefix[..5 + text.len()], &alice);
        assert_eq!(ack4, sent.expected_ack);

        let ack = [ack4[0], ack4[1], ack4[2], ack4[3], 0, 7];
        let len = encode_path_return(&secret, alice[0], bob[0], 0x02, &[0xaa, 0xbb], &ack, &mut frame).unwrap();
        let path = Frame::parse(&frame[..len]).unwrap();
        assert_eq!(path.kind, PATH);
        let alice_secret = shared_secret(&ALICE, &bob).unwrap();
        let mut clear = [0u8; MAX_PAYLOAD];
        let Datagram::Path { path_len, path, extra_type, extra } = decode(&path, &alice_secret, &mut clear).unwrap() else { panic!() };
        assert_eq!((path_len, path, extra_type), (0x02, &[0xaa, 0xbb][..], ACK));
        assert_eq!(&extra[..4], &sent.expected_ack);
    }

    #[test]
    fn direct_route_ack_and_tampering() {
        let mut frame = [0u8; MAX_FRAME];
        let len = encode_ack(&[1, 2, 3, 4, 0, 9], ROUTE_DIRECT, 0x42, &[0x10, 0x20, 0x30, 0x40], &mut frame).unwrap();
        let ack = Frame::parse(&frame[..len]).unwrap();
        assert_eq!((ack.route, ack.kind, ack.path_hash_width, ack.path, ack.payload),
                   (ROUTE_DIRECT, ACK, 2, &[0x10, 0x20, 0x30, 0x40][..], &[1, 2, 3, 4, 0, 9][..]));
        assert_eq!(encode_ack(&[0; 6], ROUTE_DIRECT, 0x02, &[1], &mut frame), Err(DirectError::Path));

        let bob = public(&BOB);
        let sent = encode_text(&ALICE, &bob, 5, 5, "x", ROUTE_FLOOD, 0, &[], &mut frame).unwrap();
        frame[sent.len - 1] ^= 1;
        let secret = shared_secret(&BOB, &public(&ALICE)).unwrap();
        let mut clear = [0u8; MAX_PAYLOAD];
        assert_eq!(decode(&Frame::parse(&frame[..sent.len]).unwrap(), &secret, &mut clear), Err(DirectError::Integrity));
        let long = core::str::from_utf8(&[b'a'; MAX_TEXT + 1]).unwrap();
        assert!(encode_text(&ALICE, &bob, 5, 0, long, ROUTE_FLOOD, 0, &[], &mut frame).is_err());
    }
}
