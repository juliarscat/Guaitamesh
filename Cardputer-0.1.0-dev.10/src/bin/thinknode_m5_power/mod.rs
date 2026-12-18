//! Estat d'energia i d'activitat compartit entre les xarxes: bateria, temps a
//! l'aire de l'última hora i temps en marxa. Només s'hi desen valors mesurats.

use crate::battery::Battery;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Instant;

static BATTERY: Mutex<Battery> = Mutex::new(Battery::Unknown);
static AIRTIME_MS: AtomicU32 = AtomicU32::new(0);
static BOOT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn init() {
    if let Ok(mut boot) = BOOT.lock() { *boot = Some(Instant::now()); }
}

pub fn set_battery(battery: Battery) {
    if let Ok(mut slot) = BATTERY.lock() { *slot = battery; }
}

pub fn battery() -> Battery {
    BATTERY.lock().map(|battery| *battery).unwrap_or(Battery::Unknown)
}

pub fn set_airtime_ms(used: u32) {
    AIRTIME_MS.store(used, Ordering::Relaxed);
}

/// Percentatge de temps d'emissió de l'última hora (`air_util_tx` de Meshtastic).
pub fn air_util_tx_percent() -> f32 {
    AIRTIME_MS.load(Ordering::Relaxed) as f32 / 36_000.0
}

pub fn uptime_secs() -> u32 {
    BOOT.lock().ok().and_then(|boot| *boot).map_or(0, |boot| boot.elapsed().as_secs() as u32)
}
