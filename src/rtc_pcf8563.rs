//! Rellotge de bateria PCF8563 del ThinkNode M5 (lògica pura, provable al PC).
//!
//! Registres 0x02–0x08 en BCD: segons (bit 7 = VL, l'oscil·lador s'ha aturat i
//! l'hora no és fiable), minuts, hores, dia, dia de la setmana, mes (bit 7 =
//! segle) i any (00–99, 2000–2099). Com el firmware oficial (`src/gps/RTC.cpp`),
//! una hora amb VL o anterior a la data de compilació no es fa servir.

pub const ADDRESS: u8 = 0x51;
pub const FIRST_REGISTER: u8 = 0x02;

fn bcd(value: u8) -> Option<u32> {
    let (high, low) = (value >> 4, value & 0x0f);
    (high <= 9 && low <= 9).then(|| u32::from(high) * 10 + u32::from(low))
}

fn to_bcd(value: u32) -> u8 {
    (((value / 10) << 4) | (value % 10)) as u8
}

/// Hora UTC dels registres 0x02–0x08, o `None` si no és fiable.
pub fn decode(registers: &[u8; 7], not_before: u32) -> Option<u32> {
    if registers[0] & 0x80 != 0 {
        return None; // VL: s'ha perdut l'alimentació de l'oscil·lador.
    }
    let second = bcd(registers[0] & 0x7f)?;
    let minute = bcd(registers[1] & 0x7f)?;
    let hour = bcd(registers[2] & 0x3f)?;
    let day = bcd(registers[3] & 0x3f)?;
    let month = bcd(registers[5] & 0x1f)?;
    let year = 2000 + i64::from(bcd(registers[6])?);
    if second > 59 || minute > 59 || hour > 23 || !(1..=31).contains(&day) || !(1..=12).contains(&month) {
        return None;
    }
    let days = crate::clock::days_from_civil(year, month, day);
    let epoch = u32::try_from(days * 86_400 + i64::from(hour * 3600 + minute * 60 + second)).ok()?;
    (epoch >= not_before).then_some(epoch)
}

/// Registres 0x02–0x08 per a una hora UTC (VL = 0, segle 20xx).
pub fn encode(epoch: u32) -> Option<[u8; 7]> {
    let days = i64::from(epoch / 86_400);
    let (year, month, day) = crate::clock::civil_from_days(days);
    if !(2000..=2099).contains(&year) {
        return None;
    }
    let seconds = epoch % 86_400;
    let weekday = ((days + 4).rem_euclid(7)) as u32; // 0 = diumenge.
    Some([
        to_bcd(seconds % 60), to_bcd(seconds % 3600 / 60), to_bcd(seconds / 3600), to_bcd(day),
        to_bcd(weekday), to_bcd(month), to_bcd((year - 2000) as u32),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_known_date() {
        // 2026-12-14 09:58:07 UTC, dilluns.
        let epoch = 1_797_242_287;
        let registers = encode(epoch).unwrap();
        assert_eq!(registers, [0x07, 0x58, 0x09, 0x14, 0x01, 0x12, 0x26]);
        assert_eq!(decode(&registers, 0), Some(epoch));
        for epoch in [946_684_800u32, 1_709_164_800, 4_102_444_799] {
            assert_eq!(decode(&encode(epoch).unwrap(), 0), Some(epoch), "{epoch}");
        }
    }

    #[test]
    fn rejects_untrusted_times() {
        let mut registers = encode(1_797_242_287).unwrap();
        assert_eq!(decode(&registers, 1_797_242_288), None, "anterior a la compilació");
        registers[0] |= 0x80;
        assert_eq!(decode(&registers, 0), None, "VL: oscil·lador aturat");
        assert_eq!(decode(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x13, 0x26], 0), None, "mes 13");
        assert_eq!(decode(&[0x0a, 0x00, 0x00, 0x01, 0x00, 0x01, 0x26], 0), None, "BCD invàlid");
        assert_eq!(encode(4_102_444_800), None, "2100 no cap");
    }
}
