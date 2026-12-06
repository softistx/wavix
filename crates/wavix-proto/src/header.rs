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
}
