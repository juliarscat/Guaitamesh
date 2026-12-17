//! GuaitaMesh 2.1 per al ThinkNode M5: Meshtastic o MeshCore amb les apps
//! oficials, bústia persistent i interfície E-Ink completa amb dos botons.
//!
//! Aquest és el programa de la fita `v2`. Les fites antigues (P0–P9) continuen
//! a `guaitamesh_p*.rs`.

#[path = "../logging.rs"]
#[macro_use]
mod logging;
#[path = "../crypto/mod.rs"]
#[allow(dead_code)]
mod crypto;
#[path = "../meshtastic/mod.rs"]
#[allow(dead_code)]
mod meshtastic;
#[path = "../rng.rs"]
#[allow(dead_code)]
mod rng;
#[path = "../sx1262.rs"]
#[allow(dead_code)]
mod sx1262;
#[path = "../record_store.rs"]
#[allow(dead_code)]
mod record_store;
#[path = "../mailbox.rs"]
#[allow(dead_code)]
mod mailbox;
#[path = "../battery.rs"]
#[allow(dead_code)]
mod battery;
#[path = "../clock.rs"]
#[allow(dead_code)]
mod clock;
#[path = "../gps_nmea.rs"]
mod gps_nmea;
#[path = "../serial_frames.rs"]
mod serial_frames;
#[path = "../rtc_pcf8563.rs"]
mod rtc_pcf8563;
mod thinknode_m5_rtc;
mod thinknode_m5_serial;
#[allow(dead_code)]
mod thinknode_m5_graphics;
mod thinknode_m5_store;
mod thinknode_m5_power;
mod thinknode_m5_buzzer;
mod thinknode_m5_meshcore;
mod thinknode_m5_owner;
mod thinknode_m5_mt;
mod thinknode_m5_airtime;
mod thinknode_m5_gps;
#[allow(dead_code)]
mod thinknode_m5_ui;
#[allow(dead_code)]
mod thinknode_m5_menu;
#[allow(dead_code)]
mod thinknode_m5_panel;

use esp_idf_hal::{
    delay::FreeRtos,
    gpio::{Gpio0, IOPin, InputPin, OutputPin, PinDriver, Pull},
    i2c::{I2cConfig, I2cDriver},
    peripherals::Peripherals,
    spi::{config::Config, SpiDeviceDriver, SpiDriverConfig},
    units::Hertz,
};
use esp_idf_svc::nvs::{EspDefaultNvs, EspDefaultNvsPartition};
use guaitamesh_meshcore_wire::Frame;
use mailbox::Network;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use sx1262::{RadioConfig, RadioError, Sx1262};
use thinknode_m5_graphics::FRAME_BYTES;
use thinknode_m5_menu::{Button, Press};
use thinknode_m5_panel::{enable_panel_supply, set_backlight, DiagnosticResult, Panel};
use thinknode_m5_ui::{Action, Ble, GpsInfo, Key, Light, Mode, Peer, Status, Ui};

/// Codi desat a l'NVS (`network`): 1 = MeshCore, 2 = Meshtastic (compatible amb P6–P9).
fn network_code(network: Network) -> u8 {
    network as u8
}

fn label(network: Network) -> &'static str {
    match network {
        Network::MeshCore => "MESHCORE",
        Network::Meshtastic => "MESHTASTIC",
    }
}

fn radio_config(network: Network) -> RadioConfig {
    let (frequency, spreading_factor, bandwidth, coding_rate, sync_word) = match network {
        Network::MeshCore => {
            let frequency = thinknode_m5_meshcore::frequency();
            let (sf, cr) = thinknode_m5_meshcore::modulation(frequency);
            (frequency, sf, 0x03, cr - 4, 0x12)
        }
        Network::Meshtastic if thinknode_m5_owner::profile() == meshtastic::phone_sync::Profile::SfNarrow =>
            (869_618_000, 7, 0x03, 1, 0x2b),
        Network::Meshtastic => (869_525_000, thinknode_m5_owner::profile().spreading_factor(), 0x05, 1, 0x2b),
    };
    RadioConfig {
        frequency,
        spreading_factor,
        bandwidth,
        coding_rate,
        sync_word,
        preamble_length: 16,
        crc_enabled: true,
        ..RadioConfig::default()
    }
}

fn tx_power(network: Network) -> i8 {
    let requested = match network {
        Network::Meshtastic => thinknode_m5_owner::lora().effective_dbm(),
        Network::MeshCore => thinknode_m5_meshcore::tx_power(),
    };
    // Marge mentre no es mesuri la potència radiada amb l'antena de la unitat.
    if radio_config(network).frequency == 869_618_000 { requested.min(14) } else { requested }
}

fn radio_label(network: Network) -> String {
    let config = radio_config(network);
    let mhz = config.frequency / 1000;
    format!("{},{:03} MHz · SF{} · {} kHz · CR4/{}", mhz / 1000, mhz % 1000,
            config.spreading_factor, thinknode_m5_airtime::bandwidth_hz(config.bandwidth) as f32 / 1000.0,
            config.coding_rate + 4)
}

fn radio_error(error: RadioError) -> Box<dyn std::error::Error> {
    format!("SX1262: {error:?}").into()
}

fn local_mac() -> DiagnosticResult<[u8; 6]> {
    let mut mac = [0u8; 6];
    // SAFETY: buffer de 6 bytes, la mida que escriu la funció.
    let status = unsafe { esp_idf_sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
    esp_idf_sys::EspError::convert(status)?;
    Ok(mac)
}

fn meshtastic_address(mac: [u8; 6]) -> DiagnosticResult<u32> {
    let address = u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
    if address < 4 || address == u32::MAX {
        return Err("adreça de node reservada".into());
    }
    Ok(address)
}

extern "C" {
    fn guaitamesh_ble_start(mode: u32, mesh_node: u32) -> i32;
    fn guaitamesh_ble_select(mode: u32);
    fn guaitamesh_ble_pairing_pin() -> u32;
    fn guaitamesh_ble_meshcore_ready() -> bool;
    fn guaitamesh_ble_meshcore_event(flags: u32);
    fn guaitamesh_ble_connected() -> bool;
    fn guaitamesh_ble_forget_bonds();
}

enum TxJob {
    Meshtastic(thinknode_m5_mt::Outgoing),
    MeshCore(thinknode_m5_meshcore::RadioFrame),
}

impl TxJob {
    fn frame(&self) -> &[u8] {
        match self {
            Self::Meshtastic(item) => &item.frame,
            Self::MeshCore(frame) => frame,
        }
    }
}

static BOOTS: AtomicU32 = AtomicU32::new(0);
static RESET_REASON: std::sync::Mutex<&'static str> = std::sync::Mutex::new("desconeguda");

/// Informe de diagnòstic per USB (`gm diag`). Sense claus ni cap altre secret.
/// Estalvi d'energia: escalat dinàmic de freqüència (DFS) entre 80 i 240 MHz.
/// Sense son lleuger: mantindria l'UART i el Bluetooth en risc. A l'ESP32-S3
/// l'APB es manté a 80 MHz en tot el rang, així que SPI, I2C, UART i LEDC no
/// canvien de rellotge. Retorna el codi d'error d'ESP-IDF (0 = correcte).
static ENERGY_SAVE: AtomicU8 = AtomicU8::new(0);

fn apply_energy(save: bool) -> i32 {
    let config = esp_idf_sys::esp_pm_config_t { max_freq_mhz: 240, min_freq_mhz: if save { 80 } else { 240 }, light_sleep_enable: false };
    // SAFETY: estructura vàlida durant la crida; ESP-IDF en fa una còpia.
    let status = unsafe { esp_idf_sys::esp_pm_configure((&config as *const esp_idf_sys::esp_pm_config_t).cast()) };
    if status == 0 { ENERGY_SAVE.store(u8::from(save), Ordering::Relaxed); }
    status
}

fn diagnostic_report(status: &Status, last_rx: Option<(i16, i8, Instant)>, stack_free: u32) {
    let (mt_queue, mt_waiting) = thinknode_m5_mt::queue_stats();
    let lines = [
        "=== GuaitaMesh · informe de diagnòstic ===".to_string(),
        format!("versió: {} | Meshtastic anunciat: {} | MeshCore companion: 10",
                status.version, meshtastic::phone_sync::FIRMWARE_VERSION),
        format!("xarxa activa: {} | ràdio: {} | potència: {} dBm",
                thinknode_m5_ui::network_name(status.network), status.radio, status.tx_dbm),
        format!("mode: {} | llum: {} | brunzidor: {}", status.mode.label(), status.light.label(), status.buzzer),
        format!("bluetooth: {:?} | usb: {}", status.ble, status.usb.unwrap_or("consola")),
        format!("arrencades: {} | temps en marxa: {} s | causa de l'últim reinici: {}",
                status.boots, status.uptime_s, RESET_REASON.lock().map(|reason| *reason).unwrap_or("?")),
        format!("memòria: interna {} B | PSRAM {} B | pila principal mínima {} B",
                status.heap_internal, status.psram, stack_free),
        // SAFETY: funció de la ROM sense efectes.
        format!("energia: {} | CPU ara: {} MHz", if ENERGY_SAVE.load(Ordering::Relaxed) == 1 { "estalvi (80–240 MHz)" } else { "màxima (240 MHz)" },
                unsafe { esp_idf_sys::ets_get_cpu_frequency() }),
        format!("cicle de treball: {} ms usats de {} ms (última hora)", status.duty_used_ms, status.duty_budget_ms),
        format!("cues: Meshtastic {} a emetre, {} esperant ACK | MeshCore {} a emetre",
                mt_queue, mt_waiting, thinknode_m5_meshcore::queue_len()),
        format!("trames rebudes (xarxa activa): {} | última: {}", status.rx_frames, match last_rx {
            Some((rssi, snr, at)) => format!("RSSI {rssi} dBm, SNR {snr} dB, fa {} s", at.elapsed().as_secs()),
            None => "cap".into(),
        }),
        format!("bústia: {} missatges, {} nous | emmagatzematge {} de {} KB",
                status.messages, status.unread, status.storage_kb.0, status.storage_kb.1),
        format!("nodes/contactes: {} | canals: {}", status.peers, status.channels.len()),
        format!("hora: {} | GPS: {:?}", thinknode_m5_ui::time_label(status),
                status.gps.view.map_or("?".into(), |view| format!("{view:?}"))),
        format!("bateria: {:?}", status.battery),
        "gos guardià: el de tasques d'ESP-IDF per defecte; recuperació amb espera creixent".into(),
        "=== fi de l'informe ===".into(),
    ];
    for line in lines {
        println!("{line}");
    }
}

/// Allibera els pins d'un bus I²C abans de fer servir el mateix controlador en
/// uns altres (PCA9557 a GPIO48/47, RTC a GPIO2/1): que no quedin connectats.
fn release_i2c_pins(pins: &[i32]) {
    for pin in pins {
        // SAFETY: reinicialitza un GPIO que ningú més fa servir en aquest moment.
        unsafe { esp_idf_sys::gpio_reset_pin(*pin) };
    }
}

/// Nodes (Meshtastic) o contactes (MeshCore) amb només les dades del protocol.
fn peers(network: Network) -> Vec<Peer> {
    match network {
        Network::Meshtastic => thinknode_m5_owner::nodes().into_iter().map(|node| Peer {
            id: node.node,
            name: if node.long.is_empty() { format!("!{:08x}", node.node) } else { node.long },
            short: if node.short.is_empty() { "Node".into() } else { node.short },
            last_heard: (node.last_heard != 0).then_some(node.last_heard),
            hops: node.hops,
            snr: (node.snr != 0).then_some(node.snr),
            favourite: node.favorite,
            kind: "Meshtastic".into(),
            can_direct: node.key_known && !node.key_conflict,
            security: if node.key_conflict {
                "CLAU DIFERENT anunciada".into()
            } else if node.key_known {
                "clau PKI coneguda".into()
            } else {
                "sense clau PKI".into()
            },
        }).collect(),
        Network::MeshCore => thinknode_m5_meshcore::contacts().into_iter().map(|contact| Peer {
            id: contact.prefix,
            short: contact.name.chars().take(14).collect(),
            name: contact.name,
            last_heard: (contact.last_advert > 1_600_000_000).then_some(contact.last_advert),
            hops: contact.hops,
            snr: None,
            favourite: false,
            kind: match contact.kind { 1 => "Xat", 2 => "Repetidor", 3 => "Sala", 4 => "Sensor", _ => "Desconegut" }.into(),
            can_direct: contact.kind == 1,
            security: "clau Ed25519 de l'anunci signat".into(),
        }).collect(),
    }
}

/// Dades reals per a la pantalla.
#[allow(clippy::too_many_arguments)]
fn status(active: Network, ble_ready: bool, pin: u32, battery: battery::Battery, duty_used_ms: u32,
          rx_frames: u32, buzzer: bool, mode: Mode, usb: Option<&'static str>, light: Light) -> Status {
    let counts = thinknode_m5_store::counts(active);
    let fix = thinknode_m5_gps::fix();
    let epoch = thinknode_m5_owner::epoch();
    // SAFETY: consultes de només lectura d'ESP-IDF i de l'estat atòmic del C de NimBLE.
    let (connected, internal, psram) = unsafe {
        (guaitamesh_ble_connected(),
         esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) as u32,
         esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_SPIRAM) as u32)
    };
    Status {
        network: active,
        ble: if !ble_ready { Ble::Off } else if connected { Ble::Connected } else { Ble::Waiting },
        pin,
        battery,
        gps: GpsInfo {
            enabled: thinknode_m5_gps::enabled(),
            view: Some(thinknode_m5_gps::view()),
            position: fix.map(|fix| (fix.lat_e7, fix.lon_e7, fix.altitude_m, fix.satellites)),
            update_secs: thinknode_m5_gps::update_secs(),
            smart_m: { let settings = thinknode_m5_owner::position_settings(); settings.smart.then(|| settings.smart_distance()) },
        },
        time: (epoch != 0).then(|| (epoch, thinknode_m5_owner::clock_source())),
        unread: counts.unread,
        messages: counts.total,
        peers: match active {
            Network::Meshtastic => thinknode_m5_owner::node_count(),
            Network::MeshCore => thinknode_m5_meshcore::contact_count(),
        },
        radio: radio_label(active),
        tx_dbm: tx_power(active),
        duty_used_ms,
        duty_budget_ms: thinknode_m5_airtime::budget_ms(),
        channels: match active {
            Network::Meshtastic => thinknode_m5_owner::channel_names(),
            Network::MeshCore => thinknode_m5_meshcore::channel_names(),
        },
        version: env!("CARGO_PKG_VERSION"),
        uptime_s: thinknode_m5_power::uptime_secs(),
        boots: BOOTS.load(Ordering::Relaxed),
        heap_internal: internal,
        psram,
        storage_kb: thinknode_m5_store::storage_kb(),
        rx_frames,
        fingerprint: thinknode_m5_owner::pki_fingerprint(),
        buzzer,
        mode,
        usb,
        light,
    }
}

fn run() -> DiagnosticResult {
    let nvs_partition = EspDefaultNvsPartition::take_with(false)?;
    let meshcore_nvs = EspDefaultNvs::new(nvs_partition.clone(), "gm-meshcore", true)?;
    thinknode_m5_owner::init(EspDefaultNvs::new(nvs_partition.clone(), "gm-meshtastic", true)?)?;
    thinknode_m5_gps::init_settings(EspDefaultNvs::new(nvs_partition.clone(), "gm-gps", true)?)?;
    *RECOVERY.lock().map_err(|_| "estat de recuperació inaccessible")? =
        Some(EspDefaultNvs::new(nvs_partition.clone(), "guaitamesh", true)?);
    let nvs = EspDefaultNvs::new(nvs_partition, "guaitamesh", true)?;
    report_boot(&nvs);
    let fails = FAILS.load(Ordering::Relaxed);
    if fails > 5 {
        // Panics o gossos guardians seguits (reinicien a l'instant, sense passar per
        // `recover`): s'espera abans de tornar-ho a provar per no quedar en un
        // bucle ràpid de reinicis. El comptador torna a 0 després de 2 minuts estable.
        let wait_s = if fails > 10 { 120 } else { 30 };
        log!("GuaitaMesh 2.1 | {fails} arrencades fallides seguides: espera de {wait_s} s abans de continuar");
        FreeRtos::delay_ms(wait_s * 1000);
    }
    thinknode_m5_power::init();
    thinknode_m5_store::init();
    let mut active = match nvs.get_u8("network")? {
        Some(2) => Network::Meshtastic,
        _ => Network::MeshCore,
    };
    let mut buzzer_on = nvs.get_u8("buzzer-v1")? != Some(0);
    let mut mode = Mode::from_u8(nvs.get_u8("mode-v1")?.unwrap_or(0));
    {
        let save = nvs.get_u8("energy-v1")?.unwrap_or(1) == 1;
        let status = apply_energy(save);
        log!("GuaitaMesh 2.1 | energia: {} | esp_pm_configure={status}", if save { "estalvi (DFS 80–240 MHz)" } else { "màxima" });
    }
    log!("GuaitaMesh 2.1 | mode {}", mode.label());

    let p = Peripherals::take()?;
    let mut upper = PinDriver::input(p.pins.gpio14)?;
    let mut lower = PinDriver::input(p.pins.gpio21)?;
    upper.set_pull(Pull::Up)?;
    lower.set_pull(Pull::Up)?;

    // Un sol controlador I²C (cada controlador ocupa una interrupció i el nucli 0
    // ja no en té de lliures: un segon bus fa fallar el LEDC del brunzidor).
    // Primer el PCA9557 (GPIO48/47), que només s'usa en arrencar, i després
    // el mateix I2C0 passa a l'RTC PCF8563 (GPIO2 SDA, GPIO1 SCL).
    let mut i2c0 = p.i2c0;
    let (mut pca_sda, mut pca_scl, mut rtc_sda, mut rtc_scl) = (p.pins.gpio48, p.pins.gpio47, p.pins.gpio2, p.pins.gpio1);
    let i2c_config = I2cConfig::new().baudrate(Hertz(100_000));
    let mut light = Light::from_u8(nvs.get_u8("light-v1")?.unwrap_or(1));
    let mut light_on = light == Light::Always;
    let gps_ag3352 = {
        let mut i2c = I2cDriver::new(&mut i2c0, &mut pca_sda, &mut pca_scl, &i2c_config)?;
        enable_panel_supply(&mut i2c)?;
        if let Err(error) = set_backlight(&mut i2c, light_on) {
            log!("GuaitaMesh 2.1 | llum de pantalla: error {error}");
        }
        thinknode_m5_gps::detect_ag3352(&mut i2c)
    };
    release_i2c_pins(&[48, 47]);
    let (mut rtc, rtc_epoch) = {
        let mut i2c = I2cDriver::new(&mut i2c0, &mut rtc_sda, &mut rtc_scl, &i2c_config)?;
        thinknode_m5_rtc::Rtc::read(&mut i2c)
    };
    release_i2c_pins(&[2, 1]);
    if let Some(epoch) = rtc_epoch {
        thinknode_m5_owner::set_epoch_rtc(epoch);
    }
    let mut panel = Panel::new(
        p.spi2, p.pins.gpio38, p.pins.gpio45, p.pins.gpio39,
        p.pins.gpio40.downgrade_output(), p.pins.gpio41.downgrade_output(),
        p.pins.gpio42.downgrade_input(),
    )?;

    let mut power = PinDriver::output(p.pins.gpio46)?;
    power.set_high()?;
    FreeRtos::delay_ms(30);
    let spi = SpiDeviceDriver::new_single(
        p.spi3, p.pins.gpio16, p.pins.gpio15, Some(p.pins.gpio7), Option::<Gpio0>::None,
        &SpiDriverConfig::new(), &Config::new().baudrate(Hertz(2_000_000)),
    )?;
    let mut nss = PinDriver::output(p.pins.gpio17)?;
    nss.set_high()?;
    let mut reset = PinDriver::output(p.pins.gpio6)?;
    reset.set_high()?;
    let busy = PinDriver::input(p.pins.gpio5)?;
    let mut dio1 = PinDriver::input(p.pins.gpio4)?;
    dio1.set_pull(Pull::Down)?;
    let mut radio = Sx1262::new(spi, nss, reset, busy, dio1);

    // Reset cancels hardware RX and discards buffered data before the next profile.
    let activate_rx = |radio: &mut Sx1262<_, _, _, _, _>, network: Network| {
        radio.init_m5_eu_rx(&radio_config(network))?;
        radio.clear_irq(0x03ff)?;
        radio.start_rx(0)?;
        let (mode, _) = radio.get_status()?;
        if mode == 5 { Ok(()) } else { Err(RadioError::InvalidConfig) }
    };


    let app_mac = local_mac()?;
    let mesh_node = meshtastic_address(app_mac)?;
    let ble_ready = {
        thinknode_m5_mt::init(mesh_node, app_mac[5]);
        // SAFETY: inicia NimBLE una sola vegada; el C copia els paràmetres.
        let status = unsafe { guaitamesh_ble_start(network_code(active).into(), mesh_node) };
        if status != 0 {
            log!("GuaitaMesh 2.1 | BLE error inici={status}");
        } else {
            thinknode_m5_meshcore::init(meshcore_nvs)?;
        }
        // Amb el Bluetooth actiu, esp_fill_random és un generador de maquinari.
        thinknode_m5_owner::ensure_identity();
        if let Some(epoch) = rtc_epoch {
            thinknode_m5_meshcore::set_clock(epoch);
        }
        status == 0
    };
    activate_rx(&mut radio, active).map_err(radio_error)?;
    log!("GuaitaMesh 2.1 | arrencada | RX {}", label(active));

    let mut serial = thinknode_m5_serial::SerialApi::new();
    let mut duty = Box::new(thinknode_m5_airtime::DutyCycle::new());
    let mut duty_saved = {
        // Recuperació conservadora del temps a l'aire de l'última hora.
        let restored = nvs.get_u32("duty-v1")?.unwrap_or(0);
        duty.restore(restored, Instant::now());
        log!("GuaitaMesh 2.1 | cicle de treball recuperat | {restored} ms usats de {} ms",
                 thinknode_m5_airtime::budget_ms());
        (duty.used_ms(), Instant::now())
    };
    let mut stack_reported = false;
    let mut last_rx: Option<(i16, i8, Instant)> = None;
    // Prova de canvis de xarxa: (pendents, fets, fallades, memòria interna inicial, últim canvi).
    let mut switch_test: Option<(u32, u32, u32, u32, Instant)> = None;
    let mut clock_synced = Instant::now();
    let mut announced_revision = thinknode_m5_owner::revision();
    let mut counts = [0u32; 2];
    let mut frame = vec![0xff; FRAME_BYTES];
    let mut previous = vec![0xff; FRAME_BYTES];
    let mut buttons = [Button::new(), Button::new()];
    let mut ui = Ui::new();
    let mut first_render = true;
    let mut dirty = true;
    let mut last_render = Instant::now();
    let mut last_input = Instant::now();
    let mut both_since: Option<Instant> = None;
    let mut both_handled = false;
    let mut last_pin = 0u32;
    let mut inbox_counts = (usize::MAX, usize::MAX);
    let mut partials = 0;
    let mut refreshing: Option<(Instant, Duration)> = None;
    let clock = Instant::now();
    let mut boot_confirmed = false;

    let mut gps = thinknode_m5_gps::Gps::new(
        p.uart1, gps_ag3352,
        p.pins.gpio10.downgrade(), p.pins.gpio11.downgrade(), p.pins.gpio13.downgrade(),
        p.pins.gpio18.downgrade(), p.pins.gpio19.downgrade(), p.pins.gpio20.downgrade(),
    )?;
    let mut buzzer = {
        use esp_idf_hal::ledc::{config::TimerConfig, LedcDriver, LedcTimerDriver};
        let timer = LedcTimerDriver::new(p.ledc.timer0, &TimerConfig::new().frequency(Hertz(2_400)))?;
        let pwm = LedcDriver::new(p.ledc.channel0, timer, p.pins.gpio9)?;
        thinknode_m5_buzzer::Buzzer::new(pwm)?
    };
    let battery_adc = esp_idf_hal::adc::oneshot::AdcDriver::new(p.adc1)?;
    let mut battery_channel = {
        use esp_idf_hal::adc::{attenuation::DB_11, oneshot::{config::{AdcChannelConfig, Calibration}, AdcChannelDriver}};
        let config = AdcChannelConfig { attenuation: DB_11, calibration: Calibration::Curve, ..AdcChannelConfig::new() };
        AdcChannelDriver::new(&battery_adc, p.pins.gpio8, &config)?
    };
    let external_power = PinDriver::input(p.pins.gpio12)?;
    let mut battery_filter = battery::Filter::new();
    let mut battery_state = battery::Battery::Unknown;
    let mut battery_sampled: Option<Instant> = None;
    let mut battery_was_external = None;
    let mut battery_warned = false;
    let mut audible = [
        meshtastic::packet::PacketCache::new(),
        meshtastic::packet::PacketCache::new(),
    ];

    loop {
        if !stack_reported {
            stack_reported = true;
            // SAFETY: consultes de només lectura de FreeRTOS i del gestor de memòria.
            let free = unsafe { esp_idf_sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
            log!("GuaitaMesh 2.1 | pila principal lliure mínima={free} bytes | interna={} | PSRAM={}",
                     unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) },
                     unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_SPIRAM) });
        }
        let expected = radio_config(active);
        if radio.config.frequency != expected.frequency
            || radio.config.spreading_factor != expected.spreading_factor
            || radio.config.bandwidth != expected.bandwidth
            || radio.config.coding_rate != expected.coding_rate {
            buzzer.stop()?;
            thinknode_m5_mt::clear_tx();
            thinknode_m5_meshcore::clear_tx();
            activate_rx(&mut radio, active).map_err(radio_error)?;
            log!("GuaitaMesh 2.1 | perfil {} actiu | {}", label(active), radio_label(active));
            dirty = true;
        }
        thinknode_m5_store::flush();
        thinknode_m5_mt::deliver_mailbox();
        thinknode_m5_meshcore::announce_backlog();
        let was_serial = serial.active();
        serial.poll(active, mesh_node);
        if serial.active() != was_serial { dirty = true; }
        if let Some(save) = serial.take_energy() {
            let status = apply_energy(save);
            if status == 0 { let _ = nvs.set_u8("energy-v1", u8::from(save)); }
            println!("GuaitaMesh 2.1 | energia: {} | esp_pm_configure={status}", if save { "estalvi" } else { "màxima" });
        }
        if let Some(count) = serial.take_switch_test() {
            // SAFETY: consulta de només lectura del gestor de memòria.
            let heap = unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) } as u32;
            println!("GuaitaMesh 2.1 | prova: {count} canvis de xarxa (cada 3 s) | memòria interna inicial {heap} B");
            switch_test = Some((count, 0, 0, heap, Instant::now()));
        }
        if let Some((remaining, done, failures, heap_start, last)) = switch_test {
            if last.elapsed() >= Duration::from_secs(3) {
                let next = match active { Network::MeshCore => Network::Meshtastic, Network::Meshtastic => Network::MeshCore };
                let transition = activate_rx(&mut radio, next)
                    .map_err(radio_error)
                    .and_then(|_| Ok(nvs.set_u8("network", network_code(next))?));
                let failed = match transition {
                    Ok(()) => {
                        active = next;
                        thinknode_m5_mt::clear_tx();
                        thinknode_m5_meshcore::clear_tx();
                        if ble_ready {
                            // SAFETY: només encua un esdeveniment al fil de NimBLE.
                            unsafe { guaitamesh_ble_select(network_code(active).into()) };
                        }
                        0
                    }
                    Err(error) => {
                        println!("GuaitaMesh 2.1 | prova: canvi {} fallit: {error}", done + 1);
                        activate_rx(&mut radio, active).map_err(radio_error)?;
                        1
                    }
                };
                dirty = true;
                // SAFETY: consulta de només lectura del gestor de memòria.
                let heap = unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) } as u32;
                if remaining <= 1 {
                    println!("GuaitaMesh 2.1 | prova acabada: {} canvis, {} fallades | memòria interna {heap_start} → {heap} B ({:+} B) | xarxa final {}",
                             done + 1, failures + failed, i64::from(heap) - i64::from(heap_start), label(active));
                    switch_test = None;
                } else {
                    if (done + 1) % 10 == 0 {
                        println!("GuaitaMesh 2.1 | prova: {} canvis | memòria interna {heap} B", done + 1);
                    }
                    switch_test = Some((remaining - 1, done + 1, failures + failed, heap_start, Instant::now()));
                }
            }
        }
        if serial.take_report() {
            let snapshot = status(active, ble_ready, last_pin, battery_state, duty.used_ms(), counts[active as usize - 1],
                                  buzzer_on, mode, None, light);
            // SAFETY: consulta de només lectura de FreeRTOS.
            let stack = unsafe { esp_idf_sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
            diagnostic_report(&snapshot, last_rx, stack);
        }
        if let Err(error) = gps.poll() {
            log!("GuaitaMesh 2.1 | GPS error: {error}");
        }
        let now_ms = clock.elapsed().as_millis() as u64;
        if !boot_confirmed && now_ms >= 120_000 {
            // Dos minuts sense errors: l'arrencada és bona.
            boot_confirmed = true;
            let _ = nvs.set_u8("fails-v1", 0);
        }
        if battery_sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
            battery_sampled = Some(Instant::now());
            let external = external_power.is_high();
            if battery_was_external != Some(external) {
                battery_filter.reset();
                battery_was_external = Some(external);
            }
            let mut total = 0u32;
            let mut samples = 0u32;
            for _ in 0..4 {
                if let Ok(mv) = battery_adc.read(&mut battery_channel) {
                    total += u32::from(mv);
                    samples += 1;
                }
            }
            let reading = (samples > 0).then(|| battery_filter.push((total / samples) as u16));
            let state = battery::classify(reading, external);
            if state.label() != battery_state.label() {
                log!("GuaitaMesh 2.1 | bateria {} | {} mV", state.label(), state.millivolts().unwrap_or(0));
            }
            if state.low() && !battery_warned {
                battery_warned = true;
                log!("GuaitaMesh 2.1 | bateria baixa");
            } else if !state.low() {
                battery_warned = false;
            }
            battery_state = state;
            thinknode_m5_power::set_battery(state);
        }
        thinknode_m5_power::set_airtime_ms(duty.used_at(Instant::now()));
        if clock_synced.elapsed() >= Duration::from_secs(60) {
            // Hora comuna: l'hora real (GPS, app o RTC) també governa MeshCore i es desa a l'RTC.
            clock_synced = Instant::now();
            let epoch = thinknode_m5_owner::epoch();
            if epoch != 0 {
                thinknode_m5_meshcore::set_clock(epoch);
                let source = thinknode_m5_owner::clock_source();
                if rtc.wants_write(source) {
                    if let Ok(mut i2c) = I2cDriver::new(&mut i2c0, &mut rtc_sda, &mut rtc_scl, &i2c_config) {
                        rtc.write(&mut i2c, epoch, source);
                    }
                    release_i2c_pins(&[2, 1]);
                }
            }
        }
        // Llum de pantalla: temporal (15 s després de cada botó), sempre o apagada.
        let wanted = match light {
            Light::Off => false,
            Light::Always => true,
            Light::Temporary => last_input.elapsed() < Duration::from_secs(15) && !first_render,
        };
        if wanted != light_on {
            light_on = wanted;
            match I2cDriver::new(&mut i2c0, &mut pca_sda, &mut pca_scl, &i2c_config) {
                Ok(mut i2c) => if let Err(error) = set_backlight(&mut i2c, wanted) {
                    log!("GuaitaMesh 2.1 | llum de pantalla: error {error}");
                },
                Err(error) => log!("GuaitaMesh 2.1 | llum de pantalla: bus I²C {error}"),
            }
            release_i2c_pins(&[48, 47]);
        }
        if duty_saved.1.elapsed() >= Duration::from_secs(60) {
            let used = duty.used_at(Instant::now());
            if used != duty_saved.0 && nvs.set_u32("duty-v1", used).is_ok() {
                duty_saved.0 = used;
            }
            duty_saved.1 = Instant::now();
        }
        buzzer.tick(Instant::now())?;
        // SAFETY: lectura atòmica del PIN que publica el C de NimBLE.
        let pin = unsafe { guaitamesh_ble_pairing_pin() };
        if pin != last_pin {
            last_pin = pin;
            dirty = true;
        }

        // Botons: ▲ = superior (GPIO14), ▼ = inferior (GPIO21).
        let down = [upper.is_low(), lower.is_low()];
        if down == [true, true] {
            if both_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) && !both_handled {
                both_handled = true;
                ui.toggle_lock();
                log!("GuaitaMesh 2.1 | botons {}", if ui.locked { "bloquejats" } else { "desbloquejats" });
                dirty = true;
            }
        } else if down == [false, false] {
            both_since = None;
            both_handled = false;
        }
        let mut keys = Vec::new();
        for (index, pressed) in down.into_iter().enumerate() {
            let event = buttons[index].sample(pressed, now_ms);
            if both_since.is_some() || pin != 0 { continue; }
            match (index, event) {
                (0, Some(Press::Short)) => keys.push(Key::UpShort),
                (0, Some(Press::Long)) => keys.push(Key::UpLong),
                (1, Some(Press::Short)) => keys.push(Key::DownShort),
                (1, Some(Press::Long)) => keys.push(Key::DownLong),
                _ => {}
            }
        }
        for key in keys {
            last_input = Instant::now();
            dirty = true;
            let snapshot = status(active, ble_ready, pin, battery_state, duty.used_ms(), counts[active as usize - 1], buzzer_on, mode,
                                  serial.active().then_some(thinknode_m5_ui::network_name(active)), light);
            let action = ui.handle(key, &snapshot);
            match action {
                Action::LoadPeers => ui.set_peers(peers(active)),
                Action::SetLight(next) => {
                    light = next;
                    let _ = nvs.set_u8("light-v1", next as u8);
                    ui.notify(&format!("Llum: {}", next.label()), now_ms + 3000);
                }
                Action::SetMode(next) => {
                    mode = next;
                    let _ = nvs.set_u8("mode-v1", next as u8);
                    log!("GuaitaMesh 2.1 | mode {}", mode.label());
                    ui.notify(&format!("Mode: {}", mode.label()), now_ms + 3000);
                }
                Action::SendDirect { network, peer, text } => {
                    let queued = network == active && mode.transmits() && match network {
                        Network::Meshtastic => thinknode_m5_mt::send_direct_text(peer, &text).is_ok(),
                        Network::MeshCore => thinknode_m5_meshcore::send_direct_text(peer, &text),
                    };
                    log!("GuaitaMesh 2.1 | directe ràpid {} | !{peer:08x}", if queued { "a la cua" } else { "rebutjat" });
                    ui.notify(if queued { "Directe a la cua" } else { "No s'ha pogut enviar" }, now_ms + 3000);
                }
                Action::None => {}
                Action::LoadInbox => {
                    ui.set_inbox(thinknode_m5_store::recent(active, 50));
                    inbox_counts = (snapshot.messages, snapshot.unread);
                }
                Action::MarkRead(key) => thinknode_m5_store::mark_read(key),
                Action::AddCommunityChannel(index) => {
                    let saved = active == Network::Meshtastic && thinknode_m5_owner::add_community_channel(index);
                    ui.notify(if saved { "Canal disponible" } else { "Canal no disponible" }, now_ms + 3000);
                }
                Action::SaveChannel { network, index, name, hex } => {
                    // Clau manual (nibles hex) o aleatòria de 16 bytes.
                    let key: Vec<u8> = match &hex {
                        Some(h) => (0..h.len() / 2)
                            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap_or(0)).collect(),
                        None => (0..4).flat_map(|_| crate::rng::random_u32().to_le_bytes()).take(16).collect(),
                    };
                    let shown: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
                    let ok = match network {
                        Network::Meshtastic => thinknode_m5_owner::set_channel(index, &name, &key),
                        Network::MeshCore => match <[u8; 16]>::try_from(key.as_slice()) {
                            Ok(clau) => thinknode_m5_meshcore::set_channel(index, &name, &clau),
                            Err(_) => false,
                        },
                    };
                    if ok {
                        log!("GuaitaMesh 2.1 | canal {} de {}: «{}» desat (clau {})", index, label(network), name, shown);
                        ui.show_channel_key(index, &shown);
                    } else {
                        log!("GuaitaMesh 2.1 | el canal {} de {}: «{}» no s'ha pogut desar", index, label(network), name);
                        ui.notify("Canal no desat", now_ms + 3000);
                    }
                }
                Action::Advert => {
                    let queued = active == Network::MeshCore && mode.transmits()
                        && thinknode_m5_meshcore::send_local_advert();
                    ui.notify(if queued { "Anunci a la cua" } else { "Anunci no disponible" }, now_ms + 3000);
                }
                Action::SetRadioProfile(3) => {
                    ui.notify("Edita des de l'app activa", now_ms + 3000);
                }
                Action::SwitchNetwork(_) | Action::SetRadioProfile(_) => {
                    use meshtastic::phone_sync::Profile;
                    let next = match action {
                        Action::SwitchNetwork(next) => next,
                        Action::SetRadioProfile(0) if thinknode_m5_meshcore::use_community_profile() => Network::MeshCore,
                        Action::SetRadioProfile(1) if thinknode_m5_owner::use_profile(Profile::SfNarrow) => Network::Meshtastic,
                        Action::SetRadioProfile(2) if thinknode_m5_owner::use_profile(Profile::LongFast) => Network::Meshtastic,
                        _ => {
                            ui.notify("No s'ha pogut desar", now_ms + 3000);
                            continue;
                        }
                    };
                    buzzer.stop()?;
                    let transition = activate_rx(&mut radio, next)
                        .map_err(radio_error)
                        .and_then(|_| Ok(nvs.set_u8("network", network_code(next))?));
                    match transition {
                        Ok(()) => {
                            active = next;
                            thinknode_m5_mt::clear_tx();
                            thinknode_m5_meshcore::clear_tx();
                            if ble_ready {
                                // SAFETY: només encua un esdeveniment al fil de NimBLE.
                                unsafe { guaitamesh_ble_select(network_code(active).into()) };
                            }
                            log!("GuaitaMesh 2.1 | canvi confirmat | RX {}", label(active));
                            ui.notify(&format!("Ara: {}", thinknode_m5_ui::network_name(active)), now_ms + 3000);
                        }
                        Err(error) => {
                            log!("GuaitaMesh 2.1 | canvi fallit: {error}");
                            activate_rx(&mut radio, active).map_err(radio_error)?;
                            ui.notify("No s'ha pogut canviar", now_ms + 4000);
                        }
                    }
                }
                Action::SendQuick { network, channel, text } => {
                    let queued = network == active && mode.transmits() && match network {
                        Network::Meshtastic => thinknode_m5_mt::send_channel_text(channel, &text).is_ok(),
                        Network::MeshCore => thinknode_m5_meshcore::send_channel_text(channel, &text),
                    };
                    log!("GuaitaMesh 2.1 | missatge ràpid {} | canal {channel}", if queued { "a la cua" } else { "rebutjat" });
                    ui.notify(if queued { "Missatge a la cua" } else { "No s'ha pogut enviar" }, now_ms + 3000);
                }
                Action::SetGps(on) => thinknode_m5_gps::set_enabled(on),
                Action::ForgetBonds => {
                    if ble_ready {
                        // SAFETY: només encua un esdeveniment al fil de NimBLE.
                        unsafe { guaitamesh_ble_forget_bonds() };
                    }
                    ui.notify("Vincles esborrats", now_ms + 3000);
                }
                Action::ClearInbox(network) => {
                    let text = match thinknode_m5_store::purge(network, true) {
                        Some(count) => format!("{count} missatges esborrats"),
                        None => "No s'ha pogut esborrar".to_string(),
                    };
                    ui.notify(&text, now_ms + 3000);
                    dirty = true;
                }
                Action::SetBuzzer(on) => {
                    buzzer_on = on;
                    let _ = nvs.set_u8("buzzer-v1", u8::from(on));
                }
            }
        }
        if !ui.is_home() && last_input.elapsed() >= Duration::from_secs(90) {
            ui.home();
            dirty = true;
        }

        if thinknode_m5_owner::reboot_due() || thinknode_m5_meshcore::reboot_due() {
            log!("GuaitaMesh 2.1 | reinici demanat per l’app");
            FreeRtos::delay_ms(200);
            // SAFETY: reinici controlat; l'estat persistent ja és a l'NVS.
            unsafe { esp_idf_sys::esp_restart() };
        }
        let revision = thinknode_m5_owner::revision();
        if revision != announced_revision {
            announced_revision = revision;
            thinknode_m5_mt::announce_soon();
        }
        let job = match active {
            Network::Meshtastic => thinknode_m5_mt::take_tx().map(TxJob::Meshtastic),
            Network::MeshCore => thinknode_m5_meshcore::take_tx().map(TxJob::MeshCore),
        };
        if let Some(job) = job {
            let config = radio_config(active);
            let power = tx_power(active);
            let frame = job.frame();
            if !mode.transmits() {
                // Mode només recepció: no s'emet res, tampoc ACK ni anuncis.
                match job {
                    TxJob::Meshtastic(item) => thinknode_m5_mt::tx_done(item, 4),
                    TxJob::MeshCore(_) => thinknode_m5_meshcore::tx_done(false),
                }
                continue;
            }
            let airtime = thinknode_m5_airtime::airtime_ms(
                config.spreading_factor, thinknode_m5_airtime::bandwidth_hz(config.bandwidth),
                config.coding_rate, config.preamble_length, frame.len());
            let error = if !duty.try_reserve(airtime, Instant::now()) {
                log!("GuaitaMesh 2.1 | TX ajornat pel cicle de treball del 10 % | {} ms usats", duty.used_ms());
                9 // DUTY_CYCLE_LIMIT.
            } else {
                // Es desa abans d'emetre: una apagada durant la TX no perd el temps.
                let used = duty.used_ms();
                if nvs.set_u32("duty-v1", used).is_ok() {
                    duty_saved = (used, Instant::now());
                }
                buzzer.stop()?;
                let sent = radio.init_m5_eu_rx(&config).and_then(|_| radio.send_frame(frame, power));
                activate_rx(&mut radio, active).map_err(radio_error)?;
                match sent {
                    Ok(()) => {
                        log!("GuaitaMesh 2.1 | TX_DONE {} | bytes={} | {} dBm | {} ms",
                                 label(active), frame.len(), power, airtime);
                        0
                    }
                    Err(error) => {
                        log!("GuaitaMesh 2.1 | TX {} fallit: {error:?}", label(active));
                        32
                    }
                }
            };
            match job {
                TxJob::Meshtastic(item) => thinknode_m5_mt::tx_done(item, error),
                TxJob::MeshCore(_) => thinknode_m5_meshcore::tx_done(error == 0),
            }
            dirty = true;
        }

        match radio.check_rx() {
            Ok(Some((data, rssi, snr))) => {
                last_rx = Some((rssi, snr, Instant::now()));
                let mut audible_id = None;
                let recognized = match active {
                    Network::MeshCore => Frame::parse(&data).is_ok_and(|frame| {
                        let path = if frame.route == 1 { frame.path.len().min(255) as u8 } else { 0xff };
                        if let Some(received) = thinknode_m5_meshcore::receive(frame, snr, path) {
                            audible_id = received.audible;
                            // SAFETY: lectura atòmica i encuament d'un esdeveniment al fil de NimBLE.
                            if received.push && ble_ready && unsafe { guaitamesh_ble_meshcore_ready() } {
                                unsafe { guaitamesh_ble_meshcore_event(8) };
                            }
                        }
                        frame.verify_advert().is_ok_and(|advert| advert.is_some())
                    }),
                    Network::Meshtastic => {
                        let outcome = thinknode_m5_mt::on_rx(&data, rssi, snr);
                        audible_id = outcome.audible;
                        outcome.recognized
                    }
                };
                if let Some((origin, id)) = audible_id {
                    let cache = &mut audible[active as usize - 1];
                    let seconds = (now_ms / 1000) as u32;
                    cache.clear_old(seconds, 120);
                    if !cache.check_and_add(origin, id, seconds) && buzzer_on && mode.sounds() && buzzer.notify(Instant::now())? {
                        log!("GuaitaMesh 2.1 | avís sonor {}", label(active));
                    }
                    dirty = true;
                }
                if recognized {
                    let count = &mut counts[active as usize - 1];
                    *count = count.saturating_add(1);
                    log!("GuaitaMesh 2.1 | trama {} reconeguda | total={count}", label(active));
                }
            }
            Ok(None) | Err(RadioError::CrcError | RadioError::RxTimeout) => {}
            Err(error) => return Err(radio_error(error)),
        }

        if let Some((started, minimum)) = refreshing {
            let elapsed = started.elapsed();
            if elapsed >= minimum && !panel.busy() {
                refreshing = None;
            } else if elapsed >= Duration::from_secs(8) {
                return Err("temps d'espera del refresc exhaurit".into());
            }
        }
        // Es redibuixa per un canvi o cada 2 s (hora, bateria, comptadors). Només
        // es refresca el panell si la imatge ha canviat de debò.
        if refreshing.is_none() && (dirty || last_render.elapsed() >= Duration::from_secs(2)) {
            let snapshot = status(active, ble_ready, pin, battery_state, duty.used_ms(), counts[active as usize - 1], buzzer_on, mode,
                                  serial.active().then_some(thinknode_m5_ui::network_name(active)), light);
            if ui.wants_inbox() && (snapshot.messages, snapshot.unread) != inbox_counts {
                inbox_counts = (snapshot.messages, snapshot.unread);
                ui.set_inbox(thinknode_m5_store::recent(active, 50));
            }
            ui.draw(&mut frame, &snapshot, now_ms);
            last_render = Instant::now();
            dirty = false;
            if frame != previous || first_render {
                let full = first_render || partials >= 10;
                panel.start_refresh(&frame, (!full).then_some(previous.as_slice()))?;
                refreshing = Some((Instant::now(), Duration::from_millis(if full { 1500 } else { 300 })));
                partials = if full { 0 } else { partials + 1 };
                first_render = false;
                std::mem::swap(&mut frame, &mut previous);
            }
        }
        FreeRtos::delay_ms(10);
    }
}

static RECOVERY: std::sync::Mutex<Option<EspDefaultNvs>> = std::sync::Mutex::new(None);
static FAILS: AtomicU8 = AtomicU8::new(0);

/// Causa de l'últim reinici, comptador d'arrencades i darrer error desat.
fn report_boot(nvs: &EspDefaultNvs) {
    // SAFETY: consulta de només lectura d'ESP-IDF.
    let reason = match unsafe { esp_idf_sys::esp_reset_reason() } {
        esp_idf_sys::esp_reset_reason_t_ESP_RST_POWERON => "encesa",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_SW => "reinici per programari",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_PANIC => "error greu (panic)",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_INT_WDT
        | esp_idf_sys::esp_reset_reason_t_ESP_RST_TASK_WDT
        | esp_idf_sys::esp_reset_reason_t_ESP_RST_WDT => "gos guardià",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "caiguda de tensió",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "sortida de son profund",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_USB | esp_idf_sys::esp_reset_reason_t_ESP_RST_EXT => "extern",
        _ => "desconeguda",
    };
    if let Ok(mut slot) = RESET_REASON.lock() { *slot = reason; }
    let boots = nvs.get_u32("boots-v1").ok().flatten().unwrap_or(0).wrapping_add(1);
    let _ = nvs.set_u32("boots-v1", boots);
    BOOTS.store(boots, Ordering::Relaxed);
    // Cada arrencada compta com a fallida fins que porta dos minuts estable.
    let fails = nvs.get_u8("fails-v1").ok().flatten().unwrap_or(0);
    let _ = nvs.set_u8("fails-v1", fails.saturating_add(1));
    FAILS.store(fails.saturating_add(1), Ordering::Relaxed);
    let mut last = [0u8; 128];
    let last_error = nvs.get_str("lasterr-v1", &mut last).ok().flatten().unwrap_or("cap");
    log!("GuaitaMesh 2.1 | {} | arrencada {boots} | causa: {reason} | errors seguits: {fails} | darrer error: {last_error}",
             env!("CARGO_PKG_VERSION"));
}

/// Desa l'error i reinicia, amb espera creixent si l'error es repeteix.
fn recover(error: &str) -> ! {
    log!("GuaitaMesh 2.1 | error: {error}");
    let fails = FAILS.load(Ordering::Relaxed);
    if let Ok(mut guard) = RECOVERY.lock() {
        if let Some(nvs) = guard.as_mut() {
            let cut = error.char_indices().map(|(index, _)| index).take_while(|index| *index <= 120).last().unwrap_or(0);
            let _ = nvs.set_str("lasterr-v1", if error.len() <= 120 { error } else { &error[..cut] });
        }
    }
    let wait_s: u32 = match fails {
        0..=2 => 5,
        3..=5 => 60,
        _ => 600,
    };
    log!("GuaitaMesh 2.1 | reinici en {wait_s} s (errors seguits: {fails})");
    FreeRtos::delay_ms(wait_s * 1000);
    // SAFETY: reinici controlat després de desar l'error.
    unsafe { esp_idf_sys::esp_restart() }
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        recover(&error.to_string());
    }
    recover("el bucle principal ha acabat");
}
