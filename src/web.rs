//! Interface HTTP de la passerelle.
//!
//! - Publique, lecture seule : `/` (état) et `/api/status` (JSON).
//! - Protégée par le mot de passe d'administration (`[status] password`) :
//!   `/config` (éditeur TOML), `/api/config` (lecture et enregistrement),
//!   `/api/restart` (redémarrage). Sans mot de passe, ces routes sont désactivées.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use tracing::{debug, info};

use crate::config::Config;
use crate::status::Status;

const INDEX_HTML: &str = include_str!("index.html");
const CONFIG_HTML: &str = include_str!("config.html");
const TEXT: &str = "text/plain; charset=utf-8";
const JSON: &str = "application/json";
const HTML: &str = "text/html; charset=utf-8";
const MAX_HEAD: usize = 8192;
const MAX_BODY: usize = 64 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const ADMIN_USER: &str = "admin";

/// Ce que la page de configuration peut lire et modifier.
#[derive(Debug)]
pub struct Control {
    pub config_path: PathBuf,
    /// Mot de passe d'administration. Vide = configuration à distance désactivée.
    pub password: String,
}

#[derive(Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

#[derive(Debug)]
pub struct Response {
    line: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    challenge: bool,
    restart: bool,
}

impl Response {
    fn new(line: &'static str, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            line,
            content_type,
            body: body.into(),
            challenge: false,
            restart: false,
        }
    }

    fn challenge(mut self) -> Self {
        self.challenge = true;
        self
    }

    fn restart(mut self) -> Self {
        self.restart = true;
        self
    }
}

pub async fn serve(
    listener: TcpListener,
    status: Arc<Status>,
    control: Arc<Control>,
) -> io::Result<()> {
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
        let control = control.clone();
        tokio::spawn(async move {
            if let Err(err) = handle(sock, &status, &control).await {
                debug!(%peer, error = %err, "requête web ignorée");
            }
        });
    }
}

async fn handle(mut sock: TcpStream, status: &Status, control: &Control) -> io::Result<()> {
    let response = match read_request(&mut sock).await? {
        Some(req) => route(&req, status, control),
        None => Response::new("400 Bad Request", TEXT, "requête invalide\n"),
    };
    write_response(&mut sock, &response).await?;
    if response.restart {
        // Laisse partir la réponse, puis quitte : systemd (Restart=always) relance la passerelle.
        info!("redémarrage demandé depuis la page de configuration");
        tokio::spawn(async {
            sleep(Duration::from_millis(500)).await;
            std::process::exit(0);
        });
    }
    Ok(())
}

async fn read_request(sock: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() >= MAX_HEAD {
            return Ok(None);
        }
        let n = read_some(sock, &mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or("").split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Ok(None);
    };
    let path = target.split('?').next().unwrap_or(target).to_string();

    let mut authorization = None;
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "authorization" => authorization = Some(value.trim().to_string()),
                "content-length" => match value.trim().parse() {
                    Ok(n) => content_length = n,
                    Err(_) => return Ok(None),
                },
                _ => {}
            }
        }
    }
    if content_length > MAX_BODY {
        return Ok(None);
    }

    let mut body = buf[head_end..].to_vec();
    while body.len() < content_length {
        let n = read_some(sock, &mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Ok(Some(Request {
        method: method.to_string(),
        path,
        authorization,
        body,
    }))
}

async fn read_some(sock: &mut TcpStream, chunk: &mut [u8]) -> io::Result<usize> {
    match timeout(READ_TIMEOUT, sock.read(chunk)).await {
        Ok(res) => res,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "délai de lecture")),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn write_response(sock: &mut TcpStream, resp: &Response) -> io::Result<()> {
    let challenge = if resp.challenge {
        "WWW-Authenticate: Basic realm=\"GNSS-base-RTK\"\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{challenge}\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.line,
        resp.content_type,
        resp.body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(&resp.body).await?;
    sock.shutdown().await
}

/// Choisit la réponse selon la méthode et le chemin.
pub fn route(req: &Request, status: &Status, control: &Control) -> Response {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => Response::new("200 OK", HTML, INDEX_HTML),
        ("GET", "/api/status") => Response::new(
            "200 OK",
            JSON,
            serde_json::to_vec(&status.snapshot()).expect("sérialisation JSON de l'état"),
        ),
        ("GET", "/config") => {
            protected(req, control, || Response::new("200 OK", HTML, CONFIG_HTML))
        }
        ("GET", "/api/config") => protected(req, control, || read_config(control)),
        ("POST", "/api/config") => protected(req, control, || save_config(req, control)),
        ("POST", "/api/restart") => protected(req, control, || {
            Response::new("200 OK", TEXT, "redémarrage en cours…\n").restart()
        }),
        (_, "/" | "/api/status" | "/config" | "/api/config" | "/api/restart") => {
            Response::new("405 Method Not Allowed", TEXT, "méthode non autorisée\n")
        }
        _ => Response::new("404 Not Found", TEXT, "introuvable\n"),
    }
}

/// Exécute `action` seulement si le mot de passe d'administration est configuré et fourni.
fn protected(req: &Request, control: &Control, action: impl FnOnce() -> Response) -> Response {
    if control.password.is_empty() {
        return Response::new(
            "403 Forbidden",
            TEXT,
            "configuration à distance désactivée : définir [status] password dans gnss-base-rtk.toml\n",
        );
    }
    if !authorized(req.authorization.as_deref(), &control.password) {
        return Response::new("401 Unauthorized", TEXT, "authentification requise\n").challenge();
    }
    action()
}

fn authorized(header: Option<&str>, password: &str) -> bool {
    let Some(encoded) = header.and_then(|h| h.strip_prefix("Basic ")) else {
        return false;
    };
    let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) else {
        return false;
    };
    let expected = format!("{ADMIN_USER}:{password}");
    constant_time_eq(&decoded, expected.as_bytes())
}

/// Comparaison sans sortie anticipée, pour ne pas révéler le mot de passe par le temps de réponse.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Erreur renvoyée à l'interface : `{"error": "..."}`.
fn json_error(line: &'static str, message: impl std::fmt::Display) -> Response {
    let body = serde_json::json!({ "error": message.to_string() });
    Response::new(line, JSON, body.to_string())
}

/// La configuration courante, lue sur le disque, en JSON.
fn read_config(control: &Control) -> Response {
    match Config::load(&control.config_path) {
        Ok(cfg) => match serde_json::to_vec(&cfg) {
            Ok(body) => Response::new("200 OK", JSON, body),
            Err(err) => json_error("500 Internal Server Error", err),
        },
        Err(err) => json_error("500 Internal Server Error", format!("{err:#}")),
    }
}

/// Reçoit la configuration en JSON, la valide, puis l'écrit en TOML
/// (fichier temporaire + renommage : l'ancien fichier reste intact en cas d'échec).
fn save_config(req: &Request, control: &Control) -> Response {
    let cfg: Config = match serde_json::from_slice(&req.body) {
        Ok(cfg) => cfg,
        Err(err) => return json_error("400 Bad Request", format!("données invalides : {err}")),
    };
    if let Err(err) = cfg.validate() {
        return json_error("400 Bad Request", format!("{err:#}"));
    }
    let text = match cfg.to_toml() {
        Ok(text) => text,
        Err(err) => return json_error("500 Internal Server Error", format!("{err:#}")),
    };
    let tmp = control.config_path.with_extension("toml.tmp");
    let written =
        std::fs::write(&tmp, &text).and_then(|()| std::fs::rename(&tmp, &control.config_path));
    match written {
        Ok(()) => {
            info!(path = %control.config_path.display(), "configuration enregistrée depuis la page web");
            Response::new(
                "200 OK",
                JSON,
                serde_json::json!({
                    "message": "Enregistré. Redémarrez la passerelle pour appliquer les changements."
                })
                .to_string(),
            )
        }
        Err(err) => json_error(
            "500 Internal Server Error",
            format!("écriture impossible : {err}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncReadExt;

    const VALID: &str = r#"
[receiver]
port = "/dev/ttyACM0"

[base]
mode = "survey-in"
seconds = 600
horizontal_accuracy_m = 2.0
vertical_accuracy_m = 2.5

[status]
password = "pw"

[[ntrip]]
host = "192.168.1.4"
mountpoint = "BASE"
password = "secret"
"#;

    fn status() -> Status {
        let s = Status::new(&[("192.168.1.4:2102".to_string(), "BASE".to_string())]);
        s.casters[0].frames_sent.fetch_add(3, Ordering::Relaxed);
        s.count_message(Some(1005));
        s
    }

    fn control(password: &str, name: &str) -> Control {
        let path =
            std::env::temp_dir().join(format!("gnss-base-web-{name}-{}.toml", std::process::id()));
        std::fs::write(&path, VALID).unwrap();
        Control {
            config_path: path,
            password: password.to_string(),
        }
    }

    fn req(method: &str, path: &str, auth: Option<&str>, body: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            authorization: auth.map(String::from),
            body: body.as_bytes().to_vec(),
        }
    }

    /// En-tête Basic pour `admin:<password>`.
    fn basic(password: &str) -> String {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}"));
        format!("Basic {token}")
    }

    /// Configuration de `VALID` en JSON, avec un autre temps de survey-in.
    fn json_with_seconds(seconds: u32) -> String {
        let mut cfg = Config::parse(VALID).unwrap();
        if let crate::config::BaseMode::SurveyIn { seconds: s, .. } = &mut cfg.base {
            *s = seconds;
        }
        serde_json::to_string(&cfg).unwrap()
    }

    fn body_text(resp: &Response) -> String {
        String::from_utf8(resp.body.clone()).unwrap()
    }

    #[test]
    fn public_pages_need_no_password() {
        let s = status();
        let c = control("", "public");
        let root = route(&req("GET", "/", None, ""), &s, &c);
        assert_eq!(root.line, "200 OK");
        assert!(body_text(&root).contains("GNSS-base-RTK"));
        let json = route(&req("GET", "/api/status", None, ""), &s, &c);
        let value: serde_json::Value = serde_json::from_slice(&json.body).unwrap();
        assert_eq!(value["casters"][0]["frames_sent"], 3);
        assert_eq!(value["messages"]["1005"], 1);
    }

    #[test]
    fn config_is_disabled_without_password() {
        let s = status();
        let c = control("", "disabled");
        let resp = route(&req("GET", "/config", Some(&basic("")), ""), &s, &c);
        assert_eq!(resp.line, "403 Forbidden");
    }

    #[test]
    fn config_requires_the_right_password() {
        let s = status();
        let c = control("pw", "auth");
        let none = route(&req("GET", "/config", None, ""), &s, &c);
        assert_eq!(none.line, "401 Unauthorized");
        assert!(none.challenge);
        let wrong = route(&req("GET", "/config", Some(&basic("nope")), ""), &s, &c);
        assert_eq!(wrong.line, "401 Unauthorized");
        let ok = route(&req("GET", "/config", Some(&basic("pw")), ""), &s, &c);
        assert_eq!(ok.line, "200 OK");
        assert!(body_text(&ok).contains("Casters NTRIP"));
    }

    #[test]
    fn reads_current_file_when_authorized() {
        let s = status();
        let c = control("pw", "read");
        let resp = route(&req("GET", "/api/config", Some(&basic("pw")), ""), &s, &c);
        assert_eq!(resp.line, "200 OK");
        assert_eq!(resp.content_type, JSON);
        assert!(body_text(&resp).contains("\"host\":\"192.168.1.4\""));
    }

    #[test]
    fn rejects_invalid_toml_and_keeps_old_file() {
        let s = status();
        let c = control("pw", "reject");
        let bad = route(
            &req(
                "POST",
                "/api/config",
                Some(&basic("pw")),
                "{\"receiver\":{\"port\":3}}",
            ),
            &s,
            &c,
        );
        assert_eq!(bad.line, "400 Bad Request");
        assert!(body_text(&bad).contains("error"));
        assert!(std::fs::read_to_string(&c.config_path)
            .unwrap()
            .contains("[[ntrip]]"));
    }

    #[test]
    fn saves_valid_config_atomically() {
        let s = status();
        let c = control("pw", "save");
        let resp = route(
            &req(
                "POST",
                "/api/config",
                Some(&basic("pw")),
                &json_with_seconds(1200),
            ),
            &s,
            &c,
        );
        assert_eq!(resp.line, "200 OK");
        assert!(std::fs::read_to_string(&c.config_path)
            .unwrap()
            .contains("seconds = 1200"));
        assert!(!c.config_path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn restart_needs_auth_and_flags_restart() {
        let s = status();
        let c = control("pw", "restart");
        assert!(!route(&req("POST", "/api/restart", None, ""), &s, &c).restart);
        assert!(route(&req("POST", "/api/restart", Some(&basic("pw")), ""), &s, &c).restart);
    }

    #[test]
    fn wrong_method_and_unknown_path() {
        let s = status();
        let c = control("pw", "methods");
        assert_eq!(
            route(&req("POST", "/api/status", None, ""), &s, &c).line,
            "405 Method Not Allowed"
        );
        assert_eq!(
            route(&req("GET", "/admin", None, ""), &s, &c).line,
            "404 Not Found"
        );
    }

    #[test]
    fn password_comparison_is_exact() {
        assert!(authorized(Some(&basic("pw")), "pw"));
        assert!(!authorized(Some(&basic("pw2")), "pw"));
        assert!(!authorized(Some("Basic !!!"), "pw"));
        assert!(!authorized(None, "pw"));
    }

    #[tokio::test]
    async fn serves_live_state_over_tcp() {
        let status = Arc::new(status());
        let control = Arc::new(control("", "tcp"));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, status.clone(), control));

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
        status.casters[0]
            .frames_sent
            .fetch_add(4, Ordering::Relaxed);
        assert_eq!(fetch().await["casters"][0]["frames_sent"], 7);
    }

    #[tokio::test]
    async fn saves_over_tcp_with_body() {
        let status = Arc::new(status());
        let control = Arc::new(control("pw", "tcpsave"));
        let path = control.config_path.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, status, control));

        let body = json_with_seconds(900);
        let request = format!(
            "POST /api/config HTTP/1.1\r\nHost: t\r\nAuthorization: {}\r\nContent-Length: {}\r\n\r\n{body}",
            basic("pw"),
            body.len()
        );
        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(request.as_bytes()).await.unwrap();
        let mut raw = String::new();
        sock.read_to_string(&mut raw).await.unwrap();
        assert!(raw.starts_with("HTTP/1.1 200 OK\r\n"), "{raw}");
        assert!(std::fs::read_to_string(path)
            .unwrap()
            .contains("seconds = 900"));
    }
}
