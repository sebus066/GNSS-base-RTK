//! Mode simulation (`GNSS_BASE_SIMULATE=1`) : remplit l'état avec une position et des satellites
//! fictifs, sans port série. Sert à tester la page d'état et le radar sans récepteur.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::nmea::{Gga, SatView};
use crate::rtcm;
use crate::status::Status;

const PERIOD: Duration = Duration::from_secs(1);
const CONSTELLATIONS: [(&str, u32, u32); 4] = [
    ("GPS", 12, 31),
    ("GLONASS", 8, 24),
    ("Galileo", 7, 36),
    ("BeiDou", 6, 35),
];

/// Met à jour l'état toutes les secondes, et envoie un RTCM 1005 à chaque caster.
pub async fn run(status: Arc<Status>, base: (f64, f64, f64), sinks: Vec<mpsc::Sender<Vec<u8>>>) {
    status.serial_open.store(true, Ordering::Relaxed);
    status.configured.store(true, Ordering::Relaxed);
    let started = Instant::now();
    loop {
        let t = started.elapsed().as_secs_f64();
        let (lat, lon, alt) = base;
        // Petite dérive circulaire de quelques mètres pour que la trace bouge.
        let (dlat, dlon) = ((t / 7.0).sin() * 2e-6, (t / 7.0).cos() * 2e-6);
        status.set_position(Gga {
            lat: Some(lat + dlat),
            lon: Some(lon + dlon),
            alt_m: Some(alt),
            fix: 4,
            sats_used: 14,
            hdop: 0.7,
        });
        for (k, (name, in_view, base_prn)) in CONSTELLATIONS.iter().enumerate() {
            let sats: Vec<SatView> = (0..*in_view)
                .map(|i| {
                    let phase = t / 60.0 + f64::from(i) * 0.9 + k as f64;
                    let elevation =
                        (15.0 + 70.0 * (0.5 + 0.5 * (phase * 0.7).sin())).round() as u32;
                    let azimuth = ((f64::from(i) * 47.0 + t * 0.8) as u32) % 360;
                    let snr = (32.0 + 12.0 * (phase * 1.3).cos()).round() as u32;
                    SatView {
                        prn: base_prn + i,
                        elevation: Some(elevation),
                        azimuth: Some(azimuth),
                        snr: Some(snr),
                    }
                })
                .collect();
            let snr_avg = sats
                .iter()
                .filter_map(|s| s.snr)
                .map(f64::from)
                .sum::<f64>()
                / f64::from(*in_view);
            status.set_satellites(name, *in_view, Some(snr_avg));
            // Une seule phrase GSV par constellation : la liste est complète à chaque tour.
            status.set_sky(name, 1, &sats);
        }
        let (x, y, z) = ecef(lat + dlat, lon + dlon, alt);
        let frame = rtcm::encode(&msg1005(1, x, y, z));
        status.frames_received.fetch_add(1, Ordering::Relaxed);
        status.count_message(Some(1005));
        for sink in &sinks {
            let _ = sink.try_send(frame.clone());
        }

        tokio::time::sleep(PERIOD).await;
    }
}

/// Coordonnées géocentriques (WGS 84, mètres) d'un point en degrés et mètres.
pub fn ecef(lat: f64, lon: f64, h: f64) -> (f64, f64, f64) {
    const A: f64 = 6_378_137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    let e2 = F * (2.0 - F);
    let (phi, lam) = (lat.to_radians(), lon.to_radians());
    let n = A / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    (
        (n + h) * phi.cos() * lam.cos(),
        (n + h) * phi.cos() * lam.sin(),
        (n * (1.0 - e2) + h) * phi.sin(),
    )
}

/// Message RTCM 1005 (station de référence, sans observations) : 152 bits.
pub fn msg1005(station_id: u16, x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.put(1005, 12);
    w.put(u64::from(station_id), 12);
    w.put(0, 6); // année de réalisation ITRF
    w.put(0b1000, 4); // GPS présent, GLONASS, Galileo absents, station de référence
    w.put_signed((x * 10_000.0).round() as i64, 38);
    w.put(0, 2); // indicateur d'oscillateur, réservé
    w.put_signed((y * 10_000.0).round() as i64, 38);
    w.put(0, 2); // quart de cycle
    w.put_signed((z * 10_000.0).round() as i64, 38);
    w.finish()
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn put(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> i) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
    }

    fn put_signed(&mut self, value: i64, n: u32) {
        self.put((value as u64) & ((1u64 << n) - 1), n);
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitReader;

    #[test]
    fn ecef_of_equator_prime_meridian() {
        let (x, y, z) = ecef(0.0, 0.0, 0.0);
        assert!((x - 6_378_137.0).abs() < 1e-6);
        assert!(y.abs() < 1e-6 && z.abs() < 1e-6);
    }

    #[test]
    fn msg1005_layout_round_trips() {
        let payload = msg1005(7, 4_200_000.123_4, -170_000.5, 4_780_000.0);
        assert_eq!(payload.len(), 19);
        let mut r = BitReader::new(&payload);
        assert_eq!(r.u(12).unwrap(), 1005);
        assert_eq!(r.u(12).unwrap(), 7);
        r.skip(6 + 4).unwrap();
        assert_eq!(r.i(38).unwrap(), 42_000_001_234);
        r.skip(2).unwrap();
        assert_eq!(r.i(38).unwrap(), -1_700_005_000);
        r.skip(2).unwrap();
        assert_eq!(r.i(38).unwrap(), 47_800_000_000);
    }
}
