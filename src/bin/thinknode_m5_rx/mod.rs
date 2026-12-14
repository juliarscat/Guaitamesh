#[path = "../../sx1262.rs"]
#[allow(dead_code)]
mod sx1262;

use esp_idf_hal::{
    delay::{FreeRtos, TickType},
    gpio::{Gpio0, PinDriver, Pull},
    i2c::{I2cConfig, I2cDriver},
    peripherals::Peripherals,
    spi::{config::Config, SpiDeviceDriver, SpiDriverConfig},
    units::Hertz,
};
use std::time::{Duration, Instant};
use sx1262::{RadioConfig, RadioError, Sx1262};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[allow(dead_code)]
pub fn listen(stage: &str, on_frame: impl FnMut(&[u8])) -> Result {
    radio_test(stage, on_frame, None)
}

#[cfg(feature = "thinknode-m5-p4tx")]
pub fn send_test_once(frame: &[u8]) -> Result {
    radio_test("P4TX", |_| {}, Some(frame))
}

#[cfg(feature = "thinknode-m5-p4msg")]
pub fn test_channel(frame: &[u8], on_frame: impl FnMut(&[u8])) -> Result {
    radio_test("P4MSG", on_frame, Some(frame))
}

fn radio_test(stage: &str, mut on_frame: impl FnMut(&[u8]), test_frame: Option<&[u8]>) -> Result {
    let p = Peripherals::take()?;
    let mut rail = I2cDriver::new(
        p.i2c0, p.pins.gpio48, p.pins.gpio47, &I2cConfig::new().baudrate(Hertz(100_000)),
    )?;
    let timeout = TickType::new_millis(100).ticks();
    let mut register = [0];
    rail.write_read(0x18, &[1], &mut register, timeout)?;
    rail.write(0x18, &[1, register[0] | 0x10], timeout)?;
    rail.write_read(0x18, &[3], &mut register, timeout)?;
    rail.write(0x18, &[3, register[0] & !0x10], timeout)?;

    let mut power = PinDriver::output(p.pins.gpio46)?;
    power.set_high()?;
    FreeRtos::delay_ms(30);

    let spi = SpiDeviceDriver::new_single(
        p.spi2, p.pins.gpio16, p.pins.gpio15, Some(p.pins.gpio7), Option::<Gpio0>::None,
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
    let diagnostics = stage != "P3";
    // Perfil RF per fita:
    //   P3            diagnòstic SX1262 MeshCore, SF7 CR4/8
    //   P4/P4TX/P4MSG Cardputer ADV, 869,575 MHz SF8 CR4/8 sync 0x12 (MeshCore)
    //   P5            Meshtastic LongFast EU_868: 869,525 MHz, BW 250 kHz,
    //                 SF11, CR 4/5, sync 0x2B (paraula pública de Meshtastic)
    let (sf, cr) = match stage {
        "P3" => (7, 6),
        "P5" => (11, 5),
        _ => (8, 8),
    };
    let frequency = if test_frame.is_some() {
        869_575_000
    } else if stage == "P5" {
        869_525_000
    } else {
        869_618_000
    };
    let (bandwidth, sync_word) = if stage == "P5" { (0x05, 0x2B) } else { (3, 0x12) };
    let config = RadioConfig {
        frequency,
        spreading_factor: sf,
        bandwidth,
        coding_rate: cr - 4,
        preamble_length: 16,
        crc_enabled: true,
        sync_word,
        ..RadioConfig::default()
    };

    let radio_error = |error| format!("SX1262: {error:?}");
    println!("GuaitaMesh {stage} | inicialitzant SX1262");
    radio.init_m5_eu_rx(&config).map_err(radio_error)?;
    let (standby, _) = radio.get_status().map_err(radio_error)?;
    if !matches!(standby, 2 | 3) {
        return Err(format!("s’esperava standby RC o XOSC, mode={standby}").into());
    }
    #[cfg(feature = "thinknode-m5-p4tx")]
    if let Some(frame) = test_frame.filter(|_| stage == "P4TX") {
        let mut button = PinDriver::input(p.pins.gpio21)?;
        button.set_pull(Pull::Up)?;
        println!("GuaitaMesh P4TX | preparat | 869575000 Hz | SF8 | CR4/8 | 0 dBm");
        let started = Instant::now();
        let mut released = false;
        let mut held = None;
        while started.elapsed() < Duration::from_secs(180) {
            if button.is_high() {
                released = true;
                held = None;
            } else if released && held.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(1) {
                println!("GuaitaMesh P4TX | enviant un anunci manual");
                radio.send_single_test_frame(frame).map_err(radio_error)?;
                println!("GuaitaMesh P4TX | TX_DONE | anunci únic complet");
                return Ok(());
            }
            FreeRtos::delay_ms(10);
        }
        println!("GuaitaMesh P4TX | finestra tancada sense emissió");
        return Ok(());
    }

    if diagnostics {
        radio.enable_rx_diagnostics().map_err(radio_error)?;
    }
    radio.start_rx(0).map_err(radio_error)?;
    let (rx_mode, _) = radio.get_status().map_err(radio_error)?;
    if rx_mode != 5 {
        return Err(format!("s'esperava RX, mode={rx_mode}").into());
    }
    let errors = radio.get_errors().map_err(radio_error)?;
    println!("GuaitaMesh {stage} | RX actiu | standby={standby} | mode={rx_mode} | errors=0x{errors:04x}");
    let bw_hz = if stage == "P5" { 250_000 } else { 62_500 };
    println!("GuaitaMesh {stage} | perfil RX {frequency} Hz | SF{sf} | BW{bw_hz} | CR4/{cr} | sync 0x{sync_word:02X}");

    #[cfg(feature = "thinknode-m5-p4msg")]
    let (mut button, mut held, mut released, mut sent) = {
        let mut button = PinDriver::input(p.pins.gpio21)?;
        button.set_pull(Pull::Up)?;
        (button, None, false, false)
    };

    let mut received = 0u32;
    let mut invalid = 0u32;
    let mut report = Instant::now();
    loop {
        #[cfg(feature = "thinknode-m5-p4msg")]
        if let Some(frame) = test_frame.filter(|_| stage == "P4MSG" && !sent) {
            if button.is_high() {
                released = true;
                held = None;
            } else if released && held.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(1) {
                sent = true;
                println!("GuaitaMesh P4MSG | enviant text de prova");
                radio.send_single_test_frame(frame).map_err(radio_error)?;
                println!("GuaitaMesh P4MSG | TX_DONE | text únic complet");
                radio.init_m5_eu_rx(&config).map_err(radio_error)?;
                radio.enable_rx_diagnostics().map_err(radio_error)?;
                radio.start_rx(0).map_err(radio_error)?;
            }
        }

        let packet = if diagnostics {
            let flags = radio.get_irq_status().map_err(radio_error)?;
            if flags == 0 {
                Ok(None)
            } else {
                let dio1 = radio.dio1_active();
                println!("GuaitaMesh {stage} | IRQ=0x{flags:04x} | DIO1={dio1}");
                let result = if flags & sx1262::irq::CRC_ERR != 0 {
                    Err(RadioError::CrcError)
                } else if flags & sx1262::irq::RX_DONE != 0 {
                    radio.read_packet().map(Some)
                } else {
                    Ok(None)
                };
                radio.clear_irq(flags).map_err(radio_error)?;
                result
            }
        } else {
            radio.check_rx()
        };
        match packet {
            Ok(Some((data, rssi, snr))) => {
                received = received.saturating_add(1);
                on_frame(&data);
                println!("GuaitaMesh {stage} | RX DIO1 | bytes={} | RSSI={rssi} dBm | SNR={snr} dB", data.len());
            }
            Err(RadioError::CrcError) => invalid = invalid.saturating_add(1),
            Err(error) => return Err(radio_error(error).into()),
            Ok(None) => {}
        }
        if report.elapsed() >= Duration::from_secs(3) {
            let rssi = radio.get_rssi().map_err(radio_error)?;
            println!("GuaitaMesh {stage} | escoltant | RSSI={rssi} dBm | trames={received} | CRC_err={invalid}");
            report = Instant::now();
        }
        FreeRtos::delay_ms(10);
    }
}
