//! État de la passerelle, partagé entre les tâches et lu par la page web.
//! Un `CasterStatus` par caster ; les compteurs sont des atomiques, les textes des mutex
//! tenus très peu de temps.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use serde::Serialize;

#[derive(Debug)]
pub struct Status {
    started: Instant,
    pub serial_open: AtomicBool,
    pub configured: AtomicBool,
    /// Trames RTCM valides reçues du récepteur.
    pub frames_received: AtomicU64,
    pub crc_errors: AtomicU64,
    pub casters: Vec<Arc<CasterStatus>>,
    details: Mutex<Details>,
}

#[derive(Debug)]
pub struct CasterStatus {
    pub label: String,
    pub mountpoint: String,
    pub connected: AtomicBool,
    /// Tentatives échouées ou coupures.
    pub failures: AtomicU64,
    pub frames_sent: AtomicU64,
    /// Trames non envoyées car la file de ce caster était pleine.
    pub frames_dropped: AtomicU64,
    last_error: Mutex<Option<String>>,
}

#[derive(Debug, Default)]
struct Details {
    last_error: Option<String>,
    messages: BTreeMap<u16, u64>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Snapshot {
    pub uptime_s: u64,
    pub serial_open: bool,
    pub configured: bool,
    pub frames_received: u64,
    pub crc_errors: u64,
    pub messages: BTreeMap<u16, u64>,
    pub last_error: Option<String>,
    pub casters: Vec<CasterSnapshot>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct CasterSnapshot {
    pub caster: String,
    pub mountpoint: String,
    pub connected: bool,
    pub failures: u64,
    pub frames_sent: u64,
    pub frames_dropped: u64,
    pub last_error: Option<String>,
}

impl Status {
    /// `casters` : (adresse `hôte:port`, point de montage) pour chaque caster, dans l'ordre de la config.
    pub fn new(casters: &[(String, String)]) -> Self {
        Self {
            started: Instant::now(),
            serial_open: AtomicBool::new(false),
            configured: AtomicBool::new(false),
            frames_received: AtomicU64::new(0),
            crc_errors: AtomicU64::new(0),
            casters: casters
                .iter()
                .map(|(label, mount)| Arc::new(CasterStatus::new(label, mount)))
                .collect(),
            details: Mutex::new(Details::default()),
        }
    }

    fn details(&self) -> MutexGuard<'_, Details> {
        self.details.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Dernière erreur générale (récepteur).
    pub fn set_error(&self, message: impl Into<String>) {
        self.details().last_error = Some(message.into());
    }

    /// Compte une trame RTCM par numéro de message (les trames sans numéro sont ignorées).
    pub fn count_message(&self, message: Option<u16>) {
        if let Some(m) = message {
            *self.details().messages.entry(m).or_insert(0) += 1;
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let details = self.details();
        Snapshot {
            uptime_s: self.started.elapsed().as_secs(),
            serial_open: self.serial_open.load(Ordering::Relaxed),
            configured: self.configured.load(Ordering::Relaxed),
            frames_received: self.frames_received.load(Ordering::Relaxed),
            crc_errors: self.crc_errors.load(Ordering::Relaxed),
            messages: details.messages.clone(),
            last_error: details.last_error.clone(),
            casters: self.casters.iter().map(|c| c.snapshot()).collect(),
        }
    }
}

impl CasterStatus {
    fn new(label: &str, mountpoint: &str) -> Self {
        Self {
            label: label.to_string(),
            mountpoint: mountpoint.to_string(),
            connected: AtomicBool::new(false),
            failures: AtomicU64::new(0),
            frames_sent: AtomicU64::new(0),
            frames_dropped: AtomicU64::new(0),
            last_error: Mutex::new(None),
        }
    }

    pub fn set_error(&self, message: impl Into<String>) {
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.into());
    }

    fn snapshot(&self) -> CasterSnapshot {
        CasterSnapshot {
            caster: self.label.clone(),
            mountpoint: self.mountpoint.clone(),
            connected: self.connected.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
            frames_sent: self.frames_sent.load(Ordering::Relaxed),
            frames_dropped: self.frames_dropped.load(Ordering::Relaxed),
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> Status {
        Status::new(&[
            ("192.168.1.4:2102".to_string(), "BASE".to_string()),
            ("10.0.0.2:2101".to_string(), "ALT".to_string()),
        ])
    }

    #[test]
    fn counts_messages_and_reports_them() {
        let s = status();
        s.count_message(Some(1005));
        s.count_message(Some(1005));
        s.count_message(Some(1077));
        s.count_message(None);
        let snap = s.snapshot();
        assert_eq!(snap.messages.get(&1005), Some(&2));
        assert_eq!(snap.messages.get(&1077), Some(&1));
        assert_eq!(snap.messages.len(), 2);
    }

    #[test]
    fn last_error_is_kept_per_scope() {
        let s = status();
        s.set_error("récepteur KO");
        s.casters[1].set_error("mot de passe refusé");
        let snap = s.snapshot();
        assert_eq!(snap.last_error.as_deref(), Some("récepteur KO"));
        assert_eq!(snap.casters[0].last_error, None);
        assert_eq!(
            snap.casters[1].last_error.as_deref(),
            Some("mot de passe refusé")
        );
    }

    #[test]
    fn snapshot_lists_every_caster_in_order() {
        let s = status();
        s.casters[0].frames_sent.fetch_add(7, Ordering::Relaxed);
        s.casters[1].connected.store(true, Ordering::Relaxed);
        let snap = s.snapshot();
        assert_eq!(snap.casters.len(), 2);
        assert_eq!(snap.casters[0].caster, "192.168.1.4:2102");
        assert_eq!(snap.casters[0].frames_sent, 7);
        assert!(!snap.casters[0].connected);
        assert_eq!(snap.casters[1].mountpoint, "ALT");
        assert!(snap.casters[1].connected);
    }
}
