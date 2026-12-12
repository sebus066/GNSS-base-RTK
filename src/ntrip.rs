//! Envoi du RTCM au caster NTRIP en mode source, avec reconnexion automatique.
//!
//! - v1 : `SOURCE <motdepasse> /<point de montage>`, puis le flux brut.
//! - v2 : `POST /<point de montage> HTTP/1.1` avec `Authorization: Basic`, puis le
//!   flux en `Transfer-Encoding: chunked`.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tracing::{info, warn};

use crate::config::{NtripConfig, NtripVersion};
use crate::status::CasterStatus;

pub const USER_AGENT: &str = concat!("NTRIP GNSS-base-RTK/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Délais de reconnexion : `min` après la première erreur, doublé jusqu'à `max`.
#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub min: Duration,
    pub max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            min: Duration::from_secs(1),
            max: Duration::from_secs(30),
        }
    }
}

/// Requête d'ouverture de la source, selon la version NTRIP.
pub fn request(cfg: &NtripConfig) -> Vec<u8> {
    let mount = cfg.mountpoint.trim_start_matches('/');
    match cfg.protocol {
        NtripVersion::V1 => format!(
            "SOURCE {} /{}\r\nSource-Agent: {}\r\n\r\n",
            cfg.password, mount, USER_AGENT
        )
        .into_bytes(),
        NtripVersion::V2 => {
            let credentials = base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", cfg.username, cfg.password));
            format!(
                "POST /{mount} HTTP/1.1\r\nHost: {}:{}\r\nNtrip-Version: Ntrip/2.0\r\n\
                 User-Agent: {USER_AGENT}\r\nAuthorization: Basic {credentials}\r\n\
                 Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                cfg.host, cfg.port
            )
            .into_bytes()
        }
    }
}

/// Encadrement d'un bloc en `chunked` (HTTP/1.1, NTRIP v2).
pub fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:X}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    /// `ICY 200 OK` : NTRIP v1, pas d'en-têtes.
    Icy,
    /// `HTTP/1.x 200` : NTRIP v2, suivi d'en-têtes jusqu'à une ligne vide.
    Http,
}

/// Lit la ligne d'état. Tolérant : casse et espaces libres, toute version HTTP 1.x,
/// et codes d'erreur expliqués pour l'utilisateur.
fn check_status_line(line: &str) -> Result<Reply> {
    let line = line.trim();
    let mut parts = line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    let code = parts.next().unwrap_or("");
    if proto.eq_ignore_ascii_case("ICY") && code == "200" {
        return Ok(Reply::Icy);
    }
    if proto.to_ascii_uppercase().starts_with("HTTP/") && code == "200" {
        return Ok(Reply::Http);
    }
    match code {
        "401" => bail!("caster : identifiant ou mot de passe refusé (401)"),
        "403" => bail!("caster : accès refusé au point de montage (403)"),
        "404" => bail!("caster : point de montage inconnu (404)"),
        _ => bail!("caster : réponse refusée `{line}`"),
    }
}

async fn read_reply(reader: &mut BufReader<TcpStream>) -> Result<()> {
    let mut line = String::new();
    // Certains casters envoient des lignes vides avant leur réponse.
    for _ in 0..5 {
        line.clear();
        read_line(reader, &mut line).await?;
        if !line.trim().is_empty() {
            break;
        }
    }
    match check_status_line(&line)? {
        Reply::Icy => Ok(()),
        Reply::Http => {
            for _ in 0..64 {
                line.clear();
                read_line(reader, &mut line).await?;
                if line.trim_end().is_empty() {
                    return Ok(());
                }
            }
            bail!("caster : trop d'en-têtes dans la réponse")
        }
    }
}

async fn read_line(reader: &mut BufReader<TcpStream>, line: &mut String) -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    let n = timeout(REPLY_TIMEOUT, reader.read_line(line))
        .await
        .context("pas de réponse du caster")?
        .context("lecture de la réponse du caster")?;
    if n == 0 {
        bail!("le caster a fermé la connexion pendant la négociation");
    }
    Ok(())
}

/// Session unique : connexion, négociation, puis envoi des trames jusqu'à la fin du canal
/// (`Ok`) ou une erreur réseau (`Err`, à reconnecter). `connected` passe à vrai dès que
/// le caster accepte la source.
async fn session(
    cfg: &NtripConfig,
    frames: &mut mpsc::Receiver<Vec<u8>>,
    connected: &mut bool,
    status: &CasterStatus,
) -> Result<()> {
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .with_context(|| format!("délai dépassé en se connectant à {addr}"))?
        .with_context(|| format!("connexion à {addr}"))?;
    stream.set_nodelay(true).ok();

    let mut reader = BufReader::new(stream);
    reader
        .get_mut()
        .write_all(&request(cfg))
        .await
        .context("envoi de la requête SOURCE/POST")?;
    read_reply(&mut reader).await?;

    *connected = true;
    status.connected.store(true, Ordering::Relaxed);
    info!(caster = %addr, mountpoint = %cfg.mountpoint, "source acceptée par le caster");

    let (mut rd, mut wr) = reader.into_inner().into_split();
    let mut discard = [0u8; 256];
    loop {
        tokio::select! {
            frame = frames.recv() => {
                let Some(frame) = frame else {
                    return Ok(());
                };
                let out = match cfg.protocol {
                    NtripVersion::V1 => frame,
                    NtripVersion::V2 => chunk(&frame),
                };
                wr.write_all(&out).await.context("écriture vers le caster")?;
                status.frames_sent.fetch_add(1, Ordering::Relaxed);
            }
            n = rd.read(&mut discard) => match n {
                Ok(0) => bail!("le caster a fermé la connexion"),
                Ok(_) => {}
                Err(e) => return Err(e).context("lecture du caster"),
            },
        }
    }
}

/// Boucle de l'envoyeur : tant que le canal vit, maintient la source connectée.
/// Retourne quand l'émetteur des trames est fermé.
pub async fn run(
    cfg: NtripConfig,
    mut frames: mpsc::Receiver<Vec<u8>>,
    backoff: Backoff,
    status: Arc<CasterStatus>,
) {
    let mut delay = backoff.min;
    loop {
        let mut connected = false;
        let result = session(&cfg, &mut frames, &mut connected, &status).await;
        status.connected.store(false, Ordering::Relaxed);
        match result {
            Ok(()) => {
                info!(caster = %cfg.host, "canal RTCM fermé, arrêt de l'envoi NTRIP");
                return;
            }
            Err(err) => {
                if connected {
                    delay = backoff.min;
                }
                let text = format!("{err:#}");
                warn!(caster = %cfg.host, error = %text, retry_in = ?delay, "NTRIP : connexion perdue, nouvelle tentative");
                status.set_error(text);
                status.failures.fetch_add(1, Ordering::Relaxed);
            }
        }
        sleep(delay).await;
        delay = (delay * 2).min(backoff.max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn cfg(port: u16, protocol: NtripVersion) -> NtripConfig {
        NtripConfig {
            host: "127.0.0.1".into(),
            port,
            mountpoint: "/TEST".into(),
            password: "secret".into(),
            username: "base".into(),
            protocol,
        }
    }

    fn test_status() -> Arc<CasterStatus> {
        let status = crate::status::Status::new(&[("127.0.0.1:0".into(), "TEST".into())]);
        status.casters[0].clone()
    }

    /// Lit l'en-tête HTTP d'une requête jusqu'à la ligne vide.
    async fn read_request_head(sock: &mut TcpStream) -> Vec<u8> {
        let mut head = Vec::new();
        let mut buf = [0u8; 256];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0, "requête tronquée");
            head.extend_from_slice(&buf[..n]);
        }
        head
    }

    #[test]
    fn v1_request_is_source_line() {
        let req = String::from_utf8(request(&cfg(2102, NtripVersion::V1))).unwrap();
        assert!(req.starts_with("SOURCE secret /TEST\r\n"));
        assert!(req.ends_with("\r\n\r\n"));
    }

    #[test]
    fn v2_request_is_post_with_basic_auth_and_chunked() {
        let req = String::from_utf8(request(&cfg(2102, NtripVersion::V2))).unwrap();
        assert!(req.starts_with("POST /TEST HTTP/1.1\r\n"));
        assert!(req.contains("Ntrip-Version: Ntrip/2.0\r\n"));
        // base64("base:secret")
        assert!(req.contains("Authorization: Basic YmFzZTpzZWNyZXQ=\r\n"));
        assert!(req.contains("Transfer-Encoding: chunked\r\n"));
        assert!(req.ends_with("\r\n\r\n"));
    }

    #[test]
    fn chunk_encoding() {
        assert_eq!(chunk(b"abc"), b"3\r\nabc\r\n");
        assert_eq!(chunk(&[0u8; 255]).len(), 4 + 255 + 2); // "FF\r\n" + données + CRLF
        assert!(chunk(&[0u8; 255]).starts_with(b"FF\r\n"));
    }

    #[test]
    fn status_lines() {
        assert_eq!(check_status_line("ICY 200 OK\r\n").unwrap(), Reply::Icy);
        assert_eq!(check_status_line("HTTP/1.1 200 OK").unwrap(), Reply::Http);
        assert!(check_status_line("HTTP/1.1 403 Forbidden").is_err());
        assert!(check_status_line("SOURCETABLE 200 OK").is_err());
    }

    /// Faux caster : accepte une source v1, répond ICY, lit tout le flux jusqu'à fermeture.
    async fn fake_caster_v1(listener: TcpListener) -> Vec<u8> {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut buf = [0u8; 256];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.unwrap();
            assert!(n > 0, "requête tronquée");
            head.extend_from_slice(&buf[..n]);
        }
        assert!(head.starts_with(b"SOURCE secret /TEST\r\n"));
        sock.write_all(b"ICY 200 OK\r\n").await.unwrap();
        let mut body = Vec::new();
        sock.read_to_end(&mut body).await.unwrap();
        body
    }

    #[tokio::test]
    async fn uploads_frames_to_fake_caster_v1() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let caster = tokio::spawn(fake_caster_v1(listener));

        let (tx, rx) = mpsc::channel(16);
        let task = tokio::spawn(run(
            cfg(port, NtripVersion::V1),
            rx,
            Backoff::default(),
            test_status(),
        ));
        tx.send(b"ONE".to_vec()).await.unwrap();
        tx.send(b"TWO".to_vec()).await.unwrap();
        drop(tx); // fin du flux : la session se termine proprement

        let received = caster.await.unwrap();
        assert_eq!(received, b"ONETWO");
        task.await.unwrap();
    }

    /// NTRIP v2 : requête POST, corps en chunked, réponse HTTP/1.1.
    #[tokio::test]
    async fn uploads_chunked_to_fake_caster_v2() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let caster = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let head = read_request_head(&mut sock).await;
            sock.write_all(b"HTTP/1.1 200 OK\r\nServer: fake\r\n\r\n")
                .await
                .unwrap();
            let mut body = Vec::new();
            sock.read_to_end(&mut body).await.unwrap();
            (head, body)
        });

        let mut cfg = cfg(port, NtripVersion::V2);
        cfg.username = "base".into();
        let (tx, rx) = mpsc::channel(16);
        let task = tokio::spawn(run(cfg, rx, Backoff::default(), test_status()));
        tx.send(b"ONE".to_vec()).await.unwrap();
        tx.send(b"TWO".to_vec()).await.unwrap();
        drop(tx);

        let (head, body) = caster.await.unwrap();
        assert!(head.starts_with(b"POST /TEST HTTP/1.1\r\n"));
        assert_eq!(body, [chunk(b"ONE"), chunk(b"TWO")].concat());
        task.await.unwrap();
    }

    #[test]
    fn explains_refusals_and_accepts_variants() {
        assert!(check_status_line("HTTP/1.1 401 Unauthorized")
            .unwrap_err()
            .to_string()
            .contains("mot de passe"));
        assert!(check_status_line("HTTP/1.0 200 OK").is_ok());
        assert!(check_status_line("icy 200 ok").is_ok());
        assert!(check_status_line("HTTP/1.1 404 Not Found")
            .unwrap_err()
            .to_string()
            .contains("inconnu"));
    }

    /// Premier essai refusé (403), second accepté : vérifie la reconnexion.
    #[tokio::test]
    async fn reconnects_after_refusal() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let caster = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = first.read(&mut buf).await.unwrap();
            first
                .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            drop(first);
            fake_caster_v1(listener).await
        });

        let (tx, rx) = mpsc::channel(16);
        let backoff = Backoff {
            min: Duration::from_millis(20),
            max: Duration::from_millis(40),
        };
        let status = test_status();
        let task = tokio::spawn(run(
            cfg(port, NtripVersion::V1),
            rx,
            backoff,
            status.clone(),
        ));
        // Laisse le temps au premier essai d'échouer ; la trame suivante part sur la 2e connexion.
        sleep(Duration::from_millis(150)).await;
        tx.send(b"DATA".to_vec()).await.unwrap();
        drop(tx);

        assert_eq!(caster.await.unwrap(), b"DATA");
        assert_eq!(status.failures.load(Ordering::Relaxed), 1);
        task.await.unwrap();
    }
}
