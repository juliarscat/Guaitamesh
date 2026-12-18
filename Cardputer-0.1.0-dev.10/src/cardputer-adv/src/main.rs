//! GuaitaMesh per al M5Stack Cardputer ADV amb el Cap LoRa-1262.
//!
//! Firmware propi del Cardputer: no forma part del del ThinkNode M5 ni el
//! modifica. Reutilitza sense canvis els mòduls de protocol (Meshtastic,
//! MeshCore, bústia, cicle de treball) i té els seus propis controladors de
//! pantalla, teclat, ràdio, GPS, USB i emmagatzematge.
//!
//! Pins i paràmetres del maquinari contrastats amb la documentació de M5Stack
//! i amb la variant `m5stack_cardputer_adv` de Meshtastic (2.8.4):
//! - SX1262: SCK G40, MOSI G14, MISO G39, NSS G5, RST G3, BUSY G6, DIO1 G4,
//!   TCXO d'1,8 V a DIO3, DIO2 com a commutador RF;
//! - commutador d'antena del Cap: PI4IOE5V6408 a 0x43, P0 en alt;
//! - teclat TCA8418 a 0x34 i I²C intern SDA G8 / SCL G9;
//! - microSD al mateix bus SPI que la ràdio, CS G12;
//! - GNSS ATGM336H: l'ESP rep per G15 i envia per G13, 115.200 baud;
//! - bateria a G10 amb divisor 2:1.

#[path = "../../src/logging.rs"]
#[macro_use]
mod logging;
#[path = "../../src/crypto/mod.rs"]
#[allow(dead_code)]
mod crypto;
#[path = "../../src/meshtastic/mod.rs"]
#[allow(dead_code)]
mod meshtastic;
#[path = "../../src/rng.rs"]
#[allow(dead_code)]
mod rng;
#[path = "sx1262.rs"]
#[allow(dead_code)]
mod sx1262;
#[path = "../../src/record_store.rs"]
#[allow(dead_code)]
mod record_store;
#[path = "../../src/mailbox.rs"]
#[allow(dead_code)]
mod mailbox;
#[path = "../../src/battery.rs"]
#[allow(dead_code)]
mod battery;
#[path = "../../src/clock.rs"]
#[allow(dead_code)]
mod clock;
#[path = "../../src/gps_nmea.rs"]
#[allow(dead_code)]
mod gps_nmea;
#[path = "../../src/serial_frames.rs"]
#[allow(dead_code)]
mod serial_frames;
#[path = "serial.rs"]
mod thinknode_m5_serial;
#[path = "../../src/bin/thinknode_m5_graphics/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_graphics;
#[path = "store.rs"]
#[allow(dead_code)]
mod thinknode_m5_store;
#[path = "../../src/bin/thinknode_m5_power/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_power;
#[path = "meshcore/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_meshcore;
#[path = "owner.rs"]
#[allow(dead_code)]
mod thinknode_m5_owner;
#[path = "../../src/bin/thinknode_m5_mt/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_mt;
#[path = "../../src/bin/thinknode_m5_airtime/mod.rs"]
#[allow(dead_code)]
mod thinknode_m5_airtime;
#[path = "gps.rs"]
#[allow(dead_code)]
mod thinknode_m5_gps;
#[path = "ui.rs"]
#[allow(dead_code)]
mod thinknode_m5_ui;
#[path = "display.rs"]
#[allow(dead_code)]
mod thinknode_m5_panel;
mod backup;
mod backup_format;
mod keyboard;
mod sound;

use esp_idf_hal::{
    delay::{FreeRtos, TickType},
    gpio::{AnyIOPin, IOPin, OutputPin, PinDriver, Pull},
    i2c::{I2cConfig, I2cDriver},
    peripherals::Peripherals,
    sd::{spi::SdSpiHostDriver, SdCardConfiguration, SdCardDriver},
    spi::{config::{Config, DriverConfig}, Dma, SpiDeviceDriver, SpiDriver, SpiDriverConfig},
    units::Hertz,
};
use esp_idf_svc::fs::fatfs::Fatfs;
use esp_idf_svc::io::vfs::MountedFatfs;
use esp_idf_svc::nvs::{EspCustomNvs, EspCustomNvsPartition, EspDefaultNvsPartition};
use guaitamesh_meshcore_wire::Frame;
use mailbox::Network;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use sx1262::{RadioConfig, RadioError, Sx1262};
use thinknode_m5_graphics::FRAME_BYTES;
use thinknode_m5_panel::{DiagnosticResult, Panel};
use thinknode_m5_ui::{Action, Ble, GpsInfo, Key, Light, Mode, Peer, Status, Ui};

/// Codi del TCXO a DIO3: 0x02 = 1,8 V (Cap LoRa-1262).
const TCXO_1V8: u8 = 0x02;
/// Expansor PI4IOE5V6408 del Cap LoRa-1262: commutador d'antena a P0.
const PI4IO: u8 = 0x43;

/// Avís sonor pel còdec ES8311 (vegeu `sound`), amb la mateixa interfície que
/// el brunzidor del ThinkNode M5.
struct Buzzer<'d> {
    sound: sound::Sound<'d>,
}

impl Buzzer<'_> {
    fn stop(&mut self) -> DiagnosticResult { Ok(()) }
    fn tick(&mut self, _now: Instant) -> DiagnosticResult { Ok(()) }
    fn notify(&mut self, now: Instant) -> DiagnosticResult<bool> { Ok(self.sound.notify(now)) }
}

/// Activa el commutador d'antena del Cap (seqüència de M5Stack: P0 sortida, alt).
fn antenna_on(bus: &mut I2cDriver<'_>) -> bool {
    let timeout = TickType::new_millis(50).ticks();
    [(0x03u8, 0x01u8), (0x07, 0x00), (0x05, 0x01)].iter()
        .all(|(register, value)| bus.write(PI4IO, &[*register, *value], timeout).is_ok())
}

/// Tecla del Cardputer → gest de la interfície.
fn translate(event: keyboard::Event, typing: bool) -> Option<Key> {
    use keyboard::Event;
    Some(match (event, typing) {
        (Event::Char(c), true) => Key::Char(c),
        (Event::Backspace, true) => Key::Backspace,
        (Event::Enter, _) => Key::DownLong,
        (Event::Esc, _) => Key::UpLong,
        (Event::Up, _) | (Event::Left, false) => Key::UpShort,
        (Event::Down, _) | (Event::Right, false) => Key::DownShort,
        (Event::Char(';' | ','), false) => Key::UpShort,
        (Event::Char('.' | '/'), false) => Key::DownShort,
        (Event::Backspace, false) => Key::UpLong,
        _ => return None,
    })
}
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
    // El Cap LoRa-1262 arriba a +22 dBm (M5Stack); el mateix límit que el firmware.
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
        format!("memòria: interna {} B (sense PSRAM) | pila principal mínima {} B",
                status.heap_internal, stack_free),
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
        format!("bústia: {} missatges, {} nous | {} KB de {} KB ({})",
                status.messages, status.unread, status.storage_kb.0, status.storage_kb.1,
                if thinknode_m5_store::on_card() { "microSD" } else { "flash interna" }),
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
    // La NVS per defecte és la compartida amb el Launcher: només la fan servir
    // el Bluetooth i la calibració de la ràdio. GuaitaMesh desa la seva a `gm_nvs`.
    let _default_nvs = EspDefaultNvsPartition::take()?;
    let registered = backup::register_own_partition();
    // Si el Launcher no ha creat `gm_nvs`, es fa servir la compartida perquè
    // arrenqui igualment (i es diu): sense la pròpia, la còpia de la microSD no es fa.
    let (nvs_partition, own_nvs) = match EspCustomNvsPartition::take(backup::PARTITION) {
        Ok(partition) => {
            if registered {
                let moved = backup::migrate_from_shared();
                if moved > 0 {
                    log!("GuaitaMesh Cardputer | configuració traslladada de la NVS compartida a «{}»: {moved} entrades", backup::PARTITION);
                }
            }
            (partition, true)
        }
        Err(error) => {
            log!("GuaitaMesh Cardputer | sense partició «{}» ({error}): configuració a la NVS compartida del Launcher", backup::PARTITION);
            (EspCustomNvsPartition::take("nvs")?, false)
        }
    };
    *RECOVERY.lock().map_err(|_| "estat de recuperació inaccessible")? =
        Some(EspCustomNvs::new(nvs_partition.clone(), "guaitamesh", true)?);
    let nvs = EspCustomNvs::new(nvs_partition.clone(), "guaitamesh", true)?;
    report_boot(&nvs);

    let p = Peripherals::take()?;
    // Pantalla (SPI3) i teclat (I²C intern), primer: cal per demanar la contrasenya.
    let display_spi = SpiDeviceDriver::new_single(
        p.spi3, p.pins.gpio36, p.pins.gpio35, Option::<AnyIOPin>::None, Some(p.pins.gpio37),
        &SpiDriverConfig::new().dma(Dma::Auto(4096)), &Config::new().baudrate(Hertz(40_000_000)),
    )?;
    let mut panel = Panel::new(display_spi, p.pins.gpio34.downgrade_output(), p.pins.gpio33.downgrade_output(),
                               p.pins.gpio38.downgrade_output())?;
    let mut i2c = I2cDriver::new(p.i2c0, p.pins.gpio8, p.pins.gpio9, &I2cConfig::new().baudrate(Hertz(400_000)))?;
    let mut keyboard = keyboard::Keyboard::new(&mut i2c);
    log!("GuaitaMesh Cardputer | teclat TCA8418 {}", if keyboard.is_some() { "a punt" } else { "NO respon" });
    let fails = FAILS.load(Ordering::Relaxed);
    if fails > 5 {
        // Errors greus seguits: s'espera per no quedar en un bucle ràpid. Es diu a la pantalla.
        let wait_s = if fails > 10 { 120 } else { 30 };
        log!("GuaitaMesh Cardputer | {fails} arrencades fallides seguides: espera de {wait_s} s abans de continuar");
        let mut wait_ui = Ui::new();
        wait_ui.notify(&format!("Errors seguits: espera {wait_s} s"), u64::MAX);
        let mut wait_frame = vec![0xff; FRAME_BYTES];
        wait_ui.draw(&mut wait_frame, &boot_status(), 0);
        panel.set_light(true)?;
        panel.show(&wait_frame)?;
        FreeRtos::delay_ms(wait_s * 1000);
    }
    let antenna = antenna_on(&mut i2c);
    log!("GuaitaMesh Cardputer | commutador d'antena del Cap (PI4IOE 0x43): {}", if antenna { "activat" } else { "no trobat" });

    // Bus SPI2 compartit: ràdio (NSS manual a G5) i microSD (CS G12). La ràdio
    // ha d'estar desseleccionada abans d'iniciar la targeta: si no, totes dues
    // responen alhora (a la primera prova, error de CRC de la microSD).
    let mut nss = PinDriver::output(p.pins.gpio5)?;
    nss.set_high()?;
    let spi_bus = SpiDriver::new(p.spi2, p.pins.gpio40, p.pins.gpio14, Some(p.pins.gpio39),
                                 &DriverConfig::new().dma(Dma::Auto(4096)))?;
    let card = SdSpiHostDriver::new(&spi_bus, Some(p.pins.gpio12), AnyIOPin::none(), AnyIOPin::none(),
                                    AnyIOPin::none(), None)
        .and_then(|host| SdCardDriver::new_spi(host, &SdCardConfiguration::new()))
        .and_then(|card| Fatfs::new_sdcard(0, card))
        .and_then(|fatfs| MountedFatfs::mount(fatfs, "/sd", 4));
    let _card = match card {
        Ok(mounted) => {
            let _ = std::fs::create_dir_all(backup::DIR);
            log!("GuaitaMesh Cardputer | microSD muntada a /sd");
            Some(mounted)
        }
        Err(error) => {
            log!("GuaitaMesh Cardputer | sense microSD ({error}): configuració i bústia a la flash interna");
            None
        }
    };
    // La còpia xifrada només llegeix la NVS pròpia: sense ella, no se'n fa.
    let card_ready = _card.is_some() && own_nvs;

    let mut ui = Ui::new();
    let mut frame = vec![0xff; FRAME_BYTES];
    // Després de gravar el firmware, la NVS pròpia és buida: es recupera la còpia
    // xifrada abans que es creïn identitats noves.
    let has_identity = backup::snapshot().iter().any(|entry| entry.key == "pki-v1");
    let mut card_key = None;
    let mut backups_allowed = card_ready;
    if card_ready && backup::exists() && !has_identity {
        ui.ask_passphrase(false);
        let status_screen = boot_status();
        loop {
            ui.draw(&mut frame, &status_screen, 0);
            panel.set_light(true)?;
            panel.show(&frame)?;
            let mut decided = None;
            if let Some(keyboard) = keyboard.as_mut() {
                for event in keyboard.poll(&mut i2c) {
                    if let Some(key) = translate(event, ui.wants_text()) {
                        match ui.handle(key, &status_screen) {
                            Action::Passphrase(passphrase) => decided = Some(Some(passphrase)),
                            Action::PassphraseSkipped => decided = Some(None),
                            _ => {}
                        }
                    }
                }
            } else {
                decided = Some(None);
            }
            match decided {
                Some(Some(passphrase)) => match backup::restore(&passphrase) {
                    Ok((card, written)) => {
                        log!("GuaitaMesh Cardputer | còpia de la microSD recuperada: {written} entrades");
                        backup::remember(&card);
                        card_key = Some(card);
                        break;
                    }
                    Err(error) => {
                        log!("GuaitaMesh Cardputer | recuperació fallida: {error}");
                        ui.ask_passphrase(false);
                        ui.notify("Contrasenya incorrecta", u64::MAX);
                    }
                },
                Some(None) => {
                    // Sense contrasenya no es pot sobreescriure la còpia: es conserva intacta.
                    log!("GuaitaMesh Cardputer | recuperació descartada: la còpia de la microSD no es tocarà");
                    backups_allowed = false;
                    break;
                }
                None => FreeRtos::delay_ms(20),
            }
        }
    } else if card_ready && backups_allowed {
        card_key = backup::remembered();
    }

    let meshcore_nvs = EspCustomNvs::new(nvs_partition.clone(), "gm-meshcore", true)?;
    thinknode_m5_owner::init(EspCustomNvs::new(nvs_partition.clone(), "gm-meshtastic", true)?)?;
    thinknode_m5_gps::init_settings(EspCustomNvs::new(nvs_partition.clone(), "gm-gps", true)?)?;
    thinknode_m5_power::init();
    thinknode_m5_store::init(_card.is_some().then_some("/sd/GUAITAMS/BUSTIA.BIN"));
    let mut active = match nvs.get_u8("network")? {
        Some(2) => Network::Meshtastic,
        _ => Network::MeshCore,
    };
    let mut buzzer_on = nvs.get_u8("buzzer-v1")? != Some(0);
    let mut mode = Mode::from_u8(nvs.get_u8("mode-v1")?.unwrap_or(0));
    {
        let save = nvs.get_u8("energy-v1")?.unwrap_or(1) == 1;
        let status = apply_energy(save);
        log!("GuaitaMesh Cardputer | energia: {} | esp_pm_configure={status}", if save { "estalvi (DFS 80–240 MHz)" } else { "màxima" });
    }
    log!("GuaitaMesh Cardputer | mode {}", mode.label());
    let mut light = Light::from_u8(nvs.get_u8("light-v1")?.unwrap_or(2));
    let mut light_on = true;
    panel.set_light(true)?;

    let radio_spi = SpiDeviceDriver::new(&spi_bus, Option::<AnyIOPin>::None, &Config::new().baudrate(Hertz(2_000_000)))?;
    let mut reset = PinDriver::output(p.pins.gpio3)?;
    reset.set_high()?;
    let busy = PinDriver::input(p.pins.gpio6)?;
    let mut dio1 = PinDriver::input(p.pins.gpio4)?;
    dio1.set_pull(Pull::Down)?;
    let mut radio = Sx1262::new(radio_spi, nss, reset, busy, dio1);

    // Reset cancels hardware RX and discards buffered data before the next profile.
    let activate_rx = |radio: &mut Sx1262<_, _, _, _, _>, network: Network| {
        radio.init_eu_rx_tcxo(&radio_config(network), TCXO_1V8)?;
        radio.clear_irq(0x03ff)?;
        radio.start_rx(0)?;
        let (mode, _) = radio.get_status()?;
        if mode == 5 { Ok(()) } else { Err(RadioError::InvalidConfig) }
    };

    let app_mac = local_mac()?;
    let mesh_node = meshtastic_address(app_mac)?;
    // L'app (companion) és opcional: amb el Bluetooth apagat, el Cardputer funciona sol.
    let ble_wanted = nvs.get_u8("ble-v1")? != Some(0);
    let ble_ready = {
        thinknode_m5_mt::init(mesh_node, app_mac[5]);
        let status = if ble_wanted {
            // SAFETY: inicia NimBLE una sola vegada; el C copia els paràmetres.
            unsafe { guaitamesh_ble_start(network_code(active).into(), mesh_node) }
        } else {
            log!("GuaitaMesh Cardputer | Bluetooth apagat: mode autònom");
            -1
        };
        if ble_wanted && status != 0 {
            log!("GuaitaMesh Cardputer | BLE error inici={status}");
        }
        // MeshCore funciona sense app: s'inicia sempre.
        thinknode_m5_meshcore::init(meshcore_nvs)?;
        // Amb el Bluetooth actiu, esp_fill_random és un generador de maquinari.
        thinknode_m5_owner::ensure_identity();
        status == 0
    };
    activate_rx(&mut radio, active).map_err(radio_error)?;
    log!("GuaitaMesh Cardputer | arrencada | RX {}", label(active));
    if card_ready && backups_allowed && card_key.is_none() {
        // Encara no hi ha cap clau per a la còpia: es demana (o es pot saltar).
        ui.ask_passphrase(!backup::exists());
    }
    let mut saved_snapshot: Option<Vec<u8>> = None;

    let mut serial = thinknode_m5_serial::SerialApi::new();
    let mut duty = Box::new(thinknode_m5_airtime::DutyCycle::new());
    let mut duty_saved = {
        let restored = nvs.get_u32("duty-v1")?.unwrap_or(0);
        duty.restore(restored, Instant::now());
        log!("GuaitaMesh Cardputer | cicle de treball recuperat | {restored} ms usats de {} ms",
                 thinknode_m5_airtime::budget_ms());
        (duty.used_ms(), Instant::now())
    };
    let mut stack_reported = false;
    let mut last_rx: Option<(i16, i8, Instant)> = None;
    let mut switch_test: Option<(u32, u32, u32, u32, Instant)> = None;
    let mut clock_synced = Instant::now();
    let mut announced_revision = thinknode_m5_owner::revision();
    let mut counts = [0u32; 2];
    let mut dirty = true;
    let mut last_render = Instant::now();
    let mut last_input = Instant::now();
    let mut last_pin = 0u32;
    let mut inbox_counts = (usize::MAX, usize::MAX);
    let clock = Instant::now();
    let mut boot_confirmed = false;

    let mut gps = thinknode_m5_gps::Gps::new_uart_only(p.uart1, p.pins.gpio13.downgrade(), p.pins.gpio15.downgrade())?;
    let mut buzzer = Buzzer {
        sound: sound::Sound::new(&mut i2c, p.i2s0, p.pins.gpio41.downgrade(), p.pins.gpio43.downgrade(),
                                 p.pins.gpio42.downgrade()),
    };
    let battery_adc = esp_idf_hal::adc::oneshot::AdcDriver::new(p.adc1)?;
    let mut battery_channel = {
        use esp_idf_hal::adc::{attenuation::DB_11, oneshot::{config::{AdcChannelConfig, Calibration}, AdcChannelDriver}};
        let config = AdcChannelConfig { attenuation: DB_11, calibration: Calibration::Curve, ..AdcChannelConfig::new() };
        AdcChannelDriver::new(&battery_adc, p.pins.gpio10, &config)?
    };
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
            log!("GuaitaMesh Cardputer | pila principal lliure mínima={free} bytes | interna={}",
                     unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) });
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
            log!("GuaitaMesh Cardputer | perfil {} actiu | {}", label(active), radio_label(active));
            dirty = true;
        }
        thinknode_m5_store::flush();
        let was_serial = serial.active();
        serial.poll(active, mesh_node);
        if serial.active() != was_serial { dirty = true; }
        if let Some(save) = serial.take_energy() {
            let status = apply_energy(save);
            if status == 0 { let _ = nvs.set_u8("energy-v1", u8::from(save)); }
            println!("GuaitaMesh Cardputer | energia: {} | esp_pm_configure={status}", if save { "estalvi" } else { "màxima" });
        }
        if let Some(count) = serial.take_switch_test() {
            // SAFETY: consulta de només lectura del gestor de memòria.
            let heap = unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) } as u32;
            println!("GuaitaMesh Cardputer | prova: {count} canvis de xarxa (cada 3 s) | memòria interna inicial {heap} B");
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
                        println!("GuaitaMesh Cardputer | prova: canvi {} fallit: {error}", done + 1);
                        activate_rx(&mut radio, active).map_err(radio_error)?;
                        1
                    }
                };
                dirty = true;
                // SAFETY: consulta de només lectura del gestor de memòria.
                let heap = unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) } as u32;
                if remaining <= 1 {
                    println!("GuaitaMesh Cardputer | prova acabada: {} canvis, {} fallades | memòria interna {heap_start} → {heap} B ({:+} B) | xarxa final {}",
                             done + 1, failures + failed, i64::from(heap) - i64::from(heap_start), label(active));
                    switch_test = None;
                } else {
                    if (done + 1) % 10 == 0 {
                        println!("GuaitaMesh Cardputer | prova: {} canvis | memòria interna {heap} B", done + 1);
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
            log!("GuaitaMesh Cardputer | GPS error: {error}");
        }
        let now_ms = clock.elapsed().as_millis() as u64;
        if !boot_confirmed && now_ms >= 120_000 {
            // Dos minuts sense errors: l'arrencada és bona.
            boot_confirmed = true;
            let _ = nvs.set_u8("fails-v1", 0);
        }
        if battery_sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
            battery_sampled = Some(Instant::now());
            // El Cardputer no indica si hi ha USB: es mostra la tensió de la bateria.
            let external = false;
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
                log!("GuaitaMesh Cardputer | bateria {} | {} mV", state.label(), state.millivolts().unwrap_or(0));
            }
            if state.low() && !battery_warned {
                battery_warned = true;
                log!("GuaitaMesh Cardputer | bateria baixa");
            } else if !state.low() {
                battery_warned = false;
            }
            battery_state = state;
            thinknode_m5_power::set_battery(state);
        }
        thinknode_m5_power::set_airtime_ms(duty.used_at(Instant::now()));
        if clock_synced.elapsed() >= Duration::from_secs(60) {
            // Hora comuna: l'hora real (GPS o app) també governa MeshCore. El Cardputer no té RTC.
            clock_synced = Instant::now();
            let epoch = thinknode_m5_owner::epoch();
            if epoch != 0 {
                thinknode_m5_meshcore::set_clock(epoch);
            }
            // Còpia xifrada de la configuració a la microSD, si ha canviat.
            if let Some(card) = card_key.as_ref() {
                let snapshot = backup::snapshot();
                let digest = backup_format::serialize(&snapshot);
                if Some(&digest) != saved_snapshot.as_ref() {
                    match backup::save(card, &snapshot) {
                        Ok(()) => {
                            log!("GuaitaMesh Cardputer | còpia xifrada desada a la microSD ({} entrades)", snapshot.len());
                            saved_snapshot = Some(digest);
                        }
                        Err(error) => log!("GuaitaMesh Cardputer | còpia a la microSD fallida: {error}"),
                    }
                }
            }
        }
        // Llum de pantalla: temporal (15 s després de cada tecla), sempre o apagada.
        let wanted = match light {
            Light::Off => false,
            Light::Always => true,
            Light::Temporary => last_input.elapsed() < Duration::from_secs(15),
        };
        if wanted != light_on {
            light_on = wanted;
            panel.set_light(wanted)?;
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

        // Teclat. Mentre surt el PIN de Bluetooth no es pot navegar.
        let mut keys = Vec::new();
        if let Some(keyboard) = keyboard.as_mut() {
            for event in keyboard.poll(&mut i2c) {
                if pin != 0 { continue; }
                if let Some(key) = translate(event, ui.wants_text()) { keys.push(key); }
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
                    log!("GuaitaMesh Cardputer | mode {}", mode.label());
                    ui.notify(&format!("Mode: {}", mode.label()), now_ms + 3000);
                }
                Action::SendDirect { network, peer, text } => {
                    let queued = network == active && mode.transmits() && match network {
                        Network::Meshtastic => thinknode_m5_mt::send_direct_text(peer, &text).is_ok(),
                        Network::MeshCore => thinknode_m5_meshcore::send_direct_text(peer, &text),
                    };
                    log!("GuaitaMesh Cardputer | directe ràpid {} | !{peer:08x}", if queued { "a la cua" } else { "rebutjat" });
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
                    // Nom buit = conserva l'actual de la ranura. El secundari de
                    // Meshtastic empaqueta el nom en 11 bytes i el requereix.
                    let mut name = if name.is_empty() {
                        match network {
                            Network::Meshtastic => thinknode_m5_owner::channel_names(),
                            Network::MeshCore => thinknode_m5_meshcore::channel_names(),
                        }.iter().find(|(slot, _)| *slot == index).map_or_default(|(_, name)| name.clone())
                    } else {
                        name
                    };
                    if network == Network::Meshtastic {
                        while name.len() > 11 && !name.is_char_boundary(11) { name.pop(); }
                        name.truncate(name.len().min(11));
                    }
                    // Clau manual (nibles hex) o aleatòria de 16 bytes.
                    let key: Vec<u8> = match &hex {
                        Some(h) => (0..h.len() / 2)
                            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap_or(0)).collect(),
                        None => (0..4).flat_map(|_| crate::rng::random_u32().to_le_bytes()).take(16).collect(),
                    };
                    if name.is_empty() {
                        ui.notify("Escriu primer un nom", now_ms + 3000);
                        continue;
                    }
                    let ok = match network {
                        Network::Meshtastic => thinknode_m5_owner::set_channel(index, &name, &key),
                        Network::MeshCore => <[u8; 16]>::try_from(key.as_slice()).is_ok_and(|clau| {
                            thinknode_m5_meshcore::set_channel(index, &name, &clau)
                        }),
                    };
                    if ok {
                        let shown: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
                        log!("GuaitaMesh Cardputer | canal {} de {}: «{}» desat (clau {})", index, label(network), name, shown);
                        ui.notify(&format!("Canal {index} desat · clau {shown}"), now_ms + 6000);
                    } else {
                        log!("GuaitaMesh Cardputer | el canal {} de {}: «{}» no s'ha pogut desar", index, label(network), name);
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
                            log!("GuaitaMesh Cardputer | canvi confirmat | RX {}", label(active));
                            ui.notify(&format!("Ara: {}", thinknode_m5_ui::network_name(active)), now_ms + 3000);
                        }
                        Err(error) => {
                            log!("GuaitaMesh Cardputer | canvi fallit: {error}");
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
                    log!("GuaitaMesh Cardputer | missatge ràpid {} | canal {channel}", if queued { "a la cua" } else { "rebutjat" });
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
                Action::Passphrase(passphrase) => {
                    // Primera còpia (no n'hi ha cap) o desbloqueig d'una còpia existent.
                    let card = if backup::exists() { backup::check(&passphrase) } else { Some(backup::new_key(&passphrase)) };
                    match card {
                        Some(card) => {
                            backup::remember(&card);
                            card_key = Some(card);
                            clock_synced = Instant::now() - Duration::from_secs(60);
                            ui.notify("Còpia a la microSD activada", now_ms + 3000);
                        }
                        None => ui.notify("Contrasenya incorrecta", now_ms + 3000),
                    }
                }
                Action::PassphraseSkipped => ui.notify("Sense còpia a la microSD", now_ms + 3000),
                Action::SetClock(epoch) => {
                    // Sense rellotge de bateria: l'hora manual compta com «manual» i el GPS o l'app la corregeixen.
                    thinknode_m5_owner::set_epoch_rtc(epoch);
                    thinknode_m5_meshcore::set_clock(epoch);
                    log!("GuaitaMesh Cardputer | hora posada a mà: {}", clock::short_date_time(epoch));
                    ui.notify(&format!("Hora: {}", clock::hhmm(epoch)), now_ms + 3000);
                }
                Action::SetBluetooth(on) => {
                    let _ = nvs.set_u8("ble-v1", u8::from(on));
                    log!("GuaitaMesh Cardputer | Bluetooth {}: reinici", if on { "activat" } else { "apagat" });
                    ui.notify("Reiniciant...", now_ms + 3000);
                    ui.draw(&mut frame, &status(active, ble_ready, pin, battery_state, duty.used_ms(), counts[active as usize - 1],
                                                buzzer_on, mode, None, light), now_ms);
                    panel.show(&frame)?;
                    FreeRtos::delay_ms(800);
                    // SAFETY: reinici controlat; l'opció ja és a la NVS.
                    unsafe { esp_idf_sys::esp_restart() };
                }
            }
        }
        if !ui.is_home() && last_input.elapsed() >= Duration::from_secs(90) {
            ui.home();
            dirty = true;
        }

        if thinknode_m5_owner::reboot_due() || thinknode_m5_meshcore::reboot_due() {
            log!("GuaitaMesh Cardputer | reinici demanat per l’app");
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
                log!("GuaitaMesh Cardputer | TX ajornat pel cicle de treball del 10 % | {} ms usats", duty.used_ms());
                9 // DUTY_CYCLE_LIMIT.
            } else {
                // Es desa abans d'emetre: una apagada durant la TX no perd el temps.
                let used = duty.used_ms();
                if nvs.set_u32("duty-v1", used).is_ok() {
                    duty_saved = (used, Instant::now());
                }
                buzzer.stop()?;
                let sent = radio.init_eu_rx_tcxo(&config, TCXO_1V8).and_then(|_| radio.send_frame(frame, power));
                activate_rx(&mut radio, active).map_err(radio_error)?;
                match sent {
                    Ok(()) => {
                        log!("GuaitaMesh Cardputer | TX_DONE {} | bytes={} | {} dBm | {} ms",
                                 label(active), frame.len(), power, airtime);
                        0
                    }
                    Err(error) => {
                        log!("GuaitaMesh Cardputer | TX {} fallit: {error:?}", label(active));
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
                        log!("GuaitaMesh Cardputer | avís sonor {}", label(active));
                    }
                    dirty = true;
                }
                if recognized {
                    let count = &mut counts[active as usize - 1];
                    *count = count.saturating_add(1);
                    log!("GuaitaMesh Cardputer | trama {} reconeguda | total={count}", label(active));
                }
            }
            Ok(None) | Err(RadioError::CrcError | RadioError::RxTimeout) => {}
            Err(error) => return Err(radio_error(error)),
        }

        // Es redibuixa per un canvi o cada 2 s (hora, bateria, comptadors). Només
        // s'envien a la pantalla les franges que han canviat.
        if dirty || last_render.elapsed() >= Duration::from_secs(2) {
            let snapshot = status(active, ble_ready, pin, battery_state, duty.used_ms(), counts[active as usize - 1], buzzer_on, mode,
                                  serial.active().then_some(thinknode_m5_ui::network_name(active)), light);
            if ui.wants_inbox() && (snapshot.messages, snapshot.unread) != inbox_counts {
                inbox_counts = (snapshot.messages, snapshot.unread);
                ui.set_inbox(thinknode_m5_store::recent(active, 50));
            }
            ui.draw(&mut frame, &snapshot, now_ms);
            last_render = Instant::now();
            dirty = false;
            panel.show(&frame)?;
        }
        FreeRtos::delay_ms(10);
    }
}

static RECOVERY: std::sync::Mutex<Option<EspCustomNvs>> = std::sync::Mutex::new(None);
static FAILS: AtomicU8 = AtomicU8::new(0);

/// Causa de l'últim reinici, comptador d'arrencades i darrer error desat.
fn report_boot(nvs: &EspCustomNvs) {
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
    // Només compten les fallades de veritat (error greu, gos guardià, caiguda de
    // tensió). Una encesa, un reinici del Launcher o un reinici extern posen el
    // comptador a zero: apagar-lo abans de 2 minuts no ha de provocar esperes.
    // `recover` desa «recover-v1» abans de reiniciar per un error: també és una fallada.
    let recovered = nvs.get_u8("recover-v1").ok().flatten() == Some(1);
    if recovered { let _ = nvs.set_u8("recover-v1", 0); }
    let real_failure = recovered || matches!(reason, "error greu (panic)" | "gos guardià" | "caiguda de tensió");
    let previous = nvs.get_u8("fails-v1").ok().flatten().unwrap_or(0);
    let fails = if real_failure { previous.saturating_add(1) } else { 0 };
    let _ = nvs.set_u8("fails-v1", fails);
    FAILS.store(fails, Ordering::Relaxed);
    let mut last = [0u8; 128];
    let last_error = nvs.get_str("lasterr-v1", &mut last).ok().flatten().unwrap_or("cap");
    log!("GuaitaMesh Cardputer | {} | arrencada {boots} | causa: {reason} | fallades seguides: {fails} | darrer error: {last_error}",
             env!("CARGO_PKG_VERSION"));
}

/// Desa l'error i reinicia, amb espera creixent si l'error es repeteix.
fn recover(error: &str) -> ! {
    log!("GuaitaMesh Cardputer | error: {error}");
    let fails = FAILS.load(Ordering::Relaxed);
    if let Ok(mut guard) = RECOVERY.lock() {
        if let Some(nvs) = guard.as_mut() {
            let cut = error.char_indices().map(|(index, _)| index).take_while(|index| *index <= 120).last().unwrap_or(0);
            let _ = nvs.set_str("lasterr-v1", if error.len() <= 120 { error } else { &error[..cut] });
            let _ = nvs.set_u8("recover-v1", 1);
        }
    }
    let wait_s: u32 = match fails {
        0..=2 => 5,
        3..=5 => 60,
        _ => 600,
    };
    log!("GuaitaMesh Cardputer | reinici en {wait_s} s (fallades seguides: {fails})");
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

/// Estat mínim per a la pantalla de contrasenya, abans d'iniciar la resta.
fn boot_status() -> Status {
    Status {
        network: Network::MeshCore, ble: Ble::Off, pin: 0, battery: battery::Battery::Unknown,
        gps: GpsInfo::default(), time: None, unread: 0, messages: 0, peers: 0, radio: String::new(), tx_dbm: 0,
        duty_used_ms: 0, duty_budget_ms: 0, channels: Vec::new(), version: env!("CARGO_PKG_VERSION"), uptime_s: 0,
        boots: BOOTS.load(Ordering::Relaxed), heap_internal: 0, psram: 0, storage_kb: (0, 0), rx_frames: 0,
        fingerprint: None, buzzer: false, mode: Mode::Normal, usb: None, light: Light::Always,
    }
}
