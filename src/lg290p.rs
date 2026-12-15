//! Pilote Quectel LG290P : commandes texte `$PQTM…*<somme>` terminées par CRLF.
//!
//! Syntaxe reprise de la spécification de protocole Quectel « LG29xP & LGx80P Series GNSS
//! Protocol Specification » V1.2 et de la note d'application « LG290P (03) Base Station
//! Mode » V1.0 :
//!
//! - `$PQTMCFGRCVRMODE,W,2` : passage en mode base ;
//! - `$PQTMCFGSVIN,W,1,<CFG_CNT>,<3D_AccLimit>,0,0,0` (survey-in) ou
//!   `$PQTMCFGSVIN,W,2,0,0,<X>,<Y>,<Z>` (position fixe, coordonnées ECEF en mètres) ;
//! - `$PQTMCFGRTCM,W,<MSM_Type>,0,-90.0,07,06,<EPH_Mode>,<EPH_Interval>` : type MSM et éphémérides ;
//! - `$PQTMCFGMSGRATE,W,<nom>,<N>` : un message toutes les N époques, sur le port courant ;
//! - `$PQTMSAVEPAR` puis `$PQTMSRR` : sauvegarde et redémarrage, obligatoires après un
//!   changement de mode ; le module annonce son redémarrage par `$PQTMVER`.
//!
//! Les réglages s'appliquent au port par lequel la commande arrive : `rtcm_port` n'est pas
//! utilisé. En mode base, le LG290P calcule une position par seconde : une période RTCM de
//! N secondes donne N époques.
//!
//! Réponses : `$PQTM<cmd>,OK*xx` si la commande est acceptée, `$PQTM<cmd>,ERROR,<code>*xx`
//! sinon (1 = paramètre invalide, 2 = échec d'exécution, 3 = commande non prise en charge).
//! Non vérifié sur la carte (voir README).

use std::time::Duration;

use anyhow::{bail, Result};

use crate::config::{
    BaseMode, ReceiverConfig, RtcmConfig, RINEX_EPH_MESSAGES, RINEX_EPH_PERIOD_S,
    RINEX_OBS_MESSAGES,
};
use crate::nmea;
use crate::receiver::Command;
use crate::rinex::geodetic_to_ecef;
use crate::um980::Ack;

/// Débit du port série du LG290P en sortie d'usine.
pub const DEFAULT_BAUD: u32 = 460_800;

/// Délai accordé au module pour redémarrer après `$PQTMSRR`.
const RESTART_TIMEOUT: Duration = Duration::from_secs(15);

/// Phrases NMEA que le LG290P sait émettre (spécification, table des messages).
const NMEA_SENTENCES: [&str; 10] = [
    "GGA", "GSV", "GSA", "RMC", "VTG", "GLL", "GBS", "GNS", "GST", "ZDA",
];

/// Messages RTCM simples (ni MSM, ni éphémérides) acceptés par `PQTMCFGMSGRATE`.
const PLAIN_MESSAGES: [u16; 4] = [1005, 1006, 1033, 1230];

/// Éphémérides acceptées : GPS, GLONASS, NavIC, BeiDou, QZSS, Galileo I/NAV.
const EPH_MESSAGES: [u16; 6] = [1019, 1020, 1041, 1042, 1044, 1046];

/// Familles MSM : 107X GPS, 108X GLONASS, 109X Galileo, 111X QZSS, 112X BeiDou, 113X NavIC.
const MSM_FAMILIES: [u16; 6] = [107, 108, 109, 111, 112, 113];

/// Construit les commandes : (configuration obligatoire, NMEA non bloquant, avertissements).
pub fn plan(
    receiver: &ReceiverConfig,
    base: &BaseMode,
    rtcm: &RtcmConfig,
    rinex: bool,
) -> Result<(Vec<Command>, Vec<Command>, Vec<String>)> {
    let mut warnings = Vec::new();
    if receiver.baud != DEFAULT_BAUD {
        warnings.push(format!(
            "lg290p : débit réglé à {} bauds, le module est à {DEFAULT_BAUD} bauds en sortie d'usine",
            receiver.baud
        ));
    }
    if !receiver.save_config {
        warnings.push(
            "lg290p : save_config = false ignoré, le passage en mode base exige la sauvegarde et un redémarrage"
                .to_string(),
        );
    }

    // Messages demandés : ceux relayés aux casters, plus ceux utiles au RINEX.
    let mut messages: Vec<u16> = rtcm.messages.clone();
    if rinex {
        for m in RINEX_OBS_MESSAGES.iter().chain(RINEX_EPH_MESSAGES.iter()) {
            if !messages.contains(m) {
                messages.push(*m);
            }
        }
    }

    let period = epochs(rtcm.period_s);
    if (rtcm.period_s - f64::from(period)).abs() > 1e-9 {
        warnings.push(format!(
            "lg290p : période RTCM {} s arrondie à {period} s (une position par seconde en mode base)",
            rtcm.period_s
        ));
    }

    let mut msm_type: Option<u16> = None;
    let mut rates: Vec<(String, u32)> = Vec::new();
    let mut ephemeris = false;
    for &m in &messages {
        let (name, rate) = if PLAIN_MESSAGES.contains(&m) {
            (format!("RTCM3-{m}"), period)
        } else if EPH_MESSAGES.contains(&m) {
            ephemeris = true;
            (format!("RTCM3-{m}"), 1)
        } else if MSM_FAMILIES.contains(&(m / 10)) && (1..=7).contains(&(m % 10)) {
            let kind = m % 10;
            match msm_type {
                Some(t) if t != kind => bail!(
                    "lg290p : un seul type MSM à la fois (MSM{t} et MSM{kind} demandés, message {m})"
                ),
                _ => msm_type = Some(kind),
            }
            (format!("RTCM3-{}X", m / 10), period)
        } else {
            bail!("lg290p : message RTCM {m} non disponible sur ce récepteur");
        };
        if !rates.iter().any(|(n, _)| *n == name) {
            rates.push((name, rate));
        }
    }
    let msm_type = msm_type.unwrap_or(7);
    if msm_type < 3 {
        bail!("lg290p : MSM{msm_type} non disponible, types MSM3 à MSM7 seulement");
    }

    let mut configuration = vec![
        command("PQTMCFGRCVRMODE,W,2"),
        command(&svin_command(base)?),
        command(&format!(
            "PQTMCFGRTCM,W,{msm_type},0,-90.0,07,06,{},{}",
            if ephemeris { 2 } else { 0 },
            if ephemeris {
                RINEX_EPH_PERIOD_S as u32
            } else {
                0
            }
        )),
    ];
    for (name, rate) in &rates {
        configuration.push(command(&format!("PQTMCFGMSGRATE,W,{name},{rate}")));
    }
    configuration.push(command("PQTMSAVEPAR"));
    configuration.push(restart_command());

    let mut sentences: Vec<&str> = Vec::new();
    if receiver.nmea {
        for name in &receiver.nmea_messages {
            let up = name.to_ascii_uppercase();
            let start = up.len().saturating_sub(3);
            let sentence = up.get(start..).unwrap_or("");
            match NMEA_SENTENCES.iter().find(|s| **s == sentence).copied() {
                Some(s) if !sentences.contains(&s) => sentences.push(s),
                Some(_) => {}
                None => warnings.push(format!(
                    "phrase NMEA {name} non disponible sur lg290p : ignorée"
                )),
            }
        }
    }
    let nmea = sentences
        .iter()
        .map(|s| command(&format!("PQTMCFGMSGRATE,W,{s},1")))
        .collect();
    Ok((configuration, nmea, warnings))
}

/// Nombre d'époques (une par seconde en mode base) pour une période en secondes.
fn epochs(period_s: f64) -> u32 {
    period_s.round().clamp(1.0, 1200.0) as u32
}

/// `PQTMCFGSVIN` : survey-in (durée en époques, précision 3D en mètres) ou position fixe ECEF.
fn svin_command(base: &BaseMode) -> Result<String> {
    Ok(match base {
        BaseMode::SurveyIn {
            seconds,
            horizontal_accuracy_m,
            vertical_accuracy_m,
        } => {
            if *seconds > 86_400 {
                bail!("lg290p : base.seconds doit être ≤ 86400");
            }
            // Le LG290P n'a qu'une limite 3D : on combine les deux précisions demandées.
            let limit = horizontal_accuracy_m
                .hypot(*vertical_accuracy_m)
                .min(1000.0);
            format!("PQTMCFGSVIN,W,1,{seconds},{limit:.3},0,0,0")
        }
        BaseMode::Fixed {
            latitude,
            longitude,
            height_m,
        } => {
            let [x, y, z] = geodetic_to_ecef(*latitude, *longitude, *height_m);
            format!("PQTMCFGSVIN,W,2,0,0,{x:.4},{y:.4},{z:.4}")
        }
    })
}

/// Commande prête à envoyer : `$<corps>*<somme>\r\n`, appariée sur le nom en minuscules.
pub fn command(body: &str) -> Command {
    let name = body.split(',').next().unwrap_or("").to_ascii_lowercase();
    Command {
        name,
        frame: format!("${body}*{:02X}\r\n", nmea::checksum(body)).into_bytes(),
        label: body.to_string(),
        timeout: None,
    }
}

/// `$PQTMSRR` ne répond pas : le module redémarre puis annonce `$PQTMVER`.
fn restart_command() -> Command {
    Command {
        name: "pqtmver".to_string(),
        timeout: Some(RESTART_TIMEOUT),
        ..command("PQTMSRR")
    }
}

/// Lit le prochain acquittement `$PQTM…` du tampon. Les autres phrases `$PQTM` (état du
/// survey-in, etc.) et les lignes à somme de contrôle fausse sont ignorées.
pub fn take_reply(buf: &mut Vec<u8>) -> Option<(String, Ack)> {
    loop {
        let start = buf.windows(5).position(|w| w == b"$PQTM")?;
        let end = buf[start..].iter().position(|&b| b == b'\n')? + start;
        let line = String::from_utf8_lossy(&buf[start..end]).to_string();
        buf.drain(..=end);
        if let Some(parsed) = parse_reply(&line) {
            return Some(parsed);
        }
    }
}

/// `$PQTMCFGSVIN,OK*70` → (`pqtmcfgsvin`, OK) ; `…,ERROR,1*xx` → erreur ; `$PQTMVER,…` → OK.
pub fn parse_reply(line: &str) -> Option<(String, Ack)> {
    let body = nmea::verify(line)?;
    let mut fields = body.split(',');
    let name = fields.next()?.to_ascii_lowercase();
    if name == "pqtmver" {
        return Some((name, Ack::Ok));
    }
    match fields.next()? {
        "OK" => Some((name, Ack::Ok)),
        "ERROR" => {
            let code = fields.next().unwrap_or("");
            let reason = match code {
                "1" => "paramètre invalide",
                "2" => "échec d'exécution",
                "3" => "commande non prise en charge",
                _ => "erreur",
            };
            Some((name, Ack::Error(format!("{reason} (code {code})"))))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receiver(extra: &str) -> ReceiverConfig {
        let extra = if extra.contains("baud") {
            extra.to_string()
        } else {
            format!("baud = 460800\n{extra}")
        };
        toml::from_str(&format!(
            "port = \"/dev/ttyUSB0\"\nkind = \"lg290p\"\nrtcm_port = \"UART1\"\n{extra}"
        ))
        .unwrap()
    }

    fn survey_in() -> BaseMode {
        BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 9.0,
            vertical_accuracy_m: 12.0,
        }
    }

    fn frame(c: &Command) -> String {
        String::from_utf8(c.frame.clone()).unwrap()
    }

    #[test]
    fn checksums_match_quectel_examples() {
        // Exemples de la spécification et de la note d'application Quectel.
        assert_eq!(
            frame(&command("PQTMCFGRCVRMODE,W,2")),
            "$PQTMCFGRCVRMODE,W,2*29\r\n"
        );
        assert_eq!(frame(&command("PQTMSAVEPAR")), "$PQTMSAVEPAR*5A\r\n");
        assert_eq!(frame(&command("PQTMSRR")), "$PQTMSRR*4B\r\n");
        assert_eq!(
            frame(&command("PQTMCFGMSGRATE,W,RTCM3-107X,1,0")),
            "$PQTMCFGMSGRATE,W,RTCM3-107X,1,0*2F\r\n"
        );
        assert_eq!(
            frame(&command("PQTMCFGSVIN,W,1,60,15.0,0,0,0")),
            "$PQTMCFGSVIN,W,1,60,15.0,0,0,0*3E\r\n"
        );
        assert_eq!(
            frame(&command("PQTMCFGRTCM,W,4,0,-90.0,07,06,1,0")),
            "$PQTMCFGRTCM,W,4,0,-90.0,07,06,1,0*3B\r\n"
        );
    }

    #[test]
    fn survey_in_plan_sends_base_mode_messages_save_and_restart() {
        let (cfg, nmea, warnings) =
            plan(&receiver(""), &survey_in(), &RtcmConfig::default(), false).unwrap();
        let labels: Vec<&str> = cfg.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "PQTMCFGRCVRMODE,W,2",
                "PQTMCFGSVIN,W,1,60,15.000,0,0,0",
                "PQTMCFGRTCM,W,7,0,-90.0,07,06,0,0",
                "PQTMCFGMSGRATE,W,RTCM3-1005,1",
                "PQTMCFGMSGRATE,W,RTCM3-1033,1",
                "PQTMCFGMSGRATE,W,RTCM3-107X,1",
                "PQTMCFGMSGRATE,W,RTCM3-108X,1",
                "PQTMCFGMSGRATE,W,RTCM3-109X,1",
                "PQTMCFGMSGRATE,W,RTCM3-112X,1",
                "PQTMSAVEPAR",
                "PQTMSRR",
            ]
        );
        let last = cfg.last().unwrap();
        assert_eq!(last.name, "pqtmver");
        assert_eq!(last.timeout, Some(RESTART_TIMEOUT));
        assert_eq!(cfg[0].name, "pqtmcfgrcvrmode");
        // GPGSV, GLGSV, GAGSV, GBGSV → une seule commande GSV.
        let nmea: Vec<&str> = nmea.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            nmea,
            vec!["PQTMCFGMSGRATE,W,GGA,1", "PQTMCFGMSGRATE,W,GSV,1"]
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn fixed_position_is_sent_in_ecef() {
        let fixed = BaseMode::Fixed {
            latitude: 0.0,
            longitude: 0.0,
            height_m: 0.0,
        };
        let (cfg, _, _) = plan(&receiver(""), &fixed, &RtcmConfig::default(), false).unwrap();
        assert_eq!(
            cfg[1].label,
            "PQTMCFGSVIN,W,2,0,0,6378137.0000,0.0000,0.0000"
        );
    }

    #[test]
    fn rinex_adds_ephemeris_with_interval() {
        let (cfg, _, _) = plan(&receiver(""), &survey_in(), &RtcmConfig::default(), true).unwrap();
        let labels: Vec<&str> = cfg.iter().map(|c| c.label.as_str()).collect();
        assert!(labels.contains(&"PQTMCFGRTCM,W,7,0,-90.0,07,06,2,30"));
        for m in RINEX_EPH_MESSAGES {
            let wanted = format!("PQTMCFGMSGRATE,W,RTCM3-{m},1");
            assert!(labels.contains(&wanted.as_str()), "{wanted} manquant");
        }
    }

    #[test]
    fn mixed_msm_types_and_unknown_messages_are_refused() {
        let mut rtcm = RtcmConfig {
            messages: vec![1005, 1074, 1087],
            ..Default::default()
        };
        assert!(plan(&receiver(""), &survey_in(), &rtcm, false).is_err());
        rtcm.messages = vec![1005, 1074, 1084];
        let (cfg, _, _) = plan(&receiver(""), &survey_in(), &rtcm, false).unwrap();
        assert_eq!(cfg[2].label, "PQTMCFGRTCM,W,4,0,-90.0,07,06,0,0");
        rtcm.messages = vec![1005, 1008];
        assert!(plan(&receiver(""), &survey_in(), &rtcm, false).is_err());
    }

    #[test]
    fn wrong_baud_and_period_are_reported() {
        let rtcm = RtcmConfig {
            period_s: 2.4,
            ..Default::default()
        };
        let (cfg, _, warnings) =
            plan(&receiver("baud = 115200"), &survey_in(), &rtcm, false).unwrap();
        assert!(cfg
            .iter()
            .any(|c| c.label == "PQTMCFGMSGRATE,W,RTCM3-1005,2"));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn replies_are_read_with_their_command_name() {
        assert_eq!(
            parse_reply("$PQTMCFGRCVRMODE,OK*64"),
            Some(("pqtmcfgrcvrmode".to_string(), Ack::Ok))
        );
        assert_eq!(
            parse_reply("$PQTMSAVEPAR,OK*72"),
            Some(("pqtmsavepar".to_string(), Ack::Ok))
        );
        let body = "PQTMCFGSVIN,ERROR,1";
        let line = format!("${body}*{:02X}", nmea::checksum(body));
        assert!(matches!(
            parse_reply(&line),
            Some((name, Ack::Error(reason))) if name == "pqtmcfgsvin" && reason.contains("invalide")
        ));
        // Somme de contrôle fausse : ignorée.
        assert_eq!(parse_reply("$PQTMSAVEPAR,OK*00"), None);
    }

    #[test]
    fn restart_is_acknowledged_by_version_banner_after_noise() {
        let body = "PQTMVER,MODULE_LG290P03AANR01A01S,2024/01/01,12:00:00";
        let mut buf = vec![0xD3, 0x00, 0x05, 0x24];
        buf.extend_from_slice(b"$PQTMSVINSTATUS,OK*00\r\n");
        buf.extend_from_slice(format!("${body}*{:02X}\r\n", nmea::checksum(body)).as_bytes());
        assert_eq!(take_reply(&mut buf), Some(("pqtmver".to_string(), Ack::Ok)));
        assert!(buf.is_empty());
    }

    #[test]
    fn incomplete_reply_waits_for_more_data() {
        let mut buf = b"$PQTMSAVEPAR,OK".to_vec();
        assert_eq!(take_reply(&mut buf), None);
        assert_eq!(buf, b"$PQTMSAVEPAR,OK".to_vec());
    }
}
