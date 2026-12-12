//! Enregistreur RINEX 3.04 : écrit les observations MSM et les éphémérides reçues dans
//! un fichier d'observations et un de navigation par période UTC (24 h ou 48 h).
//!
//! Tâche asynchrone alimentée par une file bornée (voir `receiver::fan_out`) : les
//! trames sont décodées ici, jamais dans la boucle de diffusion RTCM. Une erreur
//! d'écriture est journalisée et comptée dans `Status`, sans arrêter la diffusion.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::{Config, RINEX_EPH_MESSAGES, RINEX_OBS_MESSAGES};
use crate::ephemeris::{self, Ephemeris};
use crate::gnss::{carrier_hz, signal_specs, Constellation, SPEED_OF_LIGHT};
use crate::gnss_time::{
    calendar_of_unix_ms, gps_ms_from_unix_ms, period_index, period_start_unix_ms,
    utc_unix_ms_of_gps,
};
use crate::msm::{self, MsmObs};
use crate::rinex::{self, FileKind, ObsSat, ObsSignal, Station};
use crate::rtcm::Frame;
use crate::status::Status;

/// Capacité de la file entre la boucle de diffusion et l'enregistreur, en trames.
pub const QUEUE_FRAMES: usize = 256;
/// Au-delà de ce délai sans trame, l'époque en attente est écrite.
const IDLE_FLUSH: Duration = Duration::from_secs(2);

/// Enregistreur lancé : sa file d'entrée et sa tâche (à attendre à l'arrêt).
pub struct Recording {
    pub sender: mpsc::Sender<Vec<u8>>,
    pub task: JoinHandle<()>,
}

/// Lance l'enregistreur si `rinex.enabled` ; sinon ne fait rien et renvoie `None`.
pub fn start(cfg: &Config, status: &Arc<Status>) -> Option<Recording> {
    if !cfg.rinex.enabled {
        return None;
    }
    let (sender, rx) = mpsc::channel(QUEUE_FRAMES);
    let recorder = Recorder::new(cfg, Arc::clone(status));
    let task = tokio::spawn(recorder.run(rx));
    info!(directory = %cfg.rinex.directory, "enregistrement RINEX activé");
    Some(Recording { sender, task })
}

/// Époque d'observations en attente d'écriture (toutes constellations du même instant).
struct PendingEpoch {
    gps_ms: i64,
    period: i64,
    sats: Vec<ObsSat>,
}

/// Fichier ouvert pour une période donnée.
struct OpenFile {
    period: i64,
    writer: BufWriter<File>,
}

struct Recorder {
    dir: PathBuf,
    station: Station,
    period_days: u32,
    interval_s: u32,
    status: Arc<Status>,
    pending: Option<PendingEpoch>,
    obs: Option<OpenFile>,
    nav: Option<OpenFile>,
    /// Dernier enregistrement écrit par satellite, pour ne pas répéter une éphéméride
    /// identique (rediffusée toutes les 30 s).
    nav_last: HashMap<(char, u8), String>,
    /// Canal GLONASS par numéro de créneau, tiré des messages 1020.
    glo_channels: HashMap<u8, i8>,
    /// Dernier indicateur de verrouillage par (constellation, PRN, signal).
    locks: HashMap<(char, u8, u8), u64>,
}

impl Recorder {
    fn new(cfg: &Config, status: Arc<Status>) -> Self {
        Self {
            dir: PathBuf::from(&cfg.rinex.directory),
            station: Station::from_config(cfg),
            period_days: cfg.rinex.period_hours / 24,
            // Intervalle entre époques, en secondes entières (1 Hz → 01S).
            interval_s: cfg.rtcm.period_s.round().max(1.0) as u32,
            status,
            pending: None,
            obs: None,
            nav: None,
            nav_last: HashMap::new(),
            glo_channels: HashMap::new(),
            locks: HashMap::new(),
        }
    }

    /// Boucle principale : trames reçues, ou écriture de l'époque en attente après un silence.
    async fn run(mut self, mut rx: mpsc::Receiver<Vec<u8>>) {
        loop {
            match tokio::time::timeout(IDLE_FLUSH, rx.recv()).await {
                Ok(Some(bytes)) => self.handle_frame(bytes, now_gps_ms()),
                Ok(None) => break,
                Err(_) => self.flush_pending(),
            }
        }
        self.finish();
    }

    /// Décode une trame utile au RINEX. `now_gps_ms` sert à résoudre la date des messages
    /// (qui ne donnent que l'heure dans la semaine).
    fn handle_frame(&mut self, bytes: Vec<u8>, now_gps_ms: i64) {
        let frame = Frame { bytes };
        let Some(message) = frame.message_type() else {
            return;
        };
        let payload = frame.payload();
        if RINEX_OBS_MESSAGES.contains(&message) {
            match msm::decode(payload, now_gps_ms) {
                Ok(obs) => self.add_msm(&obs),
                Err(e) => self.decode_error(message, &e),
            }
        } else if RINEX_EPH_MESSAGES.contains(&message) {
            match ephemeris::decode(payload) {
                Ok(eph) => self.add_ephemeris(&eph, now_gps_ms),
                Err(e) => self.decode_error(message, &e),
            }
        }
    }

    fn decode_error(&mut self, message: u16, error: &anyhow::Error) {
        self.status
            .rinex
            .decode_errors
            .fetch_add(1, Ordering::Relaxed);
        warn!(message, error = %error, "message RTCM non décodé pour le RINEX");
    }

    /// Ajoute les observations d'un message MSM à l'époque en attente.
    fn add_msm(&mut self, obs: &MsmObs) {
        let sats = self.sats_of(obs);
        let period = period_index(utc_unix_ms_of_gps(obs.gps_ms), i64::from(self.period_days));
        match self.pending.as_mut() {
            Some(p) if p.gps_ms == obs.gps_ms => p.sats.extend(sats),
            _ => {
                self.flush_pending();
                self.pending = Some(PendingEpoch {
                    gps_ms: obs.gps_ms,
                    period,
                    sats,
                });
            }
        }
    }

    /// Convertit les satellites d'un message MSM en observations RINEX, alignées sur
    /// `signal_specs` de la constellation.
    fn sats_of(&mut self, obs: &MsmObs) -> Vec<ObsSat> {
        let constellation = obs.constellation;
        let specs = signal_specs(constellation);
        let mut out = Vec::with_capacity(obs.sats.len());
        for sat in &obs.sats {
            let glo_channel = if constellation == Constellation::Glonass {
                self.glo_channels.get(&sat.prn).copied()
            } else {
                None
            };
            let mut signals: Vec<Option<ObsSignal>> = specs.iter().map(|_| None).collect();
            for sig in &sat.signals {
                let Some(index) = specs.iter().position(|s| s.sig_id == sig.sig_id) else {
                    continue;
                };
                let spec = &specs[index];
                let lli = self.lli(
                    constellation,
                    sat.prn,
                    sig.sig_id,
                    sig.lock_ms,
                    sig.half_cycle,
                );
                let phase_cycles = match (sig.phase_range_m, carrier_hz(spec.carrier, glo_channel))
                {
                    (Some(metres), Some(hz)) => Some(metres * hz / SPEED_OF_LIGHT),
                    _ => None,
                };
                signals[index] = Some(ObsSignal {
                    pseudorange_m: sig.pseudorange_m,
                    phase_cycles,
                    lli,
                    snr_dbhz: sig.cnr_dbhz,
                });
            }
            out.push(ObsSat {
                constellation,
                prn: sat.prn,
                signals,
            });
        }
        out
    }

    /// Indicateur LLI : bit 0 = perte de verrou (le compteur est reparti à zéro),
    /// bit 1 = demi-cycle ambigu. Premier passage d'un signal : pas de perte signalée.
    fn lli(
        &mut self,
        constellation: Constellation,
        prn: u8,
        sig_id: u8,
        lock_ms: u64,
        half: bool,
    ) -> u8 {
        let key = (constellation.letter(), prn, sig_id);
        let mut flags = 0u8;
        if let Some(previous) = self.locks.insert(key, lock_ms) {
            if lock_ms < previous {
                flags |= 1;
            }
        }
        if half {
            flags |= 2;
        }
        flags
    }

    /// Ajoute une éphéméride au fichier de navigation de la période courante.
    fn add_ephemeris(&mut self, eph: &Ephemeris, now_gps_ms: i64) {
        let (letter, prn) = match eph {
            Ephemeris::Orbit(k) => (k.system.letter(), k.prn),
            Ephemeris::Glonass(g) => {
                self.glo_channels.insert(g.slot, g.channel);
                (Constellation::Glonass.letter(), g.slot)
            }
        };
        let period = period_index(utc_unix_ms_of_gps(now_gps_ms), i64::from(self.period_days));
        let record = rinex::nav_record(eph, now_gps_ms);
        let result = (|| -> Result<bool> {
            if self.nav.as_ref().is_none_or(|f| f.period != period) {
                self.close_nav()?;
                let (_, writer) = self.open_file(FileKind::Navigation, period, now_gps_ms)?;
                self.nav = Some(OpenFile { period, writer });
                self.nav_last.clear();
            }
            if self.nav_last.get(&(letter, prn)) == Some(&record) {
                return Ok(false);
            }
            let open = self.nav.as_mut().context("fichier de navigation absent")?;
            open.writer.write_all(record.as_bytes())?;
            open.writer.flush()?;
            self.nav_last.insert((letter, prn), record.clone());
            Ok(true)
        })();
        match result {
            Ok(true) => {
                self.status
                    .rinex
                    .ephemerides_written
                    .fetch_add(1, Ordering::Relaxed);
            }
            Ok(false) => {}
            Err(e) => self.write_error(&e),
        }
    }

    /// Écrit l'époque en attente, si elle existe.
    fn flush_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if pending.sats.is_empty() {
            return;
        }
        match self.write_epoch(&pending) {
            Ok(()) => {
                self.status
                    .rinex
                    .epochs_written
                    .fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => self.write_error(&e),
        }
    }

    fn write_epoch(&mut self, pending: &PendingEpoch) -> Result<()> {
        if self.obs.as_ref().is_none_or(|f| f.period != pending.period) {
            self.close_obs()?;
            let (name, writer) =
                self.open_file(FileKind::Observation, pending.period, pending.gps_ms)?;
            self.status.set_rinex_file(Some(name));
            self.obs = Some(OpenFile {
                period: pending.period,
                writer,
            });
        }
        let Some(open) = self.obs.as_mut() else {
            bail!("fichier d'observations absent");
        };
        open.writer
            .write_all(rinex::epoch_record(pending.gps_ms, &pending.sats).as_bytes())?;
        open.writer.flush()?;
        Ok(())
    }

    /// Ouvre (ou reprend, en ajout) le fichier de la période. Renvoie son nom et son écrivain.
    /// L'en-tête n'est écrit que pour un fichier neuf ou vide.
    fn open_file(
        &self,
        kind: FileKind,
        period: i64,
        first_gps_ms: i64,
    ) -> Result<(String, BufWriter<File>)> {
        let start = calendar_of_unix_ms(period_start_unix_ms(period, i64::from(self.period_days)));
        let name = rinex::file_name(
            &self.station,
            &start,
            self.period_days,
            self.interval_s,
            kind,
        );
        let path = self.dir.join(&name);
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("création du dossier {}", self.dir.display()))?;
        let has_content = fs::metadata(&path).is_ok_and(|m| m.len() > 0);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("ouverture de {}", path.display()))?;
        let mut writer = BufWriter::new(file);
        if !has_content {
            let now = now_gps_ms();
            let header = match kind {
                FileKind::Observation => {
                    rinex::obs_header(&self.station, f64::from(self.interval_s), first_gps_ms, now)
                }
                FileKind::Navigation => rinex::nav_header(now),
            };
            writer.write_all(header.as_bytes())?;
            writer.flush()?;
        }
        info!(file = %path.display(), "fichier RINEX ouvert");
        Ok((name, writer))
    }

    fn close_obs(&mut self) -> Result<()> {
        if let Some(mut open) = self.obs.take() {
            open.writer.flush()?;
        }
        Ok(())
    }

    fn close_nav(&mut self) -> Result<()> {
        if let Some(mut open) = self.nav.take() {
            open.writer.flush()?;
        }
        Ok(())
    }

    fn write_error(&self, error: &anyhow::Error) {
        self.status
            .rinex
            .write_errors
            .fetch_add(1, Ordering::Relaxed);
        let text = format!("{error:#}");
        self.status.set_rinex_error(text.clone());
        warn!(error = %text, "écriture RINEX impossible");
    }

    /// Écrit ce qui reste et ferme les fichiers (fin de l'arrêt ou fermeture de la file).
    fn finish(&mut self) {
        self.flush_pending();
        if let Err(e) = self.close_obs().and_then(|()| self.close_nav()) {
            self.write_error(&e);
        }
        self.status.set_rinex_file(None);
    }
}

/// Instant Unix courant, en millisecondes.
fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Temps GPS courant, en millisecondes.
fn now_gps_ms() -> i64 {
    gps_ms_from_unix_ms(unix_now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gnss_time::{midnight_unix_ms, MS_PER_WEEK};
    use crate::msm::test_support::{msm7_frame, TestCell, TestSat};
    use std::path::Path;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gnss-base-rinex-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn config(dir: &Path, enabled: bool) -> Config {
        let mut cfg = Config::parse(
            r#"
[receiver]
port = "/dev/null"

[base]
mode = "fixed"
latitude = 48.0
longitude = 2.0
height_m = 100.0

[[ntrip]]
host = "192.0.2.1"
mountpoint = "BASE"
password = "x"
"#,
        )
        .unwrap();
        cfg.rinex.enabled = enabled;
        cfg.rinex.directory = dir.to_string_lossy().into_owned();
        cfg.station.name = "BASE".into();
        cfg
    }

    /// Une satellite GPS G05 observée sur le signal L1 C/A (identifiant 2).
    fn one_sat() -> TestSat {
        TestSat {
            prn: 5,
            rough_ms: 70,
            rough_mod: 0,
            rough_rate: 0,
            cells: vec![TestCell {
                sig_id: 2,
                fine_pr: 1000,
                fine_phr: 2000,
                lock: 10,
                half: false,
                cnr_raw: 400,
                fine_rate: 0,
            }],
        }
    }

    /// Trame MSM7 GPS dont l'époque est l'instant GPS `gps_ms`.
    fn epoch_frame(gps_ms: i64) -> Vec<u8> {
        let tow = gps_ms.rem_euclid(MS_PER_WEEK) as u64;
        msm7_frame(1077, tow, &[one_sat()])
    }

    fn rinex_files(dir: &Path, suffix: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(suffix))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_header_and_one_epoch_block_with_long_file_name() {
        let dir = temp_dir("single");
        let cfg = config(&dir, true);
        let status = Arc::new(Status::new(&[]));
        let mut rec = Recorder::new(&cfg, Arc::clone(&status));

        let gps = gps_ms_from_unix_ms(midnight_unix_ms(2026, 12, 12) + 12 * 3_600_000);
        rec.handle_frame(epoch_frame(gps), gps);
        rec.finish();

        let names = rinex_files(&dir, "_MO.rnx");
        assert_eq!(names, vec!["BASE00XXX_R_20263460000_01D_01S_MO.rnx"]);
        let text = fs::read_to_string(dir.join(&names[0])).unwrap();
        assert!(text.starts_with("     3.04"), "{text}");
        assert!(text.contains("OBSERVATION DATA"));
        assert!(text
            .lines()
            .any(|l| l.starts_with("BASE") && l.trim_end().ends_with("MARKER NAME")));
        assert!(text.contains("TIME OF FIRST OBS"));
        assert_eq!(text.matches("END OF HEADER").count(), 1);
        let epochs: Vec<&str> = text.lines().filter(|l| l.starts_with('>')).collect();
        assert_eq!(epochs.len(), 1);
        assert!(epochs[0].starts_with("> 2026 12 12 12 00"), "{}", epochs[0]);
        assert!(text.lines().any(|l| l.starts_with("G05")), "{text}");
        assert_eq!(status.rinex.epochs_written.load(Ordering::Relaxed), 1);
        assert_eq!(status.rinex.write_errors.load(Ordering::Relaxed), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Époques à 23:59:59, 00:00:00 et 00:00:01 UTC : deux fichiers, un par jour.
    #[test]
    fn rotates_at_utc_midnight() {
        let dir = temp_dir("rotation");
        let cfg = config(&dir, true);
        let status = Arc::new(Status::new(&[]));
        let mut rec = Recorder::new(&cfg, Arc::clone(&status));

        let midnight = midnight_unix_ms(2026, 12, 12);
        for unix in [midnight - 1_000, midnight, midnight + 1_000] {
            let gps = gps_ms_from_unix_ms(unix);
            rec.handle_frame(epoch_frame(gps), gps);
        }
        rec.finish();

        let names = rinex_files(&dir, "_MO.rnx");
        assert_eq!(
            names,
            vec![
                "BASE00XXX_R_20263450000_01D_01S_MO.rnx",
                "BASE00XXX_R_20263460000_01D_01S_MO.rnx",
            ]
        );
        let count = |name: &str| {
            fs::read_to_string(dir.join(name))
                .unwrap()
                .lines()
                .filter(|l| l.starts_with('>'))
                .count()
        };
        assert_eq!(count(&names[0]), 1);
        assert_eq!(count(&names[1]), 2);
        assert_eq!(status.rinex.epochs_written.load(Ordering::Relaxed), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Enregistrement désactivé : aucune tâche, aucun fichier, aucun dossier créé.
    #[tokio::test]
    async fn disabled_recording_creates_nothing() {
        let dir = temp_dir("disabled");
        let cfg = config(&dir, false);
        let status = Arc::new(Status::new(&[]));
        assert!(start(&cfg, &status).is_none());
        assert!(!dir.exists());
    }
}
