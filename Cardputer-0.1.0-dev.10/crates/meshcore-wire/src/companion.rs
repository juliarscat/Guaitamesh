//! MeshCore companion frames (MeshCore `b407b58`, examples/companion_radio/MyMesh.cpp).

pub const DEVICE_NAME: &str = "GuaitaMesh";
pub const FREQUENCY_KHZ: u32 = 869_575;
pub const MAX_TEXT: usize = 160;
pub const MAX_FRAME: usize = 176;
pub const MAX_TX_DBM: u8 = 22;
pub const CHANNELS: usize = 4;
pub const CONTACTS: usize = 16;
pub const CONTACT_FRAME: usize = 148;

pub fn public_identity(seed: &[u8; 32]) -> [u8; 32] {
    ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// `RESP_CODE_DEVICE_INFO`. `version` és la versió del firmware que mostren
/// les apps (màxim 19 bytes; camp `FIRMWARE_VERSION` de 20 bytes).
pub fn device_info(version: &str, out: &mut [u8]) -> usize {
    if out.len() < 82 { return 0; }
    out[..82].fill(0);
    out[..4].copy_from_slice(&[13, 10, (CONTACTS / 2) as u8, CHANNELS as u8]);
    out[20..40].copy_from_slice(b"Elecrow ThinkNode M5");
    let version = &version.as_bytes()[..version.len().min(19)];
    out[60..60 + version.len()].copy_from_slice(version);
    out[81] = 0; // Single-byte path hashes.
    82
}

pub fn self_info(public: &[u8; 32], name: &str, frequency_khz: u32, tx_dbm: u8,
                 location: Option<(i32, i32)>, loc_policy: u8, out: &mut [u8]) -> usize {
    let len = 58 + name.len();
    if out.len() < len { return 0; }
    out[..len].fill(0);
    out[..4].copy_from_slice(&[5, 1, tx_dbm, MAX_TX_DBM]); // Chat node, configured and maximum TX power.
    out[4..36].copy_from_slice(public);
    if let Some((lat, lon)) = location {
        out[36..40].copy_from_slice(&lat.to_le_bytes());
        out[40..44].copy_from_slice(&lon.to_le_bytes());
    }
    out[45] = loc_policy; // ADVERT_LOC_NONE = 0, ADVERT_LOC_SHARE = 1.
    out[47] = 0; // Contacts are added automatically from received adverts.
    out[48..52].copy_from_slice(&frequency_khz.to_le_bytes());
    out[52..56].copy_from_slice(&62_500u32.to_le_bytes());
    out[56..58].copy_from_slice(&[8, 8]);
    out[58..len].copy_from_slice(name.as_bytes());
    len
}

pub fn channel_info(index: u8, channel: &[u8; 48], out: &mut [u8]) -> usize {
    if out.len() < 50 { return 0; }
    out[..50].fill(0);
    out[0] = 18;
    out[1] = index;
    out[2..50].copy_from_slice(channel);
    50
}

pub fn outgoing_text(command: &[u8]) -> Option<(u8, u32, &str)> {
    let [3, 0, index, timestamp @ ..] = command.get(..7)? else { return None };
    let timestamp = u32::from_le_bytes(timestamp.try_into().ok()?);
    let text = core::str::from_utf8(command.get(7..)?).ok()?;
    (timestamp != 0 && !text.is_empty() && text.len() <= MAX_TEXT
        && !text.chars().any(char::is_control)).then_some((*index, timestamp, text))
}

/// `CMD_SEND_TXT_MSG`: (txt_type, attempt, timestamp, prefix de clau pública, text).
pub fn outgoing_direct(command: &[u8]) -> Option<(u8, u8, u32, [u8; 6], &str)> {
    let [2, txt_type, attempt, a, b, c, d, prefix @ ..] = command.get(..13)? else { return None };
    let text = core::str::from_utf8(command.get(13..)?).ok()?;
    let timestamp = u32::from_le_bytes([*a, *b, *c, *d]);
    (!text.is_empty() && text.len() <= MAX_TEXT && !text.chars().any(char::is_control))
        .then_some((*txt_type, *attempt, timestamp, prefix.try_into().ok()?, text))
}

/// `RESP_CODE_CONTACT_MSG_RECV(_V3)` per a un missatge directe.
#[allow(clippy::too_many_arguments)]
pub fn incoming_direct(version: u8, prefix: &[u8; 6], path_len: u8, txt_type: u8, timestamp: u32, snr: i8,
                       text: &str, out: &mut [u8]) -> usize {
    let offset = if version >= 3 { 4 } else { 1 };
    let len = offset + 12 + text.len();
    if out.len() < len { return 0; }
    out[..len].fill(0);
    out[0] = if version >= 3 { 16 } else { 7 };
    if version >= 3 { out[1] = snr.saturating_mul(4) as u8; }
    out[offset..offset + 6].copy_from_slice(prefix);
    out[offset + 6] = path_len;
    out[offset + 7] = txt_type;
    out[offset + 8..offset + 12].copy_from_slice(&timestamp.to_le_bytes());
    out[offset + 12..len].copy_from_slice(text.as_bytes());
    len
}

/// `RESP_CODE_SENT`: inundació o directe, ACK esperat i temps d'espera estimat.
pub fn sent(flood: bool, expected_ack: &[u8; 4], timeout_ms: u32, out: &mut [u8]) -> usize {
    if out.len() < 10 { return 0; }
    out[0] = 6;
    out[1] = u8::from(flood);
    out[2..6].copy_from_slice(expected_ack);
    out[6..10].copy_from_slice(&timeout_ms.to_le_bytes());
    10
}

pub fn incoming_text(version: u8, channel: u8, timestamp: u32, snr: i8, path: u8, text: &str, out: &mut [u8]) -> usize {
    let offset = if version >= 3 { 4 } else { 1 };
    let len = offset + 7 + text.len();
    if out.len() < len { return 0; }
    out[..len].fill(0);
    out[0] = if version >= 3 { 17 } else { 8 };
    if version >= 3 { out[1] = snr.saturating_mul(4) as u8; }
    out[offset] = channel;
    out[offset + 1] = path;
    out[offset + 3..offset + 7].copy_from_slice(&timestamp.to_le_bytes());
    out[offset + 7..len].copy_from_slice(text.as_bytes());
    len
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encodes_companion_fields() {
        let mut frame = [0; MAX_FRAME];
        assert_eq!(device_info("2.0.0-dev.1", &mut frame), 82);
        assert_eq!(&frame[60..71], b"2.0.0-dev.1");
        assert_eq!(frame[71], 0);
        assert_eq!(&frame[..4], &[13, 10, 8, 4]);
        assert_eq!(self_info(&[9; 32], DEVICE_NAME, FREQUENCY_KHZ, 14, Some((41_414_938, -2)), 1, &mut frame), 68);
        assert_eq!(&frame[36..46], &[0x1a, 0xf1, 0x77, 0x02, 0xfe, 0xff, 0xff, 0xff, 0, 1]);
        assert_eq!(&frame[..4], &[5, 1, 14, 22]);
        assert_eq!(&frame[4..36], &[9; 32]);
        assert_eq!(&frame[48..52], &FREQUENCY_KHZ.to_le_bytes());
        let mut channel = [0; 48];
        channel[32..].copy_from_slice(&crate::channel::PUBLIC_CHANNEL);
        assert_eq!(channel_info(0, &channel, &mut frame), 50);
        assert_eq!(&frame[34..50], &crate::channel::PUBLIC_CHANNEL);
        assert_eq!(incoming_text(3, 0, 1, -3, 0xff, "M5: 1", &mut frame), 16);
        assert_eq!(&frame[..11], &[17, 244, 0, 0, 0, 255, 0, 1, 0, 0, 0]);
        assert_eq!(outgoing_text(&[3, 0, 0, 1, 0, 0, 0, b'1']), Some((0, 1, "1")));
        assert_eq!(outgoing_text(&[3, 0, 1, 1, 0, 0, 0, b'1']), Some((1, 1, "1")));
        let mut command = [2, 0, 1, 1, 0, 0, 0, 1, 2, 3, 4, 5, 6, b'h', b'i'];
        assert_eq!(outgoing_direct(&command), Some((0, 1, 1, [1, 2, 3, 4, 5, 6], "hi")));
        command[13] = 0x07;
        assert_eq!(outgoing_direct(&command), None);
        assert_eq!(incoming_direct(3, &[1, 2, 3, 4, 5, 6], 2, 0, 9, -2, "hi", &mut frame), 18);
        assert_eq!(&frame[..16], &[16, 248, 0, 0, 1, 2, 3, 4, 5, 6, 2, 0, 9, 0, 0, 0]);
        assert_eq!(incoming_direct(2, &[1, 2, 3, 4, 5, 6], 2, 0, 9, -2, "hi", &mut frame), 15);
        assert_eq!(frame[0], 7);
        assert_eq!(sent(true, &[1, 2, 3, 4], 5000, &mut frame), 10);
        assert_eq!(&frame[..10], &[6, 1, 1, 2, 3, 4, 0x88, 0x13, 0, 0]);
    }
}
