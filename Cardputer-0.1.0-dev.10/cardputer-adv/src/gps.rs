//! GNSS del ThinkNode M5: L76K (v1.0) o AG3352 (v2.0).
//!
//! Seqüència contrastada amb Meshtastic `1fb4262`,
//! `variants/esp32s3/ELECROW-ThinkNode-M5/{variant.h,variant.cpp}` i
//! `src/gps/GPS.cpp`: la revisió es llegeix a l'IO7 del PCA9557 (alt = v2.0),
//! la UART va creuada entre revisions (TX cap al GNSS 19 a v2.0, 20 a v1.0) i
//! l'interruptor físic és el GPIO18 (v2.0) o el GPIO10 (v1.0); en baix apaga el GPS.
//!
//! El GPS comença apagat. L'encenen l'interruptor físic o les apps
//! (Meshtastic: Posició ▸ GPS; MeshCore: variable `gps`).

use crate::gps_nmea::{Fix, Nmea};
use crate::thinknode_m5_graphics::GpsView;
use esp_idf_hal::{
    delay::{FreeRtos, TickType},
    gpio::{AnyIOPin, Input, Output, PinDriver},
    i2c::I2cDriver,
    peripheral::Peripheral,
    uart::{config::Config, UartDriver, UART1},
    units::Hertz,
};
// Al Cardputer ADV, la NVS per defecte és compartida amb el Launcher i les altres
// aplicacions: GuaitaMesh hi desa les seves dades en una partició NVS pròpia.
#[cfg(not(feature = "cardputer-adv"))]
use esp_idf_svc::nvs::EspDefaultNvs;
#[cfg(feature = "cardputer-adv")]
use esp_idf_svc::nvs::EspCustomNvs as EspDefaultNvs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PCA9557: u8 = 0x18;
const FIX_TIMEOUT: Duration = Duration::from_secs(30);
const BAUD_PROBE: Duration = Duration::from_secs(3);
/// A partir d'aquest interval d'actualització el GPS s'apaga entre lectures.
/// Per sota, el temps d'arrencada en fred (desenes de segons) no compensa.
pub const DUTY_MIN_SECS: u32 = 5 * 60;
/// Temps màxim per aconseguir posició en cada lectura intermitent.
const DUTY_SEARCH: Duration = Duration::from_secs(120);
/// Després de la primera posició, uns segons més perquè s'estabilitzi.
const DUTY_SETTLE: Duration = Duration::from_secs(10);
const MAX_UPDATE_SECS: u32 = 86_400;

struct Shared {
    nvs: Option<EspDefaultNvs>,
    enabled: bool,
    powered: bool,
    fix: Option<(Fix, Instant)>,
    satellites: u8,
    /// Interval d'actualització (0 = continu). Compartit per Meshtastic
    /// (`gps_update_interval`) i MeshCore (`gps_interval`).
    update_secs: u32,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { nvs: None, enabled: false, powered: false, fix: None, satellites: 0, update_secs: 0 });

fn duty_cycled(update_secs: u32) -> bool {
    update_secs >= DUTY_MIN_SECS
}

/// Quant temps es considera vàlida la darrera posició.
fn fix_timeout(update_secs: u32) -> Duration {
    if duty_cycled(update_secs) {
        Duration::from_secs(u64::from(update_secs)) + DUTY_SEARCH + DUTY_SETTLE
    } else {
        FIX_TIMEOUT
    }
}

/// Llegeix la revisió GNSS a l'IO7 del PCA9557: deu mostres, com a mínim tres
/// altes indiquen l'AG3352. Es desfà la inversió de polaritat del registre 2.
pub fn detect_ag3352(i2c: &mut I2cDriver<'_>) -> bool {
    let timeout = TickType::new_millis(100).ticks();
    let mut polarity = [0];
    let _ = i2c.write_read(PCA9557, &[0x02], &mut polarity, timeout);
    let mut high = 0;
    let mut raw = [0];
    for _ in 0..10 {
        if i2c.write_read(PCA9557, &[0x00], &mut raw, timeout).is_ok() && (raw[0] ^ polarity[0]) & 0x80 != 0 {
            high += 1;
        }
        FreeRtos::delay_ms(1);
    }
    let ag3352 = high >= 3;
    log!("GuaitaMesh 1.0 | GPS {} | IO7 alt {high}/10 | polaritat=0x{:02x}",
             if ag3352 { "AG3352 (M5 v2.0)" } else { "L76K (M5 v1.0)" }, polarity[0]);
    ag3352
}

pub fn init_settings(nvs: EspDefaultNvs) -> Result<(), Box<dyn std::error::Error>> {
    let enabled = nvs.get_u8("on-v1")? == Some(1);
    let update_secs = nvs.get_u32("upd-v1")?.unwrap_or(0).min(MAX_UPDATE_SECS);
    let mut shared = SHARED.lock().map_err(|_| "estat GPS inaccessible")?;
    shared.enabled = enabled;
    shared.update_secs = update_secs;
    shared.nvs = Some(nvs);
    Ok(())
}

/// Encén o apaga el GPS (apps i interruptor). Es desa a l'NVS.
pub fn set_enabled(on: bool) {
    if let Ok(mut shared) = SHARED.lock() {
        if shared.enabled != on {
            shared.enabled = on;
            if let Some(nvs) = shared.nvs.as_mut() {
                let _ = nvs.set_u8("on-v1", u8::from(on));
            }
            log!("GuaitaMesh 1.0 | GPS {}", if on { "activat" } else { "desactivat" });
        }
    }
}

/// Interval d'actualització en segons (0 = continu, màxim 24 h). Es desa a l'NVS.
pub fn set_update_secs(secs: u32) {
    let secs = secs.min(MAX_UPDATE_SECS);
    if let Ok(mut shared) = SHARED.lock() {
        if shared.update_secs != secs {
            shared.update_secs = secs;
            if let Some(nvs) = shared.nvs.as_mut() {
                let _ = nvs.set_u32("upd-v1", secs);
            }
            log!("GuaitaMesh 2.1 | GPS interval d'actualització {secs} s{}",
                 if duty_cycled(secs) { " (s'apaga entre lectures)" } else { " (continu)" });
        }
    }
}

pub fn update_secs() -> u32 {
    SHARED.lock().map_or(0, |shared| shared.update_secs)
}

pub fn enabled() -> bool {
    SHARED.lock().is_ok_and(|shared| shared.enabled)
}

/// Darrera posició vàlida (descartada després de 30 s sense fix).
pub fn fix() -> Option<Fix> {
    SHARED.lock().ok().and_then(|shared| {
        let timeout = fix_timeout(shared.update_secs);
        shared.fix.filter(|(_, at)| at.elapsed() < timeout).map(|(fix, _)| fix)
    })
}

pub fn view() -> GpsView {
    let Ok(shared) = SHARED.lock() else { return GpsView::Off };
    let recent = shared.fix.is_some_and(|(_, at)| at.elapsed() < fix_timeout(shared.update_secs));
    if !shared.enabled {
        GpsView::Off
    } else if recent {
        GpsView::Fix
    } else if !shared.powered {
        GpsView::Off
    } else if shared.fix.is_some_and(|(_, at)| at.elapsed() < FIX_TIMEOUT) {
        GpsView::Fix
    } else {
        GpsView::Searching
    }
}

pub struct Gps<'d> {
    uart: UartDriver<'d>,
    ag3352: bool,
    /// v2.0: rail de 0,8 V de l'AG3352 (GPIO10).
    core: Option<PinDriver<'d, AnyIOPin, Output>>,
    /// v1.0: STANDBY de l'L76K (alt = despert). v2.0: RTC_INT (repòs baix).
    /// Cap al Cardputer ADV: el GNSS del Cap no té cap línia de control.
    wake: Option<PinDriver<'d, AnyIOPin, Output>>,
    /// v1.0: REINIT (baix reinicia). v2.0: RESETB via Q16 (alt reinicia).
    _reset: Option<PinDriver<'d, AnyIOPin, Output>>,
    /// Interruptor físic del M5. El Cardputer no en té.
    switch: Option<PinDriver<'d, AnyIOPin, Input>>,
    nmea: Nmea,
    powered: bool,
    fast_baud: bool,
    probe_since: Instant,
    switch_seen: Option<bool>,
    last_clock: Option<Instant>,
    /// Mode intermitent: inici de la lectura en curs, o moment de la propera.
    duty: Duty,
}

#[derive(Clone, Copy)]
enum Duty {
    /// Encès fins a tenir posició (o esgotar `DUTY_SEARCH`).
    Reading { since: Instant, fix_at: Option<Instant> },
    /// Apagat fins a la propera lectura.
    Sleeping { until: Instant },
}

impl<'d> Gps<'d> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(uart: impl Peripheral<P = UART1> + 'd, ag3352: bool,
               gpio10: AnyIOPin, gpio11: AnyIOPin, gpio13: AnyIOPin, gpio18: AnyIOPin,
               gpio19: AnyIOPin, gpio20: AnyIOPin) -> Result<Self, Box<dyn std::error::Error>> {
        // TX cap al GNSS: 19 a v2.0, 20 a v1.0.
        let (tx, rx) = if ag3352 { (gpio19, gpio20) } else { (gpio20, gpio19) };
        let fast_baud = ag3352;
        let config = Config::new().baudrate(Hertz(if fast_baud { 115_200 } else { 9_600 }));
        let uart = UartDriver::new(uart, tx, rx, Option::<AnyIOPin>::None, Option::<AnyIOPin>::None, &config)?;
        let mut wake = PinDriver::output(gpio11)?;
        wake.set_low()?;
        let mut reset = PinDriver::output(gpio13)?;
        if ag3352 { reset.set_low()?; } else { reset.set_high()?; }
        let (core, switch) = if ag3352 {
            let mut core = PinDriver::output(gpio10)?;
            core.set_low()?;
            (Some(core), PinDriver::input(gpio18)?)
        } else {
            (None, PinDriver::input(gpio10)?) // v1.0: GPIO10 must stay an input.
        };
        Ok(Self {
            uart, ag3352, core, wake: Some(wake), _reset: Some(reset), switch: Some(switch), nmea: Nmea::new(),
            powered: false, fast_baud, probe_since: Instant::now(), switch_seen: None, last_clock: None,
            duty: Duty::Reading { since: Instant::now(), fix_at: None },
        })
    }

    /// GNSS ATGM336H del Cap LoRa868 del Cardputer ADV: només UART (115.200 baud,
    /// segons M5Stack), sense línies d'energia. «Apagat» vol dir que no se
    /// n'usen les dades: el mòdul continua alimentat i consumint.
    #[cfg(feature = "cardputer-adv")]
    pub fn new_uart_only(uart: impl Peripheral<P = UART1> + 'd, tx: AnyIOPin, rx: AnyIOPin)
                         -> Result<Self, Box<dyn std::error::Error>> {
        let config = Config::new().baudrate(Hertz(115_200));
        let uart = UartDriver::new(uart, tx, rx, Option::<AnyIOPin>::None, Option::<AnyIOPin>::None, &config)?;
        Ok(Self {
            uart, ag3352: false, core: None, wake: None, _reset: None, switch: None, nmea: Nmea::new(),
            powered: false, fast_baud: true, probe_since: Instant::now(), switch_seen: None, last_clock: None,
            duty: Duty::Reading { since: Instant::now(), fix_at: None },
        })
    }

    fn power(&mut self, on: bool) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(wake) = self.wake.as_mut() {
            if self.ag3352 {
                let core = self.core.as_mut().ok_or("rail GPS absent")?;
                wake.set_low()?;
                if on {
                    core.set_low()?;
                    FreeRtos::delay_ms(10);
                    core.set_high()?;
                    FreeRtos::delay_ms(100);
                    wake.set_high()?; // Rising edge leaves RTC mode.
                    FreeRtos::delay_ms(10);
                    wake.set_low()?;
                } else {
                    core.set_low()?;
                }
            } else if on {
                wake.set_high()?; // L76K awake.
            } else {
                wake.set_low()?; // L76K allowed to sleep.
            }
        }
        self.powered = on;
        self.nmea = Nmea::new();
        self.probe_since = Instant::now();
        if let Ok(mut shared) = SHARED.lock() {
            shared.powered = on;
            // En mode intermitent la darrera posició es conserva mentre dorm.
            if !duty_cycled(shared.update_secs) || !shared.enabled {
                shared.fix = None;
            }
            shared.satellites = 0;
        }
        log!("GuaitaMesh 1.0 | GPS {}", if on { "encès" } else { "apagat" });
        Ok(())
    }

    /// Crida-ho a cada volta del bucle principal.
    pub fn poll(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Physical switch: low turns the GPS off, a change to high turns it on
        // (GPS.cpp gpsSwitch). At boot only a low level counts as a change.
        if let Some(switch) = self.switch.as_ref() {
            let level = switch.is_high();
            match self.switch_seen {
                None => {
                    log!("GuaitaMesh 1.0 | interruptor GPS {}", if level { "alt" } else { "baix" });
                    if !level { set_enabled(false); }
                }
                Some(previous) if previous != level => set_enabled(level),
                _ => {}
            }
            self.switch_seen = Some(level);
        }

        let (enabled, update_secs) = SHARED.lock().map_or((false, 0), |shared| (shared.enabled, shared.update_secs));
        let now = Instant::now();
        let wanted = if !enabled {
            self.duty = Duty::Reading { since: now, fix_at: None };
            false
        } else if !duty_cycled(update_secs) {
            true
        } else {
            match self.duty {
                Duty::Sleeping { until } if now >= until => {
                    self.duty = Duty::Reading { since: now, fix_at: None };
                    true
                }
                Duty::Sleeping { .. } => false,
                Duty::Reading { since, fix_at } => {
                    let done = fix_at.is_some_and(|at| now.duration_since(at) >= DUTY_SETTLE);
                    if done || now.duration_since(since) >= DUTY_SEARCH {
                        let until = since + Duration::from_secs(u64::from(update_secs));
                        log!("GuaitaMesh 2.1 | GPS lectura {} en {} s; propera d'aquí a {} s",
                             if done { "feta" } else { "sense posició" }, now.duration_since(since).as_secs(),
                             until.saturating_duration_since(now).as_secs());
                        self.duty = Duty::Sleeping { until };
                        false
                    } else {
                        true
                    }
                }
            }
        };
        if wanted != self.powered {
            self.power(wanted)?;
        }
        if !self.powered {
            return Ok(());
        }
        let mut buffer = [0u8; 128];
        let mut updated = false;
        loop {
            let count = self.uart.read(&mut buffer, 0).unwrap_or(0);
            if count == 0 { break; }
            for byte in &buffer[..count] {
                updated |= self.nmea.push(*byte);
            }
        }
        if self.nmea.sentences == 0 && self.probe_since.elapsed() >= BAUD_PROBE {
            self.fast_baud = !self.fast_baud;
            let baud = if self.fast_baud { 115_200 } else { 9_600 };
            self.uart.change_baudrate(Hertz(baud))?;
            self.probe_since = Instant::now();
            log!("GuaitaMesh 1.0 | GPS sense NMEA | provant {baud} baud");
        }
        if updated {
            let first = self.last_clock.is_none();
            if let Ok(mut shared) = SHARED.lock() {
                shared.satellites = self.nmea.satellites;
                if let Some(fix) = self.nmea.fix {
                    if shared.fix.is_none() {
                        log!("GuaitaMesh 1.0 | GPS posició | satèl·lits={}", fix.satellites);
                    }
                    shared.fix = Some((fix, Instant::now()));
                    if let Duty::Reading { since, fix_at: None } = self.duty {
                        self.duty = Duty::Reading { since, fix_at: Some(Instant::now()) };
                    }
                }
            }
            if first {
                log!("GuaitaMesh 1.0 | GPS NMEA rebut | {} baud", if self.fast_baud { 115_200 } else { 9_600 });
            }
            if let Some(epoch) = self.nmea.epoch {
                if self.last_clock.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
                    crate::thinknode_m5_owner::set_epoch_gps(epoch);
                    crate::thinknode_m5_meshcore::set_clock(epoch);
                    self.last_clock = Some(Instant::now());
                }
            } else if first {
                self.last_clock = Some(Instant::now() - Duration::from_secs(60));
            }
        }
        Ok(())
    }
}
