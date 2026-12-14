use aes::{
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit},
    Aes128,
};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::Frame;

const GROUP_TEXT: u8 = 5;
const MAX_TEXT: usize = 160;
const BLOCK: usize = 16;
pub const MAX_CIPHERTEXT: usize = 176;
pub const MAX_GROUP_FRAME: usize = 5 + MAX_CIPHERTEXT;

// Standard MeshCore Public channel. This interoperability constant is public.
pub const PUBLIC_CHANNEL: [u8; 16] = [
    0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a,
    0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72,
];

#[derive(Debug, Eq, PartialEq)]
pub enum ChannelError {
    WrongType,
    WrongChannel,
    Length,
    Integrity,
    Encoding,
}

fn mac(key: &[u8; 16], ciphertext: &[u8]) -> [u8; 2] {
    // HMAC pads keys shorter than its 64-byte block with zeros. MeshCore's
    // 16-byte key followed by 16 zero bytes is equivalent here.
    let mut tag = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("fixed HMAC key size");
    tag.update(ciphertext);
    let tag = tag.finalize().into_bytes();
    [tag[0], tag[1]]
}

pub fn encode_text(
    key: &[u8; 16],
    timestamp: u32,
    sender: &str,
    text: &str,
    out: &mut [u8; MAX_GROUP_FRAME],
) -> Result<usize, ChannelError> {
    let len = sender.len() + 2 + text.len();
    if len > MAX_TEXT || sender.is_empty() || text.is_empty() {
        return Err(ChannelError::Length);
    }
    if sender.contains(':') || sender.chars().chain(text.chars()).any(char::is_control) {
        return Err(ChannelError::Encoding);
    }
    let used = 5 + len;
    let encrypted_len = used.div_ceil(BLOCK) * BLOCK;
    out[..5 + encrypted_len].fill(0);
    out[0] = (GROUP_TEXT << 2) | 1; // Flood route with no transport codes.
    out[2] = Sha256::digest(key)[0];
    let ciphertext = &mut out[5..5 + encrypted_len];
    ciphertext[..4].copy_from_slice(&timestamp.to_le_bytes());
    let prefix = 5 + sender.len();
    ciphertext[5..prefix].copy_from_slice(sender.as_bytes());
    ciphertext[prefix..prefix + 2].copy_from_slice(b": ");
    ciphertext[prefix + 2..used].copy_from_slice(text.as_bytes());
    let aes = Aes128::new(key.into());
    for block in ciphertext.chunks_exact_mut(BLOCK) {
        aes.encrypt_block(block.into());
    }
    let tag = mac(key, ciphertext);
    out[3..5].copy_from_slice(&tag);
    Ok(5 + encrypted_len)
}

pub fn decode_text<'a>(
    frame: Frame<'_>,
    key: &[u8; 16],
    clear: &'a mut [u8; MAX_CIPHERTEXT],
) -> Result<(u32, &'a str), ChannelError> {
    if frame.kind != GROUP_TEXT {
        return Err(ChannelError::WrongType);
    }
    let [hash, tag1, tag2, ciphertext @ ..] = frame.payload else {
        return Err(ChannelError::Length);
    };
    if *hash != Sha256::digest(key)[0] {
        return Err(ChannelError::WrongChannel);
    }
    if ciphertext.is_empty() || ciphertext.len() > clear.len() || ciphertext.len() % BLOCK != 0 {
        return Err(ChannelError::Length);
    }
    if !bool::from([*tag1, *tag2].ct_eq(&mac(key, ciphertext))) {
        return Err(ChannelError::Integrity);
    }
    let clear = &mut clear[..ciphertext.len()];
    clear.copy_from_slice(ciphertext);
    let aes = Aes128::new(key.into());
    for block in clear.chunks_exact_mut(BLOCK) {
        aes.decrypt_block(block.into());
    }
    let timestamp = u32::from_le_bytes(clear[..4].try_into().unwrap());
    if clear[4] != 0 {
        return Err(ChannelError::Encoding);
    }
    let text = &clear[5..];
    let end = text.iter().position(|byte| *byte == 0).unwrap_or(text.len());
    if end == 0 || end > MAX_TEXT || text[end..].iter().any(|byte| *byte != 0) {
        return Err(ChannelError::Encoding);
    }
    let text = core::str::from_utf8(&text[..end]).map_err(|_| ChannelError::Encoding)?;
    if text.chars().any(char::is_control) {
        return Err(ChannelError::Encoding);
    }
    Ok((timestamp, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    const WIRE: &[u8] = include_bytes!("../fixtures/public-text-v1.bin");

    #[test]
    fn matches_openssl_and_hmac_reference() {
        let mut bytes = [0; MAX_GROUP_FRAME];
        let size = encode_text(&PUBLIC_CHANNEL, 1_700_000_000, "Cardputer", "Cardputer prova", &mut bytes).unwrap();
        assert_eq!(&bytes[..size], WIRE);
        let mut clear = [0; MAX_CIPHERTEXT];
        assert_eq!(
            decode_text(Frame::parse(WIRE).unwrap(), &PUBLIC_CHANNEL, &mut clear),
            Ok((1_700_000_000, "Cardputer: Cardputer prova"))
        );
    }

    #[test]
    fn rejects_wrong_channel_and_modified_ciphertext() {
        let mut clear = [0; MAX_CIPHERTEXT];
        assert_eq!(decode_text(Frame::parse(WIRE).unwrap(), &[0; 16], &mut clear), Err(ChannelError::WrongChannel));
        let mut altered = [0; WIRE.len()];
        altered.copy_from_slice(WIRE);
        altered[5] ^= 1;
        assert_eq!(decode_text(Frame::parse(&altered).unwrap(), &PUBLIC_CHANNEL, &mut clear), Err(ChannelError::Integrity));
    }

    #[test]
    fn utf8_round_trip_and_length_limit() {
        let mut bytes = [0; MAX_GROUP_FRAME];
        let mut clear = [0; MAX_CIPHERTEXT];
        let size = encode_text(&PUBLIC_CHANNEL, 10, "M5", "Prova d’il·luminació", &mut bytes).unwrap();
        assert_eq!(
            decode_text(Frame::parse(&bytes[..size]).unwrap(), &PUBLIC_CHANNEL, &mut clear),
            Ok((10, "M5: Prova d’il·luminació"))
        );
        assert_eq!(encode_text(&PUBLIC_CHANNEL, 10, "M5", core::str::from_utf8(&[b'a'; 160]).unwrap(), &mut bytes), Err(ChannelError::Length));
    }
}
