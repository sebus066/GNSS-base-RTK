//! Pilote u-blox ZED-F9P : configuration binaire UBX (UBX-CFG-VALSET).
//!
//! Identifiants de clés et types : manuel d'interface u-blox ZED-F9P (tableaux
//! CFG-TMODE, CFG-MSGOUT-RTCM_3X_TYPE*, CFG-MSGOUT-NMEA_ID_*, CFG-UART1OUTPROT-* et
//! CFG-USBOUTPROT-*). La taille d'une valeur se déduit du quartet de tête de la clé.
//!
//! Réponses : UBX-ACK-ACK (0x05 0x01) ou UBX-ACK-NAK (0x05 0x00). Un NAK ne dit pas
//! quelle clé a été refusée : le message d'erreur reste donc générique.

use anyhow::{anyhow, Result};

use crate::config::{BaseMode, ReceiverConfig, RtcmConfig, RINEX_OBS_MESSAGES};
use crate::receiver::Command;
use crate::um980::Ack;

/// Couches de configuration (champ `layers` de UBX-CFG-VALSET).
const LAYER_RAM: u8 = 0x01;
const LAYER_BBR: u8 = 0x02;
const LAYER_FLASH: u8 = 0x04;

const CLASS_CFG: u8 = 0x06;
const ID_VALSET: u8 = 0x8A;
const CLASS_ACK: u8 = 0x05;
const ID_ACK_ACK: u8 = 0x01;
const ID_ACK_NAK: u8 = 0x00;

const KEY_TMODE_MODE: u32 = 0x2003_0001;
const KEY_TMODE_POS_TYPE: u32 = 0x2003_0002;
const KEY_TMODE_LAT: u32 = 0x4003_0009;
const KEY_TMODE_LON: u32 = 0x4003_000A;
const KEY_TMODE_HEIGHT: u32 = 0x4003_000B;
const KEY_TMODE_SVIN_MIN_DUR: u32 = 0x4003_0010;
const KEY_TMODE_SVIN_ACC_LIMIT: u32 = 0x4003_0011;

/// Valeurs de CFG-TMODE-MODE (1 = survey-in, 2 = fixe) et CFG-TMODE-POS_TYPE (1 = LLH).
const TMODE_SURVEY_IN: i64 = 1;
const TMODE_FIXED: i64 = 2;
const POS_TYPE_LLH: i64 = 1;

/// Message RTCM 3 → clé de sortie (UART1, USB). Seuls ces messages sont demandés.
const RTCM_KEYS: [(u16, u32, u32); 10] = [
    (1005, 0x2091_02be, 0x2091_02c0),
    (1074, 0x2091_035f, 0x2091_0361),
    (1077, 0x2091_02cd, 0x2091_02cf),
    (1084, 0x2091_0364, 0x2091_0366),
    (1087, 0x2091_02d2, 0x2091_02d4),
    (1094, 0x2091_0369, 0x2091_036b),
    (1097, 0x2091_0319, 0x2091_031b),
    (1124, 0x2091_036e, 0x2091_0370),
    (1127, 0x2091_02d7, 0x2091_02d9),
    (1230, 0x2091_0304, 0x2091_0306),
];

/// Type de phrase NMEA → clé de sortie (UART1, USB).
const NMEA_KEYS: [(&str, u32, u32); 3] = [
    ("GGA", 0x2091_00bb, 0x2091_00bd),
    ("GSV", 0x2091_00c5, 0x2091_00c7),
    ("RMC", 0x2091_00ac, 0x2091_00ae),
];

/// Port de sortie du récepteur (champ `rtcm_port` : `UART1` ou `USB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Port {
    Uart1,
    Usb,
}

impl Port {
    fn parse(name: &str) -> Option<Port> {
        match name.to_ascii_uppercase().as_str() {
            "UART1" => Some(Port::Uart1),
            "USB" => Some(Port::Usb),
            _ => None,
        }
    }

    fn rtcm3_protocol_key(self) -> u32 {
        match self {
            Port::Uart1 => 0x1074_0004,
            Port::Usb => 0x1078_0004,
        }
    }

    fn nmea_protocol_key(self) -> u32 {
        match self {
            Port::Uart1 => 0x1074_0002,
            Port::Usb => 0x1078_0002,
        }
    }

    fn rtcm_key(self, message: u16) -> Option<u32> {
        RTCM_KEYS
            .iter()
            .find(|(m, _, _)| *m == message)
            .map(|&(_, uart, usb)| match self {
                Port::Uart1 => uart,
                Port::Usb => usb,
            })
    }

    fn nmea_key(self, sentence: &str) -> Option<u32> {
        NMEA_KEYS
            .iter()
            .find(|(s, _, _)| *s == sentence)
            .map(|&(_, uart, usb)| match self {
                Port::Uart1 => uart,
                Port::Usb => usb,
            })
    }
}

/// Trame UBX complète : en-tête, classe, identifiant, longueur, charge utile, somme de contrôle.
pub fn frame(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0xB5, 0x62, class, id];
    f.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    f.extend_from_slice(payload);
    let (a, b) = checksum(&f[2..]);
    f.push(a);
    f.push(b);
    f
}

/// Somme de contrôle Fletcher-8 de l'UBX, calculée sur classe, identifiant, longueur et charge.
pub fn checksum(data: &[u8]) -> (u8, u8) {
    let (mut a, mut b) = (0u8, 0u8);
    for byte in data {
        a = a.wrapping_add(*byte);
        b = b.wrapping_add(a);
    }
    (a, b)
}

/// Taille en octets d'une valeur, d'après le quartet de tête de sa clé (1 à 8 octets).
pub fn value_size(key: u32) -> usize {
    match key >> 28 {
        1 | 2 => 1,
        3 => 2,
        5 => 8,
        _ => 4,
    }
}

/// UBX-CFG-VALSET : écrit des paires clé-valeur dans les couches indiquées.
pub fn valset(layers: u8, items: &[(u32, i64)]) -> Vec<u8> {
    let mut payload = vec![0, layers, 0, 0];
    for &(key, value) in items {
        payload.extend_from_slice(&key.to_le_bytes());
        payload.extend_from_slice(&value.to_le_bytes()[..value_size(key)]);
    }
    frame(CLASS_CFG, ID_VALSET, &payload)
}

/// Lit le premier acquittement UBX-ACK-ACK ou UBX-ACK-NAK du tampon (somme vérifiée).
/// Les octets qui précèdent (RTCM, NMEA) sont retirés avec la trame.
pub fn take_reply(buf: &mut Vec<u8>) -> Option<(String, Ack)> {
    let mut i = 0;
    while i + 10 <= buf.len() {
        let is_ack = buf[i] == 0xB5
            && buf[i + 1] == 0x62
            && buf[i + 2] == CLASS_ACK
            && (buf[i + 3] == ID_ACK_ACK || buf[i + 3] == ID_ACK_NAK)
            && buf[i + 4] == 2
            && buf[i + 5] == 0;
        if is_ack && checksum(&buf[i + 2..i + 8]) == (buf[i + 8], buf[i + 9]) {
            let ok = buf[i + 3] == ID_ACK_ACK;
            let (cls, id) = (buf[i + 6], buf[i + 7]);
            buf.drain(..i + 10);
            let name = if cls == CLASS_CFG && id == ID_VALSET {
                "UBX-CFG-VALSET".to_string()
            } else {
                format!("UBX-{cls:02X}-{id:02X}")
            };
            let ack = if ok {
                Ack::Ok
            } else {
                Ack::Error("UBX-ACK-NAK".to_string())
            };
            return Some((name, ack));
        }
        i += 1;
    }
    None
}

/// Construit les commandes : (configuration obligatoire, NMEA non bloquant, avertissements).
pub fn plan(
    receiver: &ReceiverConfig,
    base: &BaseMode,
    rtcm: &RtcmConfig,
    rinex: bool,
) -> Result<(Vec<Command>, Vec<Command>, Vec<String>)> {
    let port = Port::parse(&receiver.rtcm_port).ok_or_else(|| {
        anyhow!(
            "rtcm_port doit être USB ou UART1 pour zed-f9p (valeur : {})",
            receiver.rtcm_port
        )
    })?;
    let mut warnings = Vec::new();
    let layers = if receiver.save_config {
        LAYER_RAM | LAYER_BBR | LAYER_FLASH
    } else {
        LAYER_RAM
    };

    let mut configuration = vec![valset_command(
        "mode de station",
        layers,
        &base_items(base, &mut warnings),
    )];
    configuration.push(valset_command(
        "protocole RTCM",
        layers,
        &[(port.rtcm3_protocol_key(), 1)],
    ));

    let mut wanted = rtcm.messages.clone();
    if rinex {
        for m in RINEX_OBS_MESSAGES {
            if !wanted.contains(&m) {
                wanted.push(m);
            }
        }
        warnings.push(
            "éphémérides RTCM (1019, 1020, 1042, 1044, 1046) non disponibles sur zed-f9p : \
             le fichier de navigation RINEX restera vide"
                .to_string(),
        );
    }
    let rate = message_rate(rtcm.period_s, &mut warnings);
    let mut messages: Vec<(u32, i64)> = Vec::new();
    for m in wanted {
        match port.rtcm_key(m) {
            Some(key) => messages.push((key, rate)),
            None => warnings.push(format!("RTCM {m} non disponible sur zed-f9p : ignoré")),
        }
    }
    if !messages.is_empty() {
        configuration.push(valset_command("messages RTCM", layers, &messages));
    }

    let mut nmea = Vec::new();
    if receiver.nmea {
        let mut items = vec![(port.nmea_protocol_key(), 1)];
        for name in &receiver.nmea_messages {
            let sentence = sentence_type(name);
            match port.nmea_key(&sentence) {
                Some(key) if !items.iter().any(|(k, _)| *k == key) => items.push((key, 1)),
                Some(_) => {}
                None => warnings.push(format!(
                    "phrase NMEA {name} non disponible sur zed-f9p : ignorée"
                )),
            }
        }
        nmea.push(valset_command("sortie NMEA", layers, &items));
    }
    Ok((configuration, nmea, warnings))
}

fn valset_command(label: &str, layers: u8, items: &[(u32, i64)]) -> Command {
    Command {
        name: "UBX-CFG-VALSET".to_string(),
        frame: valset(layers, items),
        label: format!("UBX CFG-VALSET ({label})"),
        timeout: None,
    }
}

fn base_items(base: &BaseMode, warnings: &mut Vec<String>) -> Vec<(u32, i64)> {
    match base {
        BaseMode::SurveyIn {
            seconds,
            horizontal_accuracy_m,
            vertical_accuracy_m,
        } => {
            if (vertical_accuracy_m - horizontal_accuracy_m).abs() > f64::EPSILON {
                warnings.push(
                    "précision verticale ignorée : zed-f9p n'utilise qu'une précision pour le survey-in"
                        .to_string(),
                );
            }
            vec![
                (KEY_TMODE_MODE, TMODE_SURVEY_IN),
                (KEY_TMODE_SVIN_MIN_DUR, i64::from(*seconds)),
                // Unité : 0,1 mm.
                (
                    KEY_TMODE_SVIN_ACC_LIMIT,
                    (horizontal_accuracy_m * 10_000.0).round() as i64,
                ),
            ]
        }
        BaseMode::Fixed {
            latitude,
            longitude,
            height_m,
        } => vec![
            (KEY_TMODE_MODE, TMODE_FIXED),
            (KEY_TMODE_POS_TYPE, POS_TYPE_LLH),
            // Unités : 1e-7 degré pour la latitude et la longitude, cm pour la hauteur.
            (KEY_TMODE_LAT, (latitude * 1e7).round() as i64),
            (KEY_TMODE_LON, (longitude * 1e7).round() as i64),
            (KEY_TMODE_HEIGHT, (height_m * 100.0).round() as i64),
        ],
    }
}

/// Le ZED-F9P compte en époques (1 Hz par défaut) : la période en secondes devient un nombre d'époques.
fn message_rate(period_s: f64, warnings: &mut Vec<String>) -> i64 {
    let rate = period_s.round().clamp(1.0, 255.0) as i64;
    if (period_s - rate as f64).abs() > 1e-9 {
        warnings.push(format!(
            "période RTCM {period_s} s arrondie à {rate} époque(s) pour zed-f9p (1 Hz)"
        ));
    }
    rate
}

/// `GNGGA` → `GGA` : type de phrase NMEA, sans l'identifiant de constellation.
fn sentence_type(name: &str) -> String {
    let up = name.to_ascii_uppercase();
    let start = up.len().saturating_sub(3);
    up.get(start..).unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        text.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    fn receiver(extra: &str) -> ReceiverConfig {
        toml::from_str(&format!(
            "port = \"/dev/ttyACM0\"\nkind = \"zed-f9p\"\nrtcm_port = \"USB\"\n{extra}"
        ))
        .unwrap()
    }

    const ALL_LAYERS: u8 = LAYER_RAM | LAYER_BBR | LAYER_FLASH;

    #[test]
    fn official_u_blox_example_is_reproduced_byte_for_byte() {
        // Exemple publié dans la note d'application u-blox « Moving base » (UBX-19009093).
        let expected = hex("B5 62 06 8A 09 00 00 05 00 00 60 03 91 20 01 B3 31");
        assert_eq!(valset(0x05, &[(0x2091_0360, 1)]), expected);
        let expected = hex("B5 62 06 8A 09 00 00 05 00 00 6A 03 91 20 01 BD 63");
        assert_eq!(valset(0x05, &[(0x2091_036A, 1)]), expected);
    }

    #[test]
    fn value_size_follows_key_prefix() {
        assert_eq!(value_size(0x2003_0001), 1);
        assert_eq!(value_size(0x1074_0004), 1);
        assert_eq!(value_size(0x4003_0010), 4);
        assert_eq!(value_size(0x3000_0000), 2);
        assert_eq!(value_size(0x5000_0000), 8);
    }

    #[test]
    fn negative_values_are_twos_complement() {
        let f = valset(LAYER_RAM, &[(KEY_TMODE_HEIGHT, -1)]);
        assert_eq!(&f[f.len() - 6..f.len() - 2], &[0xFF; 4]);
    }

    #[test]
    fn ack_is_read_after_binary_noise() {
        let mut buf = vec![0xD3, 0x00, 0x13, 0x42];
        buf.extend(frame(CLASS_ACK, ID_ACK_ACK, &[CLASS_CFG, ID_VALSET]));
        assert_eq!(
            take_reply(&mut buf),
            Some(("UBX-CFG-VALSET".to_string(), Ack::Ok))
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn nak_is_an_error_and_bad_checksum_is_ignored() {
        let mut nak = frame(CLASS_ACK, ID_ACK_NAK, &[CLASS_CFG, ID_VALSET]);
        assert!(matches!(take_reply(&mut nak), Some((_, Ack::Error(_)))));
        let mut bad = frame(CLASS_ACK, ID_ACK_ACK, &[CLASS_CFG, ID_VALSET]);
        let last = bad.len() - 1;
        bad[last] ^= 0xFF;
        assert_eq!(take_reply(&mut bad), None);
    }

    #[test]
    fn survey_in_sets_mode_duration_and_accuracy() {
        let base = BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.0,
        };
        let (cfg, nmea, warnings) =
            plan(&receiver(""), &base, &RtcmConfig::default(), false).unwrap();
        assert_eq!(
            cfg[0].frame,
            valset(
                ALL_LAYERS,
                &[
                    (KEY_TMODE_MODE, 1),
                    (KEY_TMODE_SVIN_MIN_DUR, 60),
                    (KEY_TMODE_SVIN_ACC_LIMIT, 20_000),
                ]
            )
        );
        assert_eq!(nmea.len(), 1);
        // 1033 n'a pas de sortie sur le ZED-F9P : signalé, pas envoyé.
        assert!(warnings.iter().any(|w| w.contains("RTCM 1033")));
    }

    #[test]
    fn fixed_position_is_scaled_to_receiver_units() {
        let base = BaseMode::Fixed {
            latitude: 48.853012,
            longitude: 2.349014,
            height_m: 35.0,
        };
        let (cfg, _, _) = plan(&receiver(""), &base, &RtcmConfig::default(), false).unwrap();
        assert_eq!(
            cfg[0].frame,
            valset(
                ALL_LAYERS,
                &[
                    (KEY_TMODE_MODE, 2),
                    (KEY_TMODE_POS_TYPE, 1),
                    (KEY_TMODE_LAT, 488_530_120),
                    (KEY_TMODE_LON, 23_490_140),
                    (KEY_TMODE_HEIGHT, 3_500),
                ]
            )
        );
    }

    #[test]
    fn usb_and_uart1_use_their_own_keys() {
        let base = BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.0,
        };
        let usb = receiver("");
        let uart = receiver("").clone();
        let uart = ReceiverConfig {
            rtcm_port: "UART1".to_string(),
            ..uart
        };
        let (usb_cfg, _, _) = plan(&usb, &base, &RtcmConfig::default(), false).unwrap();
        let (uart_cfg, _, _) = plan(&uart, &base, &RtcmConfig::default(), false).unwrap();
        // Clé RTCM 1005 : 0x209102C0 sur USB, 0x209102BE sur UART1 (little-endian).
        let usb_key = [0xC0, 0x02, 0x91, 0x20];
        let uart_key = [0xBE, 0x02, 0x91, 0x20];
        assert!(usb_cfg
            .iter()
            .any(|c| c.frame.windows(4).any(|w| w == usb_key)));
        assert!(uart_cfg
            .iter()
            .any(|c| c.frame.windows(4).any(|w| w == uart_key)));
        // Protocole RTCM3X : 0x10780004 sur USB.
        assert!(usb_cfg
            .iter()
            .any(|c| c.frame.windows(4).any(|w| w == [0x04, 0x00, 0x78, 0x10])));
    }

    #[test]
    fn unknown_port_is_refused() {
        let base = BaseMode::SurveyIn {
            seconds: 60,
            horizontal_accuracy_m: 2.0,
            vertical_accuracy_m: 2.0,
        };
        let mut r = receiver("");
        r.rtcm_port = "COM2".to_string();
        assert!(plan(&r, &base, &RtcmConfig::default(), false).is_err());
    }

    #[test]
    fn sentence_type_drops_constellation_prefix() {
        assert_eq!(sentence_type("GNGGA"), "GGA");
        assert_eq!(sentence_type("GPGSV"), "GSV");
        assert_eq!(sentence_type("GLGSV"), "GSV");
    }
}
