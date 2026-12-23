//! A transcribe session: routes each speaker's audio to its own listener and
//! leaves once nobody has been there for a while.

use std::sync::Arc;

use tokio::sync::Notify;

use super::delivery::{Delivery, FLUSH, Posting};
use super::link::{SpeakerInbound, TranscribeLink};
use super::roster::{Models, Roster};
use super::speaker::Out;
use crate::manager::{SttFactory, VadFactory};
use crate::metrics::Metrics;
use crate::session::{AloneTimer, Clock, EndReason, Inbound, Options, SessionContext};
use crate::sink::Sink;

/// What a transcribe session runs on.
pub struct TranscribeParts {
    pub vads: Arc<dyn VadFactory>,
    pub stts: Arc<dyn SttFactory>,
    pub sink: Arc<dyn Sink>,
    pub context: SessionContext,
    pub metrics: Arc<Metrics>,
}

/// Runs the session until it ends. `stop` ends it from outside.
pub async fn run(
    mut link: TranscribeLink,
    parts: TranscribeParts,
    clock: Arc<dyn Clock>,
    options: Options,
    stop: Arc<Notify>,
) -> EndReason {
    let posting = Posting::start(Delivery {
        sink: parts.sink,
        session: parts.context.session,
        room: parts.context.room,
        language: parts.context.language.clone(),
        metrics: parts.metrics.clone(),
    });
    let Posting {
        utterances,
        give_up,
        task: mut delivery,
    } = posting;
    let started_ms = clock.now_ms();
    let models = Models {
        vads: parts.vads,
        stts: parts.stts,
        language: parts.context.language,
        metrics: parts.metrics,
    };
    let out = Out::Finals(utterances);
    let mut speakers = Roster::new(models, clock.clone(), options, started_ms, out);
    let mut alone = AloneTimer::new(options.alone_after, started_ms);
    let mut ticker = tokio::time::interval(options.tick);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let reason = loop {
        tokio::select! {
            biased;
            () = stop.notified() => break EndReason::Stopped,
            inbound = link.inbound.recv() => {
                let Some(SpeakerInbound { speaker, event }) = inbound else {
                    break EndReason::LinkClosed;
                };
                match event {
                    Inbound::UserJoined => speakers.join(speaker),
                    Inbound::UserLeft => speakers.leave(&speaker),
                    Inbound::Frame(object) => speakers.frame(speaker, object),
                }
                if speakers.present.is_empty() {
                    alone.user_left(clock.now_ms());
                } else {
                    alone.user_joined();
                }
                while speakers.tasks.try_join_next().is_some() {}
            }
            _ = ticker.tick() => {
                if alone.expired(clock.now_ms()) {
                    break EndReason::Alone;
                }
            }
        }
    };

    drop(link);
    let Roster {
        present,
        mut tasks,
        out,
        ..
    } = speakers;
    drop((present, out));
    let flush = async {
        while tasks.join_next().await.is_some() {}
        let _ = (&mut delivery).await;
    };
    if tokio::time::timeout(FLUSH, flush).await.is_err() {
        // It counts what it leaves unsent.
        let _ = give_up.send(());
        let _ = delivery.await;
        eprintln!("wavix-agent: a transcribe session ended with segments unsent");
    }
    reason
}
