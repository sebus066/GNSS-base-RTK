//! Trames RTCM 3.x : encadrement (préambule 0xD3, longueur, CRC-24Q) et découpage
//! d'un flux d'octets en trames complètes, avec resynchronisation sur les erreurs.

/// Octet de préambule d'une trame RTCM 3.
pub const PREAMBLE: u8 = 0xD3;
/// Longueur maximale de la charge utile (10 bits).
pub const MAX_PAYLOAD: usize = 1023;

/// CRC-24Q (polynôme 0x1864CFB, init 0, sans réflexion), utilisé par RTCM 3.
pub fn crc24q(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &byte in data {
        crc ^= (byte as u32) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x0100_0000 != 0 {
                crc ^= 0x0186_4CFB;
            }
        }
    }
    crc & 0x00FF_FFFF
}

/// Construit une trame RTCM complète autour d'une charge utile.
pub fn encode(payload: &[u8]) -> Vec<u8> {
    assert!(
        payload.len() <= MAX_PAYLOAD,
        "charge utile RTCM trop longue"
    );
    let len = payload.len();
    let mut frame = vec![PREAMBLE, ((len >> 8) as u8) & 0x03, len as u8];
    frame.extend_from_slice(payload);
    let crc = crc24q(&frame);
    frame.extend_from_slice(&[(crc >> 16) as u8, (crc >> 8) as u8, crc as u8]);
    frame
}

/// Une trame RTCM validée (CRC correct), octets complets préambule et CRC inclus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub bytes: Vec<u8>,
}

impl Frame {
    /// Numéro du message : les 12 premiers bits de la charge utile.
    pub fn message_type(&self) -> Option<u16> {
        let payload = self.bytes.get(3..self.bytes.len().checked_sub(3)?)?;
        if payload.len() < 2 {
            return None;
        }
        Some(((payload[0] as u16) << 4) | ((payload[1] as u16) >> 4))
    }

    /// Charge utile seule (sans préambule, longueur ni CRC).
    pub fn payload(&self) -> &[u8] {
        let len = self.bytes.len();
        if len < 6 {
            return &[];
        }
        &self.bytes[3..len - 3]
    }
}

/// Découpe un flux d'octets en trames RTCM.
///
/// Les octets qui ne forment pas une trame valide (bruit, trame corrompue) sont
/// ignorés : le décodeur reprend la recherche du préambule à l'octet suivant.
#[derive(Debug, Default)]
pub struct Framer {
    buf: Vec<u8>,
    frames: u64,
    crc_errors: u64,
}

impl Framer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ajoute des octets reçus et renvoie les trames qui se sont complétées.
    pub fn push(&mut self, data: &[u8]) -> Vec<Frame> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            match self.buf.iter().position(|&b| b == PREAMBLE) {
                Some(0) => {}
                Some(i) => {
                    self.buf.drain(..i);
                }
                None => {
                    self.buf.clear();
                    break;
                }
            }
            if self.buf.len() < 3 {
                break;
            }
            // Les 6 bits de poids fort de l'octet 2 sont réservés à 0.
            if self.buf[1] & 0xFC != 0 {
                self.buf.drain(..1);
                continue;
            }
            let len = (((self.buf[1] & 0x03) as usize) << 8) | self.buf[2] as usize;
            let total = 3 + len + 3;
            if self.buf.len() < total {
                break;
            }
            let body = total - 3;
            let received = ((self.buf[body] as u32) << 16)
                | ((self.buf[body + 1] as u32) << 8)
                | self.buf[body + 2] as u32;
            if crc24q(&self.buf[..body]) == received {
                let bytes: Vec<u8> = self.buf.drain(..total).collect();
                self.frames += 1;
                out.push(Frame { bytes });
            } else {
                self.crc_errors += 1;
                self.buf.drain(..1);
            }
        }
        out
    }

    /// Nombre de trames valides produites.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Nombre de préambules rejetés pour CRC incorrect.
    pub fn crc_errors(&self) -> u64 {
        self.crc_errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Charge utile de type 1005 (position de la station) : numéro 1005 = 0x3ED.
    fn payload_1005() -> Vec<u8> {
        let mut p = vec![0x3E, 0xD0, 0x00, 0x00];
        p.extend_from_slice(&[0x12, 0x34, 0x56]);
        p
    }

    #[test]
    fn crc24q_check_value() {
        // CRC-24Q (init 0) pour "123456789".
        assert_eq!(crc24q(b"123456789"), 0xCDE703);
    }

    #[test]
    fn encode_then_decode_one_frame() {
        let bytes = encode(&payload_1005());
        let mut framer = Framer::new();
        let frames = framer.push(&bytes);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, bytes);
        assert_eq!(frames[0].message_type(), Some(1005));
        assert_eq!(framer.crc_errors(), 0);
    }

    #[test]
    fn frame_split_across_arbitrary_chunks() {
        let a = encode(&payload_1005());
        let b = encode(&[0x42, 0xA0, 0x01]); // numéro 1066 = 0x42A
        let stream: Vec<u8> = a.iter().chain(b.iter()).copied().collect();

        // Un octet à la fois : le résultat doit être identique.
        let mut framer = Framer::new();
        let mut got = Vec::new();
        for byte in &stream {
            got.extend(framer.push(&[*byte]));
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].bytes, a);
        assert_eq!(got[1].bytes, b);
        assert_eq!(got[1].message_type(), Some(1066));
    }

    #[test]
    fn skips_leading_garbage_and_resyncs() {
        let mut stream = vec![0x00, 0xFF, 0x13, 0x55];
        stream.extend(encode(&payload_1005()));
        let mut framer = Framer::new();
        let frames = framer.push(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].message_type(), Some(1005));
    }

    #[test]
    fn corrupted_frame_is_dropped_and_next_one_kept() {
        let mut bad = encode(&payload_1005());
        bad[5] ^= 0x40; // altère la charge utile -> CRC invalide
        let good = encode(&[0x3E, 0xF0, 0xAA]);
        let stream: Vec<u8> = bad.into_iter().chain(good.iter().copied()).collect();

        let mut framer = Framer::new();
        let frames = framer.push(&stream);
        assert_eq!(framer.crc_errors(), 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, good);
    }

    #[test]
    fn preamble_byte_inside_payload_does_not_confuse_framer() {
        let payload = [0x3E, 0xD0, 0xD3, 0xD3, 0x00, 0x7F];
        let stream = encode(&payload);
        let mut framer = Framer::new();
        let frames = framer.push(&stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].bytes, stream);
    }

    #[test]
    fn partial_frame_waits_for_more_bytes() {
        let bytes = encode(&payload_1005());
        let mut framer = Framer::new();
        assert!(framer.push(&bytes[..bytes.len() - 1]).is_empty());
        assert_eq!(framer.push(&bytes[bytes.len() - 1..]).len(), 1);
    }

    #[test]
    fn message_type_none_for_short_payload() {
        let frame = Frame {
            bytes: encode(&[0x3E]),
        };
        assert_eq!(frame.message_type(), None);
    }
}
