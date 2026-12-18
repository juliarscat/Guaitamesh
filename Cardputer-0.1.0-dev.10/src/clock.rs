//! Hora local Europe/Madrid (CET/CEST) a partir d'UTC, sense base de dades de
//! zones: regla de la UE vigent (Directiva 2000/84/CE). L'horari d'estiu
//! comença l'últim diumenge de març a la 01:00 UTC i acaba l'últim diumenge
//! d'octubre a la 01:00 UTC.

/// Data civil (any, mes, dia) d'un nombre de dies des de 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Dia (des de 1970) de l'últim diumenge d'un mes.
fn last_sunday(year: i64, month: u32) -> i64 {
    let next = if month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, month + 1, 1) };
    let last = next - 1;
    // 1970-01-01 era dijous (4); diumenge = 0.
    let weekday = (last + 4).rem_euclid(7);
    last - weekday
}

/// Desplaçament de Madrid (segons) per a un instant UTC.
pub fn madrid_offset(epoch: u32) -> i64 {
    let epoch = i64::from(epoch);
    let (year, _, _) = civil_from_days(epoch.div_euclid(86_400));
    let start = last_sunday(year, 3) * 86_400 + 3600;
    let end = last_sunday(year, 10) * 86_400 + 3600;
    if (start..end).contains(&epoch) { 7200 } else { 3600 }
}

/// Hora local: (any, mes, dia, hora, minut, és horari d'estiu).
pub fn madrid(epoch: u32) -> (i64, u32, u32, u32, u32, bool) {
    let offset = madrid_offset(epoch);
    let local = i64::from(epoch) + offset;
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    let seconds = local.rem_euclid(86_400);
    (year, month, day, (seconds / 3600) as u32, ((seconds % 3600) / 60) as u32, offset == 7200)
}

/// «14:05» en hora local.
pub fn hhmm(epoch: u32) -> String {
    let (_, _, _, hour, minute, _) = madrid(epoch);
    format!("{hour:02}:{minute:02}")
}

/// «13/12 14:05» en hora local.
pub fn short_date_time(epoch: u32) -> String {
    let (_, month, day, hour, minute, _) = madrid(epoch);
    format!("{day:02}/{month:02} {hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dst_transitions_2026() {
        // 2026: l'estiu comença el 29 de març i acaba el 25 d'octubre (01:00 UTC).
        let before = days_from_civil(2026, 3, 29) as u32 * 86_400 + 3599;
        assert_eq!(madrid_offset(before), 3600);
        assert_eq!(madrid_offset(before + 1), 7200);
        let autumn = days_from_civil(2026, 10, 25) as u32 * 86_400 + 3600;
        assert_eq!(madrid_offset(autumn - 1), 7200);
        assert_eq!(madrid_offset(autumn), 3600);
    }

    #[test]
    fn local_formatting() {
        // 2026-12-13 21:30:00 UTC = 22:30 a Madrid (hivern).
        let epoch = days_from_civil(2026, 12, 13) as u32 * 86_400 + 21 * 3600 + 30 * 60;
        assert_eq!(hhmm(epoch), "22:30");
        assert_eq!(short_date_time(epoch), "13/12 22:30");
        // Estiu: 2026-07-01 10:00 UTC = 12:00.
        let summer = days_from_civil(2026, 7, 1) as u32 * 86_400 + 10 * 3600;
        assert_eq!(hhmm(summer), "12:00");
        // Canvi de dia per la zona: 23:30 UTC del 31/12 → 00:30 de l'1/1.
        let new_year = days_from_civil(2026, 12, 31) as u32 * 86_400 + 23 * 3600 + 30 * 60;
        assert_eq!(madrid(new_year).0, 2027);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }
}
