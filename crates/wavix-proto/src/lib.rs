//! Wire types shared by the Wavix relay and agent.

mod events;
mod header;

pub use events::Event;
pub use header::{HEADER_LEN, HeaderError, ObjectHeader, SAMPLE_RATE};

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
