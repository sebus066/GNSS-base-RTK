use std::time::Duration;

use anyhow::Result;
use tokio::sync::mpsc;
use tracing::{error, info};

use rtkbase_rs::config::Config;
use rtkbase_rs::ntrip::{self, Backoff};
use rtkbase_rs::{receiver, serial, um980};

const DEFAULT_CONFIG: &str = "rtkbase.toml";
const RETRY_SERIAL: Duration = Duration::from_secs(5);
/// File d'attente entre le port série et l'envoi NTRIP (≈ 170 s de RTCM à 6 messages/s).
const QUEUE_FRAMES: usize = 1024;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_CONFIG.to_string());
    let cfg = Config::load(&path)?;
    info!(config = %path, "configuration chargée");

    let (frames_tx, frames_rx) = mpsc::channel::<Vec<u8>>(QUEUE_FRAMES);
    let uploader = tokio::spawn(ntrip::run(cfg.ntrip.clone(), frames_rx, Backoff::default()));

    tokio::select! {
        () = supervise(&cfg, frames_tx) => {}
        res = tokio::signal::ctrl_c() => {
            res?;
            info!("arrêt demandé");
        }
    }
    uploader.abort();
    Ok(())
}

/// Ouvre le port, configure le récepteur, relaie le RTCM ; recommence après une panne.
async fn supervise(cfg: &Config, frames: mpsc::Sender<Vec<u8>>) {
    let commands = um980::configuration_commands(&cfg.receiver, &cfg.base, &cfg.rtcm);
    let ack_timeout = Duration::from_millis(cfg.receiver.command_timeout_ms);
    loop {
        let outcome = async {
            let mut link = serial::open(&cfg.receiver)?;
            let leftover = receiver::configure(&mut link, &commands, ack_timeout).await?;
            info!("récepteur configuré en base, relais RTCM actif");
            receiver::forward_rtcm(&mut link, &leftover, &frames).await
        }
        .await;
        if let Err(err) = outcome {
            error!(error = %format!("{err:#}"), "liaison récepteur interrompue");
        }
        tokio::time::sleep(RETRY_SERIAL).await;
    }
}
