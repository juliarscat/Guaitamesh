use heapless::Vec;
use super::{MeshPacket, PacketPayload, Priority, LORA_HEADER_SIZE, MAX_LORA_PAYLOAD};

// Layout de la capçalera a l'aire (PacketHeader del firmware oficial, 16 bytes,
// little-endian; RadioInterface.h i docs/overview/mesh-algo):
//   0x00 to (u32 LE) · 0x04 from (u32 LE) · 0x08 id (u32 LE)
//   0x0C flags: bits 0-2 hop_limit, bit 3 want_ack, bit 4 via_mqtt, bits 5-7 hop_start
//   0x0D hash del canal (no l'índex) · 0x0E next_hop · 0x0F relay_node
// El cos xifrat comença a 0x10. Els canals CTR clàssics NO porten tag al final;
// els canals AEAD (use_aead, firmware >= 2.8) afegeixen un tag CCM de 12 bytes.

const OFFSET_TO: usize = 0;
const OFFSET_FROM: usize = 4;
const OFFSET_ID: usize = 8;
const OFFSET_FLAGS: usize = 12;
const OFFSET_CHANNEL_HASH: usize = 13;
const OFFSET_NEXT_HOP: usize = 14;
const OFFSET_RELAY_NODE: usize = 15;


pub const FLAG_HOP_LIMIT_MASK: u8 = 0x07;
pub const FLAG_WANT_ACK: u8 = 0x08;
pub const FLAG_VIA_MQTT: u8 = 0x10;
pub const FLAG_HOP_START_MASK: u8 = 0xE0;
pub const FLAG_HOP_START_SHIFT: u8 = 5;


/// Descodifica la capçalera PacketHeader i retorna el paquet amb el cos encara xifrat.
/// Regles del firmware oficial: trama de >= 16 bytes i `from != 0` (es descarta
/// "Ignore received packet without sender"). El byte de canal és l'empremta del canal.
pub fn parse_lora_packet(data: &[u8]) -> Option<MeshPacket> {
    if data.len() < LORA_HEADER_SIZE {
        return None;
    }

    let to = u32::from_le_bytes([data[OFFSET_TO], data[1], data[2], data[3]]);
    let from = u32::from_le_bytes([data[OFFSET_FROM], data[5], data[6], data[7]]);
    let id = u32::from_le_bytes([data[OFFSET_ID], data[9], data[10], data[11]]);

    if from == 0 {
        return None;
    }

    let flags = data[OFFSET_FLAGS];
    let hop_limit = flags & FLAG_HOP_LIMIT_MASK;
    let want_ack = (flags & FLAG_WANT_ACK) != 0;
    let via_mqtt = (flags & FLAG_VIA_MQTT) != 0;
    let hop_start = (flags & FLAG_HOP_START_MASK) >> FLAG_HOP_START_SHIFT;

    // El cos xifrat va sencer: un canal CTR no afegeix cap MIC. La capacitat del
    // Vector és MAX_LORA_PAYLOAD = 239, justa el sostre de 255 - 16.
    let payload_data = Vec::from_slice(&data[LORA_HEADER_SIZE..]).ok()?;

    Some(MeshPacket {
        from,
        to,
        channel: data[OFFSET_CHANNEL_HASH],
        id,
        hop_limit,
        hop_start,
        want_ack,
        via_mqtt,
        next_hop: data[OFFSET_NEXT_HOP],
        relay_node: data[OFFSET_RELAY_NODE],
        priority: Priority::Default,
        rx_time: 0,
        rx_snr: 0.0,
        rx_rssi: 0,
        payload: PacketPayload::Encrypted(payload_data),
    })
}


/// Construeix una trama a l'aire (camí de TX). `channel_hash` és l'empremta del canal
/// tal com viatja per l'aire, no l'índex. El cos va xifrat prèviament (CTR);
/// la funció no hi afegeix cap tag.
pub fn build_lora_packet(
    from: u32,
    to: u32,
    id: u32,
    channel_hash: u8,
    hop_limit: u8,
    hop_start: u8,
    want_ack: bool,
    payload: &[u8],
) -> Option<Vec<u8, 256>> {
    if LORA_HEADER_SIZE + payload.len() > 255 || payload.len() > MAX_LORA_PAYLOAD {
        return None;
    }

    let mut packet = Vec::new();

    packet.extend_from_slice(&to.to_le_bytes()).ok()?;
    packet.extend_from_slice(&from.to_le_bytes()).ok()?;
    packet.extend_from_slice(&id.to_le_bytes()).ok()?;

    let flags = (hop_limit & FLAG_HOP_LIMIT_MASK)
        | (if want_ack { FLAG_WANT_ACK } else { 0 })
        | ((hop_start << FLAG_HOP_START_SHIFT) & FLAG_HOP_START_MASK);
    packet.push(flags).ok()?;

    packet.push(channel_hash).ok()?;


    packet.push(0).ok()?;
    packet.push(0).ok()?;

    packet.extend_from_slice(payload).ok()?;

    Some(packet)
}


pub struct PacketCache {

    entries: [(u32, u32, u32); 32],

    index: usize,
}

impl PacketCache {

    pub const fn new() -> Self {
        Self {
            entries: [(0, 0, 0); 32],
            index: 0,
        }
    }


    pub fn is_duplicate(&self, from: u32, packet_id: u32) -> bool {
        for &(f, id, _) in &self.entries {
            if f == from && id == packet_id && f != 0 {
                return true;
            }
        }
        false
    }


    pub fn add(&mut self, from: u32, packet_id: u32, timestamp: u32) {
        self.entries[self.index] = (from, packet_id, timestamp);
        self.index = (self.index + 1) % self.entries.len();
    }


    pub fn check_and_add(&mut self, from: u32, packet_id: u32, timestamp: u32) -> bool {
        if self.is_duplicate(from, packet_id) {
            return true;
        }
        self.add(from, packet_id, timestamp);
        false
    }


    pub fn clear_old(&mut self, current_time: u32, max_age: u32) {
        for entry in &mut self.entries {
            if entry.0 != 0 && current_time.saturating_sub(entry.2) > max_age {
                *entry = (0, 0, 0);
            }
        }
    }
}

impl Default for PacketCache {
    fn default() -> Self {
        Self::new()
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutingDecision {

    Local,

    Forward,

    Drop,
}


pub fn route_packet(packet: &MeshPacket, our_node_id: u32, cache: &mut PacketCache, timestamp: u32) -> RoutingDecision {

    if cache.check_and_add(packet.from, packet.id, timestamp) {
        return RoutingDecision::Drop;
    }


    let is_broadcast = packet.to == 0xFFFFFFFF;
    let is_for_us = packet.to == our_node_id;

    if is_for_us || is_broadcast {

        if is_broadcast && packet.hop_limit > 0 {
            return RoutingDecision::Forward;
        }
        return RoutingDecision::Local;
    }


    if packet.hop_limit > 0 {
        RoutingDecision::Forward
    } else {
        RoutingDecision::Drop
    }
}


pub fn create_forward_packet(original: &MeshPacket, payload: &[u8]) -> Option<Vec<u8, 256>> {
    if original.hop_limit == 0 {
        return None;
    }

    build_lora_packet(
        original.from,
        original.to,
        original.id,
        original.channel,
        original.hop_limit - 1,
        original.hop_start,
        original.want_ack,
        payload,
    )
}


#[derive(Debug, Default)]
pub struct PacketStats {

    pub rx_total: u32,

    pub rx_local: u32,

    pub rx_forwarded: u32,

    pub rx_dropped_dup: u32,

    pub rx_dropped_expired: u32,

    pub rx_bad: u32,

    pub tx_total: u32,

    pub tx_retransmit: u32,

    pub tx_fail: u32,
}

impl PacketStats {

    pub const fn new() -> Self {
        Self {
            rx_total: 0,
            rx_local: 0,
            rx_forwarded: 0,
            rx_dropped_dup: 0,
            rx_dropped_expired: 0,
            rx_bad: 0,
            tx_total: 0,
            tx_retransmit: 0,
            tx_fail: 0,
        }
    }


    pub fn record_rx(&mut self, decision: RoutingDecision) {
        self.rx_total += 1;
        match decision {
            RoutingDecision::Local => self.rx_local += 1,
            RoutingDecision::Forward => self.rx_forwarded += 1,
            RoutingDecision::Drop => self.rx_dropped_dup += 1,
        }
    }


    pub fn record_rx_bad(&mut self) {
        self.rx_total += 1;
        self.rx_bad += 1;
    }


    pub fn record_tx(&mut self, success: bool) {
        self.tx_total += 1;
        if !success {
            self.tx_fail += 1;
        }
    }


    pub fn record_retransmit(&mut self) {
        self.tx_retransmit += 1;
    }
}


#[derive(Clone)]
pub struct PendingAck {

    pub packet_id: u32,

    pub to: u32,

    pub packet_data: Vec<u8, 256>,

    pub tx_count: u8,

    pub max_retransmit: u8,

    pub last_tx_time: u32,

    pub retransmit_timeout: u32,
}


pub struct AckTracker {

    pending: [Option<PendingAck>; 8],
}

impl AckTracker {

    pub const fn new() -> Self {
        Self {
            pending: [None, None, None, None, None, None, None, None],
        }
    }


    pub fn add(&mut self, ack: PendingAck) -> bool {
        for slot in &mut self.pending {
            if slot.is_none() {
                *slot = Some(ack);
                return true;
            }
        }
        false
    }


    pub fn is_pending(&self, to: u32, packet_id: u32) -> bool {
        self.pending.iter().any(|p| {
            p.as_ref().map_or(false, |a| a.to == to && a.packet_id == packet_id)
        })
    }


    pub fn handle_ack(&mut self, from: u32, request_id: u32) -> bool {
        for slot in &mut self.pending {
            if let Some(ref ack) = slot {
                if ack.to == from && ack.packet_id == request_id {
                    *slot = None;
                    return true;
                }
            }
        }
        false
    }


    pub fn get_retransmit(&mut self, current_time: u32) -> Option<Vec<u8, 256>> {
        for slot in &mut self.pending {
            if let Some(ref mut ack) = slot {
                let elapsed = current_time.saturating_sub(ack.last_tx_time);
                if elapsed >= ack.retransmit_timeout {
                    if ack.tx_count < ack.max_retransmit {
                        ack.tx_count += 1;
                        ack.last_tx_time = current_time;
                        return Some(ack.packet_data.clone());
                    } else {

                        *slot = None;
                    }
                }
            }
        }
        None
    }


    pub fn clear(&mut self) {
        for slot in &mut self.pending {
            *slot = None;
        }
    }


    pub fn pending_count(&self) -> usize {
        self.pending.iter().filter(|p| p.is_some()).count()
    }
}

impl Default for AckTracker {
    fn default() -> Self {
        Self::new()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_build_roundtrip() {
        let from = 0x12345678;
        let to = 0xFFFFFFFF;
        let id = 0xABCDEF01;
        let channel_hash = 0x08;
        let hop_limit = 3;
        let hop_start = 3;
        let want_ack = true;
        let payload = [0x01, 0x02, 0x03, 0x04, 0x05];

        let packet = build_lora_packet(from, to, id, channel_hash, hop_limit, hop_start, want_ack, &payload).unwrap();
        assert_eq!(packet.len(), LORA_HEADER_SIZE + payload.len());

        let parsed = parse_lora_packet(&packet).unwrap();
        assert_eq!(parsed.from, from);
        assert_eq!(parsed.to, to);
        assert_eq!(parsed.id, id);
        assert_eq!(parsed.channel, channel_hash);
        assert_eq!(parsed.hop_limit, hop_limit);
        assert_eq!(parsed.hop_start, hop_start);
        assert_eq!(parsed.want_ack, want_ack);

        if let PacketPayload::Encrypted(ref data) = parsed.payload {
            assert_eq!(&data[..], &payload);
        } else {
            panic!("Expected encrypted payload");
        }
    }

    #[test]
    fn test_parse_rejects_short_and_senderless() {
        // 15 bytes: capçalera truncada.
        let short = [0xAA; LORA_HEADER_SIZE - 1];
        assert!(parse_lora_packet(&short).is_none());

        // from == 0: el firmware oficial descarta la trama.
        let mut frame = build_lora_packet(0x12345678, 0xFFFFFFFF, 1, 0x08, 3, 3, false, &[0x42]).unwrap();
        assert!(parse_lora_packet(&frame).is_some());
        frame[4] = 0;
        frame[5] = 0;
        frame[6] = 0;
        frame[7] = 0;
        assert!(parse_lora_packet(&frame).is_none());
    }

    #[test]
    fn test_build_rejects_oversize() {
        let payload = [0u8; MAX_LORA_PAYLOAD + 1];
        assert!(build_lora_packet(1, 2, 3, 4, 3, 3, false, &payload).is_none());
        let max = [0u8; MAX_LORA_PAYLOAD];
        assert!(build_lora_packet(1, 2, 3, 4, 3, 3, false, &max).is_some());
    }

#[test]
    fn test_packet_cache() {
        let mut cache = PacketCache::new();


        assert!(!cache.check_and_add(0x1234, 0x01, 1000));


        assert!(cache.check_and_add(0x1234, 0x01, 1001));


        assert!(!cache.check_and_add(0x5678, 0x01, 1002));


        assert!(!cache.check_and_add(0x1234, 0x02, 1003));
    }

#[test]
    fn test_routing_decision() {
        let our_id = 0x12345678;
        let mut cache = PacketCache::new();


        let packet = MeshPacket {
            to: our_id,
            from: 0x87654321,
            id: 1,
            hop_limit: 3,
            ..Default::default()
        };
        assert_eq!(route_packet(&packet, our_id, &mut cache, 1000), RoutingDecision::Local);


        let packet = MeshPacket {
            to: 0xFFFFFFFF,
            from: 0x87654321,
            id: 2,
            hop_limit: 3,
            ..Default::default()
        };
        assert_eq!(route_packet(&packet, our_id, &mut cache, 1001), RoutingDecision::Forward);


        let packet = MeshPacket {
            to: 0x11111111,
            from: 0x87654321,
            id: 3,
            hop_limit: 2,
            ..Default::default()
        };
        assert_eq!(route_packet(&packet, our_id, &mut cache, 1002), RoutingDecision::Forward);


        let packet = MeshPacket {
            to: 0x11111111,
            from: 0x87654321,
            id: 4,
            hop_limit: 0,
            ..Default::default()
        };
        assert_eq!(route_packet(&packet, our_id, &mut cache, 1003), RoutingDecision::Drop);
    }

#[test]
    fn test_ack_tracker() {
        let mut tracker = AckTracker::new();

        let ack = PendingAck {
            packet_id: 0x1234,
            to: 0xABCD,
            packet_data: Vec::new(),
            tx_count: 1,
            max_retransmit: 3,
            last_tx_time: 1000,
            retransmit_timeout: 500,
        };

        assert!(tracker.add(ack));
        assert!(tracker.is_pending(0xABCD, 0x1234));
        assert!(!tracker.is_pending(0xABCD, 0x5678));

        assert!(tracker.handle_ack(0xABCD, 0x1234));
        assert!(!tracker.is_pending(0xABCD, 0x1234));
    }

    #[test]
    fn test_flags_layout_matches_firmware() {
        // flags = hop_limit(3) | want_ack(bit 3) | hop_start(3)<<5 = 0x63 (vector MeshStar 7.3)
        let packet = build_lora_packet(0x0A1B2C3D, 0xFFFFFFFF, 0x12345678, 0x08, 3, 3, false, &[0xAB]).unwrap();
        assert_eq!(packet[12], 0x63);
        assert_eq!(packet[13], 0x08);
        // next_hop i relay_node els omple la capa de TX (0 = sense preferència/desconegut).
        assert_eq!(packet[14], 0x00);
        assert_eq!(packet[15], 0x00);
    }
}
