//! Pantalla ST7789V2 de 240 × 135 del Cardputer ADV.
//!
//! Pins (M5Stack, i variant `m5stack_cardputer_adv` de Meshtastic): SCK G36,
//! MOSI G35, CS G37, DC G34, RST G33, llum G38 (que també alimenta el LED RGB).
//!
//! La interfície dibuixa en un marc d'1 bit (com al ThinkNode M5) i aquí es
//! converteix a color per franges de 16 files: no cal cap búfer sencer de
//! 65 KB. Només es tornen a enviar les franges que han canviat.

use esp_idf_hal::{
    delay::FreeRtos,
    gpio::{AnyOutputPin, Output, PinDriver},
    spi::SpiDeviceDriver,
    spi::SpiDriver,
};

pub type DiagnosticResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 135;
const STRIP: usize = 16;
/// Desplaçament de la finestra visible dins la memòria de 240 × 320 del
/// controlador, en horitzontal (rotació 1: MX | MV).
const OFFSET_X: u16 = 40;
const OFFSET_Y: u16 = 53;

/// Colors RGB565: paper clar i tinta fosca, com les captures del ThinkNode M5.
const PAPER: u16 = rgb565(232, 230, 222);
const INK: u16 = rgb565(30, 32, 38);

const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}

pub struct Panel<'d> {
    spi: SpiDeviceDriver<'d, SpiDriver<'d>>,
    dc: PinDriver<'d, AnyOutputPin, Output>,
    _reset: PinDriver<'d, AnyOutputPin, Output>,
    light: PinDriver<'d, AnyOutputPin, Output>,
    previous: Option<Vec<u8>>,
    strip: Vec<u8>,
}

impl<'d> Panel<'d> {
    pub fn new(spi: SpiDeviceDriver<'d, SpiDriver<'d>>, dc: AnyOutputPin, reset: AnyOutputPin,
               light: AnyOutputPin) -> DiagnosticResult<Self> {
        let mut reset = PinDriver::output(reset)?;
        let dc = PinDriver::output(dc)?;
        let mut light = PinDriver::output(light)?;
        light.set_low()?;
        reset.set_low()?;
        FreeRtos::delay_ms(20);
        reset.set_high()?;
        FreeRtos::delay_ms(120);
        let mut panel = Self { spi, dc, _reset: reset, light, previous: None, strip: vec![0; WIDTH * STRIP * 2] };
        panel.command(0x01, &[])?; // SWRESET
        FreeRtos::delay_ms(150);
        panel.command(0x11, &[])?; // SLPOUT
        FreeRtos::delay_ms(120);
        panel.command(0x3a, &[0x55])?; // COLMOD: 16 bits per píxel
        panel.command(0x36, &[0x60])?; // MADCTL: MX | MV (horitzontal)
        panel.command(0x21, &[])?; // INVON: panell IPS
        panel.command(0x13, &[])?; // NORON
        panel.command(0x29, &[])?; // DISPON
        FreeRtos::delay_ms(20);
        Ok(panel)
    }

    fn command(&mut self, command: u8, data: &[u8]) -> DiagnosticResult {
        self.dc.set_low()?;
        self.spi.write(&[command])?;
        if !data.is_empty() {
            self.dc.set_high()?;
            self.spi.write(data)?;
        }
        Ok(())
    }

    pub fn set_light(&mut self, on: bool) -> DiagnosticResult {
        if on { self.light.set_high()?; } else { self.light.set_low()?; }
        Ok(())
    }

    /// Envia el marc d'1 bit (0 = tinta, com al ThinkNode M5). Només les franges que han canviat.
    pub fn show(&mut self, frame: &[u8]) -> DiagnosticResult {
        let row_bytes = WIDTH / 8;
        for top in (0..HEIGHT).step_by(STRIP) {
            let rows = STRIP.min(HEIGHT - top);
            let range = top * row_bytes..(top + rows) * row_bytes;
            if self.previous.as_ref().is_some_and(|previous| previous[range.clone()] == frame[range.clone()]) {
                continue;
            }
            for row in 0..rows {
                for column in 0..WIDTH {
                    let byte = frame[(top + row) * row_bytes + column / 8];
                    let paper = byte & (0x80 >> (column % 8)) != 0;
                    let color = if paper { PAPER } else { INK };
                    let index = (row * WIDTH + column) * 2;
                    self.strip[index] = (color >> 8) as u8;
                    self.strip[index + 1] = color as u8;
                }
            }
            let (x0, x1) = (OFFSET_X, OFFSET_X + WIDTH as u16 - 1);
            let (y0, y1) = (OFFSET_Y + top as u16, OFFSET_Y + (top + rows) as u16 - 1);
            self.command(0x2a, &[(x0 >> 8) as u8, x0 as u8, (x1 >> 8) as u8, x1 as u8])?;
            self.command(0x2b, &[(y0 >> 8) as u8, y0 as u8, (y1 >> 8) as u8, y1 as u8])?;
            self.dc.set_low()?;
            self.spi.write(&[0x2c])?;
            self.dc.set_high()?;
            for chunk in self.strip[..rows * WIDTH * 2].chunks(4000) {
                self.spi.write(chunk)?;
            }
        }
        self.previous = Some(frame.to_vec());
        Ok(())
    }
}
