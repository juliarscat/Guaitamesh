//! Signatures XEdDSA de Meshtastic 2.8 (camp `Data.xeddsa_signature`).
//!
//! Contrastat amb Meshtastic `v2.8.3.65961e2`, `src/mesh/CryptoEngine.{h,cpp}`
//! (`buildSigningBuffer`, `xeddsa_sign`, `xeddsa_verify`, `curve_to_ed_pub`):
//!
//! - es signa una memòria de versió `0x01`: versió | from | id | to | portnum |
//!   request_id | reply_id | emoji | bitfield (u32 LE) | indicadors | payload;
//! - la clau X25519 del node es fa servir com a clau Ed25519 segons XEdDSA
//!   (Signal): el parell es normalitza perquè la clau pública tingui el bit de
//!   signe a 0, i el verificador fa servir `y = (u − 1)/(u + 1)` amb signe 0;
//! - la signatura és una signatura Ed25519 normal (R ‖ s, 64 bytes).
//!
//! Primitives: `curve25519-dalek` (aritmètica de corba), `sha2` (SHA-512) i
//! `ed25519-dalek` (verificació). No hi ha cap primitiva pròpia.

use curve25519_dalek::{edwards::EdwardsPoint, montgomery::MontgomeryPoint, scalar::Scalar};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha512};
use zeroize::Zeroize;

pub const SIGNATURE_SIZE: usize = 64;
pub const SIGNING_VERSION: u8 = 0x01;
const FLAG_WANT_RESPONSE: u8 = 0x01;
const FLAG_HAS_BITFIELD: u8 = 0x02;

/// Camps del `Data` que cobreix la signatura.
#[derive(Clone, Copy, Debug, Default)]
pub struct Signed<'a> {
    pub from: u32,
    pub id: u32,
    pub to: u32,
    pub portnum: u32,
    pub request_id: u32,
    pub reply_id: u32,
    pub emoji: u32,
    pub bitfield: Option<u32>,
    pub want_response: bool,
    pub payload: &'a [u8],
}

/// `buildSigningBuffer` (versió 1).
pub fn signing_buffer(fields: &Signed<'_>, out: &mut [u8]) -> Option<usize> {
    let total = 1 + 8 * 4 + 1 + fields.payload.len();
    let out = out.get_mut(..total)?;
    out[0] = SIGNING_VERSION;
    let words = [fields.from, fields.id, fields.to, fields.portnum, fields.request_id, fields.reply_id,
                 fields.emoji, fields.bitfield.unwrap_or(0)];
    for (index, word) in words.iter().enumerate() {
        out[1 + index * 4..5 + index * 4].copy_from_slice(&word.to_le_bytes());
    }
    out[33] = (if fields.want_response { FLAG_WANT_RESPONSE } else { 0 })
        | (if fields.bitfield.is_some() { FLAG_HAS_BITFIELD } else { 0 });
    out[34..].copy_from_slice(fields.payload);
    Some(total)
}

/// Clau Ed25519 (bit de signe 0) que correspon a una clau pública X25519.
pub fn ed25519_from_x25519(public: &[u8; 32]) -> Option<[u8; 32]> {
    MontgomeryPoint(*public).to_edwards(0).map(|point| point.compress().to_bytes())
}

/// Signa amb la clau privada X25519 del node. `z` ha de ser aleatori (64 bytes).
pub fn sign(private: &[u8; 32], message: &[u8], z: &[u8; 64]) -> [u8; SIGNATURE_SIZE] {
    let mut clamped = *private;
    crate::clamp(&mut clamped);
    let mut a = Scalar::from_bytes_mod_order(clamped);
    clamped.zeroize();
    let mut public = EdwardsPoint::mul_base(&a).compress();
    if public.as_bytes()[31] & 0x80 != 0 {
        // XEdDSA: es normalitza el parell perquè el bit de signe sigui 0.
        a = -a;
        public = EdwardsPoint::mul_base(&a).compress();
    }
    // r = hash1(a ‖ M ‖ Z), amb hash1 = SHA-512(0xFE ‖ 0xFF × 31 ‖ …).
    let mut hasher = Sha512::new();
    let mut prefix = [0xffu8; 32];
    prefix[0] = 0xfe;
    hasher.update(prefix);
    hasher.update(a.as_bytes());
    hasher.update(message);
    hasher.update(z);
    let r = Scalar::from_hash(hasher);
    let big_r = EdwardsPoint::mul_base(&r).compress();
    let mut hasher = Sha512::new();
    hasher.update(big_r.as_bytes());
    hasher.update(public.as_bytes());
    hasher.update(message);
    let h = Scalar::from_hash(hasher);
    let s = r + h * a;
    a.zeroize();
    let mut signature = [0u8; SIGNATURE_SIZE];
    signature[..32].copy_from_slice(big_r.as_bytes());
    signature[32..].copy_from_slice(s.as_bytes());
    signature
}

/// Verifica una signatura amb la clau pública X25519 del remitent.
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8]) -> bool {
    let Ok(signature) = <[u8; SIGNATURE_SIZE]>::try_from(signature) else { return false };
    let Some(ed) = ed25519_from_x25519(public) else { return false };
    let Ok(key) = VerifyingKey::from_bytes(&ed) else { return false };
    key.verify(message, &Signature::from_bytes(&signature)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(payload: &[u8]) -> Signed<'_> {
        Signed { from: 0x1234, id: 0xDEAD_BEEF, to: 0x5678, portnum: 1, request_id: 0xCAFE_0001, reply_id: 0xCAFE_0002,
                 emoji: 0xCAFE_0003, bitfield: Some(1), want_response: true, payload }
    }

    #[test]
    fn signing_buffer_layout_matches_official() {
        let mut buffer = [0u8; 64];
        let length = signing_buffer(&fields(b"Hi"), &mut buffer).unwrap();
        assert_eq!(length, 1 + 32 + 1 + 2);
        assert_eq!(buffer[0], 0x01);
        assert_eq!(&buffer[1..5], &0x1234u32.to_le_bytes());
        assert_eq!(&buffer[5..9], &0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(&buffer[29..33], &1u32.to_le_bytes());
        assert_eq!(buffer[33], 0x03);
        assert_eq!(&buffer[34..36], b"Hi");
        let unflagged = Signed { bitfield: None, want_response: false, ..fields(b"") };
        let length = signing_buffer(&unflagged, &mut buffer).unwrap();
        assert_eq!((length, buffer[33], &buffer[29..33]), (34, 0, &[0u8; 4][..]));
    }

    #[test]
    fn sign_and_verify_like_test_xeddsa() {
        // Com `test_XEdDSA` (test/test_crypto, 2.8.3): diverses claus, i qualsevol
        // canvi de capçalera o de camp fa fallar la verificació.
        for seed in 1u8..=10 {
            let mut private = [seed.wrapping_mul(37); 32];
            crate::clamp(&mut private);
            let public = crate::public_key(&private);
            let mut buffer = [0u8; 300];
            let length = signing_buffer(&fields(b"This is a test!\0"), &mut buffer).unwrap();
            let signature = sign(&private, &buffer[..length], &[seed; 64]);
            assert!(verify(&public, &buffer[..length], &signature), "clau {seed}");
            for tampered in [
                Signed { from: 0x1235, ..fields(b"This is a test!\0") },
                Signed { id: 0xDEAD_BEF0, ..fields(b"This is a test!\0") },
                Signed { to: 0x5679, ..fields(b"This is a test!\0") },
                Signed { portnum: 2, ..fields(b"This is a test!\0") },
                Signed { bitfield: None, ..fields(b"This is a test!\0") },
                fields(b"This is a test.\0"),
            ] {
                let mut other = [0u8; 300];
                let length = signing_buffer(&tampered, &mut other).unwrap();
                assert!(!verify(&public, &other[..length], &signature));
            }
            let mut broken = signature;
            broken[40] ^= 1;
            assert!(!verify(&public, &buffer[..length], &broken));
            assert!(!verify(&public, &buffer[..length], &signature[..63]));
        }
    }

    #[test]
    fn x25519_to_ed25519_matches_signing_key() {
        // L'equivalent de comparar priv_curve_to_ed_keys amb curve_to_ed_pub a la prova oficial.
        let mut private = [0x42u8; 32];
        crate::clamp(&mut private);
        let mut a = Scalar::from_bytes_mod_order(private);
        let mut ed = EdwardsPoint::mul_base(&a).compress().to_bytes();
        if ed[31] & 0x80 != 0 {
            a = -a;
            ed = EdwardsPoint::mul_base(&a).compress().to_bytes();
        }
        assert_eq!(ed25519_from_x25519(&crate::public_key(&private)), Some(ed));
    }
}
