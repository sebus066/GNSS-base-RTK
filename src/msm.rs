//! Observations MSM7 (RTCM 10403.x) : GPS 1077, GLONASS 1087, Galileo 1097, BeiDou 1127.
//!
//! Un message MSM contient, dans l'ordre : l'en-tête (numéro, station, époque, indicateurs),
//! le masque des satellites (64 bits), le masque des signaux (32 bits), le masque des cellules
//! (un bit par couple satellite × signal), les données par satellite (un champ après l'autre,
//! tous les satellites), puis les données par cellule (un champ après l'autre, toutes les cellules).
//! Les valeurs « rough » donnent l'ordre de grandeur, les valeurs « fine » la précision.
//!
//! ATTENTION : écrit à partir de la spécification RTCM 10403.x telle que je la connais, sans
//! trame réelle pour vérification. L'ordre des champs et les codes d'absence sont à valider
//! sur des trames enregistrées (voir README).

use anyhow::{bail, Context, Result};

use crate::bits::BitReader;
use crate::gnss::{Constellation, METRES_PER_MS};
use crate::gnss_time::{
    nearest_gps_ms_of_day, GLONASS_AHEAD_OF_UTC_MS, GPS_MINUS_BDT_MS, GPS_MINUS_UTC_MS,
};

/// Pseudo-distance fine absente.
const INVALID_FINE_PR: i64 = -524_288;
/// Phase fine absente.
const INVALID_FINE_PHR: i64 = -8_388_608;
/// Taux de phase « rough » absent.
const INVALID_RATE: i64 = -8_192;
/// Taux de phase fin absent.
const INVALID_FINE_RATE: i64 = -16_384;
/// Distance « rough » absente (entier en ms à 255).
const INVALID_ROUGH_MS: u64 = 255;
/// Les 27 bits de temps de jour de l'époque GLONASS (les 3 bits de poids fort sont le jour).
const GLONASS_TOD_MASK: i64 = (1 << 27) - 1;

/// Une cellule décodée (satellite × signal).
#[derive(Debug, Clone, PartialEq)]
pub struct MsmSignal {
    /// Identifiant de signal MSM (1 à 32).
    pub sig_id: u8,
    /// Pseudo-distance, en mètres.
    pub pseudorange_m: Option<f64>,
    /// Phase de la porteuse, en mètres (à convertir en cycles avec la fréquence).
    pub phase_range_m: Option<f64>,
    /// Durée de verrouillage, en millisecondes (table de l'indicateur à 10 bits).
    pub lock_ms: u64,
    /// Ambiguïté d'un demi-cycle.
    pub half_cycle: bool,
    /// Rapport porteuse sur bruit, en dB-Hz.
    pub cnr_dbhz: Option<f64>,
    /// Taux de variation de la phase, en m/s.
    pub phase_rate_m_s: Option<f64>,
}

/// Données d'un satellite dans un message MSM.
#[derive(Debug, Clone, PartialEq)]
pub struct MsmSat {
    /// Numéro du satellite dans sa constellation (PRN ou slot).
    pub prn: u8,
    pub signals: Vec<MsmSignal>,
}

/// Message MSM décodé.
#[derive(Debug, Clone, PartialEq)]
pub struct MsmObs {
    pub message: u16,
    pub constellation: Constellation,
    /// Instant de la mesure, en millisecondes GPS depuis l'époque GPS.
    pub gps_ms: i64,
    pub sats: Vec<MsmSat>,
}

/// Constellation d'un numéro de message MSM.
pub fn constellation_of(message: u16) -> Option<Constellation> {
    match message {
        1077 => Some(Constellation::Gps),
        1087 => Some(Constellation::Glonass),
        1097 => Some(Constellation::Galileo),
        1127 => Some(Constellation::Beidou),
        _ => None,
    }
}

/// Décode une charge utile MSM7. `now_gps_ms` sert à retrouver la date de l'époque.
pub fn decode(payload: &[u8], now_gps_ms: i64) -> Result<MsmObs> {
    let mut r = BitReader::new(payload);
    let message = r.u(12)? as u16;
    let constellation = constellation_of(message).context("message MSM non géré")?;
    if message % 10 != 7 {
        bail!("message {message} : seul le MSM7 est décodé");
    }
    r.skip(12)?; // identifiant de station
    let epoch = r.u(30)? as i64;
    // Indicateur de message multiple, IODS, réservé, steering, horloge externe, lissage, intervalle.
    r.skip(19)?;

    let sat_mask = r.u(64)?;
    let sig_mask = r.u(32)?;
    let prns: Vec<u8> = (0..64u32)
        .filter(|i| (sat_mask >> (63 - i)) & 1 == 1)
        .map(|i| (i + 1) as u8)
        .collect();
    let sig_ids: Vec<u8> = (0..32u32)
        .filter(|i| (sig_mask >> (31 - i)) & 1 == 1)
        .map(|i| (i + 1) as u8)
        .collect();

    // Cellules présentes, dans l'ordre satellite puis signal : (indice satellite, indice signal).
    let mut cells = Vec::new();
    for sat in 0..prns.len() {
        for sig in 0..sig_ids.len() {
            if r.bit()? {
                cells.push((sat, sig));
            }
        }
    }

    // Données par satellite, champ par champ.
    let rough_ms = read_n(&mut r, prns.len(), |r| r.u(8))?;
    r.skip(4 * prns.len() as u32)?; // informations étendues par satellite
    let rough_mod = read_n(&mut r, prns.len(), |r| r.u(10))?;
    let rough_rate = read_n(&mut r, prns.len(), |r| r.i(14))?;

    // Données par cellule, champ par champ.
    let n = cells.len();
    let fine_pr = read_n(&mut r, n, |r| r.i(20))?;
    let fine_phr = read_n(&mut r, n, |r| r.i(24))?;
    let lock = read_n(&mut r, n, |r| r.u(10))?;
    let half = read_n(&mut r, n, |r| r.bit())?;
    let cnr = read_n(&mut r, n, |r| r.u(10))?;
    let fine_rate = read_n(&mut r, n, |r| r.i(15))?;

    let mut sats: Vec<MsmSat> = prns
        .iter()
        .map(|&prn| MsmSat {
            prn,
            signals: Vec::new(),
        })
        .collect();
    for (k, &(s, g)) in cells.iter().enumerate() {
        let rough = (rough_ms[s] != INVALID_ROUGH_MS)
            .then(|| (rough_ms[s] as f64 + rough_mod[s] as f64 / 1_024.0) * METRES_PER_MS);
        let pseudorange_m = rough.and_then(|m| {
            (fine_pr[k] != INVALID_FINE_PR)
                .then(|| m + fine_pr[k] as f64 * 2f64.powi(-29) * METRES_PER_MS)
        });
        let phase_range_m = rough.and_then(|m| {
            (fine_phr[k] != INVALID_FINE_PHR)
                .then(|| m + fine_phr[k] as f64 * 2f64.powi(-31) * METRES_PER_MS)
        });
        let phase_rate_m_s = (rough_rate[s] != INVALID_RATE && fine_rate[k] != INVALID_FINE_RATE)
            .then(|| rough_rate[s] as f64 + fine_rate[k] as f64 * 1e-4);
        sats[s].signals.push(MsmSignal {
            sig_id: sig_ids[g],
            pseudorange_m,
            phase_range_m,
            lock_ms: lock_time_ms(lock[k]),
            half_cycle: half[k],
            cnr_dbhz: Some(cnr[k] as f64 * 0.0625),
            phase_rate_m_s,
        });
    }

    Ok(MsmObs {
        message,
        constellation,
        gps_ms: epoch_gps_ms(constellation, epoch, now_gps_ms),
        sats,
    })
}

fn read_n<T>(
    r: &mut BitReader,
    n: usize,
    mut read: impl FnMut(&mut BitReader) -> Result<T>,
) -> Result<Vec<T>> {
    (0..n).map(|_| read(r)).collect()
}

/// Époque MSM (temps de semaine GPS, BDT, GST, ou temps de jour GLONASS) → temps GPS le plus proche de `now`.
fn epoch_gps_ms(constellation: Constellation, raw: i64, now_gps_ms: i64) -> i64 {
    let tod_gps = match constellation {
        Constellation::Glonass => {
            (raw & GLONASS_TOD_MASK) - GLONASS_AHEAD_OF_UTC_MS + GPS_MINUS_UTC_MS
        }
        Constellation::Beidou => raw + GPS_MINUS_BDT_MS,
        _ => raw,
    };
    nearest_gps_ms_of_day(tod_gps, now_gps_ms)
}

/// Durée de verrouillage (ms) pour l'indicateur à 10 bits : pas de 1 ms jusqu'à 63,
/// puis le pas double à chaque bloc de 32 valeurs.
pub fn lock_time_ms(indicator: u64) -> u64 {
    if indicator < 64 {
        indicator
    } else {
        (32 + indicator % 32) << ((indicator >> 5) - 1)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use crate::bits::BitWriter;
    use crate::rtcm;

    pub(crate) struct TestCell {
        pub sig_id: u8,
        pub fine_pr: i64,
        pub fine_phr: i64,
        pub lock: u64,
        pub half: bool,
        pub cnr_raw: u64,
        pub fine_rate: i64,
    }

    pub(crate) struct TestSat {
        pub prn: u8,
        pub rough_ms: u64,
        pub rough_mod: u64,
        pub rough_rate: i64,
        pub cells: Vec<TestCell>,
    }

    /// Construit une trame RTCM MSM7 complète. `sats` doit être trié par PRN croissant.
    pub(crate) fn msm7_frame(message: u16, epoch: u64, sats: &[TestSat]) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.put(u64::from(message), 12);
        w.put(1, 12);
        w.put(epoch, 30);
        w.put(0, 19);
        let sat_mask = sats
            .iter()
            .fold(0u64, |m, s| m | (1u64 << (64 - u32::from(s.prn))));
        w.put(sat_mask, 64);
        let mut sig_ids: Vec<u8> = sats
            .iter()
            .flat_map(|s| s.cells.iter().map(|c| c.sig_id))
            .collect();
        sig_ids.sort_unstable();
        sig_ids.dedup();
        let sig_mask = sig_ids
            .iter()
            .fold(0u64, |m, &id| m | (1u64 << (32 - u32::from(id))));
        w.put(sig_mask, 32);

        let grid: Vec<Vec<Option<&TestCell>>> = sats
            .iter()
            .map(|s| {
                sig_ids
                    .iter()
                    .map(|&id| s.cells.iter().find(|c| c.sig_id == id))
                    .collect()
            })
            .collect();
        for slot in grid.iter().flatten() {
            w.put(u64::from(slot.is_some()), 1);
        }
        let cells: Vec<&TestCell> = grid.iter().flatten().flatten().copied().collect();

        for s in sats {
            w.put(s.rough_ms, 8);
        }
        for _ in sats {
            w.put(0, 4);
        }
        for s in sats {
            w.put(s.rough_mod, 10);
        }
        for s in sats {
            w.put_i(s.rough_rate, 14);
        }
        for c in &cells {
            w.put_i(c.fine_pr, 20);
        }
        for c in &cells {
            w.put_i(c.fine_phr, 24);
        }
        for c in &cells {
            w.put(c.lock, 10);
        }
        for c in &cells {
            w.put(u64::from(c.half), 1);
        }
        for c in &cells {
            w.put(c.cnr_raw, 10);
        }
        for c in &cells {
            w.put_i(c.fine_rate, 15);
        }
        rtcm::encode(&w.into_bytes())
    }

    pub(crate) fn cell(sig_id: u8, fine_pr: i64) -> TestCell {
        TestCell {
            sig_id,
            fine_pr,
            fine_phr: 0,
            lock: 10,
            half: false,
            cnr_raw: 400,
            fine_rate: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{cell, msm7_frame, TestSat};
    use super::*;
    use crate::gnss_time::MS_PER_DAY;

    fn payload(frame: &[u8]) -> &[u8] {
        &frame[3..frame.len() - 3]
    }

    fn gps_sat(prn: u8, rough_ms: u64, cells: Vec<super::test_support::TestCell>) -> TestSat {
        TestSat {
            prn,
            rough_ms,
            rough_mod: 0,
            rough_rate: 0,
            cells,
        }
    }

    #[test]
    fn decodes_pseudorange_from_rough_and_fine_parts() {
        let now: i64 = 1_400_000_000_000;
        let tow = (now + 1_000).rem_euclid(MS_PER_DAY) as u64;
        let mut sat = gps_sat(1, 70, vec![cell(2, 0)]);
        sat.rough_mod = 512; // 0,5 ms
        let frame = msm7_frame(1077, tow, &[sat]);
        let obs = decode(payload(&frame), now).unwrap();
        assert_eq!(obs.constellation, Constellation::Gps);
        assert_eq!(obs.gps_ms, now + 1_000);
        let signal = &obs.sats[0].signals[0];
        assert_eq!(signal.sig_id, 2);
        let expected = 70.5 * METRES_PER_MS;
        assert!((signal.pseudorange_m.unwrap() - expected).abs() < 1e-6);
        assert_eq!(signal.cnr_dbhz, Some(25.0));
        assert_eq!(signal.lock_ms, 10);
    }

    #[test]
    fn invalid_fine_values_become_none() {
        let now: i64 = 1_400_000_000_000;
        let tow = now.rem_euclid(MS_PER_DAY) as u64;
        let mut c = cell(2, INVALID_FINE_PR);
        c.fine_rate = 0;
        let frame = msm7_frame(1077, tow, &[gps_sat(4, 80, vec![c])]);
        let obs = decode(payload(&frame), now).unwrap();
        let signal = &obs.sats[0].signals[0];
        assert_eq!(signal.pseudorange_m, None);
        assert!(signal.phase_range_m.is_some());
    }

    #[test]
    fn masks_and_cell_order_are_respected() {
        let now: i64 = 1_400_000_000_000;
        let tow = now.rem_euclid(MS_PER_DAY) as u64;
        let sats = [
            gps_sat(1, 70, vec![cell(2, 100), cell(20, 200)]),
            // PRN 5 : seulement le signal 2 (la cellule « 5 / 20 » est absente du masque).
            gps_sat(5, 80, vec![cell(2, 300)]),
        ];
        let frame = msm7_frame(1077, tow, &sats);
        let obs = decode(payload(&frame), now).unwrap();
        assert_eq!(obs.sats.len(), 2);
        assert_eq!(obs.sats[0].prn, 1);
        let ids: Vec<u8> = obs.sats[0].signals.iter().map(|s| s.sig_id).collect();
        assert_eq!(ids, vec![2, 20]);
        assert_eq!(obs.sats[1].prn, 5);
        assert_eq!(obs.sats[1].signals.len(), 1);
        let pr = obs.sats[1].signals[0].pseudorange_m.unwrap();
        assert!(
            (pr - (80.0 * METRES_PER_MS + 300.0 * 2f64.powi(-29) * METRES_PER_MS)).abs() < 1e-6
        );
    }

    #[test]
    fn glonass_epoch_is_utc_plus_three_hours() {
        // Instant GPS : 12 h 00 min 18 s du jour ; GLONASS affiche UTC + 3 h, soit 15 h 00 min 00 s.
        let day = 9_000 * MS_PER_DAY;
        let now = day + 12 * 3_600_000 + 18_000;
        let glo_tod = 15 * 3_600_000u64;
        let frame = msm7_frame(1087, glo_tod, &[gps_sat(3, 70, vec![cell(2, 0)])]);
        let obs = decode(payload(&frame), now).unwrap();
        assert_eq!(obs.constellation, Constellation::Glonass);
        assert_eq!(obs.gps_ms, now);
    }

    #[test]
    fn beidou_epoch_is_bdt() {
        let day = 9_000 * MS_PER_DAY;
        let now = day + 40_000;
        // BDT = GPS − 14 s : le temps de semaine BDT est 14 s en retard.
        let bdt_tow = (now - 14_000).rem_euclid(MS_PER_DAY) as u64;
        let frame = msm7_frame(1127, bdt_tow, &[gps_sat(9, 70, vec![cell(2, 0)])]);
        let obs = decode(payload(&frame), now).unwrap();
        assert_eq!(obs.gps_ms, now);
    }

    #[test]
    fn rejects_other_messages_and_truncated_payloads() {
        let now: i64 = 1_400_000_000_000;
        let frame = msm7_frame(1077, 0, &[gps_sat(1, 70, vec![cell(2, 0)])]);
        assert!(decode(&payload(&frame)[..6], now).is_err());
        // Numéro 1074 (GPS MSM4) : non décodé.
        let other = msm7_frame(1074, 0, &[gps_sat(1, 70, vec![cell(2, 0)])]);
        let err = decode(payload(&other), now).unwrap_err();
        assert!(err.to_string().contains("non géré"), "{err}");
    }

    #[test]
    fn lock_time_table() {
        assert_eq!(lock_time_ms(0), 0);
        assert_eq!(lock_time_ms(63), 63);
        assert_eq!(lock_time_ms(64), 64);
        assert_eq!(lock_time_ms(95), 126);
        assert_eq!(lock_time_ms(96), 128);
        assert_eq!(lock_time_ms(127), 252);
    }
}
