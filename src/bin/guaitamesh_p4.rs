mod thinknode_m5_rx;

use esp_idf_hal::delay::FreeRtos;
use guaitamesh_meshcore_wire::{Frame, TEST_ADVERT};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let valid_test = Frame::parse(TEST_ADVERT)
        .and_then(Frame::verify_advert)
        .is_ok_and(|advert| advert.is_some_and(|advert| advert.name == Some("Node de prova · M5")));
    if !valid_test {
        return Err("ha fallat el vector local MeshCore amb signatura Ed25519".into());
    }
    println!("GuaitaMesh P4 | vector MeshCore signat: verificat localment");

    let mut verified = 0u32;
    thinknode_m5_rx::listen("P4", |bytes| {
        match Frame::parse(bytes).and_then(Frame::verify_advert) {
            Ok(Some(_)) => {
                verified = verified.saturating_add(1);
                println!("GuaitaMesh P4 | anunci MeshCore verificat | total={verified}");
            }
            Ok(None) => println!("GuaitaMesh P4 | trama V1 estructural, sense autenticar"),
            Err(error) => println!("GuaitaMesh P4 | trama rebutjada: {error:?}"),
        }
    })
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        println!("GuaitaMesh P4 | error: {error}");
    }
    loop {
        FreeRtos::delay_ms(1_000);
    }
}
