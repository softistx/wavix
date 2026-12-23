//! A voice session that hears a room: several participants (`listen`), or one
//! whose words are only a turn when they name the agent (`address`).

mod floor;
pub mod session;
#[cfg(test)]
mod tests;

pub use session::{RoomParts, RoomRules, run};
