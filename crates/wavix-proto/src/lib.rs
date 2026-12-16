//! Wire types shared by the Wavix relay and agent.

mod catalog;
mod events;
mod header;
mod token;
mod token_admin;
mod token_jwks;
mod token_path;
mod token_verify;

pub use catalog::{AudioEntry, Catalog, VideoEntry};
pub use events::{AgentState, Event, SpeechPhase, TranscriptKind};
pub use header::{
    HEADER_LEN, HeaderError, ObjectHeader, SAMPLE_RATE, VIDEO_HEADER_LEN, VIDEO_TIMESCALE,
    VideoHeader,
};
pub use token::{Claims, DEFAULT_SESSION_SECS, Limits, MAX_LIFETIME_SECS, TOKEN_TYPE, TokenError};
pub use token_admin::{ADMIN_TOKEN_TYPE, AdminClaims, verify_admin};
pub use token_jwks::{Jwks, JwksError, PublicKey};
pub use token_path::{PathError, any_matches, path_matches, validate_path, validate_pattern};
#[cfg(feature = "test-support")]
pub use token_verify::testkit;
pub use token_verify::{DEFAULT_SKEW_SECS, VerifyOptions, verify};

/// The moq-lite wire identifier Wavix negotiates (the ALPN, or the WebTransport
/// protocol). A dependency bump that changes it is a deliberate PR.
pub const WIRE_VERSION: &str = "moq-lite-06";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_version_is_the_one_moq_net_prefers() {
        assert_eq!(moq_net::ALPNS[0], WIRE_VERSION);
    }
}
