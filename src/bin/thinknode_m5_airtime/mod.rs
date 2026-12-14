//! Temps a l'aire LoRa i cicle de treball de la subbanda 869,4–869,65 MHz.
//!
//! La Decisió d'execució (UE) 2025/105, entrada 54, limita aquesta subbanda a
//! un cicle de treball del 10 %. GuaitaMesh el compta sobre una finestra
//! mòbil d'una hora, compartida per Meshtastic i MeshCore (mateixa ràdio).
//!
//! El temps usat es desa a la flash (NVS) i es recupera en arrencar. Com que
//! després d'un reinici o d'una apagada no hi ha cap manera fiable de saber
//! quant de temps ha passat (el rellotge el poden canviar les apps), el temps
//! recuperat es compta de manera conservadora com si s'hagués emès just en
//! arrencar: un reinici mai no torna a obrir el pressupost abans d'hora. Només
//! s'usa el temps monotònic del sistema, no l'hora de paret.

use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(3600);
const BUDGET_MS: u32 = 360_000; // 10 % de 3.600 s.
const ENTRIES: usize = 128;

/// Temps a l'aire en mil·lisegons (fórmula del full de dades SX1262, capçalera
/// explícita, CRC activat). `cr` va d'1 (4/5) a 4 (4/8).
pub fn airtime_ms(sf: u8, bandwidth_hz: u32, cr: u8, preamble: u16, len: usize) -> u32 {
    let symbol_us = ((1u64 << sf) * 1_000_000) / u64::from(bandwidth_hz);
    let low_rate = i64::from(symbol_us > 16_000);
    let numerator = 8 * len as i64 - 4 * i64::from(sf) + 28 + 16;
    let denominator = 4 * (i64::from(sf) - 2 * low_rate);
    let blocks = if numerator > 0 { (numerator + denominator - 1) / denominator } else { 0 };
    let symbols = u64::from(preamble) * 4 + 17 + 4 * (8 + blocks as u64 * (u64::from(cr) + 4));
    // `symbols` comptat en quarts de símbol per incloure els 4,25 del preàmbul.
    (symbols * symbol_us / 4).div_ceil(1000) as u32
}

pub fn bandwidth_hz(code: u8) -> u32 {
    match code {
        0x03 => 62_500,
        0x04 => 125_000,
        0x05 => 250_000,
        0x06 => 500_000,
        _ => 125_000,
    }
}

pub struct DutyCycle {
    log: heapless::Deque<(Instant, u32), ENTRIES>,
}

impl DutyCycle {
    pub const fn new() -> Self {
        Self { log: heapless::Deque::new() }
    }

    /// Reserva `ms` si caben dins del 10 % de la darrera hora.
    pub fn try_reserve(&mut self, ms: u32, now: Instant) -> bool {
        while self.log.front().is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW) {
            self.log.pop_front();
        }
        let used: u32 = self.log.iter().map(|(_, ms)| *ms).sum();
        if used.saturating_add(ms) > BUDGET_MS || self.log.is_full() {
            return false;
        }
        let _ = self.log.push_back((now, ms));
        true
    }

    pub fn used_ms(&self) -> u32 {
        self.log.iter().map(|(_, ms)| *ms).sum()
    }

    /// Temps usat a la finestra actual, després de descartar el que ha caducat.
    pub fn used_at(&mut self, now: Instant) -> u32 {
        while self.log.front().is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW) {
            self.log.pop_front();
        }
        self.used_ms()
    }

    /// Temps d'emissió que encara es pot fer servir aquesta hora.
    pub fn available_ms(&mut self, now: Instant) -> u32 {
        BUDGET_MS.saturating_sub(self.used_at(now))
    }

    /// Recupera el temps desat abans d'un reinici (vegeu la nota del mòdul).
    pub fn restore(&mut self, ms: u32, now: Instant) {
        let ms = ms.min(BUDGET_MS);
        if ms > 0 && !self.log.is_full() {
            let _ = self.log.push_back((now, ms));
        }
    }
}

pub const fn budget_ms() -> u32 {
    BUDGET_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airtime_matches_meshtastic_longfast() {
        // SF11, 250 kHz, 4/5, preàmbul 16, 50 bytes: 20,25 + 58 símbols de 8,192 ms = 642 ms.
        let ms = airtime_ms(11, 250_000, 1, 16, 50);
        assert_eq!(ms, 642);
        assert!(airtime_ms(11, 250_000, 1, 16, 200) > ms);
    }

    #[test]
    fn budget_is_ten_percent_per_hour() {
        let start = Instant::now();
        let mut duty = DutyCycle::new();
        assert!(duty.try_reserve(300_000, start));
        assert!(duty.try_reserve(60_000, start));
        assert!(!duty.try_reserve(1, start));
        assert_eq!(duty.available_ms(start), 0);
        assert_eq!(duty.available_ms(start + WINDOW), BUDGET_MS);
    }

    #[test]
    fn restored_usage_counts_from_boot_and_cannot_exceed_budget() {
        let boot = Instant::now();
        let mut duty = DutyCycle::new();
        duty.restore(10_000_000, boot);
        assert_eq!(duty.used_ms(), BUDGET_MS);
        assert!(!duty.try_reserve(1, boot + Duration::from_secs(3599)));
        assert!(duty.try_reserve(1, boot + WINDOW));

        let mut duty = DutyCycle::new();
        duty.restore(350_000, boot);
        assert!(duty.try_reserve(10_000, boot));
        assert!(!duty.try_reserve(1, boot));
    }
}
