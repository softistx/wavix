//! The decision: every check an admission passes, in order.

use std::time::Instant;

use moq_auth::lease;
use moq_auth::{Request, Transport};

use super::Admitter;
use crate::auth::Who;
use crate::events::EventTarget;
use crate::limits::{Slot, SubGuard};
use crate::metrics::transport_label;

/// Why a session was not admitted: the metric it counts under.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token is missing or invalid.
    Auth(&'static str),
    /// The token is fine; a limit says no.
    Limit(&'static str),
}

impl Refusal {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Auth(r) | Self::Limit(r) => r,
        }
    }
}

/// A session that passed every check, before the relay has the lease.
pub(super) struct Admitted {
    pub(super) consumer: lease::Consumer,
    pub(super) producer: lease::Producer,
    pub(super) held: Held,
    pub(super) transport: &'static str,
    pub(super) cap_kbps: Option<u32>,
    pub(super) events: Option<EventTarget>,
    pub(super) who: Who,
}

/// What a live session holds until it ends.
pub(super) struct Held {
    pub(super) _sub: SubGuard,
    pub(super) slot: Slot,
}

impl Admitter {
    /// Every check, in order, at unix time `now_unix` and instant `now`.
    pub(super) fn check(
        &self,
        request: &Request,
        now_unix: u64,
        now: Instant,
    ) -> Result<Admitted, Refusal> {
        if let Some(ip) = request.remote.map(|a| a.ip())
            && !self.is_trusted_proxy(request.transport, ip)
            && !self.addrs.allow(ip, now)
        {
            return Err(Refusal::Limit("rate-limited"));
        }
        let decision = self
            .auth
            .decide_full(request, now_unix)
            .map_err(Refusal::Auth)?;
        let sub = self
            .subs
            .acquire(&decision.sub, self.limits.max_sessions_per_sub)
            .ok_or(Refusal::Limit("too-many-sessions"))?;
        let slot = self.slots.take().ok_or(Refusal::Limit("relay-full"))?;
        // Every limit said yes: only now is the token burnt, so a refusal
        // above leaves it usable for a retry.
        self.auth
            .record(&decision, now_unix)
            .map_err(Refusal::Auth)?;
        let mut grant = decision.grant;
        grant.tier = Some(slot.tier());
        let (producer, consumer) = lease::Producer::new(grant);
        Ok(Admitted {
            consumer,
            producer,
            held: Held { _sub: sub, slot },
            transport: transport_label(request.transport),
            cap_kbps: self.limits.kbps_cap(decision.token_kbps),
            events: decision.events,
            who: decision.who,
        })
    }

    /// A WebSocket (or plain TCP) session whose peer is a configured proxy:
    /// its address says nothing about the client.
    fn is_trusted_proxy(&self, transport: Transport, ip: std::net::IpAddr) -> bool {
        matches!(transport, Transport::WebSocket | Transport::Tcp)
            && self.trusted_proxies.iter().any(|p| p.contains(ip))
    }
}
