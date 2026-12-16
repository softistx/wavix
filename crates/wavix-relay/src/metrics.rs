//! Prometheus text for `/metrics` (architecture section 11). Counters are
//! plain atomics; the traffic totals are read from the relay's stats registry
//! when the page is scraped.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use moq_net::stats::Snapshot;

/// Every reason a token is refused, the label counted and logged.
pub const AUTH_REASONS: &[&str] = &[
    "no-token",
    "malformed",
    "bad-header",
    "unknown-kid",
    "bad-signature",
    "wrong-audience",
    "wrong-issuer",
    "expired",
    "not-yet-valid",
    "lifetime-too-long",
    "bad-claims",
    "wrong-room",
    "replayed",
];

/// Every reason a valid token is still refused by a limit.
pub const LIMIT_REASONS: &[&str] = &["rate-limited", "too-many-sessions", "relay-full"];

/// Every reason an admitted session ends.
pub const END_REASONS: &[&str] = &[
    "closed", "duration", "bitrate", "shutdown", "admin", "other",
];

/// What became of each request to the admin endpoint: `closed` (accepted) or
/// the label of the refusal.
pub const ADMIN_OUTCOMES: &[&str] = &[
    "closed",
    "no-token",
    "malformed",
    "bad-header",
    "unknown-kid",
    "bad-signature",
    "wrong-audience",
    "wrong-issuer",
    "expired",
    "not-yet-valid",
    "lifetime-too-long",
    "bad-claims",
    "replayed",
];

/// What became of each session event: `delivered`, `retried` (one count per
/// failed attempt that will be tried again), `failed` (given up) or `dropped`
/// (the queue was full).
pub const EVENT_OUTCOMES: &[&str] = &["delivered", "retried", "failed", "dropped"];

/// The transports a session can arrive on, as the metric labels them.
pub const TRANSPORTS: &[&str] = &["webtransport", "websocket", "other"];

/// Counters keyed by a fixed list of labels.
pub struct Counters {
    labels: &'static [&'static str],
    counts: Vec<AtomicU64>,
}

impl Counters {
    fn new(labels: &'static [&'static str]) -> Self {
        Self {
            labels,
            counts: labels.iter().map(|_| AtomicU64::new(0)).collect(),
        }
    }

    pub fn count(&self, label: &str) {
        if let Some(i) = self.labels.iter().position(|l| *l == label) {
            self.counts[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn get(&self, label: &str) -> u64 {
        self.labels
            .iter()
            .position(|l| *l == label)
            .map_or(0, |i| self.counts[i].load(Ordering::Relaxed))
    }

    fn render(&self, out: &mut String, name: &str, label: &str, help: &str) {
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} counter\n"));
        for (l, c) in self.labels.iter().zip(&self.counts) {
            out.push_str(&format!(
                "{name}{{{label}=\"{l}\"}} {}\n",
                c.load(Ordering::Relaxed)
            ));
        }
    }
}

/// Media totals read from the relay's stats registry.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Bytes received from publishers.
    pub bytes_in: u64,
    /// Bytes delivered to subscribers.
    pub bytes_out: u64,
    /// Frames skipped because they aged past a subscriber's latency budget.
    pub objects_dropped: u64,
}

impl Traffic {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        use moq_net::stats::Role;
        let mut t = Self::default();
        for (_tier, role, totals) in snapshot.traffic() {
            match role {
                Role::Subscriber => t.bytes_in += totals.bytes,
                Role::Publisher => t.bytes_out += totals.bytes,
            }
            t.objects_dropped += totals.stale.frames;
        }
        t
    }
}

/// Everything the relay counts itself.
pub struct Metrics {
    pub auth_refused: Counters,
    pub limit_refused: Counters,
    pub ended: Counters,
    pub events: Counters,
    pub admin: Counters,
    sessions: [AtomicI64; 3],
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            auth_refused: Counters::new(AUTH_REASONS),
            limit_refused: Counters::new(LIMIT_REASONS),
            ended: Counters::new(END_REASONS),
            events: Counters::new(EVENT_OUTCOMES),
            admin: Counters::new(ADMIN_OUTCOMES),
            sessions: [AtomicI64::new(0), AtomicI64::new(0), AtomicI64::new(0)],
        }
    }
}

/// The transport label of a session: the two the browser uses, `other` for
/// the rest (a plain TCP or Unix peer, a one-shot HTTP request).
pub fn transport_label(transport: moq_auth::Transport) -> &'static str {
    match transport {
        moq_auth::Transport::Quic => "webtransport",
        moq_auth::Transport::WebSocket => "websocket",
        _ => "other",
    }
}

impl Metrics {
    pub fn session_started(&self, transport: &str) {
        if let Some(i) = TRANSPORTS.iter().position(|t| *t == transport) {
            self.sessions[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn session_ended(&self, transport: &str) {
        if let Some(i) = TRANSPORTS.iter().position(|t| *t == transport) {
            self.sessions[i].fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn sessions(&self, transport: &str) -> i64 {
        TRANSPORTS
            .iter()
            .position(|t| *t == transport)
            .map_or(0, |i| self.sessions[i].load(Ordering::Relaxed))
    }

    /// The Prometheus text exposition.
    pub fn render(&self, traffic: &Traffic) -> String {
        let mut out = String::from(
            "# HELP wavix_relay_sessions Live sessions by transport.\n# TYPE wavix_relay_sessions gauge\n",
        );
        for (t, g) in TRANSPORTS.iter().zip(&self.sessions) {
            out.push_str(&format!(
                "wavix_relay_sessions{{transport=\"{t}\"}} {}\n",
                g.load(Ordering::Relaxed)
            ));
        }
        self.auth_refused.render(
            &mut out,
            "wavix_relay_auth_refused_total",
            "reason",
            "Sessions refused for a token that is missing or invalid.",
        );
        self.limit_refused.render(
            &mut out,
            "wavix_relay_limit_refused_total",
            "reason",
            "Sessions refused by a limit although the token was valid.",
        );
        self.ended.render(
            &mut out,
            "wavix_relay_sessions_ended_total",
            "reason",
            "Admitted sessions that ended, by reason.",
        );
        self.events.render(
            &mut out,
            "wavix_relay_events_total",
            "outcome",
            "Session events posted to the application, by outcome.",
        );
        self.admin.render(
            &mut out,
            "wavix_relay_admin_requests_total",
            "outcome",
            "Requests to the admin endpoint, by outcome.",
        );
        out.push_str(&format!(
            "# HELP wavix_relay_bytes_total Media payload bytes, by direction.\n\
             # TYPE wavix_relay_bytes_total counter\n\
             wavix_relay_bytes_total{{direction=\"in\"}} {}\n\
             wavix_relay_bytes_total{{direction=\"out\"}} {}\n\
             # HELP wavix_relay_objects_dropped_total Frames skipped for being past a subscriber's latency budget.\n\
             # TYPE wavix_relay_objects_dropped_total counter\n\
             wavix_relay_objects_dropped_total {}\n",
            traffic.bytes_in, traffic.bytes_out, traffic.objects_dropped
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_label_and_names_follow_the_architecture() {
        let m = Metrics::default();
        m.auth_refused.count("expired");
        m.auth_refused.count("expired");
        m.limit_refused.count("too-many-sessions");
        m.ended.count("bitrate");
        m.events.count("delivered");
        m.admin.count("closed");
        m.admin.count("replayed");
        m.auth_refused.count("not a reason");
        m.session_started("websocket");
        m.session_started("webtransport");
        m.session_started("webtransport");
        m.session_ended("webtransport");
        let text = m.render(&Traffic {
            bytes_in: 7,
            bytes_out: 9,
            objects_dropped: 2,
        });
        for line in [
            "wavix_relay_sessions{transport=\"webtransport\"} 1",
            "wavix_relay_sessions{transport=\"websocket\"} 1",
            "wavix_relay_sessions{transport=\"other\"} 0",
            "wavix_relay_auth_refused_total{reason=\"expired\"} 2",
            "wavix_relay_limit_refused_total{reason=\"too-many-sessions\"} 1",
            "wavix_relay_sessions_ended_total{reason=\"bitrate\"} 1",
            "wavix_relay_events_total{outcome=\"delivered\"} 1",
            "wavix_relay_admin_requests_total{outcome=\"closed\"} 1",
            "wavix_relay_admin_requests_total{outcome=\"replayed\"} 1",
            "wavix_relay_sessions_ended_total{reason=\"admin\"} 0",
            "wavix_relay_events_total{outcome=\"dropped\"} 0",
            "wavix_relay_bytes_total{direction=\"in\"} 7",
            "wavix_relay_bytes_total{direction=\"out\"} 9",
            "wavix_relay_objects_dropped_total 2",
        ] {
            assert!(text.lines().any(|l| l == line), "missing {line}\n{text}");
        }
        assert_eq!(m.auth_refused.get("expired"), 2);
        assert_eq!(AUTH_REASONS.len(), 13);
    }

    #[test]
    fn browser_transports_have_their_own_label() {
        assert_eq!(transport_label(moq_auth::Transport::Quic), "webtransport");
        assert_eq!(transport_label(moq_auth::Transport::WebSocket), "websocket");
        assert_eq!(transport_label(moq_auth::Transport::Tcp), "other");
    }
}
