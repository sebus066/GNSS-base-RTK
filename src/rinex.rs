//! Écriture RINEX 3.04 : en-têtes, époques d'observation, éphémérides et noms de fichiers.
//!
//! Conventions retenues :
//! - les époques d'observation sont en temps GPS (en-tête `TIME OF FIRST OBS ... GPS`) ;
//! - les noms de fichiers et le découpage par période sont en UTC ;
//! - les éphémérides GPS, QZSS et Galileo sont datées en temps de leur système, BeiDou en BDT,
//!   GLONASS en UTC ;
//! - une observation absente est écrite comme une zone blanche de 16 caractères.

use crate::config::Config;
use crate::ephemeris::{Ephemeris, Glonass, Kepler};
use crate::gnss::{signal_specs, Constellation};
use crate::gnss_time::{
    calendar_at, gps_week, nearest_gps_ms_of_day, resolve_week, Calendar, BDS_WEEK_OFFSET,
    GLONASS_AHEAD_OF_UTC_MS, GPS_MINUS_BDT_MS, GPS_MINUS_UTC_MS, MS_PER_WEEK,
};

/// Version de format écrite dans les en-têtes.
pub const VERSION: &str = "3.04";
/// Secondes intercalaires entre GPS et UTC, écrites dans l'en-tête.
const LEAP_SECONDS: i64 = GPS_MINUS_UTC_MS / 1_000;

/// Station telle qu'elle apparaît dans les en-têtes et les noms de fichiers.
#[derive(Debug, Clone, PartialEq)]
pub struct Station {
    /// Nom du marqueur (`MARKER NAME`).
    pub marker: String,
    /// Quatre caractères du nom de fichier (SSSS), complétés par `X` si besoin.
    pub code4: String,
    /// Code pays à trois lettres (CCC), `XXX` si inconnu.
    pub country: String,
    pub receiver: String,
    pub antenna: String,
    /// Position de référence en ECEF (mètres), si connue.
    pub approx_xyz: Option<[f64; 3]>,
}

impl Station {
    pub fn from_config(cfg: &Config) -> Self {
        let marker = cfg.station.name.clone();
        let mut code4: String = marker
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(4)
            .collect::<String>()
            .to_ascii_uppercase();
        while code4.len() < 4 {
            code4.push('X');
        }
        let approx_xyz = match (
            cfg.station.latitude,
            cfg.station.longitude,
            cfg.station.height_m,
        ) {
            (Some(lat), Some(lon), Some(h)) => Some(geodetic_to_ecef(lat, lon, h)),
            _ => None,
        };
        Self {
            marker,
            code4,
            country: cfg.rinex.country.clone(),
            receiver: non_empty(&cfg.receiver.receiver_model),
            antenna: non_empty(&cfg.receiver.antenna_model),
            approx_xyz,
        }
    }
}

fn non_empty(text: &str) -> String {
    if text.trim().is_empty() {
        "UNKNOWN".to_string()
    } else {
        text.to_string()
    }
}

/// Coordonnées ECEF WGS 84 (mètres) d'une position géodésique (degrés, mètres).
pub fn geodetic_to_ecef(lat_deg: f64, lon_deg: f64, height_m: f64) -> [f64; 3] {
    const A: f64 = 6_378_137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    let e2 = F * (2.0 - F);
    let (lat, lon) = (lat_deg.to_radians(), lon_deg.to_radians());
    let (s, c) = lat.sin_cos();
    let n = A / (1.0 - e2 * s * s).sqrt();
    [
        (n + height_m) * c * lon.cos(),
        (n + height_m) * c * lon.sin(),
        (n * (1.0 - e2) + height_m) * s,
    ]
}

/// Nature du fichier : observations (`MO`) ou navigation (`MN`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Observation,
    Navigation,
}

/// Observation d'un signal : pseudo-distance (m), phase en cycles, indicateur LLI, C/N0 (dB-Hz).
#[derive(Debug, Clone, PartialEq)]
pub struct ObsSignal {
    pub pseudorange_m: Option<f64>,
    pub phase_cycles: Option<f64>,
    pub lli: u8,
    pub snr_dbhz: Option<f64>,
}

/// Observations d'un satellite à une époque. `signals` suit l'ordre de `signal_specs`.
#[derive(Debug, Clone, PartialEq)]
pub struct ObsSat {
    pub constellation: Constellation,
    pub prn: u8,
    pub signals: Vec<Option<ObsSignal>>,
}

/// Types d'observation RINEX d'une constellation : C, L et S pour chaque signal.
pub fn obs_codes(constellation: Constellation) -> Vec<String> {
    signal_specs(constellation)
        .iter()
        .flat_map(|spec| ['C', 'L', 'S'].map(|kind| format!("{kind}{}", spec.code)))
        .collect()
}

/// Une ligne d'en-tête : contenu sur 60 colonnes, puis libellé sur les colonnes 61 à 80.
fn header_line(content: &str, label: &str) -> String {
    format!("{content:<60}{label:<20}\n")
}

fn program_line(now_gps_ms: i64) -> String {
    let utc = calendar_at(now_gps_ms, GPS_MINUS_UTC_MS);
    let date = format!(
        "{:04}{:02}{:02} {:02}{:02}{:02} UTC",
        utc.year, utc.month, utc.day, utc.hour, utc.minute, utc.second as u32
    );
    header_line(
        &format!("{:<20}{:<20}{:<20}", "gnss-base-rtk", "", date),
        "PGM / RUN BY / DATE",
    )
}

/// En-tête d'un fichier d'observations.
pub fn obs_header(
    station: &Station,
    interval_s: f64,
    first_gps_ms: i64,
    now_gps_ms: i64,
) -> String {
    let mut out = String::new();
    out += &header_line(
        &format!(
            "{:>9}{:11}{:<20}{:<20}",
            VERSION, "", "OBSERVATION DATA", "M (MIXED)"
        ),
        "RINEX VERSION / TYPE",
    );
    out += &program_line(now_gps_ms);
    out += &header_line(&station.marker, "MARKER NAME");
    out += &header_line(
        &format!("{:<20}{:<40}", "UNKNOWN", "UNKNOWN"),
        "OBSERVER / AGENCY",
    );
    out += &header_line(
        &format!("{:<20}{:<20}{:<20}", "UNKNOWN", station.receiver, "UNKNOWN"),
        "REC # / TYPE / VERS",
    );
    out += &header_line(
        &format!("{:<20}{:<20}", "UNKNOWN", station.antenna),
        "ANT # / TYPE",
    );
    if let Some([x, y, z]) = station.approx_xyz {
        out += &header_line(&format!("{x:14.4}{y:14.4}{z:14.4}"), "APPROX POSITION XYZ");
    }
    for constellation in Constellation::OBSERVED {
        out += &sys_lines(constellation);
    }
    out += &header_line(&format!("{interval_s:10.3}"), "INTERVAL");
    let first = calendar_at(first_gps_ms, 0);
    out += &header_line(
        &format!(
            "{:6}{:6}{:6}{:6}{:6}{:13.7}{:5}{:3}",
            first.year, first.month, first.day, first.hour, first.minute, first.second, "", "GPS"
        ),
        "TIME OF FIRST OBS",
    );
    out += &header_line(&format!("{LEAP_SECONDS:6}"), "LEAP SECONDS");
    out += &header_line("", "END OF HEADER");
    out
}

/// Lignes `SYS / # / OBS TYPES` d'une constellation (13 types au plus par ligne).
fn sys_lines(constellation: Constellation) -> String {
    let codes = obs_codes(constellation);
    let mut out = String::new();
    if codes.is_empty() {
        return out;
    }
    for (i, chunk) in codes.chunks(13).enumerate() {
        let prefix = if i == 0 {
            format!("{}  {:3}", constellation.letter(), codes.len())
        } else {
            " ".repeat(6)
        };
        out += &header_line(
            &format!("{prefix} {}", chunk.join(" ")),
            "SYS / # / OBS TYPES",
        );
    }
    out
}

/// En-tête d'un fichier de navigation (éphémérides mélangées).
pub fn nav_header(now_gps_ms: i64) -> String {
    let mut out = String::new();
    out += &header_line(
        &format!(
            "{:>9}{:11}{:<20}{:<20}",
            VERSION, "", "N: GNSS NAV DATA", "M: MIXED"
        ),
        "RINEX VERSION / TYPE",
    );
    out += &program_line(now_gps_ms);
    out += &header_line(&format!("{LEAP_SECONDS:6}"), "LEAP SECONDS");
    out += &header_line("", "END OF HEADER");
    out
}

/// Enregistrement d'une époque : ligne `>` puis une ou plusieurs lignes par satellite.
/// Les satellites sans aucune observation sont omis.
pub fn epoch_record(gps_ms: i64, sats: &[ObsSat]) -> String {
    let written: Vec<&ObsSat> = sats
        .iter()
        .filter(|sat| sat.signals.iter().any(Option::is_some))
        .collect();
    let c = calendar_at(gps_ms, 0);
    let mut out = format!(
        "> {:4} {:02} {:02} {:02} {:02}{:11.7}  0{:3}\n",
        c.year,
        c.month,
        c.day,
        c.hour,
        c.minute,
        c.second,
        written.len()
    );
    for sat in written {
        let values = sat_values(sat);
        for (i, chunk) in values.chunks(5).enumerate() {
            let label = if i == 0 {
                format!("{}{:02}", sat.constellation.letter(), sat.prn)
            } else {
                " ".repeat(3)
            };
            out += &label;
            out.extend(chunk.iter().map(String::as_str));
            out.push('\n');
        }
    }
    out
}

/// Valeurs d'un satellite dans l'ordre des types : C, L, S pour chaque signal.
fn sat_values(sat: &ObsSat) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..signal_specs(sat.constellation).len() {
        let signal = sat.signals.get(i).and_then(Option::as_ref);
        out.push(obs_field(signal.and_then(|s| s.pseudorange_m), 0));
        out.push(obs_field(
            signal.and_then(|s| s.phase_cycles),
            signal.map_or(0, |s| s.lli),
        ));
        out.push(obs_field(signal.and_then(|s| s.snr_dbhz), 0));
    }
    out
}

/// Une observation sur 16 caractères : F14.3, indicateur LLI (1 caractère), indicateur de signal (vide).
fn obs_field(value: Option<f64>, lli: u8) -> String {
    match value {
        Some(v) => {
            let flag = if lli > 0 {
                char::from(b'0' + lli.min(9))
            } else {
                ' '
            };
            format!("{v:14.3}{flag} ")
        }
        None => " ".repeat(16),
    }
}

/// Enregistrement de navigation d'une éphéméride.
pub fn nav_record(eph: &Ephemeris, now_gps_ms: i64) -> String {
    match eph {
        Ephemeris::Orbit(k) => kepler_record(k, now_gps_ms),
        Ephemeris::Glonass(g) => glonass_record(g, now_gps_ms),
    }
}

/// Nombre à deux chiffres précédé d'un espace (format I3 de RINEX).
fn field2(v: u32) -> String {
    format!(" {v:02}")
}

/// Valeur au format D19.12 de RINEX (exposant en D, sur 19 caractères).
pub fn d19(value: f64) -> String {
    if value == 0.0 {
        return " 0.000000000000D+00".to_string();
    }
    let sign = if value < 0.0 { '-' } else { ' ' };
    let magnitude = value.abs();
    let mut exp = magnitude.log10().floor() as i32;
    let mut mantissa = format!("{:.12}", magnitude / 10f64.powi(exp));
    if mantissa.starts_with("10") {
        exp += 1;
        mantissa = format!("{:.12}", magnitude / 10f64.powi(exp));
    }
    format!("{sign}{mantissa}D{exp:+03}")
}

/// Ligne de quatre valeurs d'orbite : trois espaces puis quatre D19.12.
fn orbit_line(values: [f64; 4]) -> String {
    let fields: String = values.iter().map(|v| d19(*v)).collect();
    format!("   {fields}\n")
}

/// Date d'une éphéméride : temps GPS de l'instant, échelle de décalage (0, ou BDT).
fn kepler_epoch(k: &Kepler, now_gps_ms: i64) -> (i64, i64, i64) {
    let now_week = gps_week(now_gps_ms);
    let (week_gps, offset_ms) = match k.system {
        Constellation::Galileo => (resolve_week(k.week, 4_096, now_week), 0),
        // Numéro BDS + 1356 = semaine GPS équivalente, modulo 8192.
        Constellation::Beidou => (
            resolve_week(k.week + BDS_WEEK_OFFSET, 8_192, now_week),
            GPS_MINUS_BDT_MS,
        ),
        _ => (resolve_week(k.week, 1_024, now_week), 0),
    };
    let toc_gps = week_gps * MS_PER_WEEK + (k.toc_s * 1_000.0).round() as i64 + offset_ms;
    // Semaine affichée : BDT utilise la numérotation BDS.
    let week_shown = if k.system == Constellation::Beidou {
        week_gps - BDS_WEEK_OFFSET
    } else {
        week_gps
    };
    (toc_gps, offset_ms, week_shown)
}

fn kepler_record(k: &Kepler, now_gps_ms: i64) -> String {
    let (toc_gps, offset_ms, week) = kepler_epoch(k, now_gps_ms);
    let cal = calendar_at(toc_gps, offset_ms);
    let mut out = format!(
        "{}{:02}{:5}{}{}{}{}{}",
        k.system.letter(),
        k.prn,
        cal.year,
        field2(cal.month),
        field2(cal.day),
        field2(cal.hour),
        field2(cal.minute),
        field2(cal.second as u32),
    );
    out += &format!("{}{}{}\n", d19(k.af0), d19(k.af1), d19(k.af2));
    let orbit: [[f64; 4]; 7] = match k.system {
        Constellation::Galileo => [
            [f64::from(k.iode), k.crs, k.dn, k.m0],
            [k.cuc, k.e, k.cus, k.sqrt_a],
            [k.toe_s, k.cic, k.omega0, k.cis],
            [k.i0, k.crc, k.omega, k.omega_dot],
            [k.idot, 0.0, week as f64, 0.0],
            [f64::from(k.accuracy), f64::from(k.health), k.tgd1, k.tgd2],
            [k.toc_s, 0.0, 0.0, 0.0],
        ],
        Constellation::Beidou => [
            [f64::from(k.iode), k.crs, k.dn, k.m0],
            [k.cuc, k.e, k.cus, k.sqrt_a],
            [k.toe_s, k.cic, k.omega0, k.cis],
            [k.i0, k.crc, k.omega, k.omega_dot],
            [k.idot, 0.0, week as f64, 0.0],
            [f64::from(k.accuracy), f64::from(k.health), k.tgd1, k.tgd2],
            [k.toc_s, f64::from(k.iodc), 0.0, 0.0],
        ],
        _ => [
            [f64::from(k.iode), k.crs, k.dn, k.m0],
            [k.cuc, k.e, k.cus, k.sqrt_a],
            [k.toe_s, k.cic, k.omega0, k.cis],
            [k.i0, k.crc, k.omega, k.omega_dot],
            [k.idot, 0.0, week as f64, 0.0],
            [
                f64::from(k.accuracy),
                f64::from(k.health),
                k.tgd1,
                f64::from(k.iodc),
            ],
            [k.toc_s, 0.0, 0.0, 0.0],
        ],
    };
    for line in orbit {
        out += &orbit_line(line);
    }
    out
}

fn glonass_record(g: &Glonass, now_gps_ms: i64) -> String {
    // tb est en quarts d'heure à partir de UTC(SU)+3 h : on repasse en UTC puis en temps GPS.
    let utc_tod_ms = i64::from(g.tb) * 900_000 - GLONASS_AHEAD_OF_UTC_MS;
    let gps_ms = nearest_gps_ms_of_day(utc_tod_ms + GPS_MINUS_UTC_MS, now_gps_ms);
    let cal: Calendar = calendar_at(gps_ms, GPS_MINUS_UTC_MS);
    let mut out = format!(
        "R{:02}{:5}{}{}{}{}{}{}{}{}",
        g.slot,
        cal.year,
        field2(cal.month),
        field2(cal.day),
        field2(cal.hour),
        field2(cal.minute),
        field2(cal.second as u32),
        d19(-g.tau_n),
        d19(g.gamma),
        d19(g.tk_s),
    );
    out.push('\n');
    let [x, y, z] = g.position_km;
    let [vx, vy, vz] = g.velocity_km_s;
    let [ax, ay, az] = g.acceleration_km_s2;
    out += &orbit_line([x, vx, ax, f64::from(g.health)]);
    out += &orbit_line([y, vy, ay, f64::from(g.channel)]);
    out += &orbit_line([z, vz, az, f64::from(g.age_days)]);
    out
}

/// Nom de fichier RINEX 3 long : `SSSSMRCCC_R_YYYYDDDHHMM_PPD_IIS_TT.rnx` (UTC).
pub fn file_name(
    station: &Station,
    start: &Calendar,
    period_days: u32,
    interval_s: u32,
    kind: FileKind,
) -> String {
    let tag = match kind {
        FileKind::Observation => "MO",
        FileKind::Navigation => "MN",
    };
    format!(
        "{}00{}_R_{:04}{:03}{:02}{:02}_{:02}D_{:02}S_{tag}.rnx",
        station.code4,
        station.country,
        start.year,
        start.day_of_year,
        start.hour,
        start.minute,
        period_days,
        interval_s,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ephemeris::test_support::{frame, Part};
    use crate::ephemeris::{self};
    use crate::gnss_time::{
        calendar_of_unix_ms, gps_ms_from_unix_ms, midnight_unix_ms, MS_PER_DAY,
    };

    fn station() -> Station {
        Station {
            marker: "BASE".into(),
            code4: "BASE".into(),
            country: "FRA".into(),
            receiver: "UM980".into(),
            antenna: "TRM59800.00 NONE".into(),
            approx_xyz: Some(geodetic_to_ecef(48.853, 2.349, 35.0)),
        }
    }

    fn one_sat(constellation: Constellation, prn: u8) -> ObsSat {
        let n = signal_specs(constellation).len();
        let mut signals = vec![None; n];
        signals[0] = Some(ObsSignal {
            pseudorange_m: Some(21_135_123.456),
            phase_cycles: Some(111_000_000.5),
            lli: 1,
            snr_dbhz: Some(42.25),
        });
        ObsSat {
            constellation,
            prn,
            signals,
        }
    }

    #[test]
    fn every_header_line_is_80_columns_with_label_in_place() {
        let header = obs_header(&station(), 1.0, 1_000 * MS_PER_DAY, 1_000 * MS_PER_DAY);
        for line in header.lines() {
            assert!(line.len() <= 80, "ligne trop longue : {line:?}");
        }
        let version = header.lines().next().unwrap();
        assert!(version.starts_with("     3.04           OBSERVATION DATA    M (MIXED)"));
        assert!(version.ends_with("RINEX VERSION / TYPE"));
        assert_eq!(version.len(), 80);
        assert!(header
            .lines()
            .any(|l| l.starts_with("BASE") && l.trim_end().ends_with("MARKER NAME")));
        assert!(header
            .lines()
            .any(|l| l.trim_end().ends_with("APPROX POSITION XYZ")));
        assert_eq!(
            header.lines().last(),
            Some(&format!("{:<60}{:<20}", "", "END OF HEADER")[..])
        );
    }

    #[test]
    fn header_lists_observation_types_per_system() {
        let header = obs_header(&station(), 1.0, 0, 0);
        let gps = header
            .lines()
            .find(|l| l.starts_with("G   12 "))
            .expect("ligne GPS");
        assert!(
            gps.contains("C1C L1C S1C C2C L2C S2C C2W L2W S2W C5Q L5Q S5Q"),
            "{gps}"
        );
        assert!(header.lines().any(|l| l.starts_with("E    9 ")));
        assert!(header.lines().any(|l| l.starts_with("C    6 ")));
        // GPS : 12 types, donc une seule ligne ; GLONASS : 12 types aussi.
        assert!(!header.lines().any(|l| l.starts_with("J")));
    }

    #[test]
    fn file_names_follow_rinex3_long_convention() {
        let start = calendar_of_unix_ms(midnight_unix_ms(2026, 12, 12));
        assert_eq!(
            file_name(&station(), &start, 1, 1, FileKind::Observation),
            "BASE00FRA_R_20263460000_01D_01S_MO.rnx"
        );
        assert_eq!(
            file_name(&station(), &start, 2, 1, FileKind::Navigation),
            "BASE00FRA_R_20263460000_02D_01S_MN.rnx"
        );
    }

    /// Minuit UTC le jour donné, en ms Unix (calcul direct depuis le nombre de jours).
    fn period_start(year: i64, month: u32, day: u32) -> i64 {
        let days_since_1970 = {
            let y = if month <= 2 { year - 1 } else { year };
            let era = y.div_euclid(400);
            let yoe = y.rem_euclid(400);
            let m = i64::from(month);
            let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            era * 146_097 + doe - 719_468
        };
        days_since_1970 * MS_PER_DAY
    }

    #[test]
    fn epoch_record_has_time_line_and_satellite_lines() {
        let unix = period_start(2026, 12, 12) + 10 * 3_600_000;
        let gps = gps_ms_from_unix_ms(unix);
        let text = epoch_record(gps, &[one_sat(Constellation::Gps, 5)]);
        let mut lines = text.lines();
        let time = lines.next().unwrap();
        // GPS = UTC + 18 s : 10 h 00 min 18 s.
        assert!(
            time.starts_with("> 2026 12 12 10 00 18.0000000  0  1"),
            "{time}"
        );
        let sat = lines.next().unwrap();
        assert!(sat.starts_with("G05"));
        // Premier champ : pseudo-distance F14.3 ; puis LLI sur la phase.
        assert!(sat.contains("21135123.456"));
        assert!(sat.contains("111000000.500"));
        assert_eq!(sat.len(), 3 + 5 * 16, "5 observations par ligne");
        assert!(lines.next().is_none() || text.lines().count() >= 2);
    }

    #[test]
    fn missing_observations_are_blank_fields() {
        let mut sat = one_sat(Constellation::Gps, 7);
        sat.signals[0].as_mut().unwrap().phase_cycles = None;
        let line = epoch_record(0, &[sat]).lines().nth(1).unwrap().to_string();
        assert_eq!(line.len(), 3 + 5 * 16);
        assert_eq!(&line[3 + 16..3 + 16 * 2], " ".repeat(16));
    }

    #[test]
    fn d19_matches_rinex_fixed_format() {
        assert_eq!(d19(0.0), " 0.000000000000D+00");
        let s = d19(-1.196_468_505_636e-4);
        assert_eq!(s.len(), 19);
        assert_eq!(s, "-1.196468505636D-04");
        assert_eq!(d19(1.0).len(), 19);
        assert_eq!(d19(1.0), " 1.000000000000D+00");
    }

    #[test]
    fn gps_nav_record_has_eight_lines_of_nineteen_char_fields() {
        let gps = gps_ms_from_unix_ms(period_start(2026, 12, 12) + 6 * 3_600_000);
        let payload = gps_1019_payload();
        let eph = ephemeris::decode(&payload).unwrap();
        let text = nav_record(&eph, gps);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 8);
        // La trame de test porte une éphéméride datée du 21 octobre 2018.
        assert!(
            lines[0].starts_with("G07 2018 10 21 08 53 20"),
            "{}",
            lines[0]
        );
        assert_eq!(lines[0].len(), 23 + 3 * 19);
        for line in &lines[1..] {
            assert!(line.starts_with("   "));
            assert_eq!(line.len(), 3 + 4 * 19);
        }
    }

    #[test]
    fn glonass_record_has_four_lines_and_utc_epoch() {
        use crate::ephemeris::Glonass;
        let g = Glonass {
            slot: 5,
            channel: 5,
            tb: 40,
            tk_s: 37_230.0,
            position_km: [1.0, 2.0, 3.0],
            velocity_km_s: [0.1, 0.2, 0.3],
            acceleration_km_s2: [0.0; 3],
            health: 0,
            gamma: 0.0,
            tau_n: 1e-5,
            dtau_n: 0.0,
            age_days: 3,
        };
        let day = period_start(2026, 12, 12);
        // tb = 40 × 15 min = 10 h, en UTC+3 : 07 h UTC. Instant GPS voisin à 07 h 00 min 18 s.
        let gps = gps_ms_from_unix_ms(day + 7 * 3_600_000 + 1_000);
        let text = nav_record(&Ephemeris::Glonass(g), gps);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(
            lines[0].starts_with("R05 2026 12 12 07 00 00"),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("-1.000000000000D-05"));
    }

    fn gps_1019_payload() -> Vec<u8> {
        use Part::Twos as T;
        let bytes = frame(&[
            T(1019, 12),
            T(7, 6),
            T(1000, 10),
            T(2, 4),
            T(0, 2),
            T(0, 14),
            T(30, 8),
            T(2000, 16),
            T(0, 8),
            T(5, 16),
            T(1000, 22),
            T(30, 10),
            T(0, 16),
            T(3, 16),
            T(123_456_789, 32),
            T(0, 16),
            T(1_000_000, 32),
            T(0, 16),
            T(2_700_000_000, 32),
            T(2000, 16),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 24),
            T(0, 8),
            T(0, 6),
            T(0, 1),
            T(0, 1),
        ]);
        bytes[3..bytes.len() - 3].to_vec()
    }
}
