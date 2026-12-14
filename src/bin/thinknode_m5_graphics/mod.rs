use super::thinknode_m5_panel::{HEIGHT, WIDTH};

const FONT: [[u8; 7]; 26] = [
    [14,17,17,31,17,17,17], [30,17,17,30,17,17,30], [14,17,16,16,16,17,14],
    [30,17,17,17,17,17,30], [31,16,16,30,16,16,31], [31,16,16,30,16,16,16],
    [14,17,16,23,17,17,15], [17,17,17,31,17,17,17], [14,4,4,4,4,4,14],
    [7,2,2,2,18,18,12], [17,18,20,24,20,18,17], [16,16,16,16,16,16,31],
    [17,27,21,21,17,17,17], [17,25,21,19,17,17,17], [14,17,17,17,17,17,14],
    [30,17,17,30,16,16,16], [14,17,17,17,21,18,13], [30,17,17,30,20,18,17],
    [15,16,16,14,1,1,30], [31,4,4,4,4,4,4], [17,17,17,17,17,17,14],
    [17,17,17,17,17,10,4], [17,17,17,21,21,21,10], [17,17,10,4,10,17,17],
    [17,17,10,4,4,4,4], [31,1,2,4,8,16,31],
];

pub const FRAME_BYTES: usize = WIDTH * HEIGHT / 8;

/// Estat del GPS que es mostra a la pantalla principal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub enum GpsView {
    Off,
    Searching,
    Fix,
}

impl GpsView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "GPS OFF",
            Self::Searching => "GPS CERCA",
            Self::Fix => "GPS FIX",
        }
    }
}

pub fn rectangle(pixels: &mut [u8], x: usize, y: usize, w: usize, h: usize, black: bool) {
    for row in y..(y + h).min(HEIGHT) {
        for column in x..(x + w).min(WIDTH) {
            let byte = &mut pixels[row * (WIDTH / 8) + column / 8];
            let mask = 0x80 >> (column % 8);
            if black {
                *byte &= !mask;
            } else {
                *byte |= mask;
            }
        }
    }
}

pub fn text(pixels: &mut [u8], x: usize, y: usize, label: &str, scale: usize, black: bool) {
    for (index, letter) in label.bytes().enumerate() {
        let glyph = match letter {
            b'A'..=b'Z' => FONT[usize::from(letter - b'A')],
            b'0' => [14, 17, 19, 21, 25, 17, 14],
            b'1' => [4, 12, 4, 4, 4, 4, 14],
            b'3' => [30, 1, 1, 14, 1, 1, 30],
            b'4' => [2, 6, 10, 18, 31, 2, 2],
            b'7' => [31, 1, 2, 4, 8, 8, 8],
            b'8' => [14, 17, 17, 14, 17, 17, 14],
            b'9' => [14, 17, 17, 15, 1, 1, 14],
            b'2' => [14, 17, 1, 2, 4, 8, 31],
            b'6' => [14, 16, 16, 30, 17, 17, 14],
            b'5' => [31, 16, 16, 30, 1, 17, 14],
            b':' => [0, 4, 4, 0, 4, 4, 0],
            b'.' => [0, 0, 0, 0, 0, 12, 12],
            b'>' => [16, 8, 4, 2, 4, 8, 16],
            b'%' => [24, 25, 2, 4, 8, 19, 3],
            b'-' => [0, 0, 0, 31, 0, 0, 0],
            b'/' => [1, 1, 2, 4, 8, 16, 16],
            _ => continue,
        };
        for (row, bits) in glyph.into_iter().enumerate() {
            for column in 0..5 {
                if bits & (0x10 >> column) != 0 {
                    rectangle(pixels, x + (index * 6 + column) * scale, y + row * scale, scale, scale, black);
                }
            }
        }
    }
}

#[path = "fonts.rs"]
pub mod fonts;
use fonts::Font;

fn set_pixel(pixels: &mut [u8], x: usize, y: usize, black: bool) {
    if x >= WIDTH || y >= HEIGHT {
        return;
    }
    let byte = &mut pixels[y * (WIDTH / 8) + x / 8];
    let mask = 0x80 >> (x % 8);
    if black { *byte &= !mask } else { *byte |= mask }
}

/// Escriu text amb un tipus de lletra Latin-1 (accents, ç, l·l). Retorna l'amplada.
/// Els caràcters fora del Latin-1 es mostren com a '?'.
pub fn draw_text(pixels: &mut [u8], x: usize, y: usize, label: &str, font: &Font, black: bool) -> usize {
    let mut column = x;
    for c in label.chars() {
        if column + font.width > WIDTH { break; }
        for (row, bits) in font.glyph(c).iter().enumerate() {
            for bit in 0..font.width {
                if bits & (0x80 >> bit) != 0 {
                    set_pixel(pixels, column + bit, y + row, black);
                }
            }
        }
        column += font.width;
    }
    column - x
}

/// Amplada en píxels d'un text.
pub fn text_width(label: &str, font: &Font) -> usize {
    label.chars().count() * font.width
}

/// Triangle ple (amunt o avall) per a les indicacions de botons.
pub fn triangle(pixels: &mut [u8], x: usize, y: usize, size: usize, up: bool, black: bool) {
    for row in 0..size {
        let span = if up { row } else { size - 1 - row };
        for column in (size - 1 - span)..=(size - 1 + span) {
            set_pixel(pixels, x + column, y + row, black);
        }
    }
}

/// Icona de bateria de 16×8 amb el nivell (0–100) o un llamp si és USB.
pub fn battery_icon(pixels: &mut [u8], x: usize, y: usize, percent: Option<u8>, external: bool, black: bool) {
    rectangle(pixels, x, y, 14, 1, black);
    rectangle(pixels, x, y + 7, 14, 1, black);
    rectangle(pixels, x, y, 1, 8, black);
    rectangle(pixels, x + 13, y, 1, 8, black);
    rectangle(pixels, x + 14, y + 2, 2, 4, black);
    if external {
        for (dx, dy) in [(7, 1), (6, 2), (5, 3), (6, 3), (7, 3), (8, 3), (7, 4), (6, 5), (5, 6)] {
            set_pixel(pixels, x + dx, y + dy, black);
        }
    } else if let Some(percent) = percent {
        let fill = (usize::from(percent.min(100)) * 10).div_ceil(100);
        rectangle(pixels, x + 2, y + 2, fill, 4, black);
    }
}
