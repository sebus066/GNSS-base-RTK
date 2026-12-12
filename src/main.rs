use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

use gnss_base_rtk::config::Config;
use gnss_base_rtk::ntrip::{self, Backoff};
use gnss_base_rtk::status::Status;
use gnss_base_rtk::web::{self, Control};
use gnss_base_rtk::{driver, receiver, recorder, serial};

const DEFAULT_CONFIG: &str = "gnss-base-rtk.toml";
const RETRY_SERIAL: Duration = Duration::from_secs(5);
/// File d'attente par caster (≈ 170 s de RTCM à 6 messages/s).
const QUEUE_FRAMES: usize = 1024;
/// Délai accordé à l'enregistreur RINEX pour écrire ce qui reste à l'arrêt.
const RECORDER_STOP: Duration = Duration::from_secs(5);

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().with_target(false).init();

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_CONFIG.to_string());
    let cfg = Config::load(&path)?;
    info!(config = %path, casters = cfg.ntrip.len(), "configuration chargée");

    let labels: Vec<(String, String)> = cfg
        .ntrip
        .iter()
        .map(|n| {
            (
                format!("{}:{}", n.host, n.port),
                n.mountpoint.trim_start_matches('/').to_string(),
            )
        })
        .collect();
    let status = Arc::new(Status::new(&labels));
    status
        .rinex
        .enabled
        .store(cfg.rinex.enabled, Ordering::Relaxed);
    // Enregistreur RINEX (absent si désactivé) : sa file reçoit les trames utiles au RINEX.
    let recording = recorder::start(&cfg, &status);
    let (recorder_tx, recorder_task) = match recording {
        Some(r) => (Some(r.sender), Some(r.task)),
        None => (None, None),
    };

    if let Some(web_cfg) = &cfg.status {
        let control = Arc::new(Control {
            config_path: PathBuf::from(&path),
            password: web_cfg.password.clone(),
        });
        if control.password.is_empty() {
            warn!("pas de [status] password : la configuration à distance est désactivée");
        }
        let listener = TcpListener::bind(&web_cfg.listen)
            .await
            .with_context(|| format!("ouverture de la page d'état sur {}", web_cfg.listen))?;
        info!(listen = %web_cfg.listen, "interface web disponible");
        let st = status.clone();
        tokio::spawn(async move {
            if let Err(err) = web::serve(listener, st, control).await {
                error!(error = %err, "interface web arrêtée");
            }
        });
    }

    // Un envoyeur NTRIP par caster, chacun avec sa file et ses compteurs.
    let mut sinks = Vec::with_capacity(cfg.ntrip.len());
    let mut uploaders = Vec::with_capacity(cfg.ntrip.len());
    for (caster, caster_status) in cfg.ntrip.iter().zip(&status.casters) {
        let (tx, rx) = mpsc::channel::<Vec<u8>>(QUEUE_FRAMES);
        sinks.push(tx);
        uploaders.push(tokio::spawn(ntrip::run(
            caster.clone(),
            rx,
            Backoff::default(),
            caster_status.clone(),
        )));
    }

    let simulate = std::env::var("GNSS_BASE_SIMULATE").is_ok_and(|v| v == "1");
    if simulate {
        warn!("mode simulation : position et satellites fictifs, aucun port série utilisé");
    }
    let base = (
        cfg.station.latitude.unwrap_or(48.853012),
        cfg.station.longitude.unwrap_or(2.349014),
        cfg.station.height_m.unwrap_or(35.0),
    );
    tokio::select! {
        () = async {
            if simulate {
                gnss_base_rtk::simulate::run(status.clone(), base, sinks.clone()).await;
            } else {
                supervise(&cfg, &sinks, recorder_tx.as_ref(), &status).await;
            }
        } => {}
        res = tokio::signal::ctrl_c() => {
            res?;
            info!("arrêt demandé");
        }
    }
    for uploader in &uploaders {
        uploader.abort();
    }
    // Fermer la file : l'enregistreur écrit ce qui reste puis se termine.
    drop(recorder_tx);
    if let Some(task) = recorder_task {
        match tokio::time::timeout(RECORDER_STOP, task).await {
            Ok(Ok(())) => info!("fichiers RINEX fermés"),
            Ok(Err(err)) => error!(error = %err, "enregistreur RINEX arrêté anormalement"),
            Err(_) => warn!("enregistreur RINEX : délai d'arrêt dépassé"),
        }
    }
    Ok(())
}

/// Ouvre le port, configure le récepteur, diffuse le RTCM ; recommence après une panne.
async fn supervise(
    cfg: &Config,
    sinks: &[mpsc::Sender<Vec<u8>>],
    recorder: Option<&mpsc::Sender<Vec<u8>>>,
    status: &Status,
) {
    let plan = match driver::plan(cfg, cfg.rinex.enabled) {
        Ok(plan) => plan,
        Err(err) => {
            error!(error = %format!("{err:#}"), "configuration du récepteur invalide");
            return;
        }
    };
    for warning in &plan.warnings {
        warn!("{warning}");
    }
    let commands = plan.configuration;
    let nmea_commands = plan.nmea;
    let reply = plan.reply;
    let ack_timeout = Duration::from_millis(cfg.receiver.command_timeout_ms);
    loop {
        let outcome = async {
            let mut link = serial::open(&cfg.receiver)?;
            status.serial_open.store(true, Ordering::Relaxed);
            let mut leftover = receiver::configure(&mut link, &commands, reply, ack_timeout).await?;
            status.configured.store(true, Ordering::Relaxed);
            info!("récepteur configuré en base, diffusion RTCM active");
            if !nmea_commands.is_empty() {
                // Non fatal : un refus NMEA ne doit pas empêcher la diffusion RTCM.
                match receiver::configure(&mut link, &nmea_commands, reply, ack_timeout).await {
                    Ok(more) => leftover.extend(more),
                    Err(err) => {
                        let text = format!("{err:#}");
                        warn!(error = %text, "phrases NMEA refusées : position et satellites indisponibles");
                        status.set_error(format!("NMEA : {text}"));
                    }
                }
            }
            let outputs = receiver::Outputs {
                casters: sinks,
                caster_messages: &cfg.rtcm.messages,
                recorder,
            };
            receiver::forward_rtcm(&mut link, &leftover, &outputs, status).await
        }
        .await;
        if let Err(err) = outcome {
            let text = format!("{err:#}");
            error!(error = %text, "liaison récepteur interrompue");
            status.set_error(format!("récepteur : {text}"));
        }
        status.serial_open.store(false, Ordering::Relaxed);
        status.configured.store(false, Ordering::Relaxed);
        tokio::time::sleep(RETRY_SERIAL).await;
    }
}
