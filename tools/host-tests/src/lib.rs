//! Arnes de proves d'amfitrió del camí Meshtastic (recepció, PhoneAPI i GPS).
//!
//! Inclou els mòduls reals del firmware per #[path] relatiu, així les
//! proves #[cfg(test)] dins de rx.rs, channel.rs i packet.rs s'executen contra
//! el mateix codi que compila l'ESP32-S3. No hi ha cap còpia d'aquesta lògica.
//!
//! Els shims rng i esp_idf_sys només substitueixen les dependències de sistema
//! (aleatorietat i retard de tasca) que el firmware provided via ESP-IDF.

/// Substitut d'src/rng.rs per a l'amfitrió: les proves no en consumeixen sortida.
pub mod rng {

    pub fn fill_random(dest: &mut [u8]) {
        // Determinista i suficient per a proves que no depenen l'aleatorietat.
        let mut state: u32 = 0x6746_4265;
        for byte in dest.iter_mut() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (state >> 24) as u8;
        }
    }

    pub fn fill_random_checked(dest: &mut [u8]) -> bool {
        fill_random(dest);
        true
    }

    pub fn is_healthy() -> bool {
        true
    }
}

#[path = "../../../src/crypto/mod.rs"]
#[allow(dead_code)]
pub mod crypto;

#[path = "../../../src/meshtastic/mod.rs"]
#[allow(dead_code)]
pub mod meshtastic;
#[path = "../../../src/gps_nmea.rs"]
pub mod gps_nmea;
#[path = "../../../src/battery.rs"]
pub mod battery;
#[path = "../../../src/bin/thinknode_m5_airtime/mod.rs"]
pub mod airtime;
#[path = "../../../src/record_store.rs"]
pub mod record_store;
#[path = "../../../src/mailbox.rs"]
pub mod mailbox;
pub mod thinknode_m5_panel {
    pub const WIDTH: usize = 200;
    pub const HEIGHT: usize = 200;
}
#[path = "../../../src/bin/thinknode_m5_graphics/mod.rs"]
#[allow(dead_code)]
pub mod thinknode_m5_graphics;
#[path = "../../../src/clock.rs"]
pub mod clock;
#[path = "../../../src/bin/thinknode_m5_ui/mod.rs"]
pub mod ui;
#[path = "../../../src/serial_frames.rs"]
pub mod serial_frames;
#[path = "../../../src/rtc_pcf8563.rs"]
pub mod rtc_pcf8563;
