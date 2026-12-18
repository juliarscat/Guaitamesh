//! Teclat de 56 tecles del Cardputer ADV: controlador TCA8418 a l'I²C intern
//! (adreça 0x34, SDA G8, SCL G9), matriu de 7 files × 8 columnes.
//!
//! Registres i disposició de les tecles contrastats amb el full de dades del
//! TCA8418 i amb el firmware Meshtastic (`src/input/CardputerKeyboard.cpp`,
//! 2.8.4). No se'n copia el codi: només les dades del maquinari.
//!
//! Modificadors: Maj (majúscules i símbols), Fn (fletxes a `;` `.` `,` `/`),
//! Alt i Opt (lletres catalanes). Funcionen mantinguts o amb una pulsació
//! abans de la tecla.

use esp_idf_hal::{delay::TickType, i2c::I2cDriver};

pub const ADDRESS: u8 = 0x34;

const REG_CFG: u8 = 0x01;
const REG_INT_STAT: u8 = 0x02;
const REG_KEY_LCK_EC: u8 = 0x03;
const REG_KEY_EVENT_A: u8 = 0x04;
const REG_GPIO_INT_EN_1: u8 = 0x1a;
const REG_KP_GPIO_1: u8 = 0x1d;
const REG_KP_GPIO_2: u8 = 0x1e;
const REG_KP_GPIO_3: u8 = 0x1f;
const REG_GPI_EM_1: u8 = 0x20;
const REG_GPIO_DIR_1: u8 = 0x23;
const REG_GPIO_INT_LVL_1: u8 = 0x26;
const REG_DEBOUNCE_DIS_1: u8 = 0x29;

const ROWS: usize = 7;
const COLUMNS: usize = 8;

const SHIFT: usize = 6;
const FN: usize = 2;
const CTRL: usize = 3;
const OPT: usize = 7;
const ALT: usize = 11;
const ESC: usize = 0;
const TAB: usize = 1;
const BACKSPACE: usize = 52;
const ENTER: usize = 54;

/// Caràcter normal i amb Maj de cada tecla (índex = fila × 8 + columna). `\0`: modificador o especial.
const KEYS: [(char, char); 56] = [
    ('`', '~'), ('\0', '\0'), ('\0', '\0'), ('\0', '\0'), ('1', '!'), ('q', 'Q'), ('\0', '\0'), ('\0', '\0'),
    ('2', '@'), ('w', 'W'), ('a', 'A'), ('\0', '\0'), ('3', '#'), ('e', 'E'), ('s', 'S'), ('z', 'Z'),
    ('4', '$'), ('r', 'R'), ('d', 'D'), ('x', 'X'), ('5', '%'), ('t', 'T'), ('f', 'F'), ('c', 'C'),
    ('6', '^'), ('y', 'Y'), ('g', 'G'), ('v', 'V'), ('7', '&'), ('u', 'U'), ('h', 'H'), ('b', 'B'),
    ('8', '*'), ('i', 'I'), ('j', 'J'), ('n', 'N'), ('9', '('), ('o', 'O'), ('k', 'K'), ('m', 'M'),
    ('0', ')'), ('p', 'P'), ('l', 'L'), (',', '<'), ('-', '_'), ('[', '{'), (';', ':'), ('.', '>'),
    ('=', '+'), (']', '}'), ('\'', '"'), ('/', '?'), ('\0', '\0'), ('\\', '|'), ('\0', '\0'), (' ', ' '),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Char(char),
    Enter,
    Backspace,
    Esc,
    Tab,
    Up,
    Down,
    Left,
    Right,
}

/// Lletres catalanes: Alt + vocal = accent obert (à è ò), Opt + vocal = tancat
/// (é í ó ú), Opt + i/u amb Maj = dièresi (ï ü). Alt + c = ç, Alt + . = punt volat (l·l).
fn catalan(base: char, alt: bool, opt: bool, shift: bool) -> Option<char> {
    let lower = match (base, alt, opt, shift) {
        ('a', true, _, _) => 'à',
        ('e', true, _, _) => 'è',
        ('o', true, _, _) => 'ò',
        ('e', false, true, _) => 'é',
        ('i', false, true, false) => 'í',
        ('i', false, true, true) => return Some('ï'),
        ('o', false, true, _) => 'ó',
        ('u', false, true, false) => 'ú',
        ('u', false, true, true) => return Some('ü'),
        ('c', true, _, _) => 'ç',
        ('.', true, _, _) => return Some('·'),
        _ => return None,
    };
    Some(if shift { lower.to_uppercase().next().unwrap_or(lower) } else { lower })
}

pub struct Keyboard {
    held: [bool; 56],
    /// Modificadors premuts i deixats anar sense cap tecla: s'apliquen a la següent.
    sticky: [bool; 56],
    used: [bool; 56],
}

impl Keyboard {
    fn write(bus: &mut I2cDriver<'_>, register: u8, value: u8) -> bool {
        bus.write(ADDRESS, &[register, value], TickType::new_millis(20).ticks()).is_ok()
    }

    fn read(bus: &mut I2cDriver<'_>, register: u8) -> Option<u8> {
        let mut value = [0];
        bus.write_read(ADDRESS, &[register], &mut value, TickType::new_millis(20).ticks()).ok().map(|_| value[0])
    }

    /// Configura la matriu 7 × 8 amb antirebots. `None` si el TCA8418 no respon.
    pub fn new(bus: &mut I2cDriver<'_>) -> Option<Self> {
        let mut ok = true;
        for offset in 0..3 {
            ok &= Self::write(bus, REG_GPIO_DIR_1 + offset, 0x00);
            ok &= Self::write(bus, REG_GPI_EM_1 + offset, 0xff);
            ok &= Self::write(bus, REG_GPIO_INT_LVL_1 + offset, 0x00);
            ok &= Self::write(bus, REG_GPIO_INT_EN_1 + offset, 0xff);
            ok &= Self::write(bus, REG_DEBOUNCE_DIS_1 + offset, 0x00);
        }
        ok &= Self::write(bus, REG_KP_GPIO_1, (1u8 << ROWS) - 1);
        ok &= Self::write(bus, REG_KP_GPIO_2, 0xff);
        ok &= Self::write(bus, REG_KP_GPIO_3, 0x00);
        ok &= Self::write(bus, REG_CFG, 0x01); // KE_IEN: esdeveniments de tecla a la cua.
        while Self::read(bus, REG_KEY_EVENT_A).is_some_and(|event| event != 0) {}
        ok &= Self::write(bus, REG_INT_STAT, 0x03);
        ok.then_some(Self { held: [false; 56], sticky: [false; 56], used: [false; 56] })
    }

    fn modifier(&self, index: usize) -> bool {
        self.held[index] || self.sticky[index]
    }

    /// Llegeix la cua del TCA8418 i la tradueix a esdeveniments.
    pub fn poll(&mut self, bus: &mut I2cDriver<'_>) -> Vec<Event> {
        let mut events = Vec::new();
        let count = Self::read(bus, REG_KEY_LCK_EC).map_or(0, |value| value & 0x0f);
        for _ in 0..count {
            let Some(raw) = Self::read(bus, REG_KEY_EVENT_A) else { break };
            let code = usize::from(raw & 0x7f);
            if code == 0 { break; }
            let (row, column) = ((code - 1) / 10, (code - 1) % 10);
            if row >= ROWS || column >= COLUMNS { continue; }
            let index = row * COLUMNS + column;
            let pressed = raw & 0x80 != 0;
            let is_modifier = matches!(index, SHIFT | FN | CTRL | OPT | ALT);
            if is_modifier {
                if pressed {
                    self.held[index] = true;
                    self.used[index] = false;
                } else {
                    self.held[index] = false;
                    // Pulsació sola: queda enganxat per a la tecla següent.
                    self.sticky[index] = !self.used[index];
                }
                continue;
            }
            if !pressed { continue; }
            for modifier in [SHIFT, FN, CTRL, OPT, ALT] {
                if self.held[modifier] { self.used[modifier] = true; }
            }
            let (shift, function, alt, opt) =
                (self.modifier(SHIFT), self.modifier(FN), self.modifier(ALT), self.modifier(OPT));
            let (base, shifted) = KEYS[index];
            let event = match index {
                ESC => if shift { Some(Event::Char('~')) } else { Some(Event::Esc) },
                TAB => Some(Event::Tab),
                BACKSPACE => Some(Event::Backspace),
                ENTER => Some(Event::Enter),
                _ if function => match base {
                    ';' => Some(Event::Up),
                    '.' => Some(Event::Down),
                    ',' => Some(Event::Left),
                    '/' => Some(Event::Right),
                    _ => None,
                },
                _ if alt || opt => catalan(base, alt, opt, shift).map(Event::Char),
                _ if base != '\0' => Some(Event::Char(if shift { shifted } else { base })),
                _ => None,
            };
            self.sticky = [false; 56];
            if let Some(event) = event { events.push(event); }
        }
        let _ = Self::write(bus, REG_INT_STAT, 0x03);
        events
    }
}
