//! Porta dels missatges de diagnòstic de la consola (UART0).
//!
//! L'USB-sèrie del M5 (CH340 → UART0) és alhora la consola i el canal de les
//! API sèrie de Meshtastic i MeshCore. Mentre un client d'API és actiu, els
//! missatges de diagnòstic (Rust, el C de NimBLE i ESP-IDF) es tanquen perquè
//! no es barregin amb el flux binari. Quan el client deixa de parlar, es
//! tornen a obrir (mode de diagnòstic).

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Obre o tanca els missatges de diagnòstic, també els d'ESP-IDF.
pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) == on {
        return;
    }
    let level = if on { esp_idf_sys::esp_log_level_t_ESP_LOG_INFO } else { esp_idf_sys::esp_log_level_t_ESP_LOG_NONE };
    // SAFETY: cadena acabada en NUL; la funció només actualitza la taula de nivells.
    unsafe { esp_idf_sys::esp_log_level_set(c"*".as_ptr(), level) };
}

/// Consultada pel C de NimBLE abans de cada `printf`.
#[no_mangle]
pub extern "C" fn guaitamesh_log_enabled() -> bool {
    enabled()
}

/// Com `println!`, però només si la consola és en mode de diagnòstic.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        if $crate::logging::enabled() { println!($($arg)*); }
    };
}
