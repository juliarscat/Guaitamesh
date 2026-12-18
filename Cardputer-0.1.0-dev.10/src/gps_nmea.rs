//! Lectura de frases NMEA 0183 del GNSS del ThinkNode M5 (L76K o AG3352).
//!
//! Només s'usen GGA (posició, altitud, satèl·lits i qualitat) i RMC (data,
//! hora i validesa). Totes les frases han de tenir una suma de control vàlida.
//! Proves: `rustc --edition 2021 --test src/gps_nmea.rs && ./gps_nmea`.

/// Posició vàlida (coordenades en deumilionèsimes de grau, com Meshtastic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fix {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_m: i32,
    pub satellites: u8,
}

#[derive(Default)]
pub struct Nmea {
    line: Vec<u8>,
    /// Frases amb suma de control correcta (serveix per detectar el baud).
    pub sentences: u32,
    pub fix: Option<Fix>,
    pub satellites: u8,
    /// Hora UNIX de la darrera frase RMC vàlida.
    pub epoch: Option<u32>,
}

impl Nmea {
    pub fn new() -> Self {
        Self::default()
    }

    /// Afegeix un byte rebut. Retorna `true` quan acaba una frase vàlida.
    pub fn push(&mut self, byte: u8) -> bool {
        match byte {
            b'$' => {
                self.line.clear();
                self.line.push(byte);
                false
            }
            b'\r' | b'\n' => {
                let done = !self.line.is_empty() && self.parse();
                self.line.clear();
                done
            }
            _ if self.line.len() < 100 && !self.line.is_empty() => {
                self.line.push(byte);
                false
            }
            _ => {
                self.line.clear();
                false
            }
        }
    }

    fn parse(&mut self) -> bool {
        let Ok(line) = std::str::from_utf8(&self.line) else { return false };
        let Some(body) = line.strip_prefix('$') else { return false };
        let Some((body, checksum)) = body.split_once('*') else { return false };
        let Ok(expected) = u8::from_str_radix(checksum.trim(), 16) else { return false };
        if body.bytes().fold(0, |sum, byte| sum ^ byte) != expected {
            return false;
        }
        self.sentences = self.sentences.wrapping_add(1);
        let fields: Vec<&str> = body.split(',').collect();
        let kind = fields[0].get(2..).unwrap_or("");
        match kind {
            "GGA" if fields.len() >= 10 => {
                let quality: u8 = fields[6].parse().unwrap_or(0);
                self.satellites = fields[7].parse().unwrap_or(0);
                let position = coordinate(fields[2], fields[3], 2).zip(coordinate(fields[4], fields[5], 3));
                self.fix = match position {
                    Some((lat_e7, lon_e7)) if quality > 0 => Some(Fix {
                        lat_e7,
                        lon_e7,
                        altitude_m: fields[9].parse::<f64>().map_or(0, |metres| metres.round() as i32),
                        satellites: self.satellites,
                    }),
                    _ => None,
                };
            }
            "RMC" if fields.len() >= 10 => {
                if fields[2] == "A" {
                    self.epoch = epoch(fields[1], fields[9]);
                }
            }
            _ => {}
        }
        true
    }
}

/// `ddmm.mmmm` o `dddmm.mmmm` amb hemisferi → deumilionèsimes de grau.
fn coordinate(value: &str, hemisphere: &str, degree_digits: usize) -> Option<i32> {
    if value.len() < degree_digits + 2 {
        return None;
    }
    let degrees: f64 = value[..degree_digits].parse().ok()?;
    let minutes: f64 = value[degree_digits..].parse().ok()?;
    if minutes >= 60.0 {
        return None;
    }
    let decimal = (degrees + minutes / 60.0) * 1e7;
    let sign = match hemisphere {
        "N" | "E" => 1.0,
        "S" | "W" => -1.0,
        _ => return None,
    };
    let limit = if degree_digits == 2 { 90e7 } else { 180e7 };
    (decimal <= limit).then(|| (sign * decimal).round() as i32)
}

/// Hora `hhmmss[.ss]` i data `ddmmyy` (UTC) → segons UNIX.
fn epoch(time: &str, date: &str) -> Option<u32> {
    let number = |text: &str, range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (hour, minute, second) = (number(time, 0..2)?, number(time, 2..4)?, number(time, 4..6)?);
    let (day, month, year) = (number(date, 0..2)?, number(date, 2..4)?, 2000 + number(date, 4..6)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from civil (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u32::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(nmea: &mut Nmea, text: &str) -> u32 {
        text.bytes().filter(|byte| nmea.push(*byte)).count() as u32
    }

    #[test]
    fn parses_gga_and_rmc_with_checksums() {
        let mut nmea = Nmea::new();
        let valid = feed(&mut nmea, concat!(
            "$GPGGA,092750.000,5321.6802,N,00630.3372,W,1,8,1.03,61.7,M,55.2,M,,*76\r\n",
            "$GPRMC,092750.000,A,5321.6802,N,00630.3372,W,0.02,31.66,280511,,,A*43\r\n",
        ));
        assert_eq!(valid, 2);
        assert_eq!(nmea.fix, Some(Fix { lat_e7: 533_613_367, lon_e7: -65_056_200, altitude_m: 62, satellites: 8 }));
        assert_eq!(nmea.epoch, Some(1_306_574_870)); // 2011-05-28T09:27:50Z
    }

    #[test]
    fn rejects_bad_checksum_and_reports_no_fix() {
        let mut nmea = Nmea::new();
        assert_eq!(feed(&mut nmea, "$GPGGA,092750.000,5321.6802,N,00630.3372,W,1,8,1.03,61.7,M,55.2,M,,*77\r\n"), 0);
        assert_eq!(nmea.sentences, 0);
        // AG3352 cold start: valid sentence, no position yet.
        assert_eq!(feed(&mut nmea, "$GNGGA,,,,,,0,00,25.5,,,,,,*64\r\n"), 1);
        assert_eq!((nmea.fix, nmea.satellites, nmea.sentences), (None, 0, 1));
        // Void RMC does not set the clock.
        assert_eq!(feed(&mut nmea, "$GNRMC,,V,,,,,,,,,,N*4D\r\n"), 1);
        assert_eq!(nmea.epoch, None);
    }

    #[test]
    fn southern_and_eastern_coordinates() {
        assert_eq!(coordinate("4124.8963", "N", 2), Some(414_149_383));
        assert_eq!(coordinate("00210.2145", "E", 3), Some(21_702_417));
        assert_eq!(coordinate("3352.0000", "S", 2), Some(-338_666_667));
        assert_eq!(coordinate("4160.0000", "N", 2), None);
        assert_eq!(epoch("235959", "311225"), Some(1_767_225_599));
    }
}
