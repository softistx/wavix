//! The tasks that write the agent's `audio` and `events` tracks. Each ends its
//! open group when its channel closes.

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wavix_proto::Event;

use crate::turn::AudioOut;

pub(super) fn spawn_audio(
    audio: moq_net::track::Producer,
    mut audio_rx: mpsc::Receiver<AudioOut>,
) -> JoinHandle<()> {
    // One group per reply: a subscriber that starts late or falls behind
    // skips to the newest reply, and a barge-in ends the group at once.
    tokio::spawn(async move {
        let mut open: Option<(u64, moq_net::group::Producer)> = None;
        while let Some(out) = audio_rx.recv().await {
            match out {
                AudioOut::Object { group, object } => {
                    if open.as_ref().is_some_and(|(id, _)| *id != group)
                        && let Some((_, done)) = open.take()
                    {
                        let _ = done.finish();
                    }
                    if open.is_none() {
                        // The group's sequence is the reply's group id, so
                        // `interrupted.groupId` names it on the client.
                        let Ok(next) = audio.create_group(moq_net::group::Info { sequence: group })
                        else {
                            break;
                        };
                        open = Some((group, next));
                    }
                    let Some((_, current)) = open.as_mut() else {
                        break;
                    };
                    if current
                        .write_frame(moq_net::Timestamp::ZERO, object.as_ref())
                        .is_err()
                    {
                        break;
                    }
                }
                AudioOut::End { group } => {
                    if open.as_ref().is_some_and(|(id, _)| *id == group)
                        && let Some((_, done)) = open.take()
                    {
                        let _ = done.finish();
                    }
                }
            }
        }
        if let Some((_, done)) = open.take() {
            let _ = done.finish();
        }
    })
}

/// `keep` lives as long as the task: the broadcast stays up until it ends.
pub(super) fn spawn_events(
    events: moq_net::track::Producer,
    keep: impl Send + 'static,
    mut events_rx: mpsc::Receiver<Event>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _keep = keep;
        // Events of one turn share a group: a subscriber that is a little
        // behind skips to the newest *group*, and a burst (final transcript,
        // thinking, replies) must not lose events. A new group starts with
        // the user's speech, and every 64 events so a late joiner reads little.
        let mut group: Option<moq_net::group::Producer> = None;
        let mut in_group = 0usize;
        while let Some(event) = events_rx.recv().await {
            let Ok(json) = serde_json::to_vec(&event) else {
                continue;
            };
            // A session that hears a room sends no speech edges: there a
            // turn starts with its transcript.
            let starts_turn = matches!(
                event,
                Event::Speech {
                    phase: wavix_proto::SpeechPhase::Start,
                    ..
                } | Event::Transcript {
                    speaker: Some(_),
                    ..
                }
            );
            if starts_turn || in_group >= 64 {
                if let Some(done) = group.take() {
                    let _ = done.finish();
                }
                in_group = 0;
            }
            if group.is_none() {
                let Ok(next) = events.append_group() else {
                    break;
                };
                group = Some(next);
            }
            let Some(open) = group.as_mut() else { break };
            if open
                .write_frame(moq_net::Timestamp::ZERO, json.as_slice())
                .is_err()
            {
                break;
            }
            in_group += 1;
        }
        if let Some(done) = group.take() {
            let _ = done.finish();
        }
    })
}
