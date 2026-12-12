//! Temps GNSS. Les messages RTCM donnent une heure de semaine ou de jour, jamais la date :
//! la date est retrouvée en prenant l'instant le plus proche de l'horloge système.
//! Le Raspberry Pi doit donc avoir l'heure juste (NTP ou horloge temps réel).

/// Millisecondes par jour.
pub const MS_PER_DAY: i64 = 86_400_000;
/// Millisecondes par semaine GPS.
pub const MS_PER_WEEK: i64 = 604_800_000;
/// Époque GPS (6 janvier 1980, 00:00:00 UTC) en secondes Unix.
const GPS_EPOCH_UNIX_S: i64 = 315_964_800;
/// GPS − UTC, en millisecondes (18 s depuis le 1er janvier 2017).
/// À mettre à jour si l'IERS annonce un nouveau saut de seconde.
pub const GPS_MINUS_UTC_MS: i64 = 18_000;
/// GLONASS = UTC + 3 h.
pub const GLONASS_AHEAD_OF_UTC_MS: i64 = 10_800_000;
/// BDT = GPS − 14 s.
pub const GPS_MINUS_BDT_MS: i64 = 14_000;
/// Numéro de semaine BDT = numéro de semaine GPS − 1356.
pub const BDS_WEEK_OFFSET: i64 = 1_356;

/// Instant Unix (UTC, ms) d'un temps GPS (ms depuis l'époque GPS).
pub fn utc_unix_ms_of_gps(gps_ms: i64) -> i64 {
    gps_ms + GPS_EPOCH_UNIX_S * 1_000 - GPS_MINUS_UTC_MS
}

/// Temps GPS (ms depuis l'époque GPS) correspondant à un instant Unix (ms).
pub fn gps_ms_from_unix_ms(unix_ms: i64) -> i64 {
    unix_ms - GPS_EPOCH_UNIX_S * 1_000 + GPS_MINUS_UTC_MS
}

/// Temps GPS (ms depuis l'époque GPS) dont le temps de jour vaut `tod_ms`, le plus proche de `now_gps_ms`.
pub fn nearest_gps_ms_of_day(tod_ms: i64, now_gps_ms: i64) -> i64 {
    let tod = tod_ms.rem_euclid(MS_PER_DAY);
    let today = now_gps_ms.div_euclid(MS_PER_DAY);
    (today - 1..=today + 1)
        .map(|day| day * MS_PER_DAY + tod)
        .min_by_key(|t| (t - now_gps_ms).abs())
        .unwrap_or(tod)
}

/// Numéro de semaine complet le plus proche de `now_week` dont le numéro transmis
/// (modulo `modulus`) vaut `week`.
pub fn resolve_week(week: i64, modulus: i64, now_week: i64) -> i64 {
    let diff = (week - now_week).rem_euclid(modulus);
    let centred = if diff > modulus / 2 {
        diff - modulus
    } else {
        diff
    };
    now_week + centred
}

/// Semaine GPS (numéro complet) d'un instant GPS.
pub fn gps_week(gps_ms: i64) -> i64 {
    gps_ms.div_euclid(MS_PER_WEEK)
}

/// Date et heure civiles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calendar {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: f64,
    pub day_of_year: u32,
}

/// Date et heure civiles d'un instant GPS, dans l'échelle `gps − offset_ms`
/// (0 pour GPS, `GPS_MINUS_UTC_MS` pour UTC, `GPS_MINUS_BDT_MS` pour BDT).
pub fn calendar_at(gps_ms: i64, offset_ms: i64) -> Calendar {
    calendar_of_unix_ms(gps_ms - offset_ms + GPS_EPOCH_UNIX_S * 1_000)
}

/// Date et heure civiles UTC d'un instant Unix (ms).
pub fn calendar_of_unix_ms(unix_ms: i64) -> Calendar {
    let days = unix_ms.div_euclid(MS_PER_DAY);
    let in_day = unix_ms.rem_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let day_of_year = (days - days_from_civil(year, 1, 1) + 1) as u32;
    Calendar {
        year,
        month,
        day,
        hour: (in_day / 3_600_000) as u32,
        minute: ((in_day / 60_000) % 60) as u32,
        second: (in_day % 60_000) as f64 / 1_000.0,
        day_of_year,
    }
}

/// Numéro de la période de `period_days` jours (comptée en UTC depuis 1970) qui contient l'instant Unix `unix_ms`.
pub fn period_index(unix_ms: i64, period_days: i64) -> i64 {
    unix_ms.div_euclid(period_days * MS_PER_DAY)
}

/// Minuit UTC d'une date civile, en ms Unix.
pub fn midnight_unix_ms(year: i64, month: u32, day: u32) -> i64 {
    days_from_civil(year, month, day) * MS_PER_DAY
}

/// Début (minuit UTC) de la période `index`, en ms Unix.
pub fn period_start_unix_ms(index: i64, period_days: i64) -> i64 {
    index * period_days * MS_PER_DAY
}

/// Jour civil (année, mois, jour) à partir du nombre de jours depuis le 1er janvier 1970.
/// Algorithme de H. Hinnant, calendrier grégorien proleptique.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Nombre de jours depuis le 1er janvier 1970 (inverse de `civil_from_days`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_known_dates() {
        let c = calendar_of_unix_ms(1_000_000_000_000);
        assert_eq!((c.year, c.month, c.day), (2001, 9, 9));
        assert_eq!((c.hour, c.minute), (1, 46));
        assert!((c.second - 40.0).abs() < 1e-9);
        assert_eq!(c.day_of_year, 252);
        // Époque GPS : 6 janvier 1980, et 5 janvier à 23 h 59 min 42 s en UTC.
        let gps_epoch = calendar_at(0, 0);
        assert_eq!(
            (gps_epoch.year, gps_epoch.month, gps_epoch.day),
            (1980, 1, 6)
        );
        let utc_before = calendar_at(0, GPS_MINUS_UTC_MS);
        assert_eq!(
            (utc_before.day, utc_before.hour, utc_before.minute),
            (5, 23, 59)
        );
        assert!((utc_before.second - 42.0).abs() < 1e-9);
    }

    #[test]
    fn nearest_day_picks_the_closest_instant() {
        let now = 10 * MS_PER_DAY + 23 * 3_600_000; // 23 h du jour 10
                                                    // Un temps de jour de 00 h 30 est dans une demi-journée : c'est le jour 11.
        assert_eq!(
            nearest_gps_ms_of_day(1_800_000, now),
            11 * MS_PER_DAY + 1_800_000
        );
        assert_eq!(nearest_gps_ms_of_day(now.rem_euclid(MS_PER_DAY), now), now);
    }

    #[test]
    fn week_resolution_wraps_modulo() {
        assert_eq!(resolve_week(5, 1024, 1030), 1029);
        assert_eq!(resolve_week(1030, 1024, 1030), 1030);
        assert_eq!(resolve_week(2, 8192, 8190), 8194);
    }

    #[test]
    fn periods_are_aligned_on_utc_midnight() {
        let midnight = period_start_unix_ms(19_000, 1);
        assert_eq!(period_index(midnight - 1, 1), 18_999);
        assert_eq!(period_index(midnight, 1), 19_000);
        assert_eq!(period_index(midnight + MS_PER_DAY, 2), 19_001 / 2);
        // Période de 2 jours d'indice 9 500 : elle commence au même minuit (19 000 jours).
        let c = calendar_of_unix_ms(period_start_unix_ms(9_500, 2));
        assert_eq!((c.hour, c.minute), (0, 0));
        assert_eq!(calendar_of_unix_ms(midnight).day_of_year, c.day_of_year);
    }
}
