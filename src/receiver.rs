//! Dialogue avec le récepteur : envoi de la configuration et diffusion du RTCM.
//!
//! Le port série est représenté par deux canaux (`ReceiverLink`) : ce module ne sait
//! pas s'il parle à un vrai port (voir `serial.rs`) ou à un simulateur dans les tests.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::sync::mpsc;
use tokio::time::{timeout_at, Instant};
use tracing::{info, warn};

use crate::config::{RINEX_EPH_MESSAGES, RINEX_OBS_MESSAGES};
use crate::nmea::{self, Lines, Sentence};
use crate::rtcm::Framer;
use crate::status::Status;
use crate::um980::Ack;

/// Octets lus depuis le récepteur (`rx`) et octets à lui envoyer (`tx`).
pub struct ReceiverLink {
    pub rx: mpsc::Receiver<Vec<u8>>,
    pub tx: mpsc::Sender<Vec<u8>>,
}

/// Commande à envoyer au récepteur : trame sur le fil, nom d'appariement, libellé.
#[derive(Debug, Clone)]
pub struct Command {
    /// Nom que le récepteur répète dans son acquittement (ex. `RTCM1005`, `setdatainout`).
    pub name: String,
    /// Octets exacts à écrire sur le port (texte CRLF ou trame binaire UBX).
    pub frame: Vec<u8>,
    /// Texte lisible pour les traces et les erreurs.
    pub label: String,
    /// Délai d'acquittement propre à cette commande (ex. redémarrage), sinon le délai commun.
    pub timeout: Option<Duration>,
}

/// Lit le prochain acquittement du tampon : (nom de la commande acquittée, résultat).
pub type ReplyParser = fn(&mut Vec<u8>) -> Option<(String, Ack)>;

/// Envoie chaque commande et attend son acquittement avant la suivante.
/// Renvoie les octets reçus qui ne faisaient pas partie des acquittements (début du flux RTCM).
pub async fn configure(
    link: &mut ReceiverLink,
    commands: &[Command],
    reply: ReplyParser,
    ack_timeout: Duration,
) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    for cmd in commands {
        link.tx
            .send(cmd.frame.clone())
            .await
            .map_err(|_| anyhow!("port série fermé"))?;
        let deadline = Instant::now() + cmd.timeout.unwrap_or(ack_timeout);

        let ack = loop {
            if let Some((got, ack)) = reply(&mut buf) {
                if got == cmd.name {
                    break ack;
                }
                warn!(reply = %got, "acquittement inattendu, ignoré");
                continue;
            }
            let chunk = timeout_at(deadline, link.rx.recv())
                .await
                .with_context(|| format!("pas d'acquittement pour `{}`", cmd.label))?
                .ok_or_else(|| anyhow!("port série fermé"))?;
            buf.extend_from_slice(&chunk);
            if buf.len() > 64 * 1024 {
                buf.drain(..buf.len() - 4096);
            }
        };

        match ack {
            Ack::Ok => info!(command = %cmd.label, "acquittée"),
            Ack::Error(reason) => bail!("le récepteur a refusé `{}` : {reason}", cmd.label),
        }
    }
    Ok(buf)
}

/// Destinations des trames RTCM reçues.
pub struct Outputs<'a> {
    /// Une file par caster ; `status.casters[i]` porte les compteurs du caster `i`.
    pub casters: &'a [mpsc::Sender<Vec<u8>>],
    /// Numéros relayés aux casters (`rtcm.messages`). Les autres trames numérotées
    /// ne vont qu'à l'enregistreur ; les trames sans numéro sont relayées.
    pub caster_messages: &'a [u16],
    /// File de l'enregistreur RINEX, si l'enregistrement est actif.
    pub recorder: Option<&'a mpsc::Sender<Vec<u8>>>,
}

/// Messages utiles au RINEX (observations MSM et éphémérides).
fn is_rinex_message(message: u16) -> bool {
    RINEX_OBS_MESSAGES.contains(&message) || RINEX_EPH_MESSAGES.contains(&message)
}

/// Lit le flux du récepteur, découpe les trames RTCM et les répartit entre les destinations.
///
/// Une file pleine n'arrête pas les autres destinations : la trame est seulement comptée
/// comme perdue. Ne retourne qu'en cas d'erreur (port fermé, tous les casters arrêtés).
pub async fn forward_rtcm(
    link: &mut ReceiverLink,
    leftover: &[u8],
    out: &Outputs<'_>,
    status: &Status,
) -> Result<()> {
    let mut framer = Framer::new();
    let mut nmea_lines = Lines::new();
    apply_nmea(&mut nmea_lines, leftover, status);
    let mut pending = framer.push(leftover);
    status
        .crc_errors
        .store(framer.crc_errors(), std::sync::atomic::Ordering::Relaxed);
    loop {
        for frame in pending.drain(..) {
            status
                .frames_received
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let message = frame.message_type();
            status.count_message(message);
            fan_out(&frame.bytes, message, out, status)?;
        }
        let chunk = link
            .rx
            .recv()
            .await
            .ok_or_else(|| anyhow!("port série fermé"))?;
        apply_nmea(&mut nmea_lines, &chunk, status);
        pending = framer.push(&chunk);
        status
            .crc_errors
            .store(framer.crc_errors(), std::sync::atomic::Ordering::Relaxed);
        if framer.crc_errors() > 0 && framer.crc_errors().is_multiple_of(500) {
            warn!(
                crc_errors = framer.crc_errors(),
                "trames RTCM avec CRC invalide"
            );
        }
    }
}

/// Met à jour la position et les satellites à partir des phrases NMEA du flux.
fn apply_nmea(lines: &mut Lines, data: &[u8], status: &Status) {
    for line in lines.push(data) {
        let Some(body) = nmea::verify(&line) else {
            continue;
        };
        match nmea::parse(body) {
            Sentence::Gga(gga) => status.set_position(gga),
            Sentence::Gsv {
                constellation,
                in_view,
                snr_avg,
                sequence,
                sats,
            } => {
                status.set_satellites(constellation, in_view, snr_avg);
                status.set_sky(constellation, sequence, &sats);
            }
            Sentence::Other => {}
        }
    }
}

/// Copie une trame vers l'enregistreur (si la trame lui est utile) et vers chaque caster
/// encore vivant (si son numéro est relayé).
fn fan_out(frame: &[u8], message: Option<u16>, out: &Outputs<'_>, status: &Status) -> Result<()> {
    if let Some(recorder) = out.recorder {
        if message.is_some_and(is_rinex_message) {
            if let Err(mpsc::error::TrySendError::Full(_)) = recorder.try_send(frame.to_vec()) {
                status
                    .rinex
                    .frames_dropped
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    if !message.is_none_or(|m| out.caster_messages.contains(&m)) {
        return Ok(());
    }
    let mut alive = 0usize;
    for (sink, caster) in out.casters.iter().zip(&status.casters) {
        match sink.try_send(frame.to_vec()) {
            Ok(()) => alive += 1,
            Err(mpsc::error::TrySendError::Full(_)) => {
                alive += 1;
                let dropped = caster
                    .frames_dropped
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                if dropped == 1 || dropped.is_multiple_of(100) {
                    warn!(caster = %caster.label, dropped, "file d'envoi pleine : trames perdues");
                }
            }
            // Le envoyeur de ce caster s'est arrêté : les autres continuent.
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
    if alive == 0 {
        bail!("tous les envois NTRIP sont arrêtés");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtcm;
    use crate::um980;
    use std::sync::Arc;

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

    fn status_for(n: usize) -> Arc<Status> {
        let casters: Vec<(String, String)> = (0..n)
            .map(|i| (format!("caster{i}:2102"), format!("MNT{i}")))
            .collect();
        Arc::new(Status::new(&casters))
    }

    #[tokio::test]
    async fn configure_sends_commands_in_order_and_waits_for_acks() {
        let (mut link, _dev, mut seen) = fake_device();
        let cmds = vec![
            um980::command("RTCM1005 COM2 1"),
            um980::command("MODE BASE TIME 60 2 2.5"),
        ];
        configure(&mut link, &cmds, um980::take_reply, Duration::from_secs(2))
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
            &[um980::command("MODE BASE BAD")],
            um980::take_reply,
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
            &[um980::command("SAVECONFIG")],
            um980::take_reply,
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("pas d'acquittement"), "{err}");
    }

    /// Le même RTCM part vers les trois casters, et chaque caster compte ses trames.
    #[tokio::test]
    async fn fans_out_to_three_casters() {
        let (mut link, dev, mut seen) = fake_device();
        configure(
            &mut link,
            &[um980::command("SAVECONFIG")],
            um980::take_reply,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "SAVECONFIG");

        let status = status_for(3);
        let mut sinks = Vec::new();
        let mut outs = Vec::new();
        for _ in 0..3 {
            let (tx, rx) = mpsc::channel::<Vec<u8>>(16);
            sinks.push(tx);
            outs.push(rx);
        }

        let f1 = rtcm::encode(&[0x3E, 0xD0, 0x00, 0x01]);
        let st = status.clone();
        let task = tokio::spawn(async move {
            let out = Outputs {
                casters: &sinks,
                caster_messages: &[1005],
                recorder: None,
            };
            let _ = forward_rtcm(&mut link, &[], &out, &st).await;
        });
        dev.send(f1.clone()).await.unwrap();

        for rx in outs.iter_mut() {
            assert_eq!(rx.recv().await.unwrap(), f1);
        }
        assert_eq!(
            status
                .frames_received
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        assert_eq!(status.snapshot().messages.get(&1005), Some(&1));
        task.abort();
    }

    /// Un caster lent (file pleine) perd ses trames sans bloquer les autres.
    /// Phrase NMEA complète, avec sa somme de contrôle calculée.
    fn sentence(body: &str) -> Vec<u8> {
        format!("${body}*{:02X}\r\n", nmea::checksum(body)).into_bytes()
    }

    /// Les éphémérides (1019) n'arrivent qu'à l'enregistreur ; le 1005 va aux deux.
    #[tokio::test]
    async fn rinex_messages_reach_only_the_recorder() {
        let (mut link, dev, mut seen) = fake_device();
        configure(
            &mut link,
            &[um980::command("SAVECONFIG")],
            um980::take_reply,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "SAVECONFIG");

        let status = status_for(1);
        let (caster_tx, mut caster_rx) = mpsc::channel::<Vec<u8>>(16);
        let (rec_tx, mut rec_rx) = mpsc::channel::<Vec<u8>>(16);
        let st = status.clone();
        let task = tokio::spawn(async move {
            let out = Outputs {
                casters: &[caster_tx],
                caster_messages: &[1005],
                recorder: Some(&rec_tx),
            };
            let _ = forward_rtcm(&mut link, &[], &out, &st).await;
        });

        let eph = rtcm::encode(&[0x3F, 0xB0, 0x00, 0x01]); // 1019
        let pos = rtcm::encode(&[0x3E, 0xD0, 0x00, 0x01]); // 1005
        dev.send(eph.clone()).await.unwrap();
        dev.send(pos.clone()).await.unwrap();

        assert_eq!(rec_rx.recv().await.unwrap(), eph);
        // Premier message reçu par le caster : le 1005, l'éphéméride n'y est jamais passée.
        assert_eq!(caster_rx.recv().await.unwrap(), pos);
        assert_eq!(
            status
                .rinex
                .frames_dropped
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        task.abort();
    }

    #[tokio::test]
    async fn nmea_in_stream_updates_position_and_satellites() {
        let (mut link, dev, mut seen) = fake_device();
        configure(
            &mut link,
            &[um980::command("SAVECONFIG")],
            um980::take_reply,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "SAVECONFIG");

        let status = status_for(1);
        let (tx, _rx) = mpsc::channel::<Vec<u8>>(16);
        let st = status.clone();
        let task = tokio::spawn(async move {
            let out = Outputs {
                casters: &[tx],
                caster_messages: &[1005],
                recorder: None,
            };
            let _ = forward_rtcm(&mut link, &[], &out, &st).await;
        });
        // Une trame RTCM entre deux phrases NMEA : le tout doit être bien séparé.
        dev.send(sentence(
            "GNGGA,123519,4807.038,N,01131.000,E,4,12,0.8,545.4,M,46.9,M,,",
        ))
        .await
        .unwrap();
        dev.send(rtcm::encode(&[0x3E, 0xD0, 0x00, 0x01]))
            .await
            .unwrap();
        dev.send(sentence("GPGSV,1,1,02,01,40,083,46,02,17,308,41"))
            .await
            .unwrap();

        for _ in 0..100 {
            let snap = status.snapshot();
            if snap.position.is_some() && !snap.satellites.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let snap = status.snapshot();
        let position = snap.position.expect("position reçue");
        assert_eq!(position.fix, 4);
        assert_eq!(position.sats_used, 12);
        assert_eq!(snap.satellites["GPS"].in_view, 2);
        assert_eq!(snap.frames_received, 1);
        task.abort();
    }

    #[tokio::test]
    async fn slow_caster_drops_without_blocking_others() {
        let (mut link, dev, mut seen) = fake_device();
        configure(
            &mut link,
            &[um980::command("SAVECONFIG")],
            um980::take_reply,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(seen.recv().await.unwrap(), "SAVECONFIG");

        let status = status_for(2);
        let (slow_tx, _slow_rx) = mpsc::channel::<Vec<u8>>(1); // jamais lu : file vite pleine
        let (fast_tx, mut fast_rx) = mpsc::channel::<Vec<u8>>(16);
        let st = status.clone();
        let task = tokio::spawn(async move {
            let out = Outputs {
                casters: &[slow_tx, fast_tx],
                caster_messages: &[1005],
                recorder: None,
            };
            let _ = forward_rtcm(&mut link, &[], &out, &st).await;
        });

        let frame = rtcm::encode(&[0x3E, 0xD0, 0x00, 0x01]);
        for _ in 0..3 {
            dev.send(frame.clone()).await.unwrap();
        }
        for _ in 0..3 {
            assert_eq!(fast_rx.recv().await.unwrap(), frame);
        }
        let snap = status.snapshot();
        assert_eq!(snap.casters[0].frames_dropped, 2);
        assert_eq!(snap.casters[1].frames_dropped, 0);
        task.abort();
    }
}

#[cfg(test)]
mod zed_link_tests {
    use super::*;
    use crate::{config::BaseMode, config::ReceiverConfig, config::RtcmConfig, zed};

    /// Faux ZED-F9P : répond à chaque trame UBX par un ACK (ou un NAK), précédé de bruit RTCM.
    fn ubx_device(nak: bool) -> ReceiverLink {
        let (app_tx, mut dev_rx) = mpsc::channel::<Vec<u8>>(64);
        let (dev_tx, app_rx) = mpsc::channel::<Vec<u8>>(64);
        tokio::spawn(async move {
            while let Some(_frame) = dev_rx.recv().await {
                let id = if nak { 0x00 } else { 0x01 };
                let mut reply = vec![0xD3, 0x00, 0x13, 0x42];
                reply.extend(zed::frame(0x05, id, &[0x06, 0x8A]));
                if dev_tx.send(reply).await.is_err() {
                    break;
                }
            }
        });
        ReceiverLink {
            rx: app_rx,
            tx: app_tx,
        }
    }

    fn zed_plan() -> Vec<Command> {
        let receiver: ReceiverConfig = toml::from_str(
            "port = \"/dev/ttyACM0\"\nkind = \"zed-f9p\"\nrtcm_port = \"USB\"\nnmea = false\n",
        )
        .unwrap();
        let base = BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.0,
        };
        zed::plan(&receiver, &base, &RtcmConfig::default(), false)
            .unwrap()
            .0
    }

    #[tokio::test]
    async fn zed_configuration_is_acknowledged_after_rtcm_noise() {
        let mut link = ubx_device(false);
        let cmds = zed_plan();
        let leftover = configure(&mut link, &cmds, zed::take_reply, Duration::from_secs(2))
            .await
            .unwrap();
        // Les octets de bruit qui ne font pas partie d'un ACK ne sont pas rendus au flux RTCM.
        assert!(leftover.is_empty());
    }

    #[tokio::test]
    async fn zed_nak_is_reported_as_refusal() {
        let mut link = ubx_device(true);
        let cmds = zed_plan();
        let err = configure(&mut link, &cmds, zed::take_reply, Duration::from_secs(2))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("refusé"), "{err}");
        assert!(err.to_string().contains("UBX-ACK-NAK"), "{err}");
    }
}
