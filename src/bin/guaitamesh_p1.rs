mod thinknode_m5_panel;

use esp_idf_hal::{
    delay::FreeRtos,
    gpio::{InputPin, OutputPin},
    i2c::{I2cConfig, I2cDriver},
    peripherals::Peripherals,
    units::Hertz,
};
use std::time::Instant;
use thinknode_m5_panel::{enable_panel_supply, DiagnosticResult, Panel, HEIGHT, WIDTH};

fn pattern() -> Vec<u8> {
    let mut pixels = vec![0xff; WIDTH * HEIGHT / 8];
    let markers = [(8, 8, 24), (160, 8, 32), (8, 176, 12), (168, 168, 24)];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let frame = x == 0 || y == 0 || x == WIDTH - 1 || y == HEIGHT - 1;
            let arrow = (92..108).contains(&x) && (84..154).contains(&y)
                || (46..84).contains(&y) && x.abs_diff(100) <= y - 46;
            let marker = markers.iter().any(|&(left, top, size)| {
                (left..left + size).contains(&x) && (top..top + size).contains(&y)
            });
            if frame || arrow || marker {
                pixels[y * (WIDTH / 8) + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    pixels
}

fn show_pattern() -> DiagnosticResult {
    let p = Peripherals::take()?;
    println!("GuaitaMesh P1 | habilitant alimentació de pantalla");
    let mut i2c = I2cDriver::new(
        p.i2c0,
        p.pins.gpio48,
        p.pins.gpio47,
        &I2cConfig::new().baudrate(Hertz(100_000)),
    )?;
    enable_panel_supply(&mut i2c)?;

    println!("GuaitaMesh P1 | reset del SSD1681");
    let mut panel = Panel::new(
        p.spi2, p.pins.gpio38, p.pins.gpio45, p.pins.gpio39,
        p.pins.gpio40.downgrade_output(), p.pins.gpio41.downgrade_output(), p.pins.gpio42.downgrade_input(),
    )?;
    println!("GuaitaMesh P1 | refresc complet");
    panel.start_refresh(&pattern(), None)?;
    panel.finish_single_refresh()
}

fn main() {
    esp_idf_sys::link_patches();
    match show_pattern() {
        Ok(()) => println!("GuaitaMesh P1 | el controlador ha completat la seqüència"),
        Err(error) => println!("GuaitaMesh P1 | error de pantalla: {error}"),
    }
    let started = Instant::now();
    loop {
        println!("GuaitaMesh P1 | temps={} s", started.elapsed().as_secs());
        FreeRtos::delay_ms(1_000);
    }
}
