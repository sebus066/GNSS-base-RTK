//! Éphémérides diffusées par le récepteur : RTCM 1019 (GPS), 1020 (GLONASS), 1042 (BeiDou),
//! 1044 (QZSS) et 1046 (Galileo I/NAV).
//!
//! ATTENTION : les longueurs et l'ordre des champs suivent les interfaces de navigation
//! (GPS ICD-200, GLONASS ICD, BDS ICD, Galileo OS SIS ICD) et ma connaissance de la RTCM 10403.x.
//! Ils n'ont pas été vérifiés contre le texte de la norme ni contre une trame réelle.
//! Les champs décodés doivent être contrôlés avant tout usage scientifique (voir README).

use anyhow::{bail, Result};

use crate::bits::BitReader;
use crate::gnss::Constellation;

/// Éphéméris de type képlérien (GPS, QZSS, Galileo, BeiDou).
#[derive(Debug, Clone, PartialEq)]
pub struct Kepler {
    pub system: Constellation,
    /// Numéro RINEX : PRN GPS, numéro Galileo ou BeiDou, PRN 193 à 199 pour QZSS.
    pub prn: u8,
    /// Numéro de semaine tel que transmis (modulo 1024, 4096 ou 8192 selon le système).
    pub week: i64,
    /// Temps de référence de l'horloge, en secondes de semaine du système.
    pub toc_s: f64,
    /// Temps de référence des éphémérides, en secondes de semaine du système.
    pub toe_s: f64,
    pub af0: f64,
    pub af1: f64,
    pub af2: f64,
    pub iode: u16,
    pub iodc: u16,
    pub crs: f64,
    pub dn: f64,
    pub m0: f64,
    pub cuc: f64,
    pub e: f64,
    pub cus: f64,
    pub sqrt_a: f64,
    pub cic: f64,
    pub omega0: f64,
    pub cis: f64,
    pub i0: f64,
    pub crc: f64,
    pub omega: f64,
    pub omega_dot: f64,
    pub idot: f64,
    /// Précision orbitale : indice URA (GPS, QZSS, BeiDou) ou SISA (Galileo), tel que transmis.
    pub accuracy: u8,
    /// Santé, telle que transmise (GPS/QZSS : 6 bits ; Galileo : 6 bits combinés ; BeiDou : 1 bit).
    pub health: u8,
    /// Retard de groupe : GPS/QZSS TGD ; Galileo BGD E5a/E1 ; BeiDou TGD1 (B1/B3), en secondes.
    pub tgd1: f64,
    /// Galileo BGD E5b/E1 ; BeiDou TGD2 (B2/B3), en secondes. Zéro pour GPS et QZSS.
    pub tgd2: f64,
}

/// Éphéméride GLONASS (position, vitesse et accélération dans le repère PZ-90).
#[derive(Debug, Clone, PartialEq)]
pub struct Glonass {
    /// Numéro d'emplacement du satellite (1 à 24).
    pub slot: u8,
    /// Numéro de canal de fréquence k (−7 à 6).
    pub channel: i8,
    /// Temps de l'éphéméride tb, en quarts d'heure depuis le début du jour (UTC(SU) + 3 h).
    pub tb: u32,
    /// Temps de référence de la trame, en secondes depuis le début du jour.
    pub tk_s: f64,
    /// Position en kilomètres.
    pub position_km: [f64; 3],
    /// Vitesse en kilomètres par seconde.
    pub velocity_km_s: [f64; 3],
    /// Accélération en kilomètres par seconde carrée.
    pub acceleration_km_s2: [f64; 3],
    /// Bn : indicateur de santé (0 = bon).
    pub health: u8,
    /// Décalage relatif de fréquence (+GammaN).
    pub gamma: f64,
    /// Décalage de l'horloge par rapport au temps GLONASS (−TauN), en secondes.
    pub tau_n: f64,
    /// Différence de temps entre sous-bandes L2 et L1, en secondes.
    pub dtau_n: f64,
    /// Âge du jeu de données E(n), en jours.
    pub age_days: u8,
}

/// Éphéméride décodée.
#[derive(Debug, Clone, PartialEq)]
pub enum Ephemeris {
    Orbit(Kepler),
    Glonass(Glonass),
}

/// Décode une charge utile d'éphéméride (RTCM 1019, 1020, 1042, 1044 ou 1046).
pub fn decode(payload: &[u8]) -> Result<Ephemeris> {
    let mut r = BitReader::new(payload);
    match r.u(12)? {
        1019 => Ok(Ephemeris::Orbit(gps_like(&mut r, Constellation::Gps)?)),
        1044 => Ok(Ephemeris::Orbit(gps_like(&mut r, Constellation::Qzss)?)),
        1042 => Ok(Ephemeris::Orbit(beidou(&mut r)?)),
        1046 => Ok(Ephemeris::Orbit(galileo(&mut r)?)),
        1020 => Ok(Ephemeris::Glonass(glonass(&mut r)?)),
        other => bail!("éphéméride : message {other} non géré"),
    }
}

/// Valeur entière mise à l'échelle 2^exp.
fn scale(raw: i64, exp: i32) -> f64 {
    raw as f64 * 2f64.powi(exp)
}

/// GPS (1019) et QZSS (1044) : même disposition, à quelques champs près.
fn gps_like(r: &mut BitReader, system: Constellation) -> Result<Kepler> {
    let gps = system == Constellation::Gps;
    let prn = if gps {
        r.u(6)? as u8
    } else {
        192 + r.u(4)? as u8
    };
    let week = r.u(10)? as i64;
    let accuracy = r.u(4)? as u8;
    if gps {
        r.skip(2)?; // codes sur L2
    }
    let idot = scale(r.i(14)?, -43);
    let iode = r.u(8)? as u16;
    let toc_s = r.u(16)? as f64 * 16.0;
    let af2 = scale(r.i(8)?, -55);
    let af1 = scale(r.i(16)?, -43);
    let af0 = scale(r.i(22)?, -31);
    let iodc = r.u(10)? as u16;
    let crs = scale(r.i(16)?, -5);
    let dn = scale(r.i(16)?, -43);
    let m0 = scale(r.i(32)?, -31);
    let cuc = scale(r.i(16)?, -29);
    let e = scale(r.u(32)? as i64, -33);
    let cus = scale(r.i(16)?, -29);
    let sqrt_a = scale(r.u(32)? as i64, -19);
    let toe_s = r.u(16)? as f64 * 16.0;
    let cic = scale(r.i(16)?, -29);
    let omega0 = scale(r.i(32)?, -31);
    let cis = scale(r.i(16)?, -29);
    let i0 = scale(r.i(32)?, -31);
    let crc = scale(r.i(16)?, -5);
    let omega = scale(r.i(32)?, -31);
    let omega_dot = scale(r.i(24)?, -43);
    let tgd1 = scale(r.i(8)?, -31);
    let health = r.u(6)? as u8;
    if gps {
        r.skip(2)?; // drapeau L2 P et intervalle d'ajustement
    }
    Ok(Kepler {
        system,
        prn,
        week,
        toc_s,
        toe_s,
        af0,
        af1,
        af2,
        iode,
        iodc,
        crs,
        dn,
        m0,
        cuc,
        e,
        cus,
        sqrt_a,
        cic,
        omega0,
        cis,
        i0,
        crc,
        omega,
        omega_dot,
        idot,
        accuracy,
        health,
        tgd1,
        tgd2: 0.0,
    })
}

/// Galileo I/NAV (1046).
fn galileo(r: &mut BitReader) -> Result<Kepler> {
    let prn = r.u(6)? as u8;
    let week = r.u(12)? as i64;
    let iode = r.u(10)? as u16;
    let sisa = r.u(8)? as u8;
    let idot = scale(r.i(14)?, -43);
    let toc_s = r.u(14)? as f64 * 60.0;
    let af2 = scale(r.i(6)?, -59);
    let af1 = scale(r.i(21)?, -42);
    let af0 = scale(r.i(31)?, -34);
    let crs = scale(r.i(16)?, -5);
    let dn = scale(r.i(16)?, -43);
    let m0 = scale(r.i(32)?, -31);
    let cuc = scale(r.i(16)?, -29);
    let e = scale(r.u(32)? as i64, -33);
    let cus = scale(r.i(16)?, -29);
    let sqrt_a = scale(r.u(32)? as i64, -19);
    let toe_s = r.u(14)? as f64 * 60.0;
    let cic = scale(r.i(16)?, -29);
    let omega0 = scale(r.i(32)?, -31);
    let cis = scale(r.i(16)?, -29);
    let i0 = scale(r.i(32)?, -31);
    let crc = scale(r.i(16)?, -5);
    let omega = scale(r.i(32)?, -31);
    let omega_dot = scale(r.i(24)?, -43);
    let bgd_e5a_e1 = scale(r.i(10)?, -32);
    let bgd_e5b_e1 = scale(r.i(10)?, -32);
    let e5b_hs = r.u(2)?;
    let e1b_hs = r.u(2)?;
    r.skip(1)?; // validité E1-B
    let e5a_hs = r.u(2)?;
    r.skip(1)?; // validité E5a
    let health = ((e5a_hs << 4) | (e5b_hs << 2) | e1b_hs) as u8;
    Ok(Kepler {
        system: Constellation::Galileo,
        prn,
        week,
        toc_s,
        toe_s,
        af0,
        af1,
        af2,
        iode,
        iodc: iode,
        crs,
        dn,
        m0,
        cuc,
        e,
        cus,
        sqrt_a,
        cic,
        omega0,
        cis,
        i0,
        crc,
        omega,
        omega_dot,
        idot,
        accuracy: sisa,
        health,
        tgd1: bgd_e5a_e1,
        tgd2: bgd_e5b_e1,
    })
}

/// BeiDou (1042), en temps BDT.
fn beidou(r: &mut BitReader) -> Result<Kepler> {
    let prn = r.u(6)? as u8;
    let week = r.u(13)? as i64;
    let urai = r.u(4)? as u8;
    let idot = scale(r.i(14)?, -43);
    let aode = r.u(5)? as u16;
    let toc_s = r.u(17)? as f64 * 8.0;
    let a2 = scale(r.i(11)?, -66);
    let a1 = scale(r.i(22)?, -50);
    let a0 = scale(r.i(24)?, -33);
    let aodc = r.u(5)? as u16;
    let crs = scale(r.i(18)?, -6);
    let dn = scale(r.i(16)?, -43);
    let m0 = scale(r.i(32)?, -31);
    let cuc = scale(r.i(18)?, -31);
    let e = scale(r.u(32)? as i64, -33);
    let cus = scale(r.i(18)?, -31);
    let sqrt_a = scale(r.u(32)? as i64, -19);
    let toe_s = r.u(17)? as f64 * 8.0;
    let cic = scale(r.i(18)?, -31);
    let omega0 = scale(r.i(32)?, -31);
    let cis = scale(r.i(18)?, -31);
    let i0 = scale(r.i(32)?, -31);
    let crc = scale(r.i(18)?, -6);
    let omega = scale(r.i(32)?, -31);
    let omega_dot = scale(r.i(24)?, -43);
    let tgd1 = r.i(10)? as f64 * 1e-10;
    let tgd2 = r.i(10)? as f64 * 1e-10;
    let health = r.u(1)? as u8;
    Ok(Kepler {
        system: Constellation::Beidou,
        prn,
        week,
        toc_s,
        toe_s,
        af0: a0,
        af1: a1,
        af2: a2,
        iode: aode,
        iodc: aodc,
        crs,
        dn,
        m0,
        cuc,
        e,
        cus,
        sqrt_a,
        cic,
        omega0,
        cis,
        i0,
        crc,
        omega,
        omega_dot,
        idot,
        accuracy: urai,
        health,
        tgd1,
        tgd2,
    })
}

/// GLONASS (1020) : position, vitesse et accélération en champs à signe et module.
fn glonass(r: &mut BitReader) -> Result<Glonass> {
    let slot = r.u(6)? as u8;
    let channel = r.u(5)? as i8 - 7;
    r.skip(4)?; // santé Cn, réservé, P1
    let hours = r.u(5)? as f64;
    let minutes = r.u(6)? as f64;
    let half_minutes = r.u(1)? as f64;
    let tk_s = hours * 3_600.0 + minutes * 60.0 + half_minutes * 30.0;
    let health = r.u(3)? as u8;
    r.skip(1)?; // P2
    let tb = r.u(7)? as u32;
    let mut position_km = [0.0; 3];
    let mut velocity_km_s = [0.0; 3];
    let mut acceleration_km_s2 = [0.0; 3];
    // Ordre des chaînes : x', x, x'' puis y', y, y'' puis z', z, z''.
    for ((vel, pos), acc) in velocity_km_s
        .iter_mut()
        .zip(position_km.iter_mut())
        .zip(acceleration_km_s2.iter_mut())
    {
        *vel = r.sign_magnitude(24)? as f64 * 2f64.powi(-20);
        *pos = r.sign_magnitude(27)? as f64 * 2f64.powi(-11);
        *acc = r.sign_magnitude(5)? as f64 * 2f64.powi(-30);
    }
    r.skip(1)?; // P3
    let gamma = r.sign_magnitude(11)? as f64 * 2f64.powi(-40);
    r.skip(3)?; // P, validité l(n)
    let tau_n = r.sign_magnitude(22)? as f64 * 2f64.powi(-30);
    let dtau_n = r.sign_magnitude(5)? as f64 * 2f64.powi(-30);
    let age_days = r.u(5)? as u8;
    Ok(Glonass {
        slot,
        channel,
        tb,
        tk_s,
        position_km,
        velocity_km_s,
        acceleration_km_s2,
        health,
        gamma,
        tau_n,
        dtau_n,
        age_days,
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use crate::bits::BitWriter;
    use crate::rtcm;

    /// Champ d'une trame de test : valeur en complément à deux, ou à signe et module.
    pub(crate) enum Part {
        Twos(i64, u32),
        SignMagnitude(i64, u32),
    }

    /// Construit une trame RTCM complète à partir d'une suite de champs.
    pub(crate) fn frame(parts: &[Part]) -> Vec<u8> {
        let mut w = BitWriter::new();
        for part in parts {
            match *part {
                Part::Twos(v, n) => w.put_i(v, n),
                Part::SignMagnitude(v, n) => w.put_sign_magnitude(v, n),
            }
        }
        rtcm::encode(&w.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{frame, Part};
    use super::*;

    fn payload(bytes: &[u8]) -> &[u8] {
        &bytes[3..bytes.len() - 3]
    }

    fn gps_1019(prn: i64) -> Vec<u8> {
        use Part::Twos as T;
        frame(&[
            T(1019, 12),
            T(prn, 6),
            T(1000, 10), // semaine
            T(2, 4),     // URA
            T(0, 2),     // codes L2
            T(100, 14),  // IDOT
            T(30, 8),    // IODE
            T(2000, 16), // toc, en 16 s
            T(0, 8),
            T(5, 16),
            T(1000, 22),
            T(30, 10), // IODC
            T(-200, 16),
            T(3, 16),
            T(123_456_789, 32),
            T(0, 16),
            T(1_000_000, 32), // e
            T(0, 16),
            T(2_700_000_000, 32), // racine de a
            T(2000, 16),          // toe, en 16 s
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
        ])
    }

    #[test]
    fn decodes_gps_1019_with_scale_factors() {
        let bytes = gps_1019(7);
        let Ephemeris::Orbit(k) = decode(payload(&bytes)).unwrap() else {
            panic!("éphéméride képlérienne attendue");
        };
        assert_eq!(k.system, Constellation::Gps);
        assert_eq!(k.prn, 7);
        assert_eq!(k.week, 1000);
        assert_eq!(k.toc_s, 32_000.0);
        assert_eq!(k.toe_s, 32_000.0);
        assert_eq!(k.iode, 30);
        assert_eq!(k.iodc, 30);
        assert!((k.crs - (-6.25)).abs() < 1e-12);
        assert!((k.sqrt_a - 2_700_000_000.0 * 2f64.powi(-19)).abs() < 1e-6);
        assert!((k.e - 1_000_000.0 * 2f64.powi(-33)).abs() < 1e-15);
        assert!((k.af0 - 1_000.0 * 2f64.powi(-31)).abs() < 1e-18);
        assert!((k.m0 - 123_456_789.0 * 2f64.powi(-31)).abs() < 1e-12);
    }

    #[test]
    fn qzss_1044_uses_prn_193_base() {
        use Part::Twos as T;
        let bytes = frame(&[
            T(1044, 12),
            T(3, 4), // identifiant QZSS 3 → PRN 195
            T(500, 10),
            T(1, 4),
            T(0, 14),
            T(0, 8),
            T(0, 16),
            T(0, 8),
            T(0, 16),
            T(0, 22),
            T(0, 10),
            T(0, 16),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 16),
            T(0, 32),
            T(0, 24),
            T(0, 8),
            T(0, 6),
        ]);
        let Ephemeris::Orbit(k) = decode(payload(&bytes)).unwrap() else {
            panic!("éphéméride képlérienne attendue");
        };
        assert_eq!(k.system, Constellation::Qzss);
        assert_eq!(k.prn, 195);
        assert_eq!(k.week, 500);
    }

    #[test]
    fn decodes_glonass_1020_sign_magnitude_fields() {
        use Part::{SignMagnitude as S, Twos as T};
        let bytes = frame(&[
            T(1020, 12),
            T(5, 6),  // slot
            T(12, 5), // canal : k = 12 − 7 = 5
            T(0, 1),
            T(0, 1),
            T(0, 2),          // P1
            T(10, 5),         // heures
            T(20, 6),         // minutes
            T(1, 1),          // demi-minutes → +30 s
            T(0, 3),          // Bn
            T(0, 1),          // P2
            T(40, 7),         // tb (quarts d'heure)
            S(1000, 24),      // vitesse x
            S(2_000_000, 27), // position x
            S(0, 5),
            S(-1000, 24),
            S(0, 27),
            S(0, 5),
            S(0, 24),
            S(-4_000_000, 27), // position z
            S(0, 5),
            T(0, 1),  // P3
            S(0, 11), // gamma
            T(0, 2),
            T(0, 1),
            S(5, 22), // tau_n
            S(0, 5),  // delta tau_n
            T(3, 5),  // E_n
        ]);
        let Ephemeris::Glonass(g) = decode(payload(&bytes)).unwrap() else {
            panic!("éphéméride GLONASS attendue");
        };
        assert_eq!(g.slot, 5);
        assert_eq!(g.channel, 5);
        assert_eq!(g.tb, 40);
        assert_eq!(g.tk_s, 36_000.0 + 1_200.0 + 30.0);
        assert!((g.position_km[0] - 2_000_000.0 / 2_048.0).abs() < 1e-9);
        assert!((g.position_km[2] - (-4_000_000.0 / 2_048.0)).abs() < 1e-9);
        assert!((g.velocity_km_s[0] - 1000.0 / 1_048_576.0).abs() < 1e-15);
        assert!((g.velocity_km_s[1] + 1000.0 / 1_048_576.0).abs() < 1e-15);
        assert!((g.tau_n - 5.0 * 2f64.powi(-30)).abs() < 1e-18);
        assert_eq!(g.age_days, 3);
    }

    #[test]
    fn unknown_message_is_refused() {
        use Part::Twos as T;
        let bytes = frame(&[T(1011, 12), T(0, 32)]);
        assert!(decode(payload(&bytes)).is_err());
    }
}
