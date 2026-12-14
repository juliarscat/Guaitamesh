mod thinknode_m5_rx;

use esp_idf_hal::delay::FreeRtos;
use guaitamesh_meshcore_wire::{
    channel::{decode_text, encode_text, MAX_CIPHERTEXT, MAX_GROUP_FRAME, PUBLIC_CHANNEL},
    Frame,
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let epoch = option_env!("GUAITAMESH_TEST_EPOCH")
        .ok_or("falta la data de la prova")?
        .parse::<u32>()?;
    let mut frame = [0; MAX_GROUP_FRAME];
    let length = encode_text(&PUBLIC_CHANNEL, epoch, "GuaitaMesh", "M5 prova", &mut frame)
        .map_err(|error| format!("no s'ha pogut codificar: {error:?}"))?;
    let mut clear = [0; MAX_CIPHERTEXT];
    let parsed = Frame::parse(&frame[..length]).map_err(|error| format!("trama: {error:?}"))?;
    match decode_text(parsed, &PUBLIC_CHANNEL, &mut clear) {
        Ok((_, "GuaitaMesh: M5 prova")) => println!("GuaitaMesh P4MSG | vector de text verificat"),
        _ => return Err("ha fallat la verificació local del text".into()),
    }

    thinknode_m5_rx::test_channel(&frame[..length], |data| {
        if let Ok(frame) = Frame::parse(data) {
            if let Ok((_, text)) = decode_text(frame, &PUBLIC_CHANNEL, &mut clear) {
                if text.split_once(": ").is_some_and(|(_, body)| body == "Cardputer prova") {
                    println!("GuaitaMesh P4MSG | RX prova Cardputer | text i MAC correctes");
                } else {
                    println!("GuaitaMesh P4MSG | text Public rebut | contingut omès");
                }
            }
        }
    })
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        println!("GuaitaMesh P4MSG | error: {error}");
    }
    loop {
        FreeRtos::delay_ms(1_000);
    }
}
