//! RTC PCF8563 del ThinkNode M5 (I²C 0x51 al bus GPIO2 SDA / GPIO1 SCL, com
//! `I2C_SDA`/`I2C_SCL` de la variant oficial de Meshtastic). Dona una hora real
//! des de l'arrencada; es manté amb la pila de seguretat del rellotge.
//!
//! El controlador I²C el comparteix amb el PCA9557 (vegeu `guaitamesh.rs`):
//! aquest mòdul només el fa servir quan el programa principal l'hi passa.

use crate::mailbox::TimeSource;
use crate::rtc_pcf8563::{decode, encode, ADDRESS, FIRST_REGISTER};
use esp_idf_hal::{delay::TickType, i2c::I2cDriver};
use std::time::{Duration, Instant};

pub struct Rtc {
    present: bool,
    last_write: Option<Instant>,
}

impl Rtc {
    /// Comprova el xip i en retorna l'hora si és fiable.
    pub fn read(i2c: &mut I2cDriver<'_>) -> (Self, Option<u32>) {
        let floor: u32 = env!("GUAITAMESH_TEST_EPOCH").parse().unwrap_or(0);
        let mut registers = [0u8; 7];
        let timeout = TickType::new_millis(50).ticks();
        let present = i2c.write_read(ADDRESS, &[FIRST_REGISTER], &mut registers, timeout).is_ok();
        let epoch = if present { decode(&registers, floor) } else { None };
        match (present, epoch) {
            (false, _) => log!("GuaitaMesh 2.1 | RTC PCF8563 no detectat a 0x51"),
            (true, Some(epoch)) => log!("GuaitaMesh 2.1 | RTC PCF8563 | hora vàlida {}", crate::clock::short_date_time(epoch)),
            (true, None) => log!("GuaitaMesh 2.1 | RTC PCF8563 | sense hora fiable (oscil·lador aturat o mai posat en hora)"),
        }
        (Self { present, last_write: None }, epoch)
    }

    /// S'ha de desar l'hora? Només la del GPS o d'una app, com a molt cada 10 minuts.
    /// Mai no s'hi escriu una hora que només ve del mateix RTC.
    pub fn wants_write(&self, source: TimeSource) -> bool {
        self.present && matches!(source, TimeSource::Gps | TimeSource::App)
            && self.last_write.is_none_or(|at| at.elapsed() >= Duration::from_secs(600))
    }

    pub fn write(&mut self, i2c: &mut I2cDriver<'_>, epoch: u32, source: TimeSource) {
        let Some(registers) = encode(epoch) else { return };
        let timeout = TickType::new_millis(50).ticks();
        let mut frame = [0u8; 8];
        frame[0] = FIRST_REGISTER;
        frame[1..].copy_from_slice(&registers);
        // Control 1 = 0: rellotge en marxa (STOP = 0).
        let result = i2c.write(ADDRESS, &[0x00, 0x00], timeout).and_then(|_| i2c.write(ADDRESS, &frame, timeout));
        self.last_write = Some(Instant::now());
        match result {
            Ok(()) => log!("GuaitaMesh 2.1 | RTC posat en hora ({source:?}) | {}", crate::clock::short_date_time(epoch)),
            Err(error) => log!("GuaitaMesh 2.1 | RTC: error d'escriptura {error:?}"),
        }
    }
}
