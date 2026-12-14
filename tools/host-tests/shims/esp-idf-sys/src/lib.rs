//! Substitut mínim d'esp-idf-sys per a les proves d'amfitrió P5.
//! ed25519.rs crida vTaskDelay cada 4 iteracions de l'escalada base; a l'amfitrió
//! només cal que sigui un no-op.

pub type TickType_t = u32;

#[no_mangle]
pub extern "C" fn vTaskDelay(_ticks: TickType_t) {}