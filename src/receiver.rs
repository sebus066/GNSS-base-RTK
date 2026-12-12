//! Dialogue avec le récepteur : envoi de la configuration et relais du RTCM.
//!
//! Le port série est représenté par deux canaux (`ReceiverLink`) : ce module ne sait
//! pas s'il parle à un vrai port (voir `serial.rs`) ou à un simulateur dans les tests.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::sync::mpsc;
use tokio::time::{timeout_at, Instant};
use tracing::{info, warn};

use crate::rtcm::Framer;
use crate::um980::{self, Ack};

/// Octets lus depuis le récepteur (`rx`) et octets à lui envoyer (`tx`).
pub struct ReceiverLink {
    pub rx: mpsc::Receiver<Vec<u8>>,
    pub tx: mpsc::Sender<Vec<u8>>,
}

/// Envoie chaque commande et attend son acquittement avant la suivante.
/// Renvoie les octets reçus qui ne faisaient pas partie des acquittements (début du flux RTCM).
pub async fn configure(
    link: &mut ReceiverLink,
    commands: &[String],
    ack_timeout: Duration,
) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    for cmd in commands {
        link.tx
            .send(um980::frame(cmd))
            .await
            .map_err(|_| anyhow!("port série fermé"))?;
        let name = um980::command_name(cmd);
        let deadline = Instant::now() + ack_timeout;

        let ack = loop {
            if let Some(line) = um980::take_ack_line(&mut buf) {
                if let Some((got, ack)) = um980::parse_ack(&line) {
                    if got == name {
                        break ack;
                    }
                    warn!(line, "acquittement inattendu, ignoré");
                }
                continue;
            }
            let chunk = timeout_at(deadline, link.rx.recv())
                .await
                .with_context(|| format!("pas d'acquittement pour `{cmd}`"))?
                .ok_or_else(|| anyhow!("port série fermé"))?;
            buf.extend_from_slice(&chunk);
            if buf.len() > 64 * 1024 {
                buf.drain(..buf.len() - 4096);
            }
        };

        match ack {
            Ack::Ok => info!(command = %cmd, "acquittée"),
            Ack::Error(reason) => bail!("le récepteur a refusé `{cmd}` : {reason}"),
        }
    }
    Ok(buf)
}

/// Lit le flux du récepteur, découpe les trames RTCM et les transmet à `out`.
/// Ne retourne qu'en cas d'erreur (port fermé, envoyeur arrêté).
pub async fn forward_rtcm(
    link: &mut ReceiverLink,
    leftover: &[u8],
    out: &mpsc::Sender<Vec<u8>>,
) -> Result<()> {
    let mut framer = Framer::new();
    let mut dropped: u64 = 0;

    let mut pending = framer.push(leftover);
    loop {
        for frame in pending.drain(..) {
            match out.try_send(frame.bytes) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    dropped += 1;
                    if dropped == 1 || dropped.is_multiple_of(100) {
                        warn!(dropped, "file d'envoi pleine : trames RTCM perdues");
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => bail!("envoi NTRIP arrêté"),
            }
        }
        let chunk = link
            .rx
            .recv()
            .await
            .ok_or_else(|| anyhow!("port série fermé"))?;
        pending = framer.push(&chunk);
        if framer.crc_errors() > 0 && framer.crc_errors().is_multiple_of(500) {
            warn!(
                crc_errors = framer.crc_errors(),
                "trames RTCM avec CRC invalide"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtcm;

    /// Faux récepteur : répond `OK` à chaque commande, sauf `MODE BASE BAD` (erreur).
    /// Renvoie (lien côté application, émetteur côté faux récepteur, commandes reçues).
    fn fake_device() -> (ReceiverLink, mpsc::Sender<Vec<u8>>, mpsc::Receiver<String>) {
        let (app_tx, mut dev_rx) = mpsc::channel::<Vec<u8>>(64);
        let (dev_tx, app_rx) = mpsc::channel::<Vec<u8>>(64);
        let (seen_tx, seen_rx) = mpsc::channel::<String>(64);
        let replies = dev_tx.clone();
        tokio::spawn(async move {
            let mut acc = Vec::new();
            while let Some(bytes) = dev_rx.recv().await {
                acc.extend(bytes);
                while let Some(pos) = acc.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = acc.drain(..=pos).collect();
                    let cmd = String::from_utf8_lossy(&line).trim().to_string();
                    let response = if cmd == "MODE BASE BAD" {
                        "Invalid parameter"
                    } else {
                        "OK"
                    };
                    let reply = format!("$command,{cmd},response: {response}*00\r\n");
                    let _ = replies.send(reply.into_bytes()).await;
                    let _ = seen_tx.send(cmd).await;
                }
            }
        });
        (
            ReceiverLink {
                rx: app_rx,
                tx: app_tx,
            },
            dev_tx,
            seen_rx,
        )
    }

    #[tokio::test]
    async fn configure_sends_commands_in_order_and_waits_for_acks() {
        let (mut link, _dev, mut seen) = fake_device();
        let cmds = vec![
            "RTCM1005 COM2 1".to_string(),
            "MODE BASE TIME 60 2 2.5".to_string(),
        ];
        configure(&mut link, &cmds, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "RTCM1005 COM2 1");
        assert_eq!(seen.recv().await.unwrap(), "MODE BASE TIME 60 2 2.5");
    }

    #[tokio::test]
    async fn configure_reports_refused_command() {
        let (mut link, _dev, _seen) = fake_device();
        let err = configure(
            &mut link,
            &["MODE BASE BAD".to_string()],
            Duration::from_secs(2),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("refusé"), "{err}");
    }

    #[tokio::test]
    async fn configure_times_out_without_ack() {
        // Le récepteur ne répond jamais, mais son canal reste ouvert (pas de « port fermé »).
        let (_silent_device, rx) = mpsc::channel::<Vec<u8>>(1);
        let (tx, _device_in) = mpsc::channel::<Vec<u8>>(8);
        let mut link = ReceiverLink { rx, tx };
        let err = configure(
            &mut link,
            &["SAVECONFIG".to_string()],
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("pas d'acquittement"), "{err}");
    }

    #[tokio::test]
    async fn forward_relays_rtcm_frames_after_configuration() {
        let (mut link, dev, mut seen) = fake_device();
        configure(
            &mut link,
            &["SAVECONFIG".to_string()],
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "SAVECONFIG");

        // Le récepteur émet deux trames, coupées en deux paquets série.
        let f1 = rtcm::encode(&[0x3E, 0xD0, 0x00, 0x01]);
        let f2 = rtcm::encode(&[0x41, 0x80, 0x09]);
        let stream: Vec<u8> = f1.iter().chain(f2.iter()).copied().collect();
        let (a, b) = stream.split_at(5);

        let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(16);
        let task = tokio::spawn(async move {
            let _ = forward_rtcm(&mut link, &[], &out_tx).await;
        });
        dev.send(a.to_vec()).await.unwrap();
        dev.send(b.to_vec()).await.unwrap();

        assert_eq!(out_rx.recv().await.unwrap(), f1);
        assert_eq!(out_rx.recv().await.unwrap(), f2);
        task.abort();
    }
}
