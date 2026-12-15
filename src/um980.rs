//! Commandes ASCII du récepteur UM980 et lecture de leurs acquittements.
//!
//! Chaque commande est envoyée en texte, terminée par CRLF. Le récepteur répond par
//! une ligne `$command,<commande>,response: OK*<checksum>` (ou une erreur).
//!
//! ATTENTION : la syntaxe ci-dessous suit les usages publiés pour la gamme Unicore
//! N4 (`MODE BASE TIME`, `RTCMxxxx <port> <période>`, `SAVECONFIG`). Le manuel de
//! référence des commandes Unicore n'a pas pu être consulté depuis cet environnement :
//! à valider sur la carte avant mise en service (voir README).

use crate::config::{
    BaseMode, ReceiverConfig, RtcmConfig, RINEX_EPH_MESSAGES, RINEX_EPH_PERIOD_S,
    RINEX_OBS_MESSAGES,
};

const ACK_MARKER: &[u8] = b"$command,";

/// Commande `MODE BASE` : auto-relevé ou position fixe.
pub fn mode_base_command(mode: &BaseMode) -> String {
    match mode {
        BaseMode::SurveyIn {
            seconds,
            horizontal_accuracy_m,
            vertical_accuracy_m,
        } => format!("MODE BASE TIME {seconds} {horizontal_accuracy_m} {vertical_accuracy_m}"),
        BaseMode::Fixed {
            latitude,
            longitude,
            height_m,
        } => format!("MODE BASE {latitude} {longitude} {height_m}"),
    }
}

/// Commande d'activation d'un message RTCM sur un port avec une période en secondes.
pub fn rtcm_command(message: u16, port: &str, period_s: f64) -> String {
    format!("RTCM{message} {port} {period_s}")
}

/// Liste complète des commandes de configuration, dans l'ordre d'envoi.
///
/// Si l'enregistrement RINEX est actif, les messages d'observations MSM et les
/// éphémérides sont aussi demandés (ceux qui ne figurent pas déjà dans `rtcm.messages`).
/// Ils ne sont pas relayés aux casters : voir `receiver::Outputs`.
pub fn configuration_commands(
    receiver: &ReceiverConfig,
    base: &BaseMode,
    rtcm: &RtcmConfig,
    rinex_enabled: bool,
) -> Vec<String> {
    let mut cmds: Vec<String> = rtcm
        .messages
        .iter()
        .map(|m| rtcm_command(*m, &receiver.rtcm_port, rtcm.period_s))
        .collect();
    if rinex_enabled {
        for m in RINEX_OBS_MESSAGES {
            if !rtcm.messages.contains(&m) {
                cmds.push(rtcm_command(m, &receiver.rtcm_port, rtcm.period_s));
            }
        }
        for m in RINEX_EPH_MESSAGES {
            if !rtcm.messages.contains(&m) {
                cmds.push(rtcm_command(m, &receiver.rtcm_port, RINEX_EPH_PERIOD_S));
            }
        }
    }
    cmds.push(mode_base_command(base));
    if receiver.save_config {
        cmds.push("SAVECONFIG".to_string());
    }
    cmds
}

/// Commandes de sortie NMEA (position et satellites), une par phrase, à 1 Hz.
/// Envoyées après la configuration de base : un refus n'empêche pas la diffusion RTCM.
pub fn nmea_commands(receiver: &ReceiverConfig) -> Vec<String> {
    if !receiver.nmea {
        return Vec::new();
    }
    receiver
        .nmea_messages
        .iter()
        .map(|m| format!("{m} {} 1", receiver.rtcm_port))
        .collect()
}

/// Octets à écrire sur le port pour une commande.
pub fn frame(command: &str) -> Vec<u8> {
    format!("{command}\r\n").into_bytes()
}

/// Commande prête à envoyer : trame, nom d'appariement et libellé pour les traces.
pub fn command(text: &str) -> crate::receiver::Command {
    crate::receiver::Command {
        name: command_name(text),
        frame: frame(text),
        label: text.to_string(),
        timeout: None,
    }
}

/// Lit le prochain acquittement `$command,...,response:` du tampon.
pub fn take_reply(buf: &mut Vec<u8>) -> Option<(String, Ack)> {
    while let Some(line) = take_ack_line(buf) {
        if let Some(parsed) = parse_ack(&line) {
            return Some(parsed);
        }
    }
    None
}

/// Premier mot d'une commande, en majuscules (ex. `RTCM1005`), pour l'appariement.
pub fn command_name(command: &str) -> String {
    command
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ack {
    Ok,
    Error(String),
}

/// Lit une ligne `$command,...,response: ...` et renvoie (nom de commande, acquittement).
pub fn parse_ack(line: &str) -> Option<(String, Ack)> {
    let start = line.find("$command,")? + "$command,".len();
    let rest = &line[start..];
    let sep = rest.find(",response:")?;
    let name = rest[..sep].trim();
    let name = name.split_whitespace().next()?.to_ascii_uppercase();
    let response = rest[sep + ",response:".len()..]
        .split('*')
        .next()
        .unwrap_or("")
        .trim();
    let ack = if response.eq_ignore_ascii_case("OK") {
        Ack::Ok
    } else {
        Ack::Error(response.to_string())
    };
    Some((name, ack))
}

/// Extrait du tampon la première ligne complète contenant un acquittement et la retire.
/// Les octets qui précèdent la ligne (RTCM, NMEA) sont aussi retirés.
pub fn take_ack_line(buf: &mut Vec<u8>) -> Option<String> {
    let start = buf
        .windows(ACK_MARKER.len())
        .position(|w| w == ACK_MARKER)?;
    let end = start + buf[start..].iter().position(|&b| b == b'\n')?;
    let line = String::from_utf8_lossy(&buf[start..end])
        .trim_end_matches('\r')
        .to_string();
    buf.drain(..=end);
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survey_in_command() {
        let cmd = mode_base_command(&BaseMode::SurveyIn {
            seconds: 600,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.5,
        });
        assert_eq!(cmd, "MODE BASE TIME 600 2 2.5");
    }

    #[test]
    fn fixed_command() {
        let cmd = mode_base_command(&BaseMode::Fixed {
            latitude: 48.85,
            longitude: 2.35,
            height_m: 35.0,
        });
        assert_eq!(cmd, "MODE BASE 48.85 2.35 35");
    }

    #[test]
    fn rtcm_command_format() {
        assert_eq!(rtcm_command(1005, "COM2", 1.0), "RTCM1005 COM2 1");
        assert_eq!(rtcm_command(1127, "COM1", 0.5), "RTCM1127 COM1 0.5");
    }

    #[test]
    fn full_sequence_order_and_content() {
        let receiver = ReceiverConfig {
            kind: Default::default(),
            port: "/dev/ttyACM0".into(),
            baud: 115_200,
            rtcm_port: "COM2".into(),
            save_config: true,
            command_timeout_ms: 3000,
            nmea: false,
            nmea_messages: vec![],
            receiver_model: String::new(),
            antenna_model: String::new(),
        };
        let base = BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.5,
        };
        let rtcm = RtcmConfig::default();
        let cmds = configuration_commands(&receiver, &base, &rtcm, false);
        assert_eq!(
            cmds,
            vec![
                "RTCM1005 COM2 1",
                "RTCM1033 COM2 1",
                "RTCM1077 COM2 1",
                "RTCM1087 COM2 1",
                "RTCM1097 COM2 1",
                "RTCM1127 COM2 1",
                "MODE BASE TIME 60 2 2.5",
                "SAVECONFIG",
            ]
        );
    }

    #[test]
    fn rinex_adds_msm_and_ephemeris_messages_once() {
        let receiver = ReceiverConfig {
            kind: Default::default(),
            port: "p".into(),
            baud: 1,
            rtcm_port: "COM2".into(),
            save_config: false,
            command_timeout_ms: 1,
            nmea: false,
            nmea_messages: vec![],
            receiver_model: String::new(),
            antenna_model: String::new(),
        };
        let base = BaseMode::Fixed {
            latitude: 0.0,
            longitude: 0.0,
            height_m: 0.0,
        };
        let cmds = configuration_commands(&receiver, &base, &RtcmConfig::default(), true);
        // Les MSM figurent déjà dans la liste par défaut : pas de doublon.
        assert_eq!(
            cmds.iter().filter(|c| c.starts_with("RTCM1077 ")).count(),
            1
        );
        assert!(cmds.contains(&"RTCM1019 COM2 30".to_string()));
        assert!(cmds.contains(&"RTCM1046 COM2 30".to_string()));
        assert!(cmds.contains(&"RTCM1005 COM2 1".to_string()));
        // 6 messages par défaut + 5 éphémérides + MODE BASE (SAVECONFIG désactivé).
        assert_eq!(cmds.len(), 6 + 5 + 1);
    }

    #[test]
    fn saveconfig_optional() {
        let receiver = ReceiverConfig {
            kind: Default::default(),
            port: "p".into(),
            baud: 1,
            rtcm_port: "COM1".into(),
            save_config: false,
            command_timeout_ms: 1,
            nmea: false,
            nmea_messages: vec![],
            receiver_model: String::new(),
            antenna_model: String::new(),
        };
        let base = BaseMode::Fixed {
            latitude: 0.0,
            longitude: 0.0,
            height_m: 0.0,
        };
        let cmds = configuration_commands(&receiver, &base, &RtcmConfig::default(), false);
        assert_eq!(cmds.last().unwrap(), "MODE BASE 0 0 0");
    }

    #[test]
    fn nmea_commands_follow_config() {
        let mut receiver = ReceiverConfig {
            kind: Default::default(),
            port: "p".into(),
            baud: 1,
            rtcm_port: "COM2".into(),
            save_config: false,
            command_timeout_ms: 1,
            nmea: true,
            nmea_messages: vec!["GNGGA".into(), "GPGSV".into()],
            receiver_model: String::new(),
            antenna_model: String::new(),
        };
        assert_eq!(
            nmea_commands(&receiver),
            vec!["GNGGA COM2 1", "GPGSV COM2 1"]
        );
        receiver.nmea = false;
        assert!(nmea_commands(&receiver).is_empty());
    }

    #[test]
    fn frame_is_crlf_terminated() {
        assert_eq!(frame("SAVECONFIG"), b"SAVECONFIG\r\n");
    }

    #[test]
    fn parse_ok_and_error_acks() {
        let (name, ack) =
            parse_ack("$command,RTCM1005 COM2 1,response: OK*3C").expect("ligne valide");
        assert_eq!(name, "RTCM1005");
        assert_eq!(ack, Ack::Ok);

        let (name, ack) =
            parse_ack("$command,MODE BASE TIME 60 2 2.5,response: Invalid parameter*1A")
                .expect("ligne valide");
        assert_eq!(name, "MODE");
        assert_eq!(ack, Ack::Error("Invalid parameter".into()));

        assert!(parse_ack("$GPGGA,123519,4807.038,N*47").is_none());
    }

    #[test]
    fn take_ack_line_skips_binary_noise() {
        let mut buf = vec![0xD3, 0x00, b'\n', 0x7F];
        buf.extend_from_slice(b"$command,SAVECONFIG,response: OK*00\r\nreste");
        let line = take_ack_line(&mut buf).expect("ligne trouvée");
        assert_eq!(line, "$command,SAVECONFIG,response: OK*00");
        assert_eq!(buf, b"reste");
        assert!(take_ack_line(&mut buf).is_none());
    }
}
