//! Port série réel (crate `serialport`, bloquant) relié aux canaux de `ReceiverLink`.
//!
//! Deux threads dédiés : l'un lit le port et publie les blocs reçus, l'autre écrit les
//! commandes. Le reste de l'application ne voit que des canaux tokio.

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::config::ReceiverConfig;
use crate::receiver::ReceiverLink;

/// Ouvre le port du récepteur. Le lien se ferme (canal `rx` clos) si le port tombe.
pub fn open(cfg: &ReceiverConfig) -> Result<ReceiverLink> {
    let port = serialport::new(&cfg.port, cfg.baud)
        .timeout(Duration::from_millis(200))
        .open()
        .with_context(|| format!("ouverture du port {} à {} bauds", cfg.port, cfg.baud))?;
    info!(port = %cfg.port, baud = cfg.baud, "port série ouvert");

    let mut reader = port.try_clone().context("duplication du port série")?;
    let mut writer = port;

    let (rx_tx, rx) = mpsc::channel::<Vec<u8>>(256);
    std::thread::Builder::new()
        .name("serial-rx".into())
        .spawn(move || {
            let mut buf = vec![0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => {}
                    Ok(n) => {
                        if rx_tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::TimedOut => {}
                    Err(e) => {
                        warn!(error = %e, "lecture du port série interrompue");
                        break;
                    }
                }
            }
        })
        .context("lancement du thread de lecture série")?;

    let (tx, mut tx_rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::Builder::new()
        .name("serial-tx".into())
        .spawn(move || {
            while let Some(bytes) = tx_rx.blocking_recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        })
        .context("lancement du thread d'écriture série")?;

    Ok(ReceiverLink { rx, tx })
}
