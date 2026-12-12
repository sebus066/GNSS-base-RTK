//! Mode simulation (`RTKBASE_SIMULATE=1`) : remplit l'état avec une position et des satellites
//! fictifs, sans port série. Sert à tester la page d'état et le radar sans récepteur.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::nmea::{Gga, SatView};
use crate::status::Status;

const PERIOD: Duration = Duration::from_secs(1);
const CONSTELLATIONS: [(&str, u32, u32); 4] = [
    ("GPS", 12, 31),
    ("GLONASS", 8, 24),
    ("Galileo", 7, 36),
    ("BeiDou", 6, 35),
];

/// Met à jour l'état toutes les secondes, jusqu'à l'arrêt de la tâche.
pub async fn run(status: Arc<Status>, base: (f64, f64, f64)) {
    status.serial_open.store(true, Ordering::Relaxed);
    status.configured.store(true, Ordering::Relaxed);
    let started = Instant::now();
    let mut ticks: u64 = 0;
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
        ticks += 1;
        status.frames_received.store(ticks * 6, Ordering::Relaxed);
        tokio::time::sleep(PERIOD).await;
    }
}
