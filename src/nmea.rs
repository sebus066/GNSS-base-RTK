//! Lecture des phrases NMEA 0183 du récepteur : position (GGA) et satellites (GSV).
//!
//! Les phrases arrivent dans le même flux que le RTCM. Le RTCM commence par 0xD3 et les
//! phrases par `$` : les deux se séparent sans ambiguïté, et une phrase altérée est rejetée
//! par sa somme de contrôle.

use serde::Serialize;

/// Position et qualité de la solution (phrase GGA).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gga {
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt_m: Option<f64>,
    /// 0 = pas de fix, 1 = GPS, 2 = DGPS, 4 = RTK fixe, 5 = RTK flottant.
    pub fix: u8,
    pub sats_used: u8,
    pub hdop: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sentence {
    Gga(Gga),
    /// Satellites en vue pour une constellation, SNR moyen et détail de chaque satellite
    /// du message GSV (`sequence` : numéro du message dans la série, à partir de 1).
    Gsv {
        constellation: &'static str,
        in_view: u32,
        snr_avg: Option<f64>,
        sequence: u32,
        sats: Vec<SatView>,
    },
    Other,
}

/// Un satellite tel que décrit par une phrase GSV.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SatView {
    pub prn: u32,
    pub elevation: Option<u32>,
    pub azimuth: Option<u32>,
    pub snr: Option<u32>,
}

/// OU exclusif de tous les octets entre `$` et `*`.
pub fn checksum(body: &str) -> u8 {
    body.bytes().fold(0, |acc, b| acc ^ b)
}

/// Renvoie le contenu entre `$` et `*` si la somme de contrôle est correcte.
pub fn verify(line: &str) -> Option<&str> {
    let line = line.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix('$')?;
    let (body, cs) = rest.rsplit_once('*')?;
    let expected = u8::from_str_radix(cs.trim(), 16).ok()?;
    (checksum(body) == expected).then_some(body)
}

/// Interprète le contenu d'une phrase (sans `$`, sans somme de contrôle).
pub fn parse(body: &str) -> Sentence {
    let fields: Vec<&str> = body.split(',').collect();
    match body.get(2..5) {
        Some("GGA") => parse_gga(&fields).map_or(Sentence::Other, Sentence::Gga),
        Some("GSV") => parse_gsv(body, &fields).unwrap_or(Sentence::Other),
        _ => Sentence::Other,
    }
}

fn parse_gga(f: &[&str]) -> Option<Gga> {
    if f.len() < 10 {
        return None;
    }
    Some(Gga {
        lat: parse_coord(f[2], f[3], 2),
        lon: parse_coord(f[4], f[5], 3),
        fix: f[6].parse().unwrap_or(0),
        sats_used: f[7].parse().unwrap_or(0),
        hdop: f[8].parse().unwrap_or(0.0),
        alt_m: f[9].parse().ok(),
    })
}

/// `ddmm.mmmm` (ou `dddmm.mmmm`) et hémisphère -> degrés décimaux.
fn parse_coord(value: &str, hemi: &str, deg_digits: usize) -> Option<f64> {
    let deg: f64 = value.get(..deg_digits)?.parse().ok()?;
    let min: f64 = value.get(deg_digits..)?.parse().ok()?;
    let v = deg + min / 60.0;
    match hemi {
        "S" | "W" => Some(-v),
        "N" | "E" => Some(v),
        _ => None,
    }
}

fn parse_gsv(body: &str, f: &[&str]) -> Option<Sentence> {
    if f.len() < 4 {
        return None;
    }
    let in_view: u32 = f[3].parse().ok()?;
    let snrs: Vec<f64> = f[4..]
        .chunks(4)
        .filter_map(|group| group.get(3)?.parse::<f64>().ok())
        .collect();
    let snr_avg = (!snrs.is_empty()).then(|| snrs.iter().sum::<f64>() / snrs.len() as f64);
    let sequence: u32 = f[2].parse().ok()?;
    let sats = f[4..]
        .chunks(4)
        .filter_map(|g| {
            let prn = g.first()?.parse().ok()?;
            let field = |i: usize| g.get(i).and_then(|v| v.parse::<u32>().ok());
            Some(SatView {
                prn,
                elevation: field(1),
                azimuth: field(2),
                snr: field(3),
            })
        })
        .collect();
    Some(Sentence::Gsv {
        constellation: constellation(body.get(..2)?),
        in_view,
        snr_avg,
        sequence,
        sats,
    })
}

/// Nom lisible de la constellation d'après le « talker » NMEA.
pub fn constellation(talker: &str) -> &'static str {
    match talker {
        "GP" => "GPS",
        "GL" => "GLONASS",
        "GA" => "Galileo",
        "GB" | "BD" => "BeiDou",
        "GQ" => "QZSS",
        "GN" => "multi",
        _ => "autre",
    }
}

/// Découpe le flux en phrases complètes (`$...` terminées par un saut de ligne).
/// Les octets binaires du RTCM qui précèdent une phrase sont ignorés.
#[derive(Debug, Default)]
pub struct Lines {
    buf: Vec<u8>,
}

impl Lines {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            if let Some(start) = line.iter().position(|&b| b == b'$') {
                if let Ok(text) = std::str::from_utf8(&line[start..]) {
                    out.push(text.trim_end().to_string());
                }
            }
        }
        if self.buf.len() > 8192 {
            self.buf.clear();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phrase GGA de référence (somme de contrôle 47).
    const GGA: &str = "$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47";

    #[test]
    fn checksum_is_verified() {
        assert_eq!(verify(GGA), Some(&GGA[1..GGA.len() - 3]));
        let altered = GGA.replace("545.4", "545.5");
        assert_eq!(verify(&altered), None);
        assert_eq!(verify("pas une phrase"), None);
    }

    #[test]
    fn gga_gives_position_and_quality() {
        let Sentence::Gga(g) = parse(&GGA[1..GGA.len() - 3]) else {
            panic!("GGA attendue");
        };
        assert!((g.lat.unwrap() - 48.1173).abs() < 1e-4);
        assert!((g.lon.unwrap() - 11.516_666).abs() < 1e-5);
        assert_eq!(g.alt_m, Some(545.4));
        assert_eq!(g.fix, 1);
        assert_eq!(g.sats_used, 8);
        assert!((g.hdop - 0.9).abs() < 1e-9);
    }

    #[test]
    fn gga_without_fix_has_no_position() {
        let body = "GNGGA,123519,,,,,0,00,99.9,,M,,M,,";
        let Sentence::Gga(g) = parse(body) else {
            panic!("GGA attendue");
        };
        assert_eq!(g.lat, None);
        assert_eq!(g.fix, 0);
    }

    #[test]
    fn gga_southern_western_hemisphere_is_negative() {
        assert!(parse_coord("3345.000", "S", 2).unwrap() < 0.0);
        assert!(parse_coord("07015.000", "W", 3).unwrap() < 0.0);
    }

    #[test]
    fn gsv_counts_satellites_and_snr() {
        let body = "GPGSV,2,1,08,01,40,083,46,02,17,308,41,12,07,344,39,14,22,228,45";
        match parse(body) {
            Sentence::Gsv {
                constellation,
                in_view,
                snr_avg,
                sequence,
                sats,
            } => {
                assert_eq!(sequence, 2 - 1);
                assert_eq!(sats.len(), 4);
                assert_eq!(
                    sats[1],
                    SatView {
                        prn: 2,
                        elevation: Some(17),
                        azimuth: Some(308),
                        snr: Some(41)
                    }
                );
                assert_eq!(constellation, "GPS");
                assert_eq!(in_view, 8);
                assert!((snr_avg.unwrap() - 42.75).abs() < 1e-9);
            }
            other => panic!("GSV attendue, reçu {other:?}"),
        }
        assert_eq!(
            parse("GBGSV,1,1,02,01,10,020,,02,20,100,35"),
            Sentence::Gsv {
                constellation: "BeiDou",
                in_view: 2,
                snr_avg: Some(35.0),
                sequence: 1,
                sats: vec![
                    SatView {
                        prn: 1,
                        elevation: Some(10),
                        azimuth: Some(20),
                        snr: None
                    },
                    SatView {
                        prn: 2,
                        elevation: Some(20),
                        azimuth: Some(100),
                        snr: Some(35)
                    },
                ],
            }
        );
    }

    #[test]
    fn unknown_sentence_is_other() {
        assert_eq!(parse("GPRMC,123519,A"), Sentence::Other);
        assert_eq!(parse("GP"), Sentence::Other);
    }

    #[test]
    fn lines_skip_binary_before_sentence() {
        let mut lines = Lines::new();
        let mut data = vec![0xD3, 0x00, 0x13, b'\n', 0x7F];
        data.extend_from_slice(GGA.as_bytes());
        data.extend_from_slice(b"\r\n");
        let got = lines.push(&data);
        assert_eq!(got, vec![GGA.to_string()]);
    }

    #[test]
    fn lines_handle_split_chunks() {
        let mut lines = Lines::new();
        let bytes = format!("{GGA}\r\n");
        let (a, b) = bytes.as_bytes().split_at(10);
        assert!(lines.push(a).is_empty());
        assert_eq!(lines.push(b), vec![GGA.to_string()]);
    }
}
