//! GuaitaMesh P5 · recepció LoRa Meshtastic al ThinkNode M5.
//!
//! Escolta el slot LongFast EU_868 (869,525 MHz, BW 250 kHz, SF11, CR 4/5,
//! sync 0x2B) i descodifica trames a l'aire: capçalera PacketHeader de 16 B,
//! empremta de canal, AES-CTR amb la clau defaultpsk i Data protobuf.
//! Només recepció: la primera prova P5 no emet res.
//!
//! Abans d'obrir el radio verifica els vectors daurats generats independentment
//! amb Python (src/meshtastic/rx.rs::vectors); si fallen, atura sense escoltar.

#[path = "../rng.rs"]
#[allow(dead_code)]
mod rng;

#[path = "../crypto/mod.rs"]
#[allow(dead_code)]
mod crypto;

#[path = "../meshtastic/mod.rs"]
#[allow(dead_code)]
mod meshtastic;

mod thinknode_m5_rx;

use esp_idf_hal::delay::FreeRtos;
use meshtastic::rx::{decode_lora_frame, vectors::*, RxChannelTable, RxError};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const MARKER: &str = "GuaitaMesh P5 prova";

fn unhex(input: &str) -> Result<heapless::Vec<u8, 256>> {
    let mut out = heapless::Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).ok_or("hex?")?;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or("hex?")?;
        out.push((hi << 4 | lo) as u8).map_err(|_| "unhex: buffer plenit")?;
        i += 2;
    }
    Ok(out)
}

/// Verifica els vectors de referència independents abans d'arrencar la ràdio.
fn self_check() -> Result<u32> {
    let table = RxChannelTable::with_default_longfast();
    let mut checked = 0u32;

    // V1: reproducció del vector publicat (MeshStar §7.3) — ct 7d577f02bcb31462.
    let frame = unhex(V1_PUBLISHED)?;
    if &frame[16..] != &[0x7d, 0x57, 0x7f, 0x02, 0xbc, 0xb3, 0x14, 0x62][..] {
        return Err("V1 publicat: ciphertext inesperat".into());
    }
    let decoded = decode_lora_frame(&frame, &table)?;
    if decoded.text() != Some("Hi") || decoded.packet.from != 0x0A1B2C3D {
        return Err("V1 publicat: text o emissor incorrectes".into());
    }
    checked += 1;

    // V2: marcador de la prova P5.
    let frame = unhex(V2_MARKER)?;
    let decoded = decode_lora_frame(&frame, &table)?;
    if decoded.text() != Some(MARKER) || decoded.packet.channel != 0x08 {
        return Err("V2 marcador: text o canal incorrectes".into());
    }
    checked += 1;

    // V3: text llarg multibloc.
    let frame = unhex(V3_LONG)?;
    let decoded = decode_lora_frame(&frame, &table)?;
    if decoded.text() != Some(LONG_TEXT) {
        return Err("V3 llarg: text incorrecte".into());
    }
    checked += 1;

    // V4: trama màxima de 255 bytes.
    let frame = unhex(V4_MAX255)?;
    if frame.len() != 255 {
        return Err("V4: longitud inesperada".into());
    }
    let decoded = decode_lora_frame(&frame, &table)?;
    if decoded.data.len() != 232 || !decoded.data.iter().all(|&b| b == b'B') {
        return Err("V4: cos incorrecte".into());
    }
    checked += 1;

    // V5: unicast.
    let frame = unhex(V5_UNICAST)?;
    let decoded = decode_lora_frame(&frame, &table)?;
    if decoded.packet.to != 0xDEADBEEF || decoded.text() != Some(MARKER) {
        return Err("V5 unicast: destí o text incorrectes".into());
    }
    checked += 1;

    // V6/V7/V8: límits i casos de rebuig.
    let frame = unhex(V6_TRUNCATED)?;
    if !matches!(decode_lora_frame(&frame, &table), Err(RxError::TooShort)) {
        return Err("V6 truncada: s'esperava TooShort".into());
    }
    checked += 1;

    let frame = unhex(V7_FROM_ZERO)?;
    if !matches!(decode_lora_frame(&frame, &table), Err(RxError::NoSender)) {
        return Err("V7 from=0: s'esperava NoSender".into());
    }
    checked += 1;

    let frame = unhex(V8_AEAD_HASH)?;
    if !matches!(decode_lora_frame(&frame, &table), Err(RxError::AeadChannel(0xA6))) {
        return Err("V8 AEAD: s'esperava AeadChannel(0xA6)".into());
    }
    checked += 1;

    println!("GuaitaMesh P5 | vectors de referència verificats ({checked}/8)");
    Ok(checked)
}

fn run() -> Result {
    self_check()?;

    let table = RxChannelTable::with_default_longfast();
    let mut received = 0u32;
    let mut other_channel = 0u32;
    let mut aead = 0u32;
    let mut rejected = 0u32;
    let mut decoded_other = 0u32;
    let mut markers = 0u32;

    thinknode_m5_rx::listen("P5", |data| {
        received = received.saturating_add(1);
        let counter = match decode_lora_frame(data, &table) {
            Ok(decoded) if decoded.packet.to == u32::MAX && decoded.text() == Some(MARKER) => {
                markers = markers.saturating_add(1);
                println!("GuaitaMesh P5 | MARCADOR P5 rebut i descodificat | total={markers}");
                return;
            }
            Ok(_) => &mut decoded_other,
            Err(RxError::UnknownChannelHash(_)) => &mut other_channel,
            Err(RxError::AeadChannel(_)) => &mut aead,
            Err(_) => &mut rejected,
        };
        *counter = counter.saturating_add(1);
        println!(
            "GuaitaMesh P5 | comptadors RX | rebudes={received} | altre_canal={other_channel} | AEAD={aead} | rebutjades={rejected} | descodificades_sense_marcador={decoded_other}"
        );
    })
}

fn main() {
    esp_idf_sys::link_patches();
    match run() {
        Ok(()) => {}
        Err(error) => println!("GuaitaMesh P5 | error: {error}"),
    }
    loop {
        FreeRtos::delay_ms(1_000);
    }
}
