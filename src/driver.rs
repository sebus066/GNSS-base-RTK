//! Choix des commandes de configuration selon la famille de récepteur.

use anyhow::Result;

use crate::config::{Config, ReceiverKind};
use crate::receiver::{Command, ReplyParser};
use crate::{lg290p, mosaic, um980, zed};

/// Ce qu'il faut envoyer au récepteur au démarrage.
pub struct Plan {
    /// Configuration de base : un refus interrompt la liaison.
    pub configuration: Vec<Command>,
    /// Phrases NMEA : un refus est signalé, la diffusion RTCM continue.
    pub nmea: Vec<Command>,
    /// Lecture des réponses du récepteur pour cette famille.
    pub reply: ReplyParser,
    /// Limites connues de cette famille (messages non envoyés, réglages ignorés).
    pub warnings: Vec<String>,
}

/// Construit le plan d'après la configuration validée.
pub fn plan(cfg: &Config, rinex_enabled: bool) -> Result<Plan> {
    let r = &cfg.receiver;
    match r.kind {
        ReceiverKind::Um980 => Ok(Plan {
            configuration: um980::configuration_commands(r, &cfg.base, &cfg.rtcm, rinex_enabled)
                .iter()
                .map(|c| um980::command(c))
                .collect(),
            nmea: um980::nmea_commands(r)
                .iter()
                .map(|c| um980::command(c))
                .collect(),
            reply: um980::take_reply,
            warnings: Vec::new(),
        }),
        ReceiverKind::ZedF9p => {
            let (configuration, nmea, warnings) =
                zed::plan(r, &cfg.base, &cfg.rtcm, rinex_enabled)?;
            Ok(Plan {
                configuration,
                nmea,
                reply: zed::take_reply,
                warnings,
            })
        }
        ReceiverKind::MosaicX5 => {
            let (configuration, nmea, warnings) =
                mosaic::plan(r, &cfg.base, &cfg.rtcm, rinex_enabled)?;
            Ok(Plan {
                configuration,
                nmea,
                reply: mosaic::take_reply,
                warnings,
            })
        }
        ReceiverKind::Lg290p => {
            let (configuration, nmea, warnings) =
                lg290p::plan(r, &cfg.base, &cfg.rtcm, rinex_enabled)?;
            Ok(Plan {
                configuration,
                nmea,
                reply: lg290p::take_reply,
                warnings,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(kind: &str, rtcm_port: &str) -> Config {
        let text = format!(
            "[receiver]\nkind = \"{kind}\"\nport = \"/dev/ttyACM0\"\nrtcm_port = \"{rtcm_port}\"\n\
             [base]\nmode = \"survey-in\"\nseconds = 60\nhorizontal_accuracy_m = 2.0\nvertical_accuracy_m = 2.5\n\
             [rtcm]\nmessages = [1005, 1077]\n\
             [[ntrip]]\nhost = \"127.0.0.1\"\nport = 2101\nmountpoint = \"BASE\"\npassword = \"x\"\n"
        );
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn um980_keeps_text_commands() {
        let p = plan(&config("um980", "COM2"), false).unwrap();
        assert_eq!(p.configuration[0].frame, b"RTCM1005 COM2 1\r\n".to_vec());
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn zed_sends_binary_frames() {
        let p = plan(&config("zed-f9p", "USB"), false).unwrap();
        assert_eq!(p.configuration[0].frame[..2], [0xB5, 0x62]);
    }

    #[test]
    fn mosaic_sends_text_commands() {
        let p = plan(&config("mosaic-x5", "COM2"), false).unwrap();
        assert!(p.configuration[0].frame.starts_with(b"setDataInOut"));
    }

    #[test]
    fn lg290p_sends_pqtm_commands_and_restarts() {
        let p = plan(&config("lg290p", "UART1"), false).unwrap();
        assert_eq!(
            p.configuration[0].frame,
            b"$PQTMCFGRCVRMODE,W,2*29\r\n".to_vec()
        );
        assert_eq!(p.configuration.last().unwrap().name, "pqtmver");
    }

    #[test]
    fn zed_refuses_com_port_and_mosaic_refuses_fixed_position() {
        let zed = config("zed-f9p", "COM2");
        assert!(zed.validate().is_err());
        let mut mosaic = config("mosaic-x5", "COM2");
        mosaic.validate().unwrap();
        mosaic.base = crate::config::BaseMode::Fixed {
            latitude: 48.0,
            longitude: 2.0,
            height_m: 35.0,
        };
        assert!(mosaic.validate().is_err());
        assert!(plan(&mosaic, false).is_err());
    }
}
