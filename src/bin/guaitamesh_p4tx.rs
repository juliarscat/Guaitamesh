mod thinknode_m5_rx;

use esp_idf_hal::delay::FreeRtos;
use guaitamesh_meshcore_wire::{sign_direct_advert, Frame, MAX_ADVERT_FRAME};
use std::time::{SystemTime, UNIX_EPOCH};

extern "C" {
    fn bootloader_random_enable();
    fn bootloader_random_disable();
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = option_env!("GUAITAMESH_TEST_EPOCH")
        .ok_or("falta la data de la prova")?
        .parse::<u32>()?;
    let clock = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let uptime_or_utc = u32::try_from(clock.as_secs())?;
    let timestamp = if uptime_or_utc >= epoch { uptime_or_utc } else { epoch.saturating_add(uptime_or_utc.min(180)) };

    let mut seed = [0u8; 32];
    // ADC and the ESP32-S3 internal radios have not been initialized.
    unsafe {
        bootloader_random_enable();
        esp_idf_sys::esp_fill_random(seed.as_mut_ptr().cast(), seed.len());
        bootloader_random_disable();
    }
    let mut frame = [0; MAX_ADVERT_FRAME];
    let length = sign_direct_advert(&seed, timestamp, "GuaitaMesh prova", &mut frame);
    seed.fill(0);
    let length = length.map_err(|error| format!("no s'ha pogut signar: {error:?}"))?;
    let valid = Frame::parse(&frame[..length])
        .and_then(Frame::verify_advert)
        .is_ok_and(|advert| advert.is_some());
    if !valid {
        return Err("ha fallat la verificació local de l'anunci".into());
    }
    println!("GuaitaMesh P4TX | signatura de prova verificada localment");
    thinknode_m5_rx::send_test_once(&frame[..length])
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        println!("GuaitaMesh P4TX | error: {error}");
    }
    loop {
        FreeRtos::delay_ms(1000);
    }
}
