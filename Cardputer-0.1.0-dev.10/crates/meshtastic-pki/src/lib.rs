//! Missatges directes PKI de Meshtastic.
//!
//! Format contrastat amb Meshtastic `1fb4262`, `src/mesh/CryptoEngine.cpp`
//! (`encryptCurve25519`, `decryptCurve25519`, `setCryptoSharedSecret`, `initNonce`)
//! i `src/mesh/Router.cpp` (`perhapsDecode`, `perhapsEncode`, `wouldEncryptWithPKC`):
//!
//! - clau = SHA-256(X25519(privada pròpia, pública de l'altre node));
//! - AES-256-CCM amb una etiqueta de 8 bytes, L = 2 (nonce de 13 bytes) i sense dades associades;
//! - nonce = id del paquet (LE) ‖ nonce extra (LE) ‖ node remitent (LE) ‖ 0;
//! - a l'aire: text xifrat ‖ etiqueta (8) ‖ nonce extra (4, LE). En total, 12 bytes més;
//! - capçalera LoRa amb el byte de canal a 0.
//!
//! Només es fan servir primitives de crates auditats: `curve25519-dalek` (X25519),
//! `sha2`, `aes` i `ccm` (RustCrypto). Les claus privades i els secrets compartits
//! s'esborren de la memòria (`zeroize`).

#![no_std]
extern crate alloc;

pub mod xeddsa;

use aes::Aes256;
use alloc::vec::Vec;
use ccm::{
    aead::{generic_array::GenericArray, AeadInPlace, KeyInit},
    consts::{U13, U8},
    Ccm,
};
use curve25519_dalek::montgomery::MontgomeryPoint;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

/// Bytes que la PKI afegeix al text xifrat (`MESHTASTIC_PKC_OVERHEAD`).
pub const OVERHEAD: usize = 12;
const TAG: usize = 8;

type Cipher = Ccm<Aes256, U8, U13>;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    /// Clau pública de baix ordre o tota a zeros (`Curve25519::isWeakPoint`).
    WeakKey,
    /// Missatge massa curt o etiqueta d'autenticació incorrecta.
    Authentication,
}

/// Clau pública X25519 d'una clau privada (s'hi aplica el *clamping* estàndard).
pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    MontgomeryPoint::mul_base_clamped(*private).to_bytes()
}

/// Ajusta una clau privada aleatòria al format X25519, com fa `Curve25519::dh1`.
pub fn clamp(private: &mut [u8; 32]) {
    private[0] &= 248;
    private[31] &= 127;
    private[31] |= 64;
}

/// Clau compartida = SHA-256 del secret X25519.
pub fn shared_key(private: &[u8; 32], peer_public: &[u8; 32]) -> Result<[u8; 32], Error> {
    let mut secret = MontgomeryPoint(*peer_public).mul_clamped(*private).to_bytes();
    // Un punt de baix ordre dona un secret nul: es rebutja, com Curve25519::dh2.
    let weak = secret.iter().all(|byte| *byte == 0);
    let mut key = [0u8; 32];
    key.copy_from_slice(&Sha256::digest(secret));
    secret.zeroize();
    if weak {
        key.zeroize();
        return Err(Error::WeakKey);
    }
    Ok(key)
}

pub fn nonce(from: u32, packet_id: u32, extra: u32) -> [u8; 13] {
    let mut nonce = [0u8; 13];
    nonce[..4].copy_from_slice(&packet_id.to_le_bytes());
    nonce[4..8].copy_from_slice(&extra.to_le_bytes());
    nonce[8..12].copy_from_slice(&from.to_le_bytes());
    nonce
}

/// Xifra el `Data` d'un paquet directe. `extra` ha de ser aleatori per a cada
/// paquet (font d'entropia del maquinari): no s'ha de reutilitzar mai amb el
/// mateix remitent i id.
pub fn encrypt(private: &[u8; 32], peer_public: &[u8; 32], from: u32, packet_id: u32, extra: u32,
               plaintext: &[u8]) -> Result<Vec<u8>, Error> {
    let mut key = shared_key(private, peer_public)?;
    let cipher = Cipher::new(GenericArray::from_slice(&key));
    key.zeroize();
    let mut out = Vec::with_capacity(plaintext.len() + OVERHEAD);
    out.extend_from_slice(plaintext);
    let tag = cipher
        .encrypt_in_place_detached(GenericArray::from_slice(&nonce(from, packet_id, extra)), &[], &mut out)
        .map_err(|_| Error::Authentication)?;
    out.extend_from_slice(&tag);
    out.extend_from_slice(&extra.to_le_bytes());
    Ok(out)
}

/// Desxifra un directe PKI. Retorna el `Data` en clar només si l'etiqueta és correcta.
pub fn decrypt(private: &[u8; 32], peer_public: &[u8; 32], from: u32, packet_id: u32,
               data: &[u8]) -> Result<Vec<u8>, Error> {
    if data.len() <= OVERHEAD {
        return Err(Error::Authentication);
    }
    let body = data.len() - OVERHEAD;
    let tag = &data[body..body + TAG];
    let extra = u32::from_le_bytes(data[body + TAG..].try_into().unwrap());
    let mut key = shared_key(private, peer_public)?;
    let cipher = Cipher::new(GenericArray::from_slice(&key));
    key.zeroize();
    let mut out = Vec::with_capacity(body);
    out.extend_from_slice(&data[..body]);
    cipher
        .decrypt_in_place_detached(GenericArray::from_slice(&nonce(from, packet_id, extra)), &[], &mut out,
                                   GenericArray::from_slice(tag))
        .map_err(|_| {
            Error::Authentication
        })?;
    Ok(out)
}

/// Empremta curta d'una clau pública per comparar-la a simple vista
/// (primers 4 bytes de SHA-256, en hexadecimal).
pub fn fingerprint(public: &[u8; 32]) -> [u8; 4] {
    let digest = Sha256::digest(public);
    [digest[0], digest[1], digest[2], digest[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(text: &str) -> [u8; N] {
        let mut out = [0u8; N];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap();
        }
        out
    }

    fn hex_vec(text: &str) -> Vec<u8> {
        (0..text.len() / 2).map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap()).collect()
    }

    /// `test/test_crypto/test_main.cpp::test_DH25519` (Meshtastic 1fb4262): X25519 en brut.
    #[test]
    fn official_dh25519_vectors() {
        let cases = [
            ("504a36999f489cd2fdbc08baff3d88fa00569ba986cba22548ffde80f9806829",
             "c8a9d5a91091ad851c668b0736c1c9a02936c0d3ad62670858088047ba057475",
             "436a2c040cf45fea9b29a0cb81b1f41458f863d0d61b453d0a982720d6d61320"),
            ("63aa40c6e38346c5caf23a6df0a5e6c80889a08647e551b3563449befcfc9733",
             "d85d8c061a50804ac488ad774ac716c3f5ba714b2712e048491379a500211958",
             "279df67a7c4611db4708a0e8282b195e5ac0ed6f4b2f292c6fbd0acac30d1332"),
        ];
        for (public, private, shared) in cases {
            let raw = MontgomeryPoint(hex(public)).mul_clamped(hex::<32>(private)).to_bytes();
            assert_eq!(raw, hex::<32>(shared));
        }
        // Clau feble: el secret és nul i es rebutja.
        let weak = hex::<32>("ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f");
        let private = hex::<32>("18630f93598637c35da623a74559cf944374a559114c7937811041fc8605564a");
        assert_eq!(shared_key(&private, &weak), Err(Error::WeakKey));
        assert_eq!(shared_key(&private, &[0u8; 32]), Err(Error::WeakKey));
        // Secret amb SHA-256 aplicat.
        let key = shared_key(&hex("10300724f3bea134eb1575245ef26ff9b8ccd59849cd98ce1a59002fe1d5986c"),
                             &hex("f7e13a1a067d2f4e1061bf9936fde5be6b0c2494a8f809cbac7f290ef719e91c")).unwrap();
        assert_eq!(key, hex::<32>("24becd5dfed9e9289ba2e15b82b0d54f8e9aacb72f5e4248c58d8d74b451ce76"));
    }

    /// `test_PKC`: paquet real d'un node Meshtastic.
    #[test]
    fn official_pkc_vector() {
        let public = hex::<32>("db18fc50eea47f00251cb784819a3cf5fc361882597f589f0d7ff820e8064457");
        let private = hex::<32>("a00330633e63522f8a4d81ec6d9d1e6617f6c8ffd3a4c698229537d44e522277");
        let radio = hex_vec("8c646d7a2909000062d6b2136b00000040df24abfcc30a17a3d9046726099e796a1c036a792b");
        let (from, id) = (0x0929, 0x13b2_d662);
        assert_eq!(&shared_key(&private, &public).unwrap()[..8], &hex::<8>("777b1545c9d6f9a2"));
        assert_eq!(nonce(from, id, u32::from_le_bytes(radio[34..38].try_into().unwrap())),
                   hex::<13>("62d6b213036a792b2909000000"));
        let clear = decrypt(&private, &public, from, id, &radio[16..]).unwrap();
        assert_eq!(clear, hex_vec("08011204746573744800"));

        // Xifrar i tornar a desxifrar amb un nonce extra nou.
        let sealed = encrypt(&private, &public, from, id, 0x1234_5678, &clear).unwrap();
        assert_eq!(sealed.len(), clear.len() + OVERHEAD);
        assert_eq!(decrypt(&private, &public, from, id, &sealed).unwrap(), clear);

        // Qualsevol canvi falla l'autenticació.
        for position in 0..sealed.len() {
            let mut tampered = sealed.clone();
            tampered[position] ^= 1;
            assert_eq!(decrypt(&private, &public, from, id, &tampered), Err(Error::Authentication), "byte {position}");
        }
        assert!(decrypt(&private, &public, from + 1, id, &sealed).is_err(), "remitent lligat al nonce");
        assert!(decrypt(&private, &public, from, id + 1, &sealed).is_err(), "id lligat al nonce");
        assert!(decrypt(&private, &public, from, id, &sealed[..OVERHEAD]).is_err());
    }

    #[test]
    fn two_nodes_agree() {
        let mut alice = [7u8; 32];
        let mut bob = [9u8; 32];
        clamp(&mut alice);
        clamp(&mut bob);
        let (alice_public, bob_public) = (public_key(&alice), public_key(&bob));
        assert_eq!(shared_key(&alice, &bob_public), shared_key(&bob, &alice_public));
        let sealed = encrypt(&alice, &bob_public, 0xa1, 42, 5, b"hola, Bob").unwrap();
        assert_eq!(decrypt(&bob, &alice_public, 0xa1, 42, &sealed).unwrap(), b"hola, Bob");
        assert_eq!(fingerprint(&alice_public).len(), 4);
    }
}
