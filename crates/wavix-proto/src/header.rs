//! The header in front of every Opus object on the `audio` track.

/// Opus is always carried at 48 kHz; header timestamps count these samples.
pub const SAMPLE_RATE: u32 = 48_000;

/// Encoded size of an [`ObjectHeader`].
pub const HEADER_LEN: usize = 8;

/// A 32-bit sequence and a 48 kHz timestamp, both big-endian on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectHeader {
    pub sequence: u32,
    pub timestamp: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The object holds fewer than [`HEADER_LEN`] bytes.
    TooShort(usize),
}

impl ObjectHeader {
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[..4].copy_from_slice(&self.sequence.to_be_bytes());
        out[4..].copy_from_slice(&self.timestamp.to_be_bytes());
        out
    }

    /// Reads the header and returns it with the Opus payload that follows.
    pub fn decode(object: &[u8]) -> Result<(Self, &[u8]), HeaderError> {
        if object.len() < HEADER_LEN {
            return Err(HeaderError::TooShort(object.len()));
        }
        let (head, payload) = object.split_at(HEADER_LEN);
        let header = Self {
            sequence: u32::from_be_bytes([head[0], head[1], head[2], head[3]]),
            timestamp: u32::from_be_bytes([head[4], head[5], head[6], head[7]]),
        };
        Ok((header, payload))
    }
}

/// Video timestamps count a 90 kHz clock (the RTP video clock), so a 32-bit
/// value covers about 13 hours.
pub const VIDEO_TIMESCALE: u32 = 90_000;

/// Encoded size of a [`VideoHeader`].
pub const VIDEO_HEADER_LEN: usize = 9;

/// Bit 0 of the flags byte: the frame is a key frame (it starts a group).
const FLAG_KEY: u8 = 0b0000_0001;

/// The header in front of every encoded frame on the `video` track: a 32-bit
/// sequence, a 90 kHz timestamp (both big-endian) and one flags byte. The only
/// flag is the key-frame bit; the other bits are reserved and sent as zero.
/// Each group starts with a key frame, so a subscriber decodes from any group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoHeader {
    pub sequence: u32,
    pub timestamp: u32,
    pub key: bool,
}

impl VideoHeader {
    pub fn encode(&self) -> [u8; VIDEO_HEADER_LEN] {
        let mut out = [0u8; VIDEO_HEADER_LEN];
        out[..4].copy_from_slice(&self.sequence.to_be_bytes());
        out[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        out[8] = if self.key { FLAG_KEY } else { 0 };
        out
    }

    /// Reads the header and returns it with the codec payload that follows.
    pub fn decode(object: &[u8]) -> Result<(Self, &[u8]), HeaderError> {
        if object.len() < VIDEO_HEADER_LEN {
            return Err(HeaderError::TooShort(object.len()));
        }
        let (head, payload) = object.split_at(VIDEO_HEADER_LEN);
        let header = Self {
            sequence: u32::from_be_bytes([head[0], head[1], head[2], head[3]]),
            timestamp: u32::from_be_bytes([head[4], head[5], head[6], head[7]]),
            key: head[8] & FLAG_KEY != 0,
        };
        Ok((header, payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Vector {
        sequence: u32,
        timestamp: u32,
        bytes: String,
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn matches_the_shared_fixtures() {
        let raw = include_str!("../fixtures/object-header.json");
        let vectors: Vec<Vector> = serde_json::from_str(raw).unwrap();
        assert!(!vectors.is_empty());
        for v in vectors {
            let header = ObjectHeader {
                sequence: v.sequence,
                timestamp: v.timestamp,
            };
            assert_eq!(hex(&header.encode()), v.bytes);
        }
    }

    #[test]
    fn round_trips_with_a_payload() {
        let header = ObjectHeader {
            sequence: 9,
            timestamp: 1920,
        };
        let mut object = header.encode().to_vec();
        object.extend_from_slice(&[1, 2, 3]);
        let (decoded, payload) = ObjectHeader::decode(&object).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(payload, &[1, 2, 3]);
    }

    #[test]
    fn rejects_a_short_object() {
        assert_eq!(ObjectHeader::decode(&[0; 7]), Err(HeaderError::TooShort(7)));
    }

    #[derive(Deserialize)]
    struct VideoVector {
        sequence: u32,
        timestamp: u32,
        key: bool,
        bytes: String,
    }

    #[test]
    fn video_header_matches_the_shared_fixtures() {
        let raw = include_str!("../fixtures/video-header.json");
        let vectors: Vec<VideoVector> = serde_json::from_str(raw).unwrap();
        assert!(!vectors.is_empty());
        for v in vectors {
            let header = VideoHeader {
                sequence: v.sequence,
                timestamp: v.timestamp,
                key: v.key,
            };
            assert_eq!(hex(&header.encode()), v.bytes);
            let bytes = header.encode();
            let (decoded, payload) = VideoHeader::decode(&bytes).unwrap();
            assert_eq!(decoded, header);
            assert!(payload.is_empty());
        }
    }

    #[test]
    fn video_header_round_trips_with_a_payload() {
        let header = VideoHeader {
            sequence: 7,
            timestamp: 3750,
            key: true,
        };
        let mut object = header.encode().to_vec();
        object.extend_from_slice(&[9, 8]);
        let (decoded, payload) = VideoHeader::decode(&object).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(payload, &[9, 8]);
        assert_eq!(VideoHeader::decode(&[0; 8]), Err(HeaderError::TooShort(8)));
    }

    #[test]
    fn video_reserved_flag_bits_are_ignored() {
        let mut bytes = [0u8; VIDEO_HEADER_LEN];
        bytes[8] = 0b1111_1110;
        assert!(!VideoHeader::decode(&bytes).unwrap().0.key);
        bytes[8] = 0b1111_1111;
        assert!(VideoHeader::decode(&bytes).unwrap().0.key);
    }
}
