//! Pilote Septentrio mosaic-X5 : commandes texte CLI, terminées par CRLF.
//!
//! Syntaxe reprise de la configuration de base publiée par ArduSimple pour mosaic-X5
//! (firmware 4.15) : `setDataInOut`, `setNMEAOutput`, `setPVTMode, Static`.
//!
//! Non couvert pour l'instant, faute de source vérifiée : choix des messages RTCM (le
//! récepteur envoie sa liste par défaut), durée et précision du survey-in (mode auto),
//! position fixe (refusée à la validation), sauvegarde de la configuration.
//!
//! Réponses : `$R: <commande>` si la commande est acceptée, `$R? <commande>` sinon.
//! Ce format n'a pas été confirmé sur la carte (voir README).

use anyhow::{bail, Result};

use crate::config::{BaseMode, ReceiverConfig, RtcmConfig};
use crate::receiver::Command;
use crate::um980::Ack;

/// Types de phrases NMEA que le mosaic-X5 sait émettre ici.
const NMEA_SENTENCES: [&str; 7] = ["GGA", "GLL", "GSA", "GST", "GSV", "RMC", "VTG"];

/// Construit les commandes : (configuration obligatoire, NMEA non bloquant, avertissements).
pub fn plan(
    receiver: &ReceiverConfig,
    base: &BaseMode,
    rtcm: &RtcmConfig,
    rinex: bool,
) -> Result<(Vec<Command>, Vec<Command>, Vec<String>)> {
    if matches!(base, BaseMode::Fixed { .. }) {
        bail!("la position fixe n'est pas prise en charge pour mosaic-x5 : utilisez le survey-in");
    }
    let port = receiver.rtcm_port.to_ascii_uppercase();
    let mut warnings = vec![
        "mosaic-x5 : survey-in en mode automatique, durée et précision réglées par le récepteur"
            .to_string(),
        "mosaic-x5 : SAVECONFIG non pris en charge, la configuration reste en mémoire du récepteur"
            .to_string(),
    ];
    if !rtcm.messages.is_empty() {
        warnings.push(
            "mosaic-x5 : la liste des messages RTCM n'est pas réglable ici, le récepteur envoie ses messages par défaut"
                .to_string(),
        );
    }
    if rinex {
        warnings.push(
            "mosaic-x5 : les messages d'observations RINEX dépendent des messages RTCM par défaut du récepteur, à vérifier"
                .to_string(),
        );
    }

    let rtcm_output = if receiver.nmea {
        "RTCMv3+NMEA"
    } else {
        "RTCMv3"
    };
    let configuration = vec![
        text_command(&format!("setDataInOut, {port}, , {rtcm_output}")),
        text_command("setPVTMode, Static"),
    ];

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
                    "phrase NMEA {name} non disponible sur mosaic-x5 : ignorée"
                )),
            }
        }
    }
    let mut nmea = Vec::new();
    if !sentences.is_empty() {
        nmea.push(text_command(&format!("setNMEAOutput, Stream1, {port}")));
        nmea.push(text_command(&format!(
            "setNMEAOutput, Stream1, , {}",
            sentences.join("+")
        )));
        nmea.push(text_command("setNMEAOutput, Stream1, , , sec1"));
    }
    Ok((configuration, nmea, warnings))
}

/// Commande texte : le nom de comparaison est son premier mot, en minuscules.
fn text_command(text: &str) -> Command {
    let name = text
        .split(|c: char| c == ',' || c.is_whitespace())
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    Command {
        name,
        frame: format!("{text}\r\n").into_bytes(),
        label: text.to_string(),
        timeout: None,
    }
}

/// Lit la première réponse `$R:` ou `$R?` complète du tampon. Les octets qui précèdent
/// la ligne (RTCM, NMEA, SBF) sont retirés avec elle.
pub fn take_reply(buf: &mut Vec<u8>) -> Option<(String, Ack)> {
    loop {
        let start = buf.windows(2).position(|w| w == b"$R")?;
        let end = buf[start..].iter().position(|&b| b == b'\n')? + start;
        let line = String::from_utf8_lossy(&buf[start..end])
            .trim_end()
            .to_string();
        buf.drain(..=end);
        if let Some(parsed) = parse_reply(&line) {
            return Some(parsed);
        }
    }
}

/// `$R: setDataInOut, COM2, ...` → (`setdatainout`, OK) ; `$R? ...` → erreur.
pub fn parse_reply(line: &str) -> Option<(String, Ack)> {
    let rest = line.strip_prefix("$R")?;
    let ok = match rest.chars().next()? {
        ':' => true,
        '?' => false,
        _ => return None,
    };
    let body = rest[1..].trim();
    let name = body
        .split(|c: char| c == ',' || c.is_whitespace())
        .next()?
        .to_ascii_lowercase();
    let ack = if ok {
        Ack::Ok
    } else {
        Ack::Error(body.to_string())
    };
    Some((name, ack))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receiver(extra: &str) -> ReceiverConfig {
        toml::from_str(&format!(
            "port = \"/dev/ttyACM0\"\nkind = \"mosaic-x5\"\nrtcm_port = \"COM2\"\n{extra}"
        ))
        .unwrap()
    }

    fn survey_in() -> BaseMode {
        BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.0,
        }
    }

    #[test]
    fn commands_match_published_base_configuration() {
        let (cfg, nmea, _) =
            plan(&receiver(""), &survey_in(), &RtcmConfig::default(), false).unwrap();
        let texts: Vec<&str> = cfg.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            texts,
            vec!["setDataInOut, COM2, , RTCMv3+NMEA", "setPVTMode, Static"]
        );
        let frames: Vec<&str> = nmea.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            frames,
            vec![
                "setNMEAOutput, Stream1, COM2",
                "setNMEAOutput, Stream1, , GGA+GSV",
                "setNMEAOutput, Stream1, , , sec1",
            ]
        );
        assert!(cfg[0].frame.ends_with(b"\r\n"));
        assert_eq!(cfg[0].name, "setdatainout");
    }

    #[test]
    fn fixed_position_is_refused() {
        let fixed = BaseMode::Fixed {
            latitude: 48.0,
            longitude: 2.0,
            height_m: 35.0,
        };
        assert!(plan(&receiver(""), &fixed, &RtcmConfig::default(), false).is_err());
    }

    #[test]
    fn replies_are_read_with_their_command_name() {
        assert_eq!(
            parse_reply("$R: setDataInOut, COM2, , RTCMv3+NMEA"),
            Some(("setdatainout".to_string(), Ack::Ok))
        );
        assert!(matches!(
            parse_reply("$R? setPVTMode, Static"),
            Some((name, Ack::Error(_))) if name == "setpvtmode"
        ));
        assert_eq!(parse_reply("$GNGGA,123"), None);
    }

    #[test]
    fn reply_is_taken_after_binary_noise() {
        let mut buf = vec![0xD3, 0x00, 0x05, 0x24, 0x40];
        buf.extend_from_slice(b"$R: setPVTMode, Static\r\n");
        assert_eq!(
            take_reply(&mut buf),
            Some(("setpvtmode".to_string(), Ack::Ok))
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn incomplete_reply_waits_for_more_data() {
        let mut buf = b"$R: setPVTMode".to_vec();
        assert_eq!(take_reply(&mut buf), None);
        assert_eq!(buf, b"$R: setPVTMode".to_vec());
    }
}
