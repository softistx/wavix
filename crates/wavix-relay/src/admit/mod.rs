//! Admission: a token decides what a session may do (see `auth`), and the
//! operating limits decide whether it may exist at all, and for how long and
//! at what rate it keeps going.
//!
//! The order is cheap first: the source address, the token, the sessions of
//! its `sub`, then a stats slot (`decision`). A session that is admitted gets a
//! lease the relay drives; this module keeps the producing side to end it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use moq_auth::lease::{self, Reason};
use moq_net::stats::Registry;
use moq_relay::auth::{Admission, Admissions, Error as AdmitError};
use tokio::sync::oneshot;

use crate::auth::{TokenAuth, unix_now};
use crate::events::{Emitter, EndReason, end_reason};
use crate::limits::{AddrLimiter, Cidr, Limits, Meter, Slots, SubCounter};
use crate::metrics::Metrics;

mod close;
mod decision;
mod labels;
mod monitor;
#[cfg(test)]
mod tests;

pub use decision::Refusal;

use close::Closable;
use decision::Admitted;
use labels::end_label;
use monitor::Watched;

/// Every limit and counter an admission uses.
pub struct Admitter {
    auth: Arc<TokenAuth>,
    limits: Limits,
    subs: SubCounter,
    addrs: AddrLimiter,
    /// Proxies that terminate the WebSocket fallback: their peer address is
    /// theirs, not the client's.
    trusted_proxies: Vec<Cidr>,
    slots: Slots,
    metrics: Arc<Metrics>,
    stats: Registry,
    watched: Mutex<HashMap<String, Watched>>,
    /// Every live session, by tier, for [`Self::close_participant`].
    live: Mutex<HashMap<String, Closable>>,
    /// Posts session open and close to the application; unset posts nothing.
    events: OnceLock<Arc<Emitter>>,
}

impl Admitter {
    pub fn new(
        auth: Arc<TokenAuth>,
        limits: Limits,
        metrics: Arc<Metrics>,
        stats: Registry,
    ) -> Arc<Self> {
        Self::behind(auth, limits, Vec::new(), metrics, stats)
    }

    /// Like [`Self::new`], with the proxies whose WebSocket sessions skip the
    /// per-address rate (the relay only sees the proxy's address, so the
    /// bucket would be one shared by every client behind it).
    pub fn behind(
        auth: Arc<TokenAuth>,
        limits: Limits,
        trusted_proxies: Vec<Cidr>,
        metrics: Arc<Metrics>,
        stats: Registry,
    ) -> Arc<Self> {
        Arc::new(Self {
            auth,
            limits,
            subs: SubCounter::default(),
            addrs: AddrLimiter::new(limits.connections_per_minute),
            trusted_proxies,
            slots: Slots::new(limits.max_sessions),
            metrics,
            stats,
            watched: Mutex::default(),
            live: Mutex::default(),
            events: OnceLock::new(),
        })
    }

    /// Turns on session events: every admitted session of an application with
    /// an `events_url` is posted when it opens and when it closes.
    pub fn send_events(&self, emitter: Arc<Emitter>) {
        let _ = self.events.set(emitter);
    }

    /// Answers every admission until the relay is gone.
    pub async fn serve(self: Arc<Self>, mut admissions: Admissions) {
        tokio::spawn(self.clone().monitor());
        while let Some(admission) = admissions.next().await {
            self.decide(admission);
        }
    }

    fn decide(self: &Arc<Self>, admission: Admission) {
        let path = admission.request.path.clone();
        match self.check(&admission.request, unix_now(), Instant::now()) {
            Ok(admitted) => {
                let consumer = self.start(admitted);
                admission.grant(consumer);
            }
            Err(refusal) => {
                refusal.count(&self.metrics);
                eprintln!(
                    "wavix-relay: refused a session ({}) on path {path:?}",
                    refusal.reason()
                );
                admission.refuse(AdmitError::Refused);
            }
        }
    }

    /// Registers the session and spawns the task that ends it; returns the
    /// consumer the relay holds.
    fn start(self: &Arc<Self>, admitted: Admitted) -> lease::Consumer {
        let Admitted {
            consumer,
            producer,
            held,
            transport,
            cap_kbps,
            events,
            who,
        } = admitted;
        let tier = held.slot.tier();
        let (kill, killed) = oneshot::channel();
        if let Some(cap) = cap_kbps {
            self.watched.lock().expect("watched lock").insert(
                tier.clone(),
                Watched {
                    meter: Meter::new(cap),
                    kill: Some(kill),
                },
            );
        }
        let (close, closed_by_app) = oneshot::channel();
        self.live
            .lock()
            .expect("live lock")
            .insert(tier.clone(), Closable { who, close });
        self.metrics.session_started(transport);
        let report = self.events.get().cloned().zip(events);
        if let Some((emitter, target)) = &report {
            emitter.emit(target, &target.opened());
        }
        let me = self.clone();
        tokio::spawn(async move {
            let (why, ended) = tokio::select! {
                (reason, _) = producer.closed() => (end_label(&reason), end_reason(&reason)),
                Ok(()) = killed => {
                    producer.revoke(Reason::Session("bitrate".into()));
                    ("bitrate", EndReason::Closed)
                }
                Ok(()) = closed_by_app => {
                    producer.revoke(Reason::Session("admin".into()));
                    ("admin", EndReason::Closed)
                }
            };
            if let Some((emitter, target)) = &report {
                emitter.emit(target, &target.closed(ended));
            }
            me.watched.lock().expect("watched lock").remove(&tier);
            me.live.lock().expect("live lock").remove(&tier);
            me.metrics.ended.count(why);
            me.metrics.session_ended(transport);
            // The sub's place and the slot go back only now.
            drop(held);
        });
        consumer
    }

    /// The traffic totals for `/metrics`.
    pub fn traffic(&self) -> crate::metrics::Traffic {
        crate::metrics::Traffic::from_snapshot(&self.stats.snapshot())
    }

    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.metrics
    }
}
