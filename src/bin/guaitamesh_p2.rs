mod thinknode_m5_graphics;
mod thinknode_m5_menu;
mod thinknode_m5_panel;

use esp_idf_hal::{
    delay::FreeRtos,
    gpio::{InputPin, OutputPin, PinDriver, Pull},
    i2c::{I2cConfig, I2cDriver},
    peripherals::Peripherals,
    units::Hertz,
};
use std::time::{Duration, Instant};
use thinknode_m5_menu::{Button, Menu, OPTIONS};
use thinknode_m5_graphics::{rectangle, text, FRAME_BYTES};
use thinknode_m5_panel::{enable_panel_supply, DiagnosticResult, Panel};

fn draw(pixels: &mut [u8], menu: Menu) {
    pixels.fill(0xff);
    text(pixels, 10, 10, "GUAITAMESH P2", 2, true);
    rectangle(pixels, 10, 34, 180, 2, true);
    if menu.detail {
        text(pixels, 10, 53, OPTIONS[menu.selected], 2, true);
        let lines = match menu.selected {
            0 => ["DOS BOTONS", "CURT I LLARG"],
            1 => ["TINTA DIGITAL", "REFRESC I MENUS"],
            _ => ["THINKNODE M5", "PROVA LOCAL"],
        };
        for (index, line) in lines.into_iter().enumerate() {
            text(pixels, 10, 92 + index * 23, line, 2, true);
        }
        text(pixels, 10, 165, "MANTENIU EL DE DALT: ENRERE", 1, true);
    } else {
        for (index, label) in OPTIONS.into_iter().enumerate() {
            let y = 44 + 32 * index;
            let selected = index == menu.selected;
            if selected {
                rectangle(pixels, 10, y, 180, 26, true);
                text(pixels, 17, y + 6, ">", 2, false);
            }
            text(pixels, 36, y + 6, label, 2, !selected);
        }
        text(pixels, 10, 153, "CURT: DALT O BAIX", 1, true);
        text(pixels, 10, 167, "LLARG A BAIX: OBRIU", 1, true);
        text(pixels, 10, 181, "LLARG A DALT: ENRERE", 1, true);
    }
}

fn run() -> DiagnosticResult {
    let p = Peripherals::take()?;
    let mut upper = PinDriver::input(p.pins.gpio14)?;
    let mut lower = PinDriver::input(p.pins.gpio21)?;
    upper.set_pull(Pull::Up)?;
    lower.set_pull(Pull::Up)?;

    let mut i2c = I2cDriver::new(
        p.i2c0, p.pins.gpio48, p.pins.gpio47, &I2cConfig::new().baudrate(Hertz(100_000)),
    )?;
    enable_panel_supply(&mut i2c)?;
    let mut panel = Panel::new(
        p.spi2, p.pins.gpio38, p.pins.gpio45, p.pins.gpio39,
        p.pins.gpio40.downgrade_output(), p.pins.gpio41.downgrade_output(),
        p.pins.gpio42.downgrade_input(),
    )?;

    let mut buttons = [Button::new(), Button::new()];
    let mut menu = Menu::HOME;
    let mut shown = None;
    let mut frame = vec![0xff; FRAME_BYTES];
    let mut previous = vec![0xff; FRAME_BYTES];
    let mut partials = 0;
    let mut refreshing: Option<(Instant, Duration)> = None;
    let clock = Instant::now();
    println!("GuaitaMesh P2 | botons i menú actius");

    loop {
        let now_ms = clock.elapsed().as_millis() as u64;
        for (index, down) in [upper.is_low(), lower.is_low()].into_iter().enumerate() {
            if let Some(event) = buttons[index].sample(down, now_ms) {
                menu.input(index == 1, event);
                println!("GuaitaMesh P2 | botó={} | {:?} | {:?}", if index == 0 { "dalt" } else { "baix" }, event, menu);
            }
        }

        if let Some((started, minimum)) = refreshing {
            let elapsed = started.elapsed();
            if elapsed >= minimum && !panel.busy() {
                refreshing = None;
                println!("GuaitaMesh P2 | refresc acabat");
            } else if elapsed >= Duration::from_secs(8) {
                return Err("temps d'espera del refresc exhaurit".into());
            }
        }
        if refreshing.is_none() && shown != Some(menu) {
            draw(&mut frame, menu);
            let full = shown.is_none() || partials >= 8;
            panel.start_refresh(&frame, (!full).then_some(previous.as_slice()))?;
            refreshing = Some((Instant::now(), Duration::from_millis(if full { 1500 } else { 300 })));
            partials = if full { 0 } else { partials + 1 };
            std::mem::swap(&mut frame, &mut previous);
            shown = Some(menu);
            println!("GuaitaMesh P2 | refresc={} | {:?}", if full { "complet" } else { "ràpid" }, menu);
        }
        FreeRtos::delay_ms(10);
    }
}

fn main() {
    esp_idf_sys::link_patches();
    if let Err(error) = run() {
        println!("GuaitaMesh P2 | error: {error}");
    }
    loop {
        FreeRtos::delay_ms(1000);
    }
}
