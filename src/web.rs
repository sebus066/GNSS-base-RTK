//! Page d'état HTTP en lecture seule : `/` (page HTML) et `/api/status` (JSON).
//! Pas de modification possible depuis le navigateur ; pas d'authentification (réseau local).

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use tracing::debug;

use crate::status::Status;

const INDEX_HTML: &str = include_str!("index.html");
const TEXT: &str = "text/plain; charset=utf-8";
const MAX_HEAD: usize = 4096;
const READ_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn serve(listener: TcpListener, status: Arc<Status>) -> io::Result<()> {
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(conn) => conn,
            Err(err) => {
                debug!(error = %err, "accept refusé");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let status = status.clone();
        tokio::spawn(async move {
            if let Err(err) = handle(sock, &status).await {
                debug!(%peer, error = %err, "requête de la page d'état ignorée");
            }
        });
    }
}

async fn handle(mut sock: TcpStream, status: &Status) -> io::Result<()> {
    let head = read_head(&mut sock).await?;
    let (line, content_type, body) = match request_target(&head) {
        Some((method, path)) => respond(method, path, status),
        None => ("400 Bad Request", TEXT, "requête invalide\n".to_string()),
    };
    let response = format!(
        "HTTP/1.1 {line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(response.as_bytes()).await?;
    sock.write_all(body.as_bytes()).await?;
    sock.shutdown().await
}

/// Lit l'en-tête de la requête (jusqu'à la ligne vide, borné à `MAX_HEAD` octets).
async fn read_head(sock: &mut TcpStream) -> io::Result<String> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        let n = match timeout(READ_TIMEOUT, sock.read(&mut chunk)).await {
            Ok(res) => res?,
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "délai de lecture")),
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_HEAD {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Méthode et cible (sans la query string) de la ligne de requête.
fn request_target(head: &str) -> Option<(&str, &str)> {
    let line = head.lines().next()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    Some((method, target.split('?').next().unwrap_or(target)))
}

/// Réponse pour une requête : (ligne de statut, type MIME, corps).
pub fn respond(method: &str, path: &str, status: &Status) -> (&'static str, &'static str, String) {
    if method != "GET" {
        return (
            "405 Method Not Allowed",
            TEXT,
            "méthode non autorisée\n".to_string(),
        );
    }
    match path {
        "/" => ("200 OK", "text/html; charset=utf-8", INDEX_HTML.to_string()),
        "/api/status" => (
            "200 OK",
            "application/json",
            serde_json::to_string(&status.snapshot()).expect("sérialisation JSON de l'état"),
        ),
        _ => ("404 Not Found", TEXT, "introuvable\n".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncReadExt;

    fn status() -> Status {
        let s = Status::new(&[("192.168.1.4:2102".to_string(), "BASE".to_string())]);
        s.casters[0].frames_sent.fetch_add(3, Ordering::Relaxed);
        s.count_message(Some(1005));
        s
    }

    #[test]
    fn root_serves_html_page() {
        let s = status();
        let (line, ctype, body) = respond("GET", "/", &s);
        assert_eq!(line, "200 OK");
        assert!(ctype.starts_with("text/html"));
        assert!(body.contains("RTKbase-rs"));
        assert!(body.contains("/api/status"));
    }

    #[test]
    fn api_serves_current_json() {
        let s = status();
        let (line, ctype, body) = respond("GET", "/api/status", &s);
        assert_eq!(line, "200 OK");
        assert_eq!(ctype, "application/json");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["casters"][0]["frames_sent"], 3);
        assert_eq!(json["casters"][0]["mountpoint"], "BASE");
        assert_eq!(json["messages"]["1005"], 1);
    }

    #[test]
    fn unknown_path_and_wrong_method() {
        let s = status();
        assert_eq!(respond("GET", "/admin", &s).0, "404 Not Found");
        assert_eq!(
            respond("POST", "/api/status", &s).0,
            "405 Method Not Allowed"
        );
    }

    #[test]
    fn request_target_strips_query() {
        assert_eq!(
            request_target("GET /api/status?x=1 HTTP/1.1\r\nHost: a\r\n\r\n"),
            Some(("GET", "/api/status"))
        );
        assert_eq!(request_target(""), None);
    }

    #[tokio::test]
    async fn serves_live_state_over_tcp() {
        let status = Arc::new(status());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, status.clone()));

        let fetch = || async {
            let mut sock = TcpStream::connect(addr).await.unwrap();
            sock.write_all(b"GET /api/status HTTP/1.1\r\nHost: test\r\n\r\n")
                .await
                .unwrap();
            let mut raw = String::new();
            sock.read_to_string(&mut raw).await.unwrap();
            assert!(raw.starts_with("HTTP/1.1 200 OK\r\n"), "{raw}");
            let body = raw.split("\r\n\r\n").nth(1).unwrap().to_string();
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };

        assert_eq!(fetch().await["casters"][0]["frames_sent"], 3);
        // L'état change dans la tâche d'envoi : la page suivante le reflète.
        status.casters[0]
            .frames_sent
            .fetch_add(4, Ordering::Relaxed);
        assert_eq!(fetch().await["casters"][0]["frames_sent"], 7);
    }
}
