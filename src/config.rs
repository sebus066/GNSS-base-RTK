//! Configuration TOML de GNSS-base-RTK.

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub receiver: ReceiverConfig,
    pub base: BaseMode,
    #[serde(default)]
    pub rtcm: RtcmConfig,
    /// Un bloc `[[ntrip]]` par caster : de 1 à `MAX_CASTERS`.
    pub ntrip: Vec<NtripConfig>,
    /// Page d'état HTTP (optionnelle) : absente = pas de serveur web.
    #[serde(default)]
    pub status: Option<StatusConfig>,
    /// Identité de la station (nom du marqueur, position de référence).
    #[serde(default)]
    pub station: StationConfig,
    /// Enregistrement RINEX pour le post-traitement.
    #[serde(default)]
    pub rinex: RinexConfig,
}

/// Enregistrement RINEX : un fichier par période.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RinexConfig {
    /// Enregistrer les observations et les éphémérides.
    #[serde(default)]
    pub enabled: bool,
    /// Durée couverte par chaque fichier : 24 ou 48 heures.
    #[serde(default = "default_rinex_period")]
    pub period_hours: u32,
    /// Dossier de destination sur la machine (chemin absolu).
    #[serde(default = "default_rinex_dir")]
    pub directory: String,
    /// Code pays ISO 3166-1 alpha-3 (3 lettres majuscules), 3e partie du nom de fichier.
    #[serde(default = "default_rinex_country")]
    pub country: String,
}

/// Messages RTCM d'observations ajoutés à la sortie du récepteur pour le RINEX.
pub const RINEX_OBS_MESSAGES: [u16; 4] = [1077, 1087, 1097, 1127];
/// Messages RTCM d'éphémérides (GPS, GLONASS, BeiDou, QZSS, Galileo I/NAV).
pub const RINEX_EPH_MESSAGES: [u16; 5] = [1019, 1020, 1042, 1044, 1046];
/// Période d'émission des éphémérides demandée au récepteur, en secondes.
pub const RINEX_EPH_PERIOD_S: f64 = 30.0;

impl Default for RinexConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            period_hours: default_rinex_period(),
            directory: default_rinex_dir(),
            country: default_rinex_country(),
        }
    }
}

/// Nom et position de référence de la station, pour les fichiers RINEX.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StationConfig {
    /// Nom du marqueur (4 caractères usuels, 9 au maximum), ex. `BASE`.
    #[serde(default = "default_station_name")]
    pub name: String,
    /// Position de référence connue, en degrés décimaux. Optionnelle.
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
    /// Hauteur ellipsoïdale de l'antenne, en mètres.
    #[serde(default)]
    pub height_m: Option<f64>,
}

impl Default for StationConfig {
    fn default() -> Self {
        Self {
            name: default_station_name(),
            latitude: None,
            longitude: None,
            height_m: None,
        }
    }
}

/// Nombre maximal de casters diffusés en parallèle.
pub const MAX_CASTERS: usize = 3;

/// Page d'état HTTP en lecture seule.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StatusConfig {
    /// Adresse d'écoute, ex. `0.0.0.0:8080`.
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Mot de passe de la page de configuration (utilisateur `admin`).
    /// Vide = la configuration à distance est désactivée.
    #[serde(default)]
    pub password: String,
}

/// Famille de récepteur GNSS : détermine les commandes de configuration envoyées.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum ReceiverKind {
    /// Unicore UM980 : commandes texte (`MODE BASE`, `RTCM1005 COM2 1`).
    #[default]
    #[serde(rename = "um980")]
    Um980,
    /// u-blox ZED-F9P : messages binaires UBX-CFG-VALSET.
    #[serde(rename = "zed-f9p")]
    ZedF9p,
    /// Septentrio mosaic-X5 : commandes texte CLI (sous-ensemble, voir README).
    #[serde(rename = "mosaic-x5")]
    MosaicX5,
    /// Quectel LG290P : commandes texte `$PQTM…` (voir README).
    #[serde(rename = "lg290p")]
    Lg290p,
}

/// Port série du récepteur.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiverConfig {
    /// Famille du récepteur : `um980`, `zed-f9p`, `mosaic-x5` ou `lg290p`.
    #[serde(default)]
    pub kind: ReceiverKind,
    /// Port série, typiquement `/dev/ttyACM0`.
    pub port: String,
    #[serde(default = "default_baud")]
    pub baud: u32,
    /// Port du UM980 sur lequel le RTCM est émis (ex. `COM2`).
    #[serde(default = "default_rtcm_port")]
    pub rtcm_port: String,
    /// Émettre `SAVECONFIG` après la configuration pour qu'elle survive à un redémarrage.
    #[serde(default = "default_true")]
    pub save_config: bool,
    /// Délai d'attente d'un acquittement pour chaque commande.
    #[serde(default = "default_ack_timeout_ms")]
    pub command_timeout_ms: u64,
    /// Demander au récepteur les phrases NMEA (position, satellites) sur `rtcm_port`.
    #[serde(default = "default_true")]
    pub nmea: bool,
    /// Phrases NMEA à demander, ex. `GNGGA`, `GPGSV`.
    #[serde(default = "default_nmea_messages")]
    pub nmea_messages: Vec<String>,
    /// Modèle du récepteur, ex. `UM980` (information de station, RTKcast).
    #[serde(default)]
    pub receiver_model: String,
    /// Type d'antenne, ex. `TRM59800.00 NONE` (information de station).
    #[serde(default)]
    pub antenna_model: String,
}

/// Mode de station de base : levé (survey-in) ou position fixe.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BaseMode {
    /// Auto-relevé : la base calcule sa position pendant `seconds`, puis émet.
    SurveyIn {
        seconds: u32,
        horizontal_accuracy_m: f64,
        vertical_accuracy_m: f64,
    },
    /// Position connue, saisie à la main.
    Fixed {
        latitude: f64,
        longitude: f64,
        height_m: f64,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RtcmConfig {
    /// Messages RTCM à activer sur le récepteur.
    #[serde(default = "default_messages")]
    pub messages: Vec<u16>,
    /// Période d'émission de chaque message, en secondes.
    #[serde(default = "default_period")]
    pub period_s: f64,
}

impl Default for RtcmConfig {
    fn default() -> Self {
        Self {
            messages: default_messages(),
            period_s: default_period(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NtripConfig {
    /// Adresse du caster (ex. RTKcast 192.168.1.4).
    pub host: String,
    #[serde(default = "default_ntrip_port")]
    pub port: u16,
    /// Point de montage sur lequel la base publie (sans `/` initial obligatoire).
    pub mountpoint: String,
    /// Mot de passe de la base (SOURCE en v1, Basic en v2).
    pub password: String,
    /// Identifiant pour l'en-tête Basic de NTRIP v2 (ignoré en v1).
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub protocol: NtripVersion,
}

// Le mot de passe n'apparaît jamais dans les traces.
impl std::fmt::Debug for NtripConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NtripConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("mountpoint", &self.mountpoint)
            .field("password", &"<masqué>")
            .field("username", &self.username)
            .field("protocol", &self.protocol)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum NtripVersion {
    /// NTRIP v1 : `SOURCE motdepasse /MOUNT`.
    #[default]
    #[serde(rename = "v1")]
    V1,
    /// NTRIP v2 : `POST /MOUNT` avec en-tête Basic et corps en `chunked`.
    #[serde(rename = "v2")]
    V2,
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("lecture de {}", path.display()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text).context("fichier de configuration invalide")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Texte TOML du fichier de configuration (les commentaires d'origine ne sont pas conservés).
    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).context("sérialisation TOML")
    }

    pub fn validate(&self) -> Result<()> {
        let r = &self.receiver;
        if r.port.trim().is_empty() {
            bail!("receiver.port est vide");
        }
        let port = r.rtcm_port.to_ascii_uppercase();
        match r.kind {
            ReceiverKind::Um980 => {}
            ReceiverKind::ZedF9p => {
                if port != "USB" && port != "UART1" {
                    bail!(
                        "receiver.rtcm_port doit être USB ou UART1 pour zed-f9p (valeur : {})",
                        r.rtcm_port
                    );
                }
            }
            ReceiverKind::Lg290p => {
                if let BaseMode::SurveyIn { seconds, .. } = self.base {
                    if seconds > 86_400 {
                        bail!("base.seconds doit être ≤ 86400 pour lg290p");
                    }
                }
            }
            ReceiverKind::MosaicX5 => {
                if !matches!(port.as_str(), "COM1" | "COM2" | "COM3" | "COM4" | "USB1") {
                    bail!("receiver.rtcm_port doit être COM1 à COM4 ou USB1 pour mosaic-x5 (valeur : {})", r.rtcm_port);
                }
                if matches!(self.base, BaseMode::Fixed { .. }) {
                    bail!("la position fixe n'est pas prise en charge pour mosaic-x5 : utilisez le survey-in");
                }
            }
        }
        if r.baud == 0 {
            bail!("receiver.baud doit être > 0");
        }
        if r.rtcm_port.is_empty() || !r.rtcm_port.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!("receiver.rtcm_port doit être un nom de port UM980 (ex. COM2)");
        }

        match &self.base {
            BaseMode::SurveyIn {
                seconds,
                horizontal_accuracy_m,
                vertical_accuracy_m,
            } => {
                if *seconds == 0 {
                    bail!("base.seconds doit être > 0");
                }
                if !(horizontal_accuracy_m.is_finite() && *horizontal_accuracy_m > 0.0)
                    || !(vertical_accuracy_m.is_finite() && *vertical_accuracy_m > 0.0)
                {
                    bail!("base : les précisions du survey-in doivent être > 0");
                }
            }
            BaseMode::Fixed {
                latitude,
                longitude,
                height_m,
            } => {
                if !(latitude.is_finite() && (-90.0..=90.0).contains(latitude)) {
                    bail!("base.latitude hors limites");
                }
                if !(longitude.is_finite() && (-180.0..=180.0).contains(longitude)) {
                    bail!("base.longitude hors limites");
                }
                if !height_m.is_finite() {
                    bail!("base.height_m invalide");
                }
            }
        }

        for name in &r.nmea_messages {
            if name.len() != 5 || !name.chars().all(|c| c.is_ascii_uppercase()) {
                bail!("receiver.nmea_messages : `{name}` n'est pas une phrase NMEA (ex. GNGGA)");
            }
        }

        let st = &self.station;
        if st.name.is_empty()
            || st.name.len() > 9
            || !st.name.chars().all(|c| c.is_ascii_alphanumeric())
        {
            bail!("station.name : 1 à 9 lettres ou chiffres (ex. BASE)");
        }
        let position = [st.latitude, st.longitude, st.height_m];
        match position.iter().filter(|v| v.is_some()).count() {
            0 | 3 => {}
            _ => bail!("station : la position de référence exige latitude, longitude et hauteur"),
        }
        if let (Some(lat), Some(lon), Some(h)) = (st.latitude, st.longitude, st.height_m) {
            if !(lat.is_finite() && (-90.0..=90.0).contains(&lat))
                || !(lon.is_finite() && (-180.0..=180.0).contains(&lon))
                || !h.is_finite()
            {
                bail!("station : position de référence hors limites");
            }
        }
        if !matches!(self.rinex.period_hours, 24 | 48) {
            bail!("rinex.period_hours doit valoir 24 ou 48");
        }
        let country = &self.rinex.country;
        if country.len() != 3 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
            bail!("rinex.country doit être 3 lettres majuscules (ex. FRA)");
        }
        if !self.rinex.directory.starts_with('/') {
            bail!("rinex.directory doit être un chemin absolu (ex. /home/pi/rinex)");
        }
        if self.receiver.receiver_model.len() > 64 || self.receiver.antenna_model.len() > 64 {
            bail!("receiver : le modèle du récepteur et l'antenne ne doivent pas dépasser 64 caractères");
        }
        if self.rtcm.messages.is_empty() {
            bail!("rtcm.messages est vide");
        }
        if let Some(m) = self
            .rtcm
            .messages
            .iter()
            .find(|m| !(1000..=1299).contains(*m))
        {
            bail!("rtcm.messages : numéro {m} hors de la plage RTCM 1000-1299");
        }
        if !(self.rtcm.period_s.is_finite() && self.rtcm.period_s > 0.0) {
            bail!("rtcm.period_s doit être > 0");
        }

        if let Some(s) = &self.status {
            s.listen
                .parse::<std::net::SocketAddr>()
                .with_context(|| format!("status.listen invalide : {}", s.listen))?;
        }
        if self.ntrip.is_empty() || self.ntrip.len() > MAX_CASTERS {
            bail!("il faut entre 1 et {MAX_CASTERS} blocs [[ntrip]]");
        }
        for n in &self.ntrip {
            if n.host.trim().is_empty() {
                bail!("ntrip.host est vide");
            }
            if n.port == 0 {
                bail!("ntrip.port doit être > 0");
            }
            let mount = n.mountpoint.trim_start_matches('/');
            if mount.is_empty() || mount.chars().any(char::is_whitespace) {
                bail!("ntrip.mountpoint invalide");
            }
            if n.password.is_empty() {
                bail!("ntrip.password est vide");
            }
        }
        Ok(())
    }
}

fn default_baud() -> u32 {
    115_200
}
fn default_rtcm_port() -> String {
    "COM2".to_string()
}
fn default_true() -> bool {
    true
}
fn default_ack_timeout_ms() -> u64 {
    3_000
}
fn default_messages() -> Vec<u16> {
    vec![1005, 1033, 1077, 1087, 1097, 1127]
}
fn default_period() -> f64 {
    1.0
}
fn default_ntrip_port() -> u16 {
    2102
}
fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}
fn default_rinex_period() -> u32 {
    24
}
fn default_rinex_country() -> String {
    "XXX".to_string()
}

fn default_rinex_dir() -> String {
    "/home/pi/rinex".to_string()
}
fn default_station_name() -> String {
    "BASE".to_string()
}
fn default_nmea_messages() -> Vec<String> {
    ["GNGGA", "GPGSV", "GLGSV", "GAGSV", "GBGSV"]
        .map(String::from)
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[receiver]
port = "/dev/ttyACM0"

[base]
mode = "survey-in"
seconds = 600
horizontal_accuracy_m = 2.0
vertical_accuracy_m = 2.5

[[ntrip]]
host = "192.168.1.4"
mountpoint = "BASE"
password = "secret"
"#;

    #[test]
    fn minimal_config_gets_defaults() {
        let cfg = Config::parse(MINIMAL).unwrap();
        assert_eq!(cfg.receiver.baud, 115_200);
        assert_eq!(cfg.receiver.rtcm_port, "COM2");
        assert!(cfg.receiver.save_config);
        assert_eq!(cfg.rtcm, RtcmConfig::default());
        assert_eq!(cfg.ntrip[0].port, 2102);
        assert_eq!(cfg.ntrip[0].protocol, NtripVersion::V1);
        assert!(cfg.status.is_none());
        assert_eq!(
            cfg.base,
            BaseMode::SurveyIn {
                seconds: 600,
                horizontal_accuracy_m: 2.0,
                vertical_accuracy_m: 2.5
            }
        );
    }

    #[test]
    fn fixed_base_and_v2_parse() {
        let text = MINIMAL
            .replace(
                "mode = \"survey-in\"\nseconds = 600\nhorizontal_accuracy_m = 2.0\nvertical_accuracy_m = 2.5",
                "mode = \"fixed\"\nlatitude = 48.85\nlongitude = 2.35\nheight_m = 35",
            )
            .replace("password = \"secret\"", "password = \"secret\"\nprotocol = \"v2\"\nusername = \"base\"");
        let cfg = Config::parse(&text).unwrap();
        assert!(matches!(cfg.base, BaseMode::Fixed { height_m, .. } if height_m == 35.0));
        assert_eq!(cfg.ntrip[0].protocol, NtripVersion::V2);
    }

    #[test]
    fn up_to_three_casters_then_refuse() {
        let block = "\n[[ntrip]]\nhost = \"10.0.0.2\"\nmountpoint = \"ALT\"\npassword = \"x\"\n";
        let three = format!("{MINIMAL}{block}{block}");
        assert_eq!(Config::parse(&three).unwrap().ntrip.len(), 3);
        let four = format!("{three}{block}");
        assert!(Config::parse(&four)
            .unwrap_err()
            .to_string()
            .contains("1 et 3"));
    }

    #[test]
    fn status_section_is_optional_and_checked() {
        let with = format!("{MINIMAL}\n[status]\n");
        let cfg = Config::parse(&with).unwrap();
        assert_eq!(cfg.status.unwrap().listen, "0.0.0.0:8080");
        let bad = format!("{MINIMAL}\n[status]\nlisten = \"pas une adresse\"\n");
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn rejects_unknown_key_and_bad_values() {
        assert!(Config::parse(&format!("{MINIMAL}\n[extra]\nx = 1\n")).is_err());
        let bad_rtcm = format!("{MINIMAL}\n[rtcm]\nmessages = [42]\n");
        assert!(Config::parse(&bad_rtcm)
            .unwrap_err()
            .to_string()
            .contains("42"));
        let no_password = MINIMAL.replace("password = \"secret\"", "password = \"\"");
        assert!(Config::parse(&no_password).is_err());
    }

    #[test]
    fn toml_round_trip_keeps_every_setting() {
        let text = format!(
            "{MINIMAL}\n[status]\nlisten = \"127.0.0.1:9000\"\npassword = \"pw\"\n[[ntrip]]\nhost = \"10.0.0.2\"\nmountpoint = \"ALT\"\npassword = \"x\"\nprotocol = \"v2\"\nusername = \"u\"\n"
        );
        let cfg = Config::parse(&text).unwrap();
        let again = Config::parse(&cfg.to_toml().unwrap()).unwrap();
        assert_eq!(again.base, cfg.base);
        assert_eq!(again.rtcm, cfg.rtcm);
        assert_eq!(again.receiver.nmea_messages, cfg.receiver.nmea_messages);
        assert_eq!(again.ntrip.len(), 2);
        assert_eq!(again.ntrip[1].protocol, NtripVersion::V2);
        assert_eq!(again.status.unwrap().password, "pw");
    }

    #[test]
    fn station_name_and_reference_position() {
        let cfg = Config::parse(MINIMAL).unwrap();
        assert_eq!(cfg.station.name, "BASE");
        assert_eq!(cfg.station.latitude, None);
        let text = format!(
            "{MINIMAL}\n[station]\nname = \"ABC1\"\nlatitude = 48.85\nlongitude = 2.35\nheight_m = 35.0\n"
        );
        let cfg = Config::parse(&text).unwrap();
        assert_eq!(cfg.station.name, "ABC1");
        assert_eq!(cfg.station.height_m, Some(35.0));
        let long = format!("{MINIMAL}\n[station]\nname = \"TROPLONGNAME\"\n");
        assert!(Config::parse(&long).is_err());
        let partial = format!("{MINIMAL}\n[station]\nlatitude = 48.85\n");
        assert!(Config::parse(&partial)
            .unwrap_err()
            .to_string()
            .contains("exige"));
    }

    #[test]
    fn rinex_period_is_24_or_48_hours() {
        let cfg = Config::parse(MINIMAL).unwrap();
        assert_eq!(cfg.rinex, RinexConfig::default());
        assert!(!cfg.rinex.enabled);
        let ok = format!(
            "{MINIMAL}\n[rinex]\nenabled = true\nperiod_hours = 48\ndirectory = \"/srv/rinex\"\n"
        );
        let cfg = Config::parse(&ok).unwrap();
        assert!(cfg.rinex.enabled);
        assert_eq!(cfg.rinex.period_hours, 48);
        let bad_period = format!("{MINIMAL}\n[rinex]\nperiod_hours = 12\n");
        assert!(Config::parse(&bad_period)
            .unwrap_err()
            .to_string()
            .contains("24 ou 48"));
        let relative = format!("{MINIMAL}\n[rinex]\ndirectory = \"rinex\"\n");
        assert!(Config::parse(&relative).is_err());
    }

    #[test]
    fn debug_hides_password() {
        let cfg = Config::parse(MINIMAL).unwrap();
        assert!(!format!("{:?}", cfg.ntrip[0]).contains("secret"));
    }
}
