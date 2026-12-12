//! Constellations GNSS, signaux des messages MSM et fréquences porteuses.
//!
//! ATTENTION : les identifiants de signaux MSM et les codes RINEX associés suivent la
//! spécification RTCM 10403.x telle que je la connais ; ils n'ont pas pu être comparés à
//! la table officielle depuis cet environnement. À valider (voir README).

/// Constellation d'un satellite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Constellation {
    Gps,
    Glonass,
    Galileo,
    Beidou,
    Qzss,
}

impl Constellation {
    /// Lettre du système dans un fichier RINEX 3 (G, R, E, C, J).
    pub fn letter(self) -> char {
        match self {
            Self::Gps => 'G',
            Self::Glonass => 'R',
            Self::Galileo => 'E',
            Self::Beidou => 'C',
            Self::Qzss => 'J',
        }
    }

    /// Constellations observées par les messages MSM, dans l'ordre d'écriture du RINEX.
    pub const OBSERVED: [Constellation; 4] = [
        Constellation::Gps,
        Constellation::Glonass,
        Constellation::Galileo,
        Constellation::Beidou,
    ];
}

/// Porteuse d'un signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Carrier {
    /// Fréquence fixe, en hertz.
    Fixed(f64),
    /// Bande G1 GLONASS : 1602 MHz + k × 562,5 kHz (k = canal de fréquence).
    GloL1,
    /// Bande G2 GLONASS : 1246 MHz + k × 437,5 kHz.
    GloL2,
}

/// Signal observé : identifiant MSM, code RINEX à deux caractères (ex. `1C`), porteuse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalSpec {
    pub sig_id: u8,
    pub code: &'static str,
    pub carrier: Carrier,
}

static GPS_SIGNALS: [SignalSpec; 4] = [
    SignalSpec {
        sig_id: 2,
        code: "1C",
        carrier: Carrier::Fixed(1_575.42e6),
    },
    SignalSpec {
        sig_id: 8,
        code: "2C",
        carrier: Carrier::Fixed(1_227.60e6),
    },
    SignalSpec {
        sig_id: 15,
        code: "2W",
        carrier: Carrier::Fixed(1_227.60e6),
    },
    SignalSpec {
        sig_id: 20,
        code: "5Q",
        carrier: Carrier::Fixed(1_176.45e6),
    },
];

static GLONASS_SIGNALS: [SignalSpec; 4] = [
    SignalSpec {
        sig_id: 2,
        code: "1C",
        carrier: Carrier::GloL1,
    },
    SignalSpec {
        sig_id: 3,
        code: "1P",
        carrier: Carrier::GloL1,
    },
    SignalSpec {
        sig_id: 8,
        code: "2C",
        carrier: Carrier::GloL2,
    },
    SignalSpec {
        sig_id: 9,
        code: "2P",
        carrier: Carrier::GloL2,
    },
];

static GALILEO_SIGNALS: [SignalSpec; 3] = [
    SignalSpec {
        sig_id: 2,
        code: "1C",
        carrier: Carrier::Fixed(1_575.42e6),
    },
    SignalSpec {
        sig_id: 23,
        code: "5Q",
        carrier: Carrier::Fixed(1_176.45e6),
    },
    SignalSpec {
        sig_id: 15,
        code: "7Q",
        carrier: Carrier::Fixed(1_207.14e6),
    },
];

static BEIDOU_SIGNALS: [SignalSpec; 2] = [
    SignalSpec {
        sig_id: 2,
        code: "2I",
        carrier: Carrier::Fixed(1_561.098e6),
    },
    SignalSpec {
        sig_id: 14,
        code: "7I",
        carrier: Carrier::Fixed(1_207.14e6),
    },
];

/// Signaux RINEX écrits pour une constellation (vide si elle n'est pas observée).
pub fn signal_specs(constellation: Constellation) -> &'static [SignalSpec] {
    match constellation {
        Constellation::Gps => &GPS_SIGNALS,
        Constellation::Glonass => &GLONASS_SIGNALS,
        Constellation::Galileo => &GALILEO_SIGNALS,
        Constellation::Beidou => &BEIDOU_SIGNALS,
        Constellation::Qzss => &[],
    }
}

/// Fréquence porteuse en hertz ; `None` pour GLONASS dont le canal k est inconnu.
pub fn carrier_hz(carrier: Carrier, glo_channel: Option<i8>) -> Option<f64> {
    match carrier {
        Carrier::Fixed(hz) => Some(hz),
        Carrier::GloL1 => glo_channel.map(|k| 1_602.0e6 + 562_500.0 * f64::from(k)),
        Carrier::GloL2 => glo_channel.map(|k| 1_246.0e6 + 437_500.0 * f64::from(k)),
    }
}

/// Vitesse de la lumière, en mètres par seconde.
pub const SPEED_OF_LIGHT: f64 = 299_792_458.0;

/// Distance parcourue en 1 ms : unité des champs MSM (valeurs « rough » et « fine »).
pub const METRES_PER_MS: f64 = 299_792.458;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glonass_frequencies_follow_channel_number() {
        let g1 = carrier_hz(Carrier::GloL1, Some(-7)).unwrap();
        assert!((g1 - (1_602.0e6 - 7.0 * 562_500.0)).abs() < 1.0);
        assert_eq!(carrier_hz(Carrier::GloL2, None), None);
        assert_eq!(carrier_hz(Carrier::Fixed(1.0e9), None), Some(1.0e9));
    }

    #[test]
    fn letters_and_signal_tables() {
        assert_eq!(Constellation::Beidou.letter(), 'C');
        assert_eq!(signal_specs(Constellation::Gps)[0].code, "1C");
        assert!(signal_specs(Constellation::Qzss).is_empty());
    }
}
