//! The `catalog` track: one JSON object saying which tracks a participant
//! publishes. A track that is absent is not published: a person with the
//! camera off sends no `video` entry. The shape is mirrored in
//! `packages/wavix-client/src/catalog.ts`; both read `fixtures/catalog.json`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioEntry {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u8,
}

/// The `video` track: the codec string the encoder was configured with
/// (`vp8`, or an `avc1.…` string for H.264) and the frame size and rate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoEntry {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        json: serde_json::Value,
    }

    #[test]
    fn every_shared_fixture_round_trips() {
        let raw = include_str!("../fixtures/catalog.json");
        let cases: Vec<Case> = serde_json::from_str(raw).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let catalog: Catalog = serde_json::from_value(case.json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&catalog).unwrap(), case.json);
        }
    }

    #[test]
    fn the_camera_entry_is_read() {
        let catalog: Catalog =
            serde_json::from_str(r#"{"video":{"codec":"vp8","width":640,"height":360,"fps":24}}"#)
                .unwrap();
        assert_eq!(
            catalog.video,
            Some(VideoEntry {
                codec: "vp8".into(),
                width: 640,
                height: 360,
                fps: 24
            })
        );
        assert!(catalog.audio.is_none());
    }
}
