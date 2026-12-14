mod thinknode_m5_rx;

use esp_idf_hal::delay::FreeRtos;

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = thinknode_m5_rx::listen("P3", |_| {}) {
        println!("GuaitaMesh P3 | error: {error}");
    }
    loop {
        FreeRtos::delay_ms(1000);
    }
}
