//! Closing sessions at the application's request.

use tokio::sync::oneshot;

use super::Admitter;
use crate::auth::Who;

/// A live session the application can ask to close.
pub(super) struct Closable {
    pub(super) who: Who,
    pub(super) close: oneshot::Sender<()>,
}

impl Admitter {
    /// Ends every live session of `who`; returns how many it asked to end.
    /// Each emits `session.closed` with reason `CLOSED` as it ends.
    pub fn close_participant(&self, who: &Who) -> usize {
        let mut live = self.live.lock().expect("live lock");
        let tiers: Vec<String> = live
            .iter()
            .filter(|(_, s)| s.who == *who)
            .map(|(tier, _)| tier.clone())
            .collect();
        tiers
            .into_iter()
            .filter_map(|tier| live.remove(&tier))
            .map(|s| s.close.send(()).is_ok())
            .filter(|sent| *sent)
            .count()
    }

    /// The admin endpoint's decision: verifies the application's token, then
    /// closes the sessions it names. `Ok` is the number of sessions closed
    /// (0 when there are none); `Err` is the refusal label.
    pub fn admin_close(&self, token: &str, now_unix: u64) -> Result<usize, &'static str> {
        match self.auth.decide_admin(token, now_unix) {
            Ok(claims) => {
                self.metrics.admin.count("closed");
                let who = Who {
                    iss: claims.iss,
                    room: claims.room,
                    sub: claims.sub,
                };
                let closed = self.close_participant(&who);
                eprintln!(
                    "wavix-relay: closed {closed} session(s) of {:?} in room {:?} at the application's request",
                    who.sub, who.room
                );
                Ok(closed)
            }
            Err(reason) => {
                self.metrics.admin.count(reason);
                eprintln!("wavix-relay: refused an admin request ({reason})");
                Err(reason)
            }
        }
    }
}
