//! So del Cardputer ADV: còdec ES8311 (I²C 0x18) i amplificador NS4150B.
//!
//! I²S: BCK G41, WS G43, DOUT G42 (variant `m5stack_cardputer_adv` de
//! Meshtastic 2.8.4, només dades del maquinari). El còdec treballa com a
//! esclau i fa servir el rellotge de bit com a rellotge mestre (×8 = 256·fs).
//!
//! L'avís és com el del brunzidor del ThinkNode M5: dos xiulets curts quan
//! arriba un missatge nou. Mentre sona (≈ 0,3 s) el bucle principal espera.

use esp_idf_hal::{
    delay::TickType,
    gpio::AnyIOPin,
    i2c::I2cDriver,
    i2s::{config::{DataBitWidth, StdConfig}, I2sDriver, I2sTx, I2S0},
    peripheral::Peripheral,
};
use std::time::{Duration, Instant};

const CODEC: u8 = 0x18;
const RATE: u32 = 44_100;
/// Volum de la DAC (0xBF = 0 dB). Prou per sentir-lo sense saturar el petit altaveu.
const VOLUME: u8 = 0xB0;

/// Seqüència d'inici del còdec per a la sortida DAC (esclau, MCLK = BCLK × 8,
/// I²S de 16 bits). Els registres de rellotge i d'encesa coincideixen amb els
/// que escriu la variant oficial de Meshtastic per a aquesta placa.
const INIT: [(u8, u8); 18] = [
    (0x00, 0x80), // encès, esclau
    (0x01, 0xB5), // MCLK des de SCLK; rellotges de la DAC activats
    (0x02, 0x18), // MULT_PRE = ×8
    (0x03, 0x10),
    (0x04, 0x10),
    (0x05, 0x00),
    (0x06, 0x03),
    (0x07, 0x00),
    (0x08, 0xFF),
    (0x09, 0x0C), // entrada sèrie: I²S, 16 bits
    (0x0A, 0x0C),
    (0x0D, 0x01), // part analògica encesa
    (0x0E, 0x02),
    (0x12, 0x00), // DAC encesa
    (0x13, 0x10), // sortida d'auricular/amplificador
    (0x37, 0x08), // sense equalitzador
    (0x32, VOLUME),
    (0x31, 0x00), // sense silenci
];

pub struct Sound<'d> {
    i2s: Option<I2sDriver<'d, I2sTx>>,
    last: Option<Instant>,
}

impl<'d> Sound<'d> {
    /// Inicia el còdec i l'I²S. Si falla, el GuaitaMesh funciona igual, sense so.
    pub fn new(bus: &mut I2cDriver<'_>, i2s: impl Peripheral<P = I2S0> + 'd,
               bclk: AnyIOPin, ws: AnyIOPin, dout: AnyIOPin) -> Self {
        let timeout = TickType::new_millis(30).ticks();
        let reset = bus.write(CODEC, &[0x00, 0x1F], timeout).is_ok();
        esp_idf_hal::delay::FreeRtos::delay_ms(20);
        let codec = reset && INIT.iter().all(|(register, value)| bus.write(CODEC, &[*register, *value], timeout).is_ok());
        let driver = I2sDriver::new_std_tx(i2s, &StdConfig::philips(RATE, DataBitWidth::Bits16), bclk, dout,
                                           Option::<AnyIOPin>::None, ws)
            .and_then(|mut driver| driver.tx_enable().map(|_| driver));
        log!("GuaitaMesh Cardputer | so: còdec ES8311 {} | I²S {}", if codec { "a punt" } else { "NO respon" },
             if driver.is_ok() { "a punt" } else { "error" });
        Self { i2s: if codec { driver.ok() } else { None }, last: None }
    }

    pub fn ready(&self) -> bool {
        self.i2s.is_some()
    }

    /// Dos xiulets curts (2 kHz). Com a molt un avís cada 3 s.
    pub fn notify(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|at| now.duration_since(at) < Duration::from_secs(3)) { return false; }
        let Some(i2s) = self.i2s.as_mut() else { return false };
        self.last = Some(now);
        let tone = |ms: u32, on: bool| -> Vec<u8> {
            let frames = (RATE * ms / 1000) as usize;
            let mut out = Vec::with_capacity(frames * 4);
            for frame in 0..frames {
                let sample = if on {
                    // Ona quadrada suau de 2 kHz, amb rampa d'entrada i sortida (sense clic).
                    let edge = frames.min(frame + 1).min(frames - frame).min(220) as i32;
                    let level = 6000 * edge / 220;
                    if (frame * 2000 * 2 / RATE as usize) % 2 == 0 { level } else { -level }
                } else {
                    0
                } as i16;
                out.extend_from_slice(&sample.to_le_bytes());
                out.extend_from_slice(&sample.to_le_bytes());
            }
            out
        };
        let timeout = TickType::new_millis(500).ticks();
        for (ms, on) in [(90, true), (60, false), (90, true), (40, false)] {
            if i2s.write_all(&tone(ms, on), timeout).is_err() { return false; }
        }
        true
    }
}
