use esp_idf_hal::delay::FreeRtos;
use std::time::Instant;

fn main() {
    esp_idf_sys::link_patches();

    let started = Instant::now();
    let reset_reason = unsafe { esp_idf_sys::esp_reset_reason() };
    println!("GuaitaMesh P0 | ThinkNode M5 | reinici={reset_reason:?}");

    loop {
        println!("GuaitaMesh P0 | temps={} s", started.elapsed().as_secs());
        FreeRtos::delay_ms(1_000);
    }
}
