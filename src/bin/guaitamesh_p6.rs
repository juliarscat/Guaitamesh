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
mod thinknode_m5_graphics;
#[cfg(feature = "thinknode-m5-p7")]
#[path = "../record_store.rs"]
#[allow(dead_code)]
mod record_store;
#[cfg(feature = "thinknode-m5-p7")]
#[path = "../mailbox.rs"]
#[allow(dead_code)]
mod mailbox;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_store;
mod thinknode_m5_power;
#[path = "../battery.rs"]
#[allow(dead_code)]
mod battery;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_buzzer;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_meshcore;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_owner;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_mt;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_airtime;
#[cfg(feature = "thinknode-m5-p7")]
#[path = "../gps_nmea.rs"]
mod gps_nmea;
#[cfg(feature = "thinknode-m5-p7")]
mod thinknode_m5_gps;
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
use meshtastic::rx::{decode_lora_frame, RxChannelTable};
use std::time::{Duration, Instant};
use sx1262::{RadioConfig, RadioError, Sx1262};
use thinknode_m5_graphics::{rectangle, text, GpsView, FRAME_BYTES};
use thinknode_m5_menu::{Button, Press};
use thinknode_m5_panel::{enable_panel_supply, DiagnosticResult, Panel};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Network {
    MeshCore = 1,
    Meshtastic = 2,
}

impl Network {
    fn other(self) -> Self {
        match self {
            Self::MeshCore => Self::Meshtastic,
            Self::Meshtastic => Self::MeshCore,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::MeshCore => "MESHCORE",
            Self::Meshtastic => "MESHTASTIC",
        }
    }

    fn radio_config(self) -> RadioConfig {
        let (frequency, spreading_factor, bandwidth, coding_rate, sync_word) = match self {
            Self::MeshCore => {
                #[cfg(feature = "thinknode-m5-p7")]
                let frequency = thinknode_m5_meshcore::frequency();
                #[cfg(not(feature = "thinknode-m5-p7"))]
                let frequency = 869_618_000;
                (frequency, 8, 0x03, 4, 0x12)
            }
            Self::Meshtastic => {
                #[cfg(feature = "thinknode-m5-p7")]
                let sf = thinknode_m5_owner::profile().spreading_factor();
                #[cfg(not(feature = "thinknode-m5-p7"))]
                let sf = 11;
                (869_525_000, sf, 0x05, 1, 0x2b)
            }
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
}

fn draw(frame: &mut [u8], active: Network, selected: Network, pin: u32, gps: GpsView, battery: battery::Battery) {
    frame.fill(0xff);
    text(frame, 10, 10, "GUAITAMESH 1.0", 2, true);
    rectangle(frame, 10, 34, 180, 2, true);
    if pin != 0 {
        text(frame, 10, 56, "PIN BLUETOOTH", 2, true);
        text(frame, 28, 91, &format!("{pin:06}"), 4, true);
        text(frame, 10, 151, "INTRODUEIX EL PIN AL MOBIL", 1, true);
        return;
    }
    text(frame, 10, 48, "XARXA ACTIVA", 1, true);
    text(frame, 190 - gps.label().len() * 6, 48, gps.label(), 1, true);
    text(frame, 10, 63, active.label(), 2, true);
    let battery_label = battery.label();
    text(frame, 190 - battery_label.len() * 6, 68, &battery_label, 1, true);
    text(frame, 10, 96, "SELECCIONADA", 1, true);
    rectangle(frame, 10, 111, 180, 26, true);
    text(frame, 19, 117, selected.label(), 2, false);
    text(frame, 10, 151, "CURT: TRIA XARXA", 1, true);
    text(frame, 10, 166, "LLARG A BAIX: CONFIRMA", 1, true);
    text(frame, 10, 181, "LLARG A DALT: ENRERE", 1, true);
}

fn radio_error(error: RadioError) -> Box<dyn std::error::Error> {
    format!("SX1262: {error:?}").into()
}

#[cfg(feature = "thinknode-m5-p6tx")]
fn meshcore_test_message() -> DiagnosticResult<([u8; guaitamesh_meshcore_wire::channel::MAX_GROUP_FRAME], usize)> {
    use guaitamesh_meshcore_wire::channel::{
        decode_text, encode_text, MAX_CIPHERTEXT, MAX_GROUP_FRAME, PUBLIC_CHANNEL,
    };
    let epoch = env!("GUAITAMESH_TEST_EPOCH").parse::<u32>()?;
    let mut buffer = [0; MAX_GROUP_FRAME];
    let length = encode_text(&PUBLIC_CHANNEL, epoch, "GuaitaMesh", "P6 prova", &mut buffer)
        .map_err(|error| format!("codificació MeshCore: {error:?}"))?;
    let frame = Frame::parse(&buffer[..length]).map_err(|error| format!("trama: {error:?}"))?;
    let mut plaintext = [0; MAX_CIPHERTEXT];
    if !matches!(decode_text(frame, &PUBLIC_CHANNEL, &mut plaintext), Ok((_, "GuaitaMesh: P6 prova"))) {
        return Err("ha fallat la verificació local del missatge MeshCore".into());
    }
    Ok((buffer, length))
}

#[cfg(feature = "thinknode-m5-p6tx")]
fn local_mac() -> DiagnosticResult<[u8; 6]> {
    let mut mac = [0u8; 6];
    let status = unsafe { esp_idf_sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
    esp_idf_sys::EspError::convert(status)?;
    Ok(mac)
}

#[cfg(feature = "thinknode-m5-p6tx")]
fn meshtastic_address(mac: [u8; 6]) -> DiagnosticResult<u32> {
    let address = u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
    if address < 4 || address == u32::MAX {
        return Err("adreça de node reservada".into());
    }
    Ok(address)
}

#[cfg(all(feature = "thinknode-m5-p6tx", not(feature = "thinknode-m5-p7")))]
fn meshtastic_test_message() -> DiagnosticResult<heapless::Vec<u8, 256>> {
    meshtastic_text_frame(local_mac()?, unsafe { esp_idf_sys::esp_random() }.max(1),
                          "GuaitaMesh P6 prova Meshtastic", &meshtastic::channel::Channel::primary())
}

#[cfg(feature = "thinknode-m5-p6tx")]
fn meshtastic_text_frame(mac: [u8; 6], id: u32, text: &str, channel: &meshtastic::channel::Channel) -> DiagnosticResult<heapless::Vec<u8, 256>> {
    use meshtastic::{
        packet::build_lora_packet, protobuf::encode_data, DataPayload, PortNum,
    };

    let address = meshtastic_address(mac)?;
    let data = DataPayload {
        port: PortNum::TextMessage,
        payload: heapless::Vec::from_slice(text.as_bytes()).map_err(|_| "text massa llarg")?,
        ..DataPayload::default()
    };
    let mut encoded = encode_data(&data).ok_or("codificació Data Meshtastic fallida")?;
    // Data.bitfield (optional uint32, tag 9) must be present even when zero:
    // Meshtastic uses its presence to recognize a modern zero-hop broadcast.
    encoded.extend_from_slice(&[0x48, 0x00]).map_err(|_| "sense espai per a Data.bitfield")?;
    let encrypted = channel.encrypt(id, address, &encoded).ok_or("xifratge Meshtastic fallit")?;
    let mut frame = build_lora_packet(address, u32::MAX, id, channel.hash(), 0, 0, false, &encrypted)
        .ok_or("capçalera Meshtastic invàlida")?;
    frame[15] = mac[5]; // Original transmitter's relay_node, as in Router::send.

    let mut check = RxChannelTable::new();
    check.add(meshtastic::rx::RxChannel::new(channel.name_str(), channel.key.clone()));
    let decoded = decode_lora_frame(&frame, &check)?;
    if decoded.text() != Some(text) || decoded.packet.channel != channel.hash() {
        return Err("ha fallat la verificació local del missatge Meshtastic".into());
    }
    Ok(frame)
}

#[cfg(feature = "thinknode-m5-p7")]
extern "C" {
    fn guaitamesh_ble_start(mode: u32, mesh_node: u32) -> i32;
    fn guaitamesh_ble_select(mode: u32);
    fn guaitamesh_ble_pairing_pin() -> u32;
    fn guaitamesh_ble_meshcore_ready() -> bool;
    fn guaitamesh_ble_meshcore_event(flags: u32);
}

#[cfg(feature = "thinknode-m5-p7")]
enum TxJob {
    Meshtastic(thinknode_m5_mt::Outgoing),
    MeshCore(thinknode_m5_meshcore::RadioFrame),
}

#[cfg(feature = "thinknode-m5-p7")]
impl TxJob {
    fn frame(&self) -> &[u8] {
        match self {
            Self::Meshtastic(item) => &item.frame,
            Self::MeshCore(frame) => frame,
        }
    }
}

fn run() -> DiagnosticResult {
    let nvs_partition = EspDefaultNvsPartition::take_with(false)?;
    #[cfg(feature = "thinknode-m5-p7")]
    let meshcore_nvs = EspDefaultNvs::new(nvs_partition.clone(), "gm-meshcore", true)?;
    #[cfg(feature = "thinknode-m5-p7")]
    thinknode_m5_owner::init(EspDefaultNvs::new(nvs_partition.clone(), "gm-meshtastic", true)?)?;
    #[cfg(feature = "thinknode-m5-p7")]
    thinknode_m5_gps::init_settings(EspDefaultNvs::new(nvs_partition.clone(), "gm-gps", true)?)?;
    *RECOVERY.lock().map_err(|_| "estat de recuperació inaccessible")? =
        Some(EspDefaultNvs::new(nvs_partition.clone(), "guaitamesh", true)?);
    let nvs = EspDefaultNvs::new(nvs_partition, "guaitamesh", true)?;
    report_boot(&nvs);
    thinknode_m5_power::init();
    #[cfg(feature = "thinknode-m5-p7")]
    thinknode_m5_store::init();
    let mut active = match nvs.get_u8("network")? {
        Some(2) => Network::Meshtastic,
        _ => Network::MeshCore,
    };
    let mut selected = active;

    let p = Peripherals::take()?;
    let mut upper = PinDriver::input(p.pins.gpio14)?;
    let mut lower = PinDriver::input(p.pins.gpio21)?;
    upper.set_pull(Pull::Up)?;
    lower.set_pull(Pull::Up)?;

    let mut i2c = I2cDriver::new(
        p.i2c0, p.pins.gpio48, p.pins.gpio47, &I2cConfig::new().baudrate(Hertz(100_000)),
    )?;
    enable_panel_supply(&mut i2c)?;
    #[cfg(feature = "thinknode-m5-p7")]
    let gps_ag3352 = thinknode_m5_gps::detect_ag3352(&mut i2c);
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
        radio.init_m5_eu_rx(&network.radio_config())?;
        radio.clear_irq(0x03ff)?;
        radio.start_rx(0)?;
        let (mode, _) = radio.get_status()?;
        if mode == 5 {
            Ok(())
        } else {
            Err(RadioError::InvalidConfig)
        }
    };
    activate_rx(&mut radio, active).map_err(radio_error)?;
    log!("GuaitaMesh P6 | arrencada | RX {}", active.label());

    #[cfg(feature = "thinknode-m5-p6tx")]
    let (meshcore_frame, meshcore_length) = meshcore_test_message()?;
    #[cfg(all(feature = "thinknode-m5-p6tx", not(feature = "thinknode-m5-p7")))]
    let meshtastic_frame = meshtastic_test_message()?;
    #[cfg(feature = "thinknode-m5-p6tx")]
    let (mut pair_since, mut released, mut attempted) = (None, false, [false; 2]);

    #[cfg(feature = "thinknode-m5-p7")]
    let app_mac = local_mac()?;
    #[cfg(feature = "thinknode-m5-p7")]
    let ble_ready = {
        let mesh_node = meshtastic_address(app_mac)?;
        thinknode_m5_mt::init(mesh_node, app_mac[5]);
        let status = unsafe { guaitamesh_ble_start(active as u32, mesh_node) };
        if status != 0 {
            log!("GuaitaMesh P7 | BLE error inici={status}");
        } else {
            thinknode_m5_meshcore::init(meshcore_nvs)?;
        }
        // Amb el Bluetooth actiu, esp_fill_random és un generador de maquinari.
        thinknode_m5_owner::ensure_identity();
        status == 0
    };

    #[cfg(not(feature = "thinknode-m5-p7"))]
    let table = RxChannelTable::with_default_longfast();
    #[cfg(feature = "thinknode-m5-p7")]
    let mut duty = Box::new(thinknode_m5_airtime::DutyCycle::new());
    #[cfg(feature = "thinknode-m5-p7")]
    let mut duty_saved = {
        // Recuperació conservadora del temps a l'aire de l'última hora.
        let restored = nvs.get_u32("duty-v1")?.unwrap_or(0);
        duty.restore(restored, Instant::now());
        log!("GuaitaMesh 2.0 | cicle de treball recuperat | {restored} ms usats de {} ms",
                 thinknode_m5_airtime::budget_ms());
        (duty.used_ms(), Instant::now())
    };
    #[cfg(feature = "thinknode-m5-p7")]
    let mut stack_reported = false;
    #[cfg(feature = "thinknode-m5-p7")]
    let mut announced_revision = thinknode_m5_owner::revision();
    let mut counts = [0u32; 2];
    let mut frame = vec![0xff; FRAME_BYTES];
    let mut previous = vec![0xff; FRAME_BYTES];
    let mut buttons = [Button::new(), Button::new()];
    let mut shown = None;
    let mut partials = 0;
    let mut refreshing: Option<(Instant, Duration)> = None;
    let clock = Instant::now();
    let mut boot_confirmed = false;

    #[cfg(feature = "thinknode-m5-p7")]
    let mut gps = thinknode_m5_gps::Gps::new(
        p.uart1, gps_ag3352,
        p.pins.gpio10.downgrade(), p.pins.gpio11.downgrade(), p.pins.gpio13.downgrade(),
        p.pins.gpio18.downgrade(), p.pins.gpio19.downgrade(), p.pins.gpio20.downgrade(),
    )?;
    #[cfg(feature = "thinknode-m5-p7")]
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
    #[cfg(feature = "thinknode-m5-p7")]
    let mut audible = [
        meshtastic::packet::PacketCache::new(),
        meshtastic::packet::PacketCache::new(),
    ];

    loop {
        #[cfg(feature = "thinknode-m5-p7")]
        if !stack_reported {
            stack_reported = true;
            let free = unsafe { esp_idf_sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) };
            log!("GuaitaMesh P8 | pila principal lliure mínima={free} bytes | heap lliure={} | interna={} | PSRAM={}",
                     unsafe { esp_idf_sys::esp_get_free_heap_size() },
                     unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_INTERNAL) },
                     unsafe { esp_idf_sys::heap_caps_get_free_size(esp_idf_sys::MALLOC_CAP_SPIRAM) });
        }
        #[cfg(feature = "thinknode-m5-p7")]
        if active == Network::MeshCore && radio.config.frequency != thinknode_m5_meshcore::frequency() {
            buzzer.stop()?;
            activate_rx(&mut radio, active).map_err(radio_error)?;
            log!("GuaitaMesh P7 | perfil MeshCore actiu | {} Hz", radio.config.frequency);
        }
        #[cfg(feature = "thinknode-m5-p7")]
        if active == Network::Meshtastic && radio.config.spreading_factor != thinknode_m5_owner::profile().spreading_factor() {
            buzzer.stop()?;
            activate_rx(&mut radio, active).map_err(radio_error)?;
            log!("GuaitaMesh P7 | perfil Meshtastic actiu | SF{}", radio.config.spreading_factor);
        }
        #[cfg(feature = "thinknode-m5-p7")]
        thinknode_m5_store::flush();
        #[cfg(feature = "thinknode-m5-p7")]
        thinknode_m5_mt::deliver_mailbox();
        #[cfg(feature = "thinknode-m5-p7")]
        thinknode_m5_meshcore::announce_backlog();
        #[cfg(feature = "thinknode-m5-p7")]
        if let Err(error) = gps.poll() {
            log!("GuaitaMesh 1.0 | GPS error: {error}");
        }
        #[cfg(feature = "thinknode-m5-p7")]
        let gps_view = thinknode_m5_gps::view();
        #[cfg(not(feature = "thinknode-m5-p7"))]
        let gps_view = GpsView::Off;
        let now_ms = clock.elapsed().as_millis() as u64;
        if !boot_confirmed && now_ms >= 120_000 {
            // Dos minuts sense errors: l'arrencada és bona i es reinicia el
            // comptador d'errors consecutius.
            boot_confirmed = true;
            let _ = nvs.set_u8("fails-v1", 0);
        }
        if battery_sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
            battery_sampled = Some(Instant::now());
            let external = external_power.is_high();
            if battery_was_external != Some(external) {
                // En connectar o desconnectar el USB la tensió salta: es reinicia el filtre.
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
            // Només es redibuixa quan canvia el text (cada 1 %), no per soroll de mV.
            if state.label() != battery_state.label() {
                log!("GuaitaMesh 2.0 | bateria {} | {} mV", state.label(), state.millivolts().unwrap_or(0));
            }
            if state.low() && !battery_warned {
                battery_warned = true;
                log!("GuaitaMesh 2.0 | bateria baixa");
            } else if !state.low() {
                battery_warned = false;
            }
            battery_state = state;
            thinknode_m5_power::set_battery(state);
        }
        #[cfg(feature = "thinknode-m5-p7")]
        thinknode_m5_power::set_airtime_ms(duty.used_at(Instant::now()));
        #[cfg(feature = "thinknode-m5-p7")]
        if duty_saved.1.elapsed() >= Duration::from_secs(60) {
            // La part caducada de la finestra també es reflecteix a la flash.
            let used = duty.used_at(Instant::now());
            if used != duty_saved.0 && nvs.set_u32("duty-v1", used).is_ok() {
                duty_saved.0 = used;
            }
            duty_saved.1 = Instant::now();
        }
        #[cfg(feature = "thinknode-m5-p7")]
        buzzer.tick(Instant::now())?;
        let down = [upper.is_low(), lower.is_low()];
        #[cfg(feature = "thinknode-m5-p7")]
        let pin = unsafe { guaitamesh_ble_pairing_pin() };
        #[cfg(not(feature = "thinknode-m5-p7"))]
        let pin = 0;
        #[cfg(feature = "thinknode-m5-p6tx")]
        {
            if !down[0] && !down[1] {
                released = true;
            }
            let network_index = active as usize - 1;
            if down == [true, true] && released && pin == 0 && selected == active && !attempted[network_index] {
                if pair_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
                    #[cfg(feature = "thinknode-m5-p7")]
                    buzzer.stop()?;
                    attempted[network_index] = true;
                    #[cfg(feature = "thinknode-m5-p7")]
                    let meshtastic_frame = if active == Network::Meshtastic {
                        let channel = thinknode_m5_owner::radio_channel(0).ok_or("canal primari no actiu")?;
                        Some(meshtastic_text_frame(app_mac, unsafe { esp_idf_sys::esp_random() }.max(1),
                                                  "GuaitaMesh P6 prova Meshtastic", &channel)?)
                    } else { None };
                    #[allow(unused_mut)]
                    let mut config = active.radio_config();
                    let payload = match active {
                        Network::MeshCore => {
                            #[cfg(not(feature = "thinknode-m5-p7"))]
                            { config.frequency = 869_575_000; }
                            &meshcore_frame[..meshcore_length]
                        }
                        Network::Meshtastic => {
                            #[cfg(feature = "thinknode-m5-p7")]
                            { meshtastic_frame.as_ref().unwrap().as_slice() }
                            #[cfg(not(feature = "thinknode-m5-p7"))]
                            { meshtastic_frame.as_slice() }
                        }
                    };
                    log!("GuaitaMesh P6 | TX {} | {} Hz | 0 dBm", active.label(), config.frequency);
                    let sent = radio.init_m5_eu_rx(&config)
                        .and_then(|_| radio.send_single_test_frame(payload));
                    match sent {
                        Ok(()) => log!("GuaitaMesh P6 | TX_DONE | text de prova {}", active.label()),
                        Err(error) => log!("GuaitaMesh P6 | TX fallit: {error:?}"),
                    }
                    activate_rx(&mut radio, active).map_err(radio_error)?;
                    log!("GuaitaMesh P6 | RX recuperat {}", active.label());
                }
            } else {
                pair_since = None;
            }
        }
        for (index, pressed) in down.into_iter().enumerate() {
            let event = buttons[index].sample(pressed, now_ms);
            #[cfg(feature = "thinknode-m5-p6tx")]
            if down == [true, true] {
                continue;
            }
            if pin != 0 { continue; }
            match event {
                Some(Press::Short) => selected = selected.other(),
                Some(Press::Long) if index == 0 => selected = active,
                Some(Press::Long) if selected != active => {
                    #[cfg(feature = "thinknode-m5-p7")]
                    buzzer.stop()?;
                    let transition = activate_rx(&mut radio, selected)
                        .map_err(radio_error)
                        .and_then(|_| Ok(nvs.set_u8("network", selected as u8)?));
                    match transition {
                        Ok(()) => {
                            active = selected;
                            #[cfg(feature = "thinknode-m5-p7")]
                            {
                                thinknode_m5_mt::clear_tx();
                                thinknode_m5_meshcore::clear_tx();
                                if ble_ready {
                                    unsafe { guaitamesh_ble_select(active as u32) };
                                }
                            }
                            log!("GuaitaMesh P6 | canvi confirmat | RX {}", active.label());
                        }
                        Err(error) => {
                            log!("GuaitaMesh P6 | canvi fallit: {error}");
                            activate_rx(&mut radio, active).map_err(radio_error)?;
                            selected = active;
                            log!("GuaitaMesh P6 | RX recuperat {}", active.label());
                        }
                    }
                }
                _ => {}
            }
        }

        #[cfg(feature = "thinknode-m5-p7")]
        {
            if thinknode_m5_owner::reboot_due() || thinknode_m5_meshcore::reboot_due() {
                log!("GuaitaMesh P8 | reinici demanat per l’app");
                FreeRtos::delay_ms(200);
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
                let config = active.radio_config();
                let power = match job {
                    TxJob::Meshtastic(_) => thinknode_m5_owner::lora().effective_dbm(),
                    TxJob::MeshCore(_) => thinknode_m5_meshcore::tx_power(),
                };
                let frame = job.frame();
                let airtime = thinknode_m5_airtime::airtime_ms(
                    config.spreading_factor, thinknode_m5_airtime::bandwidth_hz(config.bandwidth),
                    config.coding_rate, config.preamble_length, frame.len());
                let error = if !duty.try_reserve(airtime, Instant::now()) {
                    log!("GuaitaMesh P8 | TX ajornat pel cicle de treball del 10 % | {} ms usats", duty.used_ms());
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
                            log!("GuaitaMesh P8 | TX_DONE {} | bytes={} | {} dBm | {} ms",
                                     active.label(), frame.len(), power, airtime);
                            0
                        }
                        Err(error) => {
                            log!("GuaitaMesh P8 | TX {} fallit: {error:?}", active.label());
                            32
                        }
                    }
                };
                match job {
                    TxJob::Meshtastic(item) => thinknode_m5_mt::tx_done(item, error),
                    TxJob::MeshCore(_) => thinknode_m5_meshcore::tx_done(error == 0),
                }
            }
        }

        match radio.check_rx() {
            Ok(Some((data, _rssi, _snr))) => {
                #[cfg(feature = "thinknode-m5-p7")]
                let mut audible_id = None;
                let recognized = match active {
                    Network::MeshCore => Frame::parse(&data).is_ok_and(|frame| {
                        #[cfg(feature = "thinknode-m5-p7")]
                        {
                            let path = if frame.route == 1 { frame.path.len().min(255) as u8 } else { 0xff };
                            if let Some(received) = thinknode_m5_meshcore::receive(frame, _snr, path) {
                                audible_id = received.audible;
                                if received.push && ble_ready && unsafe { guaitamesh_ble_meshcore_ready() } {
                                    unsafe { guaitamesh_ble_meshcore_event(8) };
                                }
                            }
                        }
                        frame.verify_advert().is_ok_and(|advert| advert.is_some())
                    }),
                    #[cfg(feature = "thinknode-m5-p7")]
                    Network::Meshtastic => {
                        let outcome = thinknode_m5_mt::on_rx(&data, _rssi, _snr);
                        audible_id = outcome.audible;
                        outcome.recognized
                    }
                    #[cfg(not(feature = "thinknode-m5-p7"))]
                    Network::Meshtastic => decode_lora_frame(&data, &table).is_ok_and(|frame| frame.portnum != meshtastic::PortNum::Unknown),

                };
                #[cfg(feature = "thinknode-m5-p7")]
                if let Some((origin, id)) = audible_id {
                    let cache = &mut audible[active as usize - 1];
                    let seconds = (now_ms / 1000) as u32;
                    cache.clear_old(seconds, 120);
                    if !cache.check_and_add(origin, id, seconds) && buzzer.notify(Instant::now())? {
                        log!("GuaitaMesh P7 | avís sonor {}", active.label());
                    }
                }
                if recognized {
                    let count = &mut counts[active as usize - 1];
                    *count = count.saturating_add(1);
                    log!("GuaitaMesh P6 | trama {} reconeguda | total={count}", active.label());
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
        let battery_label = battery_state.label();
        if refreshing.is_none() && shown.as_ref() != Some(&(active, selected, pin, gps_view, battery_label.clone())) {
            draw(&mut frame, active, selected, pin, gps_view, battery_state);
            let dismissing_pin = pin == 0 && shown.as_ref().is_some_and(|(_, _, last_pin, _, _)| *last_pin != 0);
            let full = shown.is_none() || partials >= 8 || dismissing_pin;
            panel.start_refresh(&frame, (!full).then_some(previous.as_slice()))?;
            refreshing = Some((Instant::now(), Duration::from_millis(if full { 1500 } else { 300 })));
            partials = if full { 0 } else { partials + 1 };
            std::mem::swap(&mut frame, &mut previous);
            shown = Some((active, selected, pin, gps_view, battery_label));
        }
        FreeRtos::delay_ms(10);
    }
}

static RECOVERY: std::sync::Mutex<Option<EspDefaultNvs>> = std::sync::Mutex::new(None);
static FAILS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Causa de l'últim reinici, comptador d'arrencades i darrer error desat.
fn report_boot(nvs: &EspDefaultNvs) {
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
    let boots = nvs.get_u32("boots-v1").ok().flatten().unwrap_or(0).wrapping_add(1);
    let _ = nvs.set_u32("boots-v1", boots);
    // Cada arrencada compta com a fallida fins que porta dos minuts estable:
    // així també es comptabilitzen els panics i els gossos guardians.
    let fails = nvs.get_u8("fails-v1").ok().flatten().unwrap_or(0);
    let _ = nvs.set_u8("fails-v1", fails.saturating_add(1));
    FAILS.store(fails.saturating_add(1), std::sync::atomic::Ordering::Relaxed);
    let mut last = [0u8; 128];
    let last_error = nvs.get_str("lasterr-v1", &mut last).ok().flatten().unwrap_or("cap");
    log!("GuaitaMesh 2.0 | {} | arrencada {boots} | causa: {reason} | errors seguits: {fails} | darrer error: {last_error}",
             env!("CARGO_PKG_VERSION"));
}

/// Desa l'error i reinicia. Si l'error es repeteix en arrencades seguides,
/// s'espera més entre intents per no quedar en un bucle de reinicis ràpids.
fn recover(error: &str) -> ! {
    log!("GuaitaMesh 2.0 | error: {error}");
    let fails = FAILS.load(std::sync::atomic::Ordering::Relaxed);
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
    log!("GuaitaMesh 2.0 | reinici en {wait_s} s (errors seguits: {fails})");
    FreeRtos::delay_ms(wait_s * 1000);
    unsafe { esp_idf_sys::esp_restart() };
    #[allow(clippy::empty_loop)]
    loop {}
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        recover(&error.to_string());
    }
    recover("el bucle principal ha acabat");
}
